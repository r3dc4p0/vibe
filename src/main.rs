//! Vibe — a modern, fast terminal text editor.
//!
//! This binary is deliberately thin: it parses arguments, sets up logging and
//! the terminal, then hands control to [`vibe::app::App`].

use std::io::IsTerminal;
use std::process::ExitCode;

use vibe::app::App;
use vibe::cli::{parse_args, USAGE};
use vibe::config::{Config, Enhancement};
use vibe::logging;
use vibe::platform;
use vibe::terminal::TerminalGuard;

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("vibe: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    if args.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.version {
        println!(
            "vibe {} ({} {}, {})",
            vibe::VERSION,
            platform::os_name(),
            std::env::consts::ARCH,
            platform::term_name()
        );
        return ExitCode::SUCCESS;
    }

    // A rename moves the home directory too, and the recovery snapshot in it
    // may be the only copy of somebody's unsaved work.
    platform::adopt_legacy_dirs();

    let loaded = Config::load_or_default(args.config.as_deref());
    let mut config = loaded.config;
    let warnings = loaded.warnings.clone();
    // The command line wins over the file, and it has to do so before the
    // normalisation pass so `--print-config` reports what will be drawn.
    if let Some(style) = args.ui {
        config.ui.style = style.name().to_string();
    }
    config.normalize();

    if args.print_config {
        match config.to_toml() {
            Ok(text) => println!("{text}"),
            Err(e) => {
                eprintln!("vibe: {e}");
                return ExitCode::from(1);
            }
        }
        // A dump that hides the problems it just normalised is worse than no
        // dump: the user reads the printed values and believes them.
        for w in &warnings {
            eprintln!("vibe: warning: {w}");
        }
        return if warnings.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(2)
        };
    }
    if args.list_keys {
        let mut keymap = vibe::keymap::Keymap::defaults();
        let key_warnings = keymap.apply_overrides(&config.keys);
        for (chord, cmd) in keymap.all() {
            println!("{:<20} {}", chord.to_config_string(), cmd.id());
        }
        for w in warnings.iter().chain(key_warnings.iter()) {
            eprintln!("vibe: warning: {w}");
        }
        return if warnings.is_empty() && key_warnings.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(2)
        };
    }

    if args.key_report {
        let mut keymap = vibe::keymap::Keymap::defaults();
        let warnings = keymap.apply_overrides(&config.keys);
        for w in warnings {
            eprintln!("vibe: {w}");
        }
        let enhancement =
            Enhancement::parse(&config.terminal.keyboard_enhancement).unwrap_or(Enhancement::Auto);
        let hosts = vibe::keyreport::detect();
        let enhanced = vibe::terminal::should_enable_enhancement(enhancement);
        for line in vibe::keyreport::report(&keymap, &hosts, enhanced) {
            println!("{line}");
        }
        println!();
        println!("Inside Vibe, F2 shows the same report and echoes each key as it arrives.");
        return ExitCode::SUCCESS;
    }

    let _log = logging::init(&platform::log_dir(), args.verbose, args.no_log);

    if !std::io::stdout().is_terminal() {
        eprintln!("vibe: stdout is not a terminal");
        return ExitCode::from(1);
    }

    let enhancement =
        Enhancement::parse(&config.terminal.keyboard_enhancement).unwrap_or(Enhancement::Auto);

    // Install before any terminal mode is changed. The handlers only record
    // the signal and wake a self-pipe; a normal watcher thread restores the
    // terminal in a context where crossterm calls are safe.
    vibe::terminal::install_signal_handlers();

    let mut guard = match TerminalGuard::enter(config.ui.mouse, enhancement) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("vibe: cannot initialise terminal: {e}");
            return ExitCode::from(1);
        }
    };

    let mut terminal = match guard.terminal() {
        Ok(t) => t,
        Err(e) => {
            guard.restore();
            eprintln!("vibe: cannot create terminal backend: {e}");
            return ExitCode::from(1);
        }
    };

    // `--diff` opens the first file as the buffer and hands the second to the
    // comparison, which starts as soon as that file has loaded — immediately
    // for a small file, when the worker lands for a large one.
    let mut targets = args.targets;
    let compared = if args.diff { targets.pop() } else { None };
    let mut app = App::new_with_targets(
        config,
        loaded.path,
        warnings,
        guard.enhanced_keys(),
        targets
            .iter()
            .map(|t| vibe::app::OpenTarget {
                path: t.path.clone(),
                line: t.line,
                column: t.column,
            })
            .collect(),
    );
    if let Some(other) = compared {
        app.compare_with_path(other.path);
    }

    let result = if args.smoke {
        app.run_once(&mut terminal)
    } else {
        app.run(&mut terminal)
    };

    // The loop normally consumes a termination signal itself and returns
    // `Error::Signal`. This fallback covers a signal that landed after the
    // loop returned and the (unlikely) case where the watcher thread could
    // not be started.
    let pending = vibe::terminal::take_pending_signal();
    guard.restore();

    match result {
        Ok(()) => match pending {
            Some(signal) => ExitCode::from(vibe::terminal::signal_exit_status(signal) as u8),
            None => ExitCode::from(app.exit_code as u8),
        },
        Err(vibe::Error::Signal(signal)) => {
            ExitCode::from(vibe::terminal::signal_exit_status(signal) as u8)
        }
        Err(e) => {
            eprintln!("vibe: {e}");
            ExitCode::from(1)
        }
    }
}
