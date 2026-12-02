//! Terminal lifecycle: setup, teardown and capability detection.
//!
//! # Guaranteed restoration
//!
//! Raw mode, the alternate screen, mouse reporting, bracketed paste and the
//! Kitty keyboard protocol all leave the terminal in a state the shell cannot
//! recover from. Five mechanisms make sure they are undone, and that they are
//! undone only once:
//!
//! 1. every setup stage is tracked, and a later setup failure rolls back only
//!    the stages that actually succeeded, in reverse order;
//! 2. [`TerminalGuard`]'s `Drop`, for normal exits and recoverable errors;
//! 3. a panic hook, because release builds abort on panic and never unwind;
//! 4. a `SIGTERM`/`SIGINT`/`SIGHUP`/`SIGQUIT` handler, for `kill` and closed
//!    windows. The handler itself only records the signal and wakes a
//!    self-pipe; a normal watcher thread performs the restoration and exits
//!    with `128 + signal`;
//! 5. [`restore_terminal`], the single claim point shared by all of the above.
//!    It atomically takes ownership of the recorded stages, so the first
//!    caller restores and every later caller (panic hook, `Drop`, signal
//!    watcher) becomes a no-op.
//!
//! # Keyboard protocol detection
//!
//! crossterm's `supports_keyboard_enhancement()` writes a query and waits up to
//! **two seconds** for an answer. That would dominate startup time on terminals
//! that ignore the query, so Vibe does not probe by default. Instead `auto` mode
//! consults `$TERM` / `$TERM_PROGRAM` against a list of terminals known to
//! implement the protocol, and users can force it on or off with
//! `[terminal] keyboard_enhancement = "on"` or the `VIBE_ENHANCED_KEYS`
//! environment variable.

use std::io::{self, Read, Stdout, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};
use std::sync::Once;
use std::time::Duration;

use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use tracing::{debug, info};

use crate::config::Enhancement;

/// The concrete backend the application draws into.
pub type VibeBackend = CrosstermBackend<Stdout>;
/// The concrete terminal type.
pub type VibeTerminal = Terminal<VibeBackend>;

/// Write bytes straight to the terminal, outside the frame buffer.
///
/// The clipboard's OSC 52 sequence has to go out between frames rather than
/// into the cell grid, and it has to go out *before* the next draw so the
/// sequence is not split by a repaint. Writing through the backend keeps the
/// ordering with everything ratatui has queued.
pub fn write_raw(terminal: &mut VibeTerminal, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let backend = terminal.backend_mut();
    backend.write_all(bytes)?;
    backend.flush()
}

/// True when the terminal is believed to speak the Kitty keyboard protocol.
///
/// Detection is name based on purpose: it is instantaneous and never blocks.
pub fn terminal_supports_enhancement() -> bool {
    let term = std::env::var("TERM")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let program = std::env::var("TERM_PROGRAM")
        .unwrap_or_default()
        .to_ascii_lowercase();

    if std::env::var_os("KITTY_WINDOW_ID").is_some() || std::env::var_os("WEZTERM_PANE").is_some() {
        return true;
    }
    if term.contains("kitty") || term.contains("wezterm") || term.contains("ghostty") {
        return true;
    }
    matches!(
        program.as_str(),
        "iterm.app" | "wezterm" | "ghostty" | "vscode" | "kitty" | "rio" | "tabby" | "warpterminal"
    )
}

/// Decide whether to push the enhancement flags.
pub fn should_enable_enhancement(mode: Enhancement) -> bool {
    // An explicit environment override always wins, so users can fix a
    // mis-detected terminal without editing a config file.
    if let Ok(value) = std::env::var("VIBE_ENHANCED_KEYS") {
        if let Some(m) = Enhancement::parse(&value) {
            return match m {
                Enhancement::On => true,
                Enhancement::Off => false,
                Enhancement::Auto => terminal_supports_enhancement(),
            };
        }
    }
    match mode {
        Enhancement::On => true,
        Enhancement::Off => false,
        Enhancement::Auto => terminal_supports_enhancement(),
    }
}

// ---------------------------------------------------------------------------
// Tracked setup stages
// ---------------------------------------------------------------------------

/// The terminal modes Vibe can acquire, in acquisition order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Stages(u8);

