//! P0/P1 regressions for Save As.
//!
//! Save As used to bind the buffer to the destination and force-write it before
//! checking whether the destination already existed. The contract now under
//! test is transactional:
//!
//! * an existing distinct destination requires an explicit confirmation whose
//!   default is Cancel;
//! * nothing — path, watch, dirty flag, bytes — changes before the destination
//!   write succeeds;
//! * a destination changed after the confirmation was requested is a conflict,
//!   not a force overwrite;
//! * a same-file Save As is an ordinary save, with no overwrite prompt;
//! * an untitled Save-and-close opens Save As and closes only after success.
//!
//! These tests drive the real prompts and the real `save_to_path` path.

mod common;

use std::fs;
use std::path::Path;

use common::*;
use crossterm::event::KeyCode;
use vibe::buffer::TxKind;
use vibe::filesystem::SaveFailureStage;
use vibe::ui::{Confirm, Overlay};

fn confirm(app: &mut vibe::app::App) -> &Confirm {
    match &app.ui.overlay {
        Overlay::Confirm(c) => c,
        other => panic!("expected a confirmation, got {:?}", other.kind()),
    }
}

fn dirty(doc: &mut vibe::buffer::Document, text: &str) {
    doc.replace_range(0, 0, text, TxKind::Other);
}

fn temp_files(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .expect("read scratch dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.contains("vibe-tmp"))
        .collect()
}

#[test]
fn save_as_over_an_existing_destination_requires_confirmation() {
    let scratch = Scratch::new();
    let source = scratch.file("source.txt", "source\n");
    let destination = scratch.file("destination.txt", "precious destination\n");
    let mut app = editor(scratch.path());
    open(&mut app, &source);
    ctrl(&mut app, KeyCode::End);
    type_str(&mut app, " edited");

    save_as(&mut app, &destination);

    assert_eq!(
        fs::read_to_string(&destination).expect("read destination"),
        "precious destination\n",
        "Save As must not overwrite an existing file before the user confirms"
    );
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(source.as_path()),
        "a save that has not happened must not move the buffer"
    );
    assert!(modified(&app), "the buffer was not saved");
    let c = confirm(&mut app);
    assert_eq!(c.items, ["Overwrite", "Cancel"]);
    assert_eq!(c.selected, 1, "Cancel is the default choice");
    assert!(
        c.prompt.contains("destination.txt"),
        "the prompt names the destination: {}",
        c.prompt
    );

    // Enter takes the default (Cancel).
    plain(&mut app, KeyCode::Enter);
    assert_eq!(
        fs::read_to_string(&destination).expect("read destination"),
        "precious destination\n",
        "cancelling must leave the destination untouched"
    );
    assert_eq!(
        fs::read_to_string(&source).expect("read source"),
        "source\n",
        "cancelling must leave the original untouched"
    );
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(source.as_path())
    );
    assert!(modified(&app));
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn accepting_an_existing_destination_writes_and_adopts_it() {
    let scratch = Scratch::new();
    let source = scratch.file("source.txt", "source\n");
    let destination = scratch.file("destination.txt", "old destination\n");
    let mut app = editor(scratch.path());
    open(&mut app, &source);
    dirty(app.active_doc_mut().unwrap(), "edited ");

    save_as(&mut app, &destination);
    // Left from Cancel lands on Overwrite.
    plain(&mut app, KeyCode::Left);
    plain(&mut app, KeyCode::Enter);

    assert_eq!(
        fs::read_to_string(&destination).expect("read destination"),
        "edited source\n",
        "the confirmed overwrite writes the buffer"
    );
    assert_eq!(
        fs::read_to_string(&source).expect("read source"),
        "source\n",
        "the original file stays as it was"
    );
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(destination.as_path()),
        "a successful Save As adopts the destination"
    );
    assert!(!modified(&app), "dirty is cleared only after success");
    assert!(matches!(app.ui.overlay, Overlay::None));
    assert!(temp_files(scratch.path()).is_empty());
}

