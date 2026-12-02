//! Per-session v2 recovery storage.
//!
//! These tests use only temporary roots. They exercise isolation, lock-based
//! liveness (never PID existence), heartbeat, quarantine, metadata round trips
//! and the absence of a global clear.

#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use vibe::filesystem::{Encoding, Eol};
use vibe::recovery::v2::{
    BufferId, ConsumeOutcome, Discovery, IssueKind, Manifest, OrphanSession, Record, Root,
    SessionId,
};

const CHILD_ROOT_ENV: &str = "VIBE_RECOVERY_ISOLATION_CHILD_ROOT";
const CHILD_READY: &str = "VIBE_RECOVERY_CHILD_READY";
const CHILD_TIMEOUT: Duration = Duration::from_secs(20);

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn child(&mut self) -> &mut Child {
        self.0.as_mut().expect("child is alive")
    }

    fn take(&mut self) -> Child {
        self.0.take().expect("child is alive")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn record(buffer: u64, path: Option<&str>, text: &str) -> Record {
    Record {
        buffer: BufferId::new(buffer),
        generation: 1,
        path: path.map(PathBuf::from),
        dirty: true,
        line: 3,
        col: 7,
        disk_mtime: Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
        disk_len: 42,
        encoding: Encoding::Utf8,
        eol: Eol::Lf,
        bom: false,
        text: text.to_string(),
    }
}

fn root() -> (tempfile::TempDir, Root) {
    let temp = tempfile::tempdir().expect("temp dir");
    let root = Root::open(temp.path().join("recovery-v2")).expect("recovery root");
    (temp, root)
}

fn session_by_id<'a>(discovery: &'a Discovery, id: &SessionId) -> &'a OrphanSession {
    discovery
        .sessions
        .iter()
        .find(|session| &session.id == id)
        .expect("session in discovery")
}

fn kinds(discovery: &Discovery) -> Vec<IssueKind> {
    discovery
        .issues
        .iter()
        .map(|issue| issue.kind.clone())
        .collect()
}

#[test]
fn two_sessions_write_different_records_for_the_same_original_path() {
    let (_temp, root) = root();
    let a = root.create_session().unwrap();
    let b = root.create_session().unwrap();
    assert_ne!(a.id(), b.id(), "session ids are unique");
    assert!(a.namespace().is_dir());
    assert!(b.namespace().is_dir());

    a.publish_record(&record(1, Some("/tmp/shared.txt"), "from a"))
        .unwrap();
    b.publish_record(&record(1, Some("/tmp/shared.txt"), "from b"))
        .unwrap();

    assert_eq!(
        a.read_record(BufferId::new(1)).unwrap().unwrap().text,
        "from a"
    );
    assert_eq!(
        b.read_record(BufferId::new(1)).unwrap().unwrap().text,
        "from b"
    );

    let a_id = a.id().clone();
    let b_id = b.id().clone();
    drop(a);
    drop(b);

    let discovery = root.discover().unwrap();
    assert!(discovery.issues.is_empty(), "{:?}", discovery.issues);
    assert!(discovery.quarantined.is_empty());
    assert_eq!(discovery.sessions.len(), 2);
    assert_eq!(session_by_id(&discovery, &a_id).records[0].text, "from a");
    assert_eq!(session_by_id(&discovery, &b_id).records[0].text, "from b");
}

#[test]
fn clean_shutdown_removes_only_its_own_namespace_and_is_idempotent() {
    let (_temp, root) = root();
    let mut a = root.create_session().unwrap();
    let mut b = root.create_session().unwrap();
    a.publish_record(&record(1, Some("/tmp/a"), "a")).unwrap();
    b.publish_record(&record(1, Some("/tmp/b"), "b")).unwrap();
    let a_dir = a.namespace().to_path_buf();
    let b_dir = b.namespace().to_path_buf();

    let first = a.shutdown();
    assert!(first.is_clean(), "{:?}", first.failures);
    assert!(first.removed);
    assert!(!a_dir.exists(), "A removed its own namespace");
    assert!(b_dir.exists(), "A did not touch B");
    assert_eq!(b.read_record(BufferId::new(1)).unwrap().unwrap().text, "b");

    let second = a.shutdown();
    assert!(second.is_clean());
    assert!(!second.removed, "the second shutdown is a harmless no-op");
    assert!(
        a.publish_record(&record(2, Some("/tmp/a2"), "late"))
            .is_err(),
        "a closed session cannot publish"
    );

    let report = b.shutdown();
    assert!(report.is_clean(), "{:?}", report.failures);
    assert!(!b_dir.exists());
    assert!(root.discover().unwrap().sessions.is_empty());
}

