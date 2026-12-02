//! Versioned recovery storage with one isolated namespace per process.
//!
//! The legacy v1 snapshot is one file for the whole data directory. Two editors
//! sharing that directory therefore overwrite each other, and nothing decides
//! which one is still alive. This module adds a v2 store *alongside* v1:
//!
//! ```text
//! <root>/                         private, 0700
//!   .quarantine/                  invalid orphan data moved here
//!   s-<pid>-<time>-<counter>/     one session, created exclusively
//!     lock                        advisory OS lock, 0600
//!     manifest                    schema-versioned metadata, 0600
//!     records/<buffer-id>.rec     independently replaced, 0600
//! ```
//!
//! Ownership is decided by a non-blocking exclusive `flock` on `lock`, never by
//! PID existence or heartbeat age. A session that is alive keeps its lock for
//! its whole lifetime; dropping or crashing it releases the lock and leaves the
//! records behind for discovery. Only [`Session::shutdown`] removes a namespace,
//! and only while the calling session still holds its lock.
//!
//! Records carry their own schema, version, magic and checksum. The manifest
//! never lists records, so a record published after the last manifest write is
//! still decodable. V2 has no 8 MiB exclusion: large text round-trips.
//!
//! The App is deliberately not wired to this module yet. A later packet will
//! create one session at startup and publish records from the existing
//! debounced snapshot timer.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

mod fsops;
mod lock;
mod wire;

use crate::filesystem::{Encoding, Eol};

/// Current manifest/record schema. Unknown versions are quarantined, not
/// guessed at.
pub const SCHEMA_VERSION: u32 = 2;

const MANIFEST_FILE: &str = "manifest";
#[cfg(unix)]
const LOCK_FILE: &str = "lock";
const RECORDS_DIR: &str = "records";
const QUARANTINE_DIR: &str = ".quarantine";

/// A validated session directory name.
///
/// Only ASCII letters, digits, `-` and `_` are accepted, and the first byte must
/// be alphanumeric. That rejects empty names, `.`, `..`, separators, control
/// bytes and anything that could be interpreted as another path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(String);

impl SessionId {
    pub fn parse(value: &str) -> Option<Self> {
        if value.is_empty() || value.len() > 128 {
            return None;
        }
        let mut bytes = value.bytes();
        if !bytes.next()?.is_ascii_alphanumeric() {
            return None;
        }
        if !bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_') {
            return None;
        }
        Some(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[cfg(unix)]
    fn generate() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::UNIX_EPOCH;

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let counter = NEXT.fetch_add(1, Ordering::Relaxed);
        Self(format!("s-{}-{nanos}-{counter}", std::process::id()))
    }
}

impl std::fmt::Display for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for SessionId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Stable identity of one buffer inside a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BufferId(u64);

impl BufferId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    fn file_name(self) -> String {
        format!("{:016x}.rec", self.0)
    }

    fn parse_file_name(name: &str) -> Option<Self> {
        let stem = name.strip_suffix(".rec")?;
        if stem.len() != 16
            || !stem
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
        u64::from_str_radix(stem, 16).ok().map(Self)
    }
}

/// Metadata stored in a session's `manifest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub session: SessionId,
    pub created: SystemTime,
    pub process_id: u32,
    /// Informational only; liveness comes from the OS lock.
    pub heartbeat: SystemTime,
}

/// One buffer's unsaved state in the v2 store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// Stable identity within the session; also names the record file.
    pub buffer: BufferId,
    /// Monotonic generation/revision supplied by the caller.
    pub generation: u64,
    /// Original file, or `None` for an untitled buffer.
    pub path: Option<PathBuf>,
    pub dirty: bool,
    pub line: usize,
    pub col: usize,
    /// Disk baseline captured when the buffer was loaded or saved.
    pub disk_mtime: Option<SystemTime>,
    pub disk_len: u64,
    pub encoding: Encoding,
    pub eol: Eol,
    pub bom: bool,
    /// Buffer text, with no size exclusion in v2.
    pub text: String,
}

/// A private recovery root.
#[derive(Debug, Clone)]
pub struct Root {
    path: PathBuf,
}

