//! Crash recovery: the v2 per-session store from the App's point of view.
//!
//! Each test uses a temporary data directory. A "crash" is an `App` that is
//! dropped without a clean quit; a clean exit is the real quit flow with the
//! unsaved prompt disabled (or answered). Recovery is discovered at startup,
//! published into the live session, and only then consumed.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use common::*;
use crossterm::event::KeyCode;
use vibe::config::Config;
use vibe::filesystem::{self, Encoding, Eol};
use vibe::recovery::v2::{self, BufferId, Root, SessionId};
use vibe::ui::Overlay;

const CHILD_ROOT_ENV: &str = "VIBE_RECOVERY_APP_CHILD_DATA";
const CHILD_READY: &str = "VIBE_RECOVERY_APP_READY";
const CHILD_TIMEOUT: Duration = Duration::from_secs(20);

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }
    fn child(&mut self) -> &mut Child {
        self.0.as_mut().expect("child is alive")
    }
    fn take(&mut self) -> Child {
        self.0.take().expect("child is alive")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn app_in(dir: &Path, data: &Path) -> vibe::app::App {
    let mut app = vibe::app::App::headless(dir.to_path_buf(), Config::default());
    app.persist = true;
    app.data_dir = data.to_path_buf();
    app.recover_unsaved();
    app
}

fn recovery_root(data: &Path) -> Root {
    Root::open(data.join("recovery-v2")).expect("recovery root")
}

fn has_sessions(data: &Path) -> bool {
    let root = data.join("recovery-v2");
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.file_type().map(|t| t.is_dir()).unwrap_or(false) && entry.file_name() != ".quarantine"
    })
}

fn discovered_sessions(data: &Path) -> Vec<v2::OrphanSession> {
    recovery_root(data).discover().expect("discovery").sessions
}

fn dirty_named(app: &mut vibe::app::App, path: &Path, text: &str) {
    open(app, path);
    type_str(app, text);
}

fn record_for(
    buffer: u64,
    path: Option<&Path>,
    text: &str,
    encoding: Encoding,
    eol: Eol,
    bom: bool,
) -> v2::Record {
    let (mtime, len) = match path.and_then(filesystem::metadata_of) {
        Some((mtime, len)) => (Some(mtime), len),
        None => (None, 0),
    };
    v2::Record {
        buffer: BufferId::new(buffer),
        generation: 1,
        path: path.map(Path::to_path_buf),
        dirty: true,
        line: 0,
        col: 0,
        disk_mtime: mtime,
        disk_len: len,
        encoding,
        eol,
        bom,
        text: text.to_string(),
    }
}

fn make_orphan_after(
    data: &Path,
    record: v2::Record,
    after: Option<SystemTime>,
) -> (SessionId, PathBuf, SystemTime) {
    let root = recovery_root(data);
    loop {
        let session = root.create_session().expect("orphan session");
        let id = session.id().clone();
        let dir = session.namespace().to_path_buf();
        let created = session.manifest().created;
        if after.is_none_or(|after| created > after) {
            session.publish_record(&record).expect("orphan record");
            drop(session);
            return (id, dir, created);
        }
        drop(session);
        root.consume_orphan(&id, created)
            .expect("discard clock tie");
    }
}

fn make_orphan(data: &Path, record: v2::Record) -> (SessionId, PathBuf) {
    let (id, dir, _created) = make_orphan_after(data, record, None);
    (id, dir)
}

#[test]
fn a_crash_keeps_the_unsaved_buffer() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "one\ntwo\nthree\n");

    {
        let mut app = app_in(scratch.path(), &data);
        dirty_named(&mut app, &path, "changed ");
        app.snapshot_now();
        assert!(has_sessions(&data), "the v2 session was written");
    }

    let mut app = app_in(scratch.path(), &data);
    assert_eq!(app.buffers.len(), 1, "the buffer came back");
    assert_eq!(app.buffers[0].line_text(0), "changed one");
    assert!(app.buffers[0].is_modified());
    assert_eq!(fs::read_to_string(&path).unwrap(), "one\ntwo\nthree\n");
    assert!(
        screen(&mut app, 80, 24)
            .iter()
            .any(|row| row.contains("Recovered 1 unsaved buffer")),
        "and the user is told"
    );
}

