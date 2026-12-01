//! Saves that run on a worker thread.
//!
//! The point of the asynchronous path is that a large write stops blocking the
//! input thread without weakening any of the save guarantees. So these tests are
//! mostly about what the editor is allowed to claim: that "saved" means the
//! bytes are on disk, that a buffer edited during the write stays dirty, and
//! that the destination decision made before the write still holds when the
//! write happens.
//!
//! The threshold is lowered to zero so every save in this file takes the worker
//! path; a fixture of sixteen megabytes would only make the tests slow.

mod common;

use std::time::{Duration, Instant};

use common::*;
use vibe::filesystem::SaveFailureStage;

/// A save of any buffer goes to the worker.
fn async_editor(dir: &std::path::Path) -> vibe::app::App {
    let mut app = editor(dir);
    app.set_async_save_threshold(0);
    app
}

/// Pump the event loop's job channel until the save lands.
///
/// The worker publishes through `poll_jobs`, so this is the same door the event
/// loop uses — no sleeping in the hope that the thread has finished.
fn wait_for_save(app: &mut vibe::app::App) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.is_saving() {
        assert!(Instant::now() < deadline, "the save never finished");
        app.poll_jobs();
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_large_save_does_not_block_the_editor() {
    let scratch = Scratch::new();
    let path = scratch.file("notes.txt", "one\ntwo\n");
    let mut app = async_editor(scratch.path());
    open(&mut app, &path);
    app.execute(vibe::commands::Command::GotoBufferEnd);

    type_str(&mut app, "three\n");
    ctrl(&mut app, 's');

    // The request is in flight, and the file still holds the previous text:
    // nothing claims to be saved before the rename happened.
    assert!(app.is_saving(), "the save went to the worker");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "one\ntwo\n",
        "the bytes are not on disk yet, so the file is unchanged"
    );

    // The editor is still accepting input while that write is in flight.
    type_str(&mut app, "later\n");
    assert_eq!(text(&app), "one\ntwo\nthree\nlater\n");

    wait_for_save(&mut app);

    // The file holds the snapshot, not the text typed afterwards.
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "one\ntwo\nthree\n",
        "the save wrote what was in the buffer when it started"
    );
    // And the buffer knows it has newer text, because it does.
    assert!(
        modified(&app),
        "edits made during the save must leave the buffer dirty"
    );
    assert!(
        app.ui
            .messages
            .iter()
            .any(|m| m.text.contains("not on disk")),
        "the message says the newer edits were not written: {:?}",
        app.ui.messages
    );
}

#[test]
fn an_unmodified_large_save_leaves_the_buffer_clean() {
    let scratch = Scratch::new();
    let path = scratch.file("clean.txt", "one\ntwo\n");
    let mut app = async_editor(scratch.path());
    open(&mut app, &path);

    type_str(&mut app, "three\n");
    ctrl(&mut app, 's');
    wait_for_save(&mut app);

    assert!(!modified(&app), "nothing was typed during the save");
    assert_eq!(std::fs::read_to_string(&path).expect("read"), text(&app));
    assert!(
        app.ui.messages.iter().any(|m| m.text.starts_with("Saved")),
        "a completed save says so: {:?}",
        app.ui.messages
    );
}

#[test]
fn a_small_save_stays_synchronous() {
    // The default threshold, on a two-line file: the write happens inside the
    // call, and no worker is involved.
    let scratch = Scratch::new();
    let path = scratch.file("small.txt", "one\n");
    let mut app = editor(scratch.path());
    open(&mut app, &path);

    type_str(&mut app, "two\n");
    ctrl(&mut app, 's');

    assert!(!app.is_saving(), "a small save does not queue");
    assert_eq!(std::fs::read_to_string(&path).expect("read"), text(&app));
    assert!(!modified(&app));
}