impl Root {
    /// Open or create the root, making it a real 0700 directory.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        if path.as_os_str().is_empty() {
            return Err(invalid_input("recovery root path is empty"));
        }
        fsops::ensure_private_dir(path)?;
        fsops::ensure_private_dir(&path.join(QUARANTINE_DIR))?;
        Ok(Self {
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Create a fresh session with a unique id and an exclusive lock.
    pub fn create_session(&self) -> io::Result<Session> {
        #[cfg(not(unix))]
        {
            return Err(unsupported(
                "per-session recovery locking is only implemented on Unix",
            ));
        }

        #[cfg(unix)]
        {
            for _ in 0..128 {
                let id = SessionId::generate();
                let dir = self.path.join(id.as_str());
                match fsops::create_private_dir(&dir) {
                    Ok(()) => return self.init_session(id, dir),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                }
            }
            Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "could not allocate a unique recovery session id",
            ))
        }
    }

    #[cfg(unix)]
    fn init_session(&self, id: SessionId, dir: PathBuf) -> io::Result<Session> {
        let result = (|| {
            fsops::create_private_dir(&dir.join(RECORDS_DIR))?;
            let lock = lock::create_locked(&dir)?;
            fsops::sync_dir(&dir)?;

            let now = SystemTime::now();
            let manifest = Manifest {
                session: id.clone(),
                created: now,
                process_id: std::process::id(),
                heartbeat: now,
            };
            let bytes = wire::encode_manifest(&manifest)?;
            fsops::atomic_replace(&dir.join(MANIFEST_FILE), &bytes)?;
            fsops::sync_dir(&self.path)?;
            Ok(Session {
                root: self.path.clone(),
                id,
                dir: dir.clone(),
                manifest,
                lock: Some(lock),
                closed: false,
            })
        })();

        if result.is_err() {
            let _ = fs::remove_dir_all(&dir);
        }
        result
    }

    /// Consume one orphaned session discovered earlier.
    ///
    /// The named lock is reacquired non-blockingly. `Busy` means a live process
    /// still owns the session and nothing is removed. The manifest is re-read
    /// and must name the same session and carry exactly the same creation time;
    /// a mismatch or decode failure is refused without deleting anything.
    ///
    /// Publish the replacement records first and consume afterwards. If a crash
    /// happens before the consume, the orphan remains and may be adopted twice
    /// (duplicate recovery), but published records are never lost. A partial
    /// removal or directory-sync failure is returned as an error rather than
    /// reported as success.
    pub fn consume_orphan(
        &self,
        id: &SessionId,
        created: SystemTime,
    ) -> io::Result<ConsumeOutcome> {
        #[cfg(not(unix))]
        {
            let _ = (id, created);
            return Err(unsupported(
                "per-session recovery locking is only implemented on Unix",
            ));
        }

        #[cfg(unix)]
        self.consume_orphan_unix(id, created)
    }

    #[cfg(unix)]
    fn consume_orphan_unix(
        &self,
        id: &SessionId,
        created: SystemTime,
    ) -> io::Result<ConsumeOutcome> {
        let dir = self.path.join(id.as_str());
        match fs::symlink_metadata(&dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(invalid_data(
                        "recovery session is not a real directory; refusing to consume",
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(ConsumeOutcome::Vanished);
            }
            Err(error) => return Err(error),
        }

        let lock_path = dir.join(LOCK_FILE);
        let lock = match lock::try_lock_existing(&lock_path) {
            Ok(lock::TryLock::Busy) => return Ok(ConsumeOutcome::Busy),
            Ok(lock::TryLock::Acquired(lock)) => lock,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return if path_missing(&dir) {
                    Ok(ConsumeOutcome::Vanished)
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "recovery session lock vanished; refusing to consume",
                    ))
                };
            }
            Err(error) => return Err(error),
        };

        // A lock file unlinked after it was opened is not authoritative enough
        // to delete a namespace. Re-check the named path while holding the lock.
        match fs::symlink_metadata(&lock_path) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return if path_missing(&dir) {
                    Ok(ConsumeOutcome::Vanished)
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "recovery session lock disappeared; refusing to consume",
                    ))
                };
            }
            Err(error) => return Err(error),
        }

        let manifest_path = dir.join(MANIFEST_FILE);
        let bytes = match read_regular_file(&manifest_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return if path_missing(&dir) {
                    Ok(ConsumeOutcome::Vanished)
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "recovery manifest vanished; refusing to consume",
                    ))
                };
            }
            Err(error) => return Err(error),
        };
        let manifest = wire::decode_manifest(&bytes).map_err(decode_to_io)?;
        if manifest.session != *id || manifest.created != created {
            return Err(invalid_data(
                "recovery session identity changed; refusing to consume",
            ));
        }

        let mut failures = Vec::new();
        remove_tree_collect(&dir, &mut failures);
        if !failures.is_empty() {
            return Err(io::Error::other(format!(
                "could not fully consume recovery session {id}: {}",
                describe_cleanup_failures(&failures)
            )));
        }
        if let Err(error) = fsops::sync_dir(&self.path) {
            return Err(io::Error::other(format!(
                "recovery session {id} was removed but its root directory sync failed: {error}"
            )));
        }
        drop(lock);
        Ok(ConsumeOutcome::Consumed)
    }

    /// Find orphaned sessions and visible issues.
    ///
    /// Active sessions are skipped entirely: they are not consumed, not
    /// quarantined and not reported as orphans. Invalid orphan data is moved
    /// into `.quarantine` under a fresh directory, never deleted in place.
    pub fn discover(&self) -> io::Result<Discovery> {
        #[cfg(not(unix))]
        {
            return Err(unsupported(
                "per-session recovery locking is only implemented on Unix",
            ));
        }

        #[cfg(unix)]
        self.discover_unix()
    }

    #[cfg(unix)]
    fn discover_unix(&self) -> io::Result<Discovery> {
        let mut discovery = Discovery::default();
        for entry in fs::read_dir(&self.path)? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    report(
                        &mut discovery,
                        None,
                        &self.path,
                        IssueKind::Unreadable,
                        format!("could not read a recovery root entry: {error}"),
                    );
                    continue;
                }
            };
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                report(
                    &mut discovery,
                    None,
                    &entry.path(),
                    IssueKind::MalformedName,
                    "recovery entry name is not UTF-8".to_string(),
                );
                continue;
            };
            if name == QUARANTINE_DIR {
                continue;
            }
            let Some(id) = SessionId::parse(name) else {
                report(
                    &mut discovery,
                    None,
                    &entry.path(),
                    IssueKind::MalformedName,
                    "recovery entry is not a valid session id".to_string(),
                );
                continue;
            };
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(error) => {
                    report(
                        &mut discovery,
                        Some(&id),
                        &entry.path(),
                        IssueKind::Unreadable,
                        format!("could not inspect session entry: {error}"),
                    );
                    continue;
                }
            };
            if file_type.is_symlink() {
                report(
                    &mut discovery,
                    Some(&id),
                    &entry.path(),
                    IssueKind::UnsafeEntry,
                    "session directory is a symlink; refusing to follow it".to_string(),
                );
                continue;
            }
            if !file_type.is_dir() {
                report(
                    &mut discovery,
                    Some(&id),
                    &entry.path(),
                    IssueKind::UnexpectedEntry,
                    "session id is not a directory".to_string(),
                );
                continue;
            }

            let dir = entry.path();
            let lock_path = dir.join(LOCK_FILE);
            match lock::try_lock_existing(&lock_path) {
                Ok(lock::TryLock::Busy) => continue,
                Ok(lock::TryLock::Acquired(lock)) => {
                    // The lock path may have been unlinked between opening it
                    // and taking the lock. Without the named file, this is not
                    // authoritative enough to quarantine anything.
                    match fs::symlink_metadata(&lock_path) {
                        Ok(_) => self.scan_orphan(&id, &dir, &mut discovery),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            report(
                                &mut discovery,
                                Some(&id),
                                &lock_path,
                                IssueKind::Disappeared,
                                "session lock disappeared during discovery".to_string(),
                            );
                        }
                        Err(error) => {
                            report(
                                &mut discovery,
                                Some(&id),
                                &lock_path,
                                IssueKind::LockUnavailable,
                                format!("could not re-check the session lock: {error}"),
                            );
                        }
                    }
                    drop(lock);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    // Could be a session still being created or a directory
                    // without an authoritative lock. Do not guess.
                    report(
                        &mut discovery,
                        Some(&id),
                        &lock_path,
                        IssueKind::MissingLock,
                        format!("session has no usable lock file: {error}"),
                    );
                }
                Err(error) if error.kind() == io::ErrorKind::Unsupported => return Err(error),
                Err(error) => {
                    report(
                        &mut discovery,
                        Some(&id),
                        &lock_path,
                        IssueKind::LockUnavailable,
                        format!("could not inspect the session lock: {error}"),
                    );
                }
            }
        }
        Ok(discovery)
    }

    #[cfg(unix)]
    fn scan_orphan(&self, id: &SessionId, dir: &Path, discovery: &mut Discovery) {
        let manifest_path = dir.join(MANIFEST_FILE);
        let manifest = match read_regular_file(&manifest_path) {
            Ok(bytes) => match wire::decode_manifest(&bytes) {
                Ok(manifest) => manifest,
                Err(error) => {
                    report_decode(discovery, Some(id), &manifest_path, &error);
                    self.quarantine_payload(dir, discovery);
                    return;
                }
            },
            Err(error) => {
                let kind = if error.kind() == io::ErrorKind::NotFound {
                    IssueKind::Corrupt
                } else {
                    IssueKind::Unreadable
                };
                report(
                    discovery,
                    Some(id),
                    &manifest_path,
                    kind,
                    format!("could not read the session manifest: {error}"),
                );
                self.quarantine_payload(dir, discovery);
                return;
            }
        };

        if manifest.session != *id {
            report(
                discovery,
                Some(id),
                &manifest_path,
                IssueKind::Corrupt,
                "manifest session id does not match its directory".to_string(),
            );
            self.quarantine_payload(dir, discovery);
            return;
        }

        let records = match self.scan_records(id, dir, discovery) {
            Ok(records) => records,
            Err(()) => {
                self.quarantine_payload(dir, discovery);
                return;
            }
        };
        discovery.sessions.push(OrphanSession {
            id: id.clone(),
            manifest,
            records,
            path: dir.to_path_buf(),
        });
    }

    #[cfg(unix)]
    fn scan_records(
        &self,
        id: &SessionId,
        dir: &Path,
        discovery: &mut Discovery,
    ) -> Result<Vec<Record>, ()> {
        let records_dir = dir.join(RECORDS_DIR);
        match fs::symlink_metadata(&records_dir) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                report(
                    discovery,
                    Some(id),
                    &records_dir,
                    IssueKind::UnsafeEntry,
                    "records path is not a real directory".to_string(),
                );
                return Err(());
            }
            Ok(_) => {}
            Err(error) => {
                report(
                    discovery,
                    Some(id),
                    &records_dir,
                    IssueKind::Unreadable,
                    format!("could not inspect the records directory: {error}"),
                );
                return Err(());
            }
        }

        let entries = match fs::read_dir(&records_dir) {
            Ok(entries) => entries,
            Err(error) => {
                report(
                    discovery,
                    Some(id),
                    &records_dir,
                    IssueKind::Unreadable,
                    format!("could not read the records directory: {error}"),
                );
                return Err(());
            }
        };

        let mut records = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    report(
                        discovery,
                        Some(id),
                        &records_dir,
                        IssueKind::Unreadable,
                        format!("could not read a record entry: {error}"),
                    );
                    continue;
                }
            };
            let path = entry.path();
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                report(
                    discovery,
                    Some(id),
                    &path,
                    IssueKind::MalformedRecordName,
                    "record file name is not UTF-8".to_string(),
                );
                self.quarantine_payload(&path, discovery);
                continue;
            };
            if fsops::is_record_temp_name(name) {
                report(
                    discovery,
                    Some(id),
                    &path,
                    IssueKind::TemporaryLeftover,
                    "leftover temporary file from an interrupted write".to_string(),
                );
                self.quarantine_payload(&path, discovery);
                continue;
            }
            let Some(buffer) = BufferId::parse_file_name(name) else {
                report(
                    discovery,
                    Some(id),
                    &path,
                    IssueKind::MalformedRecordName,
                    "record name is not <16 hex digits>.rec".to_string(),
                );
                self.quarantine_payload(&path, discovery);
                continue;
            };
            match entry.file_type() {
                Ok(file_type) if file_type.is_symlink() => {
                    report(
                        discovery,
                        Some(id),
                        &path,
                        IssueKind::UnsafeEntry,
                        "record is a symlink; refusing to follow it".to_string(),
                    );
                    self.quarantine_payload(&path, discovery);
                    continue;
                }
                Ok(file_type) if !file_type.is_file() => {
                    report(
                        discovery,
                        Some(id),
                        &path,
                        IssueKind::UnexpectedEntry,
                        "record entry is not a regular file".to_string(),
                    );
                    self.quarantine_payload(&path, discovery);
                    continue;
                }
                Ok(_) => {}
                Err(error) => {
                    report(
                        discovery,
                        Some(id),
                        &path,
                        IssueKind::Unreadable,
                        format!("could not inspect record entry: {error}"),
                    );
                    continue;
                }
            }

            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) => {
                    report(
                        discovery,
                        Some(id),
                        &path,
                        IssueKind::Unreadable,
                        format!("could not read record: {error}"),
                    );
                    self.quarantine_payload(&path, discovery);
                    continue;
                }
            };
            let record = match wire::decode_record(&bytes) {
                Ok(record) => record,
                Err(error) => {
                    report_decode(discovery, Some(id), &path, &error);
                    self.quarantine_payload(&path, discovery);
                    continue;
                }
            };
            if record.buffer != buffer {
                report(
                    discovery,
                    Some(id),
                    &path,
                    IssueKind::Corrupt,
                    "record file name and embedded buffer id disagree".to_string(),
                );
                self.quarantine_payload(&path, discovery);
                continue;
            }
            records.push(record);
        }
        records.sort_by_key(|record| record.buffer.get());
        Ok(records)
    }

    /// Move one orphaned session directory or record file into `.quarantine`.
    ///
    /// The caller must hold the session lock. The destination is a fresh
    /// directory, so a rename can never overwrite an earlier quarantine.
    #[cfg(unix)]
    fn quarantine_payload(&self, source: &Path, discovery: &mut Discovery) {
        let quarantine_root = self.path.join(QUARANTINE_DIR);
        let destination = match create_quarantine_dir(&quarantine_root) {
            Ok(dir) => dir,
            Err(error) => {
                report(
                    discovery,
                    None,
                    source,
                    IssueKind::QuarantineFailed,
                    format!("could not create a quarantine entry: {error}"),
                );
                return;
            }
        };
        let payload = destination.join("payload");
        match fs::rename(source, &payload) {
            Ok(()) => {
                if let Err(error) = fsops::sync_dir(&destination) {
                    report(
                        discovery,
                        None,
                        &destination,
                        IssueKind::QuarantineFailed,
                        format!(
                            "quarantined data is visible but its directory sync failed: {error}"
                        ),
                    );
                }
                if let Err(error) = fsops::sync_dir(&quarantine_root) {
                    report(
                        discovery,
                        None,
                        &quarantine_root,
                        IssueKind::QuarantineFailed,
                        format!("quarantine directory sync failed: {error}"),
                    );
                }
                discovery.quarantined.push(Quarantine {
                    source: source.to_path_buf(),
                    destination: payload,
                });
            }
            Err(error) => {
                let _ = fs::remove_dir(&destination);
                let kind = if error.kind() == io::ErrorKind::NotFound {
                    IssueKind::Disappeared
                } else {
                    IssueKind::QuarantineFailed
                };
                report(
                    discovery,
                    None,
                    source,
                    kind,
                    format!("could not quarantine invalid recovery data: {error}"),
                );
            }
        }
    }
}

