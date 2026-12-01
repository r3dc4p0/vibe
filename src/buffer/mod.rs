//! Document state: text storage, cursor, selection, undo history and metadata.
//!
//! A [`Document`] is the unit of editing. It owns its storage, its cursor, its
//! selection anchor and its undo history. It knows nothing about terminals,
//! rendering or key bindings, which is what makes the editing core testable in
//! isolation (see `tests/editing_core.rs`).

pub mod folds;
pub mod motion;
pub mod scan;
pub mod storage;
pub mod undo;
pub mod wrap;

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use crate::filesystem::{Encoding, Eol};
use crate::syntax::Language;

pub use folds::Folds;
pub use motion::{Motion, MotionCtx};
pub use storage::{RopeStorage, Snapshot, TextStorage};
pub use undo::TxKind;
pub use wrap::{LayoutCache, LineLayout, Segment};

/// Longest line the renderer will materialise in one go, in characters.
///
/// A single-line file can be gigabytes; measuring or painting it whole would
/// stall a frame. Past this length the line is handled in a window instead.
pub const WHOLE_LINE_LIMIT: usize = 8 * 1024;

static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

/// One replacement inside a batch edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
}

impl Edit {
    pub fn replace(range: Range<usize>, text: impl Into<String>) -> Self {
        Self {
            range,
            text: text.into(),
        }
    }

    pub fn insert(at: usize, text: impl Into<String>) -> Self {
        Self {
            range: at..at,
            text: text.into(),
        }
    }

    pub fn delete(range: Range<usize>) -> Self {
        Self {
            range,
            text: String::new(),
        }
    }
}

/// One caret in a multi-cursor session: a position and an optional selection
/// anchor.
///
/// The primary caret is stored separately on [`Document`] as `cursor`/`anchor`
/// because every existing code path (status bar, search, mouse, scroll) reads
/// it; secondary carets live in [`Document::extra_carets`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caret {
    pub pos: usize,
    pub anchor: Option<usize>,
}

impl Caret {
    /// A collapsed caret at `pos`.
    pub fn at(pos: usize) -> Self {
        Self { pos, anchor: None }
    }

    /// A caret at `pos` selecting from `anchor`.
    pub fn selecting(pos: usize, anchor: usize) -> Self {
        Self {
            pos,
            anchor: Some(anchor),
        }
    }

    /// Normalised selection range, if this caret has a non-empty one.
    pub fn selection(&self) -> Option<Range<usize>> {
        let anchor = self.anchor?;
        if anchor == self.pos {
            return None;
        }
        Some(if anchor < self.pos {
            anchor..self.pos
        } else {
            self.pos..anchor
        })
    }

    /// The region this caret occupies: its selection, or the empty range at
    /// its position.
    pub fn span(&self) -> Range<usize> {
        self.selection().unwrap_or(self.pos..self.pos)
    }

    /// True when the selection was made backwards, i.e. the cursor sits on the
    /// left edge and the anchor on the right.
    ///
    /// Direction is invisible in the painted output — a selection looks the
    /// same either way — but it decides which end an arrow key moves from, so
    /// carets that disagree about it drift apart the moment the user moves.
    pub fn is_backward(&self) -> bool {
        matches!(self.anchor, Some(anchor) if anchor > self.pos)
    }

    /// The same selection with the cursor and anchor swapped, so the cursor
    /// lands on the opposite edge. A collapsed caret is already directionless
    /// and is returned unchanged.
    pub fn flipped(&self) -> Self {
        match self.anchor {
            Some(anchor) => Self {
                pos: anchor,
                anchor: Some(self.pos),
            },
            None => *self,
        }
    }

    /// This caret with its direction forced to match `backward`.
    pub fn aligned_with(&self, backward: bool) -> Self {
        if self.is_backward() == backward {
            *self
        } else {
            self.flipped()
        }
    }
}

/// One replacement belonging to a specific caret.
///
/// `primary` marks the edit produced by the primary caret: after the batch the
/// primary caret lands at the end of that edit's text, which keeps the terminal
/// cursor and the status bar where the user last was.
///
/// `caret_back` moves that landing point back by a number of characters. It
/// exists for the edits whose text is not what the user is left standing in
/// front of: typing `(` inserts `()`, and the caret belongs between them, one
/// character before the end of what was written.
///
/// `anchor_back` does the same for the anchor, and only when there is one: an
/// edit that surrounds a selection can leave that selection selected, so the
/// next thing typed replaces the same text it would have replaced before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaretEdit {
    pub range: Range<usize>,
    pub text: String,
    pub primary: bool,
    pub caret_back: usize,
    pub anchor_back: Option<usize>,
    /// Whether this edit also places a caret.
    ///
    /// Line commands edit every line of a block but only the lines that hold a
    /// caret should leave one behind: an indent of a five-line selection is five
    /// edits and one caret, not five carets.
    pub places_caret: bool,
}

impl CaretEdit {
    pub fn new(range: Range<usize>, text: impl Into<String>, primary: bool) -> Self {
        Self {
            range,
            text: text.into(),
            primary,
            caret_back: 0,
            anchor_back: None,
            places_caret: true,
        }
    }

    pub fn insert(at: usize, text: impl Into<String>, primary: bool) -> Self {
        Self::new(at..at, text, primary)
    }

    pub fn delete(range: Range<usize>, primary: bool) -> Self {
        Self::new(range, String::new(), primary)
    }

    /// Leave the caret this many characters before the end of the inserted
    /// text.
    pub fn leaving_caret_back(mut self, back: usize) -> Self {
        self.caret_back = back;
        self
    }

    /// An edit that changes text without claiming a caret.
    pub fn text_only(mut self) -> Self {
        self.places_caret = false;
        self
    }

    /// Keep a selection, its anchor this many characters before the end of the
    /// inserted text.
    ///
    /// The anchor is measured from the same place as the caret, so the two
    /// together say which part of the inserted text stays selected.
    pub fn keeping_selection_back(mut self, back: usize) -> Self {
        self.anchor_back = Some(back);
        self
    }
}

/// A single editable document.
#[derive(Debug)]
pub struct Document {
    id: usize,
    storage: Box<dyn TextStorage>,
    path: Option<PathBuf>,
    /// Cursor as a character index.
    cursor: usize,
    /// Selection anchor. `None` means "no selection".
    anchor: Option<usize>,
    /// Secondary carets, kept sorted by position, deduplicated and
    /// non-overlapping with the primary caret.
    extra: Vec<Caret>,
    /// Visual column remembered across vertical motions.
    preferred_col: Option<usize>,
    history: undo::History,
    /// Bumped on every mutation; used to invalidate caches.
    revision: u64,
    eol: Eol,
    encoding: Encoding,
    bom: bool,
    language: Language,
    /// First visible line.
    scroll_top: usize,
    /// First visible visual row *within* `scroll_top`.
    ///
    /// Zero unless word wrap is on and the top line is taller than one row.
    /// Storing the viewport as `(line, row)` rather than as a single global
    /// visual-row index is what keeps scrolling O(rows on screen): a global
    /// index would have to add up the height of every line above it.
    scroll_row: usize,
    /// First visible display column.
    scroll_left: usize,
    /// Rows available in the last render (used to centre jumps).
    viewport_rows: usize,
    /// True while the view has been scrolled away from the cursor.
    ///
    /// The renderer normally re-derives the first visible line from the cursor
    /// every frame, which makes it impossible to scroll away: the next draw
    /// snaps back. A scroll gesture sets this flag so the renderer leaves the
    /// viewport alone; every path that moves the cursor clears it again.
    view_detached: bool,
    /// Modification time observed at load/save time.
    disk_mtime: Option<SystemTime>,
    /// Size observed at load/save time.
    disk_len: Option<u64>,
    /// Set when the file changed underneath us.
    externally_modified: bool,
    /// How the file indents, once its own text has been read.
    ///
    /// `None` means "nothing was detected", which is the case for an untitled
    /// buffer and for a file with no indentation: the editor then falls back to
    /// the configured style.
    indent: Option<crate::indent::IndentStyle>,
    /// Session-only bookmarks keyed by zero-based line number.
    bookmarks: BTreeMap<usize, String>,
    /// Collapsed folds, keyed by the line that stays visible.
    ///
    /// View state rather than text: it is not saved, not undoable and does not
    /// make the buffer dirty. It lives on the document rather than on the pane
    /// so that two panes showing the same file fold it the same way.
    folds: Folds,
}