#[test]
fn consume_orphan_is_busy_while_live_then_consumes_then_vanishes() {
    let (_temp, root) = root();
    let session = root.create_session().unwrap();
    session
        .publish_record(&record(1, Some("/tmp/live"), "live"))
        .unwrap();
    let id = session.id().clone();
    let created = session.manifest().created;
    let dir = session.namespace().to_path_buf();

    assert_eq!(
        root.consume_orphan(&id, created).unwrap(),
        ConsumeOutcome::Busy
    );
    assert!(dir.exists(), "Busy must not remove the live namespace");
    assert_eq!(
        session.read_record(BufferId::new(1)).unwrap().unwrap().text,
        "live"
    );

    drop(session);
    assert_eq!(
        root.consume_orphan(&id, created).unwrap(),
        ConsumeOutcome::Consumed
    );
    assert!(!dir.exists());
    assert_eq!(
        root.consume_orphan(&id, created).unwrap(),
        ConsumeOutcome::Vanished
    );
}

#[test]
fn consume_orphan_refuses_a_wrong_created_time_without_deleting() {
    let (_temp, root) = root();
    let session = root.create_session().unwrap();
    session
        .publish_record(&record(1, Some("/tmp/a"), "keep"))
        .unwrap();
    let id = session.id().clone();
    let created = session.manifest().created;
    let dir = session.namespace().to_path_buf();
    drop(session);

    let error = root
        .consume_orphan(&id, created + Duration::from_secs(1))
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(dir.exists(), "a changed identity is not deleted");
    let discovery = root.discover().unwrap();
    assert_eq!(session_by_id(&discovery, &id).records[0].text, "keep");

    assert_eq!(
        root.consume_orphan(&id, created).unwrap(),
        ConsumeOutcome::Consumed
    );
    assert!(!dir.exists());
}

#[test]
fn consume_orphan_refuses_a_manifest_from_another_session() {
    let (_temp, root) = root();
    let a = root.create_session().unwrap();
    let b = root.create_session().unwrap();
    a.publish_record(&record(1, Some("/tmp/a"), "a")).unwrap();
    b.publish_record(&record(1, Some("/tmp/b"), "b")).unwrap();
    let a_id = a.id().clone();
    let a_created = a.manifest().created;
    let a_dir = a.namespace().to_path_buf();
    let b_manifest = fs::read(b.namespace().join("manifest")).unwrap();
    drop(a);
    drop(b);
    fs::write(a_dir.join("manifest"), b_manifest).unwrap();

    let error = root.consume_orphan(&a_id, a_created).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(a_dir.exists(), "a changed session identity is not deleted");
}

#[test]
fn consume_orphan_refuses_a_corrupt_manifest_without_deleting() {
    let (_temp, root) = root();
    let session = root.create_session().unwrap();
    session
        .publish_record(&record(1, Some("/tmp/a"), "keep"))
        .unwrap();
    let id = session.id().clone();
    let created = session.manifest().created;
    let dir = session.namespace().to_path_buf();
    drop(session);
    fs::write(
        dir.join("manifest"),
        b"this manifest is corrupt but must not be deleted",
    )
    .unwrap();

    let error = root.consume_orphan(&id, created).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(dir.exists(), "a corrupt manifest is refused, not consumed");
}

#[test]
fn dropped_sessions_stay_discoverable() {
    let (_temp, root) = root();
    let a = root.create_session().unwrap();
    let b = root.create_session().unwrap();
    a.publish_record(&record(1, Some("/tmp/a"), "a text"))
        .unwrap();
    b.publish_record(&record(1, Some("/tmp/b"), "b text"))
        .unwrap();
    let a_id = a.id().clone();
    let b_id = b.id().clone();
    let a_dir = a.namespace().to_path_buf();
    let b_dir = b.namespace().to_path_buf();
    drop(a);
    drop(b);

    assert!(a_dir.exists(), "drop is not a clean shutdown");
    assert!(b_dir.exists());
    let discovery = root.discover().unwrap();
    assert_eq!(discovery.sessions.len(), 2);
    assert_eq!(session_by_id(&discovery, &a_id).records[0].text, "a text");
    assert_eq!(session_by_id(&discovery, &b_id).records[0].text, "b text");
}