#[test]
fn a_late_destination_change_after_confirmation_is_a_conflict() {
    let scratch = Scratch::new();
    let source = scratch.file("source.txt", "source\n");
    let destination = scratch.file("destination.txt", "old destination\n");
    let mut app = editor(scratch.path());
    open(&mut app, &source);
    dirty(app.active_doc_mut().unwrap(), "edited ");

    save_as(&mut app, &destination);
    let _ = confirm(&mut app);

    // Another program writes the destination while the question is on screen.
    // The new text is the same length, so only the timestamp can reveal it.
    fs::write(&destination, "new destination\n").expect("late external write");

    plain(&mut app, KeyCode::Char('y')); // accept the overwrite

    assert_eq!(
        fs::read_to_string(&destination).expect("read destination"),
        "new destination\n",
        "a destination changed after confirmation must not be overwritten"
    );
    assert_eq!(
        fs::read_to_string(&source).expect("read source"),
        "source\n"
    );
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(source.as_path()),
        "the conflict leaves the buffer bound to its original file"
    );
    assert!(modified(&app), "the conflict leaves the buffer dirty");
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn a_failed_save_as_keeps_the_original_path_and_file() {
    let scratch = Scratch::new();
    let source = scratch.file("source.txt", "source\n");
    let missing = scratch.path().join("no-such-directory").join("copy.txt");
    let mut app = editor(scratch.path());
    open(&mut app, &source);
    ctrl(&mut app, KeyCode::End);
    type_str(&mut app, " edited");

    save_as(&mut app, &missing);

    assert_eq!(
        app.last_level(),
        Some(vibe::ui::Level::Error),
        "saving into a missing directory must report the failure"
    );
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(source.as_path()),
        "a failed Save As must leave the buffer bound to the file it still owns"
    );
    assert!(
        modified(&app),
        "the failed save must leave the buffer dirty"
    );
    assert_eq!(
        fs::read_to_string(&source).expect("read source"),
        "source\n",
        "the original file must be untouched by a failed Save As"
    );
    assert!(!missing.exists(), "no destination was created");
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn a_write_failure_after_confirmation_leaves_the_destination_intact() {
    let scratch = Scratch::new();
    let source = scratch.file("source.txt", "source\n");
    let destination = scratch.file("destination.txt", "precious destination\n");

    let mut app = editor(scratch.path());
    open(&mut app, &source);
    dirty(app.active_doc_mut().unwrap(), "edited ");

    save_as(&mut app, &destination);
    let _ = confirm(&mut app);

    // App-level one-shot seam: the next save fails at write, after the
    // overwrite was confirmed and without permissions/root.
    app.inject_save_failure(SaveFailureStage::Write);
    plain(&mut app, KeyCode::Char('y'));

    assert_eq!(app.last_level(), Some(vibe::ui::Level::Error));
    assert_eq!(
        fs::read_to_string(&destination).expect("read destination"),
        "precious destination\n",
        "a failed confirmed overwrite must leave the destination intact"
    );
    assert_eq!(
        fs::read_to_string(&source).expect("read source"),
        "source\n"
    );
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(source.as_path())
    );
    assert!(modified(&app));
    assert!(temp_files(scratch.path()).is_empty());
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn save_as_to_the_same_path_is_an_ordinary_save() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "one\n");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    dirty(app.active_doc_mut().unwrap(), "edited ");

    save_as(&mut app, &path);

    assert!(
        matches!(app.ui.overlay, Overlay::None),
        "saving a file to itself must not ask to overwrite itself"
    );
    assert_eq!(
        fs::read_to_string(&path).expect("read file"),
        "edited one\n"
    );
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(path.as_path())
    );
    assert!(!modified(&app));
}

#[test]
fn save_as_to_an_equivalent_canonical_path_is_an_ordinary_save() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "one\n");
    let equivalent = scratch.path().join(".").join("notes.txt");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    dirty(app.active_doc_mut().unwrap(), "edited ");

    save_as(&mut app, &equivalent);

    assert!(
        matches!(app.ui.overlay, Overlay::None),
        "a path that resolves to the same file is not a new destination"
    );
    assert_eq!(
        fs::read_to_string(&path).expect("read file"),
        "edited one\n"
    );
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(path.as_path()),
        "the buffer keeps the path it already had"
    );
    assert!(!modified(&app));
}

#[test]
fn save_as_to_a_directory_fails_without_retargeting() {
    let scratch = Scratch::new();
    let source = scratch.file("source.txt", "source\n");
    let directory = scratch.path().join("a-directory");
    fs::create_dir(&directory).expect("create directory");
    let mut app = editor(scratch.path());
    open(&mut app, &source);
    dirty(app.active_doc_mut().unwrap(), "edited ");

    save_as(&mut app, &directory);

    assert_eq!(app.last_level(), Some(vibe::ui::Level::Error));
    assert!(
        matches!(app.ui.overlay, Overlay::None),
        "a directory is not an overwrite question"
    );
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(source.as_path())
    );
    assert!(modified(&app));
    assert!(directory.is_dir(), "the directory is untouched");
}