impl Document {
    /// A new, empty, untitled buffer.
    pub fn untitled() -> Self {
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            storage: Box::new(RopeStorage::new()),
            path: None,
            cursor: 0,
            anchor: None,
            extra: Vec::new(),
            preferred_col: None,
            history: undo::History::default(),
            revision: 1,
            eol: Eol::Lf,
            encoding: Encoding::Utf8,
            bom: false,
            language: Language::Plain,
            scroll_top: 0,
            scroll_row: 0,
            scroll_left: 0,
            viewport_rows: 20,
            view_detached: false,
            disk_mtime: None,
            disk_len: None,
            externally_modified: false,
            indent: None,
            bookmarks: BTreeMap::new(),
            folds: Folds::new(),
        }
    }

    /// A buffer holding `text`, optionally backed by `path`.
    pub fn from_text(text: &str, path: Option<PathBuf>) -> Self {
        let mut doc = Self::untitled();
        doc.storage = Box::new(RopeStorage::from_text(text));
        doc.language = path
            .as_deref()
            .map(Language::from_path)
            .unwrap_or(Language::Plain);
        doc.path = path;
        doc
    }

    /// Stable identifier used by the UI and by async job bookkeeping.
    pub fn id(&self) -> usize {
        self.id
    }

    // ---------------------------------------------------------------- storage

    pub fn storage(&self) -> &dyn TextStorage {
        self.storage.as_ref()
    }

    pub fn len_chars(&self) -> usize {
        self.storage.len_chars()
    }

    pub fn line_count(&self) -> usize {
        self.storage.len_lines()
    }

    pub fn bookmarks(&self) -> &BTreeMap<usize, String> {
        &self.bookmarks
    }

    pub fn bookmark_caption(&self, line: usize) -> Option<&str> {
        self.bookmarks.get(&line).map(String::as_str)
    }

    /// Add a bookmark on `line`, or remove the one already there.
    ///
    /// Returns true when a bookmark is there afterwards. The change goes on the
    /// undo stack like any edit, so `Ctrl+Z` takes a bookmark back out again.
    pub fn toggle_bookmark(&mut self, line: usize) -> bool {
        if line >= self.line_count() {
            return false;
        }
        let before = self.bookmarks.get(&line).cloned();
        let after = match before {
            Some(_) => None,
            None => Some(String::new()),
        };
        self.apply_bookmark(undo::BookmarkChange {
            line,
            before,
            after,
        })
    }

    /// Add a bookmark and name it in one step.
    ///
    /// Adding and then renaming would be two transactions, and one `Ctrl+Z`
    /// would leave a bookmark with no name behind; this is the pair as the user
    /// performed it.
    pub fn add_bookmark(&mut self, line: usize, caption: String) -> bool {
        if line >= self.line_count() || self.bookmarks.contains_key(&line) {
            return false;
        }
        self.apply_bookmark(undo::BookmarkChange {
            line,
            before: None,
            after: Some(caption),
        })
    }

    pub fn set_bookmark_caption(&mut self, line: usize, caption: String) {
        let Some(before) = self.bookmarks.get(&line).cloned() else {
            return;
        };
        if before == caption {
            return;
        }
        self.apply_bookmark(undo::BookmarkChange {
            line,
            before: Some(before),
            after: Some(caption),
        });
    }

    /// Write one bookmark change and record it as an undoable step.
    ///
    /// The text revision is deliberately left alone: nothing in the document
    /// moved, so the lexer caches still hold.
    fn apply_bookmark(&mut self, change: undo::BookmarkChange) -> bool {
        match &change.after {
            Some(caption) => self.bookmarks.insert(change.line, caption.clone()),
            None => self.bookmarks.remove(&change.line),
        };
        let present = change.after.is_some();
        // A rename is told apart from a placement so the two do not fold into
        // one step: undoing the name someone typed should leave the bookmark
        // behind with the name it had, not take the bookmark away.
        let kind = match (&change.before, &change.after) {
            (Some(_), Some(_)) => undo::TxKind::BookmarkCaption,
            _ => undo::TxKind::Bookmark,
        };
        self.history.push(undo::Transaction {
            changes: Vec::new(),
            bookmark: Some(change),
            cursor_before: self.cursor,
            anchor_before: self.anchor,
            cursor_after: self.cursor,
            anchor_after: self.anchor,
            extra_before: self.extra.clone(),
            extra_after: self.extra.clone(),
            kind,
            time: std::time::Instant::now(),
        });
        present
    }

    // ------------------------------------------------------------------ folds

    /// The collapsed folds in this buffer.
    pub fn folds(&self) -> &Folds {
        &self.folds
    }

    pub fn is_line_hidden(&self, line: usize) -> bool {
        self.folds.is_hidden(line)
    }

    /// Fold the block `line` opens — or the selection, when it spans lines —
    /// and unfold it if it is already folded.
    ///
    /// `Some(true)` folded, `Some(false)` unfolded, `None` when there is no
    /// block to fold there. Not an undoable step and not a modification:
    /// folding moves no text, and `Ctrl+Z` should take back the last thing the
    /// user typed, not the last thing they looked at.
    pub fn toggle_fold(&mut self, line: usize, tab_width: usize) -> Option<bool> {
        let (start, end) = self.fold_span(line, tab_width)?;
        Some(self.toggle_span(start, end))
    }

    /// Fold or unfold exactly the block headed at `line`, ignoring the
    /// selection.
    ///
    /// This is what a click means. A pointer on a gutter marker or on the `⋯ n`
    /// that closes a block names that line, so re-reading the click as "the
    /// selection" would make the summary fold the selection instead of opening
    /// the block it belongs to — hiding more text than the one line the user
    /// pointed at, which is the opposite of what the button says.
    pub fn toggle_fold_line(&mut self, line: usize, tab_width: usize) -> Option<bool> {
        let end = folds::block_end(self.storage.as_ref(), line, tab_width)?;
        Some(self.toggle_span(line, end))
    }

    /// Close `start..=end`, or open it when it is already closed.
    fn toggle_span(&mut self, start: usize, end: usize) -> bool {
        if self.folds.remove(start) {
            return false;
        }
        self.folds.insert(start, end);
        // The caret cannot stay in a region that is no longer on screen — and
        // that goes for every secondary caret folded away with it.
        self.settle_cursor(false);
        self.settle_extra_carets(false);
        true
    }

    /// The lines a fold on `line` would cover: the selection when it spans more
    /// than one line, otherwise the block the line opens.
    ///
    /// The selection wins because it is the only way to fold a range that
    /// indentation cannot describe — a Lisp form, a list in YAML, a stretch of
    /// prose — and because a user who has just selected four lines and pressed
    /// the fold key means those four lines, not the block around them.
    pub fn fold_span(&self, line: usize, tab_width: usize) -> Option<(usize, usize)> {
        if let Some((first, last)) = self.selected_lines() {
            return Some((first, last));
        }
        let end = folds::block_end(self.storage.as_ref(), line, tab_width)?;
        Some((line, end))
    }

    /// First and last line of the selection, when it covers more than one.
    ///
    /// A selection that ends at the very start of a line does not include that
    /// line: dragging to the beginning of the next line selects up to the break
    /// before it, which is the reading every editor uses.
    fn selected_lines(&self) -> Option<(usize, usize)> {
        let range = self.selection()?;
        let first = self.storage.line_of_char(range.start);
        let mut last = self.storage.line_of_char(range.end);
        if last > first && range.end == self.storage.line_start(last) {
            last -= 1;
        }
        (last > first).then_some((first, last))
    }

    /// Collapse every block in the buffer, leaving one row per outermost block.
    ///
    /// Outermost only, because a fold hides what it contains: a block inside a
    /// collapsed one is already off the page, and asking for its end would walk
    /// the same lines again. That also keeps the scan linear — each line is read
    /// once to find a block's end and once to skip past it — where asking every
    /// line for its own block would be quadratic on a nested file.
    ///
    /// The result replaces whatever was folded before rather than joining it: a
    /// selection folded by hand covers lines no block describes, and keeping it
    /// would leave the file in a shape neither the user nor this command asked
    /// for.
    pub fn fold_all(&mut self, tab_width: usize) -> usize {
        let mut ranges = Vec::new();
        let line_count = self.storage.len_lines();
        let mut line = 0;
        while line < line_count {
            let end = folds::block_end(self.storage.as_ref(), line, tab_width);
            match end {
                Some(end) => {
                    ranges.push((line, end));
                    // The line after a block's last one is its closing brace,
                    // which opens nothing; skipping straight past the body is
                    // what makes this a single pass.
                    line = end + 1;
                }
                None => line += 1,
            }
        }
        let folded = ranges.len();
        self.folds.replace_all(ranges);
        self.settle_cursor(false);
        self.settle_extra_carets(false);
        folded
    }

    /// Expand every fold. Returns how many there were.
    pub fn unfold_all(&mut self) -> usize {
        let count = self.folds.len();
        self.folds.clear();
        count
    }

    /// Move a caret that has landed inside a collapsed fold back onto the page.
    ///
    /// Travelling down it continues after the fold, because that is where the
    /// motion was going; travelling up, and for a jump, it stops at the header,
    /// which is the line that stands for the hidden region.
    fn settle_cursor(&mut self, forward: bool) {
        let settled = self.settle_caret_pos(self.cursor, forward);
        if settled != self.cursor {
            self.cursor = settled;
            if forward {
                self.preferred_col = None;
            }
        }
    }

    /// Where a caret at `pos` belongs when its line is folded away.
    fn settle_caret_pos(&self, pos: usize, forward: bool) -> usize {
        let line = self.storage.line_of_char(pos);
        let Some((start, end)) = self.folds.covering(line) else {
            return pos;
        };
        let target = if forward {
            (end + 1).min(self.line_count().saturating_sub(1))
        } else {
            start
        };
        // A fold that runs to the end of the buffer has nowhere to continue to;
        // the header is still better than a line nobody can see.
        let target = if self.folds.is_hidden(target) {
            start
        } else {
            target
        };
        self.storage.line_start(target)
    }

    /// Where a caret belongs when its line is folded away.
    ///
    /// Public for the multi-cursor plumbing, which places carets directly
    /// rather than through a motion. The rules are `settle_cursor`'s:
    /// downward continues after the fold, upward stops on the header.
    pub fn settle_caret_position(&self, pos: usize, forward: bool) -> usize {
        self.settle_caret_pos(pos, forward)
    }

    /// Keep every secondary caret on a line that is on the page.
    ///
    /// The primary caret is settled wherever folds change; the others move by
    /// the same rules, or they end up editing text nobody can see.
    fn settle_extra_carets(&mut self, forward: bool) {
        if self.extra.is_empty() {
            return;
        }
        let mut extra = std::mem::take(&mut self.extra);
        for caret in &mut extra {
            caret.pos = self.settle_caret_pos(caret.pos, forward);
            if let Some(anchor) = caret.anchor {
                caret.anchor = Some(self.settle_caret_pos(anchor, forward));
            }
        }
        self.extra = normalise_carets(self.primary_caret(), extra, self.len_chars());
    }

    /// Drop folds that the text no longer has room for.
    ///
    /// Used after undo and redo, which replay a list of changes whose net
    /// effect on the line numbers is not known until they have all landed.
    /// A fold whose body has gone away is dropped rather than left pointing at
    /// the end of the buffer.
    fn prune_folds(&mut self) {
        let last = self.line_count().saturating_sub(1);
        let stale: Vec<usize> = self
            .folds
            .iter()
            .filter(|(_, end)| *end > last)
            .map(|(start, _)| start)
            .collect();
        for start in stale {
            self.folds.remove(start);
        }
        self.settle_cursor(false);
    }

    /// Keep the folds in step with one edit.
    ///
    /// A single edit can be followed exactly: the newline count says how many
    /// lines appeared or went, and where. A batch cannot — its edits are
    /// expressed against the pre-edit document and shift one another — so a
    /// batch that changes the line structure drops the folds instead of leaving
    /// them pointing at text that has moved.
    fn refold_after(&mut self, line: usize, col: usize, delta: isize, removes_content: bool) {
        if delta < 0 && col == 0 && removes_content {
            // A content-bearing removal that starts at column zero has taken
            // the header's own text with it: the fold dies rather than moving
            // onto the line the deletion joined, which opens nothing — or
            // opens something that was never folded.
            self.folds.remove(line);
        }
        if delta != 0 {
            self.folds.shift(line, col, delta, self.line_count());
            self.settle_cursor(false);
            self.settle_extra_carets(false);
        }
        // Even an edit that moves no line can gut a fold: deleting the
        // header's text leaves a fold headed by whatever that line now says.
        self.revalidate_headers(line, delta);
    }

    /// Re-check the folds whose header the edit touched.
    ///
    /// The model moves folds by line arithmetic and cannot know what the edit
    /// did to the header's text. Deleting a header's content — the whole line,
    /// or just the words on it — leaves a fold headed by a line that opens
    /// nothing: its marker shows on a line the user never folded. Only the
    /// lines the edit touched can be affected, so only folds headed inside
    /// that window are re-asked, which keeps an edit O(window) not O(file).
    fn revalidate_headers(&mut self, line: usize, delta: isize) {
        if self.folds.is_empty() {
            return;
        }
        let span = delta.unsigned_abs();
        let last = self.line_count().saturating_sub(1);
        let from = line.saturating_sub(span);
        let to = (line + span).min(last);
        if from > to {
            return;
        }
        let tab_width = self.indent.map(|style| style.width).unwrap_or(4);
        let stale: Vec<usize> = (from..=to)
            .filter_map(|header| self.folds.hidden_at(header).map(|_| header))
            .filter(|header| folds::block_end(self.storage.as_ref(), *header, tab_width).is_none())
            .collect();
        for header in stale {
            self.folds.remove(header);
        }
    }

    /// Refold after undo or redo replayed a transaction.
    ///
    /// One change is exact — it is the same edit the folds already followed,
    /// told forwards or backwards — so it shifts them. Several changes are a
    /// batch, whose edits are expressed against successive intermediate
    /// documents; shifting one by one would guess, so they clear, exactly as
    /// a forward batch does.
    fn refold_after_replay(&mut self, steps: Vec<(usize, usize, isize, bool)>) {
        match steps.as_slice() {
            [] => {}
            &[(line, col, delta, removes_content)] => {
                if delta < 0 && col == 0 && removes_content {
                    self.folds.remove(line);
                }
                self.folds.shift(line, col, delta, self.line_count());
                self.revalidate_headers(line, delta);
            }
            _ => self.folds.clear(),
        }
        self.settle_cursor(false);
        self.settle_extra_carets(false);
        self.prune_folds();
    }

    fn prune_bookmarks(&mut self) {
        let line_count = self.line_count();
        self.bookmarks.retain(|line, _| *line < line_count);
    }

    pub fn text(&self) -> String {
        self.storage.as_string()
    }

    pub fn line_text(&self, line: usize) -> String {
        self.storage.line_slice(line)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Cheap frozen snapshot for background work (search).
    pub fn snapshot(&self) -> Option<Snapshot> {
        self.storage.snapshot()
    }

    // ------------------------------------------------------------------ paths

    /// How this buffer indents, when its own text said.
    pub fn indent_style(&self) -> Option<crate::indent::IndentStyle> {
        self.indent
    }

    /// Record how this buffer indents, or clear it.
    pub fn set_indent_style(&mut self, style: Option<crate::indent::IndentStyle>) {
        self.indent = style;
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn set_path(&mut self, path: Option<PathBuf>) {
        self.language = path
            .as_deref()
            .map(Language::from_path)
            .unwrap_or(Language::Plain);
        self.path = path;
    }

    /// File name shown in tabs and the top bar.
    pub fn display_name(&self) -> String {
        match &self.path {
            Some(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.to_string_lossy().to_string()),
            None => "untitled".to_string(),
        }
    }

    /// Path relative to `base` when possible, for the status bar.
    pub fn display_path(&self, base: Option<&Path>) -> String {
        match &self.path {
            None => "[No Name]".to_string(),
            Some(p) => {
                if let Some(base) = base {
                    if let Ok(rel) = p.strip_prefix(base) {
                        return rel.to_string_lossy().to_string();
                    }
                }
                p.to_string_lossy().to_string()
            }
        }
    }

    // -------------------------------------------------------------- metadata

    pub fn eol(&self) -> Eol {
        self.eol
    }

    pub fn set_eol(&mut self, eol: Eol) {
        self.eol = eol;
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    pub fn bom(&self) -> bool {
        self.bom
    }

    pub fn set_encoding(&mut self, encoding: Encoding, bom: bool) {
        self.encoding = encoding;
        self.bom = bom;
    }

    pub fn language(&self) -> Language {
        self.language
    }

    pub fn disk_mtime(&self) -> Option<SystemTime> {
        self.disk_mtime
    }

    pub fn set_disk_meta(&mut self, mtime: Option<SystemTime>, len: Option<u64>) {
        self.disk_mtime = mtime;
        self.disk_len = len;
        self.externally_modified = false;
    }

    pub fn disk_len(&self) -> Option<u64> {
        self.disk_len
    }

    pub fn externally_modified(&self) -> bool {
        self.externally_modified
    }

    pub fn set_externally_modified(&mut self, value: bool) {
        self.externally_modified = value;
    }

    // -------------------------------------------------------------- viewport

    pub fn scroll_top(&self) -> usize {
        self.scroll_top
    }

    /// Set the first visible line, discarding any sub-row offset.
    ///
    /// Anything that jumps the view to a *line* — a goto, a search result, a
    /// re-centring — means "start at the top of this line", so the offset is
    /// cleared rather than left pointing into the middle of it.
    pub fn set_scroll_top(&mut self, value: usize) {
        self.scroll_top = value.min(self.line_count().saturating_sub(1));
        self.scroll_row = 0;
    }

    /// First visible visual row within [`scroll_top`](Self::scroll_top).
    pub fn scroll_row(&self) -> usize {
        self.scroll_row
    }

    /// Set the sub-row offset without touching the top line.
    pub fn set_scroll_row(&mut self, value: usize) {
        self.scroll_row = value;
    }

    /// Set both halves of the viewport top in one step.
    pub fn set_view_top(&mut self, top: usize, row: usize) {
        self.set_scroll_top(top);
        self.scroll_row = row;
    }

    pub fn scroll_left(&self) -> usize {
        self.scroll_left
    }

    pub fn set_scroll_left(&mut self, value: usize) {
        self.scroll_left = value;
    }

    /// True when the view was scrolled away from the cursor and must not be
    /// snapped back until the cursor moves again.
    pub fn view_detached(&self) -> bool {
        self.view_detached
    }

    /// Freeze the viewport where it is, independently of the cursor.
    ///
    /// Called by the scroll gestures. The renderer stops adjusting
    /// [`scroll_top`](Self::scroll_top) and [`scroll_left`](Self::scroll_left)
    /// until a cursor movement calls [`attach_view`](Self::attach_view).
    pub fn detach_view(&mut self) {
        self.view_detached = true;
    }

    /// Let the view follow the cursor again.
    pub fn attach_view(&mut self) {
        self.view_detached = false;
    }

    /// Width of the widest line among the rows currently on screen.
    ///
    /// This is where horizontal scrolling stops: past this column every visible
    /// cell is blank.
    ///
    /// It deliberately measures the *visible* rows rather than the whole
    /// buffer. Scanning every line to answer "how wide is this document" costs
    /// seconds on a large file — eighteen million lines take about eight — so
    /// the first scroll after loading would freeze the UI to learn about text
    /// the user cannot see. Twenty rows are cheap enough to measure every frame.
    pub fn visible_width(&self, tab_width: usize, rows: usize) -> usize {
        let mut line = self.scroll_top;
        let total = self.storage.len_lines();
        let mut widest = 0usize;
        // `rows` *visible* lines, which is more lines than there are rows once
        // some of them are folded away.
        let mut seen = 0usize;
        while line < total && seen < rows.max(1) {
            if self.folds.is_hidden(line) {
                line += 1;
                continue;
            }
            seen += 1;
            let text = self.storage.line_slice(line);
            let len = text.chars().count();
            // Past the limit, measure by character count: expanding a huge line
            // would cost a full scan, and the count is a lower bound that only
            // tab inflation can exceed.
            let width = if len < WHOLE_LINE_LIMIT {
                motion::display_width(&text, 0, tab_width)
            } else {
                len
            };
            widest = widest.max(width);
            line += 1;
        }
        widest
    }

    /// Visual rows occupied by `line` when wrapped at `wrap_width`.
    pub fn line_height(&self, line: usize, wrap_width: Option<usize>, tab_width: usize) -> usize {
        let mut cache = LayoutCache::with_folds(wrap_width, tab_width, &self.folds);
        cache.height(self.storage.as_ref(), line)
    }

    /// Line of the last visual row the viewport shows.
    ///
    /// With wrapping on this is not `scroll_top + rows`: a single line can fill
    /// the window, so the status bar cannot tell whether the caret is on screen
    /// by comparing line numbers alone.
    pub fn last_visible_line(
        &self,
        wrap_width: Option<usize>,
        tab_width: usize,
        rows: usize,
    ) -> usize {
        let mut cache = LayoutCache::with_folds(wrap_width, tab_width, &self.folds);
        cache
            .row_at(
                self.storage.as_ref(),
                self.scroll_top,
                self.scroll_row,
                rows.max(1).saturating_sub(1),
            )
            .map(|(line, _)| line)
            .unwrap_or_else(|| self.line_count().saturating_sub(1))
    }

    // ---------------------------------------------------------------- cursor

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Move the cursor, clearing any selection and any secondary carets.
    pub fn set_cursor(&mut self, idx: usize) {
        self.cursor = idx.min(self.len_chars());
        self.anchor = None;
        self.preferred_col = None;
        self.extra.clear();
        self.attach_view();
        // A jump can name a line that is folded away — a bookmark, a search
        // match, a go-to-line. Asking to go there is asking to see it, so the
        // fold that hides it opens rather than the caret landing on its header
        // and the line staying invisible.
        self.reveal_cursor();
    }

    /// Open the fold that hides the cursor, if one does.
    fn reveal_cursor(&mut self) {
        self.reveal_at(self.cursor);
    }

    /// Open the fold that hides `pos`, if one does.
    fn reveal_at(&mut self, pos: usize) {
        let line = self.storage.line_of_char(pos);
        if let Some((start, _)) = self.folds.covering(line) {
            self.folds.remove(start);
        }
    }

    /// Move the cursor while keeping the anchor (used by mouse drags).
    pub fn set_cursor_extending(&mut self, idx: usize) {
        if self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        self.cursor = idx.min(self.len_chars());
        self.extra.clear();
        self.attach_view();
    }

    pub fn anchor(&self) -> Option<usize> {
        self.anchor
    }

    pub fn preferred_col(&self) -> Option<usize> {
        self.preferred_col
    }

    /// Cursor position as zero-based `(line, column_in_chars)`.
    pub fn cursor_line_col(&self) -> (usize, usize) {
        let line = self.storage.line_of_char(self.cursor);
        let start = self.storage.line_start(line);
        (line, self.cursor.saturating_sub(start))
    }

    /// Cursor position as one-based `(line, column_in_chars)` for display.
    pub fn cursor_line_col_1(&self) -> (usize, usize) {
        let (l, c) = self.cursor_line_col();
        (l + 1, c + 1)
    }

    /// Apply a motion, optionally extending the selection.
    pub fn move_cursor(&mut self, motion: Motion, extend: bool, ctx: MotionCtx) {
        // Direction of the primary selection before the motion. Secondary
        // carets are aligned to it so that every caret advances from the same
        // edge of its own selection; a caret whose cursor sits on the opposite
        // edge would otherwise move the wrong way and the group would drift.
        let backward = self.primary_caret().is_backward();
        let before = self.cursor;
        let (next, col) = motion::apply(
            self.storage.as_ref(),
            self.cursor,
            motion,
            ctx,
            self.preferred_col,
        );
        // A motion that is not vertical clears the remembered column.
        self.preferred_col = match motion {
            Motion::Up | Motion::Down | Motion::PageUp | Motion::PageDown => col,
            _ => None,
        };
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
            self.cursor = next;
        } else {
            self.cursor = next;
            self.anchor = None;
        }
        // Landing inside a collapsed fold would move the caret somewhere the
        // user cannot see. Downward the motion carries on past the fold, upward
        // it stops on the header: in both cases it goes where the eye went.
        self.settle_cursor(self.cursor > before);
        // A motion is the user taking the cursor somewhere, so the view stops
        // being detached and follows it again.
        self.attach_view();

        // Secondary carets follow the same motion, each keeping its own column.
        // Each is settled by the same rule the primary was, or a motion into a
        // folded region parks a caret on a line nobody can see.
        if !self.extra.is_empty() {
            let forward = self.cursor > before;
            let mut moved = Vec::with_capacity(self.extra.len());
            for caret in &self.extra {
                let aligned = caret.aligned_with(backward);
                let (pos, _) = motion::apply(self.storage.as_ref(), aligned.pos, motion, ctx, None);
                let pos = self.settle_caret_pos(pos, forward);
                moved.push(if extend {
                    Caret {
                        pos,
                        anchor: Some(aligned.anchor.unwrap_or(aligned.pos)),
                    }
                } else {
                    Caret::at(pos)
                });
            }
            self.set_extra_carets(moved);
        }
    }

    // ------------------------------------------------------------- selection

    /// Normalised selection range, if a non-empty selection exists.
    pub fn selection(&self) -> Option<Range<usize>> {
        let anchor = self.anchor?;
        if anchor == self.cursor {
            return None;
        }
        Some(if anchor < self.cursor {
            anchor..self.cursor
        } else {
            self.cursor..anchor
        })
    }

    pub fn has_selection(&self) -> bool {
        self.selection().is_some()
    }

    pub fn selected_text(&self) -> String {
        match self.selection() {
            Some(r) => self.storage.slice_chars(r.start, r.end),
            None => String::new(),
        }
    }

    pub fn select_all(&mut self) {
        if self.len_chars() == 0 {
            return;
        }
        self.anchor = Some(0);
        self.cursor = self.len_chars();
        self.extra.clear();
        self.attach_view();
    }

    pub fn select_range(&mut self, range: Range<usize>) {
        self.anchor = Some(range.start.min(self.len_chars()));
        self.cursor = range.end.min(self.len_chars());
        self.preferred_col = None;
        self.extra.clear();
        // A jump can name a line that is folded away — a search match above
        // all. Asking to go there is asking to see it, so the fold that hides
        // it opens rather than the caret landing on a line with no rows. Both
        // ends are revealed: a match can span the fold's header, leaving its
        // start hidden while its end sits on a visible line.
        self.reveal_at(self.cursor);
        self.reveal_at(self.anchor.unwrap_or(self.cursor));
        self.attach_view();
    }

    /// Set the primary caret's selection without disturbing secondary carets.
    ///
    /// Used by "add cursor at next occurrence", which needs to select the word
    /// under the cursor while keeping the cursors already stacked.
    pub fn set_primary_selection(&mut self, range: Range<usize>) {
        let len = self.len_chars();
        self.anchor = Some(range.start.min(len));
        self.cursor = range.end.min(len);
        self.preferred_col = None;
        self.attach_view();
    }

    /// Move the cursor to `pos` with `anchor` as the other end of the
    /// selection, keeping the direction implied by the two positions.
    ///
    /// Unlike [`set_primary_selection`](Self::set_primary_selection) this does
    /// not normalise the range, so a drag upwards leaves the cursor on the
    /// upper edge — which is where the next arrow key moves from.
    pub fn set_selection(&mut self, pos: usize, anchor: usize) {
        let len = self.len_chars();
        self.cursor = pos.min(len);
        self.anchor = Some(anchor.min(len));
        self.preferred_col = None;
        self.extra.clear();
        self.attach_view();
    }

    pub fn clear_selection(&mut self) {
        self.anchor = None;
    }

    // ----------------------------------------------------------------- carets

    /// The primary caret.
    pub fn primary_caret(&self) -> Caret {
        Caret {
            pos: self.cursor,
            anchor: self.anchor,
        }
    }

    /// Secondary carets, sorted by position.
    pub fn extra_carets(&self) -> &[Caret] {
        &self.extra
    }

    /// Every caret, primary included, sorted by position.
    pub fn carets(&self) -> Vec<Caret> {
        let mut all = Vec::with_capacity(self.extra.len() + 1);
        all.push(self.primary_caret());
        all.extend_from_slice(&self.extra);
        all.sort_by_key(|c| c.pos);
        all
    }

    /// Number of carets, always at least one.
    pub fn caret_count(&self) -> usize {
        self.extra.len() + 1
    }

    pub fn has_multiple_carets(&self) -> bool {
        !self.extra.is_empty()
    }

    /// Every non-empty selection, ascending. Used by the renderer.
    pub fn selections(&self) -> Vec<Range<usize>> {
        let mut out: Vec<Range<usize>> = Vec::with_capacity(self.extra.len() + 1);
        out.extend(self.selection());
        out.extend(self.extra.iter().filter_map(Caret::selection));
        out.sort_by_key(|r| r.start);
        out
    }

    /// Replace the secondary carets, dropping any that collide with the
    /// primary caret or with each other.
    pub fn set_extra_carets(&mut self, extra: Vec<Caret>) {
        self.extra = normalise_carets(self.primary_caret(), extra, self.len_chars());
    }

    /// Add a secondary caret. Returns `false` when it was rejected because it
    /// coincides with, or overlaps, an existing caret.
    pub fn add_caret(&mut self, caret: Caret) -> bool {
        let mut next = self.extra.clone();
        next.push(caret);
        let normalised = normalise_carets(self.primary_caret(), next, self.len_chars());
        if normalised.len() == self.extra.len() {
            return false;
        }
        self.extra = normalised;
        true
    }

    /// Remove the secondary caret at `pos`, if any. Returns whether one was
    /// removed.
    pub fn remove_caret_at(&mut self, pos: usize) -> bool {
        let before = self.extra.len();
        self.extra.retain(|c| c.pos != pos);
        self.extra.len() != before
    }

    /// Drop every secondary caret, keeping the primary one.
    pub fn collapse_carets(&mut self) {
        self.extra.clear();
    }

    /// The caret covering `idx`: either its selection contains the position, or
    /// it is a collapsed caret sitting exactly there.
    ///
    /// `Range::contains` is unusable here: a collapsed caret's span is empty,
    /// and an empty range contains nothing.
    pub fn caret_at(&self, idx: usize) -> Option<Caret> {
        self.carets()
            .into_iter()
            .find(|caret| match caret.selection() {
                Some(sel) => sel.start <= idx && idx < sel.end,
                None => caret.pos == idx,
            })
    }

    /// Highest offset touched by any caret; used to place the next occurrence.
    pub fn max_caret_end(&self) -> usize {
        self.carets()
            .iter()
            .map(|c| c.span().end)
            .max()
            .unwrap_or(self.cursor)
    }

    /// The word under the cursor (used for bracket matching / word count).
    pub fn word_at_cursor(&self) -> String {
        let line = self.storage.line_of_char(self.cursor);
        let start = self.storage.line_start(line);
        let text = self.storage.line_slice(line);
        let col = self.cursor.saturating_sub(start);
        let chars: Vec<char> = text.chars().collect();
        if col >= chars.len() {
            return String::new();
        }
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let mut lo = col;
        while lo > 0 && is_word(chars[lo - 1]) {
            lo -= 1;
        }
        let mut hi = col;
        while hi < chars.len() && is_word(chars[hi]) {
            hi += 1;
        }
        chars[lo..hi].iter().collect()
    }

    // --------------------------------------------------------------- editing

    /// Replace `start..end` with `text`, recording an undoable transaction.
    ///
    /// Returns `true` when the document actually changed.
    pub fn replace_range(&mut self, start: usize, end: usize, text: &str, kind: TxKind) -> bool {
        let len = self.len_chars();
        let start = start.min(len);
        let end = end.clamp(start, len);
        let removed = self.storage.slice_chars(start, end);
        if removed == text {
            // No-op edit: still move the cursor to the end of the "new" text.
            self.cursor = start + text.chars().count();
            self.anchor = None;
            self.attach_view();
            return false;
        }

        let cursor_before = self.cursor;
        let anchor_before = self.anchor;
        let extra_before = std::mem::take(&mut self.extra);

        // Read before the text moves: a fold above the edit has to travel with
        // it, and how far is the number of line breaks that appeared or went.
        let changed_line = self.storage.line_of_char(start);
        let changed_col = start - self.storage.line_start(changed_line);
        let line_delta =
            text.matches('\n').count() as isize - removed.matches('\n').count() as isize;
        let removes_content = removed.chars().any(|c| !c.is_whitespace());

        if !removed.is_empty() {
            self.storage.remove(start, end);
        }
        if !text.is_empty() {
            self.storage.insert(start, text);
        }

        let cursor_after = start + text.chars().count();
        self.cursor = cursor_after;
        self.anchor = None;
        self.preferred_col = None;
        self.attach_view();
        self.revision += 1;

        self.history.push(undo::Transaction {
            changes: vec![undo::Change {
                start,
                removed,
                inserted: text.to_string(),
            }],
            bookmark: None,
            cursor_before,
            anchor_before,
            cursor_after,
            anchor_after: None,
            extra_before,
            extra_after: Vec::new(),
            kind,
            time: std::time::Instant::now(),
        });
        self.prune_bookmarks();
        self.refold_after(changed_line, changed_col, line_delta, removes_content);
        true
    }

    /// Insert text at the cursor, replacing the selection if there is one.
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let kind = if text.contains('\n') {
            TxKind::Other
        } else {
            TxKind::Insert
        };
        match self.selection() {
            Some(sel) => {
                self.replace_range(sel.start, sel.end, text, kind);
            }
            None => {
                let c = self.cursor;
                self.replace_range(c, c, text, kind);
            }
        }
    }

    /// The indentation a new line at `at` should inherit.
    ///
    /// Empty when the position sits inside the line's own indentation, or on a
    /// blank line: duplicating it there would be surprising, since the caret is
    /// already where the next line should start.
    pub fn indent_at(&self, at: usize) -> String {
        let line = self.storage.line_of_char(at);
        let start = self.storage.line_start(line);
        let before = self.storage.slice_chars(start, at);
        if before.trim().is_empty() {
            return String::new();
        }
        before
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect()
    }

    /// Insert a newline, keeping the current indentation (auto-indent).
    pub fn insert_newline(&mut self) {
        let indent = self.indent_at(self.cursor);
        let text = format!("\n{indent}");
        self.insert_text(&text);
    }

    /// Delete the selection, or the grapheme before the cursor.
    pub fn backspace(&mut self) {
        if let Some(sel) = self.selection() {
            self.replace_range(sel.start, sel.end, "", TxKind::Other);
            return;
        }
        if self.cursor == 0 {
            return;
        }
        let start = motion::prev_grapheme(self.storage.as_ref(), self.cursor);
        self.replace_range(start, self.cursor, "", TxKind::DeleteBack);
    }

    /// Delete the selection, or the grapheme after the cursor.
    pub fn delete_forward(&mut self) {
        if let Some(sel) = self.selection() {
            self.replace_range(sel.start, sel.end, "", TxKind::Other);
            return;
        }
        if self.cursor >= self.len_chars() {
            return;
        }
        let end = motion::next_grapheme(self.storage.as_ref(), self.cursor);
        self.replace_range(self.cursor, end, "", TxKind::DeleteForward);
    }

    /// Delete an explicit range (used by cut and by word deletion).
    pub fn delete_range(&mut self, range: Range<usize>) {
        let start = range.start.min(self.len_chars());
        let end = range.end.clamp(start, self.len_chars());
        if start == end {
            return;
        }
        self.cursor = start;
        self.anchor = None;
        self.replace_range(start, end, "", TxKind::Other);
    }

    /// Apply several edits as one undoable transaction.
    ///
    /// Edits are applied from the highest offset downwards so that every range
    /// is expressed in the pre-edit coordinate system, then stored in ascending
    /// order. This is what makes "replace all" a single undo step without
    /// copying the whole document.
    ///
    /// Secondary carets are dropped: a batch edit shifts offsets in a way only
    /// the caller can map, and silently leaving stale positions behind would
    /// put carets in the wrong place.
    pub fn apply_batch(&mut self, edits: Vec<Edit>, cursor_after: usize) -> bool {
        self.apply_edits(edits, Caret::at(cursor_after), Vec::new(), TxKind::Other)
    }

    /// Apply one edit per caret as a single undoable transaction.
    ///
    /// Each caret ends up immediately after the text it inserted, so a deletion
    /// leaves it at the deletion point and a replacement at the end of the new
    /// text. Carets that collapse onto each other are merged.
    pub fn apply_caret_edits(&mut self, edits: Vec<CaretEdit>, kind: TxKind) -> bool {
        if edits.is_empty() {
            return false;
        }
        let len = self.len_chars();
        let mut sorted = edits;
        sorted.sort_by_key(|e| e.range.start);

        // Post-edit caret positions. Every edit below a caret shifts it by the
        // difference between what was inserted and what was removed.
        let mut shift: isize = 0;
        let mut placed: Vec<(Caret, bool)> = Vec::with_capacity(sorted.len());
        let mut plain: Vec<Edit> = Vec::with_capacity(sorted.len());
        for edit in &sorted {
            let start = edit.range.start.min(len);
            let end = edit.range.end.clamp(start, len);
            let inserted = edit.text.chars().count();
            let place = |back: usize| {
                let back = back.min(inserted);
                (start as isize + shift + (inserted - back) as isize).max(0) as usize
            };
            let pos = place(edit.caret_back);
            let anchor = edit.anchor_back.map(place);
            if edit.places_caret {
                placed.push((Caret { pos, anchor }, edit.primary));
            }
            shift += inserted as isize - (end - start) as isize;
            plain.push(Edit::replace(edit.range.clone(), edit.text.clone()));
        }

        let primary = placed
            .iter()
            .find(|(_, is_primary)| *is_primary)
            .map(|(caret, _)| *caret)
            .unwrap_or_else(|| Caret::at(self.cursor));
        let extra: Vec<Caret> = placed
            .iter()
            .filter(|(_, is_primary)| !*is_primary)
            .map(|(caret, _)| *caret)
            .collect();

        self.apply_edits(plain, primary, extra, kind)
    }

    /// Shared batch implementation: apply bottom-up, then place the carets.
    fn apply_edits(
        &mut self,
        edits: Vec<Edit>,
        primary_after: Caret,
        extra_after: Vec<Caret>,
        kind: TxKind,
    ) -> bool {
        if edits.is_empty() {
            return false;
        }
        let cursor_before = self.cursor;
        let anchor_before = self.anchor;
        let extra_before = self.extra.clone();

        let mut sorted = edits;
        sorted.sort_by_key(|e| e.range.start);

        let mut changes = Vec::with_capacity(sorted.len());
        // Where each edit stood before the text moved, for the folds. Recorded
        // here because after the loop there is no pre-edit document left to ask.
        let mut fold_steps: Vec<(usize, usize, isize, bool)> = Vec::new();
        for edit in sorted.iter().rev() {
            let start = edit.range.start.min(self.len_chars());
            let end = edit.range.end.clamp(start, self.len_chars());
            let removed = self.storage.slice_chars(start, end);
            if removed == edit.text {
                continue;
            }
            let delta =
                edit.text.matches('\n').count() as isize - removed.matches('\n').count() as isize;
            if delta != 0 {
                let line = self.storage.line_of_char(start);
                let col = start - self.storage.line_start(line);
                let removes_content = removed.chars().any(|c| !c.is_whitespace());
                fold_steps.push((line, col, delta, removes_content));
            }
            if !removed.is_empty() {
                self.storage.remove(start, end);
            }
            if !edit.text.is_empty() {
                self.storage.insert(start, &edit.text);
            }
            changes.push(undo::Change {
                start,
                removed,
                inserted: edit.text.clone(),
            });
        }

        if changes.is_empty() {
            // The text did not change, but the caller may still have asked for
            // the carets to move — typing a closing bracket over the one that is
            // already there is exactly that, and it is expressed as replacing
            // the bracket with itself. A move is not an edit, so nothing goes on
            // the undo stack; returning false says the text is unchanged.
            let len = self.len_chars();
            self.cursor = primary_after.pos.min(len);
            self.anchor = primary_after.anchor.map(|a| a.min(len));
            self.set_extra_carets(extra_after);
            self.preferred_col = None;
            self.attach_view();
            return false;
        }
        changes.reverse();

        let len = self.len_chars();
        self.cursor = primary_after.pos.min(len);
        self.anchor = primary_after.anchor.map(|a| a.min(len));
        self.set_extra_carets(extra_after);
        self.preferred_col = None;
        self.attach_view();
        self.revision += 1;

        // A batch is expressed against the pre-edit document, so its edits
        // shift one another and there is no single line to hang a fold on. One
        // edit is still exact — Enter, backspace and a paste all arrive here —
        // so a single edit moves the folds and a real batch drops them: a fold
        // hiding the wrong lines is worse than no fold.
        let extra_after = self.extra.clone();
        self.history.push(undo::Transaction {
            changes,
            bookmark: None,
            cursor_before,
            anchor_before,
            cursor_after: self.cursor,
            anchor_after: self.anchor,
            extra_before,
            extra_after,
            kind,
            time: std::time::Instant::now(),
        });
        self.prune_bookmarks();
        match fold_steps.as_slice() {
            [] => {}
            &[(line, col, delta, removes_content)] => {
                if delta < 0 && col == 0 && removes_content {
                    self.folds.remove(line);
                }
                self.folds.shift(line, col, delta, self.line_count());
                self.revalidate_headers(line, delta);
            }
            _ => self.folds.clear(),
        }
        self.settle_cursor(false);
        self.settle_extra_carets(false);
        true
    }

    // ------------------------------------------------------------------ undo

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// Undo one transaction. Returns `false` when there is nothing to undo.
    ///
    /// Changes are stored in ascending order and were applied from the end of
    /// the document backwards, so undo replays them forwards (lowest offset
    /// first) and redo replays them backwards.
    pub fn undo(&mut self) -> bool {
        let Some(tx) = self.history.undo() else {
            return false;
        };
        // Undo is the forward edit told backwards: what was inserted goes
        // away, what was removed comes back, and the folds — which already
        // followed the forward edit — are told the reversal. The anchor is
        // the change's own start, which neither the insertion nor its undo
        // moves, and the delta is the newline count with the sign flipped.
        // `removes_content` is what the undo itself deletes: the text the
        // forward edit inserted.
        let mut fold_steps: Vec<(usize, usize, isize, bool)> = Vec::new();
        for change in tx.changes.iter() {
            let inserted_len = change.len_inserted();
            if inserted_len > 0 {
                self.storage
                    .remove(change.start, change.start + inserted_len);
            }
            if !change.removed.is_empty() {
                self.storage.insert(change.start, &change.removed);
            }
            let delta = change.removed.matches('\n').count() as isize
                - change.inserted.matches('\n').count() as isize;
            if delta != 0 {
                let line = self.storage.line_of_char(change.start);
                let col = change.start - self.storage.line_start(line);
                let removes_content = change.inserted.chars().any(|c| !c.is_whitespace());
                fold_steps.push((line, col, delta, removes_content));
            }
        }
        if let Some(mark) = &tx.bookmark {
            self.restore_bookmark(mark.line, &mark.before);
        }
        self.cursor = tx.cursor_before.min(self.len_chars());
        self.anchor = tx.anchor_before;
        self.set_extra_carets(tx.extra_before);
        self.preferred_col = None;
        self.attach_view();
        self.revision += 1;
        self.prune_bookmarks();
        self.refold_after_replay(fold_steps);
        true
    }

    /// Redo one transaction. Returns `false` when there is nothing to redo.
    pub fn redo(&mut self) -> bool {
        let Some(tx) = self.history.redo() else {
            return false;
        };
        // Redo replays the forward edit, so the folds are told exactly what
        // told them the first time: the same anchor, the same delta, and the
        // same removal.
        let mut fold_steps: Vec<(usize, usize, isize, bool)> = Vec::new();
        for change in tx.changes.iter().rev() {
            let removed_len = change.len_removed();
            if removed_len > 0 {
                self.storage
                    .remove(change.start, change.start + removed_len);
            }
            if !change.inserted.is_empty() {
                self.storage.insert(change.start, &change.inserted);
            }
            let delta = change.inserted.matches('\n').count() as isize
                - change.removed.matches('\n').count() as isize;
            if delta != 0 {
                let line = self.storage.line_of_char(change.start);
                let col = change.start - self.storage.line_start(line);
                let removes_content = change.removed.chars().any(|c| !c.is_whitespace());
                fold_steps.push((line, col, delta, removes_content));
            }
        }
        if let Some(mark) = &tx.bookmark {
            self.restore_bookmark(mark.line, &mark.after);
        }
        self.cursor = tx.cursor_after.min(self.len_chars());
        self.anchor = tx.anchor_after;
        self.set_extra_carets(tx.extra_after);
        self.preferred_col = None;
        self.attach_view();
        self.revision += 1;
        self.prune_bookmarks();
        self.refold_after_replay(fold_steps);
        true
    }

    /// Put one line's bookmark back the way `state` says it was.
    fn restore_bookmark(&mut self, line: usize, state: &Option<String>) {
        match state {
            Some(caption) => {
                self.bookmarks.insert(line, caption.clone());
            }
            None => {
                self.bookmarks.remove(&line);
            }
        }
    }

    // ----------------------------------------------------------------- dirty

    /// True when the buffer differs from the last saved state.
    pub fn is_modified(&self) -> bool {
        self.history.is_dirty()
    }

    /// Record that the current content is on disk.
    pub fn mark_saved(&mut self) {
        self.history.mark_saved();
    }

    /// Force the dirty flag (used after a failed write or a reload).
    pub fn invalidate_save_point(&mut self) {
        self.history.invalidate_save_point();
    }

    /// The current save epoch, captured when an asynchronous save starts.
    pub fn save_epoch(&self) -> usize {
        self.history.epoch()
    }

    /// Mark saved as of a captured epoch rather than as of now.
    ///
    /// Used by an asynchronous save: the bytes on disk are the text as it was
    /// when the save started, so anything typed since is still unsaved.
    pub fn mark_saved_at(&mut self, epoch: usize) {
        self.history.mark_saved_at(epoch);
    }

    /// Apply the configured undo caps.
    ///
    /// The limits live on the document rather than being read from `Config` at
    /// each push so that a document restored from recovery or built by a worker
    /// thread still honours them, and so the buffer does not have to reach back
    /// into the application for a number it needs on every keystroke.
    pub fn set_history_limits(&mut self, entries: usize, megabytes: usize) {
        self.history
            .set_limits(entries.max(1), megabytes.saturating_mul(1024 * 1024).max(1));
    }

    /// Replace the whole content without creating undo history (used by
    /// reload-from-disk).
    pub fn reset_contents(&mut self, text: &str) {
        self.storage = Box::new(RopeStorage::from_text(text));
        self.cursor = self.cursor.min(self.storage.len_chars());
        self.anchor = None;
        self.extra.clear();
        // A reload keeps the document's history budget: the limits are a
        // property of the document, not of the text that happens to be in it.
        let (entries, bytes) = self.history.limits();
        self.history = undo::History::new(entries, bytes);
        // The folds described text that no longer exists.
        self.folds.clear();
        self.revision += 1;
        self.attach_view();
    }

    // ------------------------------------------------------------ navigation

    /// Move the cursor to the start of `line` (zero-based).
    pub fn goto_line(&mut self, line: usize) {
        let line = line.min(self.line_count().saturating_sub(1));
        self.set_cursor(self.storage.line_start(line));
        self.center_scroll(line);
    }

    /// Scroll so the cursor is centred, without touching the cursor or the
    /// selection.
    ///
    /// Search jumps select the match and then only need the view to follow;
    /// using [`Document::goto_line`] there would collapse the selection onto
    /// the first column and lose the match.
    pub fn scroll_to_cursor(&mut self) {
        let line = self.storage.line_of_char(self.cursor);
        self.center_scroll(line);
    }

    /// Move the cursor to a zero-based line and column.
    pub fn goto_line_col(&mut self, line: usize, col: usize) {
        self.place_cursor(line, col);
        let line = self.storage.line_of_char(self.cursor);
        self.center_scroll(line);
    }

    /// Put the caret at a zero-based line and column without moving the view.
    ///
    /// A jump centres its line, which is right for a jump and wrong for a
    /// reload: the text changed underneath the viewport, and the viewport did
    /// not. Clamping happens here rather than at the call site because a
    /// reloaded file is very often shorter than the one it replaced.
    pub fn place_cursor(&mut self, line: usize, col: usize) {
        let line = line.min(self.line_count().saturating_sub(1));
        let start = self.storage.line_start(line);
        let len = self.storage.line_slice(line).chars().count();
        self.set_cursor(start + col.min(len));
    }

    /// Number of rows the UI last gave this buffer. Used to centre jumps.
    pub fn viewport_rows(&self) -> usize {
        self.viewport_rows
    }

    pub fn set_viewport_rows(&mut self, rows: usize) {
        self.viewport_rows = rows.max(1);
    }

    fn center_scroll(&mut self, line: usize) {
        let rows = self.viewport_rows;
        self.scroll_top = line.saturating_sub(rows / 2);
        // A jump lands on the top of a line, not halfway down whatever line the
        // view was scrolled into before it.
        self.scroll_row = 0;
    }

    /// Statistics shown by the word count command.
    pub fn statistics(&self) -> DocumentStats {
        let text = self.storage.as_string();
        let words = text.split_whitespace().count();
        let chars = text.chars().count();
        let lines = self.storage.len_lines();
        let bytes = text.len();
        DocumentStats {
            words,
            chars,
            lines,
            bytes,
        }
    }
}

