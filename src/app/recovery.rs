//! Crash recovery, from the application's side.
//!
//! The storage format lives in [`crate::recovery::v2`]. This module owns the
//! policy:
//!
//! * one locked session per App, created lazily only when persistence is on;
//! * one bounded worker that publishes per-buffer records with latest-wins
//!   coalescing, so the UI thread only takes an O(1) document snapshot;
//! * orphan adoption that publishes replacement records into the live session
//!   before consuming the old namespace;
//! * a clean shutdown that drains and joins the worker before removing only
//!   this App's session.
//!
//! Dropping or crashing an App deliberately leaves the session namespace. The
//! event-loop error path is treated the same way: it saves recents/session but
//! never claims a clean recovery shutdown.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use tracing::{debug, warn as log_warn};

use super::{App, Job};
use crate::buffer::{Document, Snapshot};
use crate::filesystem::{self, Encoding, Eol};
use crate::indent;
use crate::recovery::v2::{self, BufferId, ConsumeOutcome, Record, Root, Session};
use crate::ui::Overlay;

/// How long the editor waits after a change before queueing a snapshot.
const SNAPSHOT_DELAY: Duration = Duration::from_millis(1_500);

/// Attempts per publish/remove request before reporting a visible failure.
const MAX_ATTEMPTS: usize = 3;

/// The worker wake channel carries tokens only; full texts live in the latest
/// map, one per buffer, never in the channel.
const WAKE_CAPACITY: usize = 1;

/// A recovery worker failure, delivered through the existing `Job` channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryEvent {
    PublishFailed {
        buffer: usize,
        generation: u64,
        attempts: usize,
        message: String,
    },
    RemoveFailed {
        buffer: usize,
        generation: u64,
        attempts: usize,
        message: String,
    },
}

/// Per-App recovery state. Empty in headless/test runs without persistence.
#[derive(Default)]
pub(crate) struct RecoveryState {
    root: Option<Root>,
    session: Option<Arc<Mutex<Session>>>,
    worker: Option<Worker>,
    latest: Arc<Mutex<Latest>>,
    states: HashMap<usize, BufferState>,
    next_seq: u64,
    snapshot_at: Option<Instant>,
    setup_error_reported: bool,
    last_failure: Option<String>,
}

impl RecoveryState {
    /// Open the v2 root and create exactly one locked session, then start the
    /// single writer. Idempotent while the session is alive.
    pub(crate) fn ensure(&mut self, data_dir: &Path, events: Sender<Job>) -> Result<(), String> {
        if self.session.is_some() && self.worker.is_some() {
            return Ok(());
        }
        let root = Root::open(data_dir.join("recovery-v2")).map_err(|e| e.to_string())?;
        let session = root.create_session().map_err(|e| e.to_string())?;
        let session = Arc::new(Mutex::new(session));
        let store: Arc<dyn RecordStore> = Arc::new(SessionStore {
            session: Arc::clone(&session),
        });
        let latest = Arc::clone(&self.latest);
        let (wake, wake_rx) = mpsc::sync_channel(WAKE_CAPACITY);
        let join = thread::Builder::new()
            .name("vibe-recovery".to_string())
            .spawn(move || worker_loop(wake_rx, latest, store, events))
            .map_err(|e| format!("could not start the recovery worker: {e}"))?;
        self.root = Some(root);
        self.session = Some(session);
        self.worker = Some(Worker {
            wake,
            join: Some(join),
        });
        self.setup_error_reported = false;
        self.snapshot_at = Some(Instant::now());
        Ok(())
    }

