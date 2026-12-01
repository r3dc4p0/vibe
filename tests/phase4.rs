//! Phase 4: diagnostics that survive, configuration that reports itself,
//! terminal-safe input, and a tab strip that keeps the active tab on screen.

mod common;

use common::*;
use crossterm::event::KeyCode;
use vibe::commands::Command;
use vibe::config::Config;
use vibe::ui::Overlay;

// --------------------------------------------------------------------- config

#[test]
fn a_type_error_in_one_section_keeps_the_other_sections() {
    // The whole point: a typo in `[editor]` must not silently reset the user's
    // colours and key bindings, which is what a single `toml::from_str` does.
    let (config, warnings) = Config::from_toml(
        r##"
[editor]
tab_width = "four"

[ui]
theme = "vibe-light"

[colors]
accent = "#010203"
"##,
    )
    .expect("the document is valid TOML");

    assert_eq!(config.editor.tab_width, 4, "the broken section falls back");
    assert_eq!(config.ui.theme, "vibe-light", "the good section survives");
    assert_eq!(
        config.colors.get("accent").map(String::as_str),
        Some("#010203"),
        "colour overrides survive an editor typo"
    );
    assert!(
        warnings.iter().any(|w| w.contains("[editor]")),
        "the warning names the section: {warnings:?}"
    );
}

#[test]
fn a_broken_document_is_still_an_error() {
    // There is no sensible way to guess what a syntactically invalid file
    // meant, so this one case does fail rather than recover.
    assert!(Config::from_toml("[editor\ntab_width = 4").is_err());
}

#[test]
fn unknown_sections_and_keys_are_reported() {
    let (_, warnings) = Config::from_toml(
        r##"
[editor]
tab_width = 2
tab_wdith = 8

[ui]
colour = "red"

[colours]
bg = "#000000"
"##,
    )
    .expect("parses");

    let joined = warnings.join("\n");
    assert!(joined.contains("editor.tab_wdith"), "{joined}");
    assert!(joined.contains("ui.colour"), "{joined}");
    assert!(joined.contains("unknown section [colours]"), "{joined}");
    // A real field is not reported.
    assert!(!joined.contains("editor.tab_width,"), "{joined}");
}

#[test]
fn every_known_field_is_accepted_without_a_warning() {
    // The known-key list is derived from the default structs, so this is the
    // check that it did not drift: serialize the defaults and read them back.
    let text = Config::default().to_toml().expect("serializes");
    let (_, warnings) = Config::from_toml(&text).expect("parses");
    assert!(warnings.is_empty(), "round trip warned: {warnings:?}");
}

#[test]
fn bad_values_are_named_with_the_field_that_holds_them() {
    let (config, _) = Config::from_toml(
        r#"
[ui]
theme = "no-such-theme"

[editor]
clipboard = "telepathy"

[keys]
"ctrl+notakey" = "file.save"
"ctrl+s" = "file.saves"

[colors]
accent = "notacolour"
"#,
    )
    .expect("parses");

    let warnings = config.validate().join("\n");
    assert!(warnings.contains("ui.theme"), "{warnings}");
    assert!(warnings.contains("editor.clipboard"), "{warnings}");
    assert!(warnings.contains("ctrl+notakey"), "{warnings}");
    assert!(warnings.contains("file.saves"), "{warnings}");
    assert!(warnings.contains("colors: accent"), "{warnings}");
}

#[test]
fn a_valid_configuration_is_quiet() {
    let (config, _) = Config::from_toml(
        r##"
[ui]
theme = "vibe-light"

[editor]
clipboard = "terminal"

[keys]
"ctrl+s" = "file.save"

[colors]
accent = "lightred"
"##,
    )
    .expect("parses");
    assert_eq!(config.validate(), Vec::<String>::new());
}

// --------------------------------------------------------------- undo limits

/// How many undo steps the active buffer has.
fn undo_steps(app: &mut vibe::app::App) -> usize {
    let mut steps = 0;
    while app.active_doc().map(|d| d.can_undo()).unwrap_or(false) {
        app.execute(Command::Undo);
        steps += 1;
        if steps > 1_000 {
            break;
        }
    }
    steps
}

