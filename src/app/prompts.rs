//! Overlay interaction: palette, find/replace, prompts, confirmations, help.
//!
//! All modal input handling lives here so that `App::handle_key` stays a thin
//! router: if an overlay captures input, it goes here, otherwise it goes to the
//! editor.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::path::PathBuf;

use super::App;
use crate::buffer::Edit;
use crate::commands::{Category, Command};
use crate::fuzzy;
use crate::indent::IndentStyle;
use crate::input::{self, Action};
use crate::search::{self, Query};
use crate::ui::ConfirmAction;
use crate::ui::{
    Confirm, FindBar, HelpState, KeyReportState, Overlay, Palette, PaletteAction, PaletteItem,
    PaletteMode, ReplaceBar, TextInput,
};

/// How many palette rows are built at most.
const PALETTE_LIMIT: usize = 200;

impl App {
    // ------------------------------------------------------------- opening

    pub(crate) fn brackets_cache_reset(&mut self) {
        self.brackets_cache = None;
    }

    pub fn open_palette(&mut self, mode: PaletteMode) {
        if matches!(mode, PaletteMode::Files | PaletteMode::Compare) {
            self.ensure_file_index();
        }
        let mut palette = Palette::new(mode);
        // Start from the previous query when re-opening the same picker.
        palette.selected = 0;
        self.ui.overlay = Overlay::Palette(palette);
        self.refresh_palette();
    }

    /// Rebuild palette rows for the current query.
    pub fn refresh_palette(&mut self) {
        let (mode, query) = match &self.ui.overlay {
            Overlay::Palette(p) => (p.mode, p.input.value().to_string()),
            _ => return,
        };
        let items = self.items_for(mode, &query);
        if let Overlay::Palette(palette) = &mut self.ui.overlay {
            palette.items = items;
            palette.select_first_entry();
        }
    }

    /// Rebuild the rows of a palette that is currently detached from
    /// `ui.overlay`.
    ///
    /// Modal key handling moves the overlay out of `App` to satisfy the borrow
    /// checker, so a detached palette cannot be refreshed through
    /// [`App::refresh_palette`]. Without this the query field would update but
    /// the list would keep showing every command.
    pub(crate) fn refresh_palette_in_place(&mut self, p: &mut Palette) {
        let query = p.input.value().to_string();
        p.items = self.items_for(p.mode, &query);
        p.select_first_entry();
    }

    fn items_for(&self, mode: PaletteMode, query: &str) -> Vec<PaletteItem> {
        match mode {
            PaletteMode::Commands => self.command_items(query),
            PaletteMode::Files => self.file_items(query, false),
            PaletteMode::Compare => self.file_items(query, true),
        }
    }

    fn command_items(&self, query: &str) -> Vec<PaletteItem> {
        let mut scored: Vec<(i32, Category, PaletteItem)> = Vec::new();
        for cmd in Command::ALL.iter().copied() {
            let Some(m) = fuzzy::score(query, cmd.title()) else {
                continue;
            };
            let keys = self.keymap.label_for(cmd);
            // With sections on screen the category is already said above the
            // row, so an unbound command has nothing to add there — only the
            // flat, filtered list needs it to keep the groups visible.
            let mut detail = if !keys.is_empty() {
                keys
            } else if query.trim().is_empty() {
                String::new()
            } else {
                cmd.category().label().to_string()
            };
            let blocked = cmd.blocked_reason(self.diff.is_some(), self.active_doc().is_some());
            let action = match blocked {
                Some(reason) => {
                    // The reason replaces the shortcut: it is the thing the
                    // user needs to read before pressing Enter.
                    detail = reason.to_string();
                    PaletteAction::Blocked(reason.to_string())
                }
                None => PaletteAction::Run(cmd),
            };
            scored.push((
                m.score,
                cmd.category(),
                PaletteItem::entry(cmd.title(), detail, m.positions, action),
            ));
        }
        // Score first, then category. `Command::ALL` is declaration order, and
        // commands added later sit wherever they were appended — `CompareWith`
        // at the end of the file block, `SetIndentation` among the navigation
        // ones — so grouping on that order alone would open a section, leave
        // it, and open it again. Sorting by category makes each section one
        // contiguous run, and the stable sort keeps the declared order inside
        // it. The second key is inert while searching, because the scores
        // differ.
        scored.sort_by_key(|(score, category, _)| (std::cmp::Reverse(*score), *category));
        let ranked: Vec<(Category, PaletteItem)> = scored
            .into_iter()
            .take(PALETTE_LIMIT)
            .map(|(_, category, item)| (category, item))
            .collect();

        // Sections only while browsing. A search ranks by match, and a list in
        // score order has no runs to group: a heading would break the ranking
        // to introduce a section holding one row.
        if !query.trim().is_empty() {
            return ranked.into_iter().map(|(_, item)| item).collect();
        }
        let mut out: Vec<PaletteItem> = Vec::with_capacity(ranked.len() + 6);
        let mut last: Option<Category> = None;
        for (category, item) in ranked {
            if last != Some(category) {
                out.push(PaletteItem::Group(category.label().to_string()));
                last = Some(category);
            }
            out.push(item);
        }
        out
    }