/// A live session. It owns an open lock for its whole lifetime.
#[derive(Debug)]
pub struct Session {
    root: PathBuf,
    id: SessionId,
    dir: PathBuf,
    manifest: Manifest,
    lock: Option<lock::LockFile>,
    closed: bool,
}

impl Session {
    pub fn id(&self) -> &SessionId {
        &self.id
    }

    pub fn namespace(&self) -> &Path {
        &self.dir
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Atomically publish one buffer record. The previous record remains valid
    /// until the rename succeeds.
    pub fn publish_record(&self, record: &Record) -> io::Result<()> {
        self.ensure_open()?;
        let bytes = wire::encode_record(record)?;
        fsops::atomic_replace(
            &self.dir.join(RECORDS_DIR).join(record.buffer.file_name()),
            &bytes,
        )
    }

    /// Read one record from this live session, for tests and later App use.
    pub fn read_record(&self, buffer: BufferId) -> io::Result<Option<Record>> {
        self.ensure_open()?;
        let path = self.dir.join(RECORDS_DIR).join(buffer.file_name());
        match fs::read(&path) {
            Ok(bytes) => wire::decode_record(&bytes).map(Some).map_err(decode_to_io),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Read all records from this live session, ordered by buffer id.
    pub fn records(&self) -> io::Result<Vec<Record>> {
        self.ensure_open()?;
        let records_dir = self.dir.join(RECORDS_DIR);
        let mut records = Vec::new();
        for entry in fs::read_dir(&records_dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(buffer) = BufferId::parse_file_name(name) else {
                continue;
            };
            let bytes = fs::read(entry.path())?;
            let record = wire::decode_record(&bytes).map_err(decode_to_io)?;
            if record.buffer != buffer {
                return Err(invalid_data(
                    "record file name and embedded buffer id disagree",
                ));
            }
            records.push(record);
        }
        records.sort_by_key(|record| record.buffer.get());
        Ok(records)
    }

    /// Remove one published record. Missing is success. This is not a global
    /// clear: it only ever touches the named buffer inside this session.
    pub fn remove_record(&self, buffer: BufferId) -> io::Result<()> {
        self.ensure_open()?;
        let records_dir = self.dir.join(RECORDS_DIR);
        match fs::remove_file(records_dir.join(buffer.file_name())) {
            Ok(()) => fsops::sync_dir(&records_dir),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Refresh the informational heartbeat with a caller-supplied time.
    ///
    /// The heartbeat never decides liveness; the lock does. Replacing the
    /// manifest is atomic, so a crash during this write leaves the previous one.
    pub fn heartbeat_at(&mut self, at: SystemTime) -> io::Result<()> {
        self.ensure_open()?;
        let mut next = self.manifest.clone();
        next.heartbeat = at;
        let bytes = wire::encode_manifest(&next)?;
        fsops::atomic_replace(&self.dir.join(MANIFEST_FILE), &bytes)?;
        self.manifest = next;
        Ok(())
    }

    pub fn heartbeat_now(&mut self) -> io::Result<()> {
        self.heartbeat_at(SystemTime::now())
    }

    /// Remove this session's namespace while its lock is still held.
    ///
    /// Missing data is success, so a second call is harmless. Partial removal
    /// failures are returned in the report rather than hidden. Dropping a
    /// `Session` never calls this: a crashed or forgotten session must remain
    /// discoverable.
    pub fn shutdown(&mut self) -> ShutdownReport {
        if self.closed {
            return ShutdownReport::default();
        }

        let existed = fs::symlink_metadata(&self.dir).is_ok();
        let mut failures = Vec::new();
        remove_tree_collect(&self.dir, &mut failures);
        if !failures.is_empty() {
            // Keep the lock and the handle usable so the caller can retry.
            return ShutdownReport {
                removed: false,
                failures,
            };
        }

        if let Err(error) = fsops::sync_dir(&self.root) {
            failures.push(CleanupFailure {
                path: self.root.clone(),
                error,
            });
        }
        self.lock.take();
        self.closed = true;
        ShutdownReport {
            removed: existed,
            failures,
        }
    }

    fn ensure_open(&self) -> io::Result<()> {
        if self.closed {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "recovery session is closed",
            ))
        } else {
            Ok(())
        }
    }
}

// No Drop implementation on purpose: dropping or crashing a session releases
// the OS lock but leaves the namespace for discovery.

/// Result of [`Session::shutdown`].
#[derive(Debug, Default)]
pub struct ShutdownReport {
    /// True when a namespace existed and was removed.
    pub removed: bool,
    /// Partial removal or directory-sync failures.
    pub failures: Vec<CleanupFailure>,
}

impl ShutdownReport {
    pub fn is_clean(&self) -> bool {
        self.failures.is_empty()
    }
}

#[derive(Debug)]
pub struct CleanupFailure {
    pub path: PathBuf,
    pub error: io::Error,
}

/// One orphaned session, safe to read because no process holds its lock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanSession {
    pub id: SessionId,
    pub manifest: Manifest,
    pub records: Vec<Record>,
    pub path: PathBuf,
}

/// A path moved into the quarantine namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quarantine {
    pub source: PathBuf,
    pub destination: PathBuf,
}

/// Result of [`Root::consume_orphan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumeOutcome {
    /// The namespace was removed while its lock was held.
    Consumed,
    /// A live process still holds the lock; nothing was removed.
    Busy,
    /// The namespace was already gone.
    Vanished,
}

