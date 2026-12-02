//! File lifecycle: opening, saving, closing, recents and session restore.
//!
//! Save policy (see also [`crate::filesystem`]):
//!
//! * normalisations configured by the user (trim trailing whitespace, ensure a
//!   final newline) are applied **to the buffer** first, so the in-memory text
//!   and the file on disk never diverge and the change is undoable;
//! * a buffer is only marked clean after `filesystem::save` reports success;
//! * an external modification is detected before overwriting and confirmed with
//!   the user instead of silently clobbering another process's work.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tracing::{debug, info, warn};

use super::{App, BatchKind, Job, ASYNC_OPEN_THRESHOLD};
use crate::buffer::{Document, Snapshot};
use crate::commands::Command;
use crate::editing;
use crate::filesystem::{self, Encoding, Eol, LoadedFile, SaveOutcome};
use crate::indent;
use crate::indent::IndentStyle;
use crate::ui::{Confirm, ConfirmAction, Level, Overlay, PathPrompt};

/// How long an open may take before the loader panel appears.
///
/// A five-megabyte file opens in about ten milliseconds, and a panel that
/// flashes for a single frame is worse than no panel at all — it reads as a
/// glitch. The status bar still says "Opening …" straight away, so the delay
/// hides nothing; it only keeps the *panel* off the screen for work that is
/// over before it could be read.
pub const LOADER_DELAY: Duration = Duration::from_millis(120);

/// Concurrent file loads.
///
/// Opening files from the command line used to spawn one thread per path, so a
/// large session could start hundreds of readers at once. Loads now go through
/// one process-wide pool: the queue may hold many requests, but only this many
/// files are read concurrently.
const LOAD_WORKERS: usize = 4;

type LoadTask = (
    PathBuf,
    indent::Options,
    Arc<Loading>,
    mpsc::Sender<Job>,
    u64,
);

/// Queue for the process-wide loader pool, started on first use.
fn load_queue() -> &'static mpsc::Sender<LoadTask> {
    static QUEUE: OnceLock<mpsc::Sender<LoadTask>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<LoadTask>();
        let rx = Arc::new(Mutex::new(rx));
        for worker in 0..LOAD_WORKERS {
            let rx = Arc::clone(&rx);
            let spawned = std::thread::Builder::new()
                .name(format!("vibe-load-{worker}"))
                .spawn(move || loop {
                    let task = match rx.lock() {
                        Ok(rx) => rx.recv(),
                        Err(_) => break,
                    };
                    let Ok((path, indent, progress, tx, request)) = task else {
                        break;
                    };
                    let result =
                        filesystem::load_with(&path, |n| progress.set_done(n)).map(|loaded| {
                            progress.start_preparing();
                            build_document(&path, loaded, indent)
                        });
                    let _ = tx.send(Job::Opened {
                        request,
                        path,
                        result: Box::new(result),
                    });
                });
            if spawned.is_err() {
                warn!("could not start a file loader thread");
            }
        }
        tx
    })
}

/// Buffer size above which Ctrl+S writes on a worker thread.
///
/// The threshold is about what a person can feel. Encoding, writing and syncing
/// sixteen megabytes is tens of milliseconds; below that the coordination costs
/// more than the stall it avoids, and a "Saving…" message that appears and
/// vanishes is worse than a frame that arrives a little later.
pub const ASYNC_SAVE_THRESHOLD: usize = 16 * 1024 * 1024;

/// The one large save in flight.
#[derive(Debug)]
pub(crate) struct PendingSave {
    /// Matches the `Job::Saved` that belongs to this request.
    pub(crate) request: u64,
    /// Document identity, so a recycled index cannot receive the result.
    pub(crate) doc_id: usize,
    /// Where the bytes were sent.
    pub(crate) path: PathBuf,
    /// Text-changing steps when the snapshot was taken.
    pub(crate) epoch: usize,
}

/// A test-only gate that holds a save immediately before it writes.
///
/// Production never installs one. It exists so a test can change a destination
/// while a save is provably in flight instead of hoping to win a race: the
/// worker announces that it has arrived and then blocks until the test releases
/// it. A sleep would make the same test pass or fail depending on the machine.
#[doc(hidden)]
#[derive(Debug, Default)]
pub struct SaveGate {
    state: Mutex<(bool, bool)>,
    ready: std::sync::Condvar,
}

impl SaveGate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Worker side: announce arrival, then wait for release.
    fn hold(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.0 = true;
        self.ready.notify_all();
        while !state.1 {
            state = self.ready.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Test side: wait until the save is at the gate.
    pub fn wait_until_held(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while !state.0 {
            state = self.ready.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Test side: let the write proceed.
    pub fn release(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.1 = true;
        self.ready.notify_all();
    }
}

/// What a save is allowed to do, once the destination has been inspected.
enum SavePlan {
    /// Write to this path, publishing only if the precondition still holds.
    Ready(PathBuf, filesystem::SavePrecondition),
    /// A prompt is open, or the destination could not be inspected: the save
    /// must not proceed until the user answers.
    NeedsUser,
}

type SaveTask = (
    PathBuf,
    Snapshot,
    Eol,
    Encoding,
    bool,
    filesystem::SavePrecondition,
    Option<filesystem::SaveFailureStage>,
    Option<Arc<SaveGate>>,
    mpsc::Sender<Job>,
    u64,
);

/// Queue for the save worker, started on first use.
///
/// One worker, not a pool: two saves of the same file can only disagree about
/// what is on disk, and the application allows one in flight at a time anyway.
/// A queued job survives a busy UI, which is the point — the write happens even
/// while the reader keeps typing.
fn save_queue() -> &'static mpsc::Sender<SaveTask> {
    static QUEUE: OnceLock<mpsc::Sender<SaveTask>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<SaveTask>();
        let spawned = std::thread::Builder::new()
            .name("vibe-save".to_string())
            .spawn(move || {
                while let Ok((
                    path,
                    snapshot,
                    eol,
                    encoding,
                    bom,
                    precondition,
                    injected,
                    gate,
                    tx,
                    request,
                )) = rx.recv()
                {
                    if let Some(gate) = gate {
                        gate.hold();
                    }
                    // Materialising the text is the expensive part after the
                    // write itself, and it happens here rather than on the
                    // input thread. The snapshot is an O(1) rope clone, so the
                    // buffer can keep being edited while this runs.
                    let text = snapshot.to_string_lossy();
                    // The failure-injection seam follows the save wherever it
                    // runs, so a test can fail a stage of an asynchronous write
                    // exactly as it fails a synchronous one.
                    let result = match injected {
                        Some(stage) => filesystem::save_with_failure_precondition(
                            &path,
                            &text,
                            eol,
                            encoding,
                            bom,
                            stage,
                            precondition,
                        ),
                        None => filesystem::save_with_precondition(
                            &path,
                            &text,
                            eol,
                            encoding,
                            bom,
                            precondition,
                        ),
                    };
                    if tx
                        .send(Job::Saved {
                            request,
                            result: Box::new(result),
                        })
                        .is_err()
                    {
                        // That editor is gone. Keep serving: another one may be
                        // waiting, and exiting here would strand its request.
                        debug!("save result had no reader");
                    }
                }
            });
        if spawned.is_err() {
            warn!("could not start the save worker");
        }
        tx
    })
}

/// Directories skipped by the file finder.
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "dist",
    "build",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    ".cache",
    ".idea",
    ".DS_Store",
];

/// An open that is still in flight.
///
/// Shared with the worker thread through an `Arc`: the worker writes the byte
/// counter, the UI reads it while painting. That is the whole point of the
/// type — the number on screen is the number of bytes actually on disk, not an
/// estimate, which is why the bar can claim a percentage at all.
#[derive(Debug)]
pub struct Loading {
    pub path: PathBuf,
    /// Size from the file's metadata, or 0 when it could not be read.
    pub total: u64,
    started: Instant,
    done: AtomicU64,
    preparing: AtomicBool,
}