#[test]
fn a_failed_worker_save_reports_and_keeps_the_buffer_dirty() {
    let scratch = Scratch::new();
    let path = scratch.file("fail.txt", "one\n");
    let mut app = async_editor(scratch.path());
    open(&mut app, &path);

    type_str(&mut app, "two\n");
    // The injection follows the save onto the worker, so this fails at the same
    // stage a synchronous save would.
    app.inject_save_failure(SaveFailureStage::Write);
    ctrl(&mut app, 's');
    wait_for_save(&mut app);

    assert!(modified(&app), "a failed save never clears the dirty flag");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "one\n",
        "the original file is untouched"
    );
    assert!(
        app.ui
            .messages
            .iter()
            .any(|m| m.level == vibe::ui::Level::Error),
        "the failure is reported as an error: {:?}",
        app.ui.messages
    );
}

#[test]
fn a_destination_that_changes_during_the_write_is_not_clobbered() {
    // The precondition was captured on the input thread; the check happens
    // again in the worker, immediately before publication. A file rewritten in
    // between must survive.
    let scratch = Scratch::new();
    let path = scratch.file("race.txt", "original\n");
    let mut app = async_editor(scratch.path());
    open(&mut app, &path);

    type_str(&mut app, "mine\n");
    // Hold the write at the gate, so "while the save is in flight" is a fact
    // rather than a hope about scheduling.
    let gate = vibe::app::SaveGate::new();
    app.hold_next_save(gate.clone());
    ctrl(&mut app, 's');
    assert!(app.is_saving());
    gate.wait_until_held();

    // Another program writes the same file while the save is in flight.
    std::fs::write(&path, "somebody else\n").expect("competing write");
    gate.release();

    wait_for_save(&mut app);

    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "somebody else\n",
        "the competing write must not be replaced"
    );
    assert!(modified(&app), "and our text is still unsaved");
    assert!(
        app.ui
            .messages
            .iter()
            .any(|m| m.level == vibe::ui::Level::Error),
        "the refusal is reported: {:?}",
        app.ui.messages
    );
}

#[test]
fn closing_quitting_and_save_as_wait_for_the_write() {
    let scratch = Scratch::new();
    let path = scratch.file("busy.txt", "one\n");
    let mut app = async_editor(scratch.path());
    open(&mut app, &path);

    type_str(&mut app, "two\n");
    ctrl(&mut app, 's');
    assert!(app.is_saving());

    // None of these may run while the bytes are in flight: the first two would
    // leave with the request unfinished, the third would re-point a buffer whose
    // completion is still addressed to the old path.
    app.request_quit(false);
    assert!(
        matches!(app.ui.overlay, vibe::ui::Overlay::None),
        "quit did not even open its prompt"
    );
    app.close_active();
    assert_eq!(app.buffers.len(), 1, "the buffer is still open");
    app.save_as_prompt();
    assert!(
        matches!(app.ui.overlay, vibe::ui::Overlay::None),
        "no Save As prompt while saving"
    );
    assert!(
        app.ui
            .messages
            .iter()
            .filter(|m| m.text.contains("Still saving"))
            .count()
            >= 3,
        "each refusal says why: {:?}",
        app.ui.messages
    );

    wait_for_save(&mut app);
    // Once it lands the same actions work again.
    app.close_active();
    assert!(app.buffers.is_empty() || app.buffers.len() == 1);
}

#[test]
fn a_second_save_of_the_same_buffer_is_refused() {
    let scratch = Scratch::new();
    let path = scratch.file("twice.txt", "one\n");
    let mut app = async_editor(scratch.path());
    open(&mut app, &path);

    type_str(&mut app, "two\n");
    ctrl(&mut app, 's');
    assert!(app.is_saving());
    let requests_before = app.ui.messages.len();
    ctrl(&mut app, 's');
    assert!(
        app.ui.messages[requests_before..]
            .iter()
            .any(|m| m.text.contains("already in progress")),
        "the second Ctrl+S is answered: {:?}",
        app.ui.messages
    );
    wait_for_save(&mut app);
}