    fn file_items(&self, query: &str, compare: bool) -> Vec<PaletteItem> {
        let Some(index) = &self.file_index else {
            // The walk runs in the background; an empty list would look like
            // "this project has no files", so say what is happening instead.
            return vec![PaletteItem::Group(if self.index_loading {
                "Indexing files…".to_string()
            } else {
                "File index unavailable".to_string()
            })];
        };
        let hits = fuzzy::filter(index, query, |s| s.as_str(), PALETTE_LIMIT);
        let search = !query.trim().is_empty();

        let mut out: Vec<PaletteItem> = Vec::new();
        if !search {
            // Recent files are the ones the user is most likely to want, and
            // they may live outside the indexed root. Show them first.
            let recents: Vec<&PathBuf> = self.recent.iter().filter(|p| p.exists()).collect();
            if !recents.is_empty() {
                out.push(PaletteItem::Group("Recent".to_string()));
                for path in &recents {
                    let label = path
                        .strip_prefix(&self.cwd)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .to_string();
                    out.push(PaletteItem::entry(
                        label,
                        path.to_string_lossy().to_string(),
                        Vec::new(),
                        if compare {
                            PaletteAction::CompareFile((*path).clone())
                        } else {
                            PaletteAction::OpenFile((*path).clone())
                        },
                    ));
                }
                out.push(PaletteItem::Group("Files".to_string()));
            }
        }

        if hits.is_empty() {
            if search {
                out.push(PaletteItem::Group("No files match".to_string()));
            }
            return out;
        }

        let recent_set: std::collections::HashSet<PathBuf> = self.recent.iter().cloned().collect();
        for (idx, m) in hits {
            let rel = &index[idx];
            let full = self.cwd.join(rel);
            if !search && recent_set.contains(&full) {
                continue;
            }
            out.push(PaletteItem::entry(
                rel.clone(),
                String::new(),
                m.positions,
                if compare {
                    PaletteAction::CompareFile(full)
                } else {
                    PaletteAction::OpenFile(full)
                },
            ));
        }

        // Make the bounded strategy visible rather than letting a truncated
        // walk look like a complete project.
        if index.len() >= self.config.files.find_files {
            out.push(PaletteItem::Group(format!(
                "Showing the first {} files (files.find_files)",
                self.config.files.find_files
            )));
        }
        out
    }

    /// Directory the file finder walks, honouring `files.find_root`.
    pub(crate) fn index_root(&self) -> PathBuf {
        let Some(root) = self.config.files.find_root.as_deref() else {
            return self.cwd.clone();
        };
        let path = PathBuf::from(root);
        if path.is_absolute() {
            path
        } else {
            self.cwd.join(path)
        }
    }

    pub fn open_find(&mut self, with_replace: bool) {
        let existing = self.search.query.clone();
        // Anchor incremental search on where the cursor was when the bar
        // opened, not on the live cursor (see `SearchState::origin`).
        //
        // The *start* of a selection when there is one: that is the position
        // the user pointed at, and the caret only marks its end.
        let origin = self
            .active_doc()
            .map(|doc| doc.selection().map_or_else(|| doc.cursor(), |r| r.start))
            .unwrap_or(0);
        self.search.origin = origin;

        let mut bar = FindBar::new();
        bar.input = TextInput::with(self.find_seed(&existing));
        bar.case_sensitive = existing.case_sensitive;
        bar.whole_word = existing.whole_word;
        bar.regex = existing.regex;

        if with_replace {
            let mut replace = ReplaceBar::new();
            replace.input = bar.input.clone();
            replace.case_sensitive = bar.case_sensitive;
            replace.whole_word = bar.whole_word;
            replace.regex = bar.regex;
            self.ui.overlay = Overlay::Replace(replace);
        } else {
            self.ui.overlay = Overlay::Find(bar);
        }
        self.sync_search_from_overlay(true);
    }

    /// The text the find bar opens with.
    ///
    /// A selection wins over the previous query, and the previous query wins
    /// over the word under the cursor. Seeding from the *word* whenever the
    /// caret merely touches one widens the search behind the user's back:
    /// select `wor` inside `word`, press Ctrl+F, and the query becomes `word` —
    /// a different, larger one than the text that was pointed at.
    fn find_seed(&self, existing: &Query) -> String {
        if let Some(doc) = self.active_doc() {
            let selected = doc.selected_text();
            // The bar is a single line, so a selection spanning lines is
            // narrowed to its first one rather than flattened into something
            // that cannot be typed back in.
            let first = selected.lines().next().unwrap_or_default();
            if !first.is_empty() {
                return first.to_string();
            }
        }
        if !existing.text.is_empty() {
            return existing.text.clone();
        }
        self.active_doc()
            .map(|doc| doc.word_at_cursor())
            .unwrap_or_default()
    }

    pub fn open_help(&mut self) {
        self.ui.overlay = Overlay::Help(HelpState::default());
    }

    /// Open the key report: what this host takes, and what the wire merges.
    ///
    /// Built once, here, because everything in it is a property of the
    /// environment and the keymap rather than of the frame.
    pub fn open_key_report(&mut self) {
        let hosts = crate::keyreport::detect();
        let lines = crate::keyreport::report(&self.keymap, &hosts, self.enhanced_keys);
        self.ui.overlay = Overlay::KeyReport(KeyReportState {
            scroll: 0,
            last: None,
            note: String::new(),
            lines,
        });
    }

    /// Open the message centre.
    ///
    /// The same list the toast stack reads, with the persistent entries that
    /// have scrolled out of it.
    pub fn open_messages(&mut self) {
        self.ui.overlay = Overlay::Messages(crate::ui::MessageLogState { scroll: 0 });
    }

    pub fn goto_prompt(&mut self) {
        self.ui.overlay = Overlay::GotoLine(TextInput::new());
    }

    /// Ask which indentation this buffer should use.
    ///
    /// A menu rather than a text field: "tabs" is a choice, and a field whose
    /// only hint is a suffix is a poor way to offer one. The list opens on the
    /// style in force, so Enter alone changes nothing.
    pub fn indent_prompt(&mut self) {
        let style = self.indent_style();
        let selected = if !style.use_spaces {
            0
        } else {
            match style.width {
                2 => 1,
                4 => 2,
                8 => 3,
                _ => 4,
            }
        };
        self.ui.overlay = Overlay::Confirm(Confirm {
            title: "Indentation".to_string(),
            prompt: "Indent this buffer with:".to_string(),
            items: vec![
                "Tabs".to_string(),
                "Spaces: 2".to_string(),
                "Spaces: 4".to_string(),
                "Spaces: 8".to_string(),
                "Other width…".to_string(),
            ],
            selected,
            action: ConfirmAction::SetIndent,
        });
    }