    fn enqueue(&mut self, buffer: usize, generation: u64, kind: RequestKind) {
        let Some(worker) = &self.worker else {
            self.last_failure = Some("recovery worker is not running".to_string());
            return;
        };
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        {
            let mut latest = lock(&self.latest);
            latest.insert(
                buffer,
                PendingRequest {
                    buffer,
                    seq,
                    generation,
                    kind,
                },
            );
        }
        match worker.wake.try_send(WorkerCommand::Wake) {
            // A full channel means a wake is already pending and the worker
            // will drain the latest map.
            Ok(()) | Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Disconnected(_)) => {
                self.last_failure = Some("recovery worker is not accepting work".to_string());
            }
        }
    }

    fn enqueue_publish(&mut self, buffer: usize, generation: u64, job: PublishJob) {
        self.enqueue(buffer, generation, RequestKind::Publish(Box::new(job)));
    }

    fn enqueue_remove(&mut self, buffer: usize, generation: u64) {
        self.enqueue(buffer, generation, RequestKind::Remove);
    }

    /// Take a worker failure that could not be delivered through a Job.
    fn take_failure(&mut self) -> Option<String> {
        self.last_failure.take()
    }

    /// Wait for the worker to drain everything currently queued.
    pub(crate) fn flush(&mut self) -> Result<WorkerSummary, String> {
        let Some(worker) = &self.worker else {
            return Ok(WorkerSummary::default());
        };
        let (tx, rx) = mpsc::channel();
        worker
            .wake
            .send(WorkerCommand::Flush(tx))
            .map_err(|_| "recovery worker stopped before flush".to_string())?;
        rx.recv()
            .map_err(|_| "recovery worker did not acknowledge flush".to_string())
    }

    /// Stop the worker, then remove the live namespace only for a clean exit.
    ///
    /// Forced exits stop and join the worker (so no detached thread survives)
    /// but leave the namespace for the next start. A worker publish failure is
    /// reported; a clean shutdown still removes the namespace because the user
    /// explicitly saved or discarded everything.
    pub(crate) fn shutdown(&mut self, clean: bool) -> Result<(), String> {
        let summary = self.stop_worker(true)?;
        let mut problems = summary.failures;
        if let Some(failure) = self.last_failure.take() {
            problems.push(failure);
        }
        if clean {
            if let Some(session) = self.session.take() {
                let mutex = Arc::try_unwrap(session)
                    .map_err(|_| "recovery session still shared at shutdown".to_string())?;
                let mut session = mutex
                    .into_inner()
                    .map_err(|_| "recovery session lock was poisoned".to_string())?;
                let report = session.shutdown();
                if !report.is_clean() {
                    problems.push(format!(
                        "session namespace removal failed: {}",
                        describe_cleanup(&report.failures)
                    ));
                }
            }
        } else {
            // Dropping the Arc releases the OS lock. The namespace stays.
            self.session.take();
        }
        self.root = None;
        self.states.clear();
        self.snapshot_at = None;
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }

    fn stop_worker(&mut self, drain: bool) -> Result<WorkerSummary, String> {
        let Some(mut worker) = self.worker.take() else {
            return Ok(WorkerSummary::default());
        };
        let (tx, rx) = mpsc::channel();
        let sent = worker
            .wake
            .send(WorkerCommand::Stop { drain, ack: tx })
            .is_ok();
        let summary = if sent {
            rx.recv()
                .map_err(|_| "recovery worker did not acknowledge stop".to_string())?
        } else {
            WorkerSummary::default()
        };
        if let Some(join) = worker.join.take() {
            let _ = join.join();
        }
        Ok(summary)
    }
}

impl Drop for RecoveryState {
    fn drop(&mut self) {
        // A dropped App is a crash-like exit: join the worker, release the
        // lock, leave the records alone.
        let _ = self.stop_worker(true);
        self.session.take();
    }
}

#[derive(Debug, Clone, Copy)]
struct BufferState {
    fingerprint: u64,
    generation: u64,
    dirty: bool,
}

#[derive(Debug, Default)]
pub(crate) struct WorkerSummary {
    pub(crate) failures: Vec<String>,
}

impl WorkerSummary {
    pub(crate) fn is_clean(&self) -> bool {
        self.failures.is_empty()
    }
}

struct Worker {
    wake: SyncSender<WorkerCommand>,
    join: Option<JoinHandle<()>>,
}

enum WorkerCommand {
    Wake,
    Flush(Sender<WorkerSummary>),
    Stop {
        drain: bool,
        ack: Sender<WorkerSummary>,
    },
}

struct PendingRequest {
    buffer: usize,
    seq: u64,
    generation: u64,
    kind: RequestKind,
}

enum RequestKind {
    Publish(Box<PublishJob>),
    Remove,
}

#[derive(Default)]
struct Latest {
    entries: BTreeMap<usize, PendingRequest>,
    latest_seq: HashMap<usize, u64>,
}

impl Latest {
    fn insert(&mut self, buffer: usize, request: PendingRequest) {
        self.latest_seq.insert(buffer, request.seq);
        self.entries.insert(buffer, request);
    }

    fn pop_first(&mut self) -> Option<PendingRequest> {
        let buffer = *self.entries.keys().next()?;
        self.entries.remove(&buffer)
    }

    fn is_current(&self, buffer: usize, seq: u64) -> bool {
        self.latest_seq.get(&buffer).copied() == Some(seq)
    }

    fn finish(&mut self, buffer: usize, seq: u64) {
        if self.is_current(buffer, seq) {
            self.latest_seq.remove(&buffer);
        }
    }
}

/// The text is frozen on the UI thread but expanded in the worker.
enum DocText {
    Frozen(Snapshot),
    Owned(String),
}

impl DocText {
    fn into_string(self) -> String {
        match self {
            Self::Frozen(snapshot) => snapshot.to_string_lossy(),
            Self::Owned(text) => text,
        }
    }
}

struct PublishJob {
    buffer: BufferId,
    generation: u64,
    text: DocText,
    path: Option<PathBuf>,
    dirty: bool,
    line: usize,
    col: usize,
    disk_mtime: Option<std::time::SystemTime>,
    disk_len: u64,
    encoding: Encoding,
    eol: Eol,
    bom: bool,
}