/// Structured startup/discovery result.
#[derive(Debug, Default)]
pub struct Discovery {
    pub sessions: Vec<OrphanSession>,
    pub issues: Vec<Issue>,
    pub quarantined: Vec<Quarantine>,
}

/// One visible discovery problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub session: Option<SessionId>,
    pub path: PathBuf,
    pub kind: IssueKind,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueKind {
    MalformedName,
    MalformedRecordName,
    UnexpectedEntry,
    UnsafeEntry,
    MissingLock,
    LockUnavailable,
    Disappeared,
    Unreadable,
    Truncated,
    Corrupt,
    UnknownSchema { found: u32, expected: u32 },
    TemporaryLeftover,
    QuarantineFailed,
}

#[cfg(unix)]
fn report(
    discovery: &mut Discovery,
    session: Option<&SessionId>,
    path: &Path,
    kind: IssueKind,
    detail: String,
) {
    discovery.issues.push(Issue {
        session: session.cloned(),
        path: path.to_path_buf(),
        kind,
        detail,
    });
}

#[cfg(unix)]
fn report_decode(
    discovery: &mut Discovery,
    session: Option<&SessionId>,
    path: &Path,
    error: &wire::DecodeError,
) {
    let kind = match error {
        wire::DecodeError::Truncated(_) => IssueKind::Truncated,
        wire::DecodeError::Corrupt(_) => IssueKind::Corrupt,
        wire::DecodeError::UnknownSchema { found, expected } => IssueKind::UnknownSchema {
            found: *found,
            expected: *expected,
        },
    };
    report(discovery, session, path, kind, error.to_string());
}