    /// Ask for a width the menu does not list.
    ///
    /// The answer applies to the buffer, not to the configuration: a file that
    /// is written with two spaces is a fact about that file, and the settings
    /// are what *new* buffers start from.
    pub fn indent_width_prompt(&mut self) {
        let style = self.indent_style();
        let seed = if style.use_spaces {
            style.width.to_string()
        } else {
            "tab".to_string()
        };
        self.ui.overlay = Overlay::Indent(TextInput::with(seed));
    }

    /// Push the overlay's query into the search engine.
    ///
    /// Only valid while the overlay is attached; the modal key handlers hold
    /// the bar detached and call [`App::apply_query`] directly.
    fn sync_search_from_overlay(&mut self, reselect: bool) {
        let query = match &self.ui.overlay {
            Overlay::Find(f) => query_of(f.input.value(), f.case_sensitive, f.whole_word, f.regex),
            Overlay::Replace(r) => {
                query_of(r.input.value(), r.case_sensitive, r.whole_word, r.regex)
            }
            _ => return,
        };
        self.apply_query(query, reselect);
    }

    /// Run a query against the active buffer and focus the nearest match.
    pub(crate) fn apply_query(&mut self, query: Query, reselect: bool) {
        self.search.query = query;
        self.search.active = true;
        let Some(idx) = self.active_index() else {
            return;
        };
        // Disjoint field borrows: `search` and `buffers` are separate fields, so
        // this avoids cloning the document or routing through a helper that
        // borrows all of `self`.
        let origin = self.search.origin;
        self.search.rescan(&self.buffers[idx]);
        if reselect {
            self.search.select_nearest(origin);
        }
        // Jump to the first match while typing, like an incremental search.
        if let Some(range) = self.search.current() {
            if let Some(doc) = self.active_doc_mut() {
                doc.select_range(range);
                doc.scroll_to_cursor();
            }
        }
    }

    // ------------------------------------------------------- search actions

