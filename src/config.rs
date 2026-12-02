//! Configuration: defaults, TOML loading, validation and diagnostics.
//!
//! Design rules:
//!
//! * every field has a default and is `#[serde(default)]`, so a partial or
//!   newer/older config file still loads;
//! * loading never fails the application — problems are collected as warnings
//!   and shown in the message area, and the affected field falls back to its
//!   default;
//! * values are clamped to sane ranges during validation rather than being
//!   trusted, because a `tab_width = 0` or `scroll_off = 10000` would otherwise
//!   produce a broken or slow UI.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::platform;

/// Root configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub editor: EditorSettings,
    pub ui: UiSettings,
    pub files: FileSettings,
    pub terminal: TerminalSettings,
    /// `chord = "command.id"` overrides, e.g. `"ctrl+s" = "file.save"`.
    pub keys: BTreeMap<String, String>,
    /// `key = "#rrggbb"` theme overrides.
    pub colors: BTreeMap<String, String>,
}

/// Editing behaviour.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorSettings {
    /// Columns a tab advances to.
    pub tab_width: usize,
    /// Insert spaces instead of a tab character.
    pub use_spaces: bool,
    /// Copy the previous line's indentation on Enter.
    pub auto_indent: bool,
    /// Read each file's indentation instead of trusting the settings above.
    ///
    /// A tab-indented file edited with `use_spaces = true` gets the wrong
    /// indent on every Enter, so the file's own text wins when it says
    /// anything. `use_spaces` and `tab_width` then describe what *new* buffers
    /// and files with no indentation use.
    pub detect_indent: bool,
    /// Complete a typed bracket or quote with its pair.
    ///
    /// One switch for the whole behaviour: the closer is inserted with the
    /// opener, a closer already under the caret is stepped over instead of
    /// doubled, backspace inside an empty pair removes both halves, and Enter
    /// between a bracket pair opens it onto three lines. It is one idea — the
    /// pair is a single object — so it is one setting.
    pub auto_pairs: bool,
    /// Enable syntax highlighting.
    pub syntax_highlighting: bool,
    /// Keep this many lines above/below the cursor when scrolling.
    pub scroll_off: usize,
    /// Show line numbers relative to the cursor.
    pub relative_numbers: bool,
    /// Show the line number gutter at all.
    pub line_numbers: bool,
    /// Draw bookmark captions in the editor only while the panel is open.
    pub bookmark_gutter_highlight_requires_panel: bool,
    /// Render spaces and tabs as visible glyphs.
    pub show_whitespace: bool,
    /// Draw vertical indent guides.
    pub show_indent_guides: bool,
    /// Highlight the line containing the cursor.
    pub highlight_cursor_line: bool,
    /// Highlight the matching bracket next to the cursor.
    pub match_brackets: bool,
    /// Wrap long lines at the window width instead of scrolling sideways.
    pub word_wrap: bool,
    /// Undo history entry cap.
    pub max_undo_entries: usize,
    /// Undo history memory cap in megabytes.
    pub max_undo_mb: usize,
    /// Confirm before quitting with unsaved buffers.
    pub confirm_unsaved: bool,
    /// Restore the previous session's buffers on startup.
    pub restore_session: bool,
    /// Where a copy goes: `auto`, `system`, `terminal` or `internal`.
    ///
    /// `auto` uses the OS pasteboard and falls back to asking the terminal
    /// (OSC 52) when there is none — which is the case over SSH, in tmux and in
    /// containers. `terminal` is for the sessions where the pasteboard exists
    /// but belongs to the wrong machine. `internal` keeps everything inside the
    /// editor.
    pub clipboard: String,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            tab_width: 4,
            use_spaces: true,
            auto_indent: true,
            detect_indent: true,
            auto_pairs: true,
            syntax_highlighting: true,
            scroll_off: 3,
            relative_numbers: false,
            line_numbers: true,
            bookmark_gutter_highlight_requires_panel: true,
            show_whitespace: false,
            show_indent_guides: true,
            highlight_cursor_line: true,
            match_brackets: true,
            word_wrap: false,
            max_undo_entries: 5_000,
            max_undo_mb: 64,
            confirm_unsaved: true,
            restore_session: false,
            clipboard: "auto".to_string(),
        }
    }
}

