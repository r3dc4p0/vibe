//! Real-terminal lifecycle tests.
//!
//! Every case runs in a child copy of this test binary attached to its own
//! pseudo terminal. That keeps raw mode, termios restoration and signal
//! delivery out of the test process itself: signals are sent to the child PID
//! only, never to this process or its process group, and every wait has a
//! deadline.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use vibe::config::Enhancement;
use vibe::terminal::{self, TerminalGuard};

const CHILD_MODE: &str = "VIBE_TERMINAL_LIFECYCLE_MODE";
const CHILD_SIGNAL: &str = "VIBE_TERMINAL_LIFECYCLE_SIGNAL";

const READY: &[u8] = b"CHILD-READY";
const RESTORED: &[u8] = b"CHILD-RESTORED";

const LEAVE_ALTERNATE: &[u8] = b"\x1b[?1049l";
const DISABLE_PASTE: &[u8] = b"\x1b[?2004l";

/// The child half. It only does anything when the parent sets `CHILD_MODE`;
/// otherwise the `#[ignore]` marker keeps it out of normal runs.
#[test]
#[ignore = "spawned under a PTY by the parent tests"]
fn lifecycle_child() {
    let mode = match std::env::var(CHILD_MODE) {
        Ok(mode) => mode,
        Err(_) => return,
    };

    match mode.as_str() {
        "signal" => {
            let _signal: i32 = std::env::var(CHILD_SIGNAL)
                .expect("child signal")
                .parse()
                .expect("numeric signal");
            terminal::install_signal_handlers();
            let guard = TerminalGuard::enter(false, Enhancement::Off).expect("enter terminal");
            mark(READY);
            // `_exit` runs no destructors, but leak the guard anyway so the
            // test cannot accidentally be satisfied by a `Drop` restore.
            std::mem::forget(guard);
            loop {
                std::thread::park_timeout(Duration::from_secs(60));
            }
        }
        "bridge" => {
            terminal::install_signal_handlers();
            let guard = TerminalGuard::enter(false, Enhancement::Off).expect("enter terminal");
            mark(READY);
            // The editor loop consumes the signal; only explicit restoration
            // may run, so a `Drop` restore cannot satisfy this test.
            std::mem::forget(guard);
            let _bridge = terminal::SignalBridge::activate();
            loop {
                if let Some(signal) = terminal::take_pending_signal() {
                    terminal::restore_terminal();
                    mark(RESTORED);
                    std::process::exit(terminal::signal_exit_status(signal));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        "drop" => {
            let mut guard = TerminalGuard::enter(false, Enhancement::Off).expect("enter terminal");
            mark(READY);
            guard.restore();
            drop(guard);
            mark(RESTORED);
        }
        "drop_only" => {
            let guard = TerminalGuard::enter(false, Enhancement::Off).expect("enter terminal");
            mark(READY);
            drop(guard);
            mark(RESTORED);
        }
        "panic" => {
            let guard = TerminalGuard::enter(false, Enhancement::Off).expect("enter terminal");
            mark(READY);
            // Leak the guard so only the panic hook can restore. The harness
            // fails the test after unwinding, but forgetting makes the test
            // prove which path did the restoration.
            std::mem::forget(guard);
            panic!("intentional terminal lifecycle panic");
        }
        other => panic!("unknown child mode {other}"),
    }
}

fn mark(bytes: &[u8]) {
    let mut out = io::stdout();
    out.write_all(bytes).expect("write marker");
    out.flush().expect("flush marker");
}

// ---------------------------------------------------------------------------
// Minimal PTY plumbing
// ---------------------------------------------------------------------------

/// `ptsname` is not required to be thread-safe; tests run in parallel.
static PTY_OPEN: Mutex<()> = Mutex::new(());

fn open_pty() -> io::Result<(File, File)> {
    let _lock = PTY_OPEN.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        if master < 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::grantpt(master) != 0 || libc::unlockpt(master) != 0 {
            let err = io::Error::last_os_error();
            libc::close(master);
            return Err(err);
        }
        let name = libc::ptsname(master);
        if name.is_null() {
            let err = io::Error::last_os_error();
            libc::close(master);
            return Err(err);
        }
        let slave = libc::open(name, libc::O_RDWR | libc::O_NOCTTY);
        if slave < 0 {
            let err = io::Error::last_os_error();
            libc::close(master);
            return Err(err);
        }

        // Give the editor a predictable canvas.
        let size = libc::winsize {
            ws_row: 24,
            ws_col: 80,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        libc::ioctl(master, libc::TIOCSWINSZ, &size);

        let flags = libc::fcntl(master, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }

        Ok((File::from_raw_fd(master), File::from_raw_fd(slave)))
    }
}

fn spawn_child(mode: &str, signal: Option<i32>, slave: &File, temp: &Path) -> io::Result<Child> {
    let exe = std::env::current_exe()?;
    let mut cmd = Command::new(exe);
    cmd.arg("--exact")
        .arg("lifecycle_child")
        .arg("--ignored")
        .arg("--nocapture")
        .env(CHILD_MODE, mode)
        // Keep any real user config, recovery and logs out of the picture.
        .env("HOME", temp)
        .env("XDG_CONFIG_HOME", temp.join("config"))
        .env("XDG_DATA_HOME", temp.join("data"))
        .env("XDG_STATE_HOME", temp.join("state"))
        .env("XDG_CACHE_HOME", temp.join("cache"))
        .env_remove("VIBE_ENHANCED_KEYS")
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave.try_clone()?));

    if let Some(signal) = signal {
        cmd.env(CHILD_SIGNAL, signal.to_string());
    }

    cmd.spawn()
}

fn read_with_deadline(master: &mut File, needle: &[u8], timeout: Duration) -> io::Result<Vec<u8>> {
    let mut seen = Vec::new();
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 4096];

    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let millis = remaining.as_millis().min(i32::MAX as u128) as i32;
        let mut poll = libc::pollfd {
            fd: master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut poll, 1, millis) };
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if ready == 0 {
            break;
        }

        match master.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                seen.extend_from_slice(&buf[..n]);
                if contains(&seen, needle) {
                    return Ok(seen);
                }
            }
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(ref e) if e.raw_os_error() == Some(libc::EIO) => break,
            Err(e) => return Err(e),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!(
            "did not see {:?} within {timeout:?}; saw {:?}",
            String::from_utf8_lossy(needle),
            String::from_utf8_lossy(&seen)
        ),
    ))
}

