# Review guide — `agent/vibe-hardening` (29 commits, 0.16.0)

This is for whoever reviews the branch. It is organised so you can stop reading
as soon as you have seen enough: the risk table first, then the four commits that
carry the most risk, then a per-commit appendix.

**Remove this file after the merge.** It describes a branch, not the product.

## How to read the branch

Every commit is one behaviour, so `git show <sha>` is a self-contained review.
The commit message states the defect, what changed, and what was deliberately not
changed; the tests in the same commit are the evidence.

Nothing here is pushed, tagged or deployed.

## The ten-minute version

```sh
git checkout agent/vibe-hardening
cargo test --all-features            # 1011 passed, 3 ignored, 0 failed
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
./scripts/measure.sh 5               # startup, ~32 ms median on an M3
cargo test --test async_save         # the newest and riskiest path
cargo test --test p0_save_flows --test p0_save_as --test p0_atomic_save
```

Then read, in this order: `845ecf3`, `dee62a0`, `06301a8`, `84da0ec`, `655454e`,
`21877e5`.

## Risk table

| # | Commit | Risk | Why |
|---|---|---|---|
| 1 | `31e2c3a` Save As conflict-safe and transactional | **High** | Rewrites the path a destination is replaced through |
| 2 | `c90588e` Save All / Quit All | **High** | Batch flows that decide whether the editor may exit |
| 3 | `75ca5f9` Replace All complete-or-nothing | Medium | Changes when edits are refused |
| 4 | `a92459c` Atomic save integrity | **High** | The write primitive itself |
| 5 | `7c2a28c` Save As destination races | **High** | Check→publish window |
| 6 | `2077a9d` Metadata preservation | Medium | Ownership, ACLs, xattrs; refuses rather than loses |
| 7 | `669c3f7` External changes | **High** | Decides whether to overwrite somebody else's write |
| 8 | `a2bc3ef` Recovery sessions v2 | **High** | New on-disk format and locking |
| 9 | `b3db150` Async recovery | Medium | Background writer, format-preserving restore |
| 10 | `a043d3e` Terminal restore once | Medium | Signal handlers; PTY-tested |
| 11 | `84da0ec` Async opens | **High** | Per-request identity replaces one global generation |
| 12 | `655454e` Derived state + read-only diff | Medium | Refusing commands is a behaviour change |
| 13 | `21877e5` Messages + config diagnostics | Medium | Config parsing semantics changed |
| 14 | `4414512` Contrast theme | Low | Data plus a measured test |
| 15 | `aa69099` Manual and README | Low | Prose; `tests/docs.rs` catches drift |
| 16 | `4fe6541` MSRV and audit CI | Low | CI only, plus `rust-version` |
| 17 | `570ab65` Domain audit | Low | Documentation of what the tests already do |
| 18 | `bdaf52e` Honest startup figure | Low | Numbers only |
| 19 | `845ecf3` Async save | **High** | New thread on the data path |
| 20 | `2a42788` Async save docs | Low | Prose |
| 21 | `ca35939` Review guide | Low | This file |
| 22 | `fb1ba97` PR text | Low | Prose |
| 23 | `13c1503` Release 0.16.0 | Low | Version strings |
| 24 | `06301a8` Line commands at every caret | **High** | Changes what six commands do |
| 25 | `7dbfad4` Save All / Quit All on the worker | Medium | Batch state machine |
| 26 | `fe602ea` `.gitignore` in Quick Open | Medium | New dependency, new walker |
| 27 | `f8c4c47` Contrast of every theme + pasteboard test | Low | Palette shades, one ignored test |
| 28 | `e22743c` `--diff` | Low | Three lines of wiring, one parse rule |
| 29 | `dee62a0` Recovery centre | **High** | Touches the adoption loop |

## The four to read properly

### `845ecf3` — write large buffers on a worker thread

*The decision to argue with:* **only `Ctrl+S` is asynchronous.** Save As, Save All
and the conflict-overwrite still block. The justification is that each is followed
immediately by state that depends on the result (path adoption, batch
continuation), and threading that through a completion handler means moving the
batch machinery off the call stack. If you think that trade is wrong, the fix is
packet P4 in the plan, not a rewrite of this commit.

*What would be a bug:* marking the buffer clean on completion instead of at the
captured epoch; passing `Replace` instead of the planned precondition; letting
close/quit run while a write is in flight; dropping the recovery record when the
buffer is still dirty. Each has a test in `tests/async_save.rs`; delete the guard
and watch which one fails.

*Known gap:* the recovery-record interaction is source-reviewed, not tested at the
record level — the App's live session is not reachable from an integration test.