/// How the chrome is painted.
///
/// Both styles lay out and colour the same UI; they disagree only about glyphs
/// and about how much of the structure is carried by hairlines instead of by
/// surfaces. See `ui::chrome::Deco` for exactly what changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiStyle {
    /// Hairlines: surfaces separated by steps, dividers and panel borders drawn
    /// with the eighth-block glyphs.
    #[default]
    Pixel,
    /// Block glyphs: `┌─┐│└┘` panel borders, where a border is a whole cell of
    /// line rather than a fraction of one.
    Cell,
}

impl UiStyle {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "pixel" | "hairline" | "" => Some(UiStyle::Pixel),
            "cell" | "block" | "classic" | "plain" => Some(UiStyle::Cell),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            UiStyle::Pixel => "pixel",
            UiStyle::Cell => "cell",
        }
    }

    /// The style the toggle command switches to.
    pub fn other(self) -> Self {
        match self {
            UiStyle::Pixel => UiStyle::Cell,
            UiStyle::Cell => UiStyle::Pixel,
        }
    }
}

/// Chrome and interaction settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    /// Theme name: `vibe-dark` or `vibe-light`.
    pub theme: String,
    /// Drawing style: `pixel` (hairlines) or `cell` (block borders).
    pub style: String,
    /// Show the contextual shortcut hints bar.
    pub show_hints: bool,
    /// Show the buffer tab strip when more than one buffer is open.
    pub show_tabs: bool,
    /// Enable mouse reporting.
    pub mouse: bool,
    /// How long messages stay visible, in milliseconds.
    pub message_timeout_ms: u64,
    /// Show the top bar.
    pub show_topbar: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme: "vibe-dark".to_string(),
            style: "pixel".to_string(),
            show_hints: true,
            show_tabs: true,
            mouse: true,
            message_timeout_ms: 4_000,
            show_topbar: true,
        }
    }
}

/// File handling settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FileSettings {
    /// Strip trailing whitespace from every line on save.
    pub trim_trailing_whitespace: bool,
    /// Append a final newline on save when the file does not end with one.
    pub ensure_final_newline: bool,
    /// Warn when the file changed on disk before overwriting it.
    pub warn_external_change: bool,
    /// Watch open files and follow them when another program writes to them.
    ///
    /// A clean buffer reloads itself; a modified one is flagged and left
    /// alone. Off, the only detection is the check made at save time.
    pub watch_external_changes: bool,
    /// Keep a copy of the unsaved buffers, so a crash cannot lose them.
    pub recover_unsaved: bool,
    /// Show what was recovered and let the user choose, instead of adopting
    /// everything at startup.
    ///
    /// Off by default: an editor that silently restores your work is the
    /// behaviour people rely on. On, a crash produces a list — file, age, size —
    /// and nothing is restored until it is chosen.
    pub recover_prompt: bool,
    /// Number of recent files to remember.
    pub recent_files: usize,
    /// Maximum number of files the finder indexes.
    pub find_files: usize,
    /// Default directory for the file finder, relative to the file or cwd.
    pub find_root: Option<String>,
    /// Honour `.gitignore` files while indexing for Quick Open.
    ///
    /// On by default: a project's own ignore rules are a better description of
    /// what is source than any list of directory names this editor could ship.
    /// Turn it off to see generated files that the repository ignores.
    pub respect_gitignore: bool,
}

impl Default for FileSettings {
    fn default() -> Self {
        Self {
            trim_trailing_whitespace: false,
            ensure_final_newline: false,
            warn_external_change: true,
            watch_external_changes: true,
            recover_unsaved: true,
            recover_prompt: false,
            recent_files: 20,
            find_files: 50_000,
            find_root: None,
            respect_gitignore: true,
        }
    }
}

/// Terminal capability settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalSettings {
    /// Progressive keyboard protocol: `auto`, `on` or `off`.
    ///
    /// `auto` enables it only for terminals known to implement the protocol
    /// instead of probing, because probing blocks for up to two seconds on
    /// terminals that never answer.
    pub keyboard_enhancement: String,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            keyboard_enhancement: "auto".to_string(),
        }
    }
}

/// How the keyboard protocol should be handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enhancement {
    Auto,
    On,
    Off,
}

impl Enhancement {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Some(Enhancement::Auto),
            "on" | "true" | "yes" | "1" => Some(Enhancement::On),
            "off" | "false" | "no" | "0" => Some(Enhancement::Off),
            _ => None,
        }
    }
}

/// Result of loading a configuration file.
pub struct LoadedConfig {
    pub config: Config,
    pub warnings: Vec<String>,
    pub path: PathBuf,
}