#[test]
fn an_active_locked_session_is_excluded_without_using_pid_or_heartbeat() {
    let (_temp, root) = root();
    let mut a = root.create_session().unwrap();
    let b = root.create_session().unwrap();
    a.publish_record(&record(1, Some("/tmp/a"), "active a"))
        .unwrap();
    b.publish_record(&record(1, Some("/tmp/b"), "orphan b"))
        .unwrap();
    let a_id = a.id().clone();
    let b_id = b.id().clone();

    // Make the active session look stale by every informational measure. The
    // lock must still keep discovery away from it.
    a.heartbeat_at(UNIX_EPOCH + Duration::from_secs(1)).unwrap();
    assert_eq!(a.manifest().process_id, std::process::id());
    drop(b);

    let a_dir = a.namespace().to_path_buf();
    let discovery = root.discover().unwrap();
    assert_eq!(discovery.sessions.len(), 1);
    assert_eq!(discovery.sessions[0].id, b_id);
    assert!(discovery.issues.is_empty(), "{:?}", discovery.issues);
    assert!(discovery.quarantined.is_empty());
    assert!(
        a_dir.exists(),
        "discovery did not consume the active session"
    );
    assert_eq!(
        a.read_record(BufferId::new(1)).unwrap().unwrap().text,
        "active a"
    );

    drop(a);
    let discovery = root.discover().unwrap();
    assert_eq!(discovery.sessions.len(), 2);
    assert_eq!(session_by_id(&discovery, &a_id).records[0].text, "active a");
}

#[test]
fn an_active_session_with_a_corrupt_manifest_is_never_quarantined() {
    let (_temp, root) = root();
    let session = root.create_session().unwrap();
    let dir = session.namespace().to_path_buf();
    fs::write(
        dir.join("manifest"),
        b"corrupt while this session is still alive",
    )
    .unwrap();

    let discovery = root.discover().unwrap();
    assert!(discovery.sessions.is_empty());
    assert!(discovery.issues.is_empty(), "{:?}", discovery.issues);
    assert!(discovery.quarantined.is_empty());
    assert!(dir.exists(), "the active namespace was not touched");
}

#[test]
fn heartbeat_is_explicit_and_informational() {
    let (_temp, root) = root();
    let mut session = root.create_session().unwrap();
    session
        .publish_record(&record(1, Some("/tmp/a"), "a"))
        .unwrap();
    let at = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    session.heartbeat_at(at).unwrap();
    assert_eq!(session.manifest().heartbeat, at);
    let id = session.id().clone();
    let created = session.manifest().created;
    drop(session);

    let discovery = root.discover().unwrap();
    let orphan = session_by_id(&discovery, &id);
    assert_eq!(orphan.manifest.heartbeat, at);
    assert_eq!(orphan.manifest.created, created);
}

#[test]
fn records_are_independent_of_the_manifest_record_list() {
    let (_temp, root) = root();
    let session = root.create_session().unwrap();
    let manifest_path = session.namespace().join("manifest");
    session
        .publish_record(&record(1, Some("/tmp/a"), "first"))
        .unwrap();
    let old_manifest = fs::read(&manifest_path).unwrap();

    session
        .publish_record(&record(2, Some("/tmp/b"), "published later"))
        .unwrap();
    assert_eq!(
        fs::read(&manifest_path).unwrap(),
        old_manifest,
        "publishing a record does not rewrite the manifest"
    );

    let id = session.id().clone();
    drop(session);
    let discovery = root.discover().unwrap();
    let records = &session_by_id(&discovery, &id).records;
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].text, "first");
    assert_eq!(records[1].text, "published later");
}