/// Clamp, sort and de-duplicate secondary carets.
///
/// A caret is dropped when it collides with the primary caret or with one
/// already accepted. Overlap is rejected rather than merged because two carets
/// whose selections intersect cannot be edited in one batch: their edits would
/// have to be applied to a shared range.
fn normalise_carets(primary: Caret, extra: Vec<Caret>, len: usize) -> Vec<Caret> {
    let clamp = |c: Caret| Caret {
        pos: c.pos.min(len),
        anchor: c.anchor.map(|a| a.min(len)),
    };
    let primary = clamp(primary);
    let mut out: Vec<Caret> = Vec::with_capacity(extra.len());
    for caret in extra.into_iter().map(clamp) {
        if caret.pos == primary.pos {
            continue;
        }
        if overlaps(&caret, &primary) {
            continue;
        }
        if out.iter().any(|kept| overlaps(&caret, kept)) {
            continue;
        }
        out.push(caret);
    }
    out.sort_by_key(|c| c.pos);
    out
}

/// True when two carets cannot coexist: their selections intersect, or one is
/// a collapsed caret inside the other's selection (or on its edge).
fn overlaps(a: &Caret, b: &Caret) -> bool {
    let (a0, a1) = (a.span().start, a.span().end);
    let (b0, b1) = (b.span().start, b.span().end);
    if a0 == a1 && b0 == b1 {
        return a0 == b0;
    }
    if a0 == a1 {
        return b0 <= a0 && a0 <= b1;
    }
    if b0 == b1 {
        return a0 <= b0 && b0 <= a1;
    }
    a0 < b1 && b0 < a1
}