#[cfg(unix)]
fn read_regular_file(path: &Path) -> io::Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "refusing to follow a symlink",
        ));
    }
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular file",
        ));
    }
    fs::read(path)
}

#[cfg(unix)]
fn create_quarantine_dir(root: &Path) -> io::Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::UNIX_EPOCH;

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut last = None;
    for _ in 0..128 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = root.join(format!(
            "q-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fsops::create_private_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a quarantine directory",
        )
    }))
}

fn remove_tree_collect(path: &Path, failures: &mut Vec<CleanupFailure>) {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            failures.push(CleanupFailure {
                path: path.to_path_buf(),
                error,
            });
            return;
        }
    };

    if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
        match fs::read_dir(path) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(entry) => remove_tree_collect(&entry.path(), failures),
                        Err(error) => failures.push(CleanupFailure {
                            path: path.to_path_buf(),
                            error,
                        }),
                    }
                }
            }
            Err(error) => {
                failures.push(CleanupFailure {
                    path: path.to_path_buf(),
                    error,
                });
                return;
            }
        }
        if let Err(error) = fs::remove_dir(path) {
            failures.push(CleanupFailure {
                path: path.to_path_buf(),
                error,
            });
        }
    } else if let Err(error) = fs::remove_file(path) {
        failures.push(CleanupFailure {
            path: path.to_path_buf(),
            error,
        });
    }
}