    /// Finish a truncated search in the background.
    ///
    /// Typing is capped at [`search::LIVE_MATCHES`] because the scan runs on
    /// every keystroke; the cap is low enough that a 2 GB file still answers in
    /// milliseconds, and high enough that most searches never reach it. Once
    /// the user commits — Enter, `F3`, Replace All — the rest of the file is
    /// worth having, but scanning it takes about a second on 2 GB, so it runs on
    /// a worker instead of freezing the editor.
    pub(crate) fn complete_search(&mut self) {
        let Some(idx) = self.active_index() else {
            return;
        };
        let Some(ticket) = self.search.start_complete(&self.buffers[idx]) else {
            return;
        };
        let doc = &self.buffers[idx];
        let Some(snapshot) = doc.storage().snapshot() else {
            // A backend that cannot snapshot has nothing expensive to scan.
            self.search
                .rescan_with(&self.buffers[idx], search::FULL_MATCHES);
            return;
        };
        let query = self.search.query.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = search::find_all_in_snapshot(&snapshot, &query, search::FULL_MATCHES);
            let _ = tx.send(super::Job::Searched { ticket, result });
        });
    }

    /// Re-anchor the focus on the cursor when the two have drifted apart.
    ///
    /// `F3` after clicking elsewhere in the file should continue from the
    /// cursor, not from wherever the previous match happened to be.
    fn anchor_search_on_cursor(&mut self, forward: bool) {
        let Some(cursor) = self.active_doc().map(|d| d.cursor()) else {
            return;
        };
        if !self.search.focus_covers(cursor) {
            self.search.anchor_for(cursor, forward);
        }
    }

    pub fn find_next(&mut self) {
        if self.search.query.is_empty() {
            self.open_find(false);
            return;
        }
        self.search.active = true;
        if let Some(idx) = self.active_index() {
            self.search.refresh(&self.buffers[idx]);
        }
        self.complete_search();
        self.anchor_search_on_cursor(true);
        // An empty list from a scan that is still running is not an answer: the
        // whole-word filter can leave nothing behind in the part of the file
        // that was scanned while bare matches wait past it.
        if self.search.searching() && (self.search.at_scan_end() || self.search.matches.is_empty())
        {
            self.info("Searching the rest of the file…");
            return;
        }
        if let Some(range) = self.search.next_match() {
            if let Some(doc) = self.active_doc_mut() {
                doc.select_range(range);
                doc.scroll_to_cursor();
            }
        } else {
            self.info("No matches");
        }
    }

    pub fn find_prev(&mut self) {
        if self.search.query.is_empty() {
            self.open_find(false);
            return;
        }
        self.search.active = true;
        if let Some(idx) = self.active_index() {
            self.search.refresh(&self.buffers[idx]);
        }
        self.complete_search();
        self.anchor_search_on_cursor(false);
        if self.search.searching()
            && (self.search.at_scan_start() || self.search.matches.is_empty())
        {
            self.info("Searching the rest of the file…");
            return;
        }
        if let Some(range) = self.search.prev_match() {
            if let Some(doc) = self.active_doc_mut() {
                doc.select_range(range);
                doc.scroll_to_cursor();
            }
        } else {
            self.info("No matches");
        }
    }

    /// Replace the currently focused match.
    ///
    /// Reads the replacement from the attached overlay; modal key handling uses
    /// [`App::replace_one_with`] because it holds the bar detached.
    pub fn replace_one(&mut self) {
        let (replacement, regex) = match &self.ui.overlay {
            Overlay::Replace(r) => (r.replace.value().to_string(), r.regex),
            _ => return,
        };
        self.replace_one_with(&replacement, regex);
    }

    pub(crate) fn replace_one_with(&mut self, replacement: &str, regex: bool) {
        let replacement = replacement.to_string();
        let Some(range) = self.search.current() else {
            self.info("No match to replace");
            return;
        };
        let Some(idx) = self.active_index() else {
            return;
        };
        let text = self.buffers[idx].text();
        let value = if regex {
            search::expand_replacement(&replacement, &text, &range, Some(&self.search.query))
        } else {
            replacement
        };
        let start = range.start;
        self.buffers[idx].apply_batch(vec![Edit::replace(range, value)], start);
        self.after_edit();
        self.find_next();
    }

    /// Replace every match as a single undoable transaction.
    pub fn replace_all(&mut self) {
        let (replacement, regex) = match &self.ui.overlay {
            Overlay::Replace(r) => (r.replace.value().to_string(), r.regex),
            _ => return,
        };
        self.replace_all_with(&replacement, regex);
    }

    pub(crate) fn replace_all_with(&mut self, replacement: &str, regex: bool) -> bool {
        self.replace_all_with_full_limit(replacement, regex, search::FULL_MATCHES)
    }

    /// `full_limit` is the budget for the confirming rescan. Production always
    /// passes [`search::FULL_MATCHES`]; the P0 regression test passes a tiny
    /// budget so the boundary can be reached without a multi-gigabyte fixture.
    ///
    /// Returns `false` only when the operation was refused because completeness
    /// could not be proven; the caller must then leave the persistent error
    /// dialog in place instead of restoring the replace bar.
    fn replace_all_with_full_limit(
        &mut self,
        replacement: &str,
        regex: bool,
        full_limit: usize,
    ) -> bool {
        let replacement = replacement.to_string();
        let Some(idx) = self.active_index() else {
            return true;
        };
        // Replacing the truncated prefix and reporting its length would be a
        // silent partial edit, so finish the scan first. This is the one place
        // a blocking scan is acceptable: applying millions of edits blocks
        // anyway, and a wrong answer here corrupts the file.
        if self.search.matches.truncated {
            // Probe one past the budget: exactly `full_limit` matches is a
            // complete answer and may proceed; `full_limit + 1` proves the file
            // is over the cap and must be refused.
            let prior = self.search.clone();
            self.search
                .rescan_with(&self.buffers[idx], full_limit.saturating_add(1));
            if self.search.matches.truncated {
                // The attempt changed nothing: put the visible search state
                // back exactly as it was before the rescan.
                self.search = prior;
                let message = format!(
                    "Replace All stopped: the document has more than {full_limit} matches. \
                     No text was changed. Narrow the search (whole word, case, a longer \
                     query) or replace a smaller part."
                );
                self.error(message.clone());
                self.ui.overlay = Overlay::Confirm(Confirm {
                    title: "Replace All stopped".to_string(),
                    prompt: message,
                    items: vec!["OK".to_string()],
                    selected: 0,
                    action: ConfirmAction::Dismiss,
                });
                return false;
            }
        }
        if self.search.ranges().is_empty() {
            self.info("No matches to replace");
            return true;
        }
        let ranges: Vec<std::ops::Range<usize>> = self.search.ranges().to_vec();
        let source = self.buffers[idx].text();
        let mut edits = Vec::with_capacity(ranges.len());
        for range in &ranges {
            let value = if regex {
                search::expand_replacement(&replacement, &source, range, Some(&self.search.query))
            } else {
                replacement.clone()
            };
            edits.push(Edit::replace(range.clone(), value));
        }
        let cursor = ranges[0].start;
        let count = ranges.len();
        self.buffers[idx].apply_batch(edits, cursor);
        self.after_edit();
        self.success(format!("Replaced {count} occurrence(s)"));
        true
    }

    // ------------------------------------------------------- overlay input

    pub(crate) fn handle_overlay_key(&mut self, key: KeyEvent) {
        // A prompt owns the keyboard, so a document shortcut that arrives here
        // is dropped by every field below. Dropping it *silently* is the one
        // option that leaves the user guessing: someone who types into the find
        // bar and hits Ctrl+S out of habit gets no save and no answer. Say what
        // happened and leave the prompt — and the text in it — alone.
        if self.ui.overlay.holds_text() && self.prompt_refuses_save(&key) {
            return;
        }
        let overlay = std::mem::replace(&mut self.ui.overlay, Overlay::None);
        match overlay {
            Overlay::None => {
                self.ui.overlay = Overlay::None;
            }
            Overlay::Palette(mut p) => {
                let outcome = palette_key(self, &mut p, &key);
                match outcome {
                    PaletteOutcome::Open => self.ui.overlay = Overlay::Palette(p),
                    PaletteOutcome::Accept(action) => {
                        self.ui.overlay = Overlay::None;
                        self.run_palette_action(action);
                    }
                    PaletteOutcome::Cancel => self.ui.overlay = Overlay::None,
                }
            }
            Overlay::Find(mut f) => {
                let outcome = find_key(self, &mut f, &key);
                if outcome {
                    self.ui.overlay = Overlay::Find(f);
                }
            }
            Overlay::Replace(mut r) => {
                let outcome = replace_key(self, &mut r, &key);
                if outcome {
                    self.ui.overlay = Overlay::Replace(r);
                }
            }
            Overlay::GotoLine(mut input) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let value = input.value().trim().to_string();
                    if let Some((line, col)) = parse_line_col(&value) {
                        if let Some(doc) = self.active_doc_mut() {
                            doc.goto_line_col(
                                line.saturating_sub(1),
                                col.unwrap_or(0).saturating_sub(1),
                            );
                        }
                    } else {
                        self.warn(format!("Not a line number: {value}"));
                        self.ui.overlay = Overlay::GotoLine(input);
                    }
                }
                _ => {
                    edit_prompt(&mut input, &key);
                    self.ui.overlay = Overlay::GotoLine(input);
                }
            },
            Overlay::Indent(mut input) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let value = input.value().trim().to_string();
                    let current = self.indent_style();
                    match IndentStyle::parse(&value, current.width) {
                        Some(style) => {
                            if let Some(doc) = self.active_doc_mut() {
                                doc.set_indent_style(Some(style));
                            }
                            self.info(format!("Indentation: {}", style.label()));
                        }
                        None => {
                            self.warn(format!("Not an indentation: {value} — try 2, 4, 8 or tab"));
                            self.ui.overlay = Overlay::Indent(input);
                        }
                    }
                }
                _ => {
                    edit_prompt(&mut input, &key);
                    self.ui.overlay = Overlay::Indent(input);
                }
            },
            Overlay::Open(mut p) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let path = self.resolve(&std::path::PathBuf::from(p.input.value()));
                    self.open_path(path);
                }
                KeyCode::Tab => {
                    if let Some(choice) = p.completion.get(p.selected).cloned() {
                        let value = super::files::apply_completion(p.input.value(), &choice);
                        p.input.set(value);
                        p.completion = super::files::complete_path(p.input.value(), &self.cwd);
                        p.selected = 0;
                    }
                    self.ui.overlay = Overlay::Open(p);
                }
                KeyCode::Up => {
                    p.selected = p.selected.saturating_sub(1);
                    self.ui.overlay = Overlay::Open(p);
                }
                KeyCode::Down => {
                    if p.selected + 1 < p.completion.len() {
                        p.selected += 1;
                    }
                    self.ui.overlay = Overlay::Open(p);
                }
                _ => {
                    edit_prompt(&mut p.input, &key);
                    p.completion = super::files::complete_path(p.input.value(), &self.cwd);
                    p.selected = 0;
                    self.ui.overlay = Overlay::Open(p);
                }
            },
            Overlay::SaveAs(mut p) => match key.code {
                KeyCode::Esc => {
                    self.cancel_save_as();
                }
                KeyCode::Enter => {
                    let value = p.input.value().trim().to_string();
                    if value.is_empty() {
                        self.warn("Enter a file name");
                        self.ui.overlay = Overlay::SaveAs(p);
                    } else if let Some(idx) = self.active_index() {
                        let path = std::path::PathBuf::from(value);
                        self.save_to_path(idx, path);
                    }
                }
                KeyCode::Tab => {
                    if let Some(choice) = p.completion.get(p.selected).cloned() {
                        let value = super::files::apply_completion(p.input.value(), &choice);
                        p.input.set(value);
                        p.completion = super::files::complete_path(p.input.value(), &self.cwd);
                        p.selected = 0;
                    }
                    self.ui.overlay = Overlay::SaveAs(p);
                }
                KeyCode::Up => {
                    p.selected = p.selected.saturating_sub(1);
                    self.ui.overlay = Overlay::SaveAs(p);
                }
                KeyCode::Down => {
                    if p.selected + 1 < p.completion.len() {
                        p.selected += 1;
                    }
                    self.ui.overlay = Overlay::SaveAs(p);
                }
                _ => {
                    edit_prompt(&mut p.input, &key);
                    p.completion = super::files::complete_path(p.input.value(), &self.cwd);
                    p.selected = 0;
                    self.ui.overlay = Overlay::SaveAs(p);
                }
            },
            Overlay::Confirm(mut c) => match key.code {
                KeyCode::Esc => match &c.action {
                    ConfirmAction::SaveAsOverwrite { .. } => self.cancel_save_as(),
                    ConfirmAction::OverwriteExternal { .. } => {
                        self.cancel_batch();
                    }
                    ConfirmAction::Quit => self.cancel_quit_prompt(),
                    _ => {}
                },
                KeyCode::Enter => {
                    super::files::handle_confirm(self, c.action.clone(), c.selected);
                }
                KeyCode::Left | KeyCode::Up => {
                    c.selected = c.selected.saturating_sub(1);
                    self.ui.overlay = Overlay::Confirm(c);
                }
                KeyCode::Right | KeyCode::Down | KeyCode::Tab => {
                    if c.selected + 1 < c.items.len() {
                        c.selected += 1;
                    }
                    self.ui.overlay = Overlay::Confirm(c);
                }
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    super::files::handle_confirm(self, c.action.clone(), 0);
                }
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    super::files::handle_confirm(self, c.action.clone(), c.items.len() - 1);
                }
                _ => self.ui.overlay = Overlay::Confirm(c),
            },
            // Everything but the two closing keys is echoed, including the
            // arrows: the point of the panel is to show what arrives, and a
            // key that also scrolls is still a key that arrived.
            Overlay::KeyReport(mut r) => {
                if !matches!(key.code, KeyCode::Esc | KeyCode::F(2)) {
                    match key.code {
                        KeyCode::Up => r.scroll = r.scroll.saturating_sub(1),
                        KeyCode::Down => r.scroll += 1,
                        KeyCode::PageUp => r.scroll = r.scroll.saturating_sub(10),
                        KeyCode::PageDown => r.scroll += 10,
                        _ => {}
                    }
                    r.last = Some(key);
                    r.note = describe_key(&self.keymap, &key);
                    self.ui.overlay = Overlay::KeyReport(r);
                }
            }
            Overlay::Help(mut h) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::F(1) => {}
                KeyCode::Down => {
                    h.scroll += 1;
                    self.ui.overlay = Overlay::Help(h);
                }
                KeyCode::Up => {
                    h.scroll = h.scroll.saturating_sub(1);
                    self.ui.overlay = Overlay::Help(h);
                }
                KeyCode::PageDown => {
                    h.scroll += 15;
                    self.ui.overlay = Overlay::Help(h);
                }
                KeyCode::PageUp => {
                    h.scroll = h.scroll.saturating_sub(15);
                    self.ui.overlay = Overlay::Help(h);
                }
                _ => self.ui.overlay = Overlay::Help(h),
            },
            // The recovery centre: choose what to restore. Nothing here deletes.
            Overlay::Recovery(mut state) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    self.postpone_recovery();
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if !state.entries.is_empty() {
                        state.selected = (state.selected + 1).min(state.entries.len() - 1);
                    }
                    self.ui.overlay = Overlay::Recovery(state);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    state.selected = state.selected.saturating_sub(1);
                    self.ui.overlay = Overlay::Recovery(state);
                }
                KeyCode::Char(' ') => {
                    if let Some(entry) = state.entries.get_mut(state.selected) {
                        entry.marked = !entry.marked;
                    }
                    self.ui.overlay = Overlay::Recovery(state);
                }
                KeyCode::Char('a') => {
                    let all_marked = state.entries.iter().all(|e| e.marked);
                    for entry in &mut state.entries {
                        entry.marked = !all_marked;
                    }
                    self.ui.overlay = Overlay::Recovery(state);
                }
                KeyCode::Enter => {
                    let chosen: std::collections::BTreeSet<(usize, usize)> =
                        state.chosen().into_iter().collect();
                    self.ui.overlay = Overlay::None;
                    self.restore_recovery(&chosen);
                }
                _ => self.ui.overlay = Overlay::Recovery(state),
            },
            // The message centre is a read-only list, except for the one action
            // that makes it useful the second time: forget what is stale.
            Overlay::Messages(mut m) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {}
                KeyCode::Down => {
                    m.scroll = m.scroll.saturating_add(1);
                    self.ui.overlay = Overlay::Messages(m);
                }
                KeyCode::Up => {
                    m.scroll = m.scroll.saturating_sub(1);
                    self.ui.overlay = Overlay::Messages(m);
                }
                KeyCode::PageDown | KeyCode::End => {
                    m.scroll = self.ui.messages.len();
                    self.ui.overlay = Overlay::Messages(m);
                }
                KeyCode::PageUp | KeyCode::Home => {
                    m.scroll = 0;
                    self.ui.overlay = Overlay::Messages(m);
                }
                KeyCode::Char('c') => {
                    self.ui.clear_messages();
                    self.ui.overlay = Overlay::Messages(m);
                }
                _ => self.ui.overlay = Overlay::Messages(m),
            },
        }
    }

    fn run_palette_action(&mut self, action: PaletteAction) {
        match action {
            PaletteAction::Run(cmd) => self.execute(cmd),
            PaletteAction::OpenFile(path) => {
                if self.diff.is_some() {
                    self.warn("Close the comparison before opening another buffer (Esc)");
                } else {
                    self.open_path(path);
                }
            }
            PaletteAction::CompareFile(path) => {
                if self.diff.is_some() {
                    self.warn("Close the comparison before starting another (Esc)");
                } else {
                    self.compare_with_path(path);
                }
            }
            PaletteAction::Blocked(reason) => self.warn(reason),
        }
    }

    /// Report a save shortcut that a prompt is about to swallow.
    ///
    /// Returns true when the key was a `Save`-family shortcut, having already
    /// told the user why nothing happened. The binding itself is left alone:
    /// what `Ctrl+S` means is a property of the keymap, and the prompt layer is
    /// the right place to say that this context cannot honour it.
    fn prompt_refuses_save(&mut self, key: &KeyEvent) -> bool {
        let saves = matches!(
            input::translate(key, &self.keymap),
            Action::Command(Command::Save | Command::SaveAs | Command::SaveAll)
        );
        if !saves {
            return false;
        }
        self.warn("Save is unavailable while a prompt is open — press Esc first");
        true
    }
}

