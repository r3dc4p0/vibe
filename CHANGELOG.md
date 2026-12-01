# Changelog

User-visible changes. The full task and test matrix behind each fix is in
[`docs/validation.md`](docs/validation.md); commit messages carry the reasoning.

## 0.16.0 — 2026-12-01

Not yet tagged or published; this section describes the branch.

**Highlights.** A save either replaces the file completely or leaves it alone, and
says so when it cannot prove it; unsaved text survives a crash and a second
editor; a large save no longer freezes the window; failures stay on screen long
enough to read; and the documentation now says what the build does instead of
what it was meant to do.

Startup re-measured at release with `./scripts/measure.sh`: 32.3 ms median over 25
runs, unchanged from the figure in the README.

### Saves cannot lose a file

- **Save As is transactional.** An existing destination is confirmed before it is
  replaced, Cancel is the default, and a failure leaves the original path, the
  original file and your unsaved text untouched. A destination that appears
  between the confirmation and the write is no longer clobbered.
- **Save All and Quit All stop instead of discarding.** They name the buffer that
  needs a decision and never report a partial batch as success. Quit All always
  saves, whatever `confirm_unsaved` says.
- **Atomic writes are stricter.** The temporary file is created with its final
  permissions rather than chmodded afterwards, every flush/sync/rename failure is
  reported as a failure, and permissions, ownership, ACLs and extended attributes
  are preserved. Files with multiple hard links are refused instead of being
  silently split; symlinks are followed and kept.
- **Replace All is complete or makes no edit.** When the match set cannot be
  proven complete, nothing is changed and a persistent error explains why.
- **External changes are a decision, not an overwrite.** A deleted file, a file
  that appears, or a file rewritten while you have unsaved text produces a
  conflict with Overwrite / Reload / Compare / Cancel. Compare is read-only and
  never touches either copy.

### Recovery survives a second editor

- Snapshots moved to a versioned, per-process session directory guarded by an
  advisory lock, so one instance cannot consume another's only copy.
- Encoding, EOL, BOM, cursor and view state are restored with the text.
- Large buffers are no longer excluded, a failed snapshot keeps the last good
  one, and a snapshot that cannot be written says so instead of staying quiet.
- Corrupt or unknown-version snapshots are set aside and reported, not deleted.
- The terminal is restored exactly once on panic, `SIGINT`, `SIGTERM`, `SIGHUP`
  and `SIGQUIT`, and an I/O failure in the event loop is an abnormal exit rather
  than a clean quit.

### Async work is bounded and cannot go stale

- Opening several large files no longer drops all but the last; each load has its
  own identity, a duplicate request joins the load in flight, and a restored
  cursor follows its own file. Loads share a pool of four workers.
- The syntax cache invalidates from the edited line onwards, and a jump far into
  a file highlights a bounded window instead of lexing the whole file on the
  render thread.
- The comparison view is read-only: commands that could change either side are
  refused with a message, and external changes are flagged rather than reloaded.
- Quick Open reports that it is indexing, honours `files.find_root` and
  `files.find_files`, and ranks without cloning and sorting the whole index.

### Choose what a crash gives back

- `[files] recover_prompt = true` turns recovery into a choice: after a crash the
  editor lists each recovered buffer with its file, age, size and first line,
  and restores only what you mark. Space marks, `a` marks everything, Enter
  restores, Esc leaves everything on disk for the next start.
- The panel cannot delete. A record that is not restored stays where it is, which
  is the only safe default for a list of unsaved work.
- The automatic behaviour is unchanged when the setting is off, which is the
  default: recovering without asking is what people rely on after a crash.

### `--diff` on the command line

- `vibe --diff a.rs b.rs` opens the first file and starts the read-only
  comparison with the second, which is what a reviewer wants from a shell rather
  than four keystrokes. Exactly two files are required; anything else is an error
  rather than a guess.

### Every theme is measured, not just the accessible one

- `vibe-dark` and `vibe-light` now have their contrast ratios computed in the
  test suite, like `vibe-contrast`. Measurement found eight pairs below WCAG AA —
  line numbers, comments, the light theme's secondary text, inactive tabs, the
  hint bar and its warning colour — and those shades were adjusted by one step,
  keeping their hue. Quiet is not the same as unreadable.
- The system pasteboard finally has a test: `cargo test --test clipboard --
  --ignored` writes a marker and reads it back. It is opt-in because a test run
  must not overwrite what you copied.

