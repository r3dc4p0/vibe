//! Overlays: command palette, find/replace bar, prompts, confirmations, help.
//!
//! Every overlay is drawn on top of the editor into the same buffer, so no
//! terminal-level tricks are needed and the editor stays visible underneath
//! (dimmed by the panel background).

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::Frame;

use super::{App, Confirm, Overlay, Palette, PaletteItem, PaletteMode, PathPrompt};
use crate::commands::{Category, Command};
use crate::keymap::KeyChord;
use crate::theme::Theme;

use super::chrome::{centered, draw_field, fit, panel, wipe, Deco};

/// Draw whichever overlay is open. Returns the cursor position, if any.
///
/// The overlay value is moved out of `App` for the duration of the call so the
/// renderer can hold `&mut Buffer` and `&mut Overlay` at once without unsafe
/// code or interior mutability.
pub fn draw(frame: &mut Frame, app: &mut App) -> Option<(u16, u16)> {
    let area = frame.area();
    let theme = app.theme.clone();
    let deco = Deco::for_app(app);
    let counter = app.search.counter();
    let overlay = std::mem::replace(&mut app.ui.overlay, Overlay::None);
    let buf = frame.buffer_mut();

    let (result, restored) = match overlay {
        Overlay::None => (None, Overlay::None),
        Overlay::Palette(mut p) => {
            let r = draw_palette(buf, area, &theme, deco, &mut p, &counter);
            (r, Overlay::Palette(p))
        }
        Overlay::Find(mut f) => {
            let r = draw_find_bar(buf, area, &theme, &mut f, &counter);
            (r, Overlay::Find(f))
        }
        Overlay::Replace(mut r) => {
            let c = draw_replace_bar(buf, area, &theme, &mut r, &counter);
            (c, Overlay::Replace(r))
        }
        Overlay::GotoLine(input) => {
            let value = input.value().to_string();
            let cursor = input.cursor();
            let r = draw_prompt(buf, area, &theme, " Go to line: ", &value, cursor, "");
            (r, Overlay::GotoLine(input))
        }
        Overlay::Indent(input) => {
            let value = input.value().to_string();
            let cursor = input.cursor();
            let r = draw_prompt(
                buf,
                area,
                &theme,
                " Indentation: ",
                &value,
                cursor,
                " 2/4/8/tab ",
            );
            (r, Overlay::Indent(input))
        }
        Overlay::Open(mut p) => {
            let r = draw_path_prompt(buf, area, &theme, deco, " Open file: ", &mut p);
            (r, Overlay::Open(p))
        }
        Overlay::SaveAs(mut p) => {
            let r = draw_path_prompt(buf, area, &theme, deco, " Save as: ", &mut p);
            (r, Overlay::SaveAs(p))
        }
        Overlay::Confirm(c) => {
            let r = draw_confirm(buf, area, &theme, deco, &c);
            (r, Overlay::Confirm(c))
        }
        Overlay::Help(mut h) => {
            let lines = help_lines(app);
            let r = draw_help(buf, area, &theme, deco, &lines, &mut h);
            (r, Overlay::Help(h))
        }
        Overlay::KeyReport(mut k) => {
            let r = draw_key_report(buf, area, &theme, deco, &mut k);
            (r, Overlay::KeyReport(k))
        }
        Overlay::Messages(mut m) => {
            let r = draw_messages(buf, area, &theme, deco, &mut m, &app.ui.messages);
            (r, Overlay::Messages(m))
        }
        Overlay::Recovery(mut state) => {
            let r = draw_recovery(buf, area, &theme, deco, &mut state);
            (r, Overlay::Recovery(state))
        }
    };

    app.ui.overlay = restored;
    result
}