impl PublishJob {
    fn from_document(doc: &Document, generation: u64) -> Self {
        let text = match doc.snapshot() {
            Some(snapshot) => DocText::Frozen(snapshot),
            None => DocText::Owned(doc.text()),
        };
        let (line, col) = doc.cursor_line_col();
        Self {
            buffer: BufferId::new(doc.id() as u64),
            generation,
            text,
            path: doc.path().map(Path::to_path_buf),
            dirty: doc.is_modified(),
            line,
            col,
            disk_mtime: doc.disk_mtime(),
            disk_len: doc.disk_len().unwrap_or(0),
            encoding: doc.encoding(),
            eol: doc.eol(),
            bom: doc.bom(),
        }
    }

    fn into_record(self) -> Record {
        Record {
            buffer: self.buffer,
            generation: self.generation,
            path: self.path,
            dirty: self.dirty,
            line: self.line,
            col: self.col,
            disk_mtime: self.disk_mtime,
            disk_len: self.disk_len,
            encoding: self.encoding,
            eol: self.eol,
            bom: self.bom,
            text: self.text.into_string(),
        }
    }
}

/// The narrow surface the worker needs. Tests can wrap the real session to
/// inject deterministic failures without touching the production path.
trait RecordStore: Send + Sync {
    fn publish(&self, record: &Record) -> io::Result<()>;
    fn remove(&self, buffer: BufferId) -> io::Result<()>;
}

struct SessionStore {
    session: Arc<Mutex<Session>>,
}

impl RecordStore for SessionStore {
    fn publish(&self, record: &Record) -> io::Result<()> {
        let session = self
            .session
            .lock()
            .map_err(|_| io::Error::other("recovery session lock was poisoned"))?;
        session.publish_record(record)
    }

    fn remove(&self, buffer: BufferId) -> io::Result<()> {
        let session = self
            .session
            .lock()
            .map_err(|_| io::Error::other("recovery session lock was poisoned"))?;
        session.remove_record(buffer)
    }
}

fn worker_loop(
    rx: Receiver<WorkerCommand>,
    latest: Arc<Mutex<Latest>>,
    store: Arc<dyn RecordStore>,
    events: Sender<Job>,
) {
    loop {
        match rx.recv() {
            Ok(WorkerCommand::Wake) => {
                drain(&latest, store.as_ref(), &events);
            }
            Ok(WorkerCommand::Flush(ack)) => {
                let summary = drain(&latest, store.as_ref(), &events);
                let _ = ack.send(summary);
            }
            Ok(WorkerCommand::Stop {
                drain: drain_now,
                ack,
            }) => {
                let summary = if drain_now {
                    drain(&latest, store.as_ref(), &events)
                } else {
                    WorkerSummary::default()
                };
                let _ = ack.send(summary);
                break;
            }
            Err(_) => break,
        }
    }
}

fn drain(
    latest: &Arc<Mutex<Latest>>,
    store: &dyn RecordStore,
    events: &Sender<Job>,
) -> WorkerSummary {
    let mut summary = WorkerSummary::default();
    loop {
        let request = {
            let mut latest = lock(latest);
            latest.pop_first()
        };
        let Some(request) = request else {
            break;
        };
        let PendingRequest {
            buffer,
            seq,
            generation,
            kind,
        } = request;
        if !lock(latest).is_current(buffer, seq) {
            // A newer request for this buffer is already waiting.
            continue;
        }
        let result = match kind {
            RequestKind::Publish(job) => publish_with_retry(store, *job),
            RequestKind::Remove => remove_with_retry(store, buffer),
        };
        {
            let mut latest = lock(latest);
            latest.finish(buffer, seq);
        }
        match result {
            Ok(()) => {}
            Err(error) => {
                summary.failures.push(format!(
                    "buffer {buffer} after {} attempts: {}",
                    error.attempts, error.message
                ));
                let event = match error.kind {
                    FailureKind::Publish => RecoveryEvent::PublishFailed {
                        buffer,
                        generation,
                        attempts: error.attempts,
                        message: error.message,
                    },
                    FailureKind::Remove => RecoveryEvent::RemoveFailed {
                        buffer,
                        generation,
                        attempts: error.attempts,
                        message: error.message,
                    },
                };
                let _ = events.send(Job::Recovery(event));
            }
        }
    }
    summary
}

fn publish_with_retry(store: &dyn RecordStore, job: PublishJob) -> Result<(), Failure> {
    let record = job.into_record();
    let mut last = String::new();
    for _ in 1..=MAX_ATTEMPTS {
        match store.publish(&record) {
            Ok(()) => return Ok(()),
            Err(error) => last = error.to_string(),
        }
    }
    Err(Failure {
        kind: FailureKind::Publish,
        attempts: MAX_ATTEMPTS,
        message: last,
    })
}

fn remove_with_retry(store: &dyn RecordStore, buffer: usize) -> Result<(), Failure> {
    let mut last = String::new();
    for _ in 1..=MAX_ATTEMPTS {
        match store.remove(BufferId::new(buffer as u64)) {
            Ok(()) => return Ok(()),
            Err(error) => last = error.to_string(),
        }
    }
    Err(Failure {
        kind: FailureKind::Remove,
        attempts: MAX_ATTEMPTS,
        message: last,
    })
}