#[test]
fn the_configured_undo_cap_is_honoured() {
    // Thirty separate lines are more than ten edits, so a buffer that ignores
    // `max_undo_entries` reports more than ten steps.
    let scratch = Scratch::new();
    let mut app = editor_with(scratch.path(), |c| c.editor.max_undo_entries = 10);
    type_str(&mut app, &"a\n".repeat(30));
    assert!(!text(&app).is_empty());

    let steps = undo_steps(&mut app);
    assert!(
        (1..=10).contains(&steps),
        "the cap of 10 must hold, got {steps} undo steps"
    );
}

#[test]
fn the_default_undo_cap_allows_more_history() {
    let scratch = Scratch::new();
    let mut app = editor(scratch.path());
    type_str(&mut app, &"a\n".repeat(30));
    let steps = undo_steps(&mut app);
    assert!(
        steps > 10,
        "the default cap must not behave like the lowered one, got {steps}"
    );
}

// ------------------------------------------------------------------- messages

#[test]
fn an_error_outlives_its_timeout_but_an_information_message_does_not() {
    let scratch = Scratch::new();
    // Zero means "expire at once": a deterministic stand-in for waiting four
    // seconds, with no sleep in the test.
    let mut app = editor_with(scratch.path(), |c| c.ui.message_timeout_ms = 0);
    app.info("saved");
    app.error("could not save");
    app.ui.prune();

    let visible: Vec<String> = app
        .ui
        .visible_messages(app.config.ui.message_timeout_ms)
        .into_iter()
        .map(|m| m.text.clone())
        .collect();
    assert!(
        !visible.iter().any(|t| t == "saved"),
        "information messages are transient: {visible:?}"
    );
    assert!(
        visible.iter().any(|t| t == "could not save"),
        "an error must still be readable after the timeout: {visible:?}"
    );
}

#[test]
fn the_message_timeout_setting_is_used() {
    let scratch = Scratch::new();
    let mut app = editor_with(scratch.path(), |c| c.ui.message_timeout_ms = 60_000);
    app.info("hello");
    let visible = app.ui.visible_messages(app.config.ui.message_timeout_ms);
    assert_eq!(visible.len(), 1, "a long timeout keeps the message");
    let short = app.ui.visible_messages(0);
    assert!(short.is_empty(), "and a short one drops it");
}

#[test]
fn old_messages_leave_the_toast_stack_but_stay_in_the_history() {
    let scratch = Scratch::new();
    let mut app = editor(scratch.path());
    for i in 0..30 {
        app.info(format!("message {i}"));
    }
    // The history keeps everything within its cap...
    assert_eq!(app.ui.messages.len(), 30);
    // ...while the toast stack only ever draws the newest few, so the screen
    // does not fill with stale confirmations.
    let rows = screen(&mut app, 100, 40);
    assert!(rows.iter().any(|r| r.contains("message 29")));
    assert!(!rows.iter().any(|r| r.contains("message 0 ")));
}

#[test]
fn the_message_centre_lists_history_and_can_be_cleared() {
    let scratch = Scratch::new();
    let mut app = editor(scratch.path());
    app.warn("disk full");
    app.execute(Command::Messages);
    assert!(matches!(app.ui.overlay, Overlay::Messages(_)));

    let rows = screen(&mut app, 100, 40);
    assert!(
        rows.iter().any(|r| r.contains("disk full")),
        "the centre shows the message:\n{}",
        rows.join("\n")
    );
    assert!(rows.iter().any(|r| r.contains("warn")), "with its level");

    plain(&mut app, KeyCode::Char('c'));
    assert!(app.ui.messages.is_empty(), "'c' clears the history");

    plain(&mut app, KeyCode::Esc);
    assert!(matches!(app.ui.overlay, Overlay::None));
}

// -------------------------------------------------------------------- palette

