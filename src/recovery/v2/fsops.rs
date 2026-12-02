//! File primitives for the v2 store.
//!
//! Replacement is always: create a uniquely named temp in the destination
//! directory with private permissions, write it completely, flush, fsync,
//! rename, then sync the directory. A failure before the rename leaves the old
//! file untouched and removes the temp best-effort. A directory-sync failure is
//! reported even though the new bytes are already visible.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Injected filesystem operations, so tests can fail a replacement without
/// relying on root, permissions or a full disk.
pub(crate) trait ReplaceOps {
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn sync_dir(&self, dir: &Path) -> io::Result<()>;
}

struct RealOps;

impl ReplaceOps for RealOps {
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        replace_file(from, to)
    }

    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        sync_dir(dir)
    }
}

pub(crate) fn atomic_replace(target: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_replace_with(target, bytes, &RealOps)
}

pub(crate) fn atomic_replace_with(
    target: &Path,
    bytes: &[u8],
    ops: &dyn ReplaceOps,
) -> io::Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "target has no parent"))?;

    let (temp, mut file) = create_unique_temp(target)?;
    let written = (|| {
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()
    })();
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }

    if let Err(error) = ops.rename(&temp, target) {
        // The previous file, if any, is untouched. Only this call's temp goes.
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    // The bytes are visible after the rename. A sync failure is reported, not
    // rolled back: removing the new file would be worse than uncertain
    // durability.
    ops.sync_dir(parent)
}

fn create_unique_temp(target: &Path) -> io::Result<(PathBuf, File)> {
    let parent = target
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "target has no parent"))?;
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("recovery");
    let mut last = None;
    for _ in 0..64 {
        let temp = parent.join(temp_name(name, unique_nanos(), next_counter()));
        match create_private_file(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create a unique temp file",
        )
    }))
}

fn temp_name(target_name: &str, nanos: u128, counter: u64) -> String {
    format!(
        ".{target_name}.tmp-{}-{nanos}-{counter}",
        std::process::id()
    )
}

/// True for the exact temp shape written next to a record file.
///
/// Canonical records are `<16 lowercase hex>.rec`; the writer prefixes a dot and
/// appends `.tmp-<pid>-<nanos>-<counter>`. Matching the whole shape avoids
/// treating an unrelated dot-file as a record temp.
pub(crate) fn is_record_temp_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('.') else {
        return false;
    };
    let Some((stem, suffix)) = rest.split_once(".rec.tmp-") else {
        return false;
    };
    stem.len() == 16
        && stem
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && !suffix.is_empty()
}

pub(crate) fn create_private_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) = file.set_permissions(fs::Permissions::from_mode(0o600)) {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(error);
        }
    }
    Ok(file)
}

pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(path)?;
    }
    #[cfg(not(unix))]
    fs::create_dir(path)?;
    if let Err(error) = set_dir_private(path) {
        let _ = fs::remove_dir(path);
        return Err(error);
    }
    Ok(())
}

/// Create `path` if needed and make sure it is a real directory with private
/// permissions. Symlinks are refused so contents never land outside the
/// recovery root.
pub(crate) fn ensure_private_dir(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "recovery directory is a symlink",
                ));
            }
            if !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "recovery path is not a directory",
                ));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(path)?;
            let meta = fs::symlink_metadata(path)?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "recovery path is not a real directory",
                ));
            }
        }
        Err(error) => return Err(error),
    }
    set_dir_private(path)
}

#[cfg(unix)]
fn set_dir_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn set_dir_private(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
pub(crate) fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
pub(crate) fn sync_dir(_dir: &Path) -> io::Result<()> {
    // Windows has no portable directory fsync in std. The replacement path uses
    // MOVEFILE_WRITE_THROUGH so the rename itself asks the filesystem to flush.
    Ok(())
}

#[cfg(unix)]
fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

#[cfg(windows)]
fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(
            existing_file_name: *const u16,
            new_file_name: *const u16,
            flags: u32,
        ) -> i32;
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    let from = wide(from);
    let to = wide(to);
    let ok = unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(any(unix, windows)))]
fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

fn unique_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn next_counter() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingRename;

    impl ReplaceOps for FailingRename {
        fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            Err(io::Error::other("injected rename failure"))
        }

        fn sync_dir(&self, dir: &Path) -> io::Result<()> {
            sync_dir(dir)
        }
    }

    #[test]
    fn failed_replacement_keeps_the_previous_file_and_leaves_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("record");
        fs::write(&target, b"previous valid record").unwrap();

        let error = atomic_replace_with(&target, b"new record", &FailingRename).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(fs::read(&target).unwrap(), b"previous valid record");

        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("record")]);
    }

    #[test]
    fn a_successful_replacement_replaces_the_previous_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("record");
        fs::write(&target, b"old").unwrap();
        atomic_replace(&target, b"new").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        let count = fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(count, 1, "the temp was renamed away");
    }

    #[test]
    fn temp_names_are_unique() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("record");
        let (a, file) = create_unique_temp(&target).unwrap();
        let (b, file2) = create_unique_temp(&target).unwrap();
        drop(file);
        drop(file2);
        assert_ne!(a, b);
        let _ = fs::remove_file(a);
        let _ = fs::remove_file(b);
    }

    #[test]
    fn record_temp_classification_matches_the_real_writer_shape() {
        let real = temp_name("0000000000000001.rec", 123_456_789, 7);
        assert_eq!(
            real,
            format!(
                ".0000000000000001.rec.tmp-{}-123456789-7",
                std::process::id()
            )
        );
        assert!(is_record_temp_name(&real));
        assert!(!is_record_temp_name("0000000000000001.rec"));
        assert!(!is_record_temp_name(".0000000000000001.rec.tmp-"));
        assert!(!is_record_temp_name(".000000000000000A.rec.tmp-1-2-3"));
        assert!(!is_record_temp_name(".manifest.tmp-1-2-3"));
        assert!(!is_record_temp_name(".tmp-1-2-3"));

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("0000000000000001.rec");
        let (temp, file) = create_unique_temp(&target).unwrap();
        let actual = temp.file_name().unwrap().to_str().unwrap();
        assert!(
            is_record_temp_name(actual),
            "actual writer temp was not classified: {actual}"
        );
        drop(file);
        let _ = fs::remove_file(temp);
    }
}