/// A separator with a group's name in the middle of it.
///
/// The rule runs the full width and the name is painted over it, which is the
/// only way to have the label *in* the line rather than above it: a whole-cell
/// `─` sits in the middle of the row, so the text interrupts it exactly where
/// the eye expects a section title.
fn draw_group(buf: &mut Buffer, rect: Rect, name: &str, theme: &Theme) {
    // `border`, not `line`: a separator has to be seen, and `line` is the shade
    // for a seam between two surfaces, which this is not. The same lesson the
    // indent guides taught — a rule the colour of its background is not a rule.
    let rule = Style::default().bg(theme.overlay_bg).fg(theme.border);
    buf.set_style(rect, rule);
    buf.set_string(rect.x, rect.y, "─".repeat(rect.width as usize), rule);

    let label = format!(" {name} ");
    let width = label.chars().count() as u16;
    if width >= rect.width {
        return;
    }
    let x = rect.x + (rect.width - width) / 2;
    buf.set_string(
        x,
        rect.y,
        &label,
        Style::default()
            .bg(theme.overlay_bg)
            .fg(theme.overlay_title)
            .add_modifier(Modifier::BOLD),
    );
}

fn draw_palette(
    buf: &mut Buffer,
    area: Rect,
    theme: &Theme,
    deco: Deco,
    palette: &mut Palette,
    _counter: &str,
) -> Option<(u16, u16)> {
    let rect = centered(area, 80, 60);
    let title = match palette.mode {
        PaletteMode::Commands => "Commands",
        PaletteMode::Files => "Open File",
        PaletteMode::Compare => "Compare with",
    };
    let inner = panel(buf, rect, title, theme, deco);
    if inner.height < 2 {
        return None;
    }

    let field_row = Rect::new(inner.x, inner.y, inner.width, 1);
    buf.set_style(field_row, Style::default().bg(theme.overlay_bg));
    let cursor = draw_field(
        buf,
        field_row,
        "› ",
        palette.input.value(),
        palette.input.cursor(),
        theme,
        true,
    );

    // Separator. The pixel style draws the field's bottom edge inside its own
    // row, so the divider is a hairline rather than a row of `─`.
    if inner.height >= 3 {
        let (glyph, colour) = if deco.hairline_panels {
            ("▁", theme.line)
        } else {
            ("─", theme.border)
        };
        buf.set_string(
            inner.x,
            inner.y + 1,
            glyph.repeat(inner.width as usize),
            Style::default().fg(colour),
        );
    }

    let list_top = inner.y + 2;
    let list_h = inner.height.saturating_sub(3) as usize;
    if list_h == 0 {
        return cursor.map(|x| (x, field_row.y));
    }

    // Keep the selection visible.
    if palette.selected < palette.scroll {
        palette.scroll = palette.selected;
    } else if palette.selected >= palette.scroll + list_h {
        palette.scroll = palette.selected + 1 - list_h;
    }

    for row in 0..list_h {
        let idx = palette.scroll + row;
        if idx >= palette.items.len() {
            break;
        }
        let y = list_top + row as u16;
        let row_rect = Rect::new(inner.x, y, inner.width, 1);
        match &palette.items[idx] {
            PaletteItem::Group(name) => draw_group(buf, row_rect, name, theme),
            PaletteItem::Entry {
                label,
                detail,
                positions,
                ..
            } => {
                let is_sel = idx == palette.selected;
                let style = if is_sel {
                    Style::default()
                        .bg(theme.overlay_sel_bg)
                        .fg(theme.overlay_sel_fg)
                } else {
                    Style::default().bg(theme.overlay_bg).fg(theme.fg)
                };
                buf.set_style(row_rect, style);

                let w = inner.width as usize;
                let detail_w = detail.chars().count() + 1;
                let label_w = w.saturating_sub(detail_w + 1);
                let shown = fit(label, label_w);
                buf.set_string(inner.x, y, &shown, style);
                if !detail.is_empty() && detail_w < w {
                    buf.set_string(
                        inner.x + (w - detail_w) as u16,
                        y,
                        fit(detail, detail_w),
                        if is_sel {
                            style
                        } else {
                            Style::default().bg(theme.overlay_bg).fg(theme.dim)
                        },
                    );
                }
                // Highlight matched characters.
                for &pos in positions {
                    if pos >= shown.chars().count() {
                        break;
                    }
                    let x = inner.x + pos as u16;
                    if x >= inner.x + inner.width {
                        break;
                    }
                    let ch = shown.chars().nth(pos).unwrap_or(' ');
                    let hl = Style::default()
                        .bg(if is_sel {
                            theme.overlay_sel_bg
                        } else {
                            theme.overlay_bg
                        })
                        .fg(theme.overlay_title)
                        .add_modifier(Modifier::BOLD);
                    buf[(x, y)].set_symbol(&ch.to_string()).set_style(hl);
                }
            }
        }
    }

    // Footer count. Headings are not choices, so they are not counted: "12/64"
    // is the position among commands, which is what the reader is keeping
    // track of.
    let (here, total) = palette.entry_position();
    let footer = format!(" {here}/{total} ");
    let y = inner.y + inner.height - 1;
    let fw = footer.chars().count() as u16;
    if fw < inner.width {
        buf.set_string(
            inner.x + inner.width - fw,
            y,
            &footer,
            Style::default().fg(theme.dim).bg(theme.overlay_bg),
        );
    }

    cursor.map(|x| (x, field_row.y))
}