#[test]
fn large_text_has_no_v2_limit() {
    let (_temp, root) = root();
    let session = root.create_session().unwrap();
    let text = "x".repeat(8 * 1024 * 1024 + 4096);
    let mut large = record(1, Some("/tmp/large"), &text);
    large.generation = 9;
    session.publish_record(&large).unwrap();

    let back = session.read_record(BufferId::new(1)).unwrap().unwrap();
    assert_eq!(back.text.len(), text.len());
    assert_eq!(back.text, text);
    let record_path = session
        .namespace()
        .join("records")
        .join("0000000000000001.rec");
    assert!(fs::metadata(&record_path).unwrap().len() > 8 * 1024 * 1024);

    let id = session.id().clone();
    drop(session);
    let discovery = root.discover().unwrap();
    let orphan = session_by_id(&discovery, &id);
    assert_eq!(orphan.records[0].text.len(), text.len());
    assert_eq!(orphan.records[0].generation, 9);
}

#[test]
fn encoding_eol_bom_and_path_metadata_round_trip() {
    let (_temp, root) = root();
    let session = root.create_session().unwrap();
    let records = vec![
        Record {
            encoding: Encoding::Utf16Le,
            eol: Eol::CrLf,
            bom: true,
            text: "one\r\ntwö\r\n".to_string(),
            ..record(1, Some("/tmp/le.txt"), "")
        },
        Record {
            encoding: Encoding::Utf16Be,
            eol: Eol::Cr,
            bom: true,
            text: "one\rtwo\r".to_string(),
            ..record(2, Some("/tmp/be.txt"), "")
        },
        Record {
            encoding: Encoding::Utf8,
            eol: Eol::Lf,
            bom: false,
            text: "one\ntwo\n".to_string(),
            ..record(3, Some("/tmp/utf8.txt"), "")
        },
    ];
    for record in &records {
        session.publish_record(record).unwrap();
        assert_eq!(
            session.read_record(record.buffer).unwrap().as_ref(),
            Some(record)
        );
    }

    let id = session.id().clone();
    drop(session);
    let discovery = root.discover().unwrap();
    assert_eq!(session_by_id(&discovery, &id).records, records);
}

#[cfg(unix)]
#[test]
fn a_non_utf8_unix_path_round_trips() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let (_temp, root) = root();
    let session = root.create_session().unwrap();
    let path = PathBuf::from(OsString::from_vec(
        b"/tmp/not-\xff-\xfe-valid-utf8".to_vec(),
    ));
    let mut original = record(1, None, "body");
    original.path = Some(path.clone());
    session.publish_record(&original).unwrap();
    assert_eq!(
        session.read_record(BufferId::new(1)).unwrap().unwrap().path,
        Some(path.clone())
    );

    let id = session.id().clone();
    drop(session);
    let discovery = root.discover().unwrap();
    assert_eq!(session_by_id(&discovery, &id).records[0].path, Some(path));
}

#[test]
fn corrupt_manifest_is_quarantined_and_valid_sessions_survive() {
    let (_temp, root) = root();
    let valid = root.create_session().unwrap();
    valid
        .publish_record(&record(1, Some("/tmp/keep"), "keep"))
        .unwrap();
    let valid_id = valid.id().clone();
    drop(valid);

    let bad = root.create_session().unwrap();
    bad.publish_record(&record(1, Some("/tmp/bad"), "bad"))
        .unwrap();
    let bad_dir = bad.namespace().to_path_buf();
    drop(bad);
    fs::write(
        bad_dir.join("manifest"),
        b"this is definitely not a manifest file",
    )
    .unwrap();

    let discovery = root.discover().unwrap();
    assert_eq!(discovery.sessions.len(), 1);
    assert_eq!(discovery.sessions[0].id, valid_id);
    assert_eq!(discovery.sessions[0].records[0].text, "keep");
    assert!(kinds(&discovery).contains(&IssueKind::Corrupt));
    assert!(discovery.quarantined.iter().any(|q| q.source == bad_dir));
    assert!(!bad_dir.exists(), "the invalid session was moved");
    assert_eq!(discovery.quarantined.len(), 1);
    assert!(discovery.quarantined[0].destination.exists());
}