impl Loading {
    pub fn new(path: PathBuf, total: u64) -> Self {
        Self {
            path,
            total,
            started: Instant::now(),
            done: AtomicU64::new(0),
            preparing: AtomicBool::new(false),
        }
    }

    /// File name without its directory, for the panel.
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// True once the file is read and the buffer is being built.
    pub fn preparing(&self) -> bool {
        self.preparing.load(Ordering::Relaxed)
    }

    pub fn done(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }

    /// Read fraction in `0.0..=1.0`, or `None` when the size is unknown.
    pub fn fraction(&self) -> Option<f32> {
        if self.total == 0 {
            return None;
        }
        Some((self.done() as f64 / self.total as f64).clamp(0.0, 1.0) as f32)
    }

    /// Called by the worker, once per chunk read.
    pub fn set_done(&self, bytes: u64) {
        self.done.store(bytes, Ordering::Relaxed);
    }

    /// Called by the worker when reading is over and the buffer is being built.
    pub fn start_preparing(&self) {
        self.preparing.store(true, Ordering::Relaxed);
    }
}

/// A file that finished loading, with its buffer already built.
///
/// The rope is constructed on the worker rather than on the UI thread: for a
/// two-gigabyte file that is 0.7 s, and doing it on the UI thread would freeze
/// the very frame the loader exists to cover.
pub struct OpenedBuffer {
    pub document: Document,
    pub mixed_eol: bool,
}

/// Turn a freshly loaded file into a document, ready to install.
fn build_document(path: &Path, loaded: LoadedFile, indent: indent::Options) -> OpenedBuffer {
    let mut doc = Document::from_text(&loaded.text, Some(path.to_path_buf()));
    // The file's own indentation, read before the text is dropped: this is the
    // last place it is cheap to look at.
    doc.set_indent_style(indent::detect(&loaded.text, indent));
    doc.set_eol(loaded.eol);
    doc.set_encoding(loaded.encoding, loaded.bom);
    doc.set_disk_meta(loaded.mtime, Some(loaded.len));
    doc.mark_saved();
    OpenedBuffer {
        document: doc,
        mixed_eol: loaded.mixed_eol,
    }
}

impl App {
    // ------------------------------------------------------------- opening

    /// Open `path`, reusing an existing buffer when the file is already open.
    ///
    /// Large files are loaded on a worker thread; the UI keeps running and the
    /// result is merged in [`App::poll_jobs`]. Returns the request id when the
    /// load is asynchronous, so a caller that needs to restore a cursor can
    /// attach it to the result.
    pub fn open_path(&mut self, path: PathBuf) -> Option<u64> {
        let path = self.resolve(&path);
        let indent = self.indent_options();

        if let Some(idx) = self
            .buffers
            .iter()
            .position(|b| b.path().map(|p| same_file(p, &path)).unwrap_or(false))
        {
            self.set_active_buffer(idx);
            self.info(format!("{} is already open", path.display()));
            return None;
        }

        // A second request for a target that is already loading joins the
        // existing one instead of starting another read.
        if let Some((request, loading)) = self
            .pending_opens
            .iter()
            .find(|(_, loading)| same_file(&loading.path, &path))
        {
            let request = *request;
            self.loading_request = Some(request);
            self.loading = Some(Arc::clone(loading));
            self.info(format!("{} is already opening", path.display()));
            return Some(request);
        }

        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size > ASYNC_OPEN_THRESHOLD {
            self.open_generation += 1;
            let request = self.open_generation;
            let tx = self.tx.clone();
            let worker_path = path.clone();
            let loading = Arc::new(Loading::new(path.clone(), size));
            let progress = Arc::clone(&loading);
            let _ = load_queue().send((worker_path, indent, progress, tx, request));
            self.pending_opens.insert(request, Arc::clone(&loading));
            self.loading_request = Some(request);
            self.loading = Some(loading);
            self.info(format!(
                "Opening {} ({:.1} MiB)…",
                path.display(),
                size as f64 / (1024.0 * 1024.0)
            ));
            return Some(request);
        }

        match filesystem::load(&path) {
            Ok(loaded) => {
                let name = path.display().to_string();
                let opened = build_document(&path, loaded, indent);
                self.install(path, opened);
                self.success(format!("Opened {name}"));
            }
            // `vibe notes.md` on a file that does not exist yet: open an empty
            // buffer bound to that path so the first save creates the file.
            Err(crate::Error::Open { ref source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                let mut doc = Document::from_text("", Some(path.clone()));
                doc.set_eol(crate::filesystem::Eol::Lf);
                doc.mark_saved();
                self.adopt(doc);
                self.search.clear();
                self.info(format!("New file {}", path.display()));
            }
            Err(e) => self.error(e.user_message()),
        }
        None
    }

    /// Open a startup target, placing the cursor when the document is ready.
    ///
    /// The position arrives one-based from the command line and is converted
    /// here, once. A large file is still loading when this returns, so the
    /// position waits on the request instead of being applied to whatever
    /// buffer happens to be in front.
    pub fn open_target(&mut self, target: super::OpenTarget) {
        let path = target.path.clone();
        let request = self.open_path(path.clone());
        let Some(line) = target.line else {
            return;
        };
        let position = (
            line.saturating_sub(1),
            target.column.unwrap_or(1).saturating_sub(1),
        );
        match request {
            Some(request) => {
                self.pending_open_cursor.insert(request, position);
            }
            None => {
                // Opened synchronously, or already open: the document is the
                // one in front. A path that failed to open leaves the blank
                // buffer there, and moving its cursor is harmless.
                let open = self
                    .buffers
                    .iter()
                    .any(|b| b.path().map(|p| same_file(p, &path)).unwrap_or(false));
                if open {
                    if let Some(doc) = self.active_doc_mut() {
                        doc.goto_line_col(position.0, position.1);
                    }
                }
            }
        }
    }

    /// Put an already-built buffer in place.
    ///
    /// Split from [`build_document`] so the worker can hand over a finished
    /// document: everything expensive has happened by the time this runs, and
    /// all that is left is a `Vec` push.
    pub(crate) fn install(&mut self, path: PathBuf, opened: OpenedBuffer) {
        let idx = self.adopt(opened.document);
        self.add_recent(&path);
        self.search.clear();
        // A comparison may have been waiting for this file to finish loading.
        self.finish_pending_compare(&path, idx);
        // The buffer exists before it is watched, so a change that lands while
        // it is being installed is still seen: the watcher reports the path,
        // and the lookup happens later, when the document is here to find.
        let id = self.buffers[idx].id();
        self.track_path(id, &path);

        if opened.mixed_eol {
            self.warn(format!(
                "{} had mixed line endings; normalised to {}",
                path.display(),
                self.buffers[self.active()].eol().label()
            ));
        }
    }

    /// Put a freshly opened document into the buffer list.
    ///
    /// A pristine untitled buffer is replaced rather than left behind as an
    /// empty tab — but only when a single pane is showing it. Two panes on the
    /// blank buffer are two views of one document, and swapping it for the file
    /// would rewrite the other view behind the user's back: the split they just
    /// made would silently collapse. In that case the file is appended and
    /// loaded into the pane with the focus, which leaves the other pane showing
    /// the scratch buffer it had.
    /// Returns the index the document ended up at.
    pub(crate) fn adopt(&mut self, doc: Document) -> usize {
        let mut doc = doc;
        // Every document passes through here, including ones built on a worker
        // thread, so this is the one place the configured undo caps have to be
        // applied.
        doc.set_history_limits(
            self.config.editor.max_undo_entries,
            self.config.editor.max_undo_mb,
        );
        match self.replaceable_blank() {
            Some(idx) => {
                let old = self.buffers[idx].id();
                self.syntax_cache.remove(&old);
                self.brackets_cache_reset();
                self.buffers[idx] = doc;
                // The viewport described the blank buffer, not the file.
                for pane in &mut self.panes {
                    if pane.buffer == idx {
                        pane.top = 0;
                        pane.row = 0;
                        pane.left = 0;
                        pane.detached = false;
                    }
                }
                self.install_active_view();
                idx
            }
            None => {
                self.buffers.push(doc);
                self.ensure_panes();
                self.set_active_buffer(self.buffers.len() - 1);
                self.buffers.len() - 1
            }
        }
    }

    /// The pristine untitled buffer a new file may take the place of.
    ///
    /// It has to be the buffer the file would be loaded into — the one in the
    /// pane with the focus — and it has to be a blank scratch that no other
    /// pane is looking at. Two views of one blank buffer cannot be replaced:
    /// the file would appear in both, rewriting the split the user just made.
    fn replaceable_blank(&self) -> Option<usize> {
        let idx = self.panes.get(self.active_pane)?.buffer;
        let doc = self.buffers.get(idx)?;
        if doc.path().is_some() || doc.is_modified() || doc.len_chars() != 0 {
            return None;
        }
        let viewers = self.panes.iter().filter(|p| p.buffer == idx).count();
        (viewers <= 1).then_some(idx)
    }

    /// Turn a possibly relative path into an absolute one.
    pub fn resolve(&self, path: &Path) -> PathBuf {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.cwd.join(path)
        }
    }

