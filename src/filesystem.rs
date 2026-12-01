//! File loading and saving.
//!
//! Data integrity rules implemented here:
//!
//! * **Never truncate before the new content is ready.** Saves write to a
//!   temporary file in the destination directory, `fsync` it, then `rename` it
//!   over the target. A crash mid-write leaves the original untouched.
//! * **Never guess an encoding destructively.** UTF-8, UTF-8-with-BOM and
//!   UTF-16 with BOM are decoded; anything containing NUL bytes without a
//!   UTF-16 BOM is refused as binary rather than silently mangled.
//! * **Preserve line endings.** The dominant convention is detected on load and
//!   re-applied on save.
//! * **Preserve permissions.** On Unix the temp starts at no more than the
//!   target's mode (0600 for a new file), then the exact target mode is set with
//!   a checked chmod before the final file sync and rename.
//! * **Follow symlinks, including dangling ones.** The final link is resolved
//!   manually so the link survives and its target is written transactionally;
//!   cycles and resolution errors are reported, never silently bypassed.
//! * **Refuse hard-linked targets.** An atomic rename would detach the other
//!   names, so a target with `nlink > 1` is refused before any temp is created.
//! * **Propagate every required stage.** Open, write, flush, chmod, file sync,
//!   rename and directory sync failures are returned; success is never claimed
//!   after a durability step fails. A directory-sync failure happens after the
//!   rename, so the new bytes are visible even though their durability is
//!   uncertain; it is still reported as an error and not rolled back.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use crate::error::{Error, Result};

/// Bytes read per `read` call. Large enough that the syscall overhead vanishes,
/// small enough that progress moves smoothly on a slow disk.
const READ_CHUNK: usize = 1024 * 1024;

/// Line ending convention of a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Eol {
    #[default]
    Lf,
    CrLf,
    Cr,
}

impl Eol {
    pub fn as_str(self) -> &'static str {
        match self {
            Eol::Lf => "\n",
            Eol::CrLf => "\r\n",
            Eol::Cr => "\r",
        }
    }

    /// Short label used in the status bar.
    pub fn label(self) -> &'static str {
        match self {
            Eol::Lf => "LF",
            Eol::CrLf => "CRLF",
            Eol::Cr => "CR",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        match label.to_ascii_lowercase().as_str() {
            "lf" | "unix" => Some(Eol::Lf),
            "crlf" | "dos" | "windows" => Some(Eol::CrLf),
            "cr" | "mac" => Some(Eol::Cr),
            _ => None,
        }
    }

    /// Detect the dominant convention. Ties resolve to LF.
    pub fn detect(text: &str) -> Self {
        EolCounts::of(text).dominant()
    }
}

/// Text encoding a buffer was loaded from / will be saved as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Encoding {
    #[default]
    Utf8,
    Utf16Le,
    Utf16Be,
}

impl Encoding {
    pub fn label(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf16Le => "UTF-16 LE",
            Encoding::Utf16Be => "UTF-16 BE",
        }
    }
}

/// A file that has been read from disk and normalised for editing.
#[derive(Debug, Clone)]
pub struct LoadedFile {
    /// Content with `\n` line endings, BOM stripped, UTF-16 decoded.
    pub text: String,
    pub eol: Eol,
    pub encoding: Encoding,
    pub bom: bool,
    pub mtime: Option<SystemTime>,
    pub len: u64,
    /// True when the file mixed line endings and was normalised.
    pub mixed_eol: bool,
}

/// Read `path` into a [`LoadedFile`].
pub fn load(path: &Path) -> Result<LoadedFile> {
    load_with(path, |_| {})
}

/// Read `path`, reporting how many bytes have arrived so far.
///
/// The callback runs on the calling thread — on a worker thread when the file
/// is large — and exists so the UI can show real progress instead of a frozen
/// frame. It is called once per chunk, so a 2 GB file costs two thousand calls
/// rather than two billion.
pub fn load_with(path: &Path, mut on_bytes: impl FnMut(u64)) -> Result<LoadedFile> {
    let meta = fs::metadata(path).map_err(|e| Error::open(path, e))?;
    if meta.is_dir() {
        return Err(Error::IsDirectory(path.to_path_buf()));
    }

    let mut file = File::open(path).map_err(|e| Error::open(path, e))?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    // One chunk of buffer, no larger than the file it is about to hold: a
    // twenty-byte file should not allocate a megabyte to be read.
    let mut chunk = vec![0u8; READ_CHUNK.min((meta.len() as usize).max(1))];
    loop {
        let n = file.read(&mut chunk).map_err(|e| Error::open(path, e))?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        on_bytes(bytes.len() as u64);
    }

    let (encoding, bom) = detect_encoding(&bytes, path)?;

    // The buffer is *moved* into the string, not copied. It used to go through
    // `body.to_vec()`, which for a 2 GB file allocated another 2 GB and copied
    // every byte of it — a quarter of the time it takes to open the file, spent
    // making a duplicate of something that was about to be discarded.
    let bom_len = if bom {
        match encoding {
            Encoding::Utf8 => 3,
            Encoding::Utf16Le | Encoding::Utf16Be => 2,
        }
    } else {
        0
    };
    let text = match encoding {
        Encoding::Utf8 => {
            bytes.drain(..bom_len);
            String::from_utf8(bytes).map_err(|_| Error::UnsupportedEncoding {
                path: path.to_path_buf(),
                encoding: "invalid UTF-8".to_string(),
            })?
        }
        Encoding::Utf16Le => decode_utf16(&bytes[bom_len..], true, path)?,
        Encoding::Utf16Be => decode_utf16(&bytes[bom_len..], false, path)?,
    };

    // A file with no carriage return anywhere — the overwhelming majority — has
    // nothing to detect and nothing to normalise: one `memchr` answers both
    // questions, and the text is left untouched instead of being copied.
    let (eol, mixed_eol, text) = if text.contains('\r') {
        let counts = EolCounts::of(&text);
        (counts.dominant(), counts.mixed(), normalize_eol(&text))
    } else {
        (Eol::Lf, false, text)
    };

    Ok(LoadedFile {
        text,
        eol,
        encoding,
        bom,
        mtime: meta.modified().ok(),
        len: meta.len(),
        mixed_eol,
    })
}

/// Counts of each line-ending convention in a text.
///
/// The dominant convention and "does this file mix them" are two answers to the
/// same question, and they used to be asked in three separate passes over the
/// whole file — one counting, one `replace` that allocated a copy of the file
/// to ask whether a substring existed, and one to normalise.
#[derive(Debug, Default, Clone, Copy)]
struct EolCounts {
    crlf: usize,
    lf: usize,
    cr: usize,
}

impl EolCounts {
    fn of(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut counts = Self::default();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'\r' => {
                    if bytes.get(i + 1) == Some(&b'\n') {
                        counts.crlf += 1;
                        i += 1;
                    } else {
                        counts.cr += 1;
                    }
                }
                b'\n' => counts.lf += 1,
                _ => {}
            }
            i += 1;
        }
        counts
    }

    /// Ties resolve to LF.
    fn dominant(&self) -> Eol {
        if self.crlf >= self.lf && self.crlf >= self.cr && self.crlf > 0 {
            Eol::CrLf
        } else if self.cr > self.lf && self.cr > 0 {
            Eol::Cr
        } else {
            Eol::Lf
        }
    }

    fn mixed(&self) -> bool {
        self.crlf > 0 && (self.lf > 0 || self.cr > 0)
    }
}