fn drain(master: &mut File, timeout: Duration) -> Vec<u8> {
    let mut out = Vec::new();
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 4096];

    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let millis = remaining.as_millis().min(i32::MAX as u128) as i32;
        let mut poll = libc::pollfd {
            fd: master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut poll, 1, millis) };
        if ready <= 0 {
            break;
        }
        match master.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(ref e) if e.raw_os_error() == Some(libc::EIO) => break,
            Err(_) => break,
        }
    }
    out
}

/// Wait for the child, draining its terminal the whole time.
///
/// Draining is not tidiness: a pseudo-terminal has a small buffer, and a child
/// that writes more than fits blocks on the write and never exits. A panicking
/// child with `RUST_BACKTRACE=1` — which CI sets — writes a backtrace far larger
/// than that buffer, so a wait that does not read deadlocks until the timeout.
fn wait_for_exit(
    child: &mut Child,
    master: &mut File,
    timeout: Duration,
    output: &mut Vec<u8>,
) -> ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("child did not exit within {timeout:?}");
        }
        output.extend(drain(master, Duration::from_millis(20)));
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn echo_enabled(master: &File) -> bool {
    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::tcgetattr(master.as_raw_fd(), &mut termios) };
    assert_eq!(result, 0, "tcgetattr: {}", io::Error::last_os_error());
    termios.c_lflag & libc::ECHO != 0
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn count(haystack: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || haystack.len() < needle.len() {
        return 0;
    }
    haystack
        .windows(needle.len())
        .filter(|window| *window == needle)
        .count()
}

// ---------------------------------------------------------------------------
// Parent tests
// ---------------------------------------------------------------------------

#[test]
fn terminal_signal_restores_once_and_exits_128_plus_signal() {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
        run_signal_case(signal);
    }
}

