//! P0 regressions for Save All and Quit All.
//!
//! Two separate integrity problems live in the "all buffers" paths:
//!
//! * Save All iterates *every* buffer, not just modified ones. A clean buffer
//!   whose file changed on disk therefore raises an overwrite prompt, and
//!   answering it writes the stale text over the other program's work even
//!   though the user had nothing to save in that buffer.
//! * "Save all and quit" calls `save_all_modified`, which passes `force = true`
//!   to every write. The external-change confirmation that protects a normal
//!   Ctrl+S is skipped entirely, so quitting can silently replace every file
//!   another process has touched.
//!
//! Both tests use a sentinel destination outside any user directory, drive the
//! real key/command path, and assert on disk state rather than on messages.

mod common;

use std::fs;

use common::*;
use crossterm::event::KeyCode;
use vibe::buffer::TxKind;
use vibe::commands::Command;
use vibe::ui::Overlay;

fn dirty(doc: &mut vibe::buffer::Document, text: &str) {
    doc.replace_range(0, 0, text, TxKind::Other);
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
}

#[test]
fn save_all_and_quit_does_not_force_overwrite_external_changes() {
    let scratch = Scratch::new();
    let first = scratch.file("first.txt", "first\n");
    let second = scratch.file("second.txt", "second\n");
    let mut app = editor(scratch.path());
    open(&mut app, &first);
    open(&mut app, &second);
    dirty(&mut app.buffers[0], "mine ");
    dirty(&mut app.buffers[1], "mine ");

    // Both files move on disk after they were opened.
    fs::write(&first, "external first\n").expect("external write first");
    fs::write(&second, "external second\n").expect("external write second");

    app.request_quit(true);
    assert!(
        matches!(app.ui.overlay, Overlay::Confirm(_)),
        "quitting with unsaved work asks first"
    );

    // 'y' is "Save all and quit", the first choice.
    plain(&mut app, KeyCode::Char('y'));

    let first_after = fs::read_to_string(&first).expect("read first");
    let second_after = fs::read_to_string(&second).expect("read second");
    assert_eq!(
        first_after,
        "external first\n",
        "Save all and quit must not overwrite an external change without asking \
         (running={}, unsaved={}, second_on_disk={second_after:?})",
        app.running,
        app.unsaved_count()
    );
    assert_eq!(
        fs::read_to_string(&second).expect("read second"),
        "external second\n",
        "and the same rule applies to every buffer in the batch"
    );
    assert!(
        app.running,
        "quitting must wait for the external-change decisions"
    );
    assert_eq!(
        app.unsaved_count(),
        2,
        "nothing was saved, so both buffers are still dirty"
    );
}