#[test]
fn unknown_manifest_schema_is_reported_separately() {
    let (_temp, root) = root();
    let bad = root.create_session().unwrap();
    bad.publish_record(&record(1, Some("/tmp/bad"), "bad"))
        .unwrap();
    let bad_dir = bad.namespace().to_path_buf();
    drop(bad);

    let manifest_path = bad_dir.join("manifest");
    let mut bytes = fs::read(&manifest_path).unwrap();
    let version_at = b"vibe-recovery-manifest".len();
    bytes[version_at..version_at + 4].copy_from_slice(&99u32.to_le_bytes());
    fs::write(&manifest_path, bytes).unwrap();

    let discovery = root.discover().unwrap();
    assert!(discovery.sessions.is_empty());
    assert!(kinds(&discovery).contains(&IssueKind::UnknownSchema {
        found: 99,
        expected: 2
    }));
    assert!(discovery.quarantined.iter().any(|q| q.source == bad_dir));
    assert!(!bad_dir.exists());
}

#[test]
fn truncated_manifest_is_quarantined() {
    let (_temp, root) = root();
    let bad = root.create_session().unwrap();
    bad.publish_record(&record(1, Some("/tmp/bad"), "bad"))
        .unwrap();
    let bad_dir = bad.namespace().to_path_buf();
    drop(bad);

    let manifest_path = bad_dir.join("manifest");
    let bytes = fs::read(&manifest_path).unwrap();
    fs::write(&manifest_path, &bytes[..bytes.len() - 3]).unwrap();

    let discovery = root.discover().unwrap();
    assert!(discovery.sessions.is_empty());
    assert!(kinds(&discovery).contains(&IssueKind::Truncated));
    assert!(discovery.quarantined.iter().any(|q| q.source == bad_dir));
    assert!(!bad_dir.exists());
}

#[test]
fn corrupt_truncated_and_unknown_records_are_quarantined_without_losing_valid_ones() {
    let (_temp, root) = root();
    let session = root.create_session().unwrap();
    session.publish_record(&record(1, None, "valid")).unwrap();
    session.publish_record(&record(2, None, "corrupt")).unwrap();
    session
        .publish_record(&record(3, None, "truncated"))
        .unwrap();
    session
        .publish_record(&record(4, None, "unknown schema"))
        .unwrap();
    let id = session.id().clone();
    let dir = session.namespace().to_path_buf();
    drop(session);

    let records = dir.join("records");
    fs::write(
        records.join("0000000000000002.rec"),
        b"this is definitely not a recovery record",
    )
    .unwrap();
    let truncated = fs::read(records.join("0000000000000003.rec")).unwrap();
    fs::write(
        records.join("0000000000000003.rec"),
        &truncated[..truncated.len() - 5],
    )
    .unwrap();
    let mut unknown = fs::read(records.join("0000000000000004.rec")).unwrap();
    let version_at = b"vibe-recovery-record".len();
    unknown[version_at..version_at + 4].copy_from_slice(&77u32.to_le_bytes());
    fs::write(records.join("0000000000000004.rec"), unknown).unwrap();

    let discovery = root.discover().unwrap();
    let orphan = session_by_id(&discovery, &id);
    assert_eq!(orphan.records.len(), 1);
    assert_eq!(orphan.records[0].buffer, BufferId::new(1));
    assert_eq!(orphan.records[0].text, "valid");
    let kinds = kinds(&discovery);
    assert!(kinds.contains(&IssueKind::Corrupt));
    assert!(kinds.contains(&IssueKind::Truncated));
    assert!(kinds.contains(&IssueKind::UnknownSchema {
        found: 77,
        expected: 2
    }));
    assert_eq!(discovery.quarantined.len(), 3);
    assert!(records.join("0000000000000001.rec").exists());
    assert!(!records.join("0000000000000002.rec").exists());
}

#[test]
fn a_session_without_an_authoritative_lock_is_reported_but_not_quarantined() {
    let (_temp, root) = root();
    let session = root.create_session().unwrap();
    session
        .publish_record(&record(1, None, "cannot prove orphan"))
        .unwrap();
    let dir = session.namespace().to_path_buf();
    drop(session);
    fs::remove_file(dir.join("lock")).unwrap();

    let discovery = root.discover().unwrap();
    assert!(discovery.sessions.is_empty());
    assert!(kinds(&discovery).contains(&IssueKind::MissingLock));
    assert!(discovery.quarantined.is_empty());
    assert!(dir.exists(), "without a lock the data is left alone");
}

