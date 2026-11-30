//! The advisory lock that decides whether a session is active.
//!
//! A heartbeat timestamp is informational: a process that is stopped, swapped
//! or merely slow still owns its files, and a PID can be reused. The OS lock is
//! the authority. The lock file is created under a unique temporary name,
//! locked, and only then renamed into place, so a visible `lock` file is always
//! already held by its creator.

use std::fs::File;
#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

/// A locked session file. Dropping it releases the OS lock.
#[derive(Debug)]
pub(crate) struct LockFile {
    #[allow(dead_code)]
    file: File,
    #[allow(dead_code)]
    path: PathBuf,
}

#[cfg(unix)]
pub(crate) enum TryLock {
    Acquired(LockFile),
    Busy,
}

/// Create the session lock, acquire it, and publish it as `lock`.
#[cfg(unix)]
pub(crate) fn create_locked(session_dir: &Path) -> io::Result<LockFile> {
    use std::fs;

    let temp = unique_temp_path(session_dir, ".lock");
    let file = super::fsops::create_private_file(&temp)?;
    if let Err(error) = acquire_exclusive(&file) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    let path = session_dir.join(super::LOCK_FILE);
    if let Err(error) = fs::rename(&temp, &path) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    super::fsops::sync_dir(session_dir)?;
    Ok(LockFile { file, path })
}

/// Try to take the lock of an existing session without waiting.
#[cfg(unix)]
pub(crate) fn try_lock_existing(path: &Path) -> io::Result<TryLock> {
    use std::fs;

    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session lock is a symlink",
        ));
    }
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session lock is not a regular file",
        ));
    }
    let file = fs::OpenOptions::new().read(true).write(true).open(path)?;
    match acquire_exclusive(&file) {
        Ok(()) => Ok(TryLock::Acquired(LockFile {
            file,
            path: path.to_path_buf(),
        })),
        Err(error) if is_busy(&error) => Ok(TryLock::Busy),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn acquire_exclusive(file: &File) -> io::Result<()> {
    use std::os::fd::AsFd;
    rustix::fs::flock(
        file.as_fd(),
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )
    .map_err(io::Error::from)
}

#[cfg(unix)]
fn is_busy(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(code) if code == rustix::io::Errno::WOULDBLOCK.raw_os_error()
            || code == rustix::io::Errno::AGAIN.raw_os_error()
    )
}

#[cfg(unix)]
fn unique_temp_path(dir: &Path, prefix: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let counter = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    dir.join(format!(
        "{prefix}.tmp-{}-{nanos}-{counter}",
        std::process::id()
    ))
}