#[test]
fn save_as_carries_encoding_and_eol_to_the_new_path() {
    let scratch = Scratch::new();
    let source = scratch.path().join("utf16.txt");
    let mut bytes = vec![0xFF, 0xFE];
    for unit in "one\r\ntwo\r\n".encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(&source, &bytes).expect("write utf16 fixture");
    let destination = scratch.path().join("utf16-copy.txt");

    let mut app = editor(scratch.path());
    open(&mut app, &source);
    save_as(&mut app, &destination);

    assert_eq!(
        fs::read(&destination).expect("read destination"),
        bytes,
        "Save As must keep the UTF-16 LE BOM and CRLF convention"
    );
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(destination.as_path()),
        "a successful Save As adopts the new path"
    );
}

#[test]
fn untitled_save_and_close_saves_then_closes_only_that_tab() {
    let scratch = Scratch::new();
    let named = scratch.file("named.txt", "named\n");
    let target = scratch.path().join("untitled-work.txt");
    let mut app = editor(scratch.path());
    open(&mut app, &named);
    app.new_buffer();
    type_str(&mut app, "untitled work");
    assert_eq!(app.buffers.len(), 2);

    ctrl(&mut app, 'w');
    // The default Close choice is "Save and close".
    plain(&mut app, KeyCode::Enter);
    assert!(
        matches!(app.ui.overlay, Overlay::SaveAs(_)),
        "saving an untitled buffer must open Save As, got {:?}",
        app.ui.overlay.kind()
    );
    assert_eq!(app.buffers.len(), 2, "the tab is still open");

    type_save_as_path(&mut app, &target);

    assert_eq!(
        fs::read_to_string(&target).expect("read target"),
        "untitled work"
    );
    assert_eq!(app.buffers.len(), 1, "only the intended tab closed");
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(named.as_path()),
        "the named tab remains"
    );
    assert_eq!(app.unsaved_count(), 0);
}

#[test]
fn cancelling_untitled_save_and_close_keeps_the_tab_and_clears_the_pending_close() {
    let scratch = Scratch::new();
    let named = scratch.file("named.txt", "named\n");
    let mut app = editor(scratch.path());
    open(&mut app, &named);
    app.new_buffer();
    type_str(&mut app, "untitled work");

    ctrl(&mut app, 'w');
    plain(&mut app, KeyCode::Enter); // Save and close
    assert!(matches!(app.ui.overlay, Overlay::SaveAs(_)));
    plain(&mut app, KeyCode::Esc);

    assert_eq!(app.buffers.len(), 2);
    assert_eq!(text(&app), "untitled work");
    assert!(modified(&app));
    assert!(matches!(app.ui.overlay, Overlay::None));

    // A later ordinary Save As must not close the tab because of the old intent.
    let later = scratch.path().join("later.txt");
    save_as(&mut app, &later);
    assert_eq!(app.buffers.len(), 2, "the cancelled close stayed cancelled");
    assert_eq!(
        fs::read_to_string(&later).expect("read later"),
        "untitled work"
    );
}

#[test]
fn failed_untitled_save_and_close_keeps_the_tab_open_and_dirty() {
    let scratch = Scratch::new();
    let named = scratch.file("named.txt", "named\n");
    let missing = scratch
        .path()
        .join("no-such-directory")
        .join("untitled.txt");
    let mut app = editor(scratch.path());
    open(&mut app, &named);
    app.new_buffer();
    type_str(&mut app, "untitled work");

    ctrl(&mut app, 'w');
    plain(&mut app, KeyCode::Enter); // Save and close
    assert!(matches!(app.ui.overlay, Overlay::SaveAs(_)));
    type_save_as_path(&mut app, &missing);

    assert_eq!(app.last_level(), Some(vibe::ui::Level::Error));
    assert_eq!(app.buffers.len(), 2, "a failed save must not close the tab");
    assert_eq!(text(&app), "untitled work");
    assert_eq!(app.active_doc().and_then(|d| d.path()), None);
    assert!(modified(&app), "the failed save leaves the buffer dirty");
    assert!(!missing.exists());
}