#[test]
fn the_cursor_comes_back_where_it_was() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "one\ntwo\nthree\nfour\n");

    {
        let mut app = app_in(scratch.path(), &data);
        open(&mut app, &path);
        for _ in 0..2 {
            plain(&mut app, crossterm::event::KeyCode::Down);
        }
        type_str(&mut app, "X");
        app.snapshot_now();
    }

    let app = app_in(scratch.path(), &data);
    assert_eq!(app.buffers[0].cursor_line_col().0, 2);
}

#[test]
fn a_clean_exit_removes_only_the_live_session() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "text\n");

    {
        let mut app = app_in(scratch.path(), &data);
        dirty_named(&mut app, &path, "x");
        app.snapshot_now();
        assert!(has_sessions(&data));
        app.config.editor.confirm_unsaved = false;
        app.request_quit(false);
        app.shutdown();
    }

    assert!(!has_sessions(&data), "a clean exit leaves no session");
    let app = app_in(scratch.path(), &data);
    assert!(app
        .buffers
        .iter()
        .all(|doc| !doc.line_text(0).contains("xtext")));
    assert_eq!(fs::read_to_string(&path).unwrap(), "text\n");
}

#[test]
fn a_saved_buffer_is_not_recovered() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "text\n");

    {
        let mut app = app_in(scratch.path(), &data);
        dirty_named(&mut app, &path, "x");
        app.snapshot_now();
        ctrl(&mut app, 's');
        app.snapshot_now();
    }

    let app = app_in(scratch.path(), &data);
    assert!(!app.buffers[0].is_modified(), "nothing to recover");
}

#[test]
fn an_untitled_buffer_comes_back_untitled() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");

    {
        let mut app = app_in(scratch.path(), &data);
        type_str(&mut app, "a scratch pad\nsecond line\n");
        app.snapshot_now();
    }

    let app = app_in(scratch.path(), &data);
    let recovered = app
        .buffers
        .iter()
        .find(|doc| doc.path().is_none())
        .expect("the scratch buffer came back");
    assert_eq!(recovered.line_text(0), "a scratch pad");
    assert!(recovered.is_modified());
}

#[test]
fn an_externally_changed_file_keeps_the_recovered_text_and_conflicts() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "text\n");

    {
        let mut app = app_in(scratch.path(), &data);
        dirty_named(&mut app, &path, "unsaved ");
        app.snapshot_now();
    }

    fs::write(&path, "written by someone else\n").unwrap();

    let mut app = app_in(scratch.path(), &data);
    assert_eq!(app.buffers[0].line_text(0), "unsaved text");
    assert!(app.buffers[0].is_modified());
    assert!(
        app.buffers[0].externally_modified(),
        "the recovered buffer is flagged as conflicting"
    );
    ctrl(&mut app, 's');
    assert!(
        matches!(app.ui.overlay, Overlay::Confirm(_)),
        "saving must ask before overwriting the newer disk copy"
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "written by someone else\n",
        "the disk copy was not silently overwritten"
    );
}

#[test]
fn a_missing_file_is_recovered_with_a_missing_file_conflict() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "text\n");

    {
        let mut app = app_in(scratch.path(), &data);
        dirty_named(&mut app, &path, "kept ");
        app.snapshot_now();
    }
    fs::remove_file(&path).unwrap();

    let mut app = app_in(scratch.path(), &data);
    assert_eq!(app.buffers[0].line_text(0), "kept text");
    assert!(app.buffers[0].is_modified());
    assert!(app.buffers[0].externally_modified());
    ctrl(&mut app, 's');
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));
    assert!(
        !path.exists(),
        "saving did not recreate the deleted file silently"
    );
}

#[test]
fn utf16le_bom_and_crlf_survive_recovery_and_save() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.path().join("le.txt");
    filesystem::save(&path, "one\ntwo\n", Eol::CrLf, Encoding::Utf16Le, true).unwrap();

    {
        let mut app = app_in(scratch.path(), &data);
        open(&mut app, &path);
        assert_eq!(app.buffers[0].encoding(), Encoding::Utf16Le);
        assert_eq!(app.buffers[0].eol(), Eol::CrLf);
        assert!(app.buffers[0].bom());
        type_str(&mut app, "X");
        app.snapshot_now();
    }

    let mut app = app_in(scratch.path(), &data);
    assert_eq!(app.buffers[0].encoding(), Encoding::Utf16Le);
    assert_eq!(app.buffers[0].eol(), Eol::CrLf);
    assert!(app.buffers[0].bom());
    assert_eq!(app.buffers[0].line_text(0), "Xone");
    ctrl(&mut app, 's');
    let bytes = fs::read(&path).unwrap();
    assert_eq!(&bytes[..2], &[0xFF, 0xFE], "UTF-16LE BOM kept");
    assert!(bytes.windows(4).any(|w| w == [0x0D, 0x00, 0x0A, 0x00]));
}