/// Document statistics for the word count command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentStats {
    pub words: usize,
    pub chars: usize,
    pub lines: usize,
    pub bytes: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Document {
        Document::from_text(text, None)
    }

    #[test]
    fn movement_aligns_carets_that_disagree_about_direction() {
        let mut d = doc("abc xabcdd");
        d.set_cursor(3);
        d.set_cursor_extending(0); // backwards: cursor on 'a', anchor after 'c'
        assert!(d.primary_caret().is_backward());
        d.add_caret(Caret::selecting(8, 5)); // forwards: cursor on 'd'
        assert!(!d.extra_carets()[0].is_backward());

        d.move_cursor(Motion::Right, false, MotionCtx::default());

        assert_eq!(d.cursor(), 1, "the primary moves off 'a'");
        assert_eq!(
            d.extra_carets()[0].pos,
            6,
            "the secondary advances from the same edge instead of running past 'd'"
        );
    }

    #[test]
    fn every_way_of_moving_the_cursor_re_attaches_the_view() {
        // Scroll-anywhere rests on one invariant: the view stops following the
        // cursor only until the cursor moves. Every entry point is checked,
        // because a method that forgets `attach_view` would leave the editor
        // looking at the wrong part of the file until the next keystroke — a
        // bug that no single call site reveals.
        let mut d = doc("one\ntwo\nthree\n");
        d.set_cursor(5);

        d.detach_view();
        d.move_cursor(Motion::Down, false, MotionCtx::default());
        assert!(!d.view_detached(), "move_cursor");

        d.detach_view();
        d.set_cursor(0);
        assert!(!d.view_detached(), "set_cursor");

        d.detach_view();
        d.set_cursor_extending(2);
        assert!(!d.view_detached(), "set_cursor_extending");

        d.detach_view();
        d.select_all();
        assert!(!d.view_detached(), "select_all");

        d.detach_view();
        d.select_range(0..2);
        assert!(!d.view_detached(), "select_range");

        d.detach_view();
        d.set_primary_selection(0..2);
        assert!(!d.view_detached(), "set_primary_selection");

        d.detach_view();
        d.set_selection(2, 0);
        assert!(!d.view_detached(), "set_selection");

        d.detach_view();
        d.insert_text("x");
        assert!(!d.view_detached(), "typing");

        d.detach_view();
        d.backspace();
        assert!(!d.view_detached(), "backspace");

        d.detach_view();
        d.undo();
        assert!(!d.view_detached(), "undo");

        d.detach_view();
        d.redo();
        assert!(!d.view_detached(), "redo");

        d.detach_view();
        d.goto_line_col(1, 0);
        assert!(!d.view_detached(), "goto_line_col");

        d.detach_view();
        d.reset_contents("fresh");
        assert!(!d.view_detached(), "reset_contents");
    }

    #[test]
    fn typing_inserts_at_cursor() {
        let mut d = doc("ac");
        d.set_cursor(1);
        d.insert_text("b");
        assert_eq!(d.text(), "abc");
        assert_eq!(d.cursor(), 2);
        assert!(d.is_modified());
    }

    #[test]
    fn backspace_merges_into_one_undo() {
        let mut d = doc("");
        for c in "hello".chars() {
            d.insert_text(&c.to_string());
        }
        assert_eq!(d.text(), "hello");
        assert!(d.undo());
        assert_eq!(d.text(), "", "typing coalesces into one undo step");
    }

    #[test]
    fn undo_redo_roundtrip_restores_cursor() {
        let mut d = doc("hello world");
        d.set_cursor(5);
        d.insert_text("\n");
        assert_eq!(d.text(), "hello\n world");
        assert_eq!(d.cursor(), 6);
        assert!(d.undo());
        assert_eq!(d.text(), "hello world");
        assert_eq!(d.cursor(), 5);
        assert!(d.redo());
        assert_eq!(d.text(), "hello\n world");
        assert_eq!(d.cursor(), 6);
    }

    #[test]
    fn undo_restores_replaced_text() {
        let mut d = doc("abc");
        d.select_range(0..2);
        d.insert_text("XY");
        assert_eq!(d.text(), "XYc");
        assert!(d.undo());
        assert_eq!(d.text(), "abc");
        assert_eq!(d.selection(), Some(0..2));
    }

    #[test]
    fn selection_normalises_both_directions() {
        let mut d = doc("abcdef");
        d.set_cursor(4);
        d.set_cursor_extending(1);
        assert_eq!(d.selection(), Some(1..4));
        assert_eq!(d.selected_text(), "bcd");
    }

    #[test]
    fn backspace_removes_whole_grapheme() {
        let mut d = doc("a👨‍👩‍👧");
        d.set_cursor(d.len_chars());
        d.backspace();
        assert_eq!(d.text(), "a");
    }

    #[test]
    fn delete_forward_at_eof_is_safe() {
        let mut d = doc("abc");
        d.set_cursor(3);
        d.delete_forward();
        assert_eq!(d.text(), "abc");
    }

    #[test]
    fn auto_indent_on_newline() {
        let mut d = doc("    let x = 1;");
        d.set_cursor(14);
        d.insert_newline();
        assert_eq!(d.text(), "    let x = 1;\n    ");
    }

    #[test]
    fn saved_state_tracks_undo() {
        let mut d = doc("a");
        d.mark_saved();
        assert!(!d.is_modified());
        d.insert_text("b");
        assert!(d.is_modified());
        d.undo();
        assert!(!d.is_modified());
    }

    #[test]
    fn replace_range_is_bounded() {
        let mut d = doc("abc");
        d.replace_range(1, 999, "X", TxKind::Other);
        assert_eq!(d.text(), "aX");
    }

    #[test]
    fn bookmarks_toggle_caption_and_prune_past_end() {
        let mut d = doc("one\ntwo\nthree");
        assert!(d.toggle_bookmark(1));
        d.set_bookmark_caption(1, "keep this".into());
        assert_eq!(d.bookmark_caption(1), Some("keep this"));
        assert!(!d.toggle_bookmark(1));
        assert!(d.toggle_bookmark(1));
        d.set_bookmark_caption(1, "keep this".into());

        assert!(d.toggle_bookmark(2));
        d.replace_range(4, d.len_chars(), "", TxKind::Other);
        assert_eq!(d.bookmarks().keys().copied().collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn statistics_counts_words() {
        let d = doc("one two\nthree\n");
        let stats = d.statistics();
        assert_eq!(stats.words, 3);
        assert_eq!(stats.lines, 3);
    }

    // ------------------------------------------------------------ multi-cursor

    fn caret_positions(d: &Document) -> Vec<usize> {
        d.carets().iter().map(|c| c.pos).collect()
    }

    #[test]
    fn carets_stay_sorted_and_unique() {
        let mut d = doc("abcdef");
        d.set_cursor(0);
        assert!(d.add_caret(Caret::at(4)));
        assert!(d.add_caret(Caret::at(2)));
        assert_eq!(caret_positions(&d), vec![0, 2, 4]);
        assert!(!d.add_caret(Caret::at(4)), "duplicate is rejected");
        assert!(!d.add_caret(Caret::at(0)), "the primary is rejected");
        assert_eq!(d.caret_count(), 3);
    }

    #[test]
    fn overlapping_selections_are_rejected() {
        let mut d = doc("abcdef");
        d.select_range(1..4);
        assert!(
            d.add_caret(Caret::selecting(6, 4)),
            "a selection starting where another ends is fine"
        );
        assert!(!d.add_caret(Caret::at(2)), "inside an existing selection");
        assert!(!d.add_caret(Caret::selecting(3, 5)), "overlaps it");
    }

    #[test]
    fn caret_edits_place_every_caret() {
        let mut d = doc("aaa\nbbb\nccc");
        d.set_cursor(0);
        d.add_caret(Caret::at(4));
        d.add_caret(Caret::at(8));
        let edits: Vec<CaretEdit> = d
            .carets()
            .iter()
            .map(|c| CaretEdit::insert(c.pos, "X", c.pos == 0))
            .collect();
        assert!(d.apply_caret_edits(edits, TxKind::Insert));
        assert_eq!(d.text(), "Xaaa\nXbbb\nXccc");
        assert_eq!(caret_positions(&d), vec![1, 6, 11]);
        assert_eq!(d.cursor(), 1, "the primary stays primary");
    }

    #[test]
    fn caret_edits_are_one_undo_step() {
        let mut d = doc("a\nb\n");
        d.set_cursor(0);
        d.add_caret(Caret::at(2));
        let edits: Vec<CaretEdit> = d
            .carets()
            .iter()
            .map(|c| CaretEdit::insert(c.pos, "X", c.pos == 0))
            .collect();
        d.apply_caret_edits(edits, TxKind::Insert);
        assert_eq!(d.text(), "Xa\nXb\n");

        assert!(d.undo());
        assert_eq!(d.text(), "a\nb\n", "one undo reverts every caret");
        assert_eq!(
            caret_positions(&d),
            vec![0, 2],
            "and restores the caret set"
        );
        assert_eq!(d.caret_count(), 2);

        assert!(d.redo());
        assert_eq!(d.text(), "Xa\nXb\n");
        assert_eq!(caret_positions(&d), vec![1, 4]);
    }

    #[test]
    fn motion_moves_every_caret() {
        let mut d = doc("abcdef\nghijkl");
        d.set_cursor(1);
        d.add_caret(Caret::at(4));
        d.move_cursor(Motion::Down, false, MotionCtx::default());
        assert_eq!(caret_positions(&d), vec![8, 11]);
    }

    #[test]
    fn carets_that_land_together_merge() {
        let mut d = doc("abc");
        d.set_cursor(1);
        d.add_caret(Caret::at(2));
        d.move_cursor(Motion::Left, false, MotionCtx::default());
        assert_eq!(caret_positions(&d), vec![0, 1]);
        // One more step left and both carets land on 0.
        d.move_cursor(Motion::Left, false, MotionCtx::default());
        assert_eq!(d.caret_count(), 1);
        assert_eq!(d.cursor(), 0);
    }

    #[test]
    fn batch_edit_collapses_secondary_carets() {
        let mut d = doc("a\nb\n");
        d.add_caret(Caret::at(2));
        assert!(d.apply_batch(vec![Edit::insert(0, "X")], 1));
        assert_eq!(d.caret_count(), 1, "batch edits cannot remap carets");
    }

    #[test]
    fn absolute_jumps_collapse_carets() {
        let mut d = doc("a\nb\nc");
        d.add_caret(Caret::at(2));
        d.set_cursor(4);
        assert_eq!(d.caret_count(), 1);
    }

    #[test]
    fn selections_lists_every_caret_range() {
        let mut d = doc("foo bar foo");
        d.select_range(0..3);
        d.add_caret(Caret::selecting(11, 8));
        assert_eq!(d.selections(), vec![0..3, 8..11]);
    }
}
