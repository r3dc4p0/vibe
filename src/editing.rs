//! Higher level editing operations.
//!
//! These build on the primitives in [`crate::buffer::Document`] and are used by
//! commands that act on whole lines or selections. Everything here is a pure
//! function of `(&mut Document, settings)`, which keeps it testable without a
//! terminal and keeps `App` free of editing logic.

use std::ops::Range;

use crate::autopair::{self, Typed};
use crate::buffer::motion::{char_at_visual_col, visual_col_of};
use crate::buffer::{Caret, CaretEdit, Document, Edit, TxKind};
use crate::syntax::Language;

/// Line comment marker for a language, if it has one.
pub fn line_comment(lang: Language) -> Option<&'static str> {
    match lang {
        Language::Rust
        | Language::JavaScript
        | Language::TypeScript
        | Language::C
        | Language::Cpp
        | Language::Go
        | Language::Java
        | Language::Json => Some("//"),
        Language::Python | Language::Shell | Language::Toml | Language::Yaml => Some("#"),
        Language::Sql => Some("--"),
        // Markdown, HTML and CSS have no line comment token we can safely
        // insert without knowing the context.
        Language::Markdown | Language::Html | Language::Css | Language::Plain => None,
    }
}

/// Inclusive line range covered by the cursor and the selection.
pub fn selected_lines(doc: &Document) -> Range<usize> {
    let storage = doc.storage();
    // Use the selection bounds, not the cursor: the cursor is the moving end of
    // a selection and may sit on the line *after* the last selected one.
    let (lo, hi, has_selection) = match doc.selection() {
        Some(sel) => (sel.start, sel.end, true),
        None => (doc.cursor(), doc.cursor(), false),
    };
    let len = doc.len_chars();
    let first = storage.line_of_char(lo.min(len));
    let mut last = storage.line_of_char(hi.min(len));
    // A selection ending exactly at a line start must not include that line.
    // Only applies to real selections: a collapsed cursor sits on a line start
    // most of the time and must still address its own line.
    if has_selection && last > first && hi == storage.line_start(last) {
        last -= 1;
    }
    first.min(last)..last.max(first) + 1
}

/// The lines one caret acts on: its selection's lines, or its own line.
///
/// The same rule as [`selected_lines`], applied to a caret that is not the
/// primary one — a secondary caret can carry its own selection.
fn caret_lines(doc: &Document, caret: Caret) -> Range<usize> {
    let storage = doc.storage();
    let (lo, hi, has_selection) = match caret.selection() {
        Some(sel) => (sel.start, sel.end, true),
        None => (caret.pos, caret.pos, false),
    };
    let len = doc.len_chars();
    let first = storage.line_of_char(lo.min(len));
    let mut last = storage.line_of_char(hi.min(len));
    if has_selection && last > first && hi == storage.line_start(last) {
        last -= 1;
    }
    first.min(last)..last.max(first) + 1
}

/// The line ranges every caret acts on, with overlapping or adjacent ranges
/// merged.
///
/// Merging is what makes the commands predictable at multiple carets: two carets
/// on neighbouring lines move as one block, exactly as a two-line selection
/// would, instead of the two swaps colliding halfway through.
fn caret_blocks(doc: &Document) -> Vec<Range<usize>> {
    let mut blocks: Vec<Range<usize>> = doc
        .carets()
        .into_iter()
        .map(|caret| caret_lines(doc, caret))
        .collect();
    blocks.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<Range<usize>> = Vec::with_capacity(blocks.len());
    for block in blocks {
        match out.last_mut() {
            Some(prev) if block.start <= prev.end => prev.end = prev.end.max(block.end),
            _ => out.push(block),
        }
    }
    out
}

/// Index of the block that holds the primary caret, if any.
fn primary_block(doc: &Document, blocks: &[Range<usize>]) -> Option<usize> {
    let lines = caret_lines(doc, doc.primary_caret());
    blocks.iter().position(|b| b.contains(&lines.start))
}

/// The first caret on `line`, and its column within it.
fn caret_on_line(doc: &Document, line: usize) -> Option<usize> {
    doc.carets().into_iter().find_map(|caret| {
        let lines = caret_lines(doc, caret);
        (lines.start == line && lines.end == line + 1).then_some(caret.pos)
    })
}

/// Character index just past the content of `line` (excluding the newline).
pub fn line_end(doc: &Document, line: usize) -> usize {
    let start = doc.storage().line_start(line);
    start + doc.storage().line_slice(line).chars().count()
}

/// Re-select the given line range after a batch edit that shifted offsets.
///
/// Line-oriented commands (comment toggle, indent) must leave the user's
/// selection in place so the command can be repeated.
fn restore_line_selection(doc: &mut Document, lines: Range<usize>) {
    if lines.start >= doc.line_count() {
        return;
    }
    let start = doc.storage().line_start(lines.start);
    let last = (lines.end - 1).min(doc.line_count() - 1);
    let end = line_end(doc, last);
    doc.select_range(start..end);
}

/// Character index after the newline that terminates `line`, if any.
pub fn line_end_with_newline(doc: &Document, line: usize) -> usize {
    let end = line_end(doc, line);
    if end < doc.len_chars() {
        end + 1
    } else {
        end
    }
}

/// Duplicate the current line or selected block below itself.
pub fn duplicate_lines(doc: &mut Document) -> bool {
    if doc.has_multiple_carets() {
        return duplicate_lines_multi(doc);
    }
    let lines = selected_lines(doc);
    let block: Vec<String> = (lines.start..lines.end).map(|l| doc.line_text(l)).collect();
    if block.is_empty() {
        return false;
    }
    let text = block.join("\n");
    let column = doc
        .cursor()
        .saturating_sub(doc.storage().line_start(lines.start));
    let insert_at = line_end(doc, lines.end - 1);
    let payload = format!("\n{text}");
    doc.replace_range(insert_at, insert_at, &payload, crate::buffer::TxKind::Other);
    // Land on the duplicated block at the same column, which is what users
    // expect from "duplicate line" followed by typing.
    doc.set_cursor(insert_at + 1 + column);
    true
}