#[test]
fn utf16be_bom_and_crlf_survive_recovery_and_save() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.path().join("be.txt");
    filesystem::save(&path, "one\ntwo\n", Eol::CrLf, Encoding::Utf16Be, true).unwrap();

    {
        let mut app = app_in(scratch.path(), &data);
        open(&mut app, &path);
        type_str(&mut app, "X");
        app.snapshot_now();
    }

    let mut app = app_in(scratch.path(), &data);
    assert_eq!(app.buffers[0].encoding(), Encoding::Utf16Be);
    assert_eq!(app.buffers[0].eol(), Eol::CrLf);
    assert!(app.buffers[0].bom());
    ctrl(&mut app, 's');
    let bytes = fs::read(&path).unwrap();
    assert_eq!(&bytes[..2], &[0xFE, 0xFF], "UTF-16BE BOM kept");
    assert!(bytes.windows(4).any(|w| w == [0x00, 0x0D, 0x00, 0x0A]));
}

#[test]
fn text_over_eight_mib_round_trips() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let text = "x".repeat(8 * 1024 * 1024 + 4096);

    {
        let mut app = app_in(scratch.path(), &data);
        app.insert_text(&text);
        app.snapshot_now();
    }

    let app = app_in(scratch.path(), &data);
    let recovered = app
        .buffers
        .iter()
        .find(|doc| doc.is_modified())
        .expect("large unsaved buffer");
    assert_eq!(recovered.len_chars(), text.len());
    assert_eq!(recovered.text(), text);
}

#[test]
fn two_apps_in_one_root_keep_separate_sessions_and_a_clean_a_preserves_b() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let a_path = scratch.file("a.txt", "a\n");
    let b_path = scratch.file("b.txt", "b\n");

    let mut a = app_in(scratch.path(), &data);
    dirty_named(&mut a, &a_path, "A ");
    a.snapshot_now();
    let mut b = app_in(scratch.path(), &data);
    dirty_named(&mut b, &b_path, "B ");
    b.snapshot_now();

    assert!(
        discovered_sessions(&data).is_empty(),
        "both live sessions are excluded by their locks"
    );

    a.config.editor.confirm_unsaved = false;
    a.request_quit(false);
    a.shutdown();
    assert!(
        discovered_sessions(&data).is_empty(),
        "A is gone and B is still active"
    );

    drop(b);
    let sessions = discovered_sessions(&data);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].records.len(), 1);
    assert_eq!(sessions[0].records[0].text, "B b\n");
}

#[test]
fn saving_one_buffer_removes_only_its_record() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let a = scratch.file("a.txt", "a\n");
    let b = scratch.file("b.txt", "b\n");

    let mut app = app_in(scratch.path(), &data);
    dirty_named(&mut app, &a, "A ");
    open(&mut app, &b);
    type_str(&mut app, "B ");
    app.snapshot_now();
    ctrl(&mut app, 's');
    app.snapshot_now();
    drop(app);

    let records: Vec<String> = discovered_sessions(&data)
        .into_iter()
        .flat_map(|session| session.records)
        .map(|record| record.text)
        .collect();
    assert_eq!(records, vec!["A a\n"]);
}

#[test]
fn closing_a_buffer_removes_its_pending_record() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "text\n");

    let mut app = app_in(scratch.path(), &data);
    dirty_named(&mut app, &path, "x");
    app.snapshot_now();
    ctrl(&mut app, 'w');
    plain(&mut app, crossterm::event::KeyCode::Right);
    plain(&mut app, crossterm::event::KeyCode::Enter);
    assert!(!app
        .buffers
        .iter()
        .any(|doc| doc.path() == Some(path.as_path())));
    app.snapshot_now();
    drop(app);

    assert!(discovered_sessions(&data)
        .into_iter()
        .all(|session| session.records.is_empty()));
}