fn detect_encoding(bytes: &[u8], path: &Path) -> Result<(Encoding, bool)> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Ok((Encoding::Utf8, true));
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return Ok((Encoding::Utf16Le, true));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return Ok((Encoding::Utf16Be, true));
    }
    // No BOM: a NUL byte in the head of the file means binary content. Refusing
    // is safer than opening and re-saving a corrupted file.
    let head = &bytes[..bytes.len().min(8192)];
    if head.contains(&0) {
        return Err(Error::Binary {
            path: path.to_path_buf(),
        });
    }
    Ok((Encoding::Utf8, false))
}

fn decode_utf16(body: &[u8], little_endian: bool, path: &Path) -> Result<String> {
    if !body.len().is_multiple_of(2) {
        return Err(Error::UnsupportedEncoding {
            path: path.to_path_buf(),
            encoding: "truncated UTF-16".to_string(),
        });
    }
    let units: Vec<u16> = body
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| {
            if little_endian {
                u16::from_le_bytes(*c)
            } else {
                u16::from_be_bytes(*c)
            }
        })
        .collect();
    String::from_utf16(&units).map_err(|_| Error::UnsupportedEncoding {
        path: path.to_path_buf(),
        encoding: "invalid UTF-16".to_string(),
    })
}

/// Convert CRLF and lone CR to LF.
pub fn normalize_eol(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

/// Convert internal LF text to the requested line ending.
pub fn denormalize_eol(text: &str, eol: Eol) -> String {
    match eol {
        Eol::Lf => text.to_string(),
        Eol::CrLf => text.replace('\n', "\r\n"),
        Eol::Cr => text.replace('\n', "\r"),
    }
}

/// Outcome of a successful save.
#[derive(Debug, Clone, Copy)]
pub struct SaveOutcome {
    pub bytes_written: u64,
}

/// Identity of a destination captured before a Save As confirmation.
///
/// Unix includes device/inode/ctime so a same-length write or an inode
/// replacement is detected even where mtime granularity is coarse. Other
/// platforms retain the portable mtime+length fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DestinationSnapshot {
    pub mtime: Option<SystemTime>,
    pub len: u64,
    #[cfg(unix)]
    pub dev: u64,
    #[cfg(unix)]
    pub ino: u64,
    #[cfg(unix)]
    pub ctime: i64,
    #[cfg(unix)]
    pub ctime_nsec: i64,
}

impl DestinationSnapshot {
    fn from_metadata(meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                mtime: meta.modified().ok(),
                len: meta.len(),
                dev: meta.dev(),
                ino: meta.ino(),
                ctime: meta.ctime(),
                ctime_nsec: meta.ctime_nsec(),
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                mtime: meta.modified().ok(),
                len: meta.len(),
            }
        }
    }
}

/// Capture a destination's identity, or `None` when it does not exist.
pub fn snapshot_of(path: &Path) -> Option<DestinationSnapshot> {
    fs::metadata(path)
        .ok()
        .map(|meta| DestinationSnapshot::from_metadata(&meta))
}

fn snapshot_result(path: &Path) -> io::Result<Option<DestinationSnapshot>> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(DestinationSnapshot::from_metadata(&meta))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// How a save is allowed to publish its temp file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SavePrecondition {
    /// Ordinary replacement (or creation when no target exists).
    Replace,
    /// The target must still be absent; publish with a no-clobber hard link.
    Absent,
    /// The target must still have exactly this identity.
    Snapshot(DestinationSnapshot),
}

/// A save stage that an integration test can fail once through the real app.
///
/// This is a narrow fault-injection seam, not a user-facing mode: production
/// never sets it, and the failure is consumed by the next save attempt.
#[doc(hidden)]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveFailureStage {
    Open,
    Write,
    Flush,
    Chmod,
    FileSync,
    Rename,
    DirSync,
    HardLink,
    Chown,
    Xattr,
    Acl,
    Snapshot,
}

#[doc(hidden)]
pub fn save_with_failure(
    path: &Path,
    text: &str,
    eol: Eol,
    encoding: Encoding,
    bom: bool,
    stage: SaveFailureStage,
) -> Result<SaveOutcome> {
    save_with_precondition_and_ops(
        path,
        text,
        eol,
        encoding,
        bom,
        SavePrecondition::Replace,
        &FailingSaveOps(stage),
    )
}

#[doc(hidden)]
pub(crate) fn save_with_failure_precondition(
    path: &Path,
    text: &str,
    eol: Eol,
    encoding: Encoding,
    bom: bool,
    stage: SaveFailureStage,
    precondition: SavePrecondition,
) -> Result<SaveOutcome> {
    save_with_precondition_and_ops(
        path,
        text,
        eol,
        encoding,
        bom,
        precondition,
        &FailingSaveOps(stage),
    )
}

/// Atomically write `text` to `path`.
pub fn save(
    path: &Path,
    text: &str,
    eol: Eol,
    encoding: Encoding,
    bom: bool,
) -> Result<SaveOutcome> {
    save_with_ops(path, text, eol, encoding, bom, &RealSaveOps)
}

/// Write a destination that must still be absent (new Save As).
pub(crate) fn save_new(
    path: &Path,
    text: &str,
    eol: Eol,
    encoding: Encoding,
    bom: bool,
) -> Result<SaveOutcome> {
    save_with_precondition_and_ops(
        path,
        text,
        eol,
        encoding,
        bom,
        SavePrecondition::Absent,
        &RealSaveOps,
    )
}

/// Replace a destination only when its captured identity still matches.
pub(crate) fn save_confirmed(
    path: &Path,
    text: &str,
    eol: Eol,
    encoding: Encoding,
    bom: bool,
    expected: DestinationSnapshot,
) -> Result<SaveOutcome> {
    save_with_precondition_and_ops(
        path,
        text,
        eol,
        encoding,
        bom,
        SavePrecondition::Snapshot(expected),
        &RealSaveOps,
    )
}

/// Write with an explicit precondition, using the real filesystem.
///
/// The caller has already decided what the destination must look like — this is
/// the entry point for a save that runs on a worker thread, where the decision
/// was made on the input thread and the check has to happen again at write time.
pub(crate) fn save_with_precondition(
    path: &Path,
    text: &str,
    eol: Eol,
    encoding: Encoding,
    bom: bool,
    precondition: SavePrecondition,
) -> Result<SaveOutcome> {
    save_with_precondition_and_ops(path, text, eol, encoding, bom, precondition, &RealSaveOps)
}

/// The filesystem operations an atomic save performs.
///
/// The production implementation is [`RealSaveOps`]. Unit tests pass a
/// per-call scripted implementation so every stage can be failed
/// deterministically without permissions, root, sleeps or global hooks.
trait SaveOps {
    fn open_temp(&self, path: &Path, mode: Option<u32>) -> io::Result<File>;
    /// Called after successful temp creation and before writing.
    ///
    /// Production ignores it; the mode-observation test uses it to inspect the
    /// real creation mode without a process-global umask or filesystem hook.
    fn after_open(&self, _path: &Path) {}
    fn write_all(&self, file: &mut File, bytes: &[u8]) -> io::Result<()>;
    fn flush(&self, file: &mut File) -> io::Result<()>;
    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()>;
    fn sync_file(&self, file: &File) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn sync_dir(&self, dir: &Path) -> io::Result<()>;
    fn remove_temp(&self, path: &Path) -> io::Result<()>;
    fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::hard_link(from, to)
    }
    fn snapshot(&self, path: &Path) -> io::Result<Option<DestinationSnapshot>> {
        snapshot_result(path)
    }
    fn link_count(&self, path: &Path) -> io::Result<u64> {
        link_count(path)
    }
    fn chown_temp(&self, _file: &File, _uid: u32, _gid: u32) -> io::Result<()> {
        Ok(())
    }
    fn copy_xattrs(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        Ok(())
    }
    fn copy_acl(&self, _from: &Path, _to: &File) -> io::Result<()> {
        Ok(())
    }
}