/// What the key that just arrived does here.
///
/// The interesting case is the one the panel exists for: a shortcut that
/// arrives as something else. It says "runs Save" when `Ctrl+Shift+S` came in
/// as `Ctrl+S`, which is the whole story in three words.
fn describe_key(keymap: &crate::keymap::Keymap, key: &KeyEvent) -> String {
    let chord = crate::keymap::KeyChord::from_event(key);
    if let Some(cmd) = keymap.lookup(&chord) {
        return format!("→ runs {}", cmd.title());
    }
    match key.code {
        KeyCode::Char(c)
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT) =>
        {
            format!("→ types {c:?}")
        }
        _ => "→ nothing is bound to this".to_string(),
    }
}

/// What a key press did to the palette.
enum PaletteOutcome {
    Open,
    Accept(PaletteAction),
    Cancel,
}

fn palette_key(app: &mut App, p: &mut Palette, key: &KeyEvent) -> PaletteOutcome {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => return PaletteOutcome::Cancel,
        KeyCode::Enter => {
            if let Some(action) = p.items.get(p.selected).and_then(|item| item.action()) {
                return PaletteOutcome::Accept(action.clone());
            }
            // Nothing to run — a heading, or an empty list: keep the palette
            // open so the query can be fixed.
            return PaletteOutcome::Open;
        }
        // Every step goes through `Palette::step`, which walks over the group
        // headings: the selection is only ever on something that can be run.
        KeyCode::Up => {
            p.step(-1);
            return PaletteOutcome::Open;
        }
        KeyCode::Down => {
            p.step(1);
            return PaletteOutcome::Open;
        }
        // Left and Right walk the sections, which is the one thing a grouped
        // menu is missing without them. Only while the query is empty: with
        // something typed there are no sections, and the arrows belong to the
        // text cursor.
        KeyCode::Left | KeyCode::Right if p.input.value().is_empty() => {
            p.jump_group(matches!(key.code, KeyCode::Right));
            return PaletteOutcome::Open;
        }
        KeyCode::PageUp => {
            for _ in 0..10 {
                p.step(-1);
            }
            return PaletteOutcome::Open;
        }
        KeyCode::PageDown => {
            for _ in 0..10 {
                p.step(1);
            }
            return PaletteOutcome::Open;
        }
        KeyCode::Char('n') | KeyCode::Char('j') if ctrl => {
            p.step(1);
            return PaletteOutcome::Open;
        }
        KeyCode::Char('p') | KeyCode::Char('k') if ctrl => {
            p.step(-1);
            return PaletteOutcome::Open;
        }
        KeyCode::Char('w') if ctrl => {
            p.input.delete_word_back();
            app.refresh_palette_in_place(p);
            return PaletteOutcome::Open;
        }
        _ => {}
    }
    if edit_prompt(&mut p.input, key) {
        app.refresh_palette_in_place(p);
    }
    PaletteOutcome::Open
}