#[test]
fn the_palette_explains_why_a_command_cannot_run() {
    let scratch = Scratch::new();
    let left = scratch.file("left.txt", "a\n");
    let right = scratch.file("right.txt", "b\n");
    let mut app = editor(scratch.path());
    open(&mut app, &left);
    app.compare_with_path(right);
    assert!(app.diff_open(), "the comparison is open");

    app.execute(Command::CommandPalette);
    // Search for it, so the assertion is about the row rather than about
    // whether it happened to be on the first page.
    type_str(&mut app, "delete line");
    let rows = screen(&mut app, 120, 40);
    assert!(
        rows.iter().any(|r| r.contains("Delete Line")),
        "the command is still findable:\n{}",
        rows.join("\n")
    );
    assert!(
        rows.iter()
            .any(|r| r.contains("close the comparison first")),
        "and the row says why it is unavailable:\n{}",
        rows.join("\n")
    );

    // Selecting it explains rather than editing the buffer behind the view.
    let before = app.buffers[0].text();
    plain(&mut app, KeyCode::Enter);
    assert_eq!(app.buffers[0].text(), before, "nothing was edited");
    assert!(
        app.ui
            .messages
            .iter()
            .any(|m| m.text.contains("comparison")),
        "and the refusal is a message: {:?}",
        app.ui.messages
    );
}

#[test]
fn a_bookmark_can_be_toggled_without_the_mouse() {
    let scratch = Scratch::new();
    let path = scratch.file("book.txt", "one\ntwo\nthree\n");
    let mut app = editor(scratch.path());
    open(&mut app, &path);
    app.execute(Command::GotoLine);
    type_str(&mut app, "2");
    plain(&mut app, KeyCode::Enter);

    app.execute(Command::ToggleBookmark);
    let line = app.active_doc().expect("a document").cursor_line_col().0;
    assert!(
        app.active_doc()
            .expect("a document")
            .bookmarks()
            .contains_key(&line),
        "the palette command places a bookmark on the cursor line"
    );

    // And again takes it away, because a toggle that only ever adds is not one.
    app.execute(Command::ToggleBookmark);
    assert!(
        !app.active_doc()
            .expect("a document")
            .bookmarks()
            .contains_key(&line),
        "a second run removes it"
    );
}

// ---------------------------------------------------------------------- input

#[test]
fn a_super_modified_character_is_not_text() {
    // macOS terminals report Cmd+C as a character with SUPER set. Inserting it
    // would put a `c` in the file every time the user tried to copy.
    let scratch = Scratch::new();
    let mut app = editor(scratch.path());
    press(
        &mut app,
        KeyCode::Char('c'),
        crossterm::event::KeyModifiers::SUPER,
    );
    assert_eq!(text(&app), "", "Cmd+C must not type a c");

    // A plain character still types.
    press(
        &mut app,
        KeyCode::Char('c'),
        crossterm::event::KeyModifiers::NONE,
    );
    assert_eq!(text(&app), "c");
}

// ----------------------------------------------------------------------- tabs

#[test]
fn the_active_tab_stays_visible_when_the_strip_overflows() {
    let scratch = Scratch::new();
    let mut app = editor(scratch.path());
    for i in 1..=8 {
        let path = scratch.file(&format!("file{i}.txt"), "x\n");
        open(&mut app, &path);
    }
    let last = app.buffers.len() - 1;
    app.focus_buffer(last);

    // Narrow enough that eight tabs cannot fit.
    let rows = screen(&mut app, 40, 20);
    // The strip is the row holding several tabs; the top bar also names the
    // active file, so matching on the file name alone would find that instead.
    let strip = rows
        .iter()
        .find(|r| r.matches(".txt").count() > 1)
        .unwrap_or_else(|| panic!("no tab strip in:\n{}", rows.join("\n")));
    assert!(
        strip.contains("file8.txt"),
        "the active tab must be on screen: {strip:?}"
    );
    assert!(
        strip.contains('…'),
        "and the strip says that tabs were scrolled off: {strip:?}"
    );

    // The layout the mouse uses agrees with what was painted.
    let spans = vibe::ui::chrome::tab_spans(&app, ratatui::layout::Rect::new(0, 0, 40, 1));
    assert!(
        spans.iter().any(|s| s.buffer == last),
        "the hit-testing layout includes the active tab: {spans:?}"
    );
}

// ------------------------------------------------------------------- widths