impl Stages {
    const RAW: Stages = Stages(0b0_0001);
    const ALTERNATE: Stages = Stages(0b0_0010);
    const BRACKETED_PASTE: Stages = Stages(0b0_0100);
    const MOUSE: Stages = Stages(0b0_1000);
    const ENHANCED_KEYS: Stages = Stages(0b1_0000);

    fn insert(&mut self, stage: Stages) {
        self.0 |= stage.0;
    }

    fn contains(self, stage: Stages) -> bool {
        self.0 & stage.0 == stage.0
    }

    fn is_empty(self) -> bool {
        self.0 == 0
    }

    fn intersection(self, other: Stages) -> Stages {
        Stages(self.0 & other.0)
    }
}

/// Stages currently believed to be applied by this process.
///
/// Publishing after each successful step means a panic during setup still has
/// something accurate to restore. Claiming the whole set with `swap(0)` makes
/// restoration single-owner no matter whether it is reached through `Drop`,
/// the panic hook or the signal watcher.
static ACQUIRED: AtomicU8 = AtomicU8::new(0);

fn publish(stage: Stages) {
    ACQUIRED.fetch_or(stage.0, Ordering::SeqCst);
}

fn claim_acquired() -> Stages {
    Stages(ACQUIRED.swap(0, Ordering::SeqCst))
}

/// True while `enter_with` is still publishing stages.
///
/// A signal that lands between a successful syscall and its `fetch_or` would
/// otherwise let the watcher see a stage that has not been recorded yet. The
/// watcher waits for setup to go idle, by which point every successful stage
/// is published (or the failed setup has already rolled everything back).
static SETUP_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Clears [`SETUP_ACTIVE`] on every return path, including `?`.
struct SetupGate;

impl SetupGate {
    fn begin() -> Self {
        SETUP_ACTIVE.store(true, Ordering::SeqCst);
        Self
    }
}

