//! Command-line parsing.
//!
//! Split out of `main.rs` so the argument grammar can be tested: the rules
//! about `--`, `+LINE`, and a file whose name begins with a dash are exactly
//! the kind of thing that is easy to get wrong and impossible to check by
//! running the editor once.

use std::path::PathBuf;

use crate::config::UiStyle;

pub const USAGE: &str = "\
vibe — a modern terminal text editor

USAGE:
    vibe [OPTIONS] [FILE...]
    vibe [OPTIONS] +LINE[:COL] FILE...
    vibe [OPTIONS] -- FILE...

OPTIONS:
    -h, --help              Print this help and exit
    -V, --version           Print version information and exit
    -c, --config <PATH>     Use an alternative configuration file
        --ui <STYLE>        Drawing style: pixel (hairlines) or cell (blocks)
        --line <N>          Start at line N (1-based) in every file
        --column <N>        Start at column N (1-based) in every file
        --no-log            Disable file logging
        --print-config      Print the effective configuration and exit
        --list-keys         Print the effective key bindings and exit
        --key-report        Explain which shortcuts this terminal takes or merges
        --smoke             Start, draw one frame and exit (startup check)
        --diff              Compare the two files given and start in that view
    -v, --verbose           Verbose logging (debug level)

    `--` ends the options: everything after it is a file name, so a file
    called `-weird` can be opened. `+12:5` before a file puts the cursor on
    line 12, column 5 of that file.

KEY SHORTCUTS:
    Ctrl+S      Save                     Ctrl+F      Find
    Ctrl+Shift+S Save as                 Ctrl+H      Find and replace
    Ctrl+O      Open file                Ctrl+G      Go to line
    Ctrl+N      New buffer               Ctrl+P      Quick open
    Ctrl+Z      Undo                     Ctrl+Shift+P Command palette
    Ctrl+Y      Redo                     Ctrl+W      Close buffer
    Ctrl+C/X/V  Copy / cut / paste       Ctrl+Tab    Next buffer
    Ctrl+A      Select all               F1          Help
    Ctrl+Q      Quit                     F2          Which keys reach Vibe

    Ctrl+C copies the selection (or the current line) and never quits.
    Esc closes dialogs; Ctrl+Q quits.
";

/// One file to open, with the position the command line asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    /// One-based, as typed. Converted to the document's zero-based line.
    pub line: Option<usize>,
    pub column: Option<usize>,
}

#[derive(Debug)]
pub struct Args {
    pub targets: Vec<Target>,
    pub config: Option<PathBuf>,
    pub ui: Option<UiStyle>,
    pub verbose: bool,
    pub no_log: bool,
    pub print_config: bool,
    pub list_keys: bool,
    pub key_report: bool,
    pub smoke: bool,
    /// Start a comparison between the two files given.
    pub diff: bool,
    pub help: bool,
    pub version: bool,
}

/// Parse `+LINE[:COL]`.
///
/// Rejecting a malformed jump is the point: silently opening line 1 because
/// `+1x` was mistyped hides the mistake until the user is looking at the wrong
/// part of a file they believed they had navigated.
fn parse_jump(value: &str) -> Result<(usize, Option<usize>), String> {
    let body = value
        .strip_prefix('+')
        .ok_or_else(|| format!("'{value}' is not a jump"))?;
    let (line, column) = match body.split_once(':') {
        Some((line, column)) => (line, Some(column)),
        None => (body, None),
    };
    let line: usize = line
        .parse()
        .map_err(|_| format!("+{body}: expected +LINE or +LINE:COL"))?;
    if line == 0 {
        return Err("+0: line numbers start at 1".to_string());
    }
    let column = match column {
        Some(text) => {
            let column: usize = text
                .parse()
                .map_err(|_| format!("+{body}: column must be a number"))?;
            if column == 0 {
                return Err("+0: columns start at 1".to_string());
            }
            Some(column)
        }
        None => None,
    };
    Ok((line, column))
}

/// Parse the process arguments.
pub fn parse_args() -> Result<Args, String> {
    parse_from(std::env::args().skip(1))
}