### Quick Open respects `.gitignore`

- The file index now honours `.gitignore`, including nested files and negation
  patterns, through the `ignore` crate — the same walker ripgrep uses. Only the
  project's own rules are read; a global gitignore or `.git/info/exclude` does
  not change what the finder shows.
- `files.respect_gitignore = false` turns it off, leaving the built-in skip list
  for build directories.

### Line commands work at every caret

- Duplicate, delete, move, comment, indent and dedent now act on the line block
  under *each* caret instead of the primary one, as a single undo step.
- Carets on neighbouring lines are treated as one block, so two adjacent carets
  duplicate two lines once rather than twice — the same rule a two-line
  selection follows.
- Comment toggling decides once for the whole set: if any targeted line is
  uncommented, every targeted line is commented.
- Each caret keeps its column through a comment or indent, because the edit is
  written as a replacement of the prefix up to the caret rather than as an
  insert the caret might be left behind by.

### Large saves leave the input thread

- `Ctrl+S` on a buffer above 16 MiB now writes on a worker thread: on a 64 MiB
  buffer the command returns in about 0.1 ms instead of blocking for ~100 ms.
  The status bar shows `saving…` until the bytes are on disk.
- A save that overlaps typing writes the text as it was when you pressed the key,
  leaves the buffer marked modified, and says that the newer edits are not on
  disk. It never claims to have written text it did not see.
- Closing, quitting, Save As, Save All and a second save are refused while a write
  is in flight, naming the file, instead of leaving with the request unfinished.
- The destination check made before the write is enforced again inside it, so a
  file changed by another program during the save is not clobbered.
- The recovery snapshot is kept when the buffer is still dirty after the save,
  rather than being discarded on the strength of a write that did not include the
  newer edits.
- Save All and Quit All use the same worker, so a batch of large buffers no
  longer freezes the editor once per file. A failed write stops the batch rather
  than reporting the rest as saved.
- Save As and the overwrite after a conflict prompt remain synchronous and are
  documented as such.

### Failures stay visible

- Warnings and errors no longer vanish after four seconds. `ui.message_timeout_ms`
  governs informational messages; the rest stay until replaced, and
  **Show Messages** (palette) lists the session's history with ages and levels.
- Palette rows that cannot run say why — "close the comparison first (Esc)" —
  instead of running and doing nothing.

### Configuration explains itself

- A type error in one section no longer resets the whole file: `[keys]`,
  `[colors]` and the other sections survive.
- Unknown sections, unknown keys, bad chords, unknown command ids, bad colours,
  unknown themes and bad clipboard modes are all reported by name.
- `--print-config` and `--list-keys` print warnings on stderr and exit 2 when
  there were any.
- `editor.max_undo_entries` and `editor.max_undo_mb` now do something; they were
  read from the file and ignored.

### Command line

- `--` ends the options, so a file called `-weird` can be opened.
- `+LINE[:COL]`, `--line N` and `--column N` place the cursor; a malformed jump is
  an error instead of silently opening line 1.
- Reading from stdin is refused with an explanation rather than treated as a file
  called `-`.
- `--help` documents the grammar that exists.

### Editing and rendering

- `Cmd`/`Super` character events are no longer typed into the buffer.
- A bookmark can be toggled without the mouse (**Toggle Bookmark on This Line**,
  palette).
- The tab strip keeps the active tab on screen when it overflows, with `…N`
  markers on both sides.
- Chrome is measured in display cells, so CJK file names no longer overflow tabs,
  prompts or overlays.
- New `vibe-contrast` theme, with its contrast ratios computed and asserted in
  the test suite.

### Documentation

- New user manual (`docs/manual.html`) covering installation, saving, recovery,
  configuration, terminals and troubleshooting.
- README rewritten around outcomes and limits instead of an exhaustive manual.
- Removed claims that could not be reproduced: the 2 GB load time, "never loses
  your work", "single static binary", and an inconsistent 1 MiB open figure.
- Declared MSRV corrected from 1.82 to 1.91, which is what the current
  dependencies require; a CI job now checks it.
- `BUGS.md` reduced to a closed list pointing at `docs/validation.md`.

### Known limits (unchanged)

No language server, no git integration, no plugin API; line commands act on the
primary caret; regex search is not incremental on very large files; saves run on
the input thread; Quick Open has no `.gitignore` engine; no stdin, read-only mode
or `--diff` flag; Windows is built in CI but not supported.
