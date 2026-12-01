//! P0/P1 regressions for Save All and Quit All.
//!
//! Save All must visit modified buffers only. The all-buffer paths must never
//! force a write over another process's change: on a conflict or I/O failure
//! they stop deterministically, name the blocking buffer, and keep every
//! unprocessed buffer dirty. An unnamed buffer opens the real transactional Save
//! As; Save All pauses there with an explicit repeat, while Quit All resumes.
//!
//! Quit All is "save all and quit" and is not gated by `confirm_unsaved`.
//! Ordinary Quit retains its documented behavior: `confirm_unsaved=true` shows
//! the dialog, and its "Save all and quit" choice uses the same chained batch;
//! `confirm_unsaved=false` exits without saving on a plain Ctrl+Q. These tests
//! drive the real App and assert on disk sentinels, unsaved counts and running
//! state.

mod common;

use std::fs;
use std::path::Path;

use common::*;
use crossterm::event::KeyCode;
use vibe::app::App;
use vibe::buffer::TxKind;
use vibe::commands::Command;
use vibe::config::Config;
use vibe::ui::{Confirm, Level, Overlay};

fn dirty(doc: &mut vibe::buffer::Document, text: &str) {
    doc.replace_range(0, 0, text, TxKind::Other);
}

fn confirm(app: &mut App) -> &Confirm {
    match &app.ui.overlay {
        Overlay::Confirm(c) => c,
        other => panic!("expected a confirmation, got {:?}", other.kind()),
    }
}

fn has_recovery_session(data: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(data.join("recovery-v2")) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false)
            && entry.file_name() != ".quarantine"
    })
}

fn app_with_data(dir: &Path, data: &Path, config: Config) -> App {
    let mut app = App::headless(dir.to_path_buf(), config);
    app.persist = true;
    app.data_dir = data.to_path_buf();
    app
}

#[test]
fn save_all_does_not_write_a_clean_buffer_over_an_external_change() {
    let scratch = Scratch::new();
    let clean = scratch.file("clean.txt", "clean\n");
    let edited = scratch.file("edited.txt", "edited\n");
    let mut app = editor(scratch.path());
    open(&mut app, &clean);
    open(&mut app, &edited);
    dirty(&mut app.buffers[1], "mine ");

    // Another program rewrites the file the user has not touched.
    fs::write(&clean, "changed by another program\n").expect("external write");

    app.execute(Command::SaveAll);

    assert!(
        matches!(app.ui.overlay, Overlay::None),
        "Save All must not ask about a buffer without unsaved changes, got {:?}",
        app.ui.overlay.kind()
    );
    assert_eq!(
        fs::read_to_string(&clean).expect("read clean"),
        "changed by another program\n",
        "a clean buffer must never be used to overwrite an external change"
    );
    assert_eq!(
        fs::read_to_string(&edited).expect("read edited"),
        "mine edited\n",
        "the buffer that did have changes is saved"
    );
    assert_eq!(app.unsaved_count(), 0);
    assert_eq!(app.last_message(), Some("Saved 1 buffer(s)"));
}

#[test]
fn save_all_stops_at_a_dirty_external_conflict_and_keeps_later_buffers_dirty() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let blocked = scratch.file("blocked.txt", "blocked\n");
    let last = scratch.file("last.txt", "last\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &blocked);
    open(&mut app, &last);
    dirty(&mut app.buffers[0], "one ");
    dirty(&mut app.buffers[1], "two ");
    dirty(&mut app.buffers[2], "three ");

    fs::write(&blocked, "external blocked\n").expect("external write");

    app.execute(Command::SaveAll);

    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "one first\n",
        "buffers before the conflict are saved"
    );
    assert_eq!(
        fs::read_to_string(&blocked).expect("read blocked"),
        "external blocked\n",
        "the conflicting file is not overwritten"
    );
    assert_eq!(
        fs::read_to_string(&last).expect("read last"),
        "last\n",
        "buffers after the conflict are not processed"
    );
    assert_eq!(
        app.unsaved_count(),
        2,
        "blocked and later buffers stay dirty"
    );
    assert!(
        app.buffers[2].is_modified(),
        "the buffer after the conflict keeps its unsaved text"
    );
    let c = confirm(&mut app);
    assert!(
        c.prompt.contains("blocked.txt"),
        "the prompt names the blocking buffer: {}",
        c.prompt
    );
    assert_eq!(
        app.last_level(),
        Some(Level::Warn),
        "Save All reports a partial stop, not success"
    );
    assert!(
        !app.last_message().unwrap_or_default().contains("Saved 3"),
        "no false all-saved success: {:?}",
        app.last_message()
    );
}