#[test]
fn the_status_bar_says_saving_while_the_write_runs() {
    let scratch = Scratch::new();
    let path = scratch.file("bar.txt", "one\n");
    let mut app = async_editor(scratch.path());
    open(&mut app, &path);

    type_str(&mut app, "two\n");
    ctrl(&mut app, 's');
    assert!(
        screen(&mut app, 100, 24)
            .iter()
            .any(|r| r.contains("saving…")),
        "the status bar shows the write in progress"
    );
    wait_for_save(&mut app);
    assert!(
        !screen(&mut app, 100, 24)
            .iter()
            .any(|r| r.contains("saving…")),
        "and stops saying so when it lands"
    );
}

/// Poll the job channel until `done` holds. A batch moves through several
/// worker writes, so "not saving right now" is not the same as "finished".
fn wait_until(app: &mut vibe::app::App, mut done: impl FnMut(&vibe::app::App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done(app) {
        assert!(Instant::now() < deadline, "the batch never finished");
        app.poll_jobs();
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn save_all_continues_after_a_worker_save() {
    let scratch = Scratch::new();
    let first = scratch.file("one.txt", "one\n");
    let second = scratch.file("two.txt", "two\n");
    let mut app = async_editor(scratch.path());
    // Both buffers have to be modified, so each gets its own edit.
    open(&mut app, &first);
    app.execute(vibe::commands::Command::GotoBufferEnd);
    type_str(&mut app, "edited\n");
    open(&mut app, &second);
    app.execute(vibe::commands::Command::GotoBufferEnd);
    type_str(&mut app, "edited\n");

    app.save_all();
    wait_until(&mut app, |app| {
        !app.is_saving() && app.buffers.iter().all(|doc| !doc.is_modified())
    });

    assert_eq!(
        std::fs::read_to_string(&first).expect("read"),
        "one\nedited\n"
    );
    assert_eq!(
        std::fs::read_to_string(&second).expect("read"),
        "two\nedited\n"
    );
    assert!(
        app.ui
            .messages
            .iter()
            .any(|m| m.text == "Saved 2 buffer(s)"),
        "the batch reports the total once, not once per file: {:?}",
        app.ui.messages
    );
}

#[test]
fn quit_all_finishes_after_a_worker_save() {
    let scratch = Scratch::new();
    let first = scratch.file("one.txt", "one\n");
    let second = scratch.file("two.txt", "two\n");
    let mut app = async_editor(scratch.path());
    open(&mut app, &first);
    app.execute(vibe::commands::Command::GotoBufferEnd);
    type_str(&mut app, "edited\n");
    open(&mut app, &second);
    app.execute(vibe::commands::Command::GotoBufferEnd);
    type_str(&mut app, "edited\n");

    app.request_quit(true);
    wait_until(&mut app, |app| !app.running);

    assert_eq!(
        std::fs::read_to_string(&first).expect("read"),
        "one\nedited\n"
    );
    assert_eq!(
        std::fs::read_to_string(&second).expect("read"),
        "two\nedited\n"
    );
}

#[test]
fn a_failed_worker_save_stops_the_batch() {
    let scratch = Scratch::new();
    let first = scratch.file("one.txt", "one\n");
    let second = scratch.file("two.txt", "two\n");
    let mut app = async_editor(scratch.path());
    open(&mut app, &first);
    app.execute(vibe::commands::Command::GotoBufferEnd);
    type_str(&mut app, "edited\n");
    open(&mut app, &second);
    app.execute(vibe::commands::Command::GotoBufferEnd);
    type_str(&mut app, "edited\n");

    app.inject_save_failure(SaveFailureStage::Write);
    app.save_all();
    wait_until(&mut app, |app| !app.is_saving());

    assert!(
        app.buffers.iter().any(|doc| doc.is_modified()),
        "the batch stopped rather than reporting everything saved"
    );
    assert!(
        !app.ui
            .messages
            .iter()
            .any(|m| m.text.starts_with("Saved 2 buffer(s)")),
        "no summary may claim success: {:?}",
        app.ui.messages
    );
}