#[test]
fn untitled_save_and_close_over_an_existing_file_waits_for_confirmation() {
    let scratch = Scratch::new();
    let named = scratch.file("named.txt", "named\n");
    let destination = scratch.file("taken.txt", "keep me\n");
    let mut app = editor(scratch.path());
    open(&mut app, &named);
    app.new_buffer();
    type_str(&mut app, "untitled work");

    ctrl(&mut app, 'w');
    plain(&mut app, KeyCode::Enter); // Save and close
    type_save_as_path(&mut app, &destination);

    assert!(
        matches!(app.ui.overlay, Overlay::Confirm(_)),
        "the existing destination is confirmed before anything is written"
    );
    assert_eq!(app.buffers.len(), 2, "the tab is still open");
    assert_eq!(
        fs::read_to_string(&destination).expect("read destination"),
        "keep me\n"
    );

    // Default is Cancel.
    plain(&mut app, KeyCode::Enter);
    assert_eq!(app.buffers.len(), 2);
    assert_eq!(text(&app), "untitled work");
    assert_eq!(
        fs::read_to_string(&destination).expect("read destination"),
        "keep me\n"
    );

    // Retry and accept: now the save happens and only then does the tab close.
    ctrl(&mut app, 'w');
    plain(&mut app, KeyCode::Enter);
    type_save_as_path(&mut app, &destination);
    plain(&mut app, KeyCode::Char('y'));

    assert_eq!(
        fs::read_to_string(&destination).expect("read destination"),
        "untitled work"
    );
    assert_eq!(app.buffers.len(), 1);
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(named.as_path())
    );
}

#[test]
fn escaping_the_overwrite_prompt_cancels_the_untitled_close_intent() {
    let scratch = Scratch::new();
    let named = scratch.file("named.txt", "named\n");
    let destination = scratch.file("taken.txt", "keep me\n");
    let later = scratch.path().join("later.txt");
    let mut app = editor(scratch.path());
    open(&mut app, &named);
    app.new_buffer();
    type_str(&mut app, "untitled work");

    ctrl(&mut app, 'w');
    plain(&mut app, KeyCode::Enter); // Save and close
    type_save_as_path(&mut app, &destination);
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));

    plain(&mut app, KeyCode::Esc);

    assert!(matches!(app.ui.overlay, Overlay::None));
    assert_eq!(app.buffers.len(), 2);
    assert_eq!(text(&app), "untitled work");
    assert_eq!(
        fs::read_to_string(&destination).expect("read destination"),
        "keep me\n"
    );

    // The cancelled close must not fire from a later, ordinary Save As.
    save_as(&mut app, &later);
    assert_eq!(app.buffers.len(), 2);
    assert_eq!(
        fs::read_to_string(&later).expect("read later"),
        "untitled work"
    );
}

fn close_save(app: &mut vibe::app::App) {
    ctrl(app, 'w');
    // The default Close choice is "Save and close".
    plain(app, KeyCode::Enter);
}

#[test]
fn named_save_and_close_over_an_external_change_closes_after_explicit_overwrite() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    app.focus_buffer(0);
    dirty(app.active_doc_mut().unwrap(), "mine ");
    fs::write(&first, "external first\n").expect("external write");

    close_save(&mut app);
    assert!(
        matches!(app.ui.overlay, Overlay::Confirm(_)),
        "the external change pauses the close"
    );
    assert_eq!(app.buffers.len(), 2, "nothing closes before the decision");

    plain(&mut app, KeyCode::Char('y')); // explicit Overwrite

    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "mine first\n"
    );
    assert_eq!(app.buffers.len(), 1, "only the intended tab closes");
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(second.as_path())
    );
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn named_save_and_close_conflict_cancel_keeps_the_tab_and_clears_the_intent() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let later = scratch.path().join("later.txt");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    app.focus_buffer(0);
    dirty(app.active_doc_mut().unwrap(), "mine ");
    fs::write(&first, "external first\n").expect("external write");

    close_save(&mut app);
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));
    plain(&mut app, KeyCode::Enter); // default Cancel

    assert!(matches!(app.ui.overlay, Overlay::None));
    assert_eq!(app.buffers.len(), 2);
    assert_eq!(app.buffers[0].text(), "mine first\n");
    assert!(app.buffers[0].is_modified());
    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "external first\n"
    );

    // An unrelated ordinary Save As must not inherit the cancelled close.
    save_as(&mut app, &later);
    assert_eq!(app.buffers.len(), 2, "the cancelled close stayed cancelled");
    assert_eq!(
        fs::read_to_string(&later).expect("read later"),
        "mine first\n"
    );
}