#[test]
fn save_all_opens_save_as_for_an_unnamed_buffer_then_pauses() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let last = scratch.file("last.txt", "last\n");
    let target = scratch.path().join("named-by-save-all.txt");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    app.new_buffer();
    // Make the untitled buffer non-pristine before opening another file, or the
    // editor legitimately reuses it for the newly opened document.
    dirty(&mut app.buffers[1], "scratch");
    open(&mut app, &last);
    dirty(&mut app.buffers[0], "one ");
    dirty(&mut app.buffers[2], "three ");

    app.execute(Command::SaveAll);

    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "one first\n",
        "earlier named buffers are saved before the pause"
    );
    assert!(
        matches!(app.ui.overlay, Overlay::SaveAs(_)),
        "the unnamed buffer opens the real Save As, got {:?}",
        app.ui.overlay.kind()
    );
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        None,
        "the unnamed buffer was activated for its prompt"
    );
    assert_eq!(text(&app), "scratch");
    assert!(app.buffers[2].is_modified(), "later buffers are untouched");

    type_save_as_path(&mut app, &target);

    assert_eq!(
        fs::read_to_string(&target).expect("read target"),
        "scratch",
        "the unnamed buffer is saved under the chosen name"
    );
    assert!(
        matches!(app.ui.overlay, Overlay::None),
        "a successful naming pauses the batch"
    );
    assert_eq!(app.unsaved_count(), 1, "the later buffer is still dirty");
    assert!(app.buffers[2].is_modified());
    assert_eq!(app.last_level(), Some(Level::Warn));
    assert!(
        app.last_message()
            .unwrap_or_default()
            .contains("repeat Save All"),
        "the pause is actionable: {:?}",
        app.last_message()
    );

    // A deliberate repeat finishes the remaining buffer.
    app.execute(Command::SaveAll);
    assert_eq!(
        fs::read_to_string(&last).expect("read last"),
        "three last\n"
    );
    assert_eq!(app.unsaved_count(), 0);
}

#[test]
fn save_all_unnamed_cancel_keeps_every_text_and_later_buffer_dirty() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let last = scratch.file("last.txt", "last\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    app.new_buffer();
    dirty(&mut app.buffers[1], "scratch");
    open(&mut app, &last);
    dirty(&mut app.buffers[0], "one ");
    dirty(&mut app.buffers[2], "three ");

    app.execute(Command::SaveAll);
    assert!(matches!(app.ui.overlay, Overlay::SaveAs(_)));
    plain(&mut app, KeyCode::Esc);

    assert!(matches!(app.ui.overlay, Overlay::None));
    assert_eq!(app.buffers[1].text(), "scratch");
    assert!(app.buffers[1].is_modified());
    assert_eq!(
        app.buffers[2].text(),
        "three last\n",
        "the later named tab is still open"
    );
    assert!(app.buffers[2].is_modified());
    assert_eq!(app.unsaved_count(), 2);
    assert_eq!(app.last_level(), Some(Level::Warn));
    assert!(
        app.last_message()
            .unwrap_or_default()
            .contains("Save All cancelled"),
        "the cancel is reported: {:?}",
        app.last_message()
    );
}

#[test]
fn save_all_stops_at_a_later_deletion_conflict_and_keeps_the_rest_dirty() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let doomed_dir = scratch.path().join("doomed");
    fs::create_dir_all(&doomed_dir).expect("create doomed dir");
    let doomed = doomed_dir.join("doomed.txt");
    fs::write(&doomed, "doomed\n").expect("write doomed");
    let last = scratch.file("last.txt", "last\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &doomed);
    open(&mut app, &last);
    dirty(&mut app.buffers[0], "one ");
    dirty(&mut app.buffers[1], "two ");
    dirty(&mut app.buffers[2], "three ");

    // The file disappears after the buffer was loaded: this is now an external
    // deletion conflict, not a silent recreate/IO failure.
    fs::remove_dir_all(&doomed_dir).expect("remove doomed dir");

    app.execute(Command::SaveAll);

    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "one first\n",
        "earlier buffers stay saved"
    );
    assert!(
        app.buffers[1].is_modified(),
        "the blocked buffer stays dirty"
    );
    assert!(app.buffers[2].is_modified(), "later buffers stay dirty");
    assert_eq!(app.unsaved_count(), 2);
    assert_eq!(app.last_level(), Some(Level::Warn));
    let c = confirm(&mut app);
    assert!(
        c.prompt.contains("doomed.txt") && c.prompt.contains("deleted on disk"),
        "the conflict names the deleted buffer: {}",
        c.prompt
    );
}