    /// A new untitled buffer that already honours the configured undo caps.
    pub(crate) fn blank_document(&self) -> Document {
        let mut doc = Document::untitled();
        doc.set_history_limits(
            self.config.editor.max_undo_entries,
            self.config.editor.max_undo_mb,
        );
        doc
    }

    pub fn new_buffer(&mut self) {
        let doc = self.blank_document();
        self.buffers.push(doc);
        self.set_active_buffer(self.buffers.len() - 1);
        self.search.clear();
        self.info("New buffer");
    }

    // ------------------------------------------------------------- closing

    pub fn close_active(&mut self) {
        if let Some(idx) = self.active_index() {
            self.close_buffer_at(idx);
        }
    }

    pub(crate) fn close_buffer_at(&mut self, idx: usize) {
        if idx >= self.buffers.len() {
            return;
        }
        if self.busy_saving() {
            return;
        }
        if self.buffers[idx].is_modified() && self.config.editor.confirm_unsaved {
            let name = self.buffers[idx].display_name();
            self.ui.overlay = Overlay::Confirm(Confirm {
                title: "Close buffer".to_string(),
                prompt: format!("{name} has unsaved changes."),
                items: vec![
                    "Save and close".to_string(),
                    "Discard changes".to_string(),
                    "Cancel".to_string(),
                ],
                selected: 0,
                action: ConfirmAction::CloseBuffer(idx),
            });
            return;
        }
        self.remove_buffer(idx);
    }

    pub(crate) fn remove_buffer(&mut self, idx: usize) {
        if idx >= self.buffers.len() {
            return;
        }
        let id = self.buffers[idx].id();
        self.recovery_buffer_closed(id);
        self.syntax_cache.remove(&id);
        self.untrack_path(id);
        self.buffers.remove(idx);

        self.after_buffer_removed(idx);
        if self.buffers.is_empty() {
            if self.quit_pending {
                self.clean_exit = true;
                self.running = false;
            } else {
                let doc = self.blank_document();
                self.buffers.push(doc);
                self.panes.clear();
                self.ensure_panes();
            }
        }
        self.search.clear();
        self.brackets_cache_reset();
    }

    /// Switch to the buffer at `idx`, used by clicking its tab.
    pub fn focus_buffer(&mut self, idx: usize) {
        if idx >= self.buffers.len() || idx == self.active() {
            return;
        }
        self.set_active_buffer(idx);
        self.search.clear();
        self.brackets_cache_reset();
    }

    pub fn cycle_buffer(&mut self, delta: isize) {
        if self.buffers.len() < 2 {
            return;
        }
        let len = self.buffers.len() as isize;
        let mut next = self.active() as isize + delta;
        if next < 0 {
            next += len;
        }
        if next >= len {
            next -= len;
        }
        self.set_active_buffer(next as usize);
        self.search.clear();
        self.brackets_cache_reset();
    }

    // -------------------------------------------------------------- saving

    /// Fail the next save attempt at `stage` (integration-test seam only).
    #[doc(hidden)]
    pub fn inject_save_failure(&mut self, stage: filesystem::SaveFailureStage) {
        self.save_failure_stage = Some(stage);
    }

    /// Lower the size at which a save moves to the worker.
    ///
    /// Test-only: the production threshold is sixteen megabytes, and a fixture
    /// that size would make every one of these tests slow for no extra
    /// evidence. `0` means "always asynchronous".
    #[doc(hidden)]
    pub fn set_async_save_threshold(&mut self, bytes: usize) {
        self.async_save_threshold = bytes;
    }

    /// Hold the next large save at the gate, for tests that need to change the
    /// destination while a write is definitely in flight.
    #[doc(hidden)]
    pub fn hold_next_save(&mut self, gate: std::sync::Arc<SaveGate>) {
        self.save_gate = Some(gate);
    }

    /// Save the active buffer, prompting for a path when it has none.
    ///
    /// A large buffer is written on a worker thread, so Ctrl+S on a hundred
    /// megabytes does not stop the editor accepting keystrokes. Everything else
    /// about the save is unchanged: the same destination decision, the same
    /// atomic publication, the same message when it fails.
    pub fn save_active(&mut self, force_as: bool) {
        let Some(idx) = self.active_index() else {
            return;
        };
        if force_as || self.buffers[idx].path().is_none() {
            self.save_as_prompt();
            return;
        }
        if self.pending_save.is_some() {
            self.warn("A save is already in progress; wait for it to finish");
            return;
        }
        if self.queue_large_save(idx) {
            return;
        }
        self.write_buffer(idx);
    }

    /// True when an action must wait for the in-flight save.
    ///
    /// The bytes are not on disk yet, so closing, quitting, re-pointing the path
    /// or starting a batch would either drop the request or race it. A save is
    /// short; saying so is better than pretending the buffer is safe to leave.
    fn busy_saving(&mut self) -> bool {
        let Some(pending) = self.pending_save.as_ref() else {
            return false;
        };
        let name = pending.path.display().to_string();
        self.warn(format!("Still saving {name}; try again when it finishes"));
        true
    }

    /// Move a large save onto the worker, or return `false` to save inline.
    ///
    /// The decision to save is made here, on the input thread, with the same
    /// `save_plan` the synchronous path uses; only the encoding and the write
    /// move. The snapshot is an `O(1)` rope clone, so taking it does not copy
    /// the text either.
    fn queue_large_save(&mut self, idx: usize) -> bool {
        // Below the threshold the write is faster than the coordination.
        if self.buffers[idx].len_chars() < self.async_save_threshold {
            return false;
        }
        let SavePlan::Ready(path, precondition) = self.save_plan(idx) else {
            // A conflict prompt was opened, or the destination could not be
            // inspected. Either way the question has been asked once; running
            // the synchronous path now would ask it twice.
            return true;
        };
        self.normalise_for_save(idx);
        let Some(snapshot) = self.buffers[idx].snapshot() else {
            return false;
        };

        self.save_request += 1;
        let request = self.save_request;
        let pending = PendingSave {
            request,
            doc_id: self.buffers[idx].id(),
            path: path.clone(),
            epoch: self.buffers[idx].save_epoch(),
        };
        let task = (
            path.clone(),
            snapshot,
            self.buffers[idx].eol(),
            self.buffers[idx].encoding(),
            self.buffers[idx].bom(),
            precondition,
            self.save_failure_stage.take(),
            self.save_gate.take(),
            self.tx.clone(),
            request,
        );
        if save_queue().send(task).is_err() {
            // The worker could not be started. Saving inline is slower but it is
            // still a save; losing the request would be the worse failure.
            warn!("save worker unavailable; writing inline");
            return false;
        }
        self.pending_save = Some(pending);
        self.info(format!("Saving {}…", path.display()));
        true
    }