/// Returns false when the overlay should close.
fn find_key(app: &mut App, f: &mut FindBar, key: &KeyEvent) -> bool {
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Esc => return false,
        KeyCode::Enter => {
            if key.modifiers.contains(KeyModifiers::SHIFT) {
                app.find_prev();
            } else {
                app.find_next();
            }
            return true;
        }
        KeyCode::Down => {
            app.find_next();
            return true;
        }
        KeyCode::Up => {
            app.find_prev();
            return true;
        }
        KeyCode::Char('c') if alt => {
            f.case_sensitive = !f.case_sensitive;
            app.apply_query(query_of_find(f), true);
            return true;
        }
        KeyCode::Char('w') if alt => {
            f.whole_word = !f.whole_word;
            app.apply_query(query_of_find(f), true);
            return true;
        }
        KeyCode::Char('r') if alt => {
            f.regex = !f.regex;
            app.apply_query(query_of_find(f), true);
            return true;
        }
        _ => {}
    }
    if edit_prompt(&mut f.input, key) {
        app.apply_query(query_of_find(f), true);
    }
    true
}

/// Returns false when the overlay should close.
fn replace_key(app: &mut App, r: &mut ReplaceBar, key: &KeyEvent) -> bool {
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => return false,
        KeyCode::Enter if ctrl => {
            let (replacement, regex) = (r.replace.value().to_string(), r.regex);
            app.replace_one_with(&replacement, regex);
            return true;
        }
        KeyCode::Enter if alt => {
            let (replacement, regex) = (r.replace.value().to_string(), r.regex);
            return app.replace_all_with(&replacement, regex);
        }
        KeyCode::Enter => {
            if r.focus_replace {
                let (replacement, regex) = (r.replace.value().to_string(), r.regex);
                app.replace_one_with(&replacement, regex);
            } else if key.modifiers.contains(KeyModifiers::SHIFT) {
                app.find_prev();
            } else {
                app.find_next();
            }
            return true;
        }
        KeyCode::Tab => {
            r.focus_replace = !r.focus_replace;
            return true;
        }
        KeyCode::Down => {
            app.find_next();
            return true;
        }
        KeyCode::Up => {
            app.find_prev();
            return true;
        }
        KeyCode::Char('c') if alt => {
            r.case_sensitive = !r.case_sensitive;
            app.apply_query(query_of_replace(r), true);
            return true;
        }
        KeyCode::Char('w') if alt => {
            r.whole_word = !r.whole_word;
            app.apply_query(query_of_replace(r), true);
            return true;
        }
        KeyCode::Char('r') if alt => {
            r.regex = !r.regex;
            app.apply_query(query_of_replace(r), true);
            return true;
        }
        _ => {}
    }
    if r.focus_replace {
        edit_prompt(&mut r.replace, key);
    } else if edit_prompt(&mut r.input, key) {
        app.apply_query(query_of_replace(r), true);
    }
    true
}

