//! The command registry.
//!
//! Every user-visible action is a [`Command`] variant with a stable string id,
//! a title, a category and default key bindings. Shortcuts, the command palette
//! and (future) menus all resolve through this table, so a command only ever
//! needs to be added in one place to become discoverable and bindable.
//!
//! Adding a command is a three-step change, documented in
//! `docs/extending.md`:
//!
//! 1. add a variant to [`Command`] and to [`Command::ALL`];
//! 2. fill in `id`, `title`, `category` and `default_keys`;
//! 3. handle it in `App::execute`.

/// Grouping used by the palette and the help screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    File,
    Edit,
    Navigate,
    Search,
    View,
    Help,
}

impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Category::File => "File",
            Category::Edit => "Edit",
            Category::Navigate => "Navigate",
            Category::Search => "Search",
            Category::View => "View",
            Category::Help => "Help",
        }
    }
}

/// A named, bindable action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Command {
    // File
    NewBuffer,
    Open,
    QuickOpen,
    Save,
    SaveAs,
    SaveAll,
    Reload,
    CloseBuffer,
    NextBuffer,
    PrevBuffer,
    Quit,
    QuitAll,
    CompareWith,
    CloseDiff,
    DiffNextChange,
    DiffPrevChange,

    // Edit
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    DuplicateLine,
    DeleteLine,
    MoveLineUp,
    MoveLineDown,
    ToggleComment,
    Indent,
    Dedent,
    TrimTrailingWhitespace,
    AddCursorAbove,
    AddCursorBelow,
    AddCursorToNextOccurrence,
    CollapseCursors,
    /// Re-run whatever ran last.
    ///
    /// Filed with the editing commands because that is what it usually
    /// repeats, and because a command that acts on the buffer belongs there
    /// rather than with the view toggles.
    RepeatLastCommand,

    // Navigate
    GotoLine,
    SetIndentation,
    GotoBufferStart,
    GotoBufferEnd,

    // Search
    Find,
    Replace,
    FindNext,
    FindPrev,
    ReplaceOne,
    ReplaceAll,
    ClearSearch,

    // View
    SplitPane,
    ClosePane,
    FocusPaneLeft,
    FocusPaneRight,
    ToggleTheme,
    ToggleUiStyle,
    ToggleAutoPairs,
    ToggleLineNumbers,
    ToggleRelativeNumbers,
    ToggleWhitespace,
    ToggleIndentGuides,
    ToggleSyntax,
    ToggleHints,
    ToggleCursorLine,
    ToggleWordWrap,
    ToggleFold,
    FoldAll,
    UnfoldAll,
    ToggleBookmark,
    ToggleBookmarkPanel,
    FocusBookmarkPanel,
    WordCount,
    ShowStats,

    // Help
    Help,
    KeyReport,
    Messages,
    Recovery,
    CommandPalette,
}

impl Command {
    /// Whether this command may run while a read-only comparison is open.
    ///
    /// The diff view borrows two live documents. A command that changes text,
    /// the buffer set or the focused buffer would either edit what the reader
    /// cannot see or leave the row list describing an older revision, so those
    /// commands are refused until the comparison is closed. View toggles and
    /// the diff's own navigation are safe.
    pub fn allowed_in_diff(self) -> bool {
        matches!(
            self,
            Command::CloseDiff
                | Command::DiffNextChange
                | Command::DiffPrevChange
                | Command::Quit
                | Command::QuitAll
                | Command::Copy
                | Command::ToggleTheme
                | Command::ToggleUiStyle
                | Command::Help
                | Command::KeyReport
                | Command::Messages
                | Command::Recovery
                | Command::CommandPalette
        )
    }