    /// Apply the result of a save that ran on the worker.
    ///
    /// The buffer is marked clean as of the epoch captured when the snapshot was
    /// taken, not as of now: anything typed while the write was in flight is
    /// still unsaved, and the message says so.
    pub(crate) fn finish_async_save(
        &mut self,
        request: u64,
        result: Result<SaveOutcome, crate::Error>,
    ) {
        if self.pending_save.as_ref().map(|p| p.request) != Some(request) {
            debug!("ignoring a save result that no longer has a request");
            return;
        }
        let pending = self.pending_save.take().expect("checked above");
        match result {
            Ok(outcome) => {
                let bytes = outcome.bytes_written;
                let still_dirty = match self.buffers.iter().position(|d| d.id() == pending.doc_id) {
                    Some(idx) => {
                        let same_path = self.buffers[idx]
                            .path()
                            .map(|p| p == pending.path)
                            .unwrap_or(false);
                        if same_path {
                            self.buffers[idx].mark_saved_at(pending.epoch);
                            let meta = filesystem::metadata_of(&pending.path);
                            self.buffers[idx].set_disk_meta(meta.map(|m| m.0), meta.map(|m| m.1));
                            self.buffers[idx].set_externally_modified(false);
                        }
                        self.add_recent(&pending.path);
                        // Only drop the recovery record when the buffer really
                        // is clean. Text typed during the write is not on disk,
                        // so discarding its only other copy would turn a
                        // successful save into a smaller window in which a
                        // crash loses the newer edits.
                        if self.buffers[idx].is_modified() {
                            true
                        } else {
                            self.recovery_buffer_clean(pending.doc_id);
                            false
                        }
                    }
                    None => false,
                };
                if still_dirty {
                    self.warn(format!(
                        "Saved {} ({bytes} bytes); edits made during the save are not on disk",
                        pending.path.display()
                    ));
                } else {
                    self.success(format!("Saved {} ({bytes} bytes)", pending.path.display()));
                    // A batch that was waiting for this write continues. The
                    // dirty case does not: the buffer still has unsaved text, so
                    // counting it as saved would be a lie and re-saving it here
                    // would loop.
                    match self.pending_batch {
                        Some(BatchKind::SaveAll) => {
                            self.save_all_saved += 1;
                            self.advance_save_all();
                        }
                        Some(BatchKind::QuitAll) => self.resume_quit_all(),
                        None => {}
                    }
                }
                info!("saved {bytes} bytes to {} (worker)", pending.path.display());
            }
            Err(e) => {
                self.error(e.user_message());
                warn!("save failed: {e}");
                // A failed write ends the batch: continuing would report the
                // remaining buffers as saved after a failure the user has to
                // deal with first.
                self.pending_batch = None;
                self.save_all_saved = 0;
            }
        }
    }

    pub fn save_all(&mut self) {
        if self.busy_saving() {
            return;
        }
        self.pending_batch = Some(BatchKind::SaveAll);
        self.save_all_saved = 0;
        self.advance_save_all();
    }

    /// Save the next modified buffer, or report the total when there is none.
    ///
    /// Written as a resumable step rather than a loop because a large buffer is
    /// written on the worker: the call returns with work in flight, and the
    /// completion handler calls this again. Buffers already saved are no longer
    /// modified, so re-scanning picks up exactly where the last write stopped.
    fn advance_save_all(&mut self) {
        let ids: Vec<usize> = self
            .buffers
            .iter()
            .filter(|doc| doc.is_modified())
            .map(|doc| doc.id())
            .collect();
        if ids.is_empty() {
            let saved = std::mem::take(&mut self.save_all_saved);
            self.pending_batch = None;
            if saved > 0 {
                self.success(format!("Saved {saved} buffer(s)"));
            } else {
                self.info("Nothing to save");
            }
            return;
        }

        for id in ids {
            let Some(idx) = self.buffers.iter().position(|doc| doc.id() == id) else {
                continue;
            };
            if !self.buffers[idx].is_modified() {
                continue;
            }
            let name = self.buffers[idx].display_name();
            if self.buffers[idx].path().is_none() {
                if self.save_all_saved > 0 {
                    let saved = std::mem::take(&mut self.save_all_saved);
                    self.info(format!("Saved {saved} buffer(s); {name} has no file name"));
                }
                self.save_as_prompt_for_batch(id, BatchKind::SaveAll);
                return;
            }
            if self.queue_large_save(idx) {
                // The worker will call back here when the bytes are on disk.
                return;
            }
            if self.write_buffer(idx) {
                self.save_all_saved += 1;
                continue;
            }
            self.pending_batch = None;
            if matches!(self.ui.overlay, Overlay::Confirm(_)) {
                let saved = std::mem::take(&mut self.save_all_saved);
                self.stop_save_all(saved, &name, "changed on disk");
            } else {
                self.save_all_saved = 0;
            }
            // An I/O error already names the file and sets the error level.
            return;
        }

        let saved = std::mem::take(&mut self.save_all_saved);
        self.pending_batch = None;
        if saved > 0 {
            self.success(format!("Saved {saved} buffer(s)"));
        } else {
            self.info("Nothing to save");
        }
    }

    /// Report where a batch stopped without claiming that everything was saved.
    fn stop_save_all(&mut self, saved: usize, name: &str, reason: &str) {
        if saved > 0 {
            self.warn(format!(
                "Saved {saved} buffer(s); stopped at {name}: {reason}"
            ));
        } else {
            self.warn(format!("Save All stopped at {name}: {reason}"));
        }
    }

    /// Write buffer `idx` to its path.
    ///
    /// Returns `true` only when the bytes are on disk and the buffer was marked
    /// clean.
    pub(crate) fn write_buffer(&mut self, idx: usize) -> bool {
        // A second write of the same file while the first is in flight would
        // publish whichever finished last, which is not necessarily the newer
        // text.
        if self
            .pending_save
            .as_ref()
            .is_some_and(|p| Some(p.doc_id) == self.buffers.get(idx).map(|d| d.id()))
        {
            self.warn("This buffer is still being saved; wait for it to finish");
            return false;
        }
        match self.save_plan(idx) {
            SavePlan::Ready(path, precondition) => self.write_buffer_at(idx, &path, precondition),
            SavePlan::NeedsUser => false,
        }
    }

    /// Where and how a save of buffer `idx` may publish.
    ///
    /// Returns [`SavePlan::NeedsUser`] when a conflict prompt was opened or the
    /// destination could not be inspected. Split out so the asynchronous path
    /// makes *exactly* the same decision as the synchronous one: two places
    /// deciding whether overwriting is allowed would eventually disagree, and
    /// the disagreement would be a silent overwrite.
    fn save_plan(&mut self, idx: usize) -> SavePlan {
        if idx >= self.buffers.len() {
            return SavePlan::NeedsUser;
        }
        let Some(path) = self.buffers[idx].path().map(Path::to_path_buf) else {
            return SavePlan::NeedsUser;
        };

        let (mtime, len) = (self.buffers[idx].disk_mtime(), self.buffers[idx].disk_len());
        // Use one destination identity for the conflict decision, any dialog,
        // and the final save precondition. A second metadata read here could
        // bless an external write that arrived after the conflict check.
        let expected = match filesystem::capture_destination(&path) {
            Ok(snapshot) => snapshot,
            Err(e) => {
                // An identity-inspection failure is not permission to overwrite.
                self.error(crate::Error::save(&path, e).user_message());
                return SavePlan::NeedsUser;
            }
        };

        // Refuse to overwrite another process's changes without confirmation.
        if self.config.files.warn_external_change
            && filesystem::changed_from_captured(expected, mtime, len)
        {
            self.buffers[idx].set_externally_modified(true);
            let name = path.display().to_string();
            let prompt = if expected.is_some() {
                format!("{name} changed on disk since it was opened.")
            } else {
                format!("{name} was deleted on disk; your edits are kept.")
            };
            self.ui.overlay = Overlay::Confirm(Confirm {
                title: if expected.is_some() {
                    "Changed on disk".to_string()
                } else {
                    "Deleted on disk".to_string()
                },
                prompt,
                items: vec![
                    "Overwrite".to_string(),
                    "Reload from disk".to_string(),
                    "Compare".to_string(),
                    "Cancel".to_string(),
                ],
                selected: 3,
                action: ConfirmAction::OverwriteExternal {
                    id: self.buffers[idx].id(),
                    expected,
                },
            });
            return SavePlan::NeedsUser;
        }

        // A path that had no baseline must still be absent at publication,
        // even when proactive warnings are disabled. An existing baseline may
        // replace only the exact destination captured above; if it disappeared,
        // no-clobber publication handles a competing create safely.
        let precondition = match (mtime, len, expected) {
            (None, None, _) | (_, _, None) => filesystem::SavePrecondition::Absent,
            (_, _, Some(snapshot)) => filesystem::SavePrecondition::Snapshot(snapshot),
        };

        SavePlan::Ready(path, precondition)
    }

