//! Line commands at more than one caret.
//!
//! Each command has a single-caret implementation with its own history
//! (`tests/editing_core.rs`, `tests/features.rs`). These tests are about what
//! happens when the same command is asked to act on several lines at once:
//! every caret's block is affected, adjacent blocks are treated as one, and the
//! whole thing is one undo step — because two undos for one keystroke is how a
//! user loses track of what they did.

mod common;

use common::*;
use vibe::buffer::Caret;
use vibe::commands::Command;

/// Put carets at the start of each of `lines` (zero-based).
fn carets_at(app: &mut vibe::app::App, lines: &[usize]) {
    let doc = app.active_doc_mut().expect("a document");
    let positions: Vec<usize> = lines
        .iter()
        .map(|line| doc.storage().line_start(*line))
        .collect();
    doc.set_cursor(positions[0]);
    doc.set_extra_carets(
        positions[1..]
            .iter()
            .map(|pos| Caret::at(*pos))
            .collect::<Vec<_>>(),
    );
}

fn caret_count(app: &vibe::app::App) -> usize {
    app.active_doc().expect("a document").carets().len()
}

fn fixture(lines: &[&str]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

fn editor_with_lines(scratch: &Scratch, body: &str) -> vibe::app::App {
    let path = scratch.file("lines.txt", body);
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    app
}

#[test]
fn delete_line_removes_every_caret_line() {
    let scratch = Scratch::new();
    let mut app = editor_with_lines(&scratch, &fixture(&["a", "b", "c", "d", "e"]));
    carets_at(&mut app, &[1, 3]);

    app.execute(Command::DeleteLine);

    assert_eq!(text(&app), fixture(&["a", "c", "e"]));
    // Two deletions leave two carets, both where their text used to be.
    assert_eq!(caret_count(&app), 2);
}

#[test]
fn delete_line_is_one_undo_step() {
    let scratch = Scratch::new();
    let before = fixture(&["a", "b", "c", "d", "e"]);
    let mut app = editor_with_lines(&scratch, &before);
    carets_at(&mut app, &[1, 3]);

    app.execute(Command::DeleteLine);
    assert_eq!(text(&app), fixture(&["a", "c", "e"]));

    app.execute(Command::Undo);
    assert_eq!(text(&app), before, "one undo restores both deletions");
    assert_eq!(caret_count(&app), 2, "and both carets come back");
}

#[test]
fn duplicate_line_duplicates_every_caret_line() {
    let scratch = Scratch::new();
    let mut app = editor_with_lines(&scratch, &fixture(&["a", "b", "c", "d"]));
    carets_at(&mut app, &[0, 2]);

    app.execute(Command::DuplicateLine);

    assert_eq!(text(&app), fixture(&["a", "a", "b", "c", "c", "d"]));
    assert_eq!(caret_count(&app), 2);
    // Each caret sits on its own copy, ready for typing.
    let doc = app.active_doc().expect("a document");
    let lines: Vec<usize> = doc
        .carets()
        .iter()
        .map(|caret| doc.storage().line_of_char(caret.pos))
        .collect();
    assert_eq!(lines, vec![1, 4], "carets followed their copies");
}

#[test]
fn adjacent_carets_are_one_block() {
    // Two carets on neighbouring lines move, duplicate and delete as a two-line
    // block — the same thing a two-line selection would do. Acting twice would
    // duplicate the text twice and interleave the results.
    let scratch = Scratch::new();
    let mut app = editor_with_lines(&scratch, &fixture(&["a", "b", "c", "d"]));
    carets_at(&mut app, &[1, 2]);

    app.execute(Command::DuplicateLine);

    assert_eq!(text(&app), fixture(&["a", "b", "c", "b", "c", "d"]));
}

#[test]
fn move_line_moves_every_caret_line() {
    let scratch = Scratch::new();
    let mut app = editor_with_lines(&scratch, &fixture(&["a", "b", "c", "d", "e"]));
    carets_at(&mut app, &[1, 3]);

    app.execute(Command::MoveLineUp);
    assert_eq!(text(&app), fixture(&["b", "a", "d", "c", "e"]));
    assert_eq!(caret_count(&app), 2);

    app.execute(Command::MoveLineDown);
    assert_eq!(
        text(&app),
        fixture(&["a", "b", "c", "d", "e"]),
        "moving back down restores the original order"
    );
}

#[test]
fn move_is_refused_when_any_block_is_at_the_edge() {
    // Partial movement would be worse than none: the user cannot tell which
    // caret moved and which did not.
    let scratch = Scratch::new();
    let mut app = editor_with_lines(&scratch, &fixture(&["a", "b", "c"]));
    carets_at(&mut app, &[0, 2]);

    app.execute(Command::MoveLineUp);
    assert_eq!(text(&app), fixture(&["a", "b", "c"]));
}

#[test]
fn toggle_comment_comments_every_caret_line() {
    let scratch = Scratch::new();
    let path = scratch.file(
        "code.rs",
        &fixture(&["fn a() {}", "fn b() {}", "fn c() {}"]),
    );
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    carets_at(&mut app, &[0, 2]);

    app.execute(Command::ToggleComment);
    assert_eq!(
        text(&app),
        fixture(&["// fn a() {}", "fn b() {}", "// fn c() {}"])
    );

    app.execute(Command::ToggleComment);
    assert_eq!(
        text(&app),
        fixture(&["fn a() {}", "fn b() {}", "fn c() {}"]),
        "toggling again removes both markers"
    );
}

#[test]
fn toggle_comment_keeps_each_caret_on_its_column() {
    let scratch = Scratch::new();
    let path = scratch.file("code.rs", &fixture(&["fn a() {}", "fn b() {}"]));
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    // Carets after the first three characters of each line.
    {
        let doc = app.active_doc_mut().expect("a document");
        let first = doc.storage().line_start(0) + 3;
        let second = doc.storage().line_start(1) + 3;
        doc.set_cursor(first);
        doc.set_extra_carets(vec![Caret::at(second)]);
    }

    app.execute(Command::ToggleComment);

    let doc = app.active_doc().expect("a document");
    let columns: Vec<usize> = doc
        .carets()
        .iter()
        .map(|caret| {
            let line = doc.storage().line_of_char(caret.pos);
            caret.pos - doc.storage().line_start(line)
        })
        .collect();
    assert_eq!(
        columns,
        vec![6, 6],
        "the marker is inserted before the caret, not through it"
    );
}

#[test]
fn indent_and_dedent_reach_every_caret_line() {
    let scratch = Scratch::new();
    let mut app = editor_with_lines(&scratch, &fixture(&["a", "b", "c"]));
    carets_at(&mut app, &[0, 2]);

    app.execute(Command::Indent);
    assert_eq!(text(&app), fixture(&["    a", "b", "    c"]));

    app.execute(Command::Dedent);
    assert_eq!(text(&app), fixture(&["a", "b", "c"]));
    assert_eq!(caret_count(&app), 2);
}

#[test]
fn a_selection_under_each_caret_is_indented_as_a_block() {
    // A caret with a selection acts on all of its lines; the lines between two
    // carets belong to neither and must not be touched.
    let scratch = Scratch::new();
    let mut app = editor_with_lines(&scratch, &fixture(&["a", "b", "c", "d", "e"]));
    {
        let doc = app.active_doc_mut().expect("a document");
        let start = doc.storage().line_start(0);
        let mid = doc.storage().line_start(1) + 1;
        let last_start = doc.storage().line_start(3);
        let last_end = doc.storage().line_start(4);
        doc.set_cursor(mid);
        doc.set_selection(mid, start);
        doc.set_extra_carets(vec![Caret::selecting(last_end, last_start)]);
    }

    app.execute(Command::Indent);

    // The second selection ends exactly at the start of line 4, so it covers
    // line 3 only: a selection that stops at a line start does not include the
    // line it stops at. That rule is the same one the single-caret commands use.
    assert_eq!(text(&app), fixture(&["    a", "    b", "c", "    d", "e"]));
}

#[test]
fn single_caret_behaviour_is_unchanged() {
    // The multi-caret paths are new; the old ones must still do exactly what
    // they did, including leaving the caret on the duplicated line.
    let scratch = Scratch::new();
    let mut app = editor_with_lines(&scratch, &fixture(&["a", "b"]));

    app.execute(Command::DuplicateLine);
    assert_eq!(text(&app), fixture(&["a", "a", "b"]));
    assert_eq!(cursor_1(&app).0, 2, "the caret is on the copy");

    app.execute(Command::DeleteLine);
    assert_eq!(text(&app), fixture(&["a", "b"]));
}
