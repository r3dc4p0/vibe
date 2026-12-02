//! External-change routes: deletion, appearance at a new path, late overwrite
//! races, and the read-only Compare snapshot.

mod common;

use common::*;
use crossterm::event::KeyCode;
use std::fs;
use vibe::app::App;
use vibe::filesystem::{Encoding, Eol};
use vibe::ui::{Confirm, Overlay};

fn confirm(app: &mut App) -> &Confirm {
    match &app.ui.overlay {
        Overlay::Confirm(c) => c,
        other => panic!("expected a confirmation, got {:?}", other.kind()),
    }
}

fn choose(app: &mut App, choice: usize) {
    // External-conflict menus open on Cancel (index 3).
    for _ in choice..3 {
        plain(app, KeyCode::Left);
    }
    plain(app, KeyCode::Enter);
}

fn utf16le_crlf(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

#[test]
fn deleted_dirty_file_cancel_keeps_text_then_overwrite_recreates() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "one\n");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    ctrl(&mut app, KeyCode::End);
    type_str(&mut app, " two");
    fs::remove_file(&path).expect("delete file");

    ctrl(&mut app, 's');
    let c = confirm(&mut app);
    assert_eq!(
        c.items,
        ["Overwrite", "Reload from disk", "Compare", "Cancel"]
    );
    assert_eq!(c.selected, 3, "Cancel is the default");
    assert!(c.prompt.contains("deleted on disk"), "{}", c.prompt);
    plain(&mut app, KeyCode::Enter);

    assert!(!path.exists(), "Cancel must not recreate the file");
    assert_eq!(text(&app), "one\n two");
    assert!(modified(&app));
    assert_eq!(
        app.active_doc().and_then(|d| d.path()),
        Some(path.as_path())
    );

    ctrl(&mut app, 's');
    plain(&mut app, KeyCode::Char('y')); // explicit Overwrite
    assert_eq!(
        fs::read_to_string(&path).expect("recreated file"),
        "one\n two"
    );
    assert!(!modified(&app));
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn deleted_dirty_file_overwrite_aborts_if_the_file_reappears() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "one\n");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    type_str(&mut app, "mine ");
    fs::remove_file(&path).expect("delete file");

    ctrl(&mut app, 's');
    let _ = confirm(&mut app);
    fs::write(&path, "external again\n").expect("reappear");

    plain(&mut app, KeyCode::Char('y'));

    assert_eq!(
        fs::read_to_string(&path).expect("external file"),
        "external again\n",
        "the file that reappeared is not clobbered"
    );
    assert_eq!(text(&app), "mine one\n");
    assert!(modified(&app));
    assert_eq!(app.last_level(), Some(vibe::ui::Level::Error));
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn deleted_dirty_quit_all_cancel_keeps_running_then_overwrite_exits() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "one\n");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    type_str(&mut app, "mine ");
    fs::remove_file(&path).expect("delete file");

    app.request_quit(true);
    let _ = confirm(&mut app);
    plain(&mut app, KeyCode::Enter); // Cancel

    assert!(app.running);
    assert!(!path.exists());
    assert_eq!(text(&app), "mine one\n");
    assert!(modified(&app));

    app.request_quit(true);
    let _ = confirm(&mut app);
    plain(&mut app, KeyCode::Char('y')); // Overwrite and continue quit

    assert_eq!(fs::read_to_string(&path).expect("recreated"), "mine one\n");
    assert_eq!(app.unsaved_count(), 0);
    assert!(!app.running);
}

#[test]
fn file_appearing_at_a_previously_missing_path_is_a_conflict() {
    let scratch = Scratch::new();
    let path = scratch.path().join("brand-new.txt");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    type_str(&mut app, "mine");
    fs::write(&path, "external\n").expect("external create");

    ctrl(&mut app, 's');
    let c = confirm(&mut app);
    assert!(c.prompt.contains("changed on disk"), "{}", c.prompt);
    plain(&mut app, KeyCode::Enter); // Cancel
    assert_eq!(fs::read_to_string(&path).unwrap(), "external\n");
    assert_eq!(text(&app), "mine");
    assert!(modified(&app));

    ctrl(&mut app, 's');
    plain(&mut app, KeyCode::Char('y'));
    assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
    assert!(!modified(&app));
}

#[test]
fn missing_to_missing_still_creates_a_new_file() {
    let scratch = Scratch::new();
    let path = scratch.path().join("new.txt");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    type_str(&mut app, "hello");

    ctrl(&mut app, 's');

    assert!(matches!(app.ui.overlay, Overlay::None));
    assert_eq!(fs::read_to_string(&path).unwrap(), "hello");
    assert!(!modified(&app));
}