struct FailingSaveOps(SaveFailureStage);

impl SaveOps for FailingSaveOps {
    fn open_temp(&self, path: &Path, mode: Option<u32>) -> io::Result<File> {
        if self.0 == SaveFailureStage::Open {
            return Err(injected_save_failure(self.0));
        }
        RealSaveOps.open_temp(path, mode)
    }

    fn write_all(&self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
        if self.0 == SaveFailureStage::Write {
            return Err(injected_save_failure(self.0));
        }
        RealSaveOps.write_all(file, bytes)
    }

    fn flush(&self, file: &mut File) -> io::Result<()> {
        if self.0 == SaveFailureStage::Flush {
            return Err(injected_save_failure(self.0));
        }
        RealSaveOps.flush(file)
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        if self.0 == SaveFailureStage::Chmod {
            return Err(injected_save_failure(self.0));
        }
        RealSaveOps.set_mode(path, mode)
    }

    fn sync_file(&self, file: &File) -> io::Result<()> {
        if self.0 == SaveFailureStage::FileSync {
            return Err(injected_save_failure(self.0));
        }
        RealSaveOps.sync_file(file)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        if self.0 == SaveFailureStage::Rename {
            return Err(injected_save_failure(self.0));
        }
        RealSaveOps.rename(from, to)
    }

    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        if self.0 == SaveFailureStage::DirSync {
            return Err(injected_save_failure(self.0));
        }
        RealSaveOps.sync_dir(dir)
    }

    fn remove_temp(&self, path: &Path) -> io::Result<()> {
        RealSaveOps.remove_temp(path)
    }

    fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
        if self.0 == SaveFailureStage::HardLink {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "injected competing destination at publication",
            ));
        }
        RealSaveOps.hard_link(from, to)
    }

    fn snapshot(&self, path: &Path) -> io::Result<Option<DestinationSnapshot>> {
        let snapshot = RealSaveOps.snapshot(path)?;
        if self.0 == SaveFailureStage::Snapshot {
            return Ok(snapshot.map(|mut snapshot| {
                snapshot.len = snapshot.len.saturating_add(1);
                snapshot
            }));
        }
        Ok(snapshot)
    }

    fn chown_temp(&self, file: &File, uid: u32, gid: u32) -> io::Result<()> {
        if self.0 == SaveFailureStage::Chown {
            return Err(injected_save_failure(self.0));
        }
        RealSaveOps.chown_temp(file, uid, gid)
    }

    fn copy_xattrs(&self, from: &Path, to: &Path) -> io::Result<()> {
        if self.0 == SaveFailureStage::Xattr {
            return Err(injected_save_failure(self.0));
        }
        RealSaveOps.copy_xattrs(from, to)
    }

    fn copy_acl(&self, from: &Path, to: &File) -> io::Result<()> {
        if self.0 == SaveFailureStage::Acl {
            return Err(injected_save_failure(self.0));
        }
        RealSaveOps.copy_acl(from, to)
    }
}

fn injected_save_failure(stage: SaveFailureStage) -> io::Error {
    io::Error::other(format!("injected {stage:?} save failure"))
}

struct RealSaveOps;

impl SaveOps for RealSaveOps {
    fn open_temp(&self, path: &Path, mode: Option<u32>) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            if let Some(mode) = mode {
                options.mode(mode);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
        }
        options.open(path)
    }

    fn write_all(&self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
        file.write_all(bytes)
    }

    fn flush(&self, file: &mut File) -> io::Result<()> {
        file.flush()
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(mode))
        }
        #[cfg(not(unix))]
        {
            let _ = (path, mode);
            Ok(())
        }
    }

    fn sync_file(&self, file: &File) -> io::Result<()> {
        file.sync_all()
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        sync_dir(dir)
    }

    fn remove_temp(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn chown_temp(&self, file: &File, uid: u32, gid: u32) -> io::Result<()> {
        #[cfg(unix)]
        {
            use rustix::fs::{fchown, Gid, Uid};
            fchown(file, Some(Uid::from_raw(uid)), Some(Gid::from_raw(gid)))
                .map_err(io::Error::from)
        }
        #[cfg(not(unix))]
        {
            let _ = (file, uid, gid);
            Ok(())
        }
    }

    fn copy_xattrs(&self, from: &Path, to: &Path) -> io::Result<()> {
        #[cfg(unix)]
        {
            copy_xattrs_unix(from, to)
        }
        #[cfg(not(unix))]
        {
            let _ = (from, to);
            Ok(())
        }
    }

    fn copy_acl(&self, from: &Path, to: &File) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            copy_acl_macos(from, to)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (from, to);
            Ok(())
        }
    }
}

#[cfg(unix)]
fn copy_xattrs_unix(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{setxattr, XattrFlags};

    let names = read_xattr_names(from)?;
    for name in names.split(|b| *b == 0).filter(|name| !name.is_empty()) {
        let value = read_xattr_value(from, name)?;
        // No namespace is skipped. security.* and system.posix_acl_* are
        // metadata, not decoration: if the kernel or filesystem refuses a
        // privileged attribute, propagate the error. Silently dropping it would
        // publish a file without its security policy/ACL.
        setxattr(to, name, &value, XattrFlags::empty()).map_err(io::Error::from)?;
    }
    Ok(())
}