impl Drop for SetupGate {
    fn drop(&mut self) {
        SETUP_ACTIVE.store(false, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------------------
// Injectable terminal operations
// ---------------------------------------------------------------------------

/// The side effects of terminal lifecycle.
///
/// Kept behind a trait so setup/rollback ordering and failure handling can be
/// exercised deterministically without touching a real terminal.
trait TerminalOps {
    fn enable_raw(&mut self) -> io::Result<()>;
    fn enter_alternate(&mut self) -> io::Result<()>;
    fn enable_bracketed_paste(&mut self) -> io::Result<()>;
    fn enable_mouse(&mut self) -> io::Result<()>;
    fn push_enhanced_keys(&mut self) -> io::Result<()>;
    fn pop_enhanced_keys(&mut self) -> io::Result<()>;
    fn disable_mouse(&mut self) -> io::Result<()>;
    fn disable_bracketed_paste(&mut self) -> io::Result<()>;
    fn leave_alternate(&mut self) -> io::Result<()>;
    fn disable_raw(&mut self) -> io::Result<()>;
    fn flush(&mut self) -> io::Result<()>;
}

/// The real implementation, writing crossterm sequences to stdout.
struct CrosstermOps {
    out: Stdout,
}

impl CrosstermOps {
    fn new() -> Self {
        Self { out: io::stdout() }
    }
}

impl TerminalOps for CrosstermOps {
    fn enable_raw(&mut self) -> io::Result<()> {
        enable_raw_mode()
    }

    fn enter_alternate(&mut self) -> io::Result<()> {
        execute!(&mut self.out, EnterAlternateScreen)
    }

    fn enable_bracketed_paste(&mut self) -> io::Result<()> {
        execute!(&mut self.out, EnableBracketedPaste)
    }

    fn enable_mouse(&mut self) -> io::Result<()> {
        execute!(&mut self.out, EnableMouseCapture)
    }

    fn push_enhanced_keys(&mut self) -> io::Result<()> {
        execute!(
            &mut self.out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
    }

    fn pop_enhanced_keys(&mut self) -> io::Result<()> {
        execute!(&mut self.out, PopKeyboardEnhancementFlags)
    }

    fn disable_mouse(&mut self) -> io::Result<()> {
        execute!(&mut self.out, DisableMouseCapture)
    }

    fn disable_bracketed_paste(&mut self) -> io::Result<()> {
        execute!(&mut self.out, DisableBracketedPaste)
    }

    fn leave_alternate(&mut self) -> io::Result<()> {
        execute!(&mut self.out, LeaveAlternateScreen)
    }

    fn disable_raw(&mut self) -> io::Result<()> {
        disable_raw_mode()
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Undo the given stages in reverse acquisition order.
fn undo(ops: &mut dyn TerminalOps, stages: Stages) {
    if stages.is_empty() {
        return;
    }
    if stages.contains(Stages::ENHANCED_KEYS) {
        let _ = ops.pop_enhanced_keys();
    }
    if stages.contains(Stages::MOUSE) {
        let _ = ops.disable_mouse();
    }
    if stages.contains(Stages::BRACKETED_PASTE) {
        let _ = ops.disable_bracketed_paste();
    }
    if stages.contains(Stages::ALTERNATE) {
        let _ = ops.leave_alternate();
    }
    if stages.contains(Stages::RAW) {
        let _ = ops.disable_raw();
    }
    let _ = ops.flush();
}

/// Best-effort terminal restoration, callable from normal and panic contexts.
///
/// Safe to call more than once: only the call that wins the atomic claim
/// writes to the terminal. Do **not** call this from a signal handler; the
/// handler only records the signal and wakes the watcher thread.
pub fn restore_terminal() {
    let claimed = claim_acquired();
    undo(&mut CrosstermOps::new(), claimed);
}

/// Perform one setup step, recording it only after it succeeded.
///
/// On failure, everything acquired so far is rolled back before returning the
/// original error, so a partial setup never escapes.
fn setup_step(
    ops: &mut dyn TerminalOps,
    stages: &mut Stages,
    stage: Stages,
    action: impl FnOnce(&mut dyn TerminalOps) -> io::Result<()>,
) -> io::Result<()> {
    match action(ops) {
        Ok(()) => {
            stages.insert(stage);
            publish(stage);
            Ok(())
        }
        Err(e) => {
            rollback(ops, *stages);
            Err(e)
        }
    }
}

/// Roll back exactly the stages this setup still owns.
fn rollback(ops: &mut dyn TerminalOps, stages: Stages) {
    if stages.is_empty() {
        return;
    }
    // Clear only this setup's bits, and undo only the ones still present: a
    // panic hook or signal watcher may already have restored some of them.
    let owned = Stages(ACQUIRED.fetch_and(!stages.0, Ordering::SeqCst)).intersection(stages);
    undo(ops, owned);
}

// ---------------------------------------------------------------------------
// Guard
// ---------------------------------------------------------------------------

/// Owns the terminal for the lifetime of the application.
pub struct TerminalGuard {
    ops: Box<dyn TerminalOps + Send>,
    enhanced: bool,
    active: bool,
}

impl TerminalGuard {
    /// Enter raw mode, the alternate screen and the requested input modes.
    ///
    /// Any failure rolls the terminal back to the state it had before this
    /// call. The panic hook is installed before the first mode is changed, so
    /// a panic during setup is covered too.
    pub fn enter(mouse: bool, enhancement: Enhancement) -> io::Result<Self> {
        install_panic_hook();
        TerminalGuard::enter_with(Box::new(CrosstermOps::new()), mouse, enhancement)
    }

    fn enter_with(
        mut ops: Box<dyn TerminalOps + Send>,
        mouse: bool,
        enhancement: Enhancement,
    ) -> io::Result<Self> {
        let _setup = SetupGate::begin();
        let mut stages = Stages::default();

        setup_step(ops.as_mut(), &mut stages, Stages::RAW, |o| o.enable_raw())?;
        setup_step(ops.as_mut(), &mut stages, Stages::ALTERNATE, |o| {
            o.enter_alternate()
        })?;
        setup_step(ops.as_mut(), &mut stages, Stages::BRACKETED_PASTE, |o| {
            o.enable_bracketed_paste()
        })?;
        if mouse {
            setup_step(ops.as_mut(), &mut stages, Stages::MOUSE, |o| {
                o.enable_mouse()
            })?;
        }

        // `enhanced` means "the terminal accepted the push sequence", not
        // "the terminal probably supports it". A rejected push is a
        // documented degradation, not a startup failure, so it is not rolled
        // back (nothing was acquired) and must never be popped.
        let mut enhanced = false;
        if should_enable_enhancement(enhancement) {
            match ops.push_enhanced_keys() {
                Ok(()) => {
                    stages.insert(Stages::ENHANCED_KEYS);
                    publish(Stages::ENHANCED_KEYS);
                    enhanced = true;
                }
                Err(e) => debug!(error = %e, "keyboard enhancement rejected by terminal"),
            }
        }

        info!(
            enhanced_keys = enhanced,
            mouse,
            term = %crate::platform::term_name(),
            "terminal initialised"
        );
        Ok(Self {
            ops,
            enhanced,
            active: true,
        })
    }

    /// Build a ratatui terminal on stdout.
    pub fn terminal(&self) -> io::Result<VibeTerminal> {
        let backend = CrosstermBackend::new(io::stdout());
        Terminal::new(backend)
    }

    /// True when the enhanced keyboard protocol is active.
    pub fn enhanced_keys(&self) -> bool {
        self.enhanced
    }

    /// Undo everything. Safe to call more than once.
    pub fn restore(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let claimed = claim_acquired();
        undo(self.ops.as_mut(), claimed);
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Chain a restoration hook in front of whatever hook was installed before.
///
/// Installed once, so repeated `enter` calls in one process (tests, embedded
/// use) do not stack hooks.
fn install_panic_hook() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            previous(info);
        }));
    });
}

// ---------------------------------------------------------------------------
// Signals
// ---------------------------------------------------------------------------

/// The first termination signal received, or zero.
///
/// Signal handlers only store here. It is read by the watcher thread (and is
/// available to a future main-loop bridge) in normal context.
static PENDING_SIGNAL: AtomicI32 = AtomicI32::new(0);

const TERMINATION_SIGNALS: [i32; 4] = [
    signal_hook::consts::SIGTERM,
    signal_hook::consts::SIGINT,
    signal_hook::consts::SIGHUP,
    signal_hook::consts::SIGQUIT,
];

/// The first termination signal seen, if any.
pub fn pending_signal() -> Option<i32> {
    match PENDING_SIGNAL.load(Ordering::SeqCst) {
        0 => None,
        signal => Some(signal),
    }
}

/// Take the first termination signal, clearing it.
///
/// The editor loop checks this between frames. Consuming the signal lets the
/// process unwind through the normal shutdown path, which is the only place
/// that can write the final recovery snapshot. Without a consumer the signal
/// watcher thread restores the terminal and exits directly.
pub fn take_pending_signal() -> Option<i32> {
    match PENDING_SIGNAL.swap(0, Ordering::SeqCst) {
        0 => None,
        signal => Some(signal),
    }
}

/// True while the editor loop is polling [`take_pending_signal`].
///
/// Signal watchers use this to decide whether to give the loop a bounded
/// chance to consume the signal (and write the final recovery state) or to
/// restore and exit on their own.
static BRIDGE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Marks the editor loop as a signal consumer for its lifetime.
///
/// A signal that arrives while the guard is alive is left for the loop's
/// [`take_pending_signal`] call; if the loop does not consume it within a
/// short grace period, the watcher still restores the terminal and exits.
pub struct SignalBridge;

impl SignalBridge {
    /// Activate the bridge until the returned guard is dropped.
    pub fn activate() -> Self {
        BRIDGE_ACTIVE.store(true, Ordering::SeqCst);
        Self
    }
}

impl Drop for SignalBridge {
    fn drop(&mut self) {
        BRIDGE_ACTIVE.store(false, Ordering::SeqCst);
    }
}

/// Conventional shell status for a process killed by `signal`.
pub const fn signal_exit_status(signal: i32) -> i32 {
    128 + signal
}

/// Install handlers for the signals that can kill us while in raw mode.
///
/// The handlers do nothing but record the signal and write one byte to a
/// self-pipe: both are async-signal-safe. All terminal work, including the
/// best-effort restoration, happens on a normal watcher thread. The watcher
/// deliberately does not run the editor's clean shutdown; recovery snapshots
/// already on disk are left untouched, and the process exits with
/// `128 + signal`.
pub fn install_signal_handlers() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        if let Err(e) = install_signal_handlers_inner() {
            debug!(error = %e, "could not install signal handlers");
        }
    });
}