#[test]
fn named_save_and_close_conflict_reload_keeps_the_tab_open() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    app.focus_buffer(0);
    dirty(app.active_doc_mut().unwrap(), "mine ");
    fs::write(&first, "external first\n").expect("external write");

    close_save(&mut app);
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));
    plain(&mut app, KeyCode::Left); // Compare
    plain(&mut app, KeyCode::Left); // Reload from disk
    plain(&mut app, KeyCode::Enter);

    assert_eq!(app.buffers.len(), 2, "reload is not a close");
    assert_eq!(app.buffers[0].text(), "external first\n");
    assert!(!app.buffers[0].is_modified());
    assert_eq!(
        fs::read_to_string(&first).expect("read first"),
        "external first\n"
    );
}

#[test]
fn named_save_and_close_conflict_write_failure_keeps_the_tab_open() {
    let scratch = Scratch::new();
    let subdir = scratch.path().join("subdir");
    fs::create_dir_all(&subdir).expect("create subdir");
    let first = subdir.join("first.txt");
    fs::write(&first, "first\n").expect("write first");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    app.focus_buffer(0);
    dirty(app.active_doc_mut().unwrap(), "mine ");
    fs::write(&first, "external first\n").expect("external write");

    close_save(&mut app);
    assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));

    // The write can no longer create its sibling temp file.
    fs::remove_dir_all(&subdir).expect("remove subdir");
    plain(&mut app, KeyCode::Char('y'));

    assert!(app.running);
    assert_eq!(app.buffers.len(), 2, "a failed save does not close the tab");
    assert_eq!(app.buffers[0].text(), "mine first\n");
    assert!(app.buffers[0].is_modified());
    assert_eq!(app.last_level(), Some(vibe::ui::Level::Error));
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn save_as_to_a_dangling_symlink_publishes_the_target_and_keeps_the_link() {
    #[cfg(unix)]
    {
        use std::path::PathBuf;

        fn temps(dir: &Path) -> Vec<PathBuf> {
            fs::read_dir(dir)
                .expect("read dir")
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .map(|name| name.to_string_lossy().contains("vibe-tmp"))
                        .unwrap_or(false)
                })
                .collect()
        }

        let scratch = Scratch::new();
        let source = scratch.file("source.txt", "source\n");
        let link_dir = scratch.path().join("links");
        let target_dir = scratch.path().join("targets");
        fs::create_dir(&link_dir).expect("link dir");
        fs::create_dir(&target_dir).expect("target dir");
        let target = target_dir.join("new-target.txt");
        let link = link_dir.join("link.txt");
        std::os::unix::fs::symlink(&target, &link).expect("dangling symlink");
        let mut app = editor(scratch.path());
        open(&mut app, &source);
        dirty(app.active_doc_mut().unwrap(), "edited ");

        save_as(&mut app, &link);

        assert!(
            matches!(app.ui.overlay, Overlay::None),
            "a dangling target is absent, so this is a new-destination save"
        );
        assert_eq!(
            fs::read_to_string(&target).expect("target"),
            "edited source\n"
        );
        assert!(
            fs::symlink_metadata(&link)
                .expect("stat link")
                .file_type()
                .is_symlink(),
            "the link survives the new publication"
        );
        assert_eq!(
            app.active_doc().and_then(|d| d.path()),
            Some(link.as_path())
        );
        assert!(!modified(&app));
        assert!(temps(&link_dir).is_empty());
        assert!(temps(&target_dir).is_empty());
    }
}

#[test]
fn new_save_as_publication_conflict_does_not_adopt_the_destination() {
    let scratch = Scratch::new();
    let source = scratch.file("source.txt", "source\n");
    let target = scratch.path().join("raced-new.txt");
    let mut app = editor(scratch.path());
    open(&mut app, &source);
    dirty(app.active_doc_mut().unwrap(), "edited ");

    app.save_active(true);
    ctrl(&mut app, 'u');
    for ch in target.to_string_lossy().chars() {
        plain(&mut app, KeyCode::Char(ch));
    }
    app.inject_save_failure(SaveFailureStage::HardLink);
    plain(&mut app, KeyCode::Enter);

    assert_eq!(app.last_level(), Some(vibe::ui::Level::Error));
    let message = app.last_message().unwrap_or_default();
    assert!(message.contains("already exists"), "actionable: {message}");
    assert!(message.contains("not overwritten"), "actionable: {message}");
    assert!(
        !target.exists(),
        "the competing destination is not replaced"
    );
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(source.as_path()),
        "a failed new publication does not rebind the buffer"
    );
    assert!(modified(&app));
    assert!(matches!(app.ui.overlay, Overlay::None));
}
