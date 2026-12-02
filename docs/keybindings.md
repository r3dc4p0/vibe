# Key bindings

Every binding is a *command*. Commands have stable ids (`file.save`,
`search.findNext`) and can be rebound in `config.toml` or run from the command
palette (`Ctrl+Shift+P`).

[Commands](commands.md) lists every command in the editor with its id and
default keys, including the ones that ship unbound. This page is the other half:
what the keys do, in context, and which of them your terminal will actually
deliver.

Run `vibe --list-keys` to print the table for your current configuration.

## Files

| Key | Command id | Action |
| --- | --- | --- |
| `Ctrl+S` | `file.save` | Save the active buffer (prompts when it has no path) |
| `Ctrl+Shift+S` | `file.saveAs` | Save under a new path |
| `Ctrl+O` | `file.open` | Open a path, with Tab completion |
| `Ctrl+N` | `file.new` | New empty buffer |
| `Ctrl+W` | `file.close` | Close the buffer (asks when dirty) |
| `Ctrl+P` | `file.quickOpen` | Fuzzy file finder rooted at the working directory |
| `Ctrl+Shift+R` | `file.reload` | Reload from disk |
| `Alt+D` | `file.compareWith` | Compare the buffer with another file, side by side |
| `Ctrl+Q` | `app.quit` | Quit (asks when there are unsaved changes) |
| `Ctrl+Shift+Q` | `app.quitAll` | Save all and quit |

Every open file is watched. When another program writes to it, a buffer with no
unsaved changes reloads itself and keeps the caret and the scroll where they
were; a buffer with unsaved changes is never overwritten — it takes a
`⚠ changed on disk` in the status bar, and `Ctrl+Shift+R` is the reload once you
have decided. A deleted file is kept in memory the same way and is never
recreated without an explicit choice.

Saving over an external change opens `Overwrite`, `Reload from disk`, `Compare`
and `Cancel`, with Cancel selected. Compare is read-only: the dirty buffer is
shown against a point-in-time disk snapshot (or an explicitly labelled missing
file); closing it leaves the dirty buffer and any pending quit untouched, so the
save decision must be retried. Turn the watch off with
`files.watch_external_changes = false`.

## Editing