fn draw_find_bar(
    buf: &mut Buffer,
    area: Rect,
    theme: &Theme,
    bar: &mut super::FindBar,
    counter: &str,
) -> Option<(u16, u16)> {
    if area.height < 2 {
        return None;
    }
    let row = Rect::new(area.x, area.y + area.height - 1, area.width, 1);
    wipe(buf, row, theme.overlay_bg);
    let label = flags_label(" Find", bar.case_sensitive, bar.whole_word, bar.regex);
    let cx = draw_field(
        buf,
        row,
        &label,
        bar.input.value(),
        bar.input.cursor(),
        theme,
        true,
    );
    draw_counter(buf, row, theme, counter);
    cx.map(|x| (x, row.y))
}

fn draw_replace_bar(
    buf: &mut Buffer,
    area: Rect,
    theme: &Theme,
    bar: &mut super::ReplaceBar,
    counter: &str,
) -> Option<(u16, u16)> {
    if area.height < 3 {
        return None;
    }
    let find_row = Rect::new(area.x, area.y + area.height - 2, area.width, 1);
    let rep_row = Rect::new(area.x, area.y + area.height - 1, area.width, 1);
    wipe(buf, find_row, theme.overlay_bg);
    wipe(buf, rep_row, theme.overlay_bg);

    let label = flags_label(" Find", bar.case_sensitive, bar.whole_word, bar.regex);
    let c1 = draw_field(
        buf,
        find_row,
        &label,
        bar.input.value(),
        bar.input.cursor(),
        theme,
        !bar.focus_replace,
    );
    draw_counter(buf, find_row, theme, counter);

    let c2 = draw_field(
        buf,
        rep_row,
        " Replace: ",
        bar.replace.value(),
        bar.replace.cursor(),
        theme,
        bar.focus_replace,
    );
    if bar.focus_replace {
        c2.map(|x| (x, rep_row.y))
    } else {
        c1.map(|x| (x, find_row.y))
    }
}

fn flags_label(prefix: &str, case_sensitive: bool, whole_word: bool, regex: bool) -> String {
    let mut flags = Vec::new();
    if case_sensitive {
        flags.push("Aa");
    }
    if whole_word {
        flags.push("W");
    }
    if regex {
        flags.push(".*");
    }
    if flags.is_empty() {
        format!("{prefix}: ")
    } else {
        format!("{prefix} [{}]: ", flags.join(" "))
    }
}

fn draw_counter(buf: &mut Buffer, row: Rect, theme: &Theme, counter: &str) {
    let cw = counter.chars().count() as u16 + 2;
    if cw < row.width {
        buf.set_string(
            row.x + row.width - cw,
            row.y,
            format!(" {counter} "),
            Style::default().fg(theme.dim).bg(theme.overlay_bg),
        );
    }
}

fn draw_prompt(
    buf: &mut Buffer,
    area: Rect,
    theme: &Theme,
    label: &str,
    value: &str,
    cursor: usize,
    hint: &str,
) -> Option<(u16, u16)> {
    if area.height < 2 {
        return None;
    }
    let row = Rect::new(area.x, area.y + area.height - 1, area.width, 1);
    wipe(buf, row, theme.overlay_bg);
    let cx = draw_field(buf, row, label, value, cursor, theme, true);
    if !hint.is_empty() {
        let hw = hint.chars().count() as u16 + 1;
        if hw < row.width {
            buf.set_string(
                row.x + row.width - hw,
                row.y,
                hint,
                Style::default().fg(theme.dim).bg(theme.overlay_bg),
            );
        }
    }
    cx.map(|x| (x, row.y))
}