#[test]
fn quit_all_saves_every_modified_buffer_and_exits() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    dirty(&mut app.buffers[0], "one ");
    dirty(&mut app.buffers[1], "two ");

    app.execute(Command::QuitAll);

    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "one first\n"
    );
    assert_eq!(
        fs::read_to_string(&second).expect("read second"),
        "two second\n"
    );
    assert_eq!(app.unsaved_count(), 0);
    assert!(!app.running, "Quit All exits after saving everything");
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn quit_all_saves_and_exits_when_confirm_unsaved_is_false() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "notes\n");
    let mut app = editor_with(scratch.path(), |cfg| {
        cfg.editor.confirm_unsaved = false;
    });
    open(&mut app, &path);
    dirty(app.active_doc_mut().unwrap(), "edited ");

    app.execute(Command::QuitAll);

    assert_eq!(
        fs::read_to_string(&path).expect("read notes"),
        "edited notes\n",
        "confirm_unsaved=false must not turn Quit All into discard"
    );
    assert_eq!(app.unsaved_count(), 0);
    assert!(!app.running);
}

#[test]
fn quit_all_with_all_buffers_clean_exits_without_writing() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);

    app.request_quit(true);

    assert!(!app.running);
    assert_eq!(fs::read_to_string(&first).expect("read first"), "first\n");
    assert_eq!(
        fs::read_to_string(&second).expect("read second"),
        "second\n"
    );
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn quit_all_external_conflict_does_not_exit_or_force_overwrite() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    dirty(&mut app.buffers[0], "mine ");
    dirty(&mut app.buffers[1], "mine ");

    fs::write(&first, "external first\n").expect("external write first");
    fs::write(&second, "external second\n").expect("external write second");

    app.request_quit(true);

    assert!(app.running, "a conflict must not quit with dirty buffers");
    assert_eq!(app.unsaved_count(), 2);
    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "external first\n",
        "the conflicting file keeps the other program's work"
    );
    assert_eq!(
        fs::read_to_string(&second).expect("read second"),
        "external second\n",
        "later buffers are not force-written either"
    );
    let c = confirm(&mut app);
    assert!(
        c.prompt.contains("first.txt"),
        "the blocking buffer is named: {}",
        c.prompt
    );

    // Accepting this one conflict writes that buffer after the explicit choice,
    // but the editor must remain running until the rest of the batch is clean.
    plain(&mut app, KeyCode::Char('y'));
    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "mine first\n"
    );
    assert!(
        app.running,
        "one accepted conflict is not a complete Quit All"
    );
    assert_eq!(app.unsaved_count(), 1);
    assert_eq!(
        fs::read_to_string(&second).expect("read second"),
        "external second\n"
    );
}

#[test]
fn quit_all_conflict_cancel_keeps_running_and_all_text_available() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    dirty(&mut app.buffers[0], "mine ");
    dirty(&mut app.buffers[1], "mine ");
    fs::write(&first, "external first\n").expect("external write first");

    app.request_quit(true);
    let _ = confirm(&mut app);

    // The conflict dialog defaults to Cancel.
    plain(&mut app, KeyCode::Enter);

    assert!(app.running);
    assert!(matches!(app.ui.overlay, Overlay::None));
    assert_eq!(app.unsaved_count(), 2);
    assert_eq!(app.buffers[0].text(), "mine first\n");
    assert_eq!(app.buffers[1].text(), "mine second\n");
    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "external first\n"
    );
}