enum FailureKind {
    Publish,
    Remove,
}

struct Failure {
    kind: FailureKind,
    attempts: usize,
    message: String,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn fingerprint(doc: &Document) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    doc.id().hash(&mut hasher);
    doc.revision().hash(&mut hasher);
    doc.is_modified().hash(&mut hasher);
    doc.path().hash(&mut hasher);
    doc.cursor_line_col().hash(&mut hasher);
    doc.disk_mtime().hash(&mut hasher);
    doc.disk_len().hash(&mut hasher);
    u8::from(matches!(doc.encoding(), Encoding::Utf16Le)).hash(&mut hasher);
    u8::from(matches!(doc.encoding(), Encoding::Utf16Be)).hash(&mut hasher);
    match doc.eol() {
        Eol::Lf => 0u8,
        Eol::CrLf => 1,
        Eol::Cr => 2,
    }
    .hash(&mut hasher);
    doc.bom().hash(&mut hasher);
    hasher.finish()
}

impl App {
    /// True when this session may read and write the user's state.
    ///
    /// Integration tests run with no data directory at all, so they cannot
    /// recover a previous run's buffers or overwrite the real profile.
    pub fn persistence_on(&self) -> bool {
        self.persist && !self.data_dir.as_os_str().is_empty()
    }

    fn ensure_recovery_session(&mut self) -> bool {
        if !self.persistence_on() || !self.config.files.recover_unsaved {
            return false;
        }
        let data_dir = self.data_dir.clone();
        let events = self.tx.clone();
        match self.recovery.ensure(&data_dir, events) {
            Ok(()) => true,
            Err(error) => {
                if !self.recovery.setup_error_reported {
                    self.error(format!("Recovery is unavailable: {error}"));
                    self.recovery.setup_error_reported = true;
                }
                log_warn!("recovery unavailable: {error}");
                false
            }
        }
    }

    /// Queue every changed buffer and every clean/closed removal.
    fn queue_recovery_changes(&mut self) -> bool {
        let mut publishes = Vec::new();
        let mut removes = Vec::new();
        let mut queued = false;

        for doc in &self.buffers {
            let id = doc.id();
            let print = fingerprint(doc);
            let state = self.recovery.states.get(&id).copied();
            if doc.is_modified() {
                if state.is_none_or(|state| state.fingerprint != print) {
                    let generation = state
                        .map(|state| state.generation.saturating_add(1))
                        .unwrap_or(1);
                    publishes.push((id, generation, PublishJob::from_document(doc, generation)));
                    self.recovery.states.insert(
                        id,
                        BufferState {
                            fingerprint: print,
                            generation,
                            dirty: true,
                        },
                    );
                    queued = true;
                }
            } else if state.is_some_and(|state| state.dirty) {
                let generation = state.unwrap().generation.saturating_add(1);
                removes.push((id, generation));
                self.recovery.states.insert(
                    id,
                    BufferState {
                        fingerprint: print,
                        generation,
                        dirty: false,
                    },
                );
                queued = true;
            }
        }

        let live: HashSet<usize> = self.buffers.iter().map(Document::id).collect();
        let gone: Vec<usize> = self
            .recovery
            .states
            .keys()
            .copied()
            .filter(|id| !live.contains(id))
            .collect();
        for id in gone {
            if let Some(state) = self.recovery.states.remove(&id) {
                removes.push((id, state.generation.saturating_add(1)));
                queued = true;
            }
        }

        for (id, generation, job) in publishes {
            self.recovery.enqueue_publish(id, generation, job);
        }
        for (id, generation) in removes {
            self.recovery.enqueue_remove(id, generation);
        }
        self.surface_recovery_failure();
        queued
    }

    fn surface_recovery_failure(&mut self) {
        if let Some(failure) = self.recovery.take_failure() {
            self.error(format!("Recovery worker failure: {failure}"));
        }
    }

    /// Write the recovery records if anything changed, respecting the debounce.
    ///
    /// Called from the event loop, which runs at least every 200 ms.
    pub fn maybe_snapshot(&mut self) {
        if !self.config.files.recover_unsaved || !self.persistence_on() {
            return;
        }
        if !self.ensure_recovery_session() {
            return;
        }
        let now = Instant::now();
        if self
            .recovery
            .snapshot_at
            .is_some_and(|at| now.duration_since(at) < SNAPSHOT_DELAY)
        {
            return;
        }
        if self.queue_recovery_changes() {
            self.recovery.snapshot_at = Some(now);
        }
    }

    /// Queue every change and wait for the worker to finish, for tests and
    /// explicit checkpoints. This is not the production event-loop path.
    pub fn snapshot_now(&mut self) {
        if !self.config.files.recover_unsaved || !self.persistence_on() {
            return;
        }
        if !self.ensure_recovery_session() {
            return;
        }
        self.queue_recovery_changes();
        match self.recovery.flush() {
            Ok(summary) => {
                if !summary.is_clean() {
                    log_warn!(
                        "recovery flush reported {} failure(s)",
                        summary.failures.len()
                    );
                }
            }
            Err(error) => self.error(format!("Recovery flush failed: {error}")),
        }
        self.poll_jobs();
    }