fn install_signal_handlers_inner() -> io::Result<()> {
    for signal in TERMINATION_SIGNALS {
        let (read, write) = UnixStream::pair()?;

        // Start the reader before the handler exists: no signal can write to
        // an unread pipe, and if the thread cannot be created no handler is
        // installed, leaving the default (process-terminating) disposition.
        std::thread::Builder::new()
            .name(format!("vibe-signal-{signal}"))
            .spawn(move || signal_watcher(read, signal))?;

        // The handler only writes to this pipe. The watcher knows which
        // signal it belongs to, so termination does not depend on a separate
        // atomic being updated.
        signal_hook::low_level::pipe::register(signal, write)?;

        // Also record it for `pending_signal`/`take_pending_signal`. This is
        // best effort: the watcher above already owns termination.
        if let Err(e) = unsafe {
            signal_hook::low_level::register(signal, move || {
                let _ =
                    PENDING_SIGNAL.compare_exchange(0, signal, Ordering::SeqCst, Ordering::SeqCst);
            })
        } {
            debug!(error = %e, signal, "could not record signal for polling");
        }
    }
    Ok(())
}

/// Wait for this signal's self-pipe, then restore in normal context and exit.
///
/// When the editor loop is running as a signal consumer, the watcher records
/// the signal and waits a bounded grace period for the loop to take it. The
/// loop then returns through the normal shutdown path, which writes the final
/// recovery snapshot; the watcher parks instead of racing it to `_exit`. If
/// the loop is not consuming signals (or is unresponsive), the watcher falls
/// back to restoring and exiting on its own.
fn signal_watcher(mut read: UnixStream, signal: i32) -> ! {
    let mut buf = [0u8; 64];
    loop {
        match read.read(&mut buf) {
            Ok(0) => park_forever(),
            Ok(_) => {
                wait_for_setup_idle();
                // The dedicated recorder may not have been installed yet (or
                // may have lost the race with this pipe write). Record it here
                // so the loop bridge can observe the signal too.
                let _ =
                    PENDING_SIGNAL.compare_exchange(0, signal, Ordering::SeqCst, Ordering::SeqCst);
                if BRIDGE_ACTIVE.load(Ordering::SeqCst) {
                    // The event loop polls at least every 200 ms; the deadline
                    // only has to cover a slow frame or shutdown.
                    for _ in 0..400 {
                        if PENDING_SIGNAL.load(Ordering::SeqCst) == 0 {
                            park_forever();
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                restore_terminal();
                signal_hook::low_level::exit(signal_exit_status(signal));
            }
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => park_forever(),
        }
    }
}

/// Let an in-progress setup finish publishing or roll back.
///
/// Bounded so a stuck setup cannot keep a termination signal from exiting.
fn wait_for_setup_idle() {
    for _ in 0..10_000 {
        if !SETUP_ACTIVE.load(Ordering::SeqCst) {
            return;
        }
        std::thread::yield_now();
    }
    debug!("terminal setup still marked active; restoring what is published");
}

/// The watcher must never return, or the process would silently lose signal
/// termination. Blocking here leaves the default behaviour to the next signal.
fn park_forever() -> ! {
    loop {
        std::thread::park();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, MutexGuard};

    use super::*;

    #[test]
    fn enhancement_modes_parse() {
        assert_eq!(Enhancement::parse("auto"), Some(Enhancement::Auto));
        assert_eq!(Enhancement::parse("ON"), Some(Enhancement::On));
        assert_eq!(Enhancement::parse("off"), Some(Enhancement::Off));
        assert_eq!(Enhancement::parse("maybe"), None);
    }

    #[test]
    fn explicit_modes_do_not_depend_on_the_terminal() {
        assert!(should_enable_enhancement(Enhancement::On));
        assert!(!should_enable_enhancement(Enhancement::Off));
    }

    #[test]
    fn auto_detection_never_panics() {
        let _ = terminal_supports_enhancement();
    }

    // ------------------------------------------------------------- injected

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Op {
        EnableRaw,
        EnterAlternate,
        EnableBracketedPaste,
        EnableMouse,
        PushEnhanced,
        PopEnhanced,
        DisableMouse,
        DisableBracketedPaste,
        LeaveAlternate,
        DisableRaw,
        Flush,
    }

    #[derive(Clone, Default)]
    struct MockOps {
        log: Arc<Mutex<Vec<Op>>>,
        fail_on: Arc<Mutex<Option<Op>>>,
    }

    impl MockOps {
        fn failing(op: Op) -> Self {
            let mock = Self::default();
            *mock.fail_on.lock().unwrap() = Some(op);
            mock
        }

        fn record(&self, op: Op) -> io::Result<()> {
            self.log.lock().unwrap().push(op);
            if *self.fail_on.lock().unwrap() == Some(op) {
                Err(io::Error::other("injected terminal op failure"))
            } else {
                Ok(())
            }
        }
    }

    impl TerminalOps for MockOps {
        fn enable_raw(&mut self) -> io::Result<()> {
            self.record(Op::EnableRaw)
        }
        fn enter_alternate(&mut self) -> io::Result<()> {
            self.record(Op::EnterAlternate)
        }
        fn enable_bracketed_paste(&mut self) -> io::Result<()> {
            self.record(Op::EnableBracketedPaste)
        }
        fn enable_mouse(&mut self) -> io::Result<()> {
            self.record(Op::EnableMouse)
        }
        fn push_enhanced_keys(&mut self) -> io::Result<()> {
            self.record(Op::PushEnhanced)
        }
        fn pop_enhanced_keys(&mut self) -> io::Result<()> {
            self.record(Op::PopEnhanced)
        }
        fn disable_mouse(&mut self) -> io::Result<()> {
            self.record(Op::DisableMouse)
        }
        fn disable_bracketed_paste(&mut self) -> io::Result<()> {
            self.record(Op::DisableBracketedPaste)
        }
        fn leave_alternate(&mut self) -> io::Result<()> {
            self.record(Op::LeaveAlternate)
        }
        fn disable_raw(&mut self) -> io::Result<()> {
            self.record(Op::DisableRaw)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.record(Op::Flush)
        }
    }

    /// These tests share the process-wide `ACQUIRED` claim.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn test_lock() -> MutexGuard<'static, ()> {
        let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        ACQUIRED.store(0, Ordering::SeqCst);
        SETUP_ACTIVE.store(false, Ordering::SeqCst);
        PENDING_SIGNAL.store(0, Ordering::SeqCst);
        guard
    }

    #[test]
    fn every_setup_failure_rolls_back_only_acquired_stages() {
        use Op::*;

        let _lock = test_lock();
        let cases: &[(Op, &[Op])] = &[
            (EnableRaw, &[]),
            (EnterAlternate, &[DisableRaw, Flush]),
            (EnableBracketedPaste, &[LeaveAlternate, DisableRaw, Flush]),
            (
                EnableMouse,
                &[DisableBracketedPaste, LeaveAlternate, DisableRaw, Flush],
            ),
        ];

        for (fail_on, expected_tail) in cases {
            let mock = MockOps::failing(*fail_on);
            let log = mock.log.clone();
            let err = match TerminalGuard::enter_with(Box::new(mock), true, Enhancement::Off) {
                Ok(_) => panic!("setup should fail at {fail_on:?}"),
                Err(e) => e,
            };
            assert_eq!(err.kind(), io::ErrorKind::Other, "{fail_on:?}");

            let ops = log.lock().unwrap().clone();
            assert_eq!(
                &ops[ops.len() - expected_tail.len()..],
                *expected_tail,
                "rollback after failure at {fail_on:?}"
            );
            // The failing call is the last setup call before the rollback.
            assert_eq!(ops[ops.len() - expected_tail.len() - 1], *fail_on);
            assert_eq!(ACQUIRED.load(Ordering::SeqCst), 0, "{fail_on:?}");
        }
    }

    #[test]
    fn push_failure_is_degradation_not_setup_failure() {
        let _lock = test_lock();
        let mock = MockOps::failing(Op::PushEnhanced);
        let log = mock.log.clone();
        let mut guard = TerminalGuard::enter_with(Box::new(mock), true, Enhancement::On)
            .expect("a rejected enhancement push must not fail startup");

        assert!(!guard.enhanced_keys());
        assert_eq!(
            ACQUIRED.load(Ordering::SeqCst),
            Stages::RAW.0 | Stages::ALTERNATE.0 | Stages::BRACKETED_PASTE.0 | Stages::MOUSE.0
        );

        log.lock().unwrap().clear();
        guard.restore();
        assert_eq!(
            log.lock().unwrap().clone(),
            vec![
                Op::DisableMouse,
                Op::DisableBracketedPaste,
                Op::LeaveAlternate,
                Op::DisableRaw,
                Op::Flush,
            ],
            "nothing was pushed, so nothing may be popped"
        );
    }

    #[test]
    fn enhanced_keys_true_only_after_push_and_popped_once() {
        let _lock = test_lock();
        let mock = MockOps::default();
        let log = mock.log.clone();
        let mut guard = TerminalGuard::enter_with(Box::new(mock), false, Enhancement::On)
            .expect("setup succeeds");
        assert!(guard.enhanced_keys());

        log.lock().unwrap().clear();
        guard.restore();
        assert_eq!(
            log.lock().unwrap().clone(),
            vec![
                Op::PopEnhanced,
                Op::DisableBracketedPaste,
                Op::LeaveAlternate,
                Op::DisableRaw,
                Op::Flush,
            ]
        );
    }

    #[test]
    fn explicit_restore_then_drop_restores_once() {
        let _lock = test_lock();
        let mock = MockOps::default();
        let log = mock.log.clone();
        let mut guard = TerminalGuard::enter_with(Box::new(mock), false, Enhancement::Off)
            .expect("setup succeeds");

        log.lock().unwrap().clear();
        guard.restore();
        let after_first = log.lock().unwrap().len();
        assert!(after_first > 0);

        guard.restore();
        drop(guard);
        assert_eq!(
            log.lock().unwrap().len(),
            after_first,
            "a second restore must not write"
        );
        assert_eq!(claim_acquired(), Stages::default());
    }

    #[test]
    fn panic_claim_then_guard_restore_does_not_repeat() {
        let _lock = test_lock();
        let mock = MockOps::default();
        let log = mock.log.clone();
        let mut guard = TerminalGuard::enter_with(Box::new(mock), true, Enhancement::On)
            .expect("setup succeeds");

        log.lock().unwrap().clear();

        // The panic hook runs first and claims the process-wide stages.
        let mut panic_ops = MockOps::default();
        let panic_log = panic_ops.log.clone();
        let claimed = claim_acquired();
        assert!(!claimed.is_empty());
        undo(&mut panic_ops, claimed);
        assert_eq!(
            *panic_log.lock().unwrap(),
            vec![
                Op::PopEnhanced,
                Op::DisableMouse,
                Op::DisableBracketedPaste,
                Op::LeaveAlternate,
                Op::DisableRaw,
                Op::Flush,
            ]
        );

        // Unwinding then drops the guard (or calls restore) — it must not
        // touch the terminal again.
        guard.restore();
        drop(guard);
        assert!(
            log.lock().unwrap().is_empty(),
            "guard restored what the panic hook had already claimed"
        );
    }

    #[test]
    fn signal_status_is_128_plus_signal() {
        assert_eq!(signal_exit_status(signal_hook::consts::SIGINT), 130);
        assert_eq!(signal_exit_status(signal_hook::consts::SIGTERM), 143);
        assert_eq!(signal_exit_status(signal_hook::consts::SIGHUP), 129);
        assert_eq!(signal_exit_status(signal_hook::consts::SIGQUIT), 131);
    }

    #[test]
    fn pending_signal_keeps_the_first_and_is_taken_once() {
        use std::sync::atomic::Ordering;

        let _lock = test_lock();
        let _ = PENDING_SIGNAL.compare_exchange(
            0,
            signal_hook::consts::SIGINT,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
        let _ = PENDING_SIGNAL.compare_exchange(
            0,
            signal_hook::consts::SIGTERM,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );

        assert_eq!(pending_signal(), Some(signal_hook::consts::SIGINT));
        assert_eq!(take_pending_signal(), Some(signal_hook::consts::SIGINT));
        assert_eq!(pending_signal(), None);
        assert_eq!(take_pending_signal(), None);
    }
}