/// Delete the current line or selected block, including its line break.
pub fn delete_lines(doc: &mut Document) -> bool {
    if doc.len_chars() == 0 {
        return false;
    }
    if doc.has_multiple_carets() {
        return delete_lines_multi(doc);
    }
    let lines = selected_lines(doc);
    let start = doc.storage().line_start(lines.start);
    let mut end = line_end(doc, lines.end - 1);
    // Remove the trailing newline when there is one; otherwise remove the
    // preceding one so we do not leave a blank line behind.
    if end < doc.len_chars() {
        end += 1;
    } else if start > 0 {
        doc.delete_range(start - 1..end);
        let new_cursor = (start - 1).min(doc.len_chars());
        doc.set_cursor(new_cursor);
        return true;
    }
    if start == end {
        return false;
    }
    doc.delete_range(start..end);
    doc.set_cursor(start.min(doc.len_chars()));
    true
}

/// Move the current line or selected block up or down by one line.
pub fn move_lines(doc: &mut Document, up: bool) -> bool {
    if doc.has_multiple_carets() {
        return move_lines_multi(doc, up);
    }
    let lines = selected_lines(doc);
    let last_line = doc.line_count().saturating_sub(1);
    if up && lines.start == 0 {
        return false;
    }
    if !up && lines.end > last_line {
        return false;
    }

    let (region_start, region_end) = if up {
        (
            doc.storage().line_start(lines.start - 1),
            line_end_with_newline(doc, lines.end - 1),
        )
    } else {
        (
            doc.storage().line_start(lines.start),
            line_end_with_newline(doc, lines.end),
        )
    };

    let region = doc.storage().slice_chars(region_start, region_end);
    let had_trailing_newline = region.ends_with('\n');
    let body = region.strip_suffix('\n').unwrap_or(&region);
    let block: Vec<&str> = body.split('\n').collect();
    let rebuilt = if up {
        // [above, block...] -> [block..., above]
        let mut parts: Vec<&str> = block[1..].to_vec();
        parts.push(block[0]);
        parts.join("\n")
    } else {
        // [block..., below] -> [below, block...]
        let n = block.len();
        if n < 2 {
            return false;
        }
        let mut parts: Vec<&str> = Vec::with_capacity(n);
        parts.push(block[n - 1]);
        parts.extend_from_slice(&block[..n - 1]);
        parts.join("\n")
    };

    // Preserve the trailing newline structure of the region.
    let rebuilt = if had_trailing_newline {
        format!("{rebuilt}\n")
    } else {
        rebuilt
    };
    if rebuilt == region {
        return false;
    }

    let cursor_col = doc
        .cursor()
        .saturating_sub(doc.storage().line_start(lines.start));
    doc.replace_range(
        region_start,
        region_end,
        &rebuilt,
        crate::buffer::TxKind::Other,
    );

    let new_first = if up { lines.start - 1 } else { lines.start + 1 };
    let new_start = doc
        .storage()
        .line_start(new_first.min(doc.line_count() - 1));
    doc.set_cursor(new_start + cursor_col);
    true
}

/// Comment or uncomment the selected lines.
pub fn toggle_comment(doc: &mut Document) -> bool {
    let Some(marker) = line_comment(doc.language()) else {
        return false;
    };
    if doc.has_multiple_carets() {
        return toggle_comment_multi(doc, marker);
    }
    let lines = selected_lines(doc);
    let had_selection = doc.has_selection();

    // Uncomment when every non-blank line already carries the marker.
    let mut all_commented = true;
    let mut any_content = false;
    for line in lines.clone() {
        let text = doc.line_text(line);
        if text.trim().is_empty() {
            continue;
        }
        any_content = true;
        if !text.trim_start().starts_with(marker) {
            all_commented = false;
            break;
        }
    }
    if !any_content {
        return false;
    }

    let mut edits = Vec::new();
    for line in lines.clone() {
        let text = doc.line_text(line);
        if text.trim().is_empty() {
            continue;
        }
        let indent = text.len() - text.trim_start().len();
        let line_start = doc.storage().line_start(line);
        if all_commented {
            // Remove the marker and one following space if present.
            let after = text[indent + marker.len()..].to_string();
            let extra = usize::from(after.starts_with(' '));
            edits.push(Edit::delete(
                line_start + indent..line_start + indent + marker.len() + extra,
            ));
        } else {
            edits.push(Edit::insert(line_start + indent, format!("{marker} ")));
        }
    }
    if edits.is_empty() {
        return false;
    }
    let cursor = doc.cursor();
    let changed = doc.apply_batch(edits, cursor);
    if changed && had_selection {
        restore_line_selection(doc, lines);
    }
    changed
}

/// Duplicate every caret's line block below itself.
fn duplicate_lines_multi(doc: &mut Document) -> bool {
    let blocks = caret_blocks(doc);
    let primary = primary_block(doc, &blocks);
    let storage_line_start = |line: usize| doc.storage().line_start(line);
    let mut edits = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let block_text: Vec<String> = (block.start..block.end).map(|l| doc.line_text(l)).collect();
        if block_text.is_empty() {
            continue;
        }
        let joined = block_text.join("\n");
        let caret = doc.carets().into_iter().find(|caret| {
            let lines = caret_lines(doc, *caret);
            lines.start >= block.start && lines.end <= block.end
        });
        let column = caret.map_or(0, |caret| {
            let line = doc.storage().line_of_char(caret.pos);
            caret.pos.saturating_sub(storage_line_start(line))
        });
        let insert_at = line_end(doc, block.end - 1);
        let payload = format!("\n{joined}");
        // The caret lands on the copy at the same column, which is what makes
        // "duplicate, then type" work without a second keystroke.
        let back = joined.chars().count().saturating_sub(column);
        edits.push(
            CaretEdit::new(
                insert_at..insert_at,
                payload,
                index == primary.unwrap_or(usize::MAX),
            )
            .leaving_caret_back(back),
        );
    }
    if edits.is_empty() {
        return false;
    }
    doc.apply_caret_edits(edits, TxKind::Other)
}

/// Delete every caret's line block.
fn delete_lines_multi(doc: &mut Document) -> bool {
    let blocks = caret_blocks(doc);
    let primary = primary_block(doc, &blocks);
    let len = doc.len_chars();
    let last_line = doc.line_count().saturating_sub(1);
    let mut edits = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let start = doc.storage().line_start(block.start);
        let end = line_end(doc, block.end - 1);
        let (from, to) = if end < len {
            (start, end + 1)
        } else if block.end - 1 == last_line && start > 0 {
            // The last line has no trailing break: take the preceding one so the
            // document does not keep a blank line where the text used to be.
            (start - 1, end)
        } else if start == end {
            continue;
        } else {
            (start, end)
        };
        edits.push(CaretEdit::delete(from..to, Some(index) == primary));
    }
    if edits.is_empty() {
        return false;
    }
    doc.apply_caret_edits(edits, TxKind::Other)
}