fn draw_path_prompt(
    buf: &mut Buffer,
    area: Rect,
    theme: &Theme,
    deco: Deco,
    label: &str,
    prompt: &mut PathPrompt,
) -> Option<(u16, u16)> {
    if area.height < 2 {
        return None;
    }
    // Completion list floats above the prompt.
    let visible = prompt.completion.len().min(6);
    if visible > 0 && area.height as usize > visible + 3 {
        let h = visible as u16 + 2;
        let w = area.width.min(60);
        let rect = Rect::new(area.x, area.y + area.height - 2 - h + 1, w, h);
        let inner = panel(buf, rect, "Completions", theme, deco);
        for i in 0..visible {
            let y = inner.y + i as u16;
            if y >= inner.y + inner.height {
                break;
            }
            let is_sel = i == prompt.selected;
            let style = if is_sel {
                Style::default()
                    .bg(theme.overlay_sel_bg)
                    .fg(theme.overlay_sel_fg)
            } else {
                Style::default().bg(theme.overlay_bg).fg(theme.fg)
            };
            buf.set_style(Rect::new(inner.x, y, inner.width, 1), style);
            buf.set_string(
                inner.x,
                y,
                fit(&prompt.completion[i], inner.width as usize),
                style,
            );
        }
    }

    let row = Rect::new(area.x, area.y + area.height - 1, area.width, 1);
    wipe(buf, row, theme.overlay_bg);
    let cx = draw_field(
        buf,
        row,
        label,
        prompt.input.value(),
        prompt.input.cursor(),
        theme,
        true,
    );
    cx.map(|x| (x, row.y))
}

fn draw_confirm(
    buf: &mut Buffer,
    area: Rect,
    theme: &Theme,
    deco: Deco,
    confirm: &Confirm,
) -> Option<(u16, u16)> {
    let w = area.width.clamp(20, 70);
    let h = (confirm.items.len() as u16 + 4).min(area.height);
    let rect = Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    let inner = panel(buf, rect, &confirm.title, theme, deco);
    if inner.height < 2 {
        return None;
    }
    buf.set_string(
        inner.x,
        inner.y,
        fit(&confirm.prompt, inner.width as usize),
        Style::default().fg(theme.fg),
    );
    for (i, item) in confirm.items.iter().enumerate() {
        let y = inner.y + 2 + i as u16;
        if y >= inner.y + inner.height {
            break;
        }
        let is_sel = i == confirm.selected;
        let style = if is_sel {
            Style::default()
                .bg(theme.overlay_sel_bg)
                .fg(theme.overlay_sel_fg)
        } else {
            Style::default().bg(theme.overlay_bg).fg(theme.fg)
        };
        buf.set_style(Rect::new(inner.x, y, inner.width, 1), style);
        buf.set_string(
            inner.x,
            y,
            fit(&format!("  {item}"), inner.width as usize),
            style,
        );
    }
    None
}

fn draw_help(
    buf: &mut Buffer,
    area: Rect,
    theme: &Theme,
    deco: Deco,
    lines: &[String],
    help: &mut super::HelpState,
) -> Option<(u16, u16)> {
    let rect = centered(area, 90, 85);
    let inner = panel(buf, rect, "Keyboard Shortcuts — Esc to close", theme, deco);
    let max_scroll = lines.len().saturating_sub(inner.height as usize);
    if help.scroll > max_scroll {
        help.scroll = max_scroll;
    }
    for row in 0..inner.height {
        let idx = help.scroll + row as usize;
        if idx >= lines.len() {
            break;
        }
        let y = inner.y + row;
        let text = &lines[idx];
        let style = if text.starts_with("    ") {
            Style::default().fg(theme.fg)
        } else if text.is_empty() {
            Style::default()
        } else {
            Style::default()
                .fg(theme.overlay_title)
                .add_modifier(Modifier::BOLD)
        };
        buf.set_string(
            inner.x,
            y,
            fit(text, inner.width as usize),
            style.bg(theme.overlay_bg),
        );
    }
    None
}