    /// Bring back whatever previous sessions left unsaved.
    ///
    /// Runs once, at startup, after the session buffers have been opened or
    /// restored. Active sessions are excluded by the v2 lock.
    pub fn recover_unsaved(&mut self) {
        if !self.config.files.recover_unsaved || !self.persistence_on() {
            return;
        }
        if !self.ensure_recovery_session() {
            return;
        }
        let Some(root) = self.recovery.root.clone() else {
            return;
        };
        let discovery = match root.discover() {
            Ok(discovery) => discovery,
            Err(error) => {
                self.error(format!("Recovery discovery failed: {error}"));
                return;
            }
        };
        for issue in &discovery.issues {
            log_warn!(
                "recovery issue ({:?}) at {}: {}",
                issue.kind,
                issue.path.display(),
                issue.detail
            );
        }
        if !discovery.issues.is_empty() {
            self.warn(format!(
                "Recovery found {} damaged or incomplete item(s)",
                discovery.issues.len()
            ));
        }
        if !discovery.quarantined.is_empty() {
            self.warn(format!(
                "Recovery quarantined {} invalid item(s)",
                discovery.quarantined.len()
            ));
        }

        let mut sessions = discovery.sessions;
        // Newest first: when two sessions hold the same path, the latest text
        // is presented and the older one is left intact with a warning.
        sessions.sort_by_key(|session| std::cmp::Reverse(session.manifest.created));

        // The recovery centre: when the user asked to be shown what was found,
        // nothing is adopted until they choose. Otherwise the behaviour is the
        // automatic one this editor has always had.
        if self.config.files.recover_prompt
            && sessions.iter().any(|s| s.records.iter().any(|r| r.dirty))
        {
            self.open_recovery_centre(sessions);
            return;
        }

        self.adopt_recovery(sessions, None);
    }

    /// Show what a crash left behind instead of adopting it.
    fn open_recovery_centre(&mut self, sessions: Vec<v2::OrphanSession>) {
        let now = SystemTime::now();
        let mut entries = Vec::new();
        for (session_index, session) in sessions.iter().enumerate() {
            let age = now
                .duration_since(session.manifest.created)
                .unwrap_or_default();
            for (record_index, record) in session.records.iter().enumerate() {
                if !record.dirty {
                    continue;
                }
                let preview = record
                    .text
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .map(|line| line.trim().chars().take(60).collect::<String>())
                    .unwrap_or_default();
                entries.push(crate::ui::RecoveryEntry {
                    session: session_index,
                    record: record_index,
                    path: record.path.clone(),
                    age,
                    bytes: record.text.len(),
                    marked: false,
                    preview,
                });
            }
        }
        if entries.is_empty() {
            return;
        }
        self.recovery_orphans = sessions;
        self.ui.overlay = Overlay::Recovery(crate::ui::RecoveryState {
            entries,
            selected: 0,
            scroll: 0,
        });
    }

    /// Open the recovery centre from the palette.
    ///
    /// Only meaningful while startup discoveries are still waiting: once they
    /// are restored or postponed, there is nothing left to choose.
    pub(crate) fn open_recovery_panel(&mut self) {
        if self.recovery_orphans.is_empty() {
            self.info("No recovered work is waiting");
            return;
        }
        let sessions = std::mem::take(&mut self.recovery_orphans);
        self.open_recovery_centre(sessions);
    }

    /// Restore the marked records, leaving everything else on disk.
    pub(crate) fn restore_recovery(&mut self, chosen: &std::collections::BTreeSet<(usize, usize)>) {
        let sessions = std::mem::take(&mut self.recovery_orphans);
        if sessions.is_empty() || chosen.is_empty() {
            return;
        }
        self.adopt_recovery(sessions, Some(chosen));
    }

    /// Leave the recovery centre without restoring anything.
    ///
    /// The sessions stay where they are and are offered again next start. This
    /// is the only exit from the panel, which is deliberate: there is no key
    /// here that deletes somebody's unsaved work.
    pub(crate) fn postpone_recovery(&mut self) {
        let pending = std::mem::take(&mut self.recovery_orphans);
        self.ui.overlay = Overlay::None;
        if !pending.is_empty() {
            self.info(format!(
                "{} recovered buffer(s) left for next start",
                pending.iter().map(|s| s.records.len()).sum::<usize>()
            ));
        }
    }