#[test]
fn the_real_record_temp_shape_is_reported_and_quarantined() {
    let (_temp, root) = root();
    let session = root.create_session().unwrap();
    session.publish_record(&record(1, None, "valid")).unwrap();
    let id = session.id().clone();
    let dir = session.namespace().to_path_buf();
    drop(session);

    let records = dir.join("records");
    let temp_name = format!(
        ".0000000000000002.rec.tmp-{}-123456789-7",
        std::process::id()
    );
    fs::write(records.join(&temp_name), b"partial record").unwrap();

    let discovery = root.discover().unwrap();
    let orphan = session_by_id(&discovery, &id);
    assert_eq!(orphan.records.len(), 1);
    assert_eq!(orphan.records[0].text, "valid");
    assert!(kinds(&discovery).contains(&IssueKind::TemporaryLeftover));
    assert_eq!(discovery.quarantined.len(), 1);
    assert!(!records.join(&temp_name).exists());
    assert!(records.join("0000000000000001.rec").exists());
}

#[test]
fn malformed_names_and_symlinks_are_reported_and_not_followed() {
    let (temp, root) = root();
    let root_path = root.path().to_path_buf();

    let malformed = root_path.join("bad name");
    fs::create_dir(&malformed).unwrap();
    fs::write(malformed.join("keep"), b"untouched").unwrap();

    let regular = root_path.join("s-not-a-directory");
    fs::write(&regular, b"do not touch").unwrap();

    let outside = temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret"), b"secret").unwrap();
    let link = root_path.join("s-symlink-session");
    std::os::unix::fs::symlink(&outside, &link).unwrap();

    let discovery = root.discover().unwrap();
    assert!(discovery.sessions.is_empty());
    let kinds = kinds(&discovery);
    assert!(kinds.contains(&IssueKind::MalformedName));
    assert!(kinds.contains(&IssueKind::UnexpectedEntry));
    assert!(kinds.contains(&IssueKind::UnsafeEntry));
    assert!(discovery.quarantined.is_empty());
    assert!(malformed.join("keep").exists());
    assert_eq!(fs::read(&regular).unwrap(), b"do not touch");
    assert_eq!(fs::read(outside.join("secret")).unwrap(), b"secret");
    assert!(link.exists());
}