#[cfg(unix)]
fn read_xattr_names(path: &Path) -> io::Result<Vec<u8>> {
    use rustix::buffer::spare_capacity;
    use rustix::fs::listxattr;
    use rustix::io::Errno;

    const MAX_XATTR_BUFFER: usize = 16 * 1024 * 1024;
    let mut capacity = 4096usize;
    loop {
        let mut buf: Vec<u8> = Vec::with_capacity(capacity);
        match listxattr(path, spare_capacity(&mut buf)) {
            Ok(_) => return Ok(buf),
            Err(Errno::RANGE) if capacity < MAX_XATTR_BUFFER => {
                capacity = (capacity * 2).min(MAX_XATTR_BUFFER);
            }
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(unix)]
fn read_xattr_value(path: &Path, name: &[u8]) -> io::Result<Vec<u8>> {
    use rustix::buffer::spare_capacity;
    use rustix::fs::getxattr;
    use rustix::io::Errno;

    const MAX_XATTR_BUFFER: usize = 16 * 1024 * 1024;
    let mut capacity = 4096usize;
    loop {
        let mut buf: Vec<u8> = Vec::with_capacity(capacity);
        match getxattr(path, name, spare_capacity(&mut buf)) {
            Ok(_) => return Ok(buf),
            Err(Errno::RANGE) if capacity < MAX_XATTR_BUFFER => {
                capacity = (capacity * 2).min(MAX_XATTR_BUFFER);
            }
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(target_os = "macos")]
fn copy_acl_macos(from: &Path, to: &File) -> io::Result<()> {
    use rustix::fs::{copyfile_state_alloc, copyfile_state_free, fcopyfile, CopyfileFlags};

    let source = File::open(from)?;
    let state = copyfile_state_alloc().map_err(io::Error::from)?;
    // SAFETY: `state` was allocated immediately above and is freed exactly once
    // below, including on the error path; both descriptors remain open for the
    // duration of the call. COPYFILE_ACL copies only the ACL, not data.
    let copied = unsafe { fcopyfile(&source, to, state, CopyfileFlags::ACL) };
    // SAFETY: same state allocation, not used after this call.
    let freed = unsafe { copyfile_state_free(state) };
    copied.map_err(io::Error::from)?;
    freed.map_err(io::Error::from)
}

fn save_with_ops(
    path: &Path,
    text: &str,
    eol: Eol,
    encoding: Encoding,
    bom: bool,
    ops: &dyn SaveOps,
) -> Result<SaveOutcome> {
    save_with_precondition_and_ops(
        path,
        text,
        eol,
        encoding,
        bom,
        SavePrecondition::Replace,
        ops,
    )
}

fn save_with_precondition_and_ops(
    path: &Path,
    text: &str,
    eol: Eol,
    encoding: Encoding,
    bom: bool,
    precondition: SavePrecondition,
    ops: &dyn SaveOps,
) -> Result<SaveOutcome> {
    let target = resolve_save_target(path)?;
    let metadata = match fs::metadata(&target) {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(Error::save(path, e)),
    };

    if let Some(meta) = &metadata {
        if meta.is_dir() {
            return Err(Error::IsDirectory(path.to_path_buf()));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let links = meta.nlink();
            if links > 1 {
                return Err(Error::save(path, hard_link_refusal(&target, links)));
            }
        }
    }

    let initial_snapshot = metadata.as_ref().map(DestinationSnapshot::from_metadata);
    match precondition {
        SavePrecondition::Absent if metadata.is_some() => {
            return Err(Error::save(path, destination_exists_error(&target)));
        }
        SavePrecondition::Snapshot(expected) if initial_snapshot != Some(expected) => {
            return Err(Error::save(path, destination_changed_error(&target)));
        }
        _ => {}
    }

    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));

    let bytes = encode(text, eol, encoding, bom);
    // Deliberately no target stem: a legal NAME_MAX target plus a suffix would
    // be unsavable. pid + nanosecond + process-local counter keeps the sibling
    // name unique, and create_new prevents collisions.
    let tmp_path = dir.join(format!(
        ".vibe-tmp-{}-{}-{}",
        std::process::id(),
        unique_suffix(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));

    #[cfg(unix)]
    let initial_mode = Some(
        metadata
            .as_ref()
            .map(|m| {
                use std::os::unix::fs::PermissionsExt;
                m.permissions().mode() & 0o7777
            })
            .unwrap_or(0o600),
    );
    #[cfg(not(unix))]
    let initial_mode: Option<u32> = None;

    let mut temp_exists = false;
    let mut published = false;
    let result = (|| -> io::Result<()> {
        let mut file = ops.open_temp(&tmp_path, initial_mode)?;
        temp_exists = true;
        ops.after_open(&tmp_path);
        ops.write_all(&mut file, &bytes)?;
        ops.flush(&mut file)?;

        // Existing-target metadata. Ownership first because chown can clear
        // setuid/setgid and security state; xattrs/ACL next; final mode after.
        if let Some(meta) = &metadata {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                // Ownership is required metadata. A writable shared-group file
                // owned by another account must fail here rather than publish
                // with the wrong owner; the caller cleans the temp and leaves
                // the original untouched.
                ops.chown_temp(&file, meta.uid(), meta.gid())?;
            }
            ops.copy_xattrs(&target, &tmp_path)?;
            ops.copy_acl(&target, &file)?;

            // Set the target's exact mode after metadata that may clear bits,
            // and before the durability sync. The initial open mode is at most
            // the target's mode (umask can only tighten it).
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                ops.set_mode(&tmp_path, meta.permissions().mode() & 0o7777)?;
            }
        }

        ops.sync_file(&file)?;
        drop(file);

        match precondition {
            SavePrecondition::Absent => {
                // hard_link is the no-clobber publication: it fails with
                // AlreadyExists if a competing destination appeared.
                ops.hard_link(&tmp_path, &target).map_err(|e| {
                    if e.kind() == io::ErrorKind::AlreadyExists {
                        destination_exists_error(&target)
                    } else {
                        io::Error::new(
                            e.kind(),
                            format!(
                                "cannot publish a new file without replacing an existing \
                                 destination: {e}"
                            ),
                        )
                    }
                })?;
                published = true;

                match ops.remove_temp(&tmp_path) {
                    Ok(()) => temp_exists = false,
                    Err(first) => match ops.remove_temp(&tmp_path) {
                        Ok(()) => {
                            temp_exists = false;
                            return Err(io::Error::new(
                                first.kind(),
                                format!(
                                    "destination {} WAS published with the new bytes, but \
                                     finalization did not complete: the temporary file could \
                                     not be removed on the first attempt and the cleanup retry \
                                     succeeded. No temporary file remains. The save is not \
                                     complete and the buffer was not marked clean. ({first})",
                                    target.display()
                                ),
                            ));
                        }
                        Err(retry) => {
                            temp_exists = true;
                            return Err(io::Error::new(
                                retry.kind(),
                                format!(
                                    "destination {} WAS published with the new bytes, but \
                                     finalization did not complete: removing the temporary file \
                                     failed twice. Temporary file {} remains; remove it before \
                                     retrying. The save is not complete and the buffer was not \
                                     marked clean. ({first}; retry: {retry})",
                                    target.display(),
                                    tmp_path.display()
                                ),
                            ));
                        }
                    },
                }
            }
            SavePrecondition::Replace | SavePrecondition::Snapshot(_) => {
                // Final identity checks happen immediately before rename. The
                // check-to-rename gap remains non-atomic and is documented.
                if let SavePrecondition::Snapshot(expected) = precondition {
                    if ops.snapshot(&target)? != Some(expected) {
                        return Err(destination_changed_error(&target));
                    }
                }
                if metadata.is_some() {
                    let links = ops.link_count(&target)?;
                    if links > 1 {
                        return Err(hard_link_refusal(&target, links));
                    }
                }
                ops.rename(&tmp_path, &target)?;
                temp_exists = false;
            }
        }

        if published {
            ops.sync_dir(&dir).map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!(
                        "destination {} WAS published with the new bytes, but finalization \
                         did not complete: directory sync failed after publication and the \
                         temporary file had already been removed (no temp remains). \
                         Durability is uncertain; the save is not complete and the buffer \
                         was not marked clean. ({e})",
                        target.display()
                    ),
                )
            })?;
        } else {
            ops.sync_dir(&dir)?;
        }
        Ok(())
    })();

    if let Err(e) = result {
        // Only remove a temp that still exists. After rename it is stale; after
        // removal it is gone. Never touch the published/competing destination.
        if temp_exists && !published {
            let _ = ops.remove_temp(&tmp_path);
        }
        return Err(Error::save(path, e));
    }

    Ok(SaveOutcome {
        bytes_written: bytes.len() as u64,
    })
}

fn destination_exists_error(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "destination {} already exists; not overwritten",
            path.display()
        ),
    )
}

fn destination_changed_error(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "destination {} changed on disk; not overwritten",
            path.display()
        ),
    )
}

fn hard_link_refusal(path: &Path, links: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "file {} has {links} hard links; an atomic save would break the other links. \
             Save under a new name or remove the extra links first.",
            path.display()
        ),
    )
}

fn link_count(path: &Path) -> io::Result<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(fs::metadata(path)?.nlink())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(1)
    }
}