#[test]
fn a_dirty_forced_shutdown_keeps_the_namespace() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");

    {
        let mut app = app_in(scratch.path(), &data);
        type_str(&mut app, "dirty");
        app.snapshot_now();
        // No quit flow: this is a forced/crash-like shutdown while dirty.
        app.shutdown();
    }

    assert!(has_sessions(&data));
    let app = app_in(scratch.path(), &data);
    assert!(app.buffers.iter().any(|doc| doc.line_text(0) == "dirty"));
}

#[test]
fn damaged_orphan_data_is_quarantined_with_a_visible_message() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "text\n");
    let record = record_for(1, Some(&path), "corrupt\n", Encoding::Utf8, Eol::Lf, false);
    let (_id, dir) = make_orphan(&data, record);
    fs::write(dir.join("manifest"), b"this is not a recovery manifest").unwrap();

    let app = app_in(scratch.path(), &data);
    assert!(
        app.ui
            .messages
            .iter()
            .any(|message| message.text.contains("quarantined")),
        "the user is told about quarantined recovery data: {:?}",
        app.ui.messages.iter().map(|m| &m.text).collect::<Vec<_>>()
    );
    assert!(!dir.exists());
}

#[test]
fn a_forced_shutdown_inside_the_debounce_keeps_the_latest_edit() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");

    {
        let mut app = app_in(scratch.path(), &data);
        // No snapshot_now: the edit is still inside SNAPSHOT_DELAY.
        type_str(&mut app, "late text");
        app.shutdown();
    }

    assert!(has_sessions(&data));
    let app = app_in(scratch.path(), &data);
    assert!(app
        .buffers
        .iter()
        .any(|doc| doc.line_text(0) == "late text"));
}

#[test]
fn orphan_adoption_publishes_before_consume() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "text\n");
    let record = record_for(
        1,
        Some(&path),
        "orphan text\n",
        Encoding::Utf8,
        Eol::Lf,
        false,
    );
    let (old_id, old_dir) = make_orphan(&data, record);

    let mut app = app_in(scratch.path(), &data);
    assert_eq!(app.buffers[0].line_text(0), "orphan text");
    assert!(app.buffers[0].is_modified());
    assert!(
        !old_dir.exists(),
        "the orphan was consumed after publication"
    );
    app.snapshot_now();

    drop(app);
    let sessions = discovered_sessions(&data);
    assert_eq!(sessions.len(), 1);
    assert_ne!(sessions[0].id, old_id);
    assert_eq!(sessions[0].records[0].text, "orphan text\n");
}

#[test]
fn the_newest_conflicting_orphan_is_presented_and_the_older_one_is_kept() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "text\n");
    let older = record_for(
        1,
        Some(&path),
        "older unsaved\n",
        Encoding::Utf8,
        Eol::Lf,
        false,
    );
    let (older_id, older_dir, older_created) = make_orphan_after(&data, older, None);
    let newer = record_for(
        1,
        Some(&path),
        "newer unsaved\n",
        Encoding::Utf8,
        Eol::Lf,
        false,
    );
    let (_newer_id, newer_dir, newer_created) =
        make_orphan_after(&data, newer, Some(older_created));
    assert!(newer_created > older_created);

    let app = app_in(scratch.path(), &data);
    assert_eq!(app.buffers[0].line_text(0), "newer unsaved");
    assert!(
        app.ui
            .messages
            .iter()
            .any(|message| message.text.contains("conflicts")),
        "the older conflicting recovery is visible"
    );
    assert!(
        !newer_dir.exists(),
        "the newest orphan was adopted and consumed"
    );
    assert!(older_dir.exists(), "the older orphan was left intact");
    drop(app);

    assert!(
        discovered_sessions(&data)
            .iter()
            .any(|session| session.id == older_id),
        "the older session is still discoverable"
    );
}

#[test]
fn identical_orphan_duplicates_are_still_deduped() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "text\n");
    let first = record_for(
        1,
        Some(&path),
        "same unsaved\n",
        Encoding::Utf8,
        Eol::Lf,
        false,
    );
    let (first_id, first_dir, first_created) = make_orphan_after(&data, first, None);
    let second = record_for(
        1,
        Some(&path),
        "same unsaved\n",
        Encoding::Utf8,
        Eol::Lf,
        false,
    );
    let (second_id, second_dir, _) = make_orphan_after(&data, second, Some(first_created));
    assert_ne!(first_id, second_id);

    let app = app_in(scratch.path(), &data);
    assert_eq!(app.buffers.len(), 1);
    assert_eq!(app.buffers[0].line_text(0), "same unsaved");
    assert!(!first_dir.exists());
    assert!(!second_dir.exists());
    drop(app);
}