| Key | Command id | Action |
| --- | --- | --- |
| `Ctrl+Z` | `edit.undo` | Undo |
| `Ctrl+Y`, `Ctrl+Shift+Z` | `edit.redo` | Redo |
| `Ctrl+X` / `Ctrl+C` / `Ctrl+V` | `edit.cut` / `edit.copy` / `edit.paste` | Clipboard (line-wise when nothing is selected) |
| `Ctrl+Shift+C` | `edit.copy` | Copy, for terminals that turn `Ctrl+C` into `SIGINT` |
| `Ctrl+A` | `edit.selectAll` | Select the whole document |
| `Ctrl+D` | `edit.addCursorToNext` | Add a cursor at the next occurrence of the selection (the first press selects the word under the cursor); matching is literal, so `he` also matches inside `hello` |
| `Ctrl+Shift+Up` / `Ctrl+Shift+Down` | `edit.addCursorAbove` / `edit.addCursorBelow` | Add a cursor on the line above / below, keeping the column. Hold the key to keep stacking — one cursor per key repeat |
| `Ctrl+Alt+Up` / `Ctrl+Alt+Down` | `edit.addCursorAbove` / `edit.addCursorBelow` | The same two commands, for fingers that learned this chord first |
| `Alt+Click` | — | Add a cursor, or remove the one already there |
| `Esc` | — | Collapse every cursor back to one |
| `Ctrl+/` | `edit.toggleComment` | Toggle line comments for the file's language |
| `Ctrl+Shift+D` | `edit.duplicateLine` | Duplicate the current line or selection |
| `Ctrl+Shift+K` | `edit.deleteLine` | Delete the current line or selection |
| `Alt+Up` / `Alt+Down` | `edit.moveLineUp` / `edit.moveLineDown` | Move lines |
| `Tab` / `Shift+Tab` | — | Indent / dedent (inserts at the cursor without a selection); the unit is the one the file itself uses |
| `Ctrl+Shift+W` | `view.wordCount` | Word, character and line count |
| `Ctrl+Shift+A` | `edit.toggleAutoPairs` | Auto-close brackets and quotes on / off |
| `Ctrl+Shift+I` | `edit.setIndentation` | Choose this buffer's indentation: tabs, 2, 4 or 8 spaces |
| `F4` | `edit.repeatLast` | Run the last command again — see [repeating the last command](#repeating-the-last-command) |

## Indentation

Each file's indentation is read when it opens, so Tab and Enter match the file
rather than a global setting. When the reading is wrong — or when you want to
change it — `Ctrl+Shift+I` opens a menu with the choice in it, the current one
selected:

```
 Indentation
 Indent this buffer with:
   Tabs
   Spaces: 2
   Spaces: 4
   Spaces: 8
   Other width…
```

Arrow keys move, Enter takes the row under the cursor, Esc cancels. Because the
menu opens on the style in force, opening it to look and pressing Enter changes
nothing. `Other width…` asks for a number from 1 to 16, or `tab`.

The answer applies to **this buffer**, not to the configuration: a file written
with two spaces is a fact about that file. The settings in `[editor]` are what
new buffers start from. The status bar shows which style is in force
(`Spaces: 2`, `Tabs`), so the result is visible immediately.

## Typing

Brackets and quotes complete themselves. There is no mode to be in; the rules
apply to every keystroke, and `Ctrl+Shift+A` turns the whole set off for the
session — the same thing as `auto_pairs = false` in the configuration file.

| You type | What lands | Why |
| --- | --- | --- |
| `(` `[` `{` | `()`, `[]`, `{}` with the caret between | the pair is one object |
| `(` with text selected | `(selected)`, still selected | a selection is surrounded, not replaced, and stays selected so it can be surrounded again |
| `)` when the next character is `)` | nothing — the caret steps over it | so closing a pair does not double it |
| `"` after a space, `(`, `[` or `{` | `""` with the caret between | a string can start here |
| `"` after a letter, digit, `_`, `&`, `<` or a closing bracket | just `"` | `don't`, `3'` and `&'a` are punctuation, not strings |
| anything between two word characters (`hel\|lo`) | just the character | a pair there would cut the word in half |
| `Enter` between `{}`, `[]` or `()` | the pair opens onto three lines, the closer on its own | the block has an inside |
| `Backspace` between an empty pair | both halves | half a pair is never useful |

Two boundaries are deliberate. **Paste is not typing**: a `(` that arrives from
the clipboard lands as one character, because it came from a file that already
had whatever it needed around it. And **the caret is a point**: typing with no
selection looks at the characters either side of it, which is why `don't` works,
`"don` starts a string, and `hel|lo` is left alone. A selection is not a
point — it is the thing being wrapped, so it is surrounded wherever it is.

Opening a pair onto three lines needs `auto_indent` as well as `auto_pairs`,
since it is indentation: with `auto_indent = false`, `Enter` between braces is
just a newline.

## Mouse

Mouse support is on by default; turn it off with `mouse = false` in the `[ui]`
section.

| Gesture | Action |
| --- | --- |
| Click | Place the cursor |
| Double-click a line-number gutter row | Toggle that line's bookmark, marked with `└` at the start of the gutter while the panel is open and `▌` while it is closed |
| Drag | Select from the press point; the view autoscrolls when the pointer moves above or below the text, and an upwards drag leaves the cursor on the upper edge |
| Double-click | Select the word |
| Triple-click | Select the line |
| `Alt+Click` | Add a cursor, or remove the one already there |
| Wheel up / down | Scroll three lines |
| Wheel left / right | Scroll four columns (terminals that report it) |
| Click a tab | Switch to that buffer |
| Click a hint in the bottom bar | Run it — the bar is a row of buttons |
| Click the gutter's fold column | Collapse or expand the block on that line (see below) |
| Click a fold's `⋯ n` count | Open the block it closes |

## Bookmarks

Double-click the line-number gutter to add or remove a bookmark; adding one
opens the panel if it was hidden, because the panel is where a bookmark is
named. `Ctrl+Shift+B` opens or closes the right-hand bookmark panel; it lists
bookmarks from open buffers, grouped by file. `Ctrl+Alt+B` moves focus between
the editor and the panel while the panel is open. In the panel, the arrow keys
move through bookmarks, Enter jumps to the selected line, and typing edits its
caption. Click a caption to place the insertion point; Esc returns focus to the
editor without closing the panel. Backspace edits the caption, while Delete
removes the character after the insertion point.

A caption is drawn in a visual-only row above its bookmarked line, joined to the
gutter by a rule so it reads as a bracket around the line. It takes screen space
but is not part of the document and is not saved. The row is only there while
the panel is open: with the panel closed the mark in the gutter becomes a plain
`▌`, which says there is a folded bookmark here without spending a row of the
file on it. `bookmark_gutter_highlight_requires_panel = false` in `config.toml`
keeps the captions on screen whether the panel is open or not.

Bookmarks are session-only and remain attached to their line numbers, not to
the text; deleting enough lines to move one past the end removes it.

Every bookmark has a name. A new one is `bookmark_1`, `bookmark_2` and so on —
its place in the file — and typing in the selected caption replaces that. A
caption emptied and then left (Esc, the panel closing, the selection moving) is
given a name again the same way, so no bookmark is ever a blank row in the list.

Emptying a caption and pressing Backspace once more does not delete the
bookmark: the caption turns into `delete?`, and Enter is what removes it. Esc,
or any other key, is a no. `Ctrl+Backspace` deletes the selected bookmark
without asking.

Placing, removing and renaming a bookmark are all undo steps, in the same stack
as the text: `Ctrl+Z` takes back the name you typed, and `Ctrl+Z` again takes the
bookmark away. A whole run of typing a caption is one step, not one per
character. Bookmarks are not part of the file, so none of this marks the buffer
modified.

The wheel moves the view, never the cursor: it can travel the whole buffer and
leaves the caret where it was, even off screen. While the caret is out of view
the status bar adds its line in amber, with `↑` or `↓` for the direction to
scroll back. Any cursor movement — a key, a click, typing — brings the view
back to the caret and drops the indicator.

Scrolling stops where the text does: vertically at the last full page, and
horizontally once the longest line ends.

The shortcut bar along the bottom is clickable: pointing at a hint lifts it onto
a button background, and clicking runs the command it names. It is a second way
to reach the five things you do most — save, find, open, the command palette and
the help screen — for a trackpad, a touchscreen or anyone who has not learned
the keys yet. The bar only shows buttons for the mode it is in: while a palette
or a prompt is open the hints describe keys, and there is nothing to press.

## Folding

`Alt+F` collapses the block under the cursor, and `Alt+F` again opens it. A
block is found by indentation, which every language has and no parser is needed
for: the fold runs while the following lines are deeper than the line it starts
on, and stops at the first line that is not. Blank lines inside the block belong
to it; the blank lines after it do not, so the gap that separates a function
from the next one stays on screen.

A closing brace at the header's own indentation is deliberately left visible:
it is the line that says where the block ends, so hiding it would defeat the
point of collapsing the body.

With a selection, `Alt+F` folds exactly the lines you selected instead — the
only way to fold a range indentation cannot describe, such as a Lisp form, a
list in YAML or a stretch of prose. A selection that ends at the very start of a
line does not include that line, so dragging to the beginning of the next line
folds up to the break before it.

`Ctrl+Shift+F` collapses every block in the buffer at once, leaving one header
per top-level block, and `Ctrl+Shift+E` opens them all again. Folding everything
replaces whatever was folded before rather than adding to it: a selection folded
by hand covers lines no block describes, and keeping it would leave the file in
a shape neither you nor the command asked for.

A collapsed block leaves its header line behind, marked with `▸` in the gutter
and closed with `⋯ n` where the text stops, `n` being the number of lines that
went away. A click on that gutter column toggles the block, and never reaches
the bookmark gesture underneath it — a click that folds the file would otherwise
be the first half of a double-click. Two clicks in quick succession are one
gesture, not two toggles. The `⋯ n` is a button too: clicking the count opens
the block, which is the only fold affordance that survives with the gutter
turned off (`line_numbers = false`), where there is no column to click.

The caret cannot go where nothing is drawn. Moving down steps over a collapsed
block and lands on the line after it; moving up lands on the header. A jump that
names a hidden line — a bookmark, a search match, go-to-line — opens the fold
instead of landing on its header, because asking to go somewhere is asking to
see it.

Folding is view state, not text: it is never saved, never marks the buffer
modified, and is not an undo step, so `Ctrl+Z` still takes back the last thing
you typed. It does follow the text, though — a line inserted above a fold
carries it down, one inserted inside it grows it — and a fold the edit swallowed
is dropped.

Folds are kept per buffer, not per pane, so two panes on the same file fold it
the same way.

## Navigation

| Key | Command id | Action |
| --- | --- | --- |
| `Ctrl+G` | `nav.gotoLine` | Go to line (`42`) or line and column (`42:7`) |
| `Ctrl+Home` / `Ctrl+End` | `nav.bufferStart` / `nav.bufferEnd` | Document start / end |
| `Home` / `End` | — | Smart home (first non-blank), line end |
| `Ctrl+Left` / `Ctrl+Right` | — | Word left / right |
| `PageUp` / `PageDown` | — | Page |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | `buffer.next` / `buffer.prev` | Next / previous buffer |

## Search

| Key | Command id | Action |
| --- | --- | --- |
| `Ctrl+F` | `search.find` | Incremental find, pre-filled with the selection (else the last query, else the word under the cursor) |
| `Ctrl+H` | `search.replace` | Find and replace |
| `F3` / `Shift+F3` | `search.findNext` / `search.findPrev` | Repeat the last search |
| `Alt+C` / `Alt+W` / `Alt+R` | — | Toggle case sensitivity / whole word / regex |
| `Enter` | — | Next match (find) or replace one (replace, when focused) |
| `Alt+Enter` | — | Replace all |
| `Esc` | — | Close the bar, keeping the search active |

### The command palette

`Ctrl+Shift+P` opens the menu of every command, divided into sections — File,
Edit, Navigate, Search, View, Help — with the name of each in the middle of a
separator. `↑`/`↓` step from command to command and skip the separators, which
are labels rather than choices; `→`/`←` jump to the first command of the next or
previous section, so a menu of six sections is five keystrokes from end to end.
`→` on the last section and `←` on the first do nothing — the menu does not
wrap, so "am I at the end?" stays answerable. The footer counts commands, not
headings.

`←`/`→` jump only while the query is empty: once something is typed the list is
flat and the arrows go back to being the text cursor's.

Type to search and the sections go away: a search ranks by how well the name
matches, and a list in match order has no runs to group. Clearing the query
brings them back.

### Repeating the last command

Running something from the menu used to be a one-way trip: a command with no
shortcut could only be run again by opening the menu again. The right-hand end
of the shortcut bar now names it — `F4 repeat Trim Trailing Whitespace` — and
`F4`, or a click on it, runs it a second time and a third. The slot follows
whatever ran last, however it ran: a shortcut, a click on the bar, a choice in
the palette.

The menu itself is never recorded, nor is help, the key report or quitting: the
first press is already the shortest way to those, and recording them would
replace the name of the command you ran with the name of the menu you ran it
from. The slot steps aside while an overlay is open, where the bar's job is to
teach the overlay's keys, and when the bar is too narrow to hold both it drops
the slot rather than the hints.

## View and help

| Key | Command id | Action |
| --- | --- | --- |
| `F1` | `help.show` | Help screen, generated from the live keymap |
| `Ctrl+Shift+P` | `help.commandPalette` | Command palette, grouped into sections by category |
| `Ctrl+Shift+T` | `view.toggleTheme` | Dark / light |
| `Ctrl+Shift+U` | `view.toggleUiStyle` | Hairline chrome / block chrome |
| `Ctrl+Shift+G` | `view.toggleIndentGuides` | Rule between indentation blocks on / off |
| `Alt+Z` | `view.toggleWhitespace` | Show tabs, spaces and control characters |
| `Alt+W` | `view.toggleWordWrap` | Wrap long lines at the window width |
| `Alt+F` | `view.toggleFold` | Collapse or expand the block under the cursor, or the selection |
| `Ctrl+Shift+F` | `view.foldAll` | Collapse every block in the buffer |
| `Ctrl+Shift+E` | `view.unfoldAll` | Expand every fold in the buffer |
| `Ctrl+Shift+B` | `view.toggleBookmarkPanel` | Open or close the bookmark panel |
| `Ctrl+Alt+B` | `view.focusBookmarkPanel` | Focus the bookmark panel or return to the editor |
| — | `view.closeDiff` | Close the comparison view |
| — | `view.nextChange` / `view.prevChange` | Step through changes (see below) |

### Comparing two files

`Alt+D` asks which file to compare the buffer with — the same picker as
`Ctrl+P`, because "which file" is the same question. The answer opens a view
with the two files side by side.

Inside it the two columns share one scroll offset, so they cannot drift apart,
and a line that exists on only one side is drawn against a shaded gap on the
other rather than against the wrong line:

| Key | Action |
| --- | --- |
| `↑` `↓` `PgUp` `PgDn` `Home` `End` | Scroll both columns |
| `]` | Next change |
| `[` | Previous change |
| `Esc` | Close the view and return to the text |

`]` and `[` are only keys *here*: bound in the keymap they would stop being
characters you can type, so the view reads them itself.

The view is read-only. Typing is ignored rather than applied to a buffer you
cannot see, and closing either of the two files closes the view.

### Panes

| Key | Command id | Action |
| --- | --- | --- |
| `Ctrl+\` | `view.splitPane` | Split the pane, showing the same buffer to its right |
| `Ctrl+Alt+W` | `view.closePane` | Close the pane with the focus |
| `Ctrl+Alt+Left` | `view.focusPaneLeft` | Focus the pane on the left (wraps) |
| `Ctrl+Alt+Right` | `view.focusPaneRight` | Focus the pane on the right (wraps) |

A split divides the editing area into columns; there is one column of hairline
between each pair, drawn in the accent colour on the edge of the pane that has
the focus. Clicking anywhere in a pane focuses it, including on that hairline.

Panes are views, not buffers. Splitting shows the *same* buffer twice, at the
same place, and the two scroll independently — which is the point: one file,
two places in it. Loading another buffer into a pane (clicking its tab, `Ctrl+N`,
or opening a file) gives the two panes different buffers, and an edit in either
pane of a shared buffer appears in both, because there is only ever one
document.

A pane closes with `Ctrl+Alt+W`; the last one cannot be closed. A split is
refused when the panes would be narrower than 24 columns, and says so rather
than drawing something unreadable.

Word wrap is a session setting rather than a per-buffer one: the wrap width is a
property of the window, so toggling it affects every buffer. It can also be set
in configuration with `[editor] word_wrap = true`. While wrapping is on there is
nothing to scroll to horizontally, so the horizontal wheel does nothing; the
vertical wheel and the cursor motions step by *rows*, not by lines, so a single
wrapped line can fill the window and be scrolled through.

`Ctrl+Shift+U` switches how the chrome is drawn. `pixel`, the default, spends a
fraction of a cell on a border: panels are framed by hairlines on the edge of
their rows and columns, tabs are split by `▏`, and the line-number gutter is
ruled off from the text. `cell` is the block-glyph chrome, where a border is a
whole cell of `│` and `─`. It is a session setting, and can be set in
configuration with `[ui] style = "cell"` or per run with `vibe --ui cell`.

## Terminal limitations (read this)

Terminals intercept some keys before an application can see them. Vibe works
around this where it can and tells you where it cannot.

1. **`Ctrl+C` sends `SIGINT`.** Many terminals deliver `SIGINT` instead of a key
   event, so copy would kill the editor. Vibe installs a `SIGINT` handler that
   restores the terminal and exits cleanly — it does *not* swallow the signal,
   because swallowing it would break `Ctrl+C` in any child process. On terminals
   with the Kitty keyboard protocol (`kitty`, `wezterm`, `ghostty`, recent
   `iTerm2`, `foot`) `Ctrl+C` arrives as a normal key and copies. Where it does
   not, use `Ctrl+Shift+C`, which is bound to `edit.copy` and never reaches the
   terminal as a signal.
2. **`Ctrl+Shift+X` is not distinguishable** from `Ctrl+X` on most terminals:
   the terminal sends the same byte. Vibe asks for the protocol that fixes this
   (`[terminal] keyboard_enhancement`) and, where the terminal refuses, the
   shifted binding is unreachable — the unshifted one runs instead, silently.
   `Ctrl+Shift+S` saving instead of saving as is the common symptom; `F2` lists
   every binding this happens to.
3. **A few control chords are another key's byte.** `Ctrl+H` is `0x08`, which is
   Backspace; `Ctrl+/` is `0x1F`, which is `Ctrl+_`; `Ctrl+I`, `Ctrl+M` and
   `Ctrl+J` are Tab, Enter and a line feed. Without the extended protocol these
   cannot be told apart, so `Ctrl+H` deletes a character instead of opening
   replace. `Ctrl+K` `h` and `Ctrl+K` `/` are the way round them.
4. **`Ctrl+Tab` may be swallowed** by the terminal or the window manager. It is
   bound, but `Ctrl+PageDown`/`Ctrl+PageUp` are not always available either, so
   `Ctrl+Tab` also works from the command palette (`buffer.next`).
5. **Flow control.** `Ctrl+S` is `XOFF` on terminals with software flow control
   enabled. Vibe puts the terminal in raw mode, which disables it, but a terminal
   multiplexer may still intercept it. If `Ctrl+S` does nothing, run
   `stty -ixon` or use the command palette.
6. **`Shift+Tab`** is sent as `BackTab` by some terminals and as `Tab`+`Shift` by
   others; both are handled.
7. **`Ctrl+Shift+Up`/`Ctrl+Shift+Down`** add a cursor above or below, and holding
   the key keeps adding — one cursor per key repeat. **`Ctrl+Alt+Up`/`Ctrl+Alt+Down`**
   do the same, but need a terminal that reports the Alt modifier with arrow
   keys: without the enhanced protocol some terminals send a plain arrow, which
   moves the cursor instead of adding one — which is why `Ctrl+Shift` exists.
   `--list-keys` shows both. If neither arrives, `Alt+Click` and `Ctrl+D` are the
   fallbacks, and any chord can be rebound in the configuration.

The status bar shows `~keys` when Vibe is running *without* the enhanced keyboard
protocol, so you can tell at a glance which set of caveats applies.

### Finding out what your terminal does

`F2` (`help.keyReport`) answers the two questions this section raises.

**Which of my shortcuts does the host take?** The panel names the host it
detected — tmux, GNU screen, Zellij, the VS Code terminal — and lists the
bindings that host's own defaults consume, with the setting that gives them
back. The VS Code terminal takes `Ctrl+Shift+P` and `Ctrl+P`; tmux takes its
prefix; Zellij takes `Ctrl+P`, `Ctrl+N`, `Ctrl+T`, `Ctrl+S`, `Ctrl+O` and `Ctrl+Q`.

**What actually arrived?** Press any key and the panel echoes the event it
received: the label, the raw code and modifiers, and what that chord runs. A
`Ctrl+Shift+P` that arrives as `Char('p') CONTROL` and runs *quick open* is the
whole problem in one line. A key that leaves the echo unchanged never arrived at
all — which is the only way to observe a key the host swallowed, since there is
no event to inspect and no API that reports one.

`vibe --key-report` prints the same report without starting the editor — useful
when the editor will not start, or when filing a bug.

### What to do about a conflict

In order of how much they cost:

1. **Give the key back to the terminal's application.** In the VS Code terminal
   that is `terminal.integrated.commandsToSkipShell`; in tmux it is tapping the
   prefix twice; in Zellij it is `keybinds`.
2. **Turn on the extended protocol** if the terminal speaks it:
   `[terminal] keyboard_enhancement = "on"` (or `VIBE_ENHANCED_KEYS=on`). This
   is what makes `Ctrl+Shift+S` its own key rather than `Ctrl+S`.
3. **Rebind** — see below. Every command can be moved, and `--list-keys` prints
   the ids to move it to.
4. **`Ctrl+K`, then the key you meant.** The same command without the
   modifiers, on a prefix every terminal delivers — see below. This is the only
   option that needs nothing from the terminal and no configuration.
5. **Use the palette.** It runs every command, so a lost shortcut is an
   inconvenience rather than a dead feature — and `Ctrl+K` `P` opens it even
   where the host keeps `Ctrl+Shift+P`.

### When a key does nothing: `Ctrl+K`

`Ctrl+K` is a prefix. It is a plain control byte, which every terminal delivers,
and nothing in the default keymap is bound to it. After it, the next key names a
command by the key it already had: the modifiers are dropped, the key is kept.

| Eaten | Press instead | Runs |
| --- | --- | --- |
| `Alt+F` | `Ctrl+K` `f` | Toggle Fold |
| `Ctrl+Shift+F` | `Ctrl+K` `F` | Fold All |
| `Ctrl+Shift+E` | `Ctrl+K` `E` | Unfold All |
| `Alt+W` | `Ctrl+K` `w` | Toggle Word Wrap |
| `Alt+Z` | `Ctrl+K` `z` | Toggle Whitespace |
| `Alt+D` | `Ctrl+K` `d` | Compare With |
| `Alt+Up` / `Alt+Down` | `Ctrl+K` `Up` / `Down` | Move Line Up / Down |
| `Ctrl+Shift+P` | `Ctrl+K` `P` | Command Palette |
| `Ctrl+Shift+S` | `Ctrl+K` `S` | Save As |
| `Ctrl+Shift+Z` | `Ctrl+K` `Z` | Redo |
| `Ctrl+H` | `Ctrl+K` `h` | Find and Replace |
| `Ctrl+/` | `Ctrl+K` `/` | Toggle Comment |
| `Ctrl+Shift+Up` | `Ctrl+K` `Shift+Up` | Add Cursor Above |
| `Ctrl+Tab` | `Ctrl+K` `Tab` | Next Buffer |

The shift is a tie-breaker rather than a requirement. Two commands claim `f`, so
`Ctrl+K f` folds and `Ctrl+K F` folds everything; only one claims `e`, so either
case unfolds. `Ctrl+K` followed by a key the layer does not know is not an
error: the key goes on to do its own job, so a mistyped prefix costs one
keystroke rather than two. `Esc` drops the prefix without cancelling anything
else, and after a second and a half the prefix lapses on its own.

The bar lists the layer while it waits, `F1` lists all of it, and each entry is
a button. Every binding a terminal can take or merge has a slot but one:
`Ctrl+Alt+W` (Close Pane), because `w` is word wrap's and `W` is word count's.
Closing a pane is in the palette.

Binding `ctrl+k` yourself in `[keys]` replaces the prefix — a deliberate
rebinding beats a built-in.

## Rebinding

```toml
[keys]
"ctrl+shift+p" = "help.commandPalette"
"f5"           = "file.reload"
"ctrl+alt+k"   = "edit.deleteLine"
"ctrl+q"       = ""            # an empty value removes the binding
```

Binding strings are `modifier+key`, where modifiers are `ctrl`, `alt`, `shift`
and `super`, and the key is a character, a named key (`enter`, `esc`, `tab`,
`space`, `backspace`, `delete`, `insert`, `home`, `end`, `pageup`, `pagedown`,
`up`, `down`, `left`, `right`) or a function key (`f1`–`f12`). A binding that
names an unknown command is reported at startup and ignored; it never prevents
the editor from starting.