#[test]
fn quit_all_saves_one_unnamed_buffer_and_exits() {
    let scratch = Scratch::new();
    let target = scratch.path().join("untitled-one.txt");
    let mut app = editor(scratch.path());
    type_str(&mut app, "scratch work");

    app.request_quit(true);

    assert!(app.running, "Save As is the decision that keeps it open");
    assert!(matches!(app.ui.overlay, Overlay::SaveAs(_)));
    assert_eq!(text(&app), "scratch work");

    type_save_as_path(&mut app, &target);

    assert_eq!(
        fs::read_to_string(&target).expect("read target"),
        "scratch work"
    );
    assert_eq!(app.unsaved_count(), 0);
    assert!(
        !app.running,
        "Quit All exits after the last Save As succeeds"
    );
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn quit_all_saves_multiple_unnamed_buffers_and_exits() {
    let scratch = Scratch::new();
    let first_target = scratch.path().join("untitled-first.txt");
    let second_target = scratch.path().join("untitled-second.txt");
    let mut app = editor(scratch.path());
    type_str(&mut app, "first work");
    app.new_buffer();
    type_str(&mut app, "second work");
    assert_eq!(app.buffers.len(), 2);
    assert_eq!(app.unsaved_count(), 2);

    app.request_quit(true);
    assert!(matches!(app.ui.overlay, Overlay::SaveAs(_)));
    assert_eq!(text(&app), "first work");
    type_save_as_path(&mut app, &first_target);

    assert!(app.running);
    assert!(
        matches!(app.ui.overlay, Overlay::SaveAs(_)),
        "the second unnamed buffer opens its own Save As"
    );
    assert_eq!(text(&app), "second work");
    assert_eq!(
        fs::read_to_string(&first_target).expect("read first target"),
        "first work"
    );

    type_save_as_path(&mut app, &second_target);

    assert_eq!(
        fs::read_to_string(&second_target).expect("read second target"),
        "second work"
    );
    assert_eq!(app.unsaved_count(), 0);
    assert!(!app.running);
}

#[test]
fn quit_all_unnamed_cancel_keeps_running_and_text() {
    let scratch = Scratch::new();
    let mut app = editor(scratch.path());
    type_str(&mut app, "scratch work");

    app.request_quit(true);
    assert!(matches!(app.ui.overlay, Overlay::SaveAs(_)));
    plain(&mut app, KeyCode::Esc);

    assert!(app.running);
    assert!(matches!(app.ui.overlay, Overlay::None));
    assert_eq!(text(&app), "scratch work");
    assert!(modified(&app));
    assert_eq!(app.active_doc().and_then(|d| d.path()), None);
    assert_eq!(app.last_level(), Some(Level::Warn));
    assert!(
        app.last_message()
            .unwrap_or_default()
            .contains("Quit All cancelled"),
        "the cancel is reported: {:?}",
        app.last_message()
    );
}

#[test]
fn quit_all_unnamed_write_failure_keeps_running_and_text() {
    let scratch = Scratch::new();
    let missing = scratch
        .path()
        .join("no-such-directory")
        .join("untitled.txt");
    let mut app = editor(scratch.path());
    type_str(&mut app, "scratch work");

    app.request_quit(true);
    assert!(matches!(app.ui.overlay, Overlay::SaveAs(_)));
    type_save_as_path(&mut app, &missing);

    assert!(app.running);
    assert!(matches!(app.ui.overlay, Overlay::None));
    assert_eq!(text(&app), "scratch work");
    assert!(modified(&app));
    assert_eq!(app.active_doc().and_then(|d| d.path()), None);
    assert_eq!(app.last_level(), Some(Level::Error));
    assert!(!missing.exists());
}

#[test]
fn quit_all_conflict_accept_then_unnamed_then_success() {
    let scratch = Scratch::new();
    let named = scratch.file("named.txt", "named\n");
    let target = scratch.path().join("after-conflict.txt");
    let mut app = editor(scratch.path());
    open(&mut app, &named);
    app.new_buffer();
    dirty(&mut app.buffers[0], "mine ");
    dirty(&mut app.buffers[1], "scratch");
    fs::write(&named, "external named\n").expect("external write");

    app.request_quit(true);
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));
    plain(&mut app, KeyCode::Char('y'));

    assert_eq!(
        fs::read_to_string(&named).expect("read named"),
        "mine named\n",
        "the explicitly accepted conflict is saved"
    );
    assert!(app.running, "the unnamed buffer is still unresolved");
    assert!(
        matches!(app.ui.overlay, Overlay::SaveAs(_)),
        "the batch continues to the unnamed buffer, got {:?}",
        app.ui.overlay.kind()
    );
    assert_eq!(text(&app), "scratch");

    type_save_as_path(&mut app, &target);

    assert_eq!(fs::read_to_string(&target).expect("read target"), "scratch");
    assert_eq!(app.unsaved_count(), 0);
    assert!(
        !app.running,
        "the batch exits only when everything is clean"
    );
}

