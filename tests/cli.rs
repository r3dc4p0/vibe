//! Command-line grammar.
//!
//! `parse_from` takes the arguments without the program name, so these tests
//! describe exactly what the user typed. They do not start a terminal: the
//! parser is the part that can be wrong without looking wrong, and it is the
//! part `$EDITOR` workflows depend on (`git commit` passes `+LINE` and file
//! names that may begin with a dash).

use std::path::PathBuf;

use vibe::cli::{parse_from, Target};

fn parse(args: &[&str]) -> Result<vibe::cli::Args, String> {
    parse_from(args.iter().map(|s| s.to_string()))
}

fn targets(args: &[&str]) -> Vec<Target> {
    parse(args).expect("the arguments parse").targets
}

fn file(path: &str) -> Target {
    Target {
        path: PathBuf::from(path),
        line: None,
        column: None,
    }
}

fn at(path: &str, line: usize, column: Option<usize>) -> Target {
    Target {
        path: PathBuf::from(path),
        line: Some(line),
        column,
    }
}

#[test]
fn plain_file_names_keep_their_order() {
    assert_eq!(
        targets(&["a.txt", "b.txt", "c.txt"]),
        vec![file("a.txt"), file("b.txt"), file("c.txt")]
    );
}

#[test]
fn two_dashes_end_the_options() {
    // A file whose name begins with a dash cannot be opened any other way.
    assert_eq!(
        targets(&["--", "-weird.txt", "--also-weird"]),
        vec![file("-weird.txt"), file("--also-weird")]
    );
    // And the marker itself is not a file.
    assert_eq!(targets(&["--"]), Vec::<Target>::new());
}

#[test]
fn an_option_lookalike_is_an_error_with_a_way_out() {
    let err = parse(&["-weird.txt"]).expect_err("an unknown option is refused");
    assert!(err.contains("-weird.txt"), "{err}");
    assert!(
        err.contains("--"),
        "the message must say how to open such a file: {err}"
    );
}

#[test]
fn a_jump_applies_to_the_next_file_only() {
    assert_eq!(
        targets(&["+12:5", "a.txt", "b.txt"]),
        vec![at("a.txt", 12, Some(5)), file("b.txt")]
    );
}

#[test]
fn line_and_column_defaults_apply_to_every_file_without_a_jump() {
    assert_eq!(
        targets(&["--line", "7", "a.txt", "+3", "b.txt"]),
        vec![at("a.txt", 7, None), at("b.txt", 3, None)]
    );
    assert_eq!(
        targets(&["--line=7", "--column=2", "a.txt", "b.txt"]),
        vec![at("a.txt", 7, Some(2)), at("b.txt", 7, Some(2))]
    );
}

#[test]
fn a_malformed_jump_is_refused_rather_than_ignored() {
    // Silently opening line 1 would hide the typo until the user is looking at
    // the wrong part of a file they believed they had navigated to.
    for bad in ["+", "+abc", "+12:", "+12:x", "+0", "+0:3", "+1:0"] {
        assert!(
            parse(&[bad, "a.txt"]).is_err(),
            "{bad} must be rejected, not treated as line 1"
        );
    }
}

#[test]
fn a_trailing_jump_with_no_file_is_an_error() {
    let err = parse(&["a.txt", "+9"]).expect_err("a dangling jump is a mistake");
    assert!(err.contains("+LINE"), "{err}");
}

#[test]
fn stdin_is_refused_with_an_explanation() {
    // The editor has no stdin mode. Accepting `-` as a file name and then
    // failing to open a file called `-` is worse than saying so.
    let err = parse(&["-"]).expect_err("stdin is not supported");
    assert!(err.contains("stdin"), "{err}");
}

#[test]
fn help_and_version_win_over_files() {
    let args = parse(&["--help", "a.txt"]).expect("parses");
    assert!(args.help);
    assert_eq!(args.targets.len(), 1);
    assert!(parse(&["--version"]).expect("parses").version);
}

#[test]
fn the_ui_style_accepts_both_spellings() {
    use vibe::config::UiStyle;
    assert_eq!(
        parse(&["--ui", "cell"]).expect("parses").ui,
        Some(UiStyle::Cell)
    );
    assert_eq!(
        parse(&["--ui=pixel"]).expect("parses").ui,
        Some(UiStyle::Pixel)
    );
    assert!(parse(&["--ui", "nonsense"]).is_err());
}

#[test]
fn diff_takes_exactly_two_files() {
    let args = parse(&["--diff", "a.txt", "b.txt"]).expect("two files compare");
    assert!(args.diff);
    assert_eq!(args.targets.len(), 2);

    for bad in [
        vec!["--diff"],
        vec!["--diff", "a.txt"],
        vec!["--diff", "a", "b", "c"],
    ] {
        let err = parse(&bad).expect_err("the count is checked, not guessed");
        assert!(err.contains("exactly two files"), "{err}");
    }
}