    /// Adopt recovered records, optionally only the ones the user marked.
    ///
    /// `selected` is a set of `(session index, record index)` into `sessions`.
    /// A session with nothing selected is left on disk untouched, so a postponed
    /// decision survives to the next start.
    fn adopt_recovery(
        &mut self,
        sessions: Vec<v2::OrphanSession>,
        selected: Option<&std::collections::BTreeSet<(usize, usize)>>,
    ) {
        let mut recovered = 0usize;
        let mut conflicts = 0usize;
        let mut first: Option<usize> = None;
        let mut adopted: HashMap<PathBuf, usize> = HashMap::new();

        let Some(root) = self.recovery.root.clone() else {
            return;
        };
        for (session_index, orphan) in sessions.into_iter().enumerate() {
            let mut leave_orphan = false;
            let mut adopted_any = false;
            let mut chosen_here = false;
            for (record_index, record) in orphan.records.into_iter().enumerate() {
                if !record.dirty {
                    continue;
                }
                if selected.is_some_and(|set| !set.contains(&(session_index, record_index))) {
                    // Not chosen: leave the session on disk. It is not consumed
                    // below because `adopted_any` stays false for it.
                    continue;
                }
                if let Some(path) = record.path.clone() {
                    if let Some(existing_id) = adopted.get(&path) {
                        let same = self
                            .buffers
                            .iter()
                            .find(|doc| doc.id() == *existing_id)
                            .is_some_and(|doc| doc.text() == record.text);
                        if same {
                            continue;
                        }
                        conflicts += 1;
                        leave_orphan = true;
                        self.warn(format!(
                            "Recovery for {} conflicts with another recovered session; left intact",
                            path.display()
                        ));
                        continue;
                    }
                }

                chosen_here = true;
                let (idx, changed) = self.apply_recovered(record);
                match self.publish_adopted(idx) {
                    Ok(Some(path)) => {
                        adopted.insert(path, self.buffers[idx].id());
                    }
                    Ok(None) => {}
                    Err(error) => {
                        leave_orphan = true;
                        self.error(format!("Recovery could not publish a replacement: {error}"));
                        // Leave the remaining records in the old namespace
                        // rather than risk replacing an in-memory record that
                        // was never made durable.
                        break;
                    }
                }
                if changed {
                    conflicts += 1;
                }
                first.get_or_insert(idx);
                adopted_any = true;
                recovered += 1;
            }

            if leave_orphan {
                continue;
            }
            // A session the user did not choose is not ours to consume: it has
            // to survive to the next start, which is the whole point of
            // postponing. An empty session is still cleaned up, as before.
            if selected.is_some() && !chosen_here {
                continue;
            }
            match root.consume_orphan(&orphan.id, orphan.manifest.created) {
                Ok(ConsumeOutcome::Consumed) | Ok(ConsumeOutcome::Vanished) => {}
                Ok(ConsumeOutcome::Busy) => {
                    self.warn("A recovery session became active again; left intact");
                }
                Err(error) => {
                    self.warn(format!("A recovery session could not be consumed: {error}"));
                }
            }
            if !adopted_any {
                debug!("consumed empty recovery session {}", orphan.id);
            }
        }

        if let Some(index) = first {
            self.focus_buffer(index);
        }
        self.ensure_panes();

        if recovered > 0 {
            self.warn(format!(
                "Recovered {recovered} unsaved buffer{} — save or close {}",
                if recovered == 1 { "" } else { "s" },
                if recovered == 1 { "it" } else { "them" }
            ));
        }
        if conflicts > 0 {
            self.warn(format!(
                "{conflicts} recovered buffer{} changed on disk; saving will ask before overwriting",
                if conflicts == 1 { "" } else { "s" }
            ));
        }
    }

    /// Put one recovered record back into the buffer list, preserving format
    /// and establishing the record's original disk baseline.
    fn apply_recovered(&mut self, record: Record) -> (usize, bool) {
        let path = record.path.clone();
        let changed = path.as_ref().is_some_and(|path| {
            filesystem::changed_on_disk(path, record.disk_mtime, Some(record.disk_len))
        });
        let mut doc = Document::from_text(&record.text, path.clone());
        doc.set_indent_style(indent::detect(&record.text, self.indent_options()));
        doc.set_eol(record.eol);
        doc.set_encoding(record.encoding, record.bom);
        doc.invalidate_save_point();
        doc.set_disk_meta(record.disk_mtime, path.as_ref().map(|_| record.disk_len));
        doc.set_externally_modified(changed);
        doc.goto_line_col(record.line, record.col);

        let existing = path.as_ref().and_then(|path| {
            self.buffers
                .iter()
                .position(|buffer| buffer.path() == Some(path.as_path()))
        });
        match existing {
            Some(idx) => {
                let old = self.buffers[idx].id();
                self.syntax_cache.remove(&old);
                self.recovery_buffer_closed(old);
                self.buffers[idx] = doc;
                (idx, changed)
            }
            None => (self.adopt(doc), changed),
        }
    }

    /// Publish the adopted buffer into the live session before the old
    /// namespace is consumed. Returns the original path when one is tracked.
    fn publish_adopted(&mut self, idx: usize) -> Result<Option<PathBuf>, String> {
        let Some(session) = self.recovery.session.clone() else {
            return Ok(None);
        };
        let (id, print, generation, record) = {
            let doc = &self.buffers[idx];
            let id = doc.id();
            let generation = self
                .recovery
                .states
                .get(&id)
                .map(|state| state.generation.saturating_add(1))
                .unwrap_or(1);
            let print = fingerprint(doc);
            let record = PublishJob::from_document(doc, generation).into_record();
            (id, print, generation, record)
        };
        {
            let session = session
                .lock()
                .map_err(|_| "recovery session lock was poisoned".to_string())?;
            session.publish_record(&record).map_err(|e| e.to_string())?;
        }
        self.recovery.states.insert(
            id,
            BufferState {
                fingerprint: print,
                generation,
                dirty: true,
            },
        );
        Ok(self.buffers[idx].path().map(Path::to_path_buf))
    }