/// The message centre: every message this session, newest last.
///
/// The toast stack above the hints bar shows the newest three for a few
/// seconds. This is where the ones that mattered still are: a save that failed
/// while the user was looking at another pane, a recovery warning, a refused
/// command. Errors are drawn in the error colour so the list can be scanned
/// rather than read.
fn draw_messages(
    buf: &mut Buffer,
    area: Rect,
    theme: &Theme,
    deco: Deco,
    state: &mut super::MessageLogState,
    messages: &[crate::ui::Message],
) -> Option<(u16, u16)> {
    let rect = centered(area, 80, 70);
    let title = if messages.is_empty() {
        "Messages — none yet, Esc to close".to_string()
    } else {
        format!("Messages — {} this session, Esc to close", messages.len())
    };
    let inner = panel(buf, rect, &title, theme, deco);
    if inner.height == 0 || inner.width == 0 {
        return None;
    }
    // Newest at the bottom, the way a log reads, but scrolled to the end when
    // it opens: the message the user is looking for is almost always the last
    // one.
    let rows = inner.height as usize;
    let max_scroll = messages.len().saturating_sub(rows);
    if state.scroll == 0 {
        state.scroll = max_scroll;
    }
    if state.scroll > max_scroll {
        state.scroll = max_scroll;
    }

    if messages.is_empty() {
        buf.set_string(
            inner.x,
            inner.y,
            fit(
                "  Nothing has been reported yet. Errors and warnings stay here.",
                inner.width as usize,
            ),
            Style::default().fg(theme.dim).bg(theme.overlay_bg),
        );
        return None;
    }

    for row in 0..inner.height {
        let idx = state.scroll + row as usize;
        let Some(msg) = messages.get(idx) else {
            break;
        };
        let color = match msg.level {
            crate::ui::Level::Info => theme.info,
            crate::ui::Level::Success => theme.success,
            crate::ui::Level::Warn => theme.warn,
            crate::ui::Level::Error => theme.error,
        };
        let age = msg.age().as_secs();
        let when = if age < 60 {
            format!("{age}s")
        } else if age < 3_600 {
            format!("{}m", age / 60)
        } else {
            format!("{}h", age / 3_600)
        };
        let head = format!(" {:>5} {:<5} ", when, msg.label());
        let text = fit(
            &msg.text,
            (inner.width as usize).saturating_sub(head.chars().count() + 1),
        );
        buf.set_string(
            inner.x,
            inner.y + row,
            &head,
            Style::default()
                .fg(color)
                .bg(theme.overlay_bg)
                .add_modifier(Modifier::BOLD),
        );
        buf.set_string(
            inner.x + head.len() as u16,
            inner.y + row,
            &text,
            Style::default().fg(theme.fg).bg(theme.overlay_bg),
        );
    }
    None
}