/// Build a search query from a find bar.
fn query_of_find(f: &FindBar) -> Query {
    query_of(f.input.value(), f.case_sensitive, f.whole_word, f.regex)
}

/// Build a search query from a replace bar.
fn query_of_replace(r: &ReplaceBar) -> Query {
    query_of(r.input.value(), r.case_sensitive, r.whole_word, r.regex)
}

fn query_of(text: &str, case_sensitive: bool, whole_word: bool, regex: bool) -> Query {
    Query {
        text: text.to_string(),
        case_sensitive,
        whole_word,
        regex,
    }
}

/// Apply the standard single-line editing keys. Returns true when handled.
fn edit_prompt(input: &mut TextInput, key: &KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char(c) => {
            if ctrl {
                match c {
                    'a' => input.home(),
                    'e' => input.end(),
                    'w' => input.delete_word_back(),
                    'u' => input.clear(),
                    'h' => input.backspace(),
                    'k' => {
                        input.end();
                        let keep = input.value().to_string();
                        let _ = keep;
                    }
                    _ => return false,
                }
            } else {
                input.insert_char(c);
            }
            true
        }
        KeyCode::Backspace => {
            input.backspace();
            true
        }
        KeyCode::Delete => {
            input.delete();
            true
        }
        KeyCode::Left => {
            if ctrl {
                input.word_left();
            } else {
                input.left();
            }
            true
        }
        KeyCode::Right => {
            if ctrl {
                input.word_right();
            } else {
                input.right();
            }
            true
        }
        KeyCode::Home => {
            input.home();
            true
        }
        KeyCode::End => {
            input.end();
            true
        }
        _ => false,
    }
}

/// Paste text into whichever prompt is focused.
pub(crate) fn insert_into_focused_prompt(app: &mut App, text: &str) {
    let overlay = std::mem::replace(&mut app.ui.overlay, Overlay::None);
    let mut refresh = false;
    app.ui.overlay = match overlay {
        Overlay::Palette(mut p) => {
            p.input.insert_str(text);
            refresh = true;
            Overlay::Palette(p)
        }
        Overlay::Find(mut f) => {
            f.input.insert_str(text);
            refresh = true;
            Overlay::Find(f)
        }
        Overlay::Replace(mut r) => {
            if r.focus_replace {
                r.replace.insert_str(text);
            } else {
                r.input.insert_str(text);
                refresh = true;
            }
            Overlay::Replace(r)
        }
        Overlay::GotoLine(mut i) => {
            i.insert_str(text);
            Overlay::GotoLine(i)
        }
        Overlay::Open(mut p) => {
            p.input.insert_str(text);
            Overlay::Open(p)
        }
        Overlay::SaveAs(mut p) => {
            p.input.insert_str(text);
            Overlay::SaveAs(p)
        }
        other => other,
    };
    if refresh {
        app.refresh_palette();
        app.sync_search_from_overlay(true);
    }
}

/// Parse `12` or `12:5`.
fn parse_line_col(value: &str) -> Option<(usize, Option<usize>)> {
    let mut parts = value.split(':');
    let line: usize = parts.next()?.trim().parse().ok()?;
    if line == 0 {
        return None;
    }
    let col = parts.next().and_then(|c| c.trim().parse::<usize>().ok());
    Some((line, col))
}