#[test]
fn quit_all_conflict_reload_continues_and_exits() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    dirty(&mut app.buffers[0], "mine ");
    dirty(&mut app.buffers[1], "two ");
    fs::write(&first, "external first\n").expect("external write");

    app.request_quit(true);
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));
    // Default is Cancel; two steps left is "Reload from disk".
    plain(&mut app, KeyCode::Left); // Compare
    plain(&mut app, KeyCode::Left); // Reload from disk
    plain(&mut app, KeyCode::Enter);

    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "external first\n",
        "explicit reload adopts the disk text"
    );
    assert_eq!(app.buffers[0].text(), "external first\n");
    assert_eq!(
        fs::read_to_string(&second).expect("read second"),
        "two second\n",
        "the batch resumes after the explicit reload"
    );
    assert_eq!(app.unsaved_count(), 0);
    assert!(!app.running);
}

#[test]
fn ordinary_save_as_after_cancelled_quit_all_does_not_quit() {
    let scratch = Scratch::new();
    let target = scratch.path().join("ordinary-after-cancel.txt");
    let mut app = editor(scratch.path());
    type_str(&mut app, "scratch work");

    app.request_quit(true);
    plain(&mut app, KeyCode::Esc);
    assert!(app.running);

    save_as(&mut app, &target);

    assert!(app.running, "an ordinary Save As must not inherit Quit All");
    assert!(matches!(app.ui.overlay, Overlay::None));
    assert_eq!(
        fs::read_to_string(&target).expect("read target"),
        "scratch work"
    );
    assert_eq!(app.unsaved_count(), 0);
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(target.as_path())
    );
}

#[test]
fn quit_all_later_deletion_conflict_keeps_running_and_remaining_text() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let doomed_dir = scratch.path().join("doomed");
    fs::create_dir_all(&doomed_dir).expect("create doomed dir");
    let doomed = doomed_dir.join("doomed.txt");
    fs::write(&doomed, "doomed\n").expect("write doomed");
    let last = scratch.file("last.txt", "last\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &doomed);
    open(&mut app, &last);
    dirty(&mut app.buffers[0], "one ");
    dirty(&mut app.buffers[1], "two ");
    dirty(&mut app.buffers[2], "three ");
    fs::remove_dir_all(&doomed_dir).expect("remove doomed dir");

    app.request_quit(true);

    assert!(app.running, "a deletion conflict must not exit");
    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "one first\n",
        "earlier buffers remain saved"
    );
    assert_eq!(app.buffers[1].text(), "two doomed\n");
    assert_eq!(app.buffers[2].text(), "three last\n");
    assert_eq!(app.unsaved_count(), 2);
    let c = confirm(&mut app);
    assert!(
        c.prompt.contains("doomed.txt") && c.prompt.contains("deleted on disk"),
        "the conflict names the deleted buffer: {}",
        c.prompt
    );
}

#[test]
fn failed_quit_all_keeps_the_recovery_snapshot() {
    let scratch = Scratch::new();
    let data = scratch.path().join("data");
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = app_with_data(scratch.path(), &data, Config::default());
    open(&mut app, &first);
    open(&mut app, &second);
    dirty(&mut app.buffers[0], "one ");
    dirty(&mut app.buffers[1], "two ");
    app.snapshot_now();
    assert!(has_recovery_session(&data), "fixture snapshot was written");

    fs::write(&first, "external first\n").expect("external write");
    app.request_quit(true);

    assert!(app.running);
    assert!(
        has_recovery_session(&data),
        "a stopped Quit All is not a clean shutdown; the session stays"
    );
    assert_eq!(app.unsaved_count(), 2);
}

#[test]
fn normal_quit_save_all_chains_unnamed_buffer_and_can_be_cancelled() {
    let scratch = Scratch::new();
    let target = scratch.path().join("normal-quit-untitled.txt");
    let mut app = editor(scratch.path());
    type_str(&mut app, "scratch work");

    ctrl(&mut app, 'q');
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));
    plain(&mut app, KeyCode::Char('y')); // Save all and quit

    assert!(matches!(app.ui.overlay, Overlay::SaveAs(_)));
    assert!(app.running);
    plain(&mut app, KeyCode::Esc);
    assert!(app.running, "cancelling Save As cancels the normal quit");
    assert_eq!(text(&app), "scratch work");
    assert!(modified(&app));

    // Retry and finish: the same save-all chain exits after the name is chosen.
    ctrl(&mut app, 'q');
    plain(&mut app, KeyCode::Char('y'));
    assert!(matches!(app.ui.overlay, Overlay::SaveAs(_)));
    type_save_as_path(&mut app, &target);

    assert_eq!(
        fs::read_to_string(&target).expect("read target"),
        "scratch work"
    );
    assert_eq!(app.unsaved_count(), 0);
    assert!(!app.running);
}