/// Sections the file may contain. Anything else is reported rather than
/// silently ignored, because a misspelled section is a setting the user thinks
/// is in effect.
const KNOWN_SECTIONS: &[&str] = &["editor", "ui", "files", "terminal", "keys", "colors"];

/// One line describing why a section was ignored.
///
/// `toml`'s error text carries a source snippet with newlines and a caret; on a
/// terminal that turns one warning into four lines of noise, so it is flattened
/// to the sentence that names the field.
fn section_warning(section: &str, error: &toml::de::Error) -> String {
    let detail = error.to_string();
    let detail = detail.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("[{section}] ignored: {detail}; using defaults for that section")
}

/// Warn about keys that no field claims.
///
/// The known names come from serializing the defaults, so this list cannot
/// drift from the structs: a new field is recognised the moment it exists.
fn unknown_field_warnings(table: &toml::Table) -> Vec<String> {
    let mut out = Vec::new();
    let sections: [(&str, Option<toml::Table>); 4] = [
        (
            "editor",
            toml::Value::try_from(EditorSettings::default())
                .ok()
                .and_then(|v| v.as_table().cloned()),
        ),
        (
            "ui",
            toml::Value::try_from(UiSettings::default())
                .ok()
                .and_then(|v| v.as_table().cloned()),
        ),
        (
            "files",
            toml::Value::try_from(FileSettings::default())
                .ok()
                .and_then(|v| v.as_table().cloned()),
        ),
        (
            "terminal",
            toml::Value::try_from(TerminalSettings::default())
                .ok()
                .and_then(|v| v.as_table().cloned()),
        ),
    ];
    for (name, default) in sections {
        let (Some(section), Some(default)) = (table.get(name).and_then(|v| v.as_table()), default)
        else {
            continue;
        };
        for key in section.keys() {
            if !default.contains_key(key) {
                out.push(format!("unknown key {name}.{key}; it has no effect"));
            }
        }
    }
    out
}

impl Config {
    /// Load from `path`, or return defaults when the file does not exist.
    pub fn load_or_default(path: Option<&Path>) -> LoadedConfig {
        let path = path
            .map(|p| p.to_path_buf())
            .unwrap_or_else(platform::config_path);

        if !path.exists() {
            return LoadedConfig {
                config: Config::default(),
                warnings: Vec::new(),
                path,
            };
        }

        match std::fs::read_to_string(&path) {
            Ok(text) => match Self::from_toml(&text) {
                Ok((config, mut warnings)) => {
                    warnings.extend(config.validate());
                    LoadedConfig {
                        config,
                        warnings,
                        path,
                    }
                }
                Err(e) => LoadedConfig {
                    config: Config::default(),
                    warnings: vec![format!("{}: {e}", path.display())],
                    path,
                },
            },
            Err(e) => LoadedConfig {
                config: Config::default(),
                warnings: vec![format!("cannot read {}: {e}", path.display())],
                path,
            },
        }
    }

    /// Parse and validate TOML.
    ///
    /// A syntax error still fails the whole file — there is no way to guess
    /// what a broken document meant. A *type* error in one section does not:
    /// the other sections are deserialized independently, so a typo in
    /// `[editor]` cannot silently reset somebody's key bindings and colours.
    /// The warning names the section and the field.
    pub fn from_toml(text: &str) -> Result<(Config, Vec<String>)> {
        let value: toml::Value =
            toml::from_str(text).map_err(|e| Error::Config(e.message().to_string()))?;
        let table = value
            .as_table()
            .ok_or_else(|| Error::Config("the configuration must be a table".to_string()))?;

        let mut config = Config::default();
        let mut warnings = Vec::new();

        for key in table.keys() {
            if !KNOWN_SECTIONS.contains(&key.as_str()) {
                warnings.push(format!(
                    "unknown section [{key}]; known sections are {}",
                    KNOWN_SECTIONS.join(", ")
                ));
            }
        }

        if let Some(section) = table.get("editor") {
            match section.clone().try_into::<EditorSettings>() {
                Ok(v) => config.editor = v,
                Err(e) => warnings.push(section_warning("editor", &e)),
            }
        }
        if let Some(section) = table.get("ui") {
            match section.clone().try_into::<UiSettings>() {
                Ok(v) => config.ui = v,
                Err(e) => warnings.push(section_warning("ui", &e)),
            }
        }
        if let Some(section) = table.get("files") {
            match section.clone().try_into::<FileSettings>() {
                Ok(v) => config.files = v,
                Err(e) => warnings.push(section_warning("files", &e)),
            }
        }
        if let Some(section) = table.get("terminal") {
            match section.clone().try_into::<TerminalSettings>() {
                Ok(v) => config.terminal = v,
                Err(e) => warnings.push(section_warning("terminal", &e)),
            }
        }
        if let Some(section) = table.get("keys") {
            match section.clone().try_into::<BTreeMap<String, String>>() {
                Ok(v) => config.keys = v,
                Err(e) => warnings.push(format!("[keys] ignored: {e}; no overrides applied")),
            }
        }
        if let Some(section) = table.get("colors") {
            match section.clone().try_into::<BTreeMap<String, String>>() {
                Ok(v) => config.colors = v,
                Err(e) => warnings.push(format!("[colors] ignored: {e}; no overrides applied")),
            }
        }

        warnings.extend(unknown_field_warnings(table));
        Ok((config, warnings))
    }