/// Resolve the final target of `path` without silently falling back when a
/// symlink is dangling or cannot be resolved.
///
/// The final component may be a symlink (including a dangling one); its target
/// is followed manually so the link itself is never renamed over. If the
/// resolved file does not exist yet, its parent is canonicalised and the name
/// joined, which keeps a new sibling temp on the same filesystem.
fn resolve_save_target(path: &Path) -> Result<PathBuf> {
    const MAX_LINKS: usize = 40;
    let mut current = path.to_path_buf();

    for _ in 0..MAX_LINKS {
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let link = fs::read_link(&current).map_err(|e| Error::save(path, e))?;
                current = if link.is_absolute() {
                    link
                } else {
                    current
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| Path::new("."))
                        .join(link)
                };
            }
            Ok(_) => return fs::canonicalize(&current).map_err(|e| Error::save(path, e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let parent = current
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                let dir = fs::canonicalize(parent).map_err(|e| {
                    if e.kind() == io::ErrorKind::NotFound {
                        Error::save(
                            path,
                            io::Error::new(io::ErrorKind::NotFound, "directory does not exist"),
                        )
                    } else {
                        Error::save(path, e)
                    }
                })?;
                let name = current.file_name().ok_or_else(|| {
                    Error::save(
                        path,
                        io::Error::new(io::ErrorKind::NotFound, "path has no file name"),
                    )
                })?;
                return Ok(dir.join(name));
            }
            Err(e) => return Err(Error::save(path, e)),
        }
    }

    Err(Error::save(
        path,
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many symbolic links while resolving the save target",
        ),
    ))
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_suffix() -> u128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn encode(text: &str, eol: Eol, encoding: Encoding, bom: bool) -> Vec<u8> {
    let converted = denormalize_eol(text, eol);
    match encoding {
        Encoding::Utf8 => {
            let mut out = Vec::with_capacity(converted.len() + 3);
            if bom {
                out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            }
            out.extend_from_slice(converted.as_bytes());
            out
        }
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let mut out = Vec::with_capacity(converted.len() * 2 + 2);
            if bom {
                out.extend_from_slice(if encoding == Encoding::Utf16Le {
                    &[0xFF, 0xFE]
                } else {
                    &[0xFE, 0xFF]
                });
            }
            for unit in converted.encode_utf16() {
                let bytes = if encoding == Encoding::Utf16Le {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                };
                out.extend_from_slice(&bytes);
            }
            out
        }
    }
}

/// Flush the directory entry so the rename survives a power loss (Unix only).
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let file = File::open(dir)?;
        file.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// Current metadata of `path`, used for external-modification detection.