/// Parse an explicit argument list, without the program name.
pub fn parse_from<I>(arguments: I) -> Result<Args, String>
where
    I: IntoIterator<Item = String>,
{
    let mut args = Args {
        targets: Vec::new(),
        config: None,
        ui: None,
        verbose: false,
        no_log: false,
        print_config: false,
        list_keys: false,
        key_report: false,
        smoke: false,
        diff: false,
        help: false,
        version: false,
    };

    let mut it = arguments.into_iter();
    // A `+N` seen before the next file name belongs to that file.
    let mut pending: Option<(usize, Option<usize>)> = None;
    let mut only_files = false;
    let mut line_default: Option<usize> = None;
    let mut column_default: Option<usize> = None;

    while let Some(arg) = it.next() {
        if only_files {
            let (line, column) = match pending.take() {
                Some((line, column)) => (Some(line), column),
                None => (None, None),
            };
            args.targets.push(Target {
                path: PathBuf::from(&arg),
                line,
                column,
            });
            continue;
        }
        match arg.as_str() {
            "--" => only_files = true,
            "-h" | "--help" => args.help = true,
            "-V" | "--version" => args.version = true,
            "-v" | "--verbose" => args.verbose = true,
            "--no-log" => args.no_log = true,
            "--print-config" => args.print_config = true,
            "--list-keys" => args.list_keys = true,
            "--key-report" => args.key_report = true,
            "--smoke" => args.smoke = true,
            "--diff" => args.diff = true,
            "-" => {
                return Err(
                    "reading from stdin is not supported; save it to a file and open that"
                        .to_string(),
                )
            }
            "--ui" => {
                let value = it.next().ok_or("--ui requires a style")?;
                args.ui = Some(
                    UiStyle::parse(&value)
                        .ok_or_else(|| format!("--ui expects `pixel` or `cell`, got `{value}`"))?,
                );
            }
            other if other.starts_with("--ui=") => {
                let value = &other["--ui=".len()..];
                args.ui = Some(
                    UiStyle::parse(value)
                        .ok_or_else(|| format!("--ui expects `pixel` or `cell`, got `{value}`"))?,
                );
            }
            "--line" => {
                let value = it.next().ok_or("--line requires a number")?;
                line_default = Some(positive(&value, "--line")?);
            }
            other if other.starts_with("--line=") => {
                line_default = Some(positive(&other["--line=".len()..], "--line")?);
            }
            "--column" => {
                let value = it.next().ok_or("--column requires a number")?;
                column_default = Some(positive(&value, "--column")?);
            }
            other if other.starts_with("--column=") => {
                column_default = Some(positive(&other["--column=".len()..], "--column")?);
            }
            "-c" | "--config" => {
                let value = it.next().ok_or("--config requires a path")?;
                args.config = Some(PathBuf::from(value));
            }
            other if other.starts_with("--config=") => {
                args.config = Some(PathBuf::from(&other["--config=".len()..]));
            }
            other if other.starts_with('+') => {
                pending = Some(parse_jump(other)?);
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown option: {other} (use `-- {other}` to open a file with that name)"
                ));
            }
            other => {
                let (line, column) = match pending.take() {
                    Some((line, column)) => (Some(line), column),
                    None => (None, None),
                };
                args.targets.push(Target {
                    path: PathBuf::from(other),
                    line,
                    column,
                });
            }
        }
    }

    if pending.is_some() {
        return Err("a `+LINE` jump must come before the file it applies to".to_string());
    }
    if args.diff && args.targets.len() != 2 {
        return Err(format!(
            "--diff compares exactly two files, got {}",
            args.targets.len()
        ));
    }
    for target in &mut args.targets {
        if target.line.is_none() {
            target.line = line_default;
            target.column = target.column.or(column_default);
        }
    }
    Ok(args)
}

/// Parse a positive one-based number for `--line`/`--column`.
fn positive(value: &str, option: &str) -> Result<usize, String> {
    match value.parse::<usize>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(format!("{option} expects a positive number, got `{value}`")),
    }
}