    /// Serialize back to TOML (used by tests and `--print-config`).
    pub fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self).map_err(|e| Error::Config(e.to_string()))
    }

    /// Clamp out-of-range values, returning human readable warnings.
    pub fn validate(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        let e = &self.editor;
        if e.tab_width == 0 || e.tab_width > 16 {
            warnings.push(format!(
                "editor.tab_width={} is out of range 1..=16; using 4",
                e.tab_width
            ));
        }
        if e.scroll_off > 50 {
            warnings.push(format!(
                "editor.scroll_off={} is too large; using 50",
                e.scroll_off
            ));
        }
        if e.max_undo_mb == 0 {
            warnings.push("editor.max_undo_mb=0 would disable undo; using 64".to_string());
        }
        if self.ui.message_timeout_ms > 60_000 {
            warnings.push("ui.message_timeout_ms capped at 60000".to_string());
        }
        if UiStyle::parse(&self.ui.style).is_none() {
            warnings.push(format!(
                "ui.style='{}' is not a known style; using pixel",
                self.ui.style
            ));
        }
        if self.files.recent_files > 500 {
            warnings.push("files.recent_files capped at 500".to_string());
        }
        if self.files.find_files == 0 || self.files.find_files > 1_000_000 {
            warnings.push(format!(
                "files.find_files={} is out of range 1..=1000000; clamped",
                self.files.find_files
            ));
        }
        if self.editor.max_undo_entries < 10 {
            warnings.push(format!(
                "editor.max_undo_entries={} is below the minimum 10; using 10",
                self.editor.max_undo_entries
            ));
        }
        if self.editor.max_undo_mb > 4096 {
            warnings.push("editor.max_undo_mb capped at 4096".to_string());
        }
        if crate::theme::Theme::by_name(&self.ui.theme).is_none() {
            warnings.push(format!(
                "ui.theme='{}' is not a known theme; using vibe-dark",
                self.ui.theme
            ));
        }
        if crate::clipboard::ClipboardMode::parse(&self.editor.clipboard).is_none() {
            warnings.push(format!(
                "editor.clipboard='{}' is not one of auto, system, terminal, internal; using auto",
                self.editor.clipboard
            ));
        }
        // Key overrides are checked here as well as when they are applied, so
        // `--print-config` can report a typo without starting the editor.
        for (chord, id) in &self.keys {
            if crate::keymap::KeyChord::parse(chord).is_none() {
                warnings.push(format!("keys: '{chord}' is not a key chord; ignored"));
            } else if !id.is_empty() && crate::commands::Command::from_id(id).is_none() {
                warnings.push(format!(
                    "keys: '{chord}' is bound to unknown command '{id}'; ignored"
                ));
            }
        }
        let mut probe = crate::theme::Theme::dark();
        for problem in probe.apply_overrides(&self.colors) {
            warnings.push(format!("colors: {problem}"));
        }
        warnings
    }

    /// Apply clamps. Called after `validate`.
    pub fn normalize(&mut self) {
        self.editor.tab_width = if self.editor.tab_width == 0 {
            4
        } else {
            self.editor.tab_width.clamp(1, 16)
        };
        self.editor.scroll_off = self.editor.scroll_off.min(50);
        self.editor.max_undo_entries = self.editor.max_undo_entries.clamp(10, 1_000_000);
        self.editor.max_undo_mb = self.editor.max_undo_mb.clamp(1, 4096);
        self.ui.message_timeout_ms = self.ui.message_timeout_ms.min(60_000);
        self.files.recent_files = self.files.recent_files.min(500);
        self.files.find_files = self.files.find_files.clamp(1, 1_000_000);
    }

    /// Effective tab width.
    pub fn tab_width(&self) -> usize {
        self.editor.tab_width.clamp(1, 16)
    }

    /// Effective drawing style, falling back to the default on a bad value.
    /// Where a copy goes, from the `clipboard` setting.
    ///
    /// An unknown value falls back to `auto` rather than failing the whole
    /// configuration: a typo here should not cost the user their settings.
    pub fn clipboard_mode(&self) -> crate::clipboard::ClipboardMode {
        crate::clipboard::ClipboardMode::parse(&self.editor.clipboard).unwrap_or_default()
    }

    pub fn ui_style(&self) -> UiStyle {
        UiStyle::parse(&self.ui.style).unwrap_or_default()
    }

    /// The string inserted for one indent level.
    pub fn indent_unit(&self) -> String {
        if self.editor.use_spaces {
            " ".repeat(self.tab_width())
        } else {
            "\t".to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let c = Config::default();
        assert_eq!(c.editor.tab_width, 4);
        assert!(c.editor.syntax_highlighting);
        assert_eq!(c.ui.theme, "vibe-dark");
        assert!(c.validate().is_empty());
    }

    #[test]
    fn partial_toml_falls_back_to_defaults() {
        let (c, _) = Config::from_toml("[editor]\ntab_width = 2\n").unwrap();
        assert_eq!(c.editor.tab_width, 2);
        assert_eq!(c.editor.scroll_off, 3, "unspecified field keeps default");
        assert!(c.editor.bookmark_gutter_highlight_requires_panel);
        assert_eq!(c.ui.theme, "vibe-dark");
    }

    #[test]
    fn malformed_toml_is_an_error() {
        assert!(Config::from_toml("this is not toml [[[").is_err());
    }

    #[test]
    fn validation_warns_and_normalises() {
        let (mut c, _) = Config::from_toml("[editor]\ntab_width = 0\nscroll_off = 900\n").unwrap();
        let warnings = c.validate();
        assert_eq!(warnings.len(), 2);
        c.normalize();
        assert_eq!(c.tab_width(), 4);
        assert_eq!(c.editor.scroll_off, 50);
    }

    #[test]
    fn roundtrips_through_toml() {
        let c = Config::default();
        let text = c.to_toml().unwrap();
        let (c2, _) = Config::from_toml(&text).unwrap();
        assert_eq!(c2.editor.tab_width, c.editor.tab_width);
        assert_eq!(
            c2.editor.bookmark_gutter_highlight_requires_panel,
            c.editor.bookmark_gutter_highlight_requires_panel
        );
        assert_eq!(c2.ui.theme, c.ui.theme);
    }

    #[test]
    fn indent_unit_respects_settings() {
        let mut c = Config::default();
        c.editor.tab_width = 2;
        assert_eq!(c.indent_unit(), "  ");
        c.editor.use_spaces = false;
        assert_eq!(c.indent_unit(), "\t");
    }

    #[test]
    fn the_ui_style_is_a_name_with_aliases_and_a_safe_default() {
        assert_eq!(UiStyle::parse("pixel"), Some(UiStyle::Pixel));
        assert_eq!(UiStyle::parse(" CELL "), Some(UiStyle::Cell));
        assert_eq!(UiStyle::parse("classic"), Some(UiStyle::Cell));
        assert_eq!(UiStyle::parse("pixle"), None);

        // A typo must not stop the editor from starting: the field falls back
        // to the default and `validate` says so.
        let (c, _) = Config::from_toml("[ui]\nstyle = \"pixle\"\n").unwrap();
        assert_eq!(c.ui_style(), UiStyle::Pixel);
        assert!(c.validate().iter().any(|w| w.contains("ui.style")));

        let (c, _) = Config::from_toml("[ui]\nstyle = \"cell\"\n").unwrap();
        assert_eq!(c.ui_style(), UiStyle::Cell);
        assert!(c.validate().is_empty());
    }

    #[test]
    fn key_overrides_are_parsed() {
        let (c, _) = Config::from_toml("[keys]\n\"ctrl+s\" = \"file.save\"\n").unwrap();
        assert_eq!(c.keys.get("ctrl+s").map(String::as_str), Some("file.save"));
    }
}