#[test]
fn an_active_foreign_session_is_not_adopted_or_consumed() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "text\n");
    let record = record_for(
        1,
        Some(&path),
        "active foreign\n",
        Encoding::Utf8,
        Eol::Lf,
        false,
    );
    let root = recovery_root(&data);
    let active = root.create_session().unwrap();
    let active_id = active.id().clone();
    let active_dir = active.namespace().to_path_buf();
    active.publish_record(&record).unwrap();

    let mut app = app_in(scratch.path(), &data);
    assert!(app
        .buffers
        .iter()
        .all(|doc| doc.line_text(0) != "active foreign"));
    assert!(active_dir.exists(), "the active session was left alone");
    app.snapshot_now();
    drop(active);
    drop(app);

    let sessions = discovered_sessions(&data);
    assert!(sessions.iter().any(|session| session.id == active_id));
}

#[test]
fn repeated_adoption_does_not_duplicate_the_buffer() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "text\n");
    let record = record_for(1, Some(&path), "once\n", Encoding::Utf8, Eol::Lf, false);
    make_orphan(&data, record);

    let first = app_in(scratch.path(), &data);
    assert_eq!(first.buffers.len(), 1);
    assert_eq!(first.buffers[0].line_text(0), "once");
    drop(first);

    let second = app_in(scratch.path(), &data);
    assert_eq!(second.buffers.len(), 1, "still one tab, not a duplicate");
    assert_eq!(second.buffers[0].line_text(0), "once");
    drop(second);

    let sessions = discovered_sessions(&data);
    assert!(sessions.iter().all(|session| session.records.len() <= 1));
}

#[test]
fn a_recovered_external_change_has_the_recorded_baseline_not_the_current_disk() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "old\n");
    let record = record_for(
        1,
        Some(&path),
        "recovered old\n",
        Encoding::Utf8,
        Eol::Lf,
        false,
    );
    make_orphan(&data, record);
    fs::write(&path, "new disk\n").unwrap();

    let mut app = app_in(scratch.path(), &data);
    assert_eq!(app.buffers[0].line_text(0), "recovered old");
    assert!(app.buffers[0].externally_modified());
    ctrl(&mut app, 's');
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));
    assert_eq!(fs::read_to_string(&path).unwrap(), "new disk\n");
}

#[test]
fn recovered_named_text_survives_a_missing_file() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.path().join("gone.txt");
    let record = record_for(
        1,
        Some(&path),
        "still here\n",
        Encoding::Utf8,
        Eol::Lf,
        false,
    );
    make_orphan(&data, record);

    let app = app_in(scratch.path(), &data);
    assert_eq!(app.buffers[0].line_text(0), "still here");
    assert!(app.buffers[0].is_modified());
    assert!(app.buffers[0].externally_modified());
    assert!(!path.exists());
}

/// Child side of the actual-crash test. With no env it is a no-op.
#[test]
fn child_process_holds_an_app_until_abnormal_exit() {
    let Ok(data) = std::env::var(CHILD_ROOT_ENV) else {
        return;
    };
    let mut app = vibe::app::App::headless(PathBuf::from(&data), Config::default());
    app.persist = true;
    app.data_dir = PathBuf::from(&data);
    type_str(&mut app, "child unsaved");
    app.snapshot_now();
    println!("{CHILD_READY} {}", app.data_dir.display());
    std::io::stdout().flush().unwrap();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
    if line.trim() == "exit" {
        std::process::exit(23);
    }
}

#[test]
fn an_actual_child_crash_is_excluded_while_live_and_recovered_afterward() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let exe = std::env::current_exe().expect("test binary");
    let mut command = Command::new(exe);
    command
        .arg("--exact")
        .arg("child_process_holds_an_app_until_abnormal_exit")
        .arg("--nocapture")
        .arg("--test-threads=1")
        .env(CHILD_ROOT_ENV, &data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut guard = ChildGuard::new(command.spawn().expect("spawn child App"));
    let stdout = guard.child().stdout.take().expect("child stdout");
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + CHILD_TIMEOUT;
    let mut seen = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(line) => {
                if line.contains(CHILD_READY) {
                    break;
                }
                seen.push(line);
            }
            Err(_) => panic!("child App did not announce recovery; saw {seen:?}"),
        }
    }

    assert!(
        discovered_sessions(&data).is_empty(),
        "the healthy child is excluded while its lock is live"
    );

    {
        let stdin = guard.child().stdin.as_mut().expect("child stdin");
        stdin.write_all(b"exit\n").unwrap();
        stdin.flush().unwrap();
    }
    let mut child = guard.take();
    assert_eq!(child.wait().unwrap().code(), Some(23));
    reader.join().unwrap();

    let app = app_in(scratch.path(), &data);
    assert!(app
        .buffers
        .iter()
        .any(|doc| doc.path().is_none() && doc.line_text(0) == "child unsaved"));
}