#[cfg(unix)]
fn path_missing(path: &Path) -> bool {
    matches!(
        fs::symlink_metadata(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound
    )
}

#[cfg(unix)]
fn describe_cleanup_failures(failures: &[CleanupFailure]) -> String {
    failures
        .iter()
        .map(|failure| format!("{}: {}", failure.path.display(), failure.error))
        .collect::<Vec<_>>()
        .join("; ")
}

fn decode_to_io(error: wire::DecodeError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

fn invalid_input(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(not(unix))]
fn unsupported(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_reject_traversal_and_unsafe_names() {
        assert!(SessionId::parse("s-123-abc").is_some());
        assert!(SessionId::parse("A_1").is_some());
        for bad in [
            "",
            ".",
            "..",
            "../escape",
            "a/b",
            "a\\b",
            "a.b",
            "a b",
            "a\0b",
            "-leading",
        ] {
            assert!(SessionId::parse(bad).is_none(), "{bad:?} was accepted");
        }
        let long = format!("s{}", "a".repeat(128));
        assert!(SessionId::parse(&long).is_none());
    }

    #[test]
    fn buffer_file_names_are_fixed_width_and_parse_back() {
        for id in [0u64, 1, u64::MAX] {
            let buffer = BufferId::new(id);
            let name = buffer.file_name();
            assert_eq!(name.len(), 20);
            assert_eq!(BufferId::parse_file_name(&name), Some(buffer));
        }
        assert!(BufferId::parse_file_name("0.rec").is_none());
        assert!(BufferId::parse_file_name("000000000000000A.rec").is_none());
        assert!(BufferId::parse_file_name("../../etc/passwd").is_none());
    }

    #[test]
    fn an_empty_root_is_rejected() {
        assert!(Root::open("").is_err());
    }
}