#[test]
fn published_records_leave_no_temp_files() {
    let (_temp, root) = root();
    let a = root.create_session().unwrap();
    let b = root.create_session().unwrap();
    assert_ne!(a.id(), b.id());
    for generation in 0..3 {
        let mut record = record(1, Some("/tmp/a"), "same path");
        record.generation = generation;
        a.publish_record(&record).unwrap();
    }
    let names: Vec<String> = fs::read_dir(a.namespace().join("records"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["0000000000000001.rec".to_string()]);
    let session_names: Vec<String> = fs::read_dir(a.namespace())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(session_names.contains(&"lock".to_string()));
    assert!(session_names.contains(&"manifest".to_string()));
    assert!(session_names.contains(&"records".to_string()));
    assert!(a.read_record(BufferId::new(1)).unwrap().is_some());
    assert!(b.records().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn unix_directory_and_file_modes_are_private() {
    use std::os::unix::fs::PermissionsExt;

    let (_temp, root) = root();
    assert_eq!(
        fs::metadata(root.path()).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(root.path().join(".quarantine"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    let session = root.create_session().unwrap();
    session
        .publish_record(&record(1, Some("/tmp/a"), "a"))
        .unwrap();
    for dir in [
        session.namespace().to_path_buf(),
        session.namespace().join("records"),
    ] {
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700,
            "{dir:?}"
        );
    }
    for file in [
        session.namespace().join("manifest"),
        session.namespace().join("lock"),
        session
            .namespace()
            .join("records")
            .join("0000000000000001.rec"),
    ] {
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600,
            "{file:?}"
        );
    }
}

/// Child side of the cross-process test. With no environment variable this is
/// an ordinary no-op test, so a normal suite run cannot recurse into a child.
#[test]
fn child_process_holds_a_live_session_for_parent() {
    let Ok(root_path) = std::env::var(CHILD_ROOT_ENV) else {
        return;
    };
    let root = Root::open(root_path).unwrap();
    let session = root.create_session().unwrap();
    session
        .publish_record(&record(1, Some("/tmp/child"), "child unsaved"))
        .unwrap();
    println!("{CHILD_READY} {}", session.id());
    std::io::stdout().flush().unwrap();

    let mut command = String::new();
    std::io::stdin().read_line(&mut command).unwrap();
    if command.trim() == "exit" {
        // Abnormal exit with the Session still alive: the OS releases the lock,
        // no Drop code runs, and the namespace stays on disk.
        std::process::exit(23);
    }
    drop(session);
}

#[test]
fn a_child_process_session_is_excluded_then_recovered_after_abnormal_exit() {
    let (_temp, root) = root();
    let exe = std::env::current_exe().expect("test binary path");
    let mut command = Command::new(exe);
    command
        .arg("--exact")
        .arg("child_process_holds_a_live_session_for_parent")
        .arg("--nocapture")
        .arg("--test-threads=1")
        .env(CHILD_ROOT_ENV, root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut guard = ChildGuard::new(command.spawn().expect("spawn child test"));
    let stdout = guard.child().stdout.take().expect("child stdout");
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else {
                break;
            };
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + CHILD_TIMEOUT;
    let mut seen = Vec::new();
    let session_id = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(line) => {
                let marker = format!("{CHILD_READY} ");
                if let Some(at) = line.find(&marker) {
                    let id = &line[at + marker.len()..];
                    break SessionId::parse(id.trim()).expect("child session id");
                }
                seen.push(line);
            }
            Err(_) => panic!("child did not announce a session; saw {seen:?}"),
        }
    };

    let discovery = root.discover().unwrap();
    assert!(
        discovery
            .sessions
            .iter()
            .all(|session| session.id != session_id),
        "the child's live session was treated as an orphan"
    );
    assert!(discovery.issues.is_empty(), "{:?}", discovery.issues);
    assert!(discovery.quarantined.is_empty());

    {
        let stdin = guard.child().stdin.as_mut().expect("child stdin");
        stdin.write_all(b"exit\n").unwrap();
        stdin.flush().unwrap();
    }
    let mut child = guard.take();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(23), "child exited abnormally");
    reader.join().unwrap();

    let discovery = root.discover().unwrap();
    let orphan = session_by_id(&discovery, &session_id);
    assert_eq!(orphan.records.len(), 1);
    assert_eq!(orphan.records[0].text, "child unsaved");
}

#[test]
fn v2_operations_do_not_delete_legacy_v1_data() {
    let temp = tempfile::tempdir().unwrap();
    let legacy_dir = temp.path().join("legacy/recovery");
    let legacy_record = vibe::recovery::Record {
        path: Some(PathBuf::from("/tmp/legacy")),
        text: "legacy unsaved text".to_string(),
        line: 1,
        col: 2,
        mtime: Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
        file_len: 12,
        too_large: false,
    };
    vibe::recovery::write(&legacy_dir, std::slice::from_ref(&legacy_record)).unwrap();
    let legacy_bytes = fs::read(legacy_dir.join("recovery")).unwrap();

    let root = Root::open(temp.path().join("recovery-v2")).unwrap();
    let mut session = root.create_session().unwrap();
    session
        .publish_record(&record(1, Some("/tmp/new"), "new"))
        .unwrap();
    session.shutdown();
    let discovery = root.discover().unwrap();
    assert!(discovery.sessions.is_empty());

    assert_eq!(fs::read(legacy_dir.join("recovery")).unwrap(), legacy_bytes);
    assert_eq!(vibe::recovery::read(&legacy_dir), vec![legacy_record]);
}

#[test]
fn manifest_fields_are_self_describing() {
    let (_temp, root) = root();
    let mut session = root.create_session().unwrap();
    let manifest: &Manifest = session.manifest();
    assert_eq!(manifest.session, *session.id());
    assert_eq!(manifest.process_id, std::process::id());
    assert!(manifest.heartbeat >= manifest.created);
    session.shutdown();
}

#[test]
fn discovery_paths_are_within_the_root() {
    let (_temp, root) = root();
    let session = root.create_session().unwrap();
    session.publish_record(&record(1, None, "x")).unwrap();
    let id = session.id().clone();
    drop(session);
    let discovery = root.discover().unwrap();
    let orphan = session_by_id(&discovery, &id);
    assert!(orphan.path.starts_with(root.path()));
    for issue in &discovery.issues {
        assert!(issue.path.starts_with(root.path()) || issue.path == root.path());
    }
}