/// Move every caret's line block up or down by one line.
///
/// Adjacent blocks were merged by [`caret_blocks`], so a block never moves into
/// another one and the result does not depend on the order the blocks are
/// processed in.
fn move_lines_multi(doc: &mut Document, up: bool) -> bool {
    let blocks = caret_blocks(doc);
    let last_line = doc.line_count().saturating_sub(1);
    if up && blocks.first().map(|b| b.start) == Some(0) {
        return false;
    }
    if !up && blocks.last().map(|b| b.end - 1) == Some(last_line) {
        return false;
    }
    let primary = primary_block(doc, &blocks);
    let mut edits = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let (region_start, region_end) = if up {
            (
                doc.storage().line_start(block.start - 1),
                line_end_with_newline(doc, block.end - 1),
            )
        } else {
            (
                doc.storage().line_start(block.start),
                line_end_with_newline(doc, block.end),
            )
        };
        let region = doc.storage().slice_chars(region_start, region_end);
        let had_trailing_newline = region.ends_with('\n');
        let body = region.strip_suffix('\n').unwrap_or(&region);
        let parts: Vec<&str> = body.split('\n').collect();
        let rebuilt = if up {
            let mut moved: Vec<&str> = parts[1..].to_vec();
            moved.push(parts[0]);
            moved.join("\n")
        } else {
            if parts.len() < 2 {
                continue;
            }
            let n = parts.len();
            let mut moved: Vec<&str> = Vec::with_capacity(n);
            moved.push(parts[n - 1]);
            moved.extend_from_slice(&parts[..n - 1]);
            moved.join("\n")
        };
        let inserted = if had_trailing_newline {
            format!("{rebuilt}\n")
        } else {
            rebuilt
        };
        if inserted == region {
            continue;
        }
        let caret = doc.carets().into_iter().find(|caret| {
            let lines = caret_lines(doc, *caret);
            lines.start >= block.start && lines.end <= block.end
        });
        let rel = caret.map_or(0, |caret| {
            caret
                .pos
                .saturating_sub(doc.storage().line_start(block.start))
        });
        // Where the block starts inside the rebuilt region: after the line it
        // swapped with when moving down.
        let offset = if up {
            rel
        } else {
            parts[parts.len() - 1].chars().count() + 1 + rel
        };
        let back = inserted.chars().count().saturating_sub(offset);
        edits.push(
            CaretEdit::new(region_start..region_end, inserted, Some(index) == primary)
                .leaving_caret_back(back),
        );
    }
    if edits.is_empty() {
        return false;
    }
    doc.apply_caret_edits(edits, TxKind::Other)
}

/// Comment or uncomment every caret's line block, all in the same direction.
///
/// The whole set is commented or uncommented together: with two carets, one on a
/// commented line and one on a bare line, "toggle" has to mean one thing. The
/// rule is the single-caret rule extended to the union of the blocks.
fn toggle_comment_multi(doc: &mut Document, marker: &str) -> bool {
    let blocks = caret_blocks(doc);
    let mut lines: Vec<usize> = blocks.iter().flat_map(|b| b.start..b.end).collect();
    lines.dedup();

    let mut all_commented = true;
    let mut any_content = false;
    for &line in &lines {
        let text = doc.line_text(line);
        if text.trim().is_empty() {
            continue;
        }
        any_content = true;
        if !text.trim_start().starts_with(marker) {
            all_commented = false;
            break;
        }
    }
    if !any_content {
        return false;
    }

    let primary_lines = caret_lines(doc, doc.primary_caret());
    let marker_len = marker.chars().count();
    let mut edits = Vec::new();
    for &line in &lines {
        let text = doc.line_text(line);
        if text.trim().is_empty() {
            continue;
        }
        let indent = text.chars().count() - text.trim_start().chars().count();
        let line_start = doc.storage().line_start(line);
        let marker_at = line_start + indent;
        let is_primary = primary_lines.contains(&line);
        // How many characters the marker plus its optional space occupy here.
        let strip = if all_commented {
            let rest = doc
                .storage()
                .slice_chars(marker_at, line_start + text.chars().count());
            marker_len + usize::from(rest.chars().nth(marker_len) == Some(' '))
        } else {
            0
        };

        match caret_on_line(doc, line) {
            // Replace the prefix up to the caret, so the caret keeps its column:
            // the edit ends where the caret is, and the caret sits at the end of
            // what the edit inserted.
            Some(pos) if pos >= marker_at && (!all_commented || pos >= marker_at + strip) => {
                let slice = doc.storage().slice_chars(marker_at, pos);
                let replacement = if all_commented {
                    slice.chars().skip(strip).collect::<String>()
                } else {
                    format!("{marker} {slice}")
                };
                edits.push(CaretEdit::new(marker_at..pos, replacement, is_primary));
            }
            _ => {
                // No caret on this line, or one that sits inside the marker
                // itself: change the line and leave the caret alone rather than
                // moving it somewhere surprising.
                let edit = if all_commented {
                    CaretEdit::delete(marker_at..marker_at + strip, false)
                } else {
                    CaretEdit::insert(marker_at, format!("{marker} "), false)
                };
                edits.push(edit.text_only());
            }
        }
    }
    if edits.is_empty() {
        return false;
    }
    doc.apply_caret_edits(edits, TxKind::Other)
}

/// Indent every caret's line block by one unit.
fn indent_multi(doc: &mut Document, unit: &str) -> bool {
    let blocks = caret_blocks(doc);
    let primary_lines = caret_lines(doc, doc.primary_caret());
    let mut edits = Vec::new();
    for block in &blocks {
        for line in block.clone() {
            let start = doc.storage().line_start(line);
            let is_primary = primary_lines.contains(&line);
            match caret_on_line(doc, line) {
                Some(pos) if pos >= start => {
                    let slice = doc.storage().slice_chars(start, pos);
                    edits.push(CaretEdit::new(
                        start..pos,
                        format!("{unit}{slice}"),
                        is_primary,
                    ));
                }
                _ => edits.push(CaretEdit::insert(start, unit.to_string(), false).text_only()),
            }
        }
    }
    if edits.is_empty() {
        return false;
    }
    doc.apply_caret_edits(edits, TxKind::Other)
}