    /// Apply the save-time normalisations to the buffer itself.
    ///
    /// They run on the buffer rather than on the bytes so memory and disk stay
    /// identical and the change can be undone. Doing it here, before a snapshot
    /// is taken, is what lets an asynchronous save write exactly what the user
    /// sees.
    fn normalise_for_save(&mut self, idx: usize) {
        if self.config.files.trim_trailing_whitespace {
            editing::trim_trailing_whitespace(&mut self.buffers[idx]);
        }
        if self.config.files.ensure_final_newline {
            let doc = &mut self.buffers[idx];
            if doc.len_chars() > 0 {
                let last = doc.len_chars();
                let ends_with_newline = doc
                    .storage()
                    .char_at(last.saturating_sub(1))
                    .map(|c| c == '\n')
                    .unwrap_or(false);
                if !ends_with_newline {
                    doc.replace_range(last, last, "\n", crate::buffer::TxKind::Other);
                }
            }
        }
    }

    /// Normalise and write `path` for buffer `idx`.
    ///
    /// Conflict checks belong to the caller: this is the shared tail of an
    /// ordinary save and a Save As that has already resolved its destination.
    fn write_buffer_at(
        &mut self,
        idx: usize,
        path: &Path,
        precondition: filesystem::SavePrecondition,
    ) -> bool {
        self.normalise_for_save(idx);

        let doc = &self.buffers[idx];
        let text = doc.text();
        let eol = doc.eol();
        let encoding = doc.encoding();
        let bom = doc.bom();

        let result = match (self.save_failure_stage.take(), precondition) {
            (Some(stage), precondition) => filesystem::save_with_failure_precondition(
                path,
                &text,
                eol,
                encoding,
                bom,
                stage,
                precondition,
            ),
            (None, filesystem::SavePrecondition::Replace) => {
                filesystem::save(path, &text, eol, encoding, bom)
            }
            (None, filesystem::SavePrecondition::Absent) => {
                filesystem::save_new(path, &text, eol, encoding, bom)
            }
            (None, filesystem::SavePrecondition::Snapshot(expected)) => {
                filesystem::save_confirmed(path, &text, eol, encoding, bom, expected)
            }
        };
        match result {
            Ok(outcome) => {
                let id = self.buffers[idx].id();
                let doc = &mut self.buffers[idx];
                doc.mark_saved();
                let meta = filesystem::metadata_of(path);
                doc.set_disk_meta(meta.map(|m| m.0), meta.map(|m| m.1));
                doc.set_externally_modified(false);
                self.recovery_buffer_clean(id);
                self.add_recent(path);
                self.success(format!(
                    "Saved {} ({} bytes)",
                    path.display(),
                    outcome.bytes_written
                ));
                info!(
                    "saved {} bytes to {}",
                    outcome.bytes_written,
                    path.display()
                );
                true
            }
            Err(e) => {
                self.error(e.user_message());
                warn!("save failed: {e}");
                false
            }
        }
    }

    /// Save buffer `idx` to a new path, after the Save As prompt is submitted.
    ///
    /// Nothing about the buffer changes until the destination write succeeds:
    /// an existing distinct file is confirmed first, the destination metadata
    /// is rechecked when the overwrite is accepted, and a failure leaves the
    /// original path, watch, bytes and dirty state untouched.
    pub(crate) fn save_to_path(&mut self, idx: usize, path: PathBuf) -> bool {
        if idx >= self.buffers.len() {
            self.abandon_pending_after_failure();
            return false;
        }
        let path = self.resolve(&path);

        if path.is_dir() {
            self.abandon_pending_after_failure();
            self.error(crate::Error::IsDirectory(path).user_message());
            return false;
        }

        // Saving to the file the buffer already owns is an ordinary save. In
        // particular, do not ask the user to overwrite the file with itself.
        if let Some(current) = self.buffers[idx].path() {
            if same_file_for_save(current, &path) {
                self.abandon_pending_after_failure();
                return self.write_buffer(idx);
            }
        }

        if path.exists() {
            let Some(expected) = filesystem::snapshot_of(&path) else {
                self.abandon_pending_after_failure();
                self.error(format!(
                    "cannot inspect {}; Save As cancelled",
                    path.display()
                ));
                return false;
            };
            let id = self.buffers[idx].id();
            self.ui.overlay = Overlay::Confirm(Confirm {
                title: "Overwrite file".to_string(),
                prompt: format!("{} already exists. Overwrite it?", path.display()),
                items: vec!["Overwrite".to_string(), "Cancel".to_string()],
                selected: 1,
                action: ConfirmAction::SaveAsOverwrite { id, path, expected },
            });
            return false;
        }

        let saved = self.write_buffer_at(idx, &path, filesystem::SavePrecondition::Absent);
        if saved {
            self.adopt_saved_path(idx, &path);
            self.finish_pending_after_save();
        } else {
            self.abandon_pending_after_failure();
        }
        saved
    }

    /// Finish a confirmed overwrite of an existing Save As destination.
    fn finish_save_as_overwrite(
        &mut self,
        id: usize,
        path: &Path,
        expected: filesystem::DestinationSnapshot,
    ) {
        let Some(idx) = self.buffers.iter().position(|doc| doc.id() == id) else {
            self.abandon_pending_after_failure();
            return;
        };
        if path.is_dir() {
            self.abandon_pending_after_failure();
            self.error(crate::Error::IsDirectory(path.to_path_buf()).user_message());
            return;
        }
        if filesystem::snapshot_of(path) != Some(expected) {
            self.abandon_pending_after_failure();
            self.warn(format!(
                "{} changed on disk after the overwrite was confirmed; Save As cancelled",
                path.display()
            ));
            return;
        }

        if self.write_buffer_at(idx, path, filesystem::SavePrecondition::Snapshot(expected)) {
            self.adopt_saved_path(idx, path);
            self.finish_pending_after_save();
        } else {
            self.abandon_pending_after_failure();
        }
    }

    /// Point the document at a successfully written destination and move the
    /// watch with it. Never called before the bytes are on disk.
    fn adopt_saved_path(&mut self, idx: usize, path: &Path) {
        let id = self.buffers[idx].id();
        self.untrack_path(id);
        self.buffers[idx].set_path(Some(path.to_path_buf()));
        self.track_path(id, path);
    }

    /// Close the tab that asked for Save-and-close, if that document still
    /// exists. The id, not the old index, is what identifies it.
    fn finish_pending_close(&mut self) {
        let Some(id) = self.pending_close_after_save.take() else {
            return;
        };
        if let Some(idx) = self.buffers.iter().position(|doc| doc.id() == id) {
            self.remove_buffer(idx);
        }
    }