#[test]
fn reload_missing_file_keeps_the_last_in_memory_copy() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "one\n");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    type_str(&mut app, "mine ");
    fs::remove_file(&path).expect("delete file");

    ctrl(&mut app, 's');
    let _ = confirm(&mut app);
    choose(&mut app, 1); // Reload from disk

    assert!(!path.exists());
    assert_eq!(text(&app), "mine one\n");
    assert!(modified(&app));
    assert_eq!(app.last_level(), Some(vibe::ui::Level::Error));
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn compare_modified_disk_is_read_only_and_cleans_up() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "one\n");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    type_str(&mut app, "mine ");
    fs::write(&path, "disk changed\n").expect("external write");
    let before_buffers = app.buffers.len();

    ctrl(&mut app, 's');
    let _ = confirm(&mut app);
    choose(&mut app, 2); // Compare

    assert!(app.diff.is_some(), "comparison opens");
    let view = app.diff.as_ref().unwrap();
    assert!(
        view.left_label.starts_with("Unsaved:"),
        "{}",
        view.left_label
    );
    assert!(
        view.right_label.starts_with("Disk:"),
        "{}",
        view.right_label
    );
    let right = view.right;
    assert_eq!(app.buffers[right].text(), "disk changed\n");
    assert_eq!(text(&app), "mine one\n", "the dirty buffer is unchanged");
    assert!(modified(&app));
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "disk changed\n",
        "the disk file is unchanged"
    );
    assert_eq!(app.buffers.len(), before_buffers + 1);

    plain(&mut app, KeyCode::Esc);

    assert!(app.diff.is_none());
    assert_eq!(app.buffers.len(), before_buffers, "snapshot buffer cleaned");
    assert_eq!(text(&app), "mine one\n");
    assert!(modified(&app));
    assert!(app.running);
}

#[test]
fn compare_missing_disk_labels_the_snapshot_and_keeps_quit_running() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "one\n");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    type_str(&mut app, "mine ");
    fs::remove_file(&path).expect("delete file");

    app.request_quit(true);
    let _ = confirm(&mut app);
    choose(&mut app, 2); // Compare

    assert!(app.diff.is_some());
    let view = app.diff.as_ref().unwrap();
    assert!(
        view.right_label.starts_with("Missing on disk:"),
        "{}",
        view.right_label
    );
    assert_eq!(app.buffers[view.right].text(), "");
    assert!(app.running, "Quit All must not continue through Compare");
    assert_eq!(text(&app), "mine one\n");
    assert!(modified(&app));
    assert!(!path.exists());

    plain(&mut app, KeyCode::Esc);
    assert!(app.running);
    assert!(app.diff.is_none());
    assert_eq!(text(&app), "mine one\n");
    assert!(modified(&app));
    assert!(!path.exists());
}

#[test]
fn compare_snapshot_uses_decoded_text_and_keeps_encoding() {
    let scratch = Scratch::new();
    let path = scratch.path().join("utf16.txt");
    fs::write(&path, utf16le_crlf("one\r\ntwo\r\n")).expect("utf16 fixture");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    type_str(&mut app, "mine ");
    let external = utf16le_crlf("disk\r\nthree\r\n");
    fs::write(&path, &external).expect("external utf16 write");

    ctrl(&mut app, 's');
    let _ = confirm(&mut app);
    choose(&mut app, 2);

    let view = app.diff.as_ref().expect("diff");
    let snapshot = &app.buffers[view.right];
    assert_eq!(snapshot.text(), "disk\nthree\n");
    assert_eq!(snapshot.encoding(), Encoding::Utf16Le);
    assert_eq!(snapshot.eol(), Eol::CrLf);
    assert!(snapshot.bom());
    assert_eq!(fs::read(&path).unwrap(), external, "disk bytes unchanged");
}

#[test]
fn comparison_snapshot_has_its_loaded_disk_baseline() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "one\n");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    type_str(&mut app, "mine ");
    fs::write(&path, "disk changed\n").expect("external write");

    ctrl(&mut app, 's');
    let _ = confirm(&mut app);
    choose(&mut app, 2);
    let right = app.diff.as_ref().expect("diff").right;
    app.focus_buffer(right);

    // Saving the unchanged point-in-time copy is not a phantom "appeared file"
    // conflict: its baseline is the load that populated the comparison. The
    // command layer refuses Save while the view is open, so this exercises the
    // save path itself rather than the key route.
    app.save_active(false);
    assert!(matches!(app.ui.overlay, Overlay::None));
    assert_eq!(fs::read_to_string(&path).unwrap(), "disk changed\n");

    // A later external write is still a real conflict and Cancel preserves it.
    fs::write(&path, "newer external write\n").expect("newer external write");
    app.save_active(false);
    let _ = confirm(&mut app);
    plain(&mut app, KeyCode::Enter);
    assert_eq!(fs::read_to_string(&path).unwrap(), "newer external write\n");
    assert_eq!(app.buffers[right].text(), "disk changed\n");
}