#[test]
fn normal_quit_save_all_accepts_conflict_then_saves_later_buffer() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    dirty(&mut app.buffers[0], "mine ");
    dirty(&mut app.buffers[1], "two ");
    fs::write(&first, "external first\n").expect("external write");

    ctrl(&mut app, 'q');
    plain(&mut app, KeyCode::Char('y')); // Save all and quit
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));
    plain(&mut app, KeyCode::Char('y')); // accept this conflict

    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "mine first\n"
    );
    assert_eq!(
        fs::read_to_string(&second).expect("read second"),
        "two second\n",
        "the normal-quit save-all batch resumed after the conflict"
    );
    assert_eq!(app.unsaved_count(), 0);
    assert!(!app.running);
}

#[test]
fn normal_quit_save_all_conflict_cancel_keeps_running_and_text() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    dirty(&mut app.buffers[0], "mine ");
    dirty(&mut app.buffers[1], "two ");
    fs::write(&first, "external first\n").expect("external write");

    ctrl(&mut app, 'q');
    plain(&mut app, KeyCode::Char('y'));
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));
    plain(&mut app, KeyCode::Enter); // default Cancel in the conflict dialog

    assert!(app.running);
    assert!(matches!(app.ui.overlay, Overlay::None));
    assert_eq!(app.unsaved_count(), 2);
    assert_eq!(app.buffers[0].text(), "mine first\n");
    assert_eq!(app.buffers[1].text(), "two second\n");
    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "external first\n"
    );
}

#[test]
fn escaping_the_quit_prompt_does_not_quit_when_closing_the_last_tab() {
    let scratch = Scratch::new();
    let mut app = editor(scratch.path());
    type_str(&mut app, "scratch work");

    ctrl(&mut app, 'q');
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));
    plain(&mut app, KeyCode::Esc);

    ctrl(&mut app, 'w');
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));
    plain(&mut app, KeyCode::Right); // Save and close -> Discard changes
    plain(&mut app, KeyCode::Enter);

    assert!(
        app.running,
        "Esc on the Quit dialog must forget the quit intent"
    );
    assert_eq!(app.buffers.len(), 1);
    assert_eq!(app.active_doc().and_then(|d| d.path()), None);
}

#[test]
fn save_all_conflict_cancel_does_not_leave_a_save_all_batch_pending() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    dirty(&mut app.buffers[0], "one ");
    dirty(&mut app.buffers[1], "two ");
    fs::write(&first, "external first\n").expect("external write");

    app.execute(Command::SaveAll);
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));

    plain(&mut app, KeyCode::Enter); // default Cancel

    assert!(matches!(app.ui.overlay, Overlay::None));
    assert_eq!(app.unsaved_count(), 2);
    assert_eq!(
        app.last_message(),
        Some("Save cancelled"),
        "a conflict stop is not a pending Save All batch; only the dialog cancelled"
    );
}

#[test]
fn quit_all_accepts_multiple_conflicts_and_exits() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    dirty(&mut app.buffers[0], "one ");
    dirty(&mut app.buffers[1], "two ");
    fs::write(&first, "external first\n").expect("external write first");
    fs::write(&second, "external second\n").expect("external write second");

    app.request_quit(true);
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));
    plain(&mut app, KeyCode::Char('y')); // accept first

    assert!(app.running, "the second conflict still has to be decided");
    let c = confirm(&mut app);
    assert!(
        c.prompt.contains("second.txt"),
        "the next conflict names its own buffer: {}",
        c.prompt
    );
    plain(&mut app, KeyCode::Char('y')); // accept second

    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "one first\n"
    );
    assert_eq!(
        fs::read_to_string(&second).expect("read second"),
        "two second\n"
    );
    assert_eq!(app.unsaved_count(), 0);
    assert!(!app.running);
}