    /// Reload the active buffer from disk, discarding in-memory changes.
    pub fn reload_active(&mut self) {
        let Some(idx) = self.active_index() else {
            return;
        };
        let Some(path) = self.buffers[idx].path().map(Path::to_path_buf) else {
            self.warn("Buffer has no file to reload");
            return;
        };
        if self.buffers[idx].is_modified() {
            self.ui.overlay = Overlay::Confirm(Confirm {
                title: "Reload".to_string(),
                prompt: format!(
                    "Discard changes to {} and reload from disk?",
                    path.display()
                ),
                items: vec!["Reload".to_string(), "Cancel".to_string()],
                selected: 1,
                action: ConfirmAction::Reload,
            });
            return;
        }
        self.reload_buffer(idx, &path);
    }

    pub(crate) fn reload_buffer(&mut self, idx: usize, path: &Path) {
        match self.load_into(idx, path) {
            Ok(()) => self.success(format!("Reloaded {}", path.display())),
            Err(e) => self.error(e.user_message()),
        }
    }

    /// Replace a buffer's text with the file's, keeping the caret in place.
    ///
    /// Shared by the manual reload and by the watcher: both mean "the file is
    /// the truth now". The caret keeps its line and column, not its offset,
    /// because the viewport is what has to stay still — a reload that scrolls
    /// or jumps reads as the editor having done something, when all it did was
    /// agree with the disk.
    pub(crate) fn load_into(&mut self, idx: usize, path: &Path) -> crate::Result<()> {
        let loaded = filesystem::load(path)?;
        let doc = &mut self.buffers[idx];
        let (line, col) = doc.cursor_line_col();
        doc.reset_contents(&loaded.text);
        doc.place_cursor(line, col);
        doc.set_eol(loaded.eol);
        doc.set_encoding(loaded.encoding, loaded.bom);
        doc.set_disk_meta(loaded.mtime, Some(loaded.len));
        doc.mark_saved();
        let id = doc.id();
        self.recovery_buffer_clean(id);
        // The lexer state describes text that no longer exists.
        self.syntax_cache.remove(&id);
        self.brackets_cache = None;
        // Matches found in the old text point at lines that may not be there.
        if self.active_index() == Some(idx) && !self.search.query.is_empty() {
            self.search.refresh(&self.buffers[idx]);
        }
        Ok(())
    }

    // ------------------------------------------------------------- quitting

    pub fn request_quit(&mut self, all: bool) {
        // Leaving with a write in flight would either lose the request or let
        // the process exit mid-rename. The save is seconds at most.
        if self.busy_saving() {
            return;
        }
        // Quit All is its documented "save all and quit": confirm_unsaved is
        // about the ordinary Quit prompt, never permission to discard work.
        if all {
            self.pending_batch = Some(BatchKind::QuitAll);
            self.resume_quit_all();
            return;
        }

        if self.has_unsaved() && self.config.editor.confirm_unsaved {
            self.quit_pending = true;
            let n = self.unsaved_count();
            self.ui.overlay = Overlay::Confirm(Confirm {
                title: "Quit".to_string(),
                prompt: format!("{n} buffer(s) have unsaved changes."),
                items: vec![
                    "Save all and quit".to_string(),
                    "Discard and quit".to_string(),
                    "Cancel".to_string(),
                ],
                selected: 2,
                action: ConfirmAction::Quit,
            });
            return;
        }
        self.clean_exit = true;
        self.running = false;
    }

    /// Advance a pending Quit All after a save, reload or conflict decision.
    ///
    /// The modified set is rescanned by document id each time, so multiple
    /// unnamed buffers and multiple conflicts cannot leave stale indices. A
    /// conflict keeps the batch pending; only a genuinely clean pass quits.
    fn resume_quit_all(&mut self) {
        if self.pending_batch != Some(BatchKind::QuitAll) {
            return;
        }
        let ids: Vec<usize> = self
            .buffers
            .iter()
            .filter(|doc| doc.is_modified())
            .map(|doc| doc.id())
            .collect();
        for id in ids {
            let Some(idx) = self.buffers.iter().position(|doc| doc.id() == id) else {
                continue;
            };
            if !self.buffers[idx].is_modified() {
                continue;
            }
            if self.buffers[idx].path().is_none() {
                self.save_as_prompt_for_batch(id, BatchKind::QuitAll);
                return;
            }
            if self.queue_large_save(idx) {
                // The completion handler resumes this batch.
                return;
            }
            if !self.write_buffer(idx) {
                if matches!(self.ui.overlay, Overlay::Confirm(_)) {
                    // The conflict dialog keeps the pending Quit All alive; its
                    // accept/reload/cancel handler resumes or clears it.
                    return;
                }
                self.abandon_pending_after_failure();
                return;
            }
        }
        self.pending_batch = None;
        self.quit_now();
    }

    pub(crate) fn quit_now(&mut self) {
        self.clean_exit = true;
        self.running = false;
        self.quit_pending = true;
    }

    // -------------------------------------------------------------- recents

    pub fn load_recent(&mut self) {
        if !self.persistence_on() {
            return;
        }
        let path = self.data_dir.join("recent");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        self.recent = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(PathBuf::from)
            .filter(|p| p.exists())
            .take(self.config.files.recent_files)
            .collect();
    }

    pub fn add_recent(&mut self, path: &Path) {
        let path = path.to_path_buf();
        self.recent.retain(|p| p != &path);
        self.recent.insert(0, path);
        let limit = self.config.files.recent_files.max(1);
        self.recent.truncate(limit);
    }

    pub(crate) fn save_recent(&mut self) {
        if !self.persistence_on() {
            return;
        }
        let path = self.data_dir.join("recent");
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let body = self
            .recent
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        if std::fs::write(&path, body).is_err() {
            warn!("could not persist recent files");
        }
    }

    // -------------------------------------------------------------- session

    /// Persist open buffers and cursor positions.
    pub fn save_session(&mut self) {
        if !self.persistence_on() {
            return;
        }
        let dir = self.data_dir.clone();
        let _ = std::fs::create_dir_all(&dir);
        let mut out = String::new();
        for doc in &self.buffers {
            let Some(path) = doc.path() else { continue };
            let (line, col) = doc.cursor_line_col();
            out.push_str(&format!("{}\t{}\t{}\n", path.to_string_lossy(), line, col));
        }
        let _ = std::fs::write(dir.join("session"), out);
    }