#[test]
fn second_external_change_after_the_prompt_aborts_overwrite() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "one\n");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    type_str(&mut app, "mine ");
    fs::write(&path, "changed once\n").expect("first external write");

    ctrl(&mut app, 's');
    let _ = confirm(&mut app);
    fs::write(&path, "changed twice\n").expect("second external write");

    plain(&mut app, KeyCode::Char('y'));

    assert_eq!(fs::read_to_string(&path).unwrap(), "changed twice\n");
    assert_eq!(text(&app), "mine one\n");
    assert!(modified(&app));
    assert_eq!(app.last_level(), Some(vibe::ui::Level::Error));
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn compare_from_named_save_and_close_keeps_the_tab_open() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    app.focus_buffer(0);
    type_str(&mut app, "mine ");
    fs::write(&first, "external first\n").expect("external write");

    ctrl(&mut app, 'w');
    plain(&mut app, KeyCode::Enter); // Save and close
    let _ = confirm(&mut app);
    choose(&mut app, 2); // Compare instead of deciding

    assert!(app.diff.is_some());
    assert_eq!(app.buffers.len(), 3, "two user buffers plus the snapshot");
    plain(&mut app, KeyCode::Esc);

    assert!(app.diff.is_none());
    assert_eq!(app.buffers.len(), 2, "the close intent did not fire");
    assert_eq!(app.buffers[0].text(), "mine first\n");
    assert!(app.buffers[0].is_modified());
    assert!(app.running);
}

#[test]
fn ordinary_save_post_check_replacement_fails_even_without_warnings() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "sentinel\n");
    let mut app = editor_with(scratch.path(), |cfg| {
        cfg.files.warn_external_change = false;
    });
    open(&mut app, &path);
    type_str(&mut app, "mine ");

    // Simulate the destination changing after the conflict-check snapshot but
    // before the final replacement check.
    app.inject_save_failure(vibe::filesystem::SaveFailureStage::Snapshot);
    ctrl(&mut app, 's');

    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "sentinel\n",
        "the destination sentinel is untouched"
    );
    assert_eq!(text(&app), "mine sentinel\n");
    assert!(modified(&app), "the buffer keeps its unsaved state");
    assert_eq!(app.last_level(), Some(vibe::ui::Level::Error));
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn ordinary_save_post_check_creation_fails_even_without_warnings() {
    let scratch = Scratch::new();
    let path = scratch.path().join("new.txt");
    let mut app = editor_with(scratch.path(), |cfg| {
        cfg.files.warn_external_change = false;
    });
    open(&mut app, &path);
    type_str(&mut app, "mine");

    // A file appearing between the absent check and hard-link publication.
    app.inject_save_failure(vibe::filesystem::SaveFailureStage::HardLink);
    ctrl(&mut app, 's');

    assert!(!path.exists(), "no destination is clobbered or created");
    assert_eq!(text(&app), "mine");
    assert!(modified(&app));
    assert_eq!(app.last_level(), Some(vibe::ui::Level::Error));
    assert!(
        app.last_message()
            .unwrap_or_default()
            .contains("already exists"),
        "actionable publication conflict: {:?}",
        app.last_message()
    );
    assert!(matches!(app.ui.overlay, Overlay::None));
}

#[test]
fn comparison_snapshot_uses_loaded_baseline_and_cannot_overwrite_a_newer_disk_write() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "one\n");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    type_str(&mut app, "mine ");
    fs::write(&path, "disk snapshot\n").expect("snapshot-time disk write");

    ctrl(&mut app, 's');
    let _ = confirm(&mut app);
    choose(&mut app, 2); // Compare
    let right = app.diff.as_ref().expect("diff").right;
    assert!(
        app.buffers[right].disk_mtime().is_some(),
        "the snapshot carries the loaded disk baseline"
    );
    assert_eq!(app.buffers[right].text(), "disk snapshot\n");

    app.focus_buffer(right);
    fs::write(&path, "newer disk write\n").expect("newer external write");
    // Save is refused through the command layer while the diff is open; the
    // baseline check lives below that guard.
    app.save_active(false);

    let c = confirm(&mut app);
    assert!(c.prompt.contains("changed on disk"), "{}", c.prompt);
    assert_eq!(c.selected, 3);
    plain(&mut app, KeyCode::Enter); // Cancel

    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "newer disk write\n",
        "the older snapshot cannot silently replace the newer disk bytes"
    );
    assert_eq!(app.buffers[right].text(), "disk snapshot\n");
}