    /// Why this command cannot run in the current context, if it cannot.
    ///
    /// The palette uses this to say why a row is not runnable instead of
    /// offering it and doing nothing: a command that silently no-ops is
    /// indistinguishable from one that is broken.
    pub fn blocked_reason(self, diff_open: bool, has_buffer: bool) -> Option<&'static str> {
        if !has_buffer && self.needs_buffer() {
            return Some("no buffer in this pane");
        }
        if diff_open && !self.allowed_in_diff() {
            return Some("close the comparison first (Esc)");
        }
        None
    }

    /// Every command, in palette order.
    pub const ALL: &'static [Command] = &[
        Command::NewBuffer,
        Command::Open,
        Command::QuickOpen,
        Command::Save,
        Command::SaveAs,
        Command::SaveAll,
        Command::Reload,
        Command::CloseBuffer,
        Command::NextBuffer,
        Command::PrevBuffer,
        Command::Quit,
        Command::QuitAll,
        Command::CompareWith,
        Command::CloseDiff,
        Command::DiffNextChange,
        Command::DiffPrevChange,
        Command::Undo,
        Command::Redo,
        Command::Cut,
        Command::Copy,
        Command::Paste,
        Command::SelectAll,
        Command::DuplicateLine,
        Command::DeleteLine,
        Command::MoveLineUp,
        Command::MoveLineDown,
        Command::ToggleComment,
        Command::Indent,
        Command::Dedent,
        Command::TrimTrailingWhitespace,
        Command::AddCursorAbove,
        Command::AddCursorBelow,
        Command::AddCursorToNextOccurrence,
        Command::CollapseCursors,
        Command::RepeatLastCommand,
        Command::GotoLine,
        Command::SetIndentation,
        Command::GotoBufferStart,
        Command::GotoBufferEnd,
        Command::Find,
        Command::Replace,
        Command::FindNext,
        Command::FindPrev,
        Command::ReplaceOne,
        Command::ReplaceAll,
        Command::ClearSearch,
        Command::SplitPane,
        Command::ClosePane,
        Command::FocusPaneLeft,
        Command::FocusPaneRight,
        Command::ToggleTheme,
        Command::ToggleUiStyle,
        Command::ToggleAutoPairs,
        Command::ToggleLineNumbers,
        Command::ToggleRelativeNumbers,
        Command::ToggleWhitespace,
        Command::ToggleIndentGuides,
        Command::ToggleSyntax,
        Command::ToggleHints,
        Command::ToggleCursorLine,
        Command::ToggleWordWrap,
        Command::ToggleFold,
        Command::FoldAll,
        Command::UnfoldAll,
        Command::ToggleBookmark,
        Command::ToggleBookmarkPanel,
        Command::FocusBookmarkPanel,
        Command::WordCount,
        Command::ShowStats,
        Command::Help,
        Command::KeyReport,
        Command::Messages,
        Command::Recovery,
        Command::CommandPalette,
    ];

    /// Stable identifier used in configuration files.
    pub fn id(self) -> &'static str {
        match self {
            Command::NewBuffer => "file.new",
            Command::Open => "file.open",
            Command::QuickOpen => "file.quickOpen",
            Command::Save => "file.save",
            Command::SaveAs => "file.saveAs",
            Command::SaveAll => "file.saveAll",
            Command::Reload => "file.reload",
            Command::CloseBuffer => "file.close",
            Command::NextBuffer => "buffer.next",
            Command::PrevBuffer => "buffer.prev",
            Command::Quit => "app.quit",
            Command::QuitAll => "app.quitAll",
            Command::CompareWith => "file.compareWith",
            Command::CloseDiff => "view.closeDiff",
            Command::DiffNextChange => "view.nextChange",
            Command::DiffPrevChange => "view.prevChange",
            Command::Undo => "edit.undo",
            Command::Redo => "edit.redo",
            Command::Cut => "edit.cut",
            Command::Copy => "edit.copy",
            Command::Paste => "edit.paste",
            Command::SelectAll => "edit.selectAll",
            Command::DuplicateLine => "edit.duplicateLine",
            Command::DeleteLine => "edit.deleteLine",
            Command::MoveLineUp => "edit.moveLineUp",
            Command::MoveLineDown => "edit.moveLineDown",
            Command::ToggleComment => "edit.toggleComment",
            Command::Indent => "edit.indent",
            Command::Dedent => "edit.dedent",
            Command::TrimTrailingWhitespace => "edit.trimTrailingWhitespace",
            Command::AddCursorAbove => "edit.addCursorAbove",
            Command::AddCursorBelow => "edit.addCursorBelow",
            Command::AddCursorToNextOccurrence => "edit.addCursorToNext",
            Command::CollapseCursors => "edit.collapseCursors",
            Command::RepeatLastCommand => "edit.repeatLast",
            Command::GotoLine => "nav.gotoLine",
            Command::SetIndentation => "edit.setIndentation",
            Command::GotoBufferStart => "nav.bufferStart",
            Command::GotoBufferEnd => "nav.bufferEnd",
            Command::Find => "search.find",
            Command::Replace => "search.replace",
            Command::FindNext => "search.findNext",
            Command::FindPrev => "search.findPrev",
            Command::ReplaceOne => "search.replaceOne",
            Command::ReplaceAll => "search.replaceAll",
            Command::ClearSearch => "search.clear",
            Command::SplitPane => "view.splitPane",
            Command::ClosePane => "view.closePane",
            Command::FocusPaneLeft => "view.focusPaneLeft",
            Command::FocusPaneRight => "view.focusPaneRight",
            Command::ToggleTheme => "view.toggleTheme",
            Command::ToggleUiStyle => "view.toggleUiStyle",
            Command::ToggleAutoPairs => "edit.toggleAutoPairs",
            Command::ToggleLineNumbers => "view.toggleLineNumbers",
            Command::ToggleRelativeNumbers => "view.toggleRelativeNumbers",
            Command::ToggleWhitespace => "view.toggleWhitespace",
            Command::ToggleIndentGuides => "view.toggleIndentGuides",
            Command::ToggleSyntax => "view.toggleSyntax",
            Command::ToggleHints => "view.toggleHints",
            Command::ToggleCursorLine => "view.toggleCursorLine",
            Command::ToggleWordWrap => "view.toggleWordWrap",
            Command::ToggleFold => "view.toggleFold",
            Command::FoldAll => "view.foldAll",
            Command::UnfoldAll => "view.unfoldAll",
            Command::ToggleBookmark => "view.toggleBookmark",
            Command::ToggleBookmarkPanel => "view.toggleBookmarkPanel",
            Command::FocusBookmarkPanel => "view.focusBookmarkPanel",
            Command::WordCount => "view.wordCount",
            Command::ShowStats => "view.stats",
            Command::Help => "help.show",
            Command::KeyReport => "help.keyReport",
            Command::Messages => "help.messages",
            Command::Recovery => "help.recovery",
            Command::CommandPalette => "help.commandPalette",
        }
    }

    /// Title shown in the palette and help screen.
    pub fn title(self) -> &'static str {
        match self {
            Command::NewBuffer => "New Buffer",
            Command::Open => "Open File…",
            Command::QuickOpen => "Quick Open File…",
            Command::Save => "Save",
            Command::SaveAs => "Save As…",
            Command::SaveAll => "Save All",
            Command::Reload => "Revert File from Disk",
            Command::CloseBuffer => "Close Buffer",
            Command::NextBuffer => "Next Buffer",
            Command::PrevBuffer => "Previous Buffer",
            Command::Quit => "Quit",
            Command::QuitAll => "Quit All",
            Command::CompareWith => "Compare with File…",
            Command::CloseDiff => "Close Diff View",
            Command::DiffNextChange => "Next Change",
            Command::DiffPrevChange => "Previous Change",
            Command::Undo => "Undo",
            Command::Redo => "Redo",
            Command::Cut => "Cut",
            Command::Copy => "Copy",
            Command::Paste => "Paste",
            Command::SelectAll => "Select All",
            Command::DuplicateLine => "Duplicate Line",
            Command::DeleteLine => "Delete Line",
            Command::MoveLineUp => "Move Line Up",
            Command::MoveLineDown => "Move Line Down",
            Command::ToggleComment => "Toggle Comment",
            Command::Indent => "Indent",
            Command::Dedent => "Outdent",
            Command::TrimTrailingWhitespace => "Trim Trailing Whitespace",
            Command::AddCursorAbove => "Add Cursor Above",
            Command::AddCursorBelow => "Add Cursor Below",
            Command::AddCursorToNextOccurrence => "Add Cursor at Next Occurrence",
            Command::CollapseCursors => "Collapse to One Cursor",
            Command::RepeatLastCommand => "Repeat Last Command",
            Command::GotoLine => "Go to Line…",
            Command::SetIndentation => "Set Indentation…",
            Command::GotoBufferStart => "Go to Start of Buffer",
            Command::GotoBufferEnd => "Go to End of Buffer",
            Command::Find => "Find…",
            Command::Replace => "Find and Replace…",
            Command::FindNext => "Find Next",
            Command::FindPrev => "Find Previous",
            Command::ReplaceOne => "Replace",
            Command::ReplaceAll => "Replace All",
            Command::ClearSearch => "Clear Search Highlights",
            Command::SplitPane => "Split Pane Right",
            Command::ClosePane => "Close Pane",
            Command::FocusPaneLeft => "Focus Pane Left",
            Command::FocusPaneRight => "Focus Pane Right",
            Command::ToggleTheme => "Toggle Dark/Light Theme",
            Command::ToggleUiStyle => "Toggle Pixel/Cell UI Style",
            Command::ToggleAutoPairs => "Toggle Auto-Close Pairs",
            Command::ToggleLineNumbers => "Toggle Line Numbers",
            Command::ToggleRelativeNumbers => "Toggle Relative Line Numbers",
            Command::ToggleWhitespace => "Toggle Visible Whitespace",
            Command::ToggleIndentGuides => "Toggle Indent Guides",
            Command::ToggleSyntax => "Toggle Syntax Highlighting",
            Command::ToggleHints => "Toggle Shortcut Hints",
            Command::ToggleCursorLine => "Toggle Cursor Line Highlight",
            Command::ToggleWordWrap => "Toggle Word Wrap",
            Command::ToggleFold => "Toggle Fold",
            Command::FoldAll => "Fold All",
            Command::UnfoldAll => "Unfold All",
            Command::ToggleBookmark => "Toggle Bookmark on This Line",
            Command::ToggleBookmarkPanel => "Toggle Bookmark Panel",
            Command::FocusBookmarkPanel => "Focus Bookmark Panel",
            Command::WordCount => "Word Count",
            Command::ShowStats => "Document Statistics",
            Command::Help => "Keyboard Shortcuts",
            Command::KeyReport => "Which Keys Reach Vibe",
            Command::Messages => "Show Messages",
            Command::Recovery => "Recover Unsaved Work…",
            Command::CommandPalette => "Command Palette…",
        }
    }

    /// Palette grouping.
    pub fn category(self) -> Category {
        match self {
            Command::NewBuffer
            | Command::Open
            | Command::QuickOpen
            | Command::Save
            | Command::SaveAs
            | Command::SaveAll
            | Command::Reload
            | Command::CloseBuffer
            | Command::NextBuffer
            | Command::PrevBuffer
            | Command::Quit
            | Command::QuitAll
            | Command::CompareWith => Category::File,
            Command::Undo
            | Command::Redo
            | Command::Cut
            | Command::Copy
            | Command::Paste
            | Command::SelectAll
            | Command::DuplicateLine
            | Command::DeleteLine
            | Command::MoveLineUp
            | Command::MoveLineDown
            | Command::ToggleComment
            | Command::Indent
            | Command::Dedent
            | Command::SetIndentation
            | Command::TrimTrailingWhitespace
            | Command::AddCursorAbove
            | Command::AddCursorBelow
            | Command::AddCursorToNextOccurrence
            | Command::CollapseCursors
            // Repeats an action, which is what the rest of this group is.
            | Command::RepeatLastCommand
            // Typing behaviour rather than something on screen, so it belongs
            // with the editing commands and not with the view toggles.
            | Command::ToggleAutoPairs => Category::Edit,
            Command::GotoLine | Command::GotoBufferStart | Command::GotoBufferEnd => {
                Category::Navigate
            }
            Command::Find
            | Command::Replace
            | Command::FindNext
            | Command::FindPrev
            | Command::ReplaceOne
            | Command::ReplaceAll
            | Command::ClearSearch => Category::Search,
            Command::SplitPane
            | Command::ClosePane
            | Command::FocusPaneLeft
            | Command::FocusPaneRight
            | Command::ToggleTheme
            | Command::ToggleUiStyle
            | Command::ToggleLineNumbers
            | Command::ToggleRelativeNumbers
            | Command::ToggleWhitespace
            | Command::ToggleIndentGuides
            | Command::ToggleSyntax
            | Command::ToggleHints
            | Command::ToggleCursorLine
            | Command::ToggleWordWrap
            | Command::ToggleFold
            | Command::FoldAll
            | Command::UnfoldAll
            | Command::ToggleBookmark
            | Command::ToggleBookmarkPanel
            | Command::FocusBookmarkPanel
            | Command::WordCount
            | Command::CloseDiff
            | Command::DiffNextChange
            | Command::DiffPrevChange
            | Command::ShowStats => Category::View,
            Command::Help
            | Command::KeyReport
            | Command::Messages
            | Command::Recovery
            | Command::CommandPalette => {
                Category::Help
            }
        }
    }

    /// Default bindings, in `ctrl+shift+p` notation.
    ///
    /// Terminals that do not report modifiers reliably collapse some of these
    /// (see `docs/keybindings.md`); the editor still functions, it just loses
    /// the distinction between e.g. `Ctrl+S` and `Ctrl+Shift+S`.
    pub fn default_keys(self) -> &'static [&'static str] {
        match self {
            Command::Save => &["ctrl+s"],
            Command::SaveAs => &["ctrl+shift+s"],
            Command::SaveAll => &[],
            Command::Open => &["ctrl+o"],
            Command::NewBuffer => &["ctrl+n"],
            Command::Find => &["ctrl+f"],
            Command::Replace => &["ctrl+h"],
            Command::Undo => &["ctrl+z"],
            Command::Redo => &["ctrl+y", "ctrl+shift+z"],
            Command::Cut => &["ctrl+x"],
            // `ctrl+shift+c` is the escape hatch for terminals that deliver
            // `SIGINT` instead of a key event for plain `Ctrl+C`.
            Command::Copy => &["ctrl+c", "ctrl+shift+c"],
            Command::Paste => &["ctrl+v"],
            Command::SelectAll => &["ctrl+a"],
            Command::QuickOpen => &["ctrl+p"],
            Command::CommandPalette => &["ctrl+shift+p"],
            Command::GotoLine => &["ctrl+g"],
            Command::SetIndentation => &["ctrl+shift+i"],
            Command::CloseBuffer => &["ctrl+w"],
            Command::NextBuffer => &["ctrl+tab"],
            Command::PrevBuffer => &["ctrl+shift+tab"],
            Command::Help => &["f1"],
            Command::KeyReport => &["f2"],
            // No default chord: `alt+m` and `ctrl+shift+m` are both claimed by
            // something in some terminal. The palette reaches it, and F1 lists
            // it, which is what the plan asks for.
            Command::Messages => &[],
            Command::Recovery => &[],
            Command::Quit => &["ctrl+q"],
            Command::QuitAll => &["ctrl+shift+q"],
            Command::FindNext => &["f3"],
            Command::FindPrev => &["shift+f3"],
            Command::Reload => &["ctrl+shift+r"],
            // `alt+d` rather than `ctrl+shift+d`, which duplicates a line.
            Command::CompareWith => &["alt+d"],
            // `[` and `]` step through changes, but only while the diff view is
            // open: bound here they would stop being characters you can type.
            Command::DiffNextChange => &[],
            Command::DiffPrevChange => &[],
            Command::DuplicateLine => &["ctrl+shift+d"],
            Command::DeleteLine => &["ctrl+shift+k"],
            Command::MoveLineUp => &["alt+up"],
            Command::MoveLineDown => &["alt+down"],
            Command::ToggleComment => &["ctrl+/"],
            // `ctrl+shift` is the binding most terminals deliver reliably:
            // `ctrl+alt` is swallowed by some of them, and on macOS `alt` is
            // often the compose key. Both are kept, because neither costs
            // anything and the older one is already in people's fingers.
            Command::AddCursorAbove => &["ctrl+shift+up", "ctrl+alt+up"],
            Command::AddCursorBelow => &["ctrl+shift+down", "ctrl+alt+down"],
            Command::AddCursorToNextOccurrence => &["ctrl+d"],
            // F4 is the key the rest of the world uses to repeat the last
            // action, and the three function keys above it are taken.
            Command::RepeatLastCommand => &["f4"],
            Command::SplitPane => &["ctrl+\\"],
            Command::ClosePane => &["ctrl+alt+w"],
            Command::FocusPaneLeft => &["ctrl+alt+left"],
            Command::FocusPaneRight => &["ctrl+alt+right"],
            Command::ToggleTheme => &["ctrl+shift+t"],
            Command::ToggleUiStyle => &["ctrl+shift+u"],
            Command::ToggleAutoPairs => &["ctrl+shift+a"],
            Command::ToggleWhitespace => &["alt+z"],
            Command::ToggleIndentGuides => &["ctrl+shift+g"],
            Command::ToggleWordWrap => &["alt+w"],
            Command::ToggleFold => &["alt+f"],
            // The pair to `ctrl+shift+e`, and one key to its left: the two
            // commands that fold and unfold the whole file belong together on
            // the keyboard, and neither has a `shift`-less neighbour to lose.
            Command::FoldAll => &["ctrl+shift+f"],
            // `ctrl+shift+e` rather than `alt+shift+f`: terminals that merge
            // shift into alt would make the escape hatch unreachable exactly
            // when a fold has gone wrong and it is needed.
            Command::UnfoldAll => &["ctrl+shift+e"],
            Command::GotoBufferStart => &["ctrl+home"],
            Command::GotoBufferEnd => &["ctrl+end"],
            Command::WordCount => &["ctrl+shift+w"],
            Command::ToggleBookmarkPanel => &["ctrl+shift+b"],
            Command::FocusBookmarkPanel => &["ctrl+alt+b"],
            _ => &[],
        }
    }

    /// Look a command up by its stable id.
    pub fn from_id(id: &str) -> Option<Command> {
        Command::ALL.iter().copied().find(|c| c.id() == id)
    }

    /// True when a repeat slot should offer this command again.
    ///
    /// A command that only opens a surface — the palette, the help screen, the
    /// key report — or that ends the session has nothing to repeat: the first
    /// press is already the shortest way to it, and recording it would replace
    /// the name of the command the user actually ran with the name of the menu
    /// they ran it from. Repeat itself is excluded for the same reason: a
    /// second press has to run what the first one ran, not the repeater.
    pub fn repeatable(self) -> bool {
        !matches!(
            self,
            Command::CommandPalette
                | Command::Help
                | Command::KeyReport
                | Command::RepeatLastCommand
                | Command::Quit
                | Command::QuitAll
        )
    }

    /// True when the command needs an open buffer.
    pub fn needs_buffer(self) -> bool {
        !matches!(
            self,
            Command::NewBuffer
                | Command::Open
                | Command::QuickOpen
                | Command::Quit
                | Command::QuitAll
                | Command::CommandPalette
                | Command::CloseDiff
                | Command::DiffNextChange
                | Command::DiffPrevChange
                | Command::Help
                | Command::KeyReport
                | Command::Messages
                | Command::Recovery
                | Command::SplitPane
                | Command::ClosePane
                | Command::ToggleTheme
                | Command::ToggleUiStyle
                | Command::ToggleAutoPairs
                | Command::ToggleHints
                | Command::ToggleLineNumbers
                | Command::ToggleRelativeNumbers
                | Command::ToggleSyntax
                | Command::ToggleWhitespace
                | Command::ToggleIndentGuides
                | Command::ToggleCursorLine
                | Command::ToggleWordWrap
                | Command::ToggleBookmarkPanel
                | Command::FocusBookmarkPanel
                | Command::ShowStats
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn all_commands_have_unique_ids_and_titles() {
        let mut ids = HashSet::new();
        let mut titles = HashSet::new();
        for c in Command::ALL {
            assert!(ids.insert(c.id()), "duplicate id {}", c.id());
            assert!(titles.insert(c.title()), "duplicate title {}", c.title());
        }
    }

    #[test]
    fn all_variants_are_listed() {
        // Guards against forgetting to add a new variant to `ALL`, which would
        // make it invisible to the palette and the keymap builder.
        assert_eq!(Command::ALL.len(), 74);
    }

    #[test]
    fn from_id_roundtrips() {
        for c in Command::ALL {
            assert_eq!(Command::from_id(c.id()), Some(*c));
        }
        assert_eq!(Command::from_id("nope"), None);
    }

    #[test]
    fn ids_are_namespaced() {
        for c in Command::ALL {
            assert!(c.id().contains('.'), "{} is not namespaced", c.id());
        }
    }

    #[test]
    fn the_surfaces_and_the_repeater_are_not_repeatable() {
        // These either open something or end the session; repeating them would
        // make the slot name the menu instead of the command.
        for cmd in [
            Command::CommandPalette,
            Command::Help,
            Command::KeyReport,
            Command::RepeatLastCommand,
            Command::Quit,
            Command::QuitAll,
        ] {
            assert!(!cmd.repeatable(), "{} should not be repeatable", cmd.id());
        }
        for cmd in [
            Command::Save,
            Command::DuplicateLine,
            Command::Find,
            Command::FoldAll,
        ] {
            assert!(cmd.repeatable(), "{} should be repeatable", cmd.id());
        }
    }
}