#[cfg(test)]
mod p0_regression {
    use super::*;
    use crate::buffer::{Caret, Document};
    use crate::config::Config;
    use crate::ui::Level;
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    fn app_with(body: &str) -> App {
        let mut app = App::headless(std::env::temp_dir(), Config::default());
        app.buffers[0] = Document::from_text(body, None);
        app
    }

    fn prime(app: &mut App, query: Query, limit: usize) {
        app.search.query = query;
        app.search.active = true;
        app.search.rescan_with(&app.buffers[0], limit);
    }

    fn dismiss(app: &mut App) {
        app.handle_event(Event::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )));
    }

    /// The original red: over the budget must make zero edits, preserve the
    /// visible search state, and leave a persistent actionable error.
    #[test]
    fn replace_all_does_not_edit_a_prefix_after_a_capped_full_rescan() {
        let body = "a a a a a a a a a a";
        let mut app = app_with(body);
        prime(&mut app, Query::literal("a"), 3);
        let prior_ranges = app.search.matches.ranges.clone();
        let prior_current = app.search.matches.current;
        let prior_truncated = app.search.matches.truncated;
        let prior_error = app.search.matches.error.clone();
        let prior_origin = app.search.origin;
        assert!(prior_truncated, "fixture must leave the search capped");

        let applied = app.replace_all_with_full_limit("z", false, 3);

        assert!(!applied, "an incomplete scan is refused");
        assert_eq!(app.buffers[0].text(), body, "zero document edits");
        assert_eq!(app.search.query, Query::literal("a"));
        assert_eq!(app.search.matches.ranges, prior_ranges);
        assert_eq!(app.search.matches.current, prior_current);
        assert_eq!(app.search.matches.truncated, prior_truncated);
        assert_eq!(app.search.matches.error, prior_error);
        assert_eq!(app.search.origin, prior_origin);
        assert!(app.search.active);

        let prompt = match &app.ui.overlay {
            Overlay::Confirm(c) => c.prompt.clone(),
            other => panic!("expected a persistent error dialog, got {:?}", other.kind()),
        };
        assert!(prompt.contains("more than 3 matches"), "{prompt}");
        assert!(prompt.contains("No text was changed"), "{prompt}");
        assert_eq!(app.last_level(), Some(Level::Error));
        assert!(
            app.last_message()
                .unwrap_or_default()
                .contains("Replace All"),
            "the status text is actionable: {:?}",
            app.last_message()
        );

        // It is an overlay, not a four-second toast: message pruning does not
        // remove it.
        app.ui.prune();
        assert!(matches!(app.ui.overlay, Overlay::Confirm(_)));

        dismiss(&mut app);
        assert!(matches!(app.ui.overlay, Overlay::None));
        assert_eq!(app.buffers[0].text(), body);
    }

    #[test]
    fn replace_all_proceeds_when_the_full_scan_exactly_fills_the_budget() {
        let mut app = app_with("a a a");
        prime(&mut app, Query::literal("a"), 3);
        assert!(app.search.matches.truncated, "three is the live cap");

        let applied = app.replace_all_with_full_limit("z", false, 3);

        assert!(applied, "exactly three is a complete answer");
        assert_eq!(app.buffers[0].text(), "z z z");
        assert_eq!(app.last_message(), Some("Replaced 3 occurrence(s)"));
        assert!(matches!(app.ui.overlay, Overlay::None));
    }

    #[test]
    fn replace_all_with_zero_matches_changes_nothing() {
        let mut app = app_with("b b");
        prime(&mut app, Query::literal("a"), 3);
        assert!(app.search.matches.ranges.is_empty());

        let applied = app.replace_all_with_full_limit("z", false, 3);

        assert!(applied, "no matches is handled, not refused");
        assert_eq!(app.buffers[0].text(), "b b");
        assert_eq!(app.last_message(), Some("No matches to replace"));
        assert!(matches!(app.ui.overlay, Overlay::None));
        assert!(app.search.matches.ranges.is_empty());
    }

    #[test]
    fn replace_all_expands_regex_captures_and_undoes_as_one_step() {
        let mut app = app_with("ab ab");
        let query = Query {
            text: "(a)(b)".to_string(),
            regex: true,
            case_sensitive: true,
            whole_word: false,
        };
        prime(&mut app, query, 100);

        assert!(app.replace_all_with_full_limit("$2$1", true, 100));

        assert_eq!(app.buffers[0].text(), "ba ba");
        assert!(app.buffers[0].undo(), "one undo restores the batch");
        assert_eq!(app.buffers[0].text(), "ab ab");
        assert!(!app.buffers[0].can_undo(), "no second step was created");
    }

    #[test]
    fn replace_all_handles_multiline_regex_matches() {
        let mut app = app_with("a\nb\na\nb");
        let query = Query {
            text: "a\nb".to_string(),
            regex: true,
            case_sensitive: true,
            whole_word: false,
        };
        prime(&mut app, query, 100);

        assert!(app.replace_all_with_full_limit("X", true, 100));

        assert_eq!(app.buffers[0].text(), "X\nX");
        assert!(app.buffers[0].undo());
        assert_eq!(app.buffers[0].text(), "a\nb\na\nb");
    }

    #[test]
    fn replace_all_with_extra_carets_applies_once_and_leaves_refreshed_search() {
        let mut app = app_with("a a a");
        app.buffers[0].set_cursor(0);
        assert!(app.buffers[0].add_caret(Caret::at(4)));
        assert_eq!(app.buffers[0].caret_count(), 2);
        prime(&mut app, Query::literal("a"), 100);

        assert!(app.replace_all_with_full_limit("z", false, 100));

        assert_eq!(app.buffers[0].text(), "z z z", "no duplicated caret edits");
        assert_eq!(app.buffers[0].caret_count(), 1);
        assert_eq!(app.search.query, Query::literal("a"));
        assert!(
            app.search.matches.ranges.is_empty(),
            "the search refreshed to no old matches"
        );
        assert!(!app.search.matches.truncated);

        assert!(app.buffers[0].undo());
        assert_eq!(app.buffers[0].text(), "a a a");
    }
}