    /// Restore the previous session. Returns true when at least one buffer was
    /// reopened.
    pub fn restore_session(&mut self) -> bool {
        if !self.persistence_on() {
            return false;
        }
        let path = self.data_dir.join("session");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return false;
        };
        let mut restored = 0usize;
        for line in text.lines() {
            let mut parts = line.split('\t');
            let (Some(p), Some(l), Some(c)) = (parts.next(), parts.next(), parts.next()) else {
                continue;
            };
            let path = PathBuf::from(p);
            if !path.exists() {
                continue;
            }
            self.open_path(path.clone());
            // A large session file arrives asynchronously; its cursor is
            // attached to that request and restored when the result lands.
            let request = self
                .pending_opens
                .iter()
                .find(|(_, loading)| same_file(&loading.path, &path))
                .map(|(request, _)| *request);
            if let Some(request) = request {
                if let (Ok(l), Ok(c)) = (l.parse::<usize>(), c.parse::<usize>()) {
                    self.pending_open_cursor.insert(request, (l, c));
                }
                restored += 1;
                continue;
            }
            // `adopt` may replace the pristine blank buffer rather than append,
            // so "did the list grow" is the wrong test: it is false for the very
            // first file of a session, which is the common case. What counts is
            // whether the path is now open.
            let opened = self
                .buffers
                .iter()
                .any(|b| b.path().map(|p| same_file(p, &path)).unwrap_or(false));
            if opened {
                if let Ok(l) = l.parse::<usize>() {
                    let col = c.parse::<usize>().unwrap_or(0);
                    if let Some(doc) = self.active_doc_mut() {
                        doc.goto_line_col(l, col);
                    }
                }
                restored += 1;
            }
        }
        restored > 0
    }

    // ---------------------------------------------------------- file finder

    /// Build the file index in the background if it is not ready yet.
    pub fn ensure_file_index(&mut self) {
        if self.file_index.is_some() || self.index_loading {
            return;
        }
        self.index_loading = true;
        let root = self.index_root();
        let cwd = self.cwd.clone();
        let limit = self.config.files.find_files;
        let respect = self.config.files.respect_gitignore;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let files = walk_files(&root, limit, respect)
                .into_iter()
                .map(|rel| {
                    let full = root.join(&rel);
                    full.strip_prefix(&cwd)
                        .unwrap_or(&full)
                        .to_string_lossy()
                        .to_string()
                })
                .collect();
            let _ = tx.send(Job::Index(files));
        });
    }

    // ------------------------------------------------------------ open prompt

    pub fn open_prompt(&mut self) {
        let initial = format!("{}/", self.cwd.display());
        let mut prompt = PathPrompt::new(initial);
        prompt.completion = complete_path(prompt.input.value(), &self.cwd);
        self.ui.overlay = Overlay::Open(prompt);
    }

    pub fn save_as_prompt(&mut self) {
        // Re-pointing the buffer while a write of the old path is in flight
        // would leave the completion applying disk metadata to a path the
        // buffer no longer owns.
        if self.busy_saving() {
            return;
        }
        // An ordinary Save As starts a fresh intent; never inherit a close or
        // an all-buffer batch left behind by a cancelled operation.
        self.pending_close_after_save = None;
        self.pending_batch = None;
        self.open_save_as_prompt();
    }

    /// Open the Save As prompt without touching pending operation state.
    fn open_save_as_prompt(&mut self) {
        let Some(idx) = self.active_index() else {
            return;
        };
        let initial = match self.buffers[idx].path() {
            Some(p) => p.to_string_lossy().to_string(),
            None => format!("{}/", self.cwd.display()),
        };
        let mut prompt = PathPrompt::new(initial);
        prompt.completion = complete_path(prompt.input.value(), &self.cwd);
        self.ui.overlay = Overlay::SaveAs(prompt);
    }

    /// Open Save As for an untitled buffer whose tab should close only after the
    /// destination write succeeds.
    fn save_as_prompt_then_close(&mut self, id: usize) {
        self.pending_close_after_save = Some(id);
        self.pending_batch = None;
        self.open_save_as_prompt();
    }

    /// Open Save As for the document that is blocking an all-buffer batch.
    ///
    /// The buffer is made active first so the prompt, the tab and every
    /// subsequent decision refer to the same document. The document id is
    /// resolved again on every resume, so saving one unnamed buffer cannot leave
    /// a stale index for the next one.
    fn save_as_prompt_for_batch(&mut self, id: usize, kind: BatchKind) {
        let Some(idx) = self.buffers.iter().position(|doc| doc.id() == id) else {
            self.cancel_batch();
            return;
        };
        self.focus_buffer(idx);
        self.pending_close_after_save = None;
        self.pending_batch = Some(kind);
        self.open_save_as_prompt();
    }

    /// Drop any pending Save-and-close/batch intent after a cancel.
    pub(crate) fn cancel_save_as(&mut self) {
        self.pending_close_after_save = None;
        if let Some(kind) = self.pending_batch.take() {
            self.quit_pending = false;
            match kind {
                BatchKind::SaveAll => {
                    let left = self.unsaved_count();
                    self.warn(format!(
                        "Save All cancelled; {left} buffer(s) still unsaved"
                    ));
                }
                BatchKind::QuitAll => {
                    self.warn("Quit All cancelled; unsaved buffers are kept");
                }
            }
            return;
        }
        self.info("Save cancelled");
    }

    /// Drop a pending all-buffer batch after a conflict was cancelled.
    ///
    /// Returns true when there was a batch to cancel. A pending Save-and-close
    /// is always dropped too: a cancelled/failed conflict must leave the tab
    /// open.
    pub(crate) fn cancel_batch(&mut self) -> bool {
        self.pending_close_after_save = None;
        let Some(kind) = self.pending_batch.take() else {
            return false;
        };
        self.quit_pending = false;
        match kind {
            BatchKind::SaveAll => {
                let left = self.unsaved_count();
                self.warn(format!(
                    "Save All cancelled; {left} buffer(s) still unsaved"
                ));
            }
            BatchKind::QuitAll => {
                self.warn("Quit All cancelled; unsaved buffers are kept");
            }
        }
        true
    }

    /// Esc in the ordinary Quit dialog forgets the quit intent.
    pub(crate) fn cancel_quit_prompt(&mut self) {
        self.quit_pending = false;
    }

    /// A Save As write failed: no batch can continue, and nothing may quit.
    fn abandon_pending_after_failure(&mut self) {
        self.pending_close_after_save = None;
        if let Some(kind) = self.pending_batch.take() {
            if kind == BatchKind::QuitAll {
                self.quit_pending = false;
            }
        }
    }

    /// The pending operation whose Save As just succeeded.
    ///
    /// Quit All resumes immediately. Save All is allowed to pause after naming;
    /// it says so and asks for an explicit repeat for the remaining buffers.
    fn finish_pending_after_save(&mut self) {
        self.finish_pending_close();
        let Some(kind) = self.pending_batch.take() else {
            return;
        };
        match kind {
            BatchKind::QuitAll => {
                self.pending_batch = Some(BatchKind::QuitAll);
                self.resume_quit_all();
            }
            BatchKind::SaveAll => {
                let left = self.unsaved_count();
                if left > 0 {
                    self.warn(format!(
                        "{left} buffer(s) still unsaved — repeat Save All to save them"
                    ));
                } else {
                    self.success("All modified buffers saved");
                }
            }
        }
    }
}

/// True when both paths point at the same file (best effort).
fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Same-file identity for Save As, including hard links where the platform
/// exposes an inode. `same_file` above is kept lexical/canonical because it is
/// also the "is this file already open?" question, where a hard link is a
/// separate name; Save As only needs to know whether it would be writing the
/// file it already owns.
fn same_file_for_save(a: &Path, b: &Path) -> bool {
    if same_file(a, b) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) {
            return ma.dev() == mb.dev() && ma.ino() == mb.ino();
        }
    }
    false
}

/// Recursively collect files under `root`, skipping noise directories.
pub fn walk_files(root: &Path, limit: usize, respect_gitignore: bool) -> Vec<String> {
    // A fixed list of directories is a guess about what is source; a project's
    // `.gitignore` is a statement about it. Both are used: the list catches the
    // build directories of projects that have no ignore file at all, and the
    // ignore engine catches everything a project has already decided to exclude.
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        // Hidden entries: the walker below has always skipped dot *directories*
        // and kept dot *files* (`.gitignore`, `.env`), which is what a finder
        // should do — so the engine's own hidden filter is off and the skip list
        // stays in charge of directories.
        .hidden(false)
        // Only the project's own rules. A user's global gitignore describes
        // their machine, not this project, and `.git/info/exclude` is a local
        // scratch list; neither should change what Quick Open shows.
        .git_global(false)
        .git_exclude(false)
        .parents(false)
        .ignore(false)
        // Honour `.gitignore` even when the directory is not a repository: the
        // file is a statement about the tree whether or not `.git` is present.
        .require_git(false)
        .git_ignore(respect_gitignore)
        .filter_entry(|entry| {
            entry
                .file_type()
                .is_some_and(|kind| !kind.is_dir() || !is_skipped_dir(entry.path()))
        });

    let mut out = Vec::new();
    for entry in builder.build().flatten() {
        if out.len() >= limit {
            break;
        }
        let Some(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_file() {
            continue;
        }
        let path = entry.path();
        let rel = path.strip_prefix(root).unwrap_or(path);
        out.push(rel.to_string_lossy().to_string());
    }
    out.sort();
    out
}

/// True for the directories the finder never descends into.
fn is_skipped_dir(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
        return false;
    };
    SKIP_DIRS.contains(&name.as_str()) || name.starts_with('.')
}