/// The recovery centre: what a crash left behind, before it is restored.
///
/// Nothing here is destructive. A row that is not chosen stays on disk and is
/// offered again next time, which is why there is no delete key: one keystroke
/// in a list of somebody's unsaved work should not be able to erase it.
fn draw_recovery(
    buf: &mut Buffer,
    area: Rect,
    theme: &Theme,
    deco: Deco,
    state: &mut super::RecoveryState,
) -> Option<(u16, u16)> {
    let rect = centered(area, 84, 70);
    let title = format!(
        "Recover Unsaved Work — {} found, Enter restores, Esc later",
        state.entries.len()
    );
    let inner = panel(buf, rect, &title, theme, deco);
    if inner.height == 0 || inner.width == 0 {
        return None;
    }
    let rows = inner.height as usize;
    let max_scroll = state.entries.len().saturating_sub(rows);
    if state.selected >= state.entries.len() {
        state.selected = state.entries.len().saturating_sub(1);
    }
    if state.selected < state.scroll {
        state.scroll = state.selected;
    } else if state.selected >= state.scroll + rows {
        state.scroll = state.selected + 1 - rows;
    }
    state.scroll = state.scroll.min(max_scroll);

    for row in 0..inner.height {
        let idx = state.scroll + row as usize;
        let Some(entry) = state.entries.get(idx) else {
            break;
        };
        let selected = idx == state.selected;
        let bg = if selected {
            theme.overlay_sel_bg
        } else {
            theme.overlay_bg
        };
        let fg = if selected {
            theme.overlay_sel_fg
        } else {
            theme.fg
        };
        let marker = if entry.marked { "[x]" } else { "[ ]" };
        let age = human_age(entry.age);
        let head = format!(" {marker} {:>8} {:>9} ", age, human_size(entry.bytes));
        let room = (inner.width as usize).saturating_sub(head.chars().count() + 2);
        let tail = format!("{}  {}", fit(&entry.label(), room), entry.preview);
        buf.set_string(
            inner.x,
            inner.y + row,
            &head,
            Style::default()
                .fg(if entry.marked {
                    theme.success
                } else {
                    theme.dim
                })
                .bg(bg),
        );
        let tail_style = Style::default().fg(fg).bg(bg);
        buf.set_string(
            inner.x + head.len() as u16,
            inner.y + row,
            &tail,
            tail_style,
        );
    }
    None
}

/// "3m", "2h", "4d" — enough to tell one crash from another.
fn human_age(age: std::time::Duration) -> String {
    let secs = age.as_secs();
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3_600)
    } else {
        format!("{}d", secs / 86_400)
    }
}

fn human_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// The key report: the list, a rule, and the key that last arrived.
///
/// The echo is pinned to the bottom rather than appended to the list, because
/// it is the one line that changes while the panel is open — scrolling to find
/// it would defeat the purpose of pressing a key to see what came through.
fn draw_key_report(
    buf: &mut Buffer,
    area: Rect,
    theme: &Theme,
    deco: Deco,
    report: &mut super::KeyReportState,
) -> Option<(u16, u16)> {
    let rect = centered(area, 90, 85);
    let inner = panel(
        buf,
        rect,
        "Which Keys Reach Vibe — Esc to close",
        theme,
        deco,
    );
    if inner.height == 0 {
        return None;
    }
    // Two rows at the bottom: the rule and the echo.
    let body = Rect {
        height: inner.height.saturating_sub(2),
        ..inner
    };
    let max_scroll = report.lines.len().saturating_sub(body.height as usize);
    report.scroll = report.scroll.min(max_scroll);

    for row in 0..body.height {
        let idx = report.scroll + row as usize;
        if idx >= report.lines.len() {
            break;
        }
        let text = &report.lines[idx];
        let style = if text.starts_with("    ") {
            Style::default().fg(theme.fg)
        } else if text.is_empty() {
            Style::default()
        } else {
            Style::default()
                .fg(theme.overlay_title)
                .add_modifier(Modifier::BOLD)
        };
        buf.set_string(
            body.x,
            body.y + row,
            fit(text, body.width as usize),
            style.bg(theme.overlay_bg),
        );
    }

    let rule_y = inner.y + inner.height.saturating_sub(2);
    let rule = Style::default().bg(theme.overlay_bg).fg(theme.border);
    buf.set_string(inner.x, rule_y, "─".repeat(inner.width as usize), rule);
    let echo = echo_line(report);
    buf.set_string(
        inner.x,
        rule_y + 1,
        fit(&echo, inner.width as usize),
        Style::default().bg(theme.overlay_bg).fg(theme.fg),
    );
    None
}

/// `Last key: Ctrl+Shift+P   Char('p') CTRL+SHIFT   → runs Command Palette…`
fn echo_line(report: &super::KeyReportState) -> String {
    let Some(event) = report.last else {
        return "Last key: none yet — press a shortcut to see what arrives".to_string();
    };
    let label = KeyChord::from_event(&event).label();
    format!(
        "Last key: {label}   {:?}   {}   {}",
        event.code,
        mods_label(event.modifiers),
        report.note
    )
}