### `84da0ec` — track asynchronous opens independently

*The decision to argue with:* a second open of a path that is already loading
**joins** the in-flight load rather than starting its own. That is what makes
"open the same file twice" cheap, but it means the second request's cursor
position is dropped. Check `pending_open_cursor` handling if you disagree.

*What would be a bug:* results matched by path instead of request id; one failure
aborting the others; a session cursor applied to whichever file arrived next.

### `655454e` — bound derived state, keep the comparison read-only

*The decision to argue with:* the diff view **refuses** mutating commands instead
of recomputing the comparison after each edit. The plan allowed either; read-only
is the smaller surface to get right. The cost is that a user who edits during a
comparison is told to close it.

*What would be a bug:* a command that mutates but is in the allowlist; the syntax
cache keeping states from deleted lines; a cold jump lexing the whole file.

### `21877e5` — failures stay visible, configuration explains itself

*The decision to argue with:* a broken `[editor]` section falls back **per
section**, not per field. Field-level recovery would preserve more, but it means
deserialising each key by hand; the section is the unit the TOML parser gives us.
The error message still names the field.

*What would be a bug:* a section error resetting the whole file (the old
behaviour); warnings that are not one line; `--print-config` exiting 0 with
warnings; the message timeout applied to errors.

## Appendix — every commit

| Commit | Intent | Tests in the same commit |
|---|---|---|
| `31e2c3a` | Save As confirms an existing destination, is transactional about the path, and re-checks identity on accept | `p0_save_as` 20 |
| `c90588e` | Save All / Quit All stop and name the buffer instead of discarding or claiming success | `p0_save_flows` 25 |
| `75ca5f9` | Replace All makes no edit when completeness cannot be proven | library search tests, `features` |
| `a92459c` | Temp file created with final permissions; every stage failure reported | `p0_atomic_save` 13 |
| `7c2a28c` | A destination appearing after the check is not clobbered | `p0_save_as`, `workflow` |
| `2077a9d` | Ownership, ACL and xattr preservation, preserve-or-refuse | `p0_atomic_save` 13 |
| `669c3f7` | External change → Overwrite / Reload / Compare / Cancel, with Compare read-only | `external_conflict` 15 |
| `a2bc3ef` | Per-process recovery sessions with advisory locks | `recovery_isolation` 28 |
| `b3db150` | Background recovery writer, format-preserving restore, newest-first adoption | `recovery` 25, `app::recovery` 7 |
| `a043d3e` | Terminal restored exactly once on panic and four signals | `terminal_lifecycle` 5 PTY tests |
| `84da0ec` | Per-request async open identity; four-worker load pool | `loading` 8 |
| `655454e` | Syntax cache invalidation; read-only diff; bounded finder and top-k ranking | `diff` 24, `palette` 18, `syntax` 14 |
| `21877e5` | Persistent errors, message centre, config diagnostics, undo caps, CLI grammar | `phase4` 19, `cli` 10 |
| `4414512` | `vibe-contrast` with measured WCAG ratios | `theme` 7 |
| `aa69099` | Manual, README, landing page, `tests/docs.rs` | `docs` 6 |
| `4fe6541` | MSRV 1.91 checked in CI, `cargo audit`, release checklist | CI |
| `570ab65` | 19 domains audited; UTF-16BE save test | `p0_atomic_save` 14 |
| `bdaf52e` | Startup figure replaced with what the script measures | — |
| `845ecf3` | Async save of buffers above 16 MiB | `async_save` 8 |
| `2a42788` | Manual and architecture notes for the async save | — |
| `ca35939` | This guide | — |
| `fb1ba97` | PR and merge text | — |
| `13c1503` | Version 0.16.0, changelog dated, startup re-measured | `docs` 6 |
| `06301a8` | Six line commands act on every caret, one undo step | `line_commands` 11 |
| `7dbfad4` | Save All / Quit All resume across worker writes | `async_save` 11 |
| `fe602ea` | `.gitignore` via the `ignore` crate, `files.respect_gitignore` | `phase4` 21 |
| `f8c4c47` | Eight below-AA pairs fixed; pasteboard test (opt-in) | `theme` 8, `clipboard` 7+1 |
| `e22743c` | `vibe --diff a b` | `cli` 11, `diff` 25 |
| `dee62a0` | Recovery centre behind `files.recover_prompt` | `recovery` 28 |

## What this branch does not do

- Windows is built in CI but not supported: the platform-specific save and
  recovery paths have never run on Windows.
- The OS pasteboard is never exercised by tests; only the terminal and internal
  channels are.
- No stdin input and no read-only mode. `--diff` exists.