/// Remove one indent level from every caret's line block.
fn dedent_multi(doc: &mut Document, tab_width: usize) -> bool {
    let blocks = caret_blocks(doc);
    let primary_lines = caret_lines(doc, doc.primary_caret());
    let mut edits = Vec::new();
    for block in &blocks {
        for line in block.clone() {
            let text = doc.line_text(line);
            let start = doc.storage().line_start(line);
            let mut removed = 0usize;
            for c in text.chars() {
                if c == ' ' && removed < tab_width {
                    removed += 1;
                } else if c == '\t' && removed == 0 {
                    removed = 1;
                    break;
                } else {
                    break;
                }
            }
            if removed == 0 {
                continue;
            }
            let is_primary = primary_lines.contains(&line);
            match caret_on_line(doc, line) {
                Some(pos) if pos >= start + removed => {
                    let slice = doc.storage().slice_chars(start + removed, pos);
                    edits.push(CaretEdit::new(start..pos, slice, is_primary));
                }
                _ => {
                    edits.push(CaretEdit::delete(start..start + removed, false).text_only());
                }
            }
        }
    }
    if edits.is_empty() {
        return false;
    }
    doc.apply_caret_edits(edits, TxKind::Other)
}

/// Indent every selected line by one unit, or insert a unit at the cursor.
pub fn indent(doc: &mut Document, unit: &str) -> bool {
    if doc.has_multiple_carets() {
        return indent_multi(doc, unit);
    }
    if doc.has_selection() {
        let lines = selected_lines(doc);
        let mut edits = Vec::new();
        for line in lines.clone() {
            let start = doc.storage().line_start(line);
            edits.push(Edit::insert(start, unit.to_string()));
        }
        let cursor = doc.cursor() + unit.chars().count();
        let changed = doc.apply_batch(edits, cursor);
        if changed {
            restore_line_selection(doc, lines);
        }
        return changed;
    }
    // A tab at the cursor expands to the next tab stop.
    doc.insert_text(unit);
    true
}

/// Remove one indent level from every selected line, or one tab stop before the
/// cursor.
pub fn dedent(doc: &mut Document, tab_width: usize) -> bool {
    if doc.has_multiple_carets() {
        return dedent_multi(doc, tab_width);
    }
    let had_selection = doc.has_selection();
    let lines = if had_selection {
        selected_lines(doc)
    } else {
        let (line, _) = doc.cursor_line_col();
        line..line + 1
    };

    let mut edits = Vec::new();
    for line in lines.clone() {
        let text = doc.line_text(line);
        let start = doc.storage().line_start(line);
        let mut removed = 0usize;
        for c in text.chars() {
            if c == ' ' && removed < tab_width {
                removed += 1;
            } else if c == '\t' && removed == 0 {
                removed = 1;
                break;
            } else {
                break;
            }
        }
        if removed > 0 {
            edits.push(Edit::delete(start..start + removed));
        }
    }
    if edits.is_empty() {
        return false;
    }
    let shift: usize = edits
        .iter()
        .filter(|e| e.range.start <= doc.cursor())
        .map(|e| e.range.end - e.range.start)
        .sum();
    let cursor = doc.cursor().saturating_sub(shift);
    let changed = doc.apply_batch(edits, cursor);
    if changed && had_selection {
        restore_line_selection(doc, lines);
    }
    changed
}

/// Strip trailing whitespace from every line.
pub fn trim_trailing_whitespace(doc: &mut Document) -> bool {
    let mut edits = Vec::new();
    for line in 0..doc.line_count() {
        let text = doc.line_text(line);
        let trimmed_len = text.trim_end_matches([' ', '\t']).len();
        if trimmed_len != text.len() {
            let start = doc.storage().line_start(line);
            let from = start + text[..trimmed_len].chars().count();
            let to = start + text.chars().count();
            edits.push(Edit::delete(from..to));
        }
    }
    if edits.is_empty() {
        return false;
    }
    let cursor = doc.cursor();
    doc.apply_batch(edits, cursor)
}

/// How far bracket matching scans before giving up. A bound keeps the cost
/// predictable on huge files; the result is cached per revision in `App`.
const BRACKET_SCAN_LIMIT: usize = 20_000;

/// Find the bracket pair around `cursor`.
///
/// Looks at the character under the cursor and the one before it (the usual
/// convention), then scans for the balanced partner. Strings and comments are
/// **not** skipped — that would need the syntax tree; the scan is therefore
/// approximate for pathological input but never wrong about nesting depth.
pub fn matching_brackets(
    storage: &dyn crate::buffer::TextStorage,
    cursor: usize,
) -> Option<(usize, usize)> {
    const PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

    let candidates = [cursor, cursor.saturating_sub(1)];
    for pos in candidates {
        let Some(c) = storage.char_at(pos) else {
            continue;
        };
        for (open, close) in PAIRS {
            if c == open {
                if let Some(found) = scan_bracket(storage, pos, open, close, true) {
                    return Some((pos, found));
                }
            } else if c == close {
                if let Some(found) = scan_bracket(storage, pos, close, open, false) {
                    return Some((found, pos));
                }
            }
        }
    }
    None
}