pub fn metadata_of(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// True when the file changed on disk since `mtime`/`len` were recorded.
///
/// Comparison is timestamp based, which is what every editor does; the length is
/// used as a tie breaker for filesystems with coarse timestamps. Missing-baseline
/// and missing-current states are distinct: disappearance and appearance are
/// both changes.
pub fn changed_on_disk(path: &Path, mtime: Option<SystemTime>, len: Option<u64>) -> bool {
    changed_from_captured(snapshot_of(path), mtime, len)
}

/// Compare an already-captured destination with a document's disk baseline.
///
/// Saving uses this rather than reading the path twice: the identity used for
/// the conflict decision is the same one passed to the save precondition.
pub(crate) fn changed_from_captured(
    current: Option<DestinationSnapshot>,
    mtime: Option<SystemTime>,
    len: Option<u64>,
) -> bool {
    match current {
        // No baseline and still absent: a new file waiting to be created.
        None => mtime.is_some() || len.is_some(),
        // No baseline but a file has appeared at the path.
        Some(_) if mtime.is_none() && len.is_none() => true,
        Some(snapshot) => match (mtime, len) {
            (Some(prev), Some(prev_len)) => {
                snapshot.mtime != Some(prev) || snapshot.len != prev_len
            }
            (Some(prev), None) => snapshot.mtime != Some(prev),
            (None, Some(prev_len)) => snapshot.len != prev_len,
            (None, None) => true,
        },
    }
}

/// Capture a destination once for both conflict detection and save
/// precondition construction.
pub(crate) fn capture_destination(path: &Path) -> io::Result<Option<DestinationSnapshot>> {
    snapshot_result(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn detects_lf() {
        assert_eq!(Eol::detect("a\nb\nc"), Eol::Lf);
    }

    #[test]
    fn detects_crlf_and_cr() {
        assert_eq!(Eol::detect("a\r\nb\r\n"), Eol::CrLf);
        assert_eq!(Eol::detect("a\rb\r"), Eol::Cr);
    }

    #[test]
    fn normalises_and_restores_eol() {
        let text = "a\r\nb\rc\n";
        let n = normalize_eol(text);
        assert_eq!(n, "a\nb\nc\n");
        assert_eq!(denormalize_eol(&n, Eol::CrLf), "a\r\nb\r\nc\r\n");
        assert_eq!(denormalize_eol(&n, Eol::Lf), "a\nb\nc\n");
    }

    #[test]
    fn roundtrips_crlf_file() {
        let dir = tmp();
        let path = dir.path().join("crlf.txt");
        fs::write(&path, b"one\r\ntwo\r\n").unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.eol, Eol::CrLf);
        assert_eq!(loaded.text, "one\ntwo\n");
        save(&path, &loaded.text, loaded.eol, loaded.encoding, loaded.bom).unwrap();
        let raw = fs::read(&path).unwrap();
        assert_eq!(raw, b"one\r\ntwo\r\n");
    }

    #[test]
    fn preserves_utf8_bom() {
        let dir = tmp();
        let path = dir.path().join("bom.txt");
        fs::write(&path, b"\xEF\xBB\xBFhi\n").unwrap();
        let loaded = load(&path).unwrap();
        assert!(loaded.bom);
        assert_eq!(loaded.text, "hi\n");
        save(&path, &loaded.text, loaded.eol, loaded.encoding, loaded.bom).unwrap();
        let raw = fs::read(&path).unwrap();
        assert_eq!(raw, b"\xEF\xBB\xBFhi\n");
    }

    #[test]
    fn reads_utf16le() {
        let dir = tmp();
        let path = dir.path().join("u16.txt");
        let mut f = File::create(&path).unwrap();
        f.write_all(&[0xFF, 0xFE]).unwrap();
        for u in "hé\n".encode_utf16() {
            f.write_all(&u.to_le_bytes()).unwrap();
        }
        drop(f);
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.encoding, Encoding::Utf16Le);
        assert_eq!(loaded.text, "hé\n");
        save(&path, &loaded.text, loaded.eol, loaded.encoding, loaded.bom).unwrap();
        let loaded2 = load(&path).unwrap();
        assert_eq!(loaded2.text, "hé\n");
    }

    #[test]
    fn refuses_binary() {
        let dir = tmp();
        let path = dir.path().join("bin");
        fs::write(&path, b"abc\0def").unwrap();
        assert!(matches!(load(&path), Err(Error::Binary { .. })));
    }

    #[test]
    fn refuses_directory() {
        let dir = tmp();
        assert!(matches!(load(dir.path()), Err(Error::IsDirectory(_))));
    }

    #[test]
    fn save_leaves_no_temp_files() {
        let dir = tmp();
        let path = dir.path().join("f.txt");
        fs::write(&path, b"x").unwrap();
        save(&path, "hello", Eol::Lf, Encoding::Utf8, false).unwrap();
        let entries: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("vibe-tmp"))
            .collect();
        assert!(entries.is_empty(), "temp files left behind: {entries:?}");
    }

    #[test]
    fn save_preserves_permissions() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tmp();
            let path = dir.path().join("secret.txt");
            fs::write(&path, b"x").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            save(&path, "y", Eol::Lf, Encoding::Utf8, false).unwrap();
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn save_through_symlink_keeps_link() {
        #[cfg(unix)]
        {
            let dir = tmp();
            let target = dir.path().join("target.txt");
            let link = dir.path().join("link.txt");
            fs::write(&target, b"old").unwrap();
            std::os::unix::fs::symlink(&target, &link).unwrap();
            save(&link, "new", Eol::Lf, Encoding::Utf8, false).unwrap();
            assert!(fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink());
            assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        }
    }

    #[test]
    fn save_into_missing_directory_fails_cleanly() {
        let dir = tmp();
        let path = dir.path().join("nope").join("f.txt");
        let err = save(&path, "x", Eol::Lf, Encoding::Utf8, false).unwrap_err();
        assert!(err.to_string().contains("cannot save"));
        assert!(
            err.to_string().contains("directory does not exist"),
            "the missing parent is named: {err}"
        );
    }

    #[cfg(unix)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum FailingStage {
        Open,
        Write,
        Flush,
        Chmod,
        FileSync,
        Rename,
        DirSync,
    }

    #[cfg(unix)]
    struct ScriptedOps {
        fail: Option<FailingStage>,
        observed_mode: std::cell::Cell<Option<u32>>,
        removed: std::cell::Cell<u32>,
        race_link: Option<PathBuf>,
        hard_link_error: Option<io::ErrorKind>,
        mutate_on_sync: Option<PathBuf>,
        snapshot_override: Option<Option<DestinationSnapshot>>,
        link_count_override: Option<u64>,
        remove_fail_times: std::cell::Cell<u32>,
    }

    #[cfg(unix)]
    impl ScriptedOps {
        fn ok() -> Self {
            Self {
                fail: None,
                observed_mode: std::cell::Cell::new(None),
                removed: std::cell::Cell::new(0),
                race_link: None,
                hard_link_error: None,
                mutate_on_sync: None,
                snapshot_override: None,
                link_count_override: None,
                remove_fail_times: std::cell::Cell::new(0),
            }
        }

        fn failing(stage: FailingStage) -> Self {
            Self {
                fail: Some(stage),
                observed_mode: std::cell::Cell::new(None),
                removed: std::cell::Cell::new(0),
                race_link: None,
                hard_link_error: None,
                mutate_on_sync: None,
                snapshot_override: None,
                link_count_override: None,
                remove_fail_times: std::cell::Cell::new(0),
            }
        }

        fn injected(stage: FailingStage) -> io::Error {
            io::Error::other(format!("injected {stage:?} failure"))
        }
    }

    #[cfg(unix)]
    impl SaveOps for ScriptedOps {
        fn open_temp(&self, path: &Path, mode: Option<u32>) -> io::Result<File> {
            if self.fail == Some(FailingStage::Open) {
                return Err(Self::injected(FailingStage::Open));
            }
            RealSaveOps.open_temp(path, mode)
        }

        fn after_open(&self, path: &Path) {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = fs::metadata(path) {
                self.observed_mode
                    .set(Some(meta.permissions().mode() & 0o7777));
            }
        }

        fn write_all(&self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
            if self.fail == Some(FailingStage::Write) {
                return Err(Self::injected(FailingStage::Write));
            }
            RealSaveOps.write_all(file, bytes)
        }

        fn flush(&self, file: &mut File) -> io::Result<()> {
            if self.fail == Some(FailingStage::Flush) {
                return Err(Self::injected(FailingStage::Flush));
            }
            RealSaveOps.flush(file)
        }

        fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
            if self.fail == Some(FailingStage::Chmod) {
                return Err(Self::injected(FailingStage::Chmod));
            }
            RealSaveOps.set_mode(path, mode)
        }

        fn sync_file(&self, file: &File) -> io::Result<()> {
            if self.fail == Some(FailingStage::FileSync) {
                return Err(Self::injected(FailingStage::FileSync));
            }
            if let Some(path) = &self.mutate_on_sync {
                fs::write(path, b"competitor\n")?;
            }
            RealSaveOps.sync_file(file)
        }

        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            if self.fail == Some(FailingStage::Rename) {
                return Err(Self::injected(FailingStage::Rename));
            }
            RealSaveOps.rename(from, to)
        }

        fn sync_dir(&self, dir: &Path) -> io::Result<()> {
            if self.fail == Some(FailingStage::DirSync) {
                return Err(Self::injected(FailingStage::DirSync));
            }
            RealSaveOps.sync_dir(dir)
        }

        fn remove_temp(&self, path: &Path) -> io::Result<()> {
            self.removed.set(self.removed.get() + 1);
            let remaining = self.remove_fail_times.get();
            if remaining > 0 {
                self.remove_fail_times.set(remaining - 1);
                return Err(io::Error::other("injected temp removal failure"));
            }
            RealSaveOps.remove_temp(path)
        }

        fn hard_link(&self, from: &Path, to: &Path) -> io::Result<()> {
            if let Some(kind) = self.hard_link_error {
                return Err(io::Error::new(kind, "injected hard-link failure"));
            }
            if let Some(path) = &self.race_link {
                fs::write(path, b"competitor\n")?;
            }
            RealSaveOps.hard_link(from, to)
        }

        fn snapshot(&self, path: &Path) -> io::Result<Option<DestinationSnapshot>> {
            if let Some(snapshot) = self.snapshot_override {
                return Ok(snapshot);
            }
            RealSaveOps.snapshot(path)
        }

        fn link_count(&self, path: &Path) -> io::Result<u64> {
            if let Some(count) = self.link_count_override {
                return Ok(count);
            }
            RealSaveOps.link_count(path)
        }
    }

    #[cfg(unix)]
    fn stage_fixture() -> (tempfile::TempDir, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp();
        let path = dir.path().join("notes.txt");
        fs::write(&path, b"old\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        (dir, path)
    }

    #[cfg(unix)]
    fn assert_fails_before_rename(stage: FailingStage) {
        let (dir, path) = stage_fixture();
        let ops = ScriptedOps::failing(stage);
        let err = save_with_ops(&path, "new\n", Eol::Lf, Encoding::Utf8, false, &ops)
            .expect_err("the injected stage must fail the save");
        assert!(err.user_message().contains("cannot save"), "{err}");
        assert_eq!(
            ops.removed.get(),
            if stage == FailingStage::Open { 0 } else { 1 },
            "only a pre-rename failure owns the temp"
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "old\n",
            "the original survives a failure before rename"
        );
        let temps: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("vibe-tmp"))
            .collect();
        assert!(temps.is_empty(), "temp artifacts cleaned: {temps:?}");
    }

    #[cfg(unix)]
    #[test]
    fn save_open_failure_propagates_and_cleans_up() {
        assert_fails_before_rename(FailingStage::Open);
    }

    #[cfg(unix)]
    #[test]
    fn save_write_failure_propagates_and_cleans_up() {
        assert_fails_before_rename(FailingStage::Write);
    }

    #[cfg(unix)]
    #[test]
    fn save_flush_failure_propagates_and_cleans_up() {
        assert_fails_before_rename(FailingStage::Flush);
    }

    #[cfg(unix)]
    #[test]
    fn save_chmod_failure_propagates_and_cleans_up() {
        assert_fails_before_rename(FailingStage::Chmod);
    }

    #[cfg(unix)]
    #[test]
    fn save_file_sync_failure_propagates_and_cleans_up() {
        assert_fails_before_rename(FailingStage::FileSync);
    }

    #[cfg(unix)]
    fn assert_metadata_stage_fails(stage: SaveFailureStage) {
        let (dir, path) = stage_fixture();
        let expected = snapshot_of(&path).expect("snapshot");
        let err = save_with_failure_precondition(
            &path,
            "new\n",
            Eol::Lf,
            Encoding::Utf8,
            false,
            stage,
            SavePrecondition::Snapshot(expected),
        )
        .expect_err("the metadata stage must fail the save");
        assert!(err.user_message().contains("injected"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "old\n");
        let temps: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("vibe-tmp"))
            .collect();
        assert!(temps.is_empty(), "temp cleaned: {temps:?}");
    }

    #[cfg(unix)]
    #[test]
    fn save_chown_failure_propagates_and_cleans_up() {
        assert_metadata_stage_fails(SaveFailureStage::Chown);
    }

    #[cfg(unix)]
    #[test]
    fn save_xattr_failure_propagates_and_cleans_up() {
        assert_metadata_stage_fails(SaveFailureStage::Xattr);
    }

    #[cfg(unix)]
    #[test]
    fn save_acl_failure_propagates_and_cleans_up() {
        assert_metadata_stage_fails(SaveFailureStage::Acl);
    }

    #[cfg(unix)]
    #[test]
    fn save_rename_failure_propagates_and_cleans_up() {
        assert_fails_before_rename(FailingStage::Rename);
    }

    #[cfg(unix)]
    #[test]
    fn save_dir_sync_failure_reports_but_keeps_the_renamed_file() {
        let (dir, path) = stage_fixture();
        let ops = ScriptedOps::failing(FailingStage::DirSync);
        let err = save_with_ops(&path, "new\n", Eol::Lf, Encoding::Utf8, false, &ops)
            .expect_err("directory fsync failure must not be reported as success");
        assert!(err.user_message().contains("cannot save"), "{err}");
        assert_eq!(
            ops.removed.get(),
            0,
            "a post-rename failure must not delete the stale temp path"
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "new\n",
            "the rename happened; durability is uncertain but bytes are not rolled back"
        );
        let temps: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("vibe-tmp"))
            .collect();
        assert!(temps.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn temp_initial_mode_never_exceeds_the_existing_target_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, path) = stage_fixture();
        let ops = ScriptedOps::ok();
        save_with_ops(&path, "new\n", Eol::Lf, Encoding::Utf8, false, &ops).unwrap();
        let initial = ops.observed_mode.get().expect("after_open saw the temp");
        assert_eq!(
            initial & !0o640,
            0,
            "initial temp mode {initial:o} has no bits outside the target's 0640"
        );
        let final_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(final_mode, 0o640, "checked chmod restores the target mode");
    }

    #[cfg(unix)]
    #[test]
    fn new_file_temp_starts_at_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp();
        let path = dir.path().join("new.txt");
        let ops = ScriptedOps::ok();
        save_with_ops(&path, "new\n", Eol::Lf, Encoding::Utf8, false, &ops).unwrap();
        let initial = ops.observed_mode.get().expect("after_open saw the temp");
        assert_eq!(
            initial & !0o600,
            0,
            "new-file temp mode {initial:o} has no group/other bits"
        );
        let final_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            final_mode & 0o077,
            0,
            "new file is not group/other readable"
        );
    }

    #[cfg(unix)]
    #[test]
    fn save_new_publishes_an_absent_target_and_cleans_the_temp() {
        let dir = tmp();
        let path = dir.path().join("new.txt");
        save_new(&path, "new\n", Eol::Lf, Encoding::Utf8, false).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        let temps: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("vibe-tmp"))
            .collect();
        assert!(temps.is_empty(), "no temp after hard-link publication");
    }

    #[cfg(unix)]
    #[test]
    fn save_new_refuses_a_destination_created_before_publication() {
        let dir = tmp();
        let path = dir.path().join("raced.txt");
        let mut ops = ScriptedOps::ok();
        ops.race_link = Some(path.clone());
        let err = save_with_precondition_and_ops(
            &path,
            "new\n",
            Eol::Lf,
            Encoding::Utf8,
            false,
            SavePrecondition::Absent,
            &ops,
        )
        .expect_err("the competing destination must win");
        assert!(err.user_message().contains("already exists"), "{err}");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "competitor\n",
            "the competing bytes are unchanged"
        );
        assert_eq!(ops.removed.get(), 1, "the temp is cleaned");
        let temps: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("vibe-tmp"))
            .collect();
        assert!(temps.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn save_new_unsupported_publication_fails_safely() {
        let dir = tmp();
        let path = dir.path().join("unsupported.txt");
        let mut ops = ScriptedOps::ok();
        ops.hard_link_error = Some(io::ErrorKind::Unsupported);
        let err = save_with_precondition_and_ops(
            &path,
            "new\n",
            Eol::Lf,
            Encoding::Utf8,
            false,
            SavePrecondition::Absent,
            &ops,
        )
        .expect_err("unsupported hard-link publication must fail");
        assert!(err.user_message().contains("cannot"), "{err}");
        assert!(!path.exists(), "no destination is created");
        assert_eq!(ops.removed.get(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn new_publication_remove_failure_twice_reports_published_stale_temp() {
        let dir = tmp();
        let path = dir.path().join("published.txt");
        let mut ops = ScriptedOps::ok();
        ops.remove_fail_times = std::cell::Cell::new(2);

        let err = save_with_precondition_and_ops(
            &path,
            "new\n",
            Eol::Lf,
            Encoding::Utf8,
            false,
            SavePrecondition::Absent,
            &ops,
        )
        .expect_err("both temp removals fail");

        let message = err.user_message();
        assert!(message.contains("WAS published"), "{message}");
        assert!(
            message.contains("finalization did not complete"),
            "{message}"
        );
        assert!(message.contains("failed twice"), "{message}");
        assert!(message.contains("remove it before retrying"), "{message}");
        assert!(message.contains("buffer was not marked clean"), "{message}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        let temps: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().contains("vibe-tmp"))
                    .unwrap_or(false)
            })
            .collect();
        assert_eq!(temps.len(), 1, "the stale temp remains");
        assert!(
            message.contains(&temps[0].display().to_string()),
            "the error names the exact temp: {message}"
        );
        assert_eq!(ops.removed.get(), 2, "no third cleanup attempt");
    }

    #[cfg(unix)]
    #[test]
    fn new_publication_remove_failure_then_retry_reports_successful_cleanup() {
        let dir = tmp();
        let path = dir.path().join("published.txt");
        let mut ops = ScriptedOps::ok();
        ops.remove_fail_times = std::cell::Cell::new(1);

        let err = save_with_precondition_and_ops(
            &path,
            "new\n",
            Eol::Lf,
            Encoding::Utf8,
            false,
            SavePrecondition::Absent,
            &ops,
        )
        .expect_err("the first removal fails");

        let message = err.user_message();
        assert!(message.contains("WAS published"), "{message}");
        assert!(message.contains("cleanup retry succeeded"), "{message}");
        assert!(message.contains("No temporary file remains"), "{message}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        let temps: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("vibe-tmp"))
            .collect();
        assert!(temps.is_empty(), "the retry removed the temp");
        assert_eq!(ops.removed.get(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn new_publication_dir_sync_failure_reports_published_no_temp() {
        let dir = tmp();
        let path = dir.path().join("published.txt");
        let ops = ScriptedOps::failing(FailingStage::DirSync);

        let err = save_with_precondition_and_ops(
            &path,
            "new\n",
            Eol::Lf,
            Encoding::Utf8,
            false,
            SavePrecondition::Absent,
            &ops,
        )
        .expect_err("directory sync fails after publication");

        let message = err.user_message();
        assert!(message.contains("WAS published"), "{message}");
        assert!(message.contains("directory sync failed"), "{message}");
        assert!(message.contains("no temp remains"), "{message}");
        assert!(message.contains("Durability is uncertain"), "{message}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        let temps: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("vibe-tmp"))
            .collect();
        assert!(temps.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn save_new_refuses_an_existing_initial_destination() {
        let dir = tmp();
        let path = dir.path().join("taken.txt");
        fs::write(&path, b"old\n").unwrap();
        let err = save_new(&path, "new\n", Eol::Lf, Encoding::Utf8, false).unwrap_err();
        assert!(err.user_message().contains("already exists"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "old\n");
    }

    #[cfg(unix)]
    #[test]
    fn save_new_follows_a_dangling_symlink_without_replacing_the_link() {
        let dir = tmp();
        let target = dir.path().join("target.txt");
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        save_new(&link, "new\n", Eol::Lf, Encoding::Utf8, false).unwrap();
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), "new\n");
    }

    #[cfg(unix)]
    #[test]
    fn save_confirmed_rejects_inode_replacement_with_the_same_length() {
        let dir = tmp();
        let path = dir.path().join("file.txt");
        fs::write(&path, b"aaaa\n").unwrap();
        let expected = snapshot_of(&path).expect("snapshot");
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"bbbb\n").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), expected.len);

        let err = save_confirmed(&path, "new\n", Eol::Lf, Encoding::Utf8, false, expected)
            .expect_err("a new inode is not the confirmed destination");
        assert!(err.user_message().contains("changed on disk"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "bbbb\n");
        let temps: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("vibe-tmp"))
            .collect();
        assert!(
            temps.is_empty(),
            "the initial check refuses before temp creation"
        );
    }

    #[cfg(unix)]
    #[test]
    fn save_confirmed_rechecks_identity_immediately_before_rename() {
        let dir = tmp();
        let path = dir.path().join("file.txt");
        fs::write(&path, b"old\n").unwrap();
        let expected = snapshot_of(&path).expect("snapshot");
        let mut ops = ScriptedOps::ok();
        ops.mutate_on_sync = Some(path.clone());

        let err = save_with_precondition_and_ops(
            &path,
            "new\n",
            Eol::Lf,
            Encoding::Utf8,
            false,
            SavePrecondition::Snapshot(expected),
            &ops,
        )
        .expect_err("a late identity change must stop the rename");
        assert!(err.user_message().contains("changed on disk"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "competitor\n");
        assert_eq!(ops.removed.get(), 1, "temp cleaned before rename");
    }

    #[cfg(unix)]
    #[test]
    fn save_confirmed_rechecks_hard_links_immediately_before_rename() {
        let dir = tmp();
        let path = dir.path().join("file.txt");
        fs::write(&path, b"old\n").unwrap();
        let expected = snapshot_of(&path).expect("snapshot");
        let mut ops = ScriptedOps::ok();
        ops.snapshot_override = Some(Some(expected));
        ops.link_count_override = Some(2);

        let err = save_with_precondition_and_ops(
            &path,
            "new\n",
            Eol::Lf,
            Encoding::Utf8,
            false,
            SavePrecondition::Snapshot(expected),
            &ops,
        )
        .expect_err("a concurrent hard link must block replacement");
        assert!(err.user_message().contains("hard links"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "old\n");
        assert_eq!(ops.removed.get(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn windows_rename_replaces_an_existing_target() {
        // Windows CI gate is Phase 7; this is source-level/CI-ready coverage of
        // std::fs::rename's documented replace-existing behavior.
        let dir = tmp();
        let path = dir.path().join("existing.txt");
        fs::write(&path, b"old").unwrap();
        save(&path, "new", Eol::Lf, Encoding::Utf8, false).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    }

    #[cfg(windows)]
    #[test]
    fn windows_new_publication_or_safe_unsupported_error() {
        // hard_link publication is expected on NTFS. If the volume does not
        // support it, the save must fail safely without creating a destination.
        let dir = tmp();
        let path = dir.path().join("new.txt");
        match save_new(&path, "new", Eol::Lf, Encoding::Utf8, false) {
            Ok(_) => assert_eq!(fs::read_to_string(&path).unwrap(), "new"),
            Err(e) => {
                assert!(!path.exists(), "unsupported publication left no file");
                let message = e.user_message();
                assert!(
                    message.contains("cannot publish") || message.contains("cannot save"),
                    "{message}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn save_confirmed_replaces_a_matching_snapshot() {
        let dir = tmp();
        let path = dir.path().join("file.txt");
        fs::write(&path, b"old\n").unwrap();
        let expected = snapshot_of(&path).expect("snapshot");
        save_confirmed(&path, "new\n", Eol::Lf, Encoding::Utf8, false, expected).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
    }

    fn snapshot_with(mtime: SystemTime, len: u64) -> DestinationSnapshot {
        DestinationSnapshot {
            mtime: Some(mtime),
            len,
            #[cfg(unix)]
            dev: 1,
            #[cfg(unix)]
            ino: 2,
            #[cfg(unix)]
            ctime: 3,
            #[cfg(unix)]
            ctime_nsec: 4,
        }
    }

    #[test]
    fn captured_destination_presence_matrix() {
        let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(10);
        assert!(!changed_from_captured(None, None, None));
        assert!(changed_from_captured(Some(snapshot_with(t, 5)), None, None,));
        assert!(changed_from_captured(None, Some(t), Some(5)));
        assert!(!changed_from_captured(
            Some(snapshot_with(t, 5)),
            Some(t),
            Some(5),
        ));
        assert!(changed_from_captured(
            Some(snapshot_with(t, 6)),
            Some(t),
            Some(5),
        ));
        assert!(changed_from_captured(
            Some(snapshot_with(t + std::time::Duration::from_secs(1), 5)),
            Some(t),
            Some(5),
        ));
    }

    #[test]
    fn deletion_and_appearance_count_as_changes() {
        let dir = tmp();
        let path = dir.path().join("f.txt");
        fs::write(&path, b"one").unwrap();
        let loaded = load(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(
            changed_on_disk(&path, loaded.mtime, Some(loaded.len)),
            "an existing baseline whose file disappeared is changed"
        );
        assert!(
            !changed_on_disk(&path, None, None),
            "missing to missing is unchanged"
        );
        fs::write(&path, b"new").unwrap();
        assert!(
            changed_on_disk(&path, None, None),
            "a file appearing at a previously empty path is changed"
        );
    }

    #[test]
    fn detects_external_change() {
        let dir = tmp();
        let path = dir.path().join("f.txt");
        fs::write(&path, b"one").unwrap();
        let loaded = load(&path).unwrap();
        assert!(!changed_on_disk(&path, loaded.mtime, Some(loaded.len)));
        // Truncate to a different length: reliably detectable even on
        // filesystems with one-second timestamp granularity.
        fs::write(&path, b"one two three").unwrap();
        assert!(changed_on_disk(&path, loaded.mtime, Some(loaded.len)));
    }
}