fn run_signal_case(signal: i32) {
    let temp = tempfile::tempdir().expect("temp dir");
    let (mut master, slave) = open_pty().expect("open pty");
    let mut child = spawn_child("signal", Some(signal), &slave, temp.path()).expect("spawn child");

    let mut output = read_with_deadline(&mut master, READY, Duration::from_secs(10))
        .expect("child reaches raw mode");

    assert!(
        !echo_enabled(&master),
        "the child should be in raw mode before the signal"
    );

    // The child PID only: never signal this test process or its group.
    let sent = unsafe { libc::kill(child.id() as i32, signal) };
    assert_eq!(sent, 0, "kill: {}", io::Error::last_os_error());

    let status = wait_for_exit(
        &mut child,
        &mut master,
        Duration::from_secs(10),
        &mut output,
    );
    output.extend(drain(&mut master, Duration::from_secs(2)));

    assert_eq!(
        status.code(),
        Some(terminal::signal_exit_status(signal)),
        "signal {signal} exit status; output: {:?}",
        String::from_utf8_lossy(&output)
    );
    assert_eq!(
        count(&output, LEAVE_ALTERNATE),
        1,
        "leave alternate screen exactly once for signal {signal}"
    );
    assert_eq!(
        count(&output, DISABLE_PASTE),
        1,
        "disable bracketed paste exactly once for signal {signal}"
    );
    assert!(
        echo_enabled(&master),
        "termios ECHO restored for signal {signal}"
    );
}

#[test]
fn terminal_bridge_consumes_signal_and_restores_once() {
    // The editor loop path: the watcher must leave the signal for the loop,
    // and the loop's own restoration must be the only teardown.
    for signal in [libc::SIGINT, libc::SIGTERM] {
        let temp = tempfile::tempdir().expect("temp dir");
        let (mut master, slave) = open_pty().expect("open pty");
        let mut child =
            spawn_child("bridge", Some(signal), &slave, temp.path()).expect("spawn child");

        let mut output = read_with_deadline(&mut master, READY, Duration::from_secs(10))
            .expect("child reaches raw mode");

        let sent = unsafe { libc::kill(child.id() as i32, signal) };
        assert_eq!(sent, 0, "kill: {}", io::Error::last_os_error());

        let status = wait_for_exit(
            &mut child,
            &mut master,
            Duration::from_secs(10),
            &mut output,
        );
        output.extend(drain(&mut master, Duration::from_secs(2)));

        assert_eq!(
            status.code(),
            Some(terminal::signal_exit_status(signal)),
            "bridged signal {signal} exit status; output: {:?}",
            String::from_utf8_lossy(&output)
        );
        assert_eq!(
            count(&output, LEAVE_ALTERNATE),
            1,
            "the loop restores exactly once for signal {signal}"
        );
        assert_eq!(count(&output, DISABLE_PASTE), 1);
        assert!(echo_enabled(&master));
    }
}

#[test]
fn terminal_explicit_restore_and_drop_write_teardown_once() {
    for mode in ["drop", "drop_only"] {
        let temp = tempfile::tempdir().expect("temp dir");
        let (mut master, slave) = open_pty().expect("open pty");
        let mut child = spawn_child(mode, None, &slave, temp.path()).expect("spawn child");

        let mut output = read_with_deadline(&mut master, RESTORED, Duration::from_secs(10))
            .expect("child restores and reports");
        let status = wait_for_exit(
            &mut child,
            &mut master,
            Duration::from_secs(10),
            &mut output,
        );
        output.extend(drain(&mut master, Duration::from_secs(2)));

        assert_eq!(status.code(), Some(0), "clean child exit ({mode})");
        assert_eq!(count(&output, LEAVE_ALTERNATE), 1, "mode {mode}");
        assert_eq!(count(&output, DISABLE_PASTE), 1, "mode {mode}");
        assert!(echo_enabled(&master), "termios ECHO restored ({mode})");
    }
}

#[test]
fn terminal_panic_hook_restores_once() {
    let temp = tempfile::tempdir().expect("temp dir");
    let (mut master, slave) = open_pty().expect("open pty");
    let mut child = spawn_child("panic", None, &slave, temp.path()).expect("spawn child");

    let mut output = read_with_deadline(&mut master, READY, Duration::from_secs(10))
        .expect("child enters the terminal");

    let status = wait_for_exit(
        &mut child,
        &mut master,
        Duration::from_secs(10),
        &mut output,
    );
    output.extend(drain(&mut master, Duration::from_secs(2)));

    // The test harness catches the panic and exits 101 after our hook ran.
    assert_eq!(
        status.code(),
        Some(101),
        "panicking child exit; output: {:?}",
        String::from_utf8_lossy(&output)
    );
    assert_eq!(
        count(&output, LEAVE_ALTERNATE),
        1,
        "panic and unwinding must not restore twice"
    );
    assert_eq!(count(&output, DISABLE_PASTE), 1);
    assert!(echo_enabled(&master), "termios ECHO restored after panic");
}
