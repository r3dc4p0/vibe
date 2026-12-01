# Vibe

A fast, zero-config terminal text editor with the shortcuts you already know.

Vibe is modal-free: `Ctrl+S` saves, `Ctrl+F` finds, `Ctrl+Z` undoes, `Ctrl+P`
jumps to a file, `Ctrl+Shift+P` opens a command palette. It is built for the
places where a full IDE is the wrong answer — an SSH session, `$EDITOR`, a quick
edit to a config file — and it treats your file as the thing that must survive.

[**User manual**](https://r3dc4p0.github.io/vibe/manual.html) ·
[Website](https://r3dc4p0.github.io/vibe/) ·
[Commands](docs/commands.md) · [Key bindings](docs/keybindings.md) ·
[Architecture](docs/architecture.md) · **v0.15.1** (pre-release)

```
┌──────────────────────────────────────────────────────────────────────┐
│ VIBE · src/buffer/mod.rs ●                        2 buffers  v0.15.1 │
│ ▏ storage.rs ▏ mod.rs ●                                              │
│   1 ▏ use std::ops::Range;                                           │
│   3 ▏ /// A text buffer backed by a rope.                            │
│   4▸▏ pub struct Document { ⋯ 3                                      │
│  10▸▏ impl Document { ⋯ 5                                            │
│     ▏ ~                                                              │
│ ● Rust  LF  UTF-8  Spaces: 4                      Ln 4, Col 12   24% │
│ Ctrl+s save   ·   Ctrl+f find   ·   Ctrl+p open file   ·   F1 help   │
└──────────────────────────────────────────────────────────────────────┘
```

## Why Vibe

- **Familiar keys.** No modes, no leader keys, no learning a new editing model.
- **Saves you can reason about.** Atomic replacement, preserved permissions,
  owner, ACLs and xattrs; hard links refused rather than silently split; symlinks
  kept; a save that cannot be proven to reach the disk is reported as failed.
- **Crash recovery that survives a second editor.** Per-process snapshot
  sessions with advisory locks, so one instance cannot erase another's only copy.
- **Formats kept as found.** UTF-8 and UTF-16 with BOM, LF and CRLF, written back
  the way they arrived.
- **Honest failure.** Errors do not expire after four seconds; a refused command
  says why; a configuration typo does not reset the rest of your settings.
- **Small.** One binary, no runtime dependencies, no network code, no telemetry.

## Install

```sh
git clone https://github.com/r3dc4p0/vibe
cd vibe
cargo install --path .
```

Requires Rust 1.91 or newer — the floor is set by the current dependencies
(`notify-types` needs 1.91), not by a preference for new syntax. The result is a single executable that links against
the system C library — not a fully static binary. There are no packages or
prebuilt releases yet; the [manual](https://r3dc4p0.github.io/vibe/manual.html#install)
says the same thing.

## Quick start

```sh
vibe                    # empty buffer
vibe notes.md           # open a file (created on first save if missing)
vibe a.rs b.rs          # several files, in order
vibe +42:8 src/main.rs  # line 42, column 8
vibe -- -weird.txt      # `--` ends the options
```

| Key | Action |
| --- | --- |
| `Ctrl+S` / `Ctrl+Shift+S` | Save / Save As |
| `Ctrl+O` / `Ctrl+N` / `Ctrl+W` | Open / new / close buffer |
| `Ctrl+P` / `Ctrl+Shift+P` | Quick open / command palette |
| `Ctrl+F` / `Ctrl+H` / `F3` | Find / replace / find next |
| `Ctrl+Z` / `Ctrl+Y` | Undo / redo |
| `Ctrl+G` / `Ctrl+Tab` | Go to line / next buffer |
| `F1` / `F2` | Shortcuts / which keys reach Vibe |
| `Ctrl+Q` | Quit (asks about unsaved buffers) |

Terminals differ in which chords they can deliver. `F2` reports what this host
takes or merges and echoes each key as it arrives; `Ctrl+K` followed by a key
reaches the same command with the modifiers dropped (`Ctrl+K f` for `Alt+F`).

## Features

Tabs and panes; incremental search with case, word and regex modes; replace with
backreferences; multicursor; bookmarks; folds; line-by-line comparison; 16
languages highlighted and everything else as plain text; three themes, one of
them measured for contrast; mouse support; and a clipboard that falls back to
OSC 52 over SSH.

The detailed instructions — saving and conflict choices, encodings, recovery
guarantees, configuration reference, terminal compatibility, troubleshooting —
are in the **[user manual](https://r3dc4p0.github.io/vibe/manual.html)**.

## Configuration

`~/.config/vibe/config.toml` on Linux and other Unix,
`~/Library/Application Support/vibe/config.toml` on macOS. Every key is
optional; [`config.example.toml`](config.example.toml) has the full set.

```toml
[editor]
tab_width = 4
word_wrap = false

[ui]
theme = "vibe-dark"     # or "vibe-light", "vibe-contrast"
style = "pixel"         # or "cell"

[keys]
"f5" = "file.reload"
```

A broken section does not reset the others, and `vibe --print-config` prints the
effective values plus any warnings on stderr, exiting 2 when there were problems.

## Performance

Apple M3, macOS 27, release build. Reproduce the startup figure with
`./scripts/measure.sh`; the rest come from `cargo bench`. Method, machine and
sample counts are recorded in [docs/performance.md](docs/performance.md).

| Operation | Measured |
| --- | --- |
| Cold start, process to first frame | **32.5 ms** median of 25 |
| Open 1 MiB | **1.3 ms** |
| Open 100 MiB | **136 ms** |
| Full scan of 100 MiB, no match | **23 ms** |
| Typing, 1 MiB buffer | **0.3 µs**/keystroke |
| Full frame, 120×24 | **70 µs** |

A figure without its method is a claim, not a measurement; these are the numbers
this machine produced, and slower hardware produces slower ones.

## Limitations

Stated because you should not have to discover them:

- No language server, no git integration, no plugin API.
- Line commands (duplicate, delete, move, comment, indent, trim) act on the
  primary caret; typing and deleting apply to every caret.
- Highlighting is a line lexer, not a parser: unusual constructs can be coloured
  wrongly, and the text is never affected.
- Saves of buffers above 16 MiB run on a worker thread; Save As, Save All and
  the save that follows a conflict prompt still write on the input thread, so
  those block until they finish.
- Quick Open has no `.gitignore` engine: it skips a fixed list of VCS and build
  directories and stops at `files.find_files`.
- No stdin input, no read-only mode, no `--diff` flag.
- Windows is built and tested in CI but is not yet a supported platform.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo bench
```

[CONTRIBUTING.md](CONTRIBUTING.md) covers the test conventions,
[docs/architecture.md](docs/architecture.md) explains why each subsystem is
shaped the way it is, and [docs/extending.md](docs/extending.md) how to add a
command, a key binding or a buffer backend.

## License

MIT. See [LICENSE](LICENSE).