// --------------------------------------------------------- the recovery centre

/// An app that asks before restoring, instead of adopting everything.
fn app_in_prompting(dir: &Path, data: &Path) -> vibe::app::App {
    let mut config = Config::default();
    config.files.recover_prompt = true;
    let mut app = vibe::app::App::headless(dir.to_path_buf(), config);
    app.persist = true;
    app.data_dir = data.to_path_buf();
    app.recover_unsaved();
    app
}

#[test]
fn the_recovery_centre_lists_before_restoring_anything() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "one\n");
    make_orphan(
        &data,
        record_for(
            1,
            Some(&path),
            "changed one\n",
            Encoding::Utf8,
            Eol::Lf,
            false,
        ),
    );

    let mut app = app_in_prompting(scratch.path(), &data);

    let Overlay::Recovery(state) = &app.ui.overlay else {
        panic!("the centre is open, not a silent adoption");
    };
    assert_eq!(state.entries.len(), 1, "one dirty record is listed");
    assert_eq!(state.entries[0].path.as_deref(), Some(path.as_path()));
    assert_eq!(state.entries[0].preview, "changed one");
    assert!(
        !app.buffers
            .iter()
            .any(|doc| doc.path() == Some(path.as_path())),
        "nothing has been restored yet"
    );

    // Enter takes the row under the cursor.
    plain(&mut app, KeyCode::Enter);
    assert!(matches!(app.ui.overlay, Overlay::None));
    assert!(
        app.buffers
            .iter()
            .any(|doc| doc.path() == Some(path.as_path()) && doc.text() == "changed one\n"),
        "the chosen record is now a buffer"
    );
}

#[test]
fn postponing_keeps_the_session_on_disk() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let path = scratch.file("notes.txt", "one\n");
    make_orphan(
        &data,
        record_for(
            1,
            Some(&path),
            "changed one\n",
            Encoding::Utf8,
            Eol::Lf,
            false,
        ),
    );

    let mut app = app_in_prompting(scratch.path(), &data);
    plain(&mut app, KeyCode::Esc);

    assert!(matches!(app.ui.overlay, Overlay::None));
    assert!(
        !app.buffers
            .iter()
            .any(|doc| doc.path() == Some(path.as_path())),
        "postponing restores nothing"
    );
    assert_eq!(
        discovered_sessions(&data).len(),
        1,
        "and the record is still there for next start"
    );
}

#[test]
fn only_the_marked_records_are_restored() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let first = scratch.file("first.txt", "one\n");
    let second = scratch.file("second.txt", "two\n");
    make_orphan(
        &data,
        record_for(
            1,
            Some(&first),
            "first changed\n",
            Encoding::Utf8,
            Eol::Lf,
            false,
        ),
    );
    make_orphan(
        &data,
        record_for(
            2,
            Some(&second),
            "second changed\n",
            Encoding::Utf8,
            Eol::Lf,
            false,
        ),
    );

    let mut app = app_in_prompting(scratch.path(), &data);
    let Overlay::Recovery(state) = &app.ui.overlay else {
        panic!("the centre is open");
    };
    assert_eq!(state.entries.len(), 2);

    // Mark the row under the cursor, then restore only that.
    plain(&mut app, KeyCode::Char(' '));
    plain(&mut app, KeyCode::Enter);

    let restored: Vec<String> = app
        .buffers
        .iter()
        .filter_map(|doc| doc.path().map(|p| p.display().to_string()))
        .collect();
    assert_eq!(
        restored.len(),
        1,
        "one of the two was restored: {restored:?}"
    );
    assert_eq!(
        discovered_sessions(&data).len(),
        1,
        "the unmarked session is left alone"
    );
}