/// Filesystem completion for the path prompts.
pub fn complete_path(input: &str, cwd: &Path) -> Vec<String> {
    let expanded = if let Some(rest) = input.strip_prefix("~/") {
        match dirs::home_dir() {
            Some(home) => format!("{}/{rest}", home.display()),
            None => input.to_string(),
        }
    } else {
        input.to_string()
    };

    let path = PathBuf::from(&expanded);
    let (dir, prefix) = if expanded.ends_with('/') {
        (path.clone(), String::new())
    } else {
        (
            path.parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| cwd.to_path_buf()),
            path.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
        )
    };
    let dir = if dir.as_os_str().is_empty() {
        cwd.to_path_buf()
    } else if dir.is_absolute() {
        dir
    } else {
        cwd.join(dir)
    };

    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with(&prefix) {
                return None;
            }
            if prefix.is_empty() && name.starts_with('.') {
                return None;
            }
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            Some(if is_dir { format!("{name}/") } else { name })
        })
        .collect();
    out.sort();
    out.truncate(50);
    out
}

/// Resolve a completion selection into a full input value.
pub fn apply_completion(input: &str, choice: &str) -> String {
    if input.ends_with('/') {
        format!("{input}{choice}")
    } else {
        let parent = input.rfind('/').map(|i| &input[..=i]).unwrap_or("");
        format!("{parent}{choice}")
    }
}

/// Dialog actions handled by the confirm overlay.
pub(crate) fn handle_confirm(app: &mut App, action: ConfirmAction, choice: usize) {
    match (action, choice) {
        (ConfirmAction::Quit, 0) => {
            // "Save all and quit" in the ordinary Quit dialog is the same
            // batch as Quit All: unnamed buffers get Save As, conflicts are
            // confirmed, and only a genuinely clean pass exits.
            app.pending_batch = Some(BatchKind::QuitAll);
            app.quit_pending = true;
            app.resume_quit_all();
        }
        (ConfirmAction::Quit, 1) => app.quit_now(),
        (ConfirmAction::Quit, _) => {
            app.ui.overlay = Overlay::None;
            app.quit_pending = false;
        }
        (ConfirmAction::CloseBuffer(idx), 0) => {
            app.ui.overlay = Overlay::None;
            if idx >= app.buffers.len() {
                return;
            }
            let id = app.buffers[idx].id();
            if app.buffers[idx].path().is_none() {
                // An untitled buffer needs a name before it can be saved.
                app.save_as_prompt_then_close(id);
            } else {
                // A named close may pause on the external-change dialog. Keep
                // the close intent by document id; accept closes, while
                // cancel/reload/failure must leave the tab open.
                app.pending_close_after_save = Some(id);
                if app.write_buffer(idx) {
                    app.finish_pending_close();
                } else if !matches!(app.ui.overlay, Overlay::Confirm(_)) {
                    app.pending_close_after_save = None;
                }
            }
        }
        (ConfirmAction::CloseBuffer(idx), 1) => {
            app.ui.overlay = Overlay::None;
            app.remove_buffer(idx);
        }
        (ConfirmAction::CloseBuffer(_), _) => app.ui.overlay = Overlay::None,
        (ConfirmAction::Dismiss, _) => {
            app.ui.overlay = Overlay::None;
        }
        (ConfirmAction::SetIndent, choice) => {
            app.ui.overlay = Overlay::None;
            let current = app.indent_style();
            let style = match choice {
                0 => Some(IndentStyle {
                    use_spaces: false,
                    width: current.width,
                }),
                1 => Some(IndentStyle {
                    use_spaces: true,
                    width: 2,
                }),
                2 => Some(IndentStyle {
                    use_spaces: true,
                    width: 4,
                }),
                3 => Some(IndentStyle {
                    use_spaces: true,
                    width: 8,
                }),
                // "Other…" asks for a width the menu does not list.
                4 => {
                    app.indent_width_prompt();
                    None
                }
                _ => None,
            };
            if let Some(style) = style {
                if let Some(doc) = app.active_doc_mut() {
                    doc.set_indent_style(Some(style));
                }
                app.info(format!("Indentation: {}", style.label()));
            }
        }
        (ConfirmAction::Reload, 0) => {
            app.ui.overlay = Overlay::None;
            if let Some(idx) = app.active_index() {
                if let Some(path) = app.buffers[idx].path().map(Path::to_path_buf) {
                    app.reload_buffer(idx, &path);
                }
            }
        }
        (ConfirmAction::Reload, _) => app.ui.overlay = Overlay::None,
        (ConfirmAction::OverwriteExternal { id, expected }, 0) => {
            app.ui.overlay = Overlay::None;
            let Some(idx) = app.buffers.iter().position(|doc| doc.id() == id) else {
                app.cancel_batch();
                return;
            };
            let Some(path) = app.buffers[idx].path().map(Path::to_path_buf) else {
                app.abandon_pending_after_failure();
                return;
            };
            let precondition = match expected {
                Some(snapshot) => filesystem::SavePrecondition::Snapshot(snapshot),
                None => filesystem::SavePrecondition::Absent,
            };
            if app.write_buffer_at(idx, &path, precondition) {
                app.finish_pending_close();
                app.resume_quit_all();
            } else {
                app.abandon_pending_after_failure();
            }
        }
        (ConfirmAction::OverwriteExternal { id, .. }, 1) => {
            app.ui.overlay = Overlay::None;
            // Explicit reload abandons a pending close: the tab stays open with
            // the disk text.
            app.pending_close_after_save = None;
            if let Some(idx) = app.buffers.iter().position(|doc| doc.id() == id) {
                if let Some(path) = app.buffers[idx].path().map(Path::to_path_buf) {
                    app.reload_buffer(idx, &path);
                }
                if !app.buffers[idx].is_modified() {
                    app.resume_quit_all();
                } else {
                    app.abandon_pending_after_failure();
                }
            } else {
                app.cancel_batch();
            }
        }
        (ConfirmAction::OverwriteExternal { id, .. }, 2) => {
            app.ui.overlay = Overlay::None;
            app.compare_external_change(id);
        }
        (ConfirmAction::OverwriteExternal { .. }, _) => {
            app.ui.overlay = Overlay::None;
            if !app.cancel_batch() {
                app.info("Save cancelled");
            }
        }
        (ConfirmAction::SaveAsOverwrite { id, path, expected }, 0) => {
            app.ui.overlay = Overlay::None;
            app.finish_save_as_overwrite(id, &path, expected);
        }
        (ConfirmAction::SaveAsOverwrite { .. }, _) => {
            app.ui.overlay = Overlay::None;
            app.cancel_save_as();
        }
    }
}

/// Helper for tests and diagnostics: list of open paths.
impl App {
    pub fn open_paths(&self) -> Vec<PathBuf> {
        self.buffers
            .iter()
            .filter_map(|d| d.path().map(|p| p.to_path_buf()))
            .collect()
    }

    /// Execute a command by id (used by tests and future scripting).
    pub fn execute_id(&mut self, id: &str) -> bool {
        match Command::from_id(id) {
            Some(cmd) => {
                self.execute(cmd);
                true
            }
            None => false,
        }
    }

    /// Convenience for the status line in tests.
    pub fn last_message(&self) -> Option<&str> {
        self.ui.status.as_ref().map(|m| m.text.as_str())
    }

    /// Message severity of the last message.
    pub fn last_level(&self) -> Option<Level> {
        self.ui.status.as_ref().map(|m| m.level)
    }
}