fn scan_bracket(
    storage: &dyn crate::buffer::TextStorage,
    from: usize,
    same: char,
    other: char,
    forward: bool,
) -> Option<usize> {
    let mut depth = 0i32;
    let len = storage.len_chars();
    if forward {
        let end = (from + BRACKET_SCAN_LIMIT).min(len);
        for i in from..end {
            let c = storage.char_at(i)?;
            if c == same {
                depth += 1;
            } else if c == other {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
    } else {
        let start = from.saturating_sub(BRACKET_SCAN_LIMIT);
        for i in (start..=from).rev() {
            let c = storage.char_at(i)?;
            if c == same {
                depth += 1;
            } else if c == other {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
    }
    None
}

/// Insert text at the cursor on every line touched by the selection (block
/// editing); not exposed as a default binding yet.
pub fn insert_on_each_line(doc: &mut Document, text: &str) -> bool {
    let lines = selected_lines(doc);
    let mut edits = Vec::new();
    for line in lines {
        let start = doc.storage().line_start(line);
        edits.push(Edit::insert(start, text.to_string()));
    }
    let cursor = doc.cursor();
    doc.apply_batch(edits, cursor)
}

// ---------------------------------------------------------------------------
// Multi-cursor
// ---------------------------------------------------------------------------

/// Upper bound on simultaneous carets. Editing cost grows linearly with the
/// caret count, and past this point the feature stops being useful.
pub const MAX_CARETS: usize = 256;

/// Occurrences scanned when looking for the next match of a selection. The
/// search bar uses the same budget, so "select next occurrence" is never slower
/// than an incremental search.
const OCCURRENCE_SCAN_LIMIT: usize = 20_000;

/// Outcome of "add a cursor at the next occurrence".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occurrence {
    /// A caret was added; carries the total number of carets now active.
    Added(usize),
    /// Every remaining occurrence already has a caret.
    Exhausted,
    /// Nothing to search for: no selection and no word under the cursor.
    NoWord,
    /// [`MAX_CARETS`] reached.
    Limit,
}

/// Insert `text` at every caret, replacing each caret's selection.
pub fn insert_at_carets(doc: &mut Document, text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    if !doc.has_multiple_carets() {
        doc.insert_text(text);
        return true;
    }
    let kind = if text.contains('\n') {
        TxKind::Other
    } else {
        TxKind::Insert
    };
    let primary = doc.primary_caret();
    let edits: Vec<CaretEdit> = doc
        .carets()
        .into_iter()
        .map(|caret| {
            let range = caret.selection().unwrap_or(caret.pos..caret.pos);
            CaretEdit::new(range, text, caret == primary)
        })
        .collect();
    doc.apply_caret_edits(edits, kind)
}

/// Insert a line break at every caret, honouring auto-indent.
///
/// When `unit` is given, a caret sitting between a bracket pair opens it onto
/// three lines instead: the closer moves down to its own line and the caret
/// lands on an indented line between the two.
pub fn newline_at_carets(doc: &mut Document, auto_indent: bool, unit: Option<&str>) -> bool {
    let primary = doc.primary_caret();
    let edits: Vec<CaretEdit> = doc
        .carets()
        .into_iter()
        .map(|caret| {
            let range = caret.selection().unwrap_or(caret.pos..caret.pos);
            let opening = if range.is_empty() {
                bracket_pair_at(doc, caret.pos)
            } else {
                None
            };
            match opening {
                Some((open, close)) if unit.is_some() && autopair::expands(open, close) => {
                    let indent = doc.indent_at(caret.pos);
                    let (text, back) = autopair::expanded_newline(&indent, unit.unwrap_or(""));
                    CaretEdit::new(range, text, caret == primary).leaving_caret_back(back)
                }
                _ => {
                    let text = if auto_indent {
                        newline_text(doc, range.start)
                    } else {
                        "\n".to_string()
                    };
                    CaretEdit::new(range, text, caret == primary)
                }
            }
        })
        .collect();
    doc.apply_caret_edits(edits, TxKind::Other)
}

/// The bracket pair the position sits between, if it sits between one.
fn bracket_pair_at(doc: &Document, pos: usize) -> Option<(char, char)> {
    let before = pos.checked_sub(1).and_then(|i| doc.storage().char_at(i))?;
    let after = doc.storage().char_at(pos)?;
    (autopair::closer_for(before) == Some(after)).then_some((before, after))
}

/// The text a newline should insert when the caret sits at `at`: a line break
/// plus the indentation of the line being split.
fn newline_text(doc: &Document, at: usize) -> String {
    let indent = doc.indent_at(at);
    format!("\n{indent}")
}

/// Type one character at every caret, applying the auto-pair rules.
///
/// Returns false when no caret wanted anything special, in which case the
/// caller should fall back to a plain insertion — which is also the cheaper
/// path, since it does not build a batch of edits for the common keystroke.
pub fn type_char_at_carets(doc: &mut Document, typed: char) -> bool {
    let primary = doc.primary_caret();
    let mut special = false;
    let edits: Vec<CaretEdit> = doc
        .carets()
        .into_iter()
        .map(|caret| {
            let range = caret.selection().unwrap_or(caret.pos..caret.pos);
            let selection = (range.start < range.end)
                .then(|| doc.storage().slice_chars(range.start, range.end));
            let before = range
                .start
                .checked_sub(1)
                .and_then(|i| doc.storage().char_at(i));
            let after = doc.storage().char_at(range.end);
            let decision = autopair::decide(
                typed,
                autopair::Around {
                    before,
                    after,
                    selection: selection.as_deref(),
                },
            );
            let is_primary = caret == primary;
            match decision {
                Typed::Plain => CaretEdit::new(range, typed.to_string(), is_primary),
                Typed::Insert {
                    text,
                    caret_back,
                    anchor_back,
                } => {
                    special = true;
                    let edit =
                        CaretEdit::new(range, text, is_primary).leaving_caret_back(caret_back);
                    match anchor_back {
                        Some(back) => edit.keeping_selection_back(back),
                        None => edit,
                    }
                }
                Typed::Step => {
                    special = true;
                    // Replacing the closer with itself changes no text: it only
                    // moves the caret past it, which is what makes a pair feel
                    // like one object rather than two characters.
                    CaretEdit::new(caret.pos..caret.pos + 1, typed.to_string(), is_primary)
                }
            }
        })
        .collect();
    if !special {
        return false;
    }
    doc.apply_caret_edits(edits, TxKind::Insert);
    true
}

/// Delete one grapheme (or the selection) before every caret.
///
/// With `delete_pairs`, a caret sitting inside an empty pair takes both halves:
/// deleting the opener of `()` and leaving the `)` behind would leave the pair
/// half-typed, which is never what backspace meant there.
pub fn backspace_at_carets(doc: &mut Document, delete_pairs: bool) -> bool {
    if !doc.has_multiple_carets() {
        // A selection is what backspace deletes first, pair or no pair: the two
        // characters around the caret are not what the user selected.
        if delete_pairs && !doc.has_selection() {
            if let Some(range) = empty_pair_at(doc, doc.cursor()) {
                doc.replace_range(range.start, range.end, "", TxKind::DeleteBack);
                return true;
            }
        }
        doc.backspace();
        return true;
    }
    let primary = doc.primary_caret();
    let edits: Vec<CaretEdit> = doc
        .carets()
        .into_iter()
        .map(|caret| {
            let range = match caret.selection() {
                Some(sel) => sel,
                None => match empty_pair_at(doc, caret.pos) {
                    Some(pair) if delete_pairs => pair,
                    _ if caret.pos > 0 => {
                        crate::buffer::motion::prev_grapheme(doc.storage(), caret.pos)..caret.pos
                    }
                    // Nothing to delete at the start of the buffer; the empty
                    // edit keeps the caret counted and in place.
                    _ => caret.pos..caret.pos,
                },
            };
            CaretEdit::delete(range, caret == primary)
        })
        .collect();
    doc.apply_caret_edits(edits, TxKind::Other)
}

/// The two characters of the empty pair around `pos`, when the caret sits
/// between one.
fn empty_pair_at(doc: &Document, pos: usize) -> Option<Range<usize>> {
    let before = pos.checked_sub(1).and_then(|i| doc.storage().char_at(i));
    let after = doc.storage().char_at(pos);
    autopair::deletes_pair(before, after).then(|| pos - 1..pos + 1)
}

/// Delete one grapheme (or the selection) after every caret.
pub fn delete_forward_at_carets(doc: &mut Document) -> bool {
    if !doc.has_multiple_carets() {
        doc.delete_forward();
        return true;
    }
    let primary = doc.primary_caret();
    let len = doc.len_chars();
    let edits: Vec<CaretEdit> = doc
        .carets()
        .into_iter()
        .map(|caret| {
            let range = match caret.selection() {
                Some(sel) => sel,
                None if caret.pos < len => {
                    caret.pos..crate::buffer::motion::next_grapheme(doc.storage(), caret.pos)
                }
                None => caret.pos..caret.pos,
            };
            CaretEdit::delete(range, caret == primary)
        })
        .collect();
    doc.apply_caret_edits(edits, TxKind::Other)
}

/// Add a caret one line below (`down`) or above the outermost caret, keeping
/// its visual column. A caret with a selection gets the same selection shifted
/// by one line, which is what makes column editing feel continuous.
pub fn add_cursor_vertical(doc: &mut Document, down: bool, tab_width: usize) -> bool {
    let carets = doc.carets();
    let Some(outer) = (if down { carets.last() } else { carets.first() }).copied() else {
        return false;
    };
    let storage = doc.storage();
    let line = storage.line_of_char(outer.pos);
    let target = if down {
        if line + 1 >= doc.line_count() {
            return false;
        }
        line + 1
    } else {
        if line == 0 {
            return false;
        }
        line - 1
    };

    let col = visual_col_of(storage, storage.line_start(line), outer.pos, tab_width);
    // A caret stacked onto a line that is folded away would type into text
    // nobody can see. It follows the same rule a motion does: downward
    // continues after the fold, upward stops on the header.
    let new_pos = doc.settle_caret_position(position_on_line(doc, target, col, tab_width), down);

    let new_anchor = outer.anchor.and_then(|anchor| {
        let anchor_line = storage.line_of_char(anchor);
        let anchor_target = if down {
            anchor_line + 1
        } else {
            anchor_line.checked_sub(1)?
        };
        if anchor_target >= doc.line_count() {
            return None;
        }
        let anchor_col = visual_col_of(storage, storage.line_start(anchor_line), anchor, tab_width);
        Some(doc.settle_caret_position(
            position_on_line(doc, anchor_target, anchor_col, tab_width),
            down,
        ))
    });

    // A selection that could not be shifted line for line becomes a collapsed
    // caret rather than a partially mapped one.
    let caret = if outer.anchor.is_some() && new_anchor.is_none() {
        Caret::at(new_pos)
    } else {
        Caret {
            pos: new_pos,
            anchor: new_anchor,
        }
    };
    doc.add_caret(caret)
}

/// Character index at visual column `col` on `line`.
fn position_on_line(doc: &Document, line: usize, col: usize, tab_width: usize) -> usize {
    let storage = doc.storage();
    let start = storage.line_start(line);
    let (offset, _) = char_at_visual_col(&storage.line_slice(line), col, tab_width);
    start + offset
}

/// Add a caret at the next occurrence of the current selection (or of the word
/// under the primary caret).
///
/// The first press selects the word under the cursor and adds the next
/// occurrence, matching how "select next occurrence" behaves in mainstream
/// editors: one key, one more caret, repeatable.
///
/// Matching is literal and does not respect word boundaries: a selection of
/// `he` also matches the `he` inside `hello`. That is deliberate. The search
/// text is whatever the user actually selected, and silently widening a
/// partial selection to whole words makes it impossible to rename a fragment
/// that appears inside larger identifiers.
pub fn add_cursor_to_next_occurrence(doc: &mut Document) -> Occurrence {
    if doc.caret_count() >= MAX_CARETS {
        return Occurrence::Limit;
    }

    let needle = match doc.selection() {
        Some(sel) => doc.storage().slice_chars(sel.start, sel.end),
        None => {
            let word = doc.word_at_cursor();
            if word.is_empty() {
                return Occurrence::NoWord;
            }
            select_word_at_cursor(doc);
            word
        }
    };
    if needle.is_empty() || needle.contains('\n') {
        return Occurrence::NoWord;
    }

    let from = doc.max_caret_end();
    let len = needle.chars().count();
    let starts = doc
        .storage()
        .find_literal(&needle, true, OCCURRENCE_SCAN_LIMIT);

    let found = starts
        .into_iter()
        .find(|&start| start >= from && doc.caret_at(start).is_none());
    let Some(start) = found else {
        return Occurrence::Exhausted;
    };

    // Mirror the primary selection's direction so both carets keep their
    // cursor on the same edge. Adding an always-forward caret next to a
    // selection made backwards leaves the two cursors on opposite ends of
    // their words, and the first arrow key then splits them apart.
    let caret = if doc.primary_caret().is_backward() {
        Caret::selecting(start, start + len)
    } else {
        Caret::selecting(start + len, start)
    };
    if doc.add_caret(caret) {
        Occurrence::Added(doc.caret_count())
    } else {
        Occurrence::Exhausted
    }
}

/// Select the word under the primary caret. No-op when the caret is not on a
/// word character.
pub fn select_word_at_cursor(doc: &mut Document) {
    let storage = doc.storage();
    let line = storage.line_of_char(doc.cursor());
    let start = storage.line_start(line);
    let text = storage.line_slice(line);
    let chars: Vec<char> = text.chars().collect();
    let col = doc.cursor().saturating_sub(start);
    if col >= chars.len() {
        return;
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
    if lo == hi {
        return;
    }
    // Not `select_range`: that would drop the cursors already stacked.
    doc.set_primary_selection(start + lo..start + hi);
}

/// Select the whole line under the primary caret, excluding its newline.
///
/// Triple-clicking a line is the usual way to reach this; an empty line leaves
/// a collapsed caret rather than a zero-width selection.
pub fn select_line_at_cursor(doc: &mut Document) {
    let line = doc.storage().line_of_char(doc.cursor());
    let start = doc.storage().line_start(line);
    let end = line_end(doc, line);
    if start == end {
        doc.set_cursor(start);
        return;
    }
    doc.set_primary_selection(start..end);
}

/// Clipboard payload for the current caret set.
///
/// With one caret this keeps the familiar behaviour: the selection, or the
/// current line when nothing is selected. With several carets only real
/// selections are collected, one per line, so the copied text matches exactly
/// what [`cut_at_carets`] would remove.
pub fn clipboard_text(doc: &Document) -> String {
    if !doc.has_multiple_carets() {
        return match doc.selection() {
            Some(_) => doc.selected_text(),
            None => {
                let line = doc.cursor_line_col().0;
                format!("{}\n", doc.line_text(line))
            }
        };
    }
    doc.selections()
        .into_iter()
        .map(|sel| doc.storage().slice_chars(sel.start, sel.end))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Delete every caret's selection in one transaction.
///
/// Collapsed carets are left alone: deleting their line would overlap with a
/// neighbouring caret on the same line, and a half-applied block delete is
/// worse than a no-op.
pub fn cut_at_carets(doc: &mut Document) -> bool {
    if !doc.has_multiple_carets() {
        let Some(sel) = doc.selection() else {
            return false;
        };
        doc.delete_range(sel);
        return true;
    }
    let primary = doc.primary_caret();
    let edits: Vec<CaretEdit> = doc
        .carets()
        .into_iter()
        .filter_map(|caret| {
            caret
                .selection()
                .map(|sel| CaretEdit::delete(sel, caret == primary))
        })
        .collect();
    if edits.is_empty() {
        return false;
    }
    doc.apply_caret_edits(edits, TxKind::Other)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Document {
        Document::from_text(text, None)
    }

    #[test]
    fn duplicate_single_line() {
        let mut d = doc("abc");
        d.set_cursor(1);
        assert!(duplicate_lines(&mut d));
        assert_eq!(d.text(), "abc\nabc");
        assert_eq!(d.cursor(), 5);
    }

    #[test]
    fn duplicate_block() {
        let mut d = doc("a\nb\nc");
        d.select_range(0..3); // lines a and b
        assert!(duplicate_lines(&mut d));
        assert_eq!(d.text(), "a\nb\na\nb\nc");
    }

    #[test]
    fn delete_middle_line_keeps_layout() {
        let mut d = doc("a\nb\nc\n");
        d.goto_line(1);
        assert!(delete_lines(&mut d));
        assert_eq!(d.text(), "a\nc\n");
    }

    #[test]
    fn delete_last_line_removes_previous_newline() {
        let mut d = doc("a\nb");
        d.goto_line(1);
        assert!(delete_lines(&mut d));
        assert_eq!(d.text(), "a");
    }

    #[test]
    fn delete_only_line_empties_buffer() {
        let mut d = doc("only");
        assert!(delete_lines(&mut d));
        assert_eq!(d.text(), "");
    }

    #[test]
    fn move_line_up_and_down() {
        let mut d = doc("a\nb\nc\n");
        d.goto_line(1);
        assert!(move_lines(&mut d, true));
        assert_eq!(d.text(), "b\na\nc\n");
        assert!(move_lines(&mut d, false));
        assert_eq!(d.text(), "a\nb\nc\n");
    }

    #[test]
    fn move_line_at_boundary_is_noop() {
        let mut d = doc("a\nb");
        d.goto_line(0);
        assert!(!move_lines(&mut d, true));
        d.goto_line(1);
        assert!(!move_lines(&mut d, false));
    }

    #[test]
    fn toggle_comment_adds_and_removes() {
        let mut d = Document::from_text("let a = 1;\nlet b = 2;\n", None);
        d.set_path(Some(std::path::PathBuf::from("x.rs")));
        d.select_all();
        assert!(toggle_comment(&mut d));
        assert_eq!(d.text(), "// let a = 1;\n// let b = 2;\n");
        assert!(toggle_comment(&mut d));
        assert_eq!(d.text(), "let a = 1;\nlet b = 2;\n");
    }

    #[test]
    fn toggle_comment_preserves_indent() {
        let mut d = Document::from_text("    x\n", None);
        d.set_path(Some(std::path::PathBuf::from("x.rs")));
        d.select_all();
        toggle_comment(&mut d);
        assert_eq!(d.text(), "    // x\n");
    }

    #[test]
    fn toggle_comment_unsupported_language() {
        let mut d = doc("plain");
        assert!(!toggle_comment(&mut d));
    }

    #[test]
    fn indent_and_dedent_block() {
        let mut d = doc("a\nb\n");
        d.select_all();
        assert!(indent(&mut d, "  "));
        assert_eq!(d.text(), "  a\n  b\n");
        assert!(dedent(&mut d, 2));
        assert_eq!(d.text(), "a\nb\n");
    }

    #[test]
    fn dedent_stops_at_content() {
        let mut d = doc("  x\n");
        d.select_all();
        assert!(dedent(&mut d, 4));
        assert_eq!(d.text(), "x\n");
    }

    #[test]
    fn trim_trailing_whitespace_removes_spaces_and_tabs() {
        let mut d = doc("a  \nb\t\nc\n");
        assert!(trim_trailing_whitespace(&mut d));
        assert_eq!(d.text(), "a\nb\nc\n");
        assert!(!trim_trailing_whitespace(&mut d), "idempotent");
    }

    #[test]
    fn batch_edit_is_one_undo_step() {
        let mut d = doc("a  \nb  \n");
        assert!(trim_trailing_whitespace(&mut d));
        assert_eq!(d.text(), "a\nb\n");
        assert!(d.undo());
        assert_eq!(d.text(), "a  \nb  \n", "one undo restores every line");
    }

    #[test]
    fn duplicate_then_undo_restores() {
        let mut d = doc("x\ny");
        d.goto_line(0);
        duplicate_lines(&mut d);
        assert_eq!(d.text(), "x\nx\ny");
        assert!(d.undo());
        assert_eq!(d.text(), "x\ny");
    }

    // ------------------------------------------------------------ multi-cursor

    fn with_carets(text: &str, positions: &[usize]) -> Document {
        let mut d = Document::from_text(text, None);
        d.set_cursor(positions[0]);
        for &p in &positions[1..] {
            assert!(d.add_caret(Caret::at(p)), "caret {p} rejected");
        }
        d
    }

    fn caret_positions(d: &Document) -> Vec<usize> {
        d.carets().iter().map(|c| c.pos).collect()
    }

    #[test]
    fn typing_reaches_every_caret() {
        let mut d = with_carets("aaa\nbbb\nccc", &[0, 4, 8]);
        assert!(insert_at_carets(&mut d, "X"));
        assert_eq!(d.text(), "Xaaa\nXbbb\nXccc");
        assert_eq!(d.caret_count(), 3);
        assert_eq!(caret_positions(&d), vec![1, 6, 11]);
    }

    #[test]
    fn typing_replaces_every_selection() {
        let mut d = Document::from_text("foo bar foo", None);
        d.select_range(0..3);
        d.add_caret(Caret::selecting(11, 8));
        assert!(insert_at_carets(&mut d, "X"));
        assert_eq!(d.text(), "X bar X");
    }

    #[test]
    fn backspace_deletes_before_every_caret() {
        let mut d = with_carets("abc\nabc\nabc", &[3, 7, 11]);
        assert!(backspace_at_carets(&mut d, false));
        assert_eq!(d.text(), "ab\nab\nab");
        assert_eq!(d.caret_count(), 3);
    }

    #[test]
    fn backspace_at_the_buffer_start_is_safe() {
        let mut d = with_carets("ab", &[0, 2]);
        assert!(backspace_at_carets(&mut d, false));
        assert_eq!(d.text(), "a");
    }

    #[test]
    fn delete_forward_removes_after_every_caret() {
        let mut d = with_carets("abc\nabc", &[0, 4]);
        assert!(delete_forward_at_carets(&mut d));
        assert_eq!(d.text(), "bc\nbc");
    }

    #[test]
    fn newline_auto_indents_each_line() {
        let mut d = with_carets("    one\n    two", &[7, 15]);
        assert!(newline_at_carets(&mut d, true, None));
        assert_eq!(d.text(), "    one\n    \n    two\n    ");
    }

    #[test]
    fn add_cursor_below_keeps_the_column() {
        let mut d = doc("abc\ndef\nghi");
        d.set_cursor(1);
        assert!(add_cursor_vertical(&mut d, true, 4));
        assert_eq!(caret_positions(&d), vec![1, 5]);
    }

    #[test]
    fn add_cursor_above_walks_up_from_the_top_caret() {
        let mut d = doc("abc\ndef\nghi");
        d.set_cursor(9);
        assert!(add_cursor_vertical(&mut d, false, 4));
        assert_eq!(caret_positions(&d), vec![5, 9]);
    }

    #[test]
    fn add_cursor_beyond_the_last_line_is_a_noop() {
        let mut d = doc("abc");
        assert!(!add_cursor_vertical(&mut d, true, 4));
        assert!(!add_cursor_vertical(&mut d, false, 4));
        assert_eq!(d.caret_count(), 1);
    }

    #[test]
    fn add_cursor_shifts_a_selection_down_a_line() {
        let mut d = doc("abc\ndef");
        d.select_range(0..2);
        assert!(add_cursor_vertical(&mut d, true, 4));
        let carets = d.carets();
        assert_eq!(carets.len(), 2);
        let extra = carets.iter().find(|c| c.pos != d.cursor()).unwrap();
        assert_eq!(extra.selection(), Some(4..6));
    }

    #[test]
    fn next_occurrence_selects_the_word_then_extends() {
        let mut d = doc("foo bar foo baz foo");
        d.set_cursor(1);
        assert_eq!(
            add_cursor_to_next_occurrence(&mut d),
            Occurrence::Added(2),
            "the first press selects the word and adds its next match"
        );
        assert_eq!(d.selection(), Some(0..3));
        let carets = d.carets();
        assert_eq!(carets[1].selection(), Some(8..11));

        assert_eq!(add_cursor_to_next_occurrence(&mut d), Occurrence::Added(3));
        assert_eq!(add_cursor_to_next_occurrence(&mut d), Occurrence::Exhausted);
        assert_eq!(d.caret_count(), 3);
    }

    #[test]
    fn next_occurrence_keeps_the_selection_direction() {
        let mut d = doc("abc xabcdd");
        d.set_cursor(3);
        d.set_cursor_extending(0);
        assert!(d.primary_caret().is_backward(), "selected right to left");

        assert_eq!(add_cursor_to_next_occurrence(&mut d), Occurrence::Added(2));
        let added = d
            .carets()
            .into_iter()
            .find(|c| c.pos != d.cursor())
            .expect("a second caret");
        assert_eq!(added.selection(), Some(5..8));
        assert!(
            added.is_backward(),
            "the added caret mirrors the primary's direction, so both cursors \
             sit on the same edge of their word"
        );
    }

    #[test]
    fn next_occurrence_is_literal_not_whole_word() {
        let mut d = doc("cat category cat");
        d.set_cursor(0);
        assert_eq!(add_cursor_to_next_occurrence(&mut d), Occurrence::Added(2));
        assert_eq!(
            d.carets()[1].selection(),
            Some(4..7),
            "`cat` inside `category` matches: the search is literal"
        );
    }

    #[test]
    fn next_occurrence_matches_inside_longer_words() {
        // A partial-word selection is searched for verbatim.
        let mut d = doc("hello help");
        d.select_range(0..2);
        assert_eq!(add_cursor_to_next_occurrence(&mut d), Occurrence::Added(2));
        assert_eq!(
            d.carets()[1].selection(),
            Some(6..8),
            "the `he` inside `help` is the next literal match"
        );

        // And a standalone occurrence is reached just the same.
        let mut d = doc("hello he");
        d.select_range(0..2);
        assert_eq!(add_cursor_to_next_occurrence(&mut d), Occurrence::Added(2));
        assert_eq!(d.carets()[1].selection(), Some(6..8));
    }

    #[test]
    fn next_occurrence_needs_a_word() {
        let mut d = doc("   ");
        d.set_cursor(1);
        assert_eq!(add_cursor_to_next_occurrence(&mut d), Occurrence::NoWord);
        assert_eq!(d.caret_count(), 1);
    }

    #[test]
    fn clipboard_text_joins_every_selection() {
        let mut d = doc("foo bar foo");
        d.select_range(0..3);
        d.add_caret(Caret::selecting(11, 8));
        assert_eq!(clipboard_text(&d), "foo\nfoo");
    }

    #[test]
    fn cut_removes_every_selection() {
        let mut d = doc("foo bar foo");
        d.select_range(0..3);
        d.add_caret(Caret::selecting(11, 8));
        assert!(cut_at_carets(&mut d));
        assert_eq!(d.text(), " bar ");
        assert_eq!(
            caret_positions(&d),
            vec![0, 5],
            "each caret stays where its own selection was"
        );
    }
}