fn mods_label(mods: crossterm::event::KeyModifiers) -> String {
    use crossterm::event::KeyModifiers as M;
    let mut parts = Vec::new();
    for (flag, name) in [
        (M::CONTROL, "CTRL"),
        (M::ALT, "ALT"),
        (M::SHIFT, "SHIFT"),
        (M::SUPER, "SUPER"),
    ] {
        if mods.contains(flag) {
            parts.push(name);
        }
    }
    if parts.is_empty() {
        "no modifiers".to_string()
    } else {
        parts.join("+")
    }
}

/// The help screen contents, generated from the command registry so it can never
/// drift from the actual keymap.
pub fn help_lines(app: &App) -> Vec<String> {
    let mut out = Vec::new();
    out.push(format!(
        "Vibe {} — {} — {} terminal",
        crate::VERSION,
        crate::platform::os_name(),
        crate::platform::term_name()
    ));
    if !app.enhanced_keys {
        out.push(String::new());
        out.push("  Note: this terminal does not report modifier keys precisely.".to_string());
        out.push("  Ctrl+Shift+<key> may arrive as Ctrl+<key>.".to_string());
        out.push("  Set [terminal] keyboard_enhancement = \"on\" to force the".to_string());
        out.push("  extended protocol if your terminal supports it.".to_string());
    }
    out.push(String::new());

    let categories = [
        Category::File,
        Category::Edit,
        Category::Navigate,
        Category::Search,
        Category::View,
        Category::Help,
    ];

    for cat in categories {
        let mut any = false;
        let mut section: Vec<String> = Vec::new();
        for cmd in Command::ALL.iter().copied() {
            if cmd.category() != cat {
                continue;
            }
            let chords = app.keymap.chords_for(cmd);
            if chords.is_empty() {
                continue;
            }
            if !any {
                section.push(format!("  {}", cat.label()));
                any = true;
            }
            let keys = chords
                .iter()
                .map(KeyChord::label)
                .collect::<Vec<_>>()
                .join(", ");
            section.push(format!("    {:<22} {}", keys, cmd.title()));
        }
        if any {
            out.extend(section);
            out.push(String::new());
        }
    }

    out.push("  Editing".to_string());
    out.push("    Tab                    Indent (or insert a tab stop)".to_string());
    out.push("    Shift+Tab              Outdent".to_string());
    out.push("    Enter                  New line with auto-indent".to_string());
    out.push("    Ctrl+Left / Ctrl+Right Move by word".to_string());
    out.push("    Shift+Arrows           Select".to_string());
    out.push("    Ctrl+Home / Ctrl+End   Buffer start / end".to_string());
    out.push(String::new());
    out.push("  Multi-cursor".to_string());
    out.push("    Alt+Click              Add or remove a cursor".to_string());
    out.push("    Esc                    Collapse back to one cursor".to_string());
    out.push("    Typing, Enter, Delete  Apply to every cursor at once".to_string());
    out.push(String::new());
    out.push("  Mouse".to_string());
    out.push("    Click / Drag           Place the cursor / select".to_string());
    out.push("    Double / Triple-click  Select a word / a line".to_string());
    out.push("    Wheel                  Scroll the view, not the cursor".to_string());
    out.push(String::new());
    out.push("  Search bar".to_string());
    out.push("    Enter                  Next match".to_string());
    out.push("    Shift+Enter            Previous match".to_string());
    out.push("    Alt+C / Alt+W / Alt+R  Toggle case / whole word / regex".to_string());
    out.push("    Tab                    Switch to the replace field".to_string());
    out.push("    Ctrl+Enter             Replace current (replace mode)".to_string());
    out.push("    Alt+Enter              Replace all (replace mode)".to_string());
    out.push(String::new());
    out.push("  When a key does nothing".to_string());
    out.push("    A terminal or a multiplexer may keep the key for itself. Ctrl+K,".to_string());
    out.push("    then the key you meant: the modifiers go, the key stays.".to_string());
    out.push("    F2 shows what this terminal actually sends.".to_string());
    for entry in crate::safelayer::LAYER {
        out.push(format!(
            "    Ctrl+K {:<9} {:<14} {}",
            entry.key_label(),
            entry.mirrors_label(),
            entry.command.title()
        ));
    }
    out
}