    /// Remove this buffer's record after a save or reload.
    pub(crate) fn recovery_buffer_clean(&mut self, id: usize) {
        let Some(idx) = self.buffers.iter().position(|doc| doc.id() == id) else {
            self.recovery_buffer_closed(id);
            return;
        };
        let print = fingerprint(&self.buffers[idx]);
        let Some(state) = self.recovery.states.get(&id).copied() else {
            return;
        };
        if !state.dirty {
            return;
        }
        let generation = state.generation.saturating_add(1);
        self.recovery.states.insert(
            id,
            BufferState {
                fingerprint: print,
                generation,
                dirty: false,
            },
        );
        self.recovery.enqueue_remove(id, generation);
        self.surface_recovery_failure();
    }

    /// Remove this buffer's record after its tab is closed.
    pub(crate) fn recovery_buffer_closed(&mut self, id: usize) {
        if let Some(state) = self.recovery.states.remove(&id) {
            self.recovery
                .enqueue_remove(id, state.generation.saturating_add(1));
            self.surface_recovery_failure();
        }
    }

    pub(crate) fn handle_recovery_event(&mut self, event: RecoveryEvent) {
        let (buffer, generation, message, publish) = match event {
            RecoveryEvent::PublishFailed {
                buffer,
                generation,
                attempts,
                message,
            } => (
                buffer,
                generation,
                format!("after {attempts} attempts: {message}"),
                true,
            ),
            RecoveryEvent::RemoveFailed {
                buffer,
                generation,
                attempts,
                message,
            } => (
                buffer,
                generation,
                format!("after {attempts} attempts: {message}"),
                false,
            ),
        };
        let current = self
            .recovery
            .states
            .get(&buffer)
            .map(|state| state.generation);
        if publish && current != Some(generation) {
            // A newer generation is queued; this failure is stale.
            return;
        }
        let name = self
            .buffers
            .iter()
            .find(|doc| doc.id() == buffer)
            .map(Document::display_name)
            .unwrap_or_else(|| format!("buffer {buffer}"));
        let text = if publish {
            format!("Recovery could not save {name} {message}; the previous copy was kept")
        } else {
            format!("Recovery could not remove the saved copy of {name} {message}")
        };
        self.error(text);
    }

    pub(crate) fn shutdown_recovery(&mut self, clean: bool) {
        if !clean
            && self.config.files.recover_unsaved
            && self.persistence_on()
            && self.ensure_recovery_session()
        {
            // A forced/aborted exit may land inside the debounce window. Queue
            // the current text before the worker is drained. A clean exit must
            // not do this: saved/discarded records have to stay discarded.
            self.queue_recovery_changes();
        }
        match self.recovery.shutdown(clean) {
            Ok(()) => {}
            Err(error) => {
                log_warn!("recovery shutdown reported: {error}");
                self.error(format!("Recovery shutdown reported: {error}"));
            }
        }
    }
}