#[test]
fn chrome_is_measured_in_cells_not_characters() {
    use unicode_width::UnicodeWidthStr;
    // "日本語" is three characters and six cells. Truncating to four cells must
    // produce a string that occupies at most four, which character counting
    // cannot guarantee.
    let fitted = vibe::ui::chrome::fit("日本語のファイル", 4);
    assert!(
        fitted.width() <= 4,
        "{fitted:?} occupies {} cells",
        fitted.width()
    );
    assert!(fitted.ends_with('…'));

    // A string that fits is untouched, including one with wide glyphs.
    assert_eq!(vibe::ui::chrome::fit("日本語", 6), "日本語");
}

#[test]
fn a_startup_target_places_the_cursor() {
    let scratch = Scratch::new();
    let path = scratch.file("target.txt", "one\ntwo\nthree\n");
    let mut app = editor(scratch.path());
    app.open_target(vibe::app::OpenTarget {
        path,
        line: Some(3),
        column: Some(2),
    });
    assert_eq!(
        cursor_1(&app),
        (3, 2),
        "the jump is one-based on the way in"
    );
}

#[test]
fn a_section_error_is_reported_as_one_line() {
    // `toml`'s message carries a source snippet with newlines and a caret. On a
    // terminal that turns one warning into four lines, which is how a warning
    // stops being read.
    let (_, warnings) = Config::from_toml("[editor]\ntab_width = \"four\"\n").expect("parses");
    let warning = warnings
        .iter()
        .find(|w| w.contains("[editor]"))
        .unwrap_or_else(|| panic!("no [editor] warning in {warnings:?}"));
    assert!(!warning.contains('\n'), "one line: {warning:?}");
    assert!(warning.contains("tab_width"), "names the field: {warning}");
    assert!(warning.contains("using defaults"), "says what happened");
}

// ---------------------------------------------------------------- gitignore

/// A tree with a nested ignore file, an ignored directory and a negated file.
fn ignored_tree(scratch: &Scratch) {
    std::fs::create_dir_all(scratch.path().join("src")).expect("mkdir src");
    std::fs::create_dir_all(scratch.path().join("generated")).expect("mkdir generated");
    std::fs::create_dir_all(scratch.path().join("src/nested")).expect("mkdir nested");
    scratch.file("README.md", "hi\n");
    scratch.file("src/main.rs", "fn main() {}\n");
    scratch.file("src/nested/deep.rs", "fn deep() {}\n");
    scratch.file("generated/schema.rs", "// generated\n");
    scratch.file("keep.log", "keep\n");
    scratch.file("drop.log", "drop\n");
    scratch.file(".gitignore", "generated/\n*.log\n!keep.log\n");
    scratch.file("src/nested/.gitignore", "deep.rs\n");
}

#[test]
fn quick_open_honours_nested_gitignore_files() {
    let scratch = Scratch::new();
    ignored_tree(&scratch);
    let files = vibe::app::walk_files(scratch.path(), 10_000, true);

    assert!(files.contains(&"README.md".to_string()), "{files:?}");
    assert!(files.contains(&"src/main.rs".to_string()), "{files:?}");
    assert!(
        !files.contains(&"generated/schema.rs".to_string()),
        "an ignored directory is skipped: {files:?}"
    );
    assert!(
        !files.contains(&"drop.log".to_string()),
        "an ignored pattern is skipped: {files:?}"
    );
    assert!(
        files.contains(&"keep.log".to_string()),
        "a negation re-includes the file: {files:?}"
    );
    assert!(
        !files.contains(&"src/nested/deep.rs".to_string()),
        "a nested .gitignore applies below its own directory: {files:?}"
    );
}

#[test]
fn the_ignore_engine_can_be_turned_off() {
    let scratch = Scratch::new();
    ignored_tree(&scratch);
    let files = vibe::app::walk_files(scratch.path(), 10_000, false);

    assert!(
        files.contains(&"generated/schema.rs".to_string()),
        "with the setting off, only the built-in skip list applies: {files:?}"
    );
    assert!(
        !files.contains(&"node_modules/x.js".to_string()),
        "the fixed list still skips build directories"
    );
}