fn describe_cleanup(failures: &[v2::CleanupFailure]) -> String {
    failures
        .iter()
        .map(|failure| format!("{}: {}", failure.path.display(), failure.error))
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn app(dir: &Path) -> App {
        let mut app = App::headless(dir.to_path_buf(), Config::default());
        app.persist = true;
        app.data_dir = dir.join("data");
        app
    }

    #[test]
    fn a_clean_buffer_produces_no_record() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path());
        app.recover_unsaved();
        assert!(!app.buffers[0].is_modified());
        app.snapshot_now();
        assert!(app.recovery.states.is_empty());
    }

    #[test]
    fn the_fingerprint_covers_cursor_and_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path());
        let clean = fingerprint(&app.buffers[0]);
        app.insert_text("x");
        let edited = fingerprint(&app.buffers[0]);
        assert_ne!(clean, edited);
        app.buffers[0].goto_line_col(0, 0);
        app.buffers[0].set_eol(Eol::CrLf);
        assert_ne!(edited, fingerprint(&app.buffers[0]));
    }

    struct FailingStore {
        inner: SessionStore,
        failures: AtomicUsize,
    }

    impl RecordStore for FailingStore {
        fn publish(&self, record: &Record) -> io::Result<()> {
            if self.failures.fetch_add(1, Ordering::SeqCst) < MAX_ATTEMPTS {
                return Err(io::Error::other("injected recovery publish failure"));
            }
            self.inner.publish(record)
        }

        fn remove(&self, buffer: BufferId) -> io::Result<()> {
            self.inner.remove(buffer)
        }
    }

    fn wait_summary(rx: Receiver<WorkerSummary>) -> WorkerSummary {
        rx.recv().expect("worker summary")
    }

    #[test]
    fn worker_retries_boundedly_and_keeps_the_previous_record() {
        let dir = tempfile::tempdir().unwrap();
        let root = Root::open(dir.path().join("recovery-v2")).unwrap();
        let session = root.create_session().unwrap();
        let session = Arc::new(Mutex::new(session));
        let store = Arc::new(FailingStore {
            inner: SessionStore {
                session: Arc::clone(&session),
            },
            failures: AtomicUsize::new(0),
        });
        let latest = Arc::new(Mutex::new(Latest::default()));
        let (wake, wake_rx) = mpsc::sync_channel(1);
        let (events, event_rx) = mpsc::channel();
        let join = thread::spawn({
            let latest = Arc::clone(&latest);
            let store: Arc<dyn RecordStore> = store.clone();
            move || worker_loop(wake_rx, latest, store, events)
        });

        let mut doc = Document::from_text("previous", None);
        doc.invalidate_save_point();
        let old = PublishJob::from_document(&doc, 1).into_record();
        SessionStore {
            session: Arc::clone(&session),
        }
        .publish(&old)
        .unwrap();

        let buffer = doc.id();
        doc.reset_contents("new text");
        doc.invalidate_save_point();
        let job = PublishJob::from_document(&doc, 2);
        {
            let mut latest = latest.lock().unwrap();
            latest.insert(
                buffer,
                PendingRequest {
                    buffer,
                    seq: 7,
                    generation: 2,
                    kind: RequestKind::Publish(Box::new(job)),
                },
            );
        }
        let (ack, ack_rx) = mpsc::channel();
        wake.send(WorkerCommand::Stop { drain: true, ack }).unwrap();
        let summary = wait_summary(ack_rx);
        join.join().unwrap();
        assert_eq!(summary.failures.len(), 1);
        assert!(summary.failures[0].contains("3 attempts"));

        let session = session.lock().unwrap();
        assert_eq!(
            session
                .read_record(BufferId::new(buffer as u64))
                .unwrap()
                .unwrap()
                .text,
            "previous"
        );
        // The failure event is visible to the App.
        let event = event_rx.try_recv().expect("failure event");
        assert!(matches!(
            event,
            Job::Recovery(RecoveryEvent::PublishFailed { attempts: 3, .. })
        ));
    }

    #[test]
    fn an_aborted_event_loop_queues_the_latest_text_before_keeping_the_namespace() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let mut app = app(dir.path());
        app.recover_unsaved();
        // Inside SNAPSHOT_DELAY: only the shutdown path can save this edit.
        app.insert_text("latest");
        app.recovery_abort = true;
        app.shutdown();

        let root = Root::open(data.join("recovery-v2")).unwrap();
        let sessions = root.discover().unwrap().sessions;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].records[0].text, "latest");
    }

    #[test]
    fn a_disconnected_worker_is_surfaced_and_keeps_the_previous_record() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let mut app = app(dir.path());
        app.recover_unsaved();
        app.insert_text("first");
        app.snapshot_now();
        app.recovery.stop_worker(false).unwrap();
        app.insert_text(" second");
        app.queue_recovery_changes();

        assert!(
            app.ui
                .messages
                .iter()
                .any(|message| message.text.contains("Recovery worker failure")),
            "the missing worker is visible in App messages"
        );
        drop(app);

        let root = Root::open(data.join("recovery-v2")).unwrap();
        let sessions = root.discover().unwrap().sessions;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].records[0].text, "first");
    }

    #[test]
    fn rapid_edits_publish_only_the_latest_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path());
        app.recover_unsaved();
        app.recovery.snapshot_at = Some(Instant::now() - SNAPSHOT_DELAY - Duration::from_millis(1));
        app.insert_text("one");
        app.maybe_snapshot();
        app.insert_text(" two");
        app.recovery.snapshot_at = Some(Instant::now());
        app.maybe_snapshot(); // still inside the debounce window
        app.snapshot_now();

        let id = app.buffers[0].id();
        let expected = app.buffers[0].text();
        let session = app.recovery.session.as_ref().unwrap().lock().unwrap();
        let record = session
            .read_record(BufferId::new(id as u64))
            .unwrap()
            .expect("published record");
        assert_eq!(record.text, expected);
        assert!(record.generation >= 2);
    }

    #[test]
    fn latest_map_keeps_only_the_newest_per_buffer() {
        let mut latest = Latest::default();
        latest.insert(
            1,
            PendingRequest {
                buffer: 1,
                seq: 1,
                generation: 1,
                kind: RequestKind::Remove,
            },
        );
        latest.insert(
            1,
            PendingRequest {
                buffer: 1,
                seq: 2,
                generation: 2,
                kind: RequestKind::Remove,
            },
        );
        assert_eq!(latest.entries.len(), 1);
        assert_eq!(latest.entries.get(&1).unwrap().seq, 2);
        assert!(latest.is_current(1, 2));
        assert!(!latest.is_current(1, 1));
    }
}
