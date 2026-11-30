# Validation and task matrix

Living source of truth for the hardening phases. Every finding is traceable to a
task ID below; a task either has a regression test, a passing lock test, or an
explicit future verification method. Statuses describe **current evidence**, not
intent.

Last updated: 2026-11-30 (Phase 1 packet 1.3).

## Baseline (recorded before any test was added)

| Item | Value |
|---|---|
| Repository / branch | `/Users/stefanocarna/devel/vibe`, `agent/vibe-hardening` |
| Commit | `c4b8f3433aa9bc597eb0ae064e21706e63d1963e` |
| Version | `0.15.1` |
| Platform | macOS 27.2.1 (26B131), aarch64-apple-darwin |
| Toolchain | rustc 1.99.1 (58cf8f9c3 2026-10-13), cargo 1.99.1 |
| Features | `Cargo.toml` declares no `[features]`, so `--all-features` is the default set |

Commands and exact results, run on the clean tree at the commit above:

| Command | Exit | Result |
|---|---|---|
| `cargo fmt --all -- --check` | 0 | no diff |
| `cargo clippy --all-targets --all-features -- -D warnings` | 0 | cache-warm run, no warnings |
| `cargo test --all-features` | 0 | **749 passed, 1 ignored, 0 failed** |

`cargo test --all-features` breakdown: 327 library tests + 422 integration tests
= 749 passed; the one ignored test is in `tests/keyreport.rs`; doc-tests: 0.

The planning baseline (749 + 1 ignored) is confirmed. Full-suite runs after the
intentionally red P0 tests were **not** repeated, per the Phase 0 process; only
the focused tests below were run.

## Phase gates

| Gate | Result |
|---|---|
| Phase 0 independent review (GLM) | **Passed**: all seven P0 reproductions re-verified against `c4b8f34` |
| Phase 1 packet 1.1 focused gates | `tests/p0_save_as.rs` 14/14, `editing_core` 27/27, `workflow` 25/25, `watch` 8/8 |
| Phase 1 packet 1.2a focused gates | `tests/p0_save_flows.rs` 12/12, `p0_save_as` 14/14, `workflow` 25/25, `watch` 8/8, `recovery` 10/10 |
| Phase 1 packet 1.2b focused gates | `tests/p0_save_flows.rs` 25/25, `p0_save_as` 18/18, `workflow` 25/25, `watch` 8/8, `recovery` 10/10 |
| Phase 1 packet 1.3 focused gates | library 333/333 (6 Replace All regressions), `features` 24/24, `multi_cursor` 19/19, `search_large` 7/7, `workflow` 25/25; two atomic reds remain (`P0-ATOMIC-02/03`) |

## Phase checklist

| Phase | Packet | Owner | State | Evidence | Review |
|---|---|---|---|---|---|
| 0 | Baseline + P0 reproduction + matrix | Phase 0 subagent | Complete; GLM gate passed | this document; focused runs below | independently verified by GLM |
| 1.1 | Transactional, conflict-safe Save As + untitled save-close | Phase 1 subagent | Complete | `P0-SAVEAS-01..09`; 14 focused tests green | self-reviewed; independent review pending |
| 1.2a | Save All / Quit All: modified-only, non-forced, cannot exit dirty | Phase 1 subagent | Complete | `P0-SAVEALL-01/02`, `P0-QUITALL-01/03/04/05`; 12 focused tests green | self-reviewed; independent review pending |
| 1.2b | Unnamed Save As and conflict continuation in batch flows | Phase 1 subagent | Complete | `P0-SAVEALL-03`, `P0-QUITALL-06/07/08`; 25 batch + 18 Save As focused tests green | self-reviewed; pending GLM re-review |
| 1.3 | Replace All capped-rescan behaviour | Phase 1 subagent | Complete | `P0-REPLACE-01/02/03`; 6 focused lib regressions green | self-reviewed; pending GLM review |
| 1.4 | Atomic-save hardening | TBD | Not started | `P0-ATOMIC-01..04` | pending |
| 2+ | Domain audits | TBD | Not started | matrix rows marked Pending audit | pending |

## P0 findings

Status vocabulary: **Reproduced** = a test failed on the pre-fix code with the
defect observable; **Fixed / Locked** = the defect is fixed and a regression test
now passes; **Locked** = the implementation already behaved correctly and the
test passes; **Unresolved** = code inspection found a hazard that no deterministic
test reaches yet.

| Task | Hypothesis | Verdict | Evidence and observed behaviour | Review |
|---|---|---|---|---|
| `P0-BASE-01` | Planning baseline is accurate | **Confirmed** | 749 passed / 1 ignored at `c4b8f34`; see Baseline | self |
| `P0-SAVEAS-01` | Save As overwrites an existing destination without confirmation | **Fixed / Locked** | Phase 0: destination sentinel was replaced before any prompt. Now `save_as_over_an_existing_destination_requires_confirmation` passes: no write, `Overwrite`/`Cancel` prompt with Cancel selected, Enter cancels, destination/path/dirty untouched. | self |
| `P0-SAVEAS-02` | A failed Save As is not transactional about the buffer path (and the watcher follows it) | **Fixed / Locked** | Phase 0: path moved to `<missing-dir>/copy.txt` on failure. Now `a_failed_save_as_keeps_the_original_path_and_file` passes: path/watch rebind only after a successful write; original file and dirty flag intact. | self |
| `P0-SAVEAS-03` | Save As loses encoding/EOL when adopting a new path | **Locked** | `save_as_carries_encoding_and_eol_to_the_new_path` passes: UTF-16 LE BOM and CRLF preserved. | self |
| `P0-SAVEAS-04` | Late destination change after confirmation is force-overwritten | **Fixed / Locked** | `a_late_destination_change_after_confirmation_is_a_conflict` passes: destination metadata is captured when the prompt opens and rechecked on accept; a late external write is preserved and Save As cancels. | self |
| `P0-SAVEAS-05` | Confirmed write failure damages the destination or adopts the new path | **Fixed / Locked** | `a_write_failure_after_confirmation_leaves_the_destination_intact` passes (macOS/Unix): error reported, destination/original bytes, path and dirty state intact, no temp files. | self |
| `P0-SAVEAS-06` | Save As to the same file asks to overwrite itself | **Fixed / Locked** | `save_as_to_the_same_path_is_an_ordinary_save` and `..._equivalent_canonical_path...` pass; identity includes canonical path and, on Unix, device/inode for hard links. | self |
| `P0-SAVEAS-07` | Directory destination is adopted before the write fails | **Fixed / Locked** | `save_as_to_a_directory_fails_without_retargeting` passes: clean error, original path and dirty state intact. | self |
| `P0-SAVEAS-08` | Untitled Save-and-close cannot save and closes/leaks state on cancel/failure | **Fixed / Locked** | `untitled_save_and_close_saves_then_closes_only_that_tab`, `..._cancelling...`, `..._failed...`, `..._existing_file_waits_for_confirmation`, and `escaping_the_overwrite_prompt...` pass. Close intent is held by document id and cleared on every cancel/failure. | self |
| `P0-SAVEAS-09` | Successful Save As leaves a stale watch on the old path | **Locked** | Existing `tests/watch.rs::save_as_moves_the_watch_to_the_new_file` still passes; the watch moves only in `adopt_saved_path`, after the write succeeds. | existing suite |
| `P0-SAVEAS-10` | Named Save-and-close loses its close intent across an external-conflict dialog | **Fixed / Locked** | Four named-close tests pass: explicit Overwrite closes the original id, while Cancel, Reload and a write failure leave the tab open; a later unrelated Save As does not close it. | self |
| `P0-SAVEALL-01` | Save All writes clean buffers, exposing external changes to stale overwrites | **Fixed / Locked** | `save_all_does_not_write_a_clean_buffer_over_an_external_change` passes: only modified buffers are visited; a clean externally changed file is neither prompted nor written, and the message is `Saved 1 buffer(s)`. | self |
| `P0-SAVEALL-02` | Save All continues after a conflict/I/O block and may claim success | **Fixed / Locked** | `save_all_stops_at_a_dirty_external_conflict...` and `..._later_io_failure...` pass: buffer-order stop, blocking buffer named, later buffers stay dirty, no all-saved success (Warn/Error). | self |
| `P0-SAVEALL-03` | Save All merely warns at an unnamed dirty buffer | **Fixed / Locked** | `save_all_opens_save_as_for_an_unnamed_buffer_then_pauses` and `save_all_unnamed_cancel...` pass: the real transactional Save As opens for the document, cancel keeps text, success saves it and pauses with `repeat Save All` for later buffers. | self |
| `P0-QUITALL-01` | "Save all and quit" force-writes external changes and quits | **Fixed / Locked** | `quit_all_external_conflict_does_not_exit_or_force_overwrite` and `..._conflict_cancel...` pass: no `force=true` in the user batch; a conflict pauses with `Overwrite/Reload/Cancel`, `running=true`, external bytes preserved. | self |
| `P0-QUITALL-02` | Quit path discards remaining unsaved changes after a failed save | **Refuted** | Existing `tests/workflow.rs::quitting_refuses_to_discard_when_saving_fails` passes (updated to keep the original `Error` level). | existing suite |
| `P0-QUITALL-03` | Quit All with `confirm_unsaved=false` silently discards | **Fixed / Locked** | `quit_all_saves_and_exits_when_confirm_unsaved_is_false` passes: Quit All still saves all and exits; `confirm_unsaved` only gates whether ordinary Quit shows its dialog. | self |
| `P0-QUITALL-04` | A later failure/unnamed buffer/conflict still quits with dirty text | **Fixed / Locked** | `quit_all_later_io_failure...`, `quit_all_unnamed_cancel_keeps_running_and_text`, `quit_all_unnamed_write_failure_keeps_running_and_text`, and `quit_all_external_conflict...` pass: `running=true`, unprocessed buffers dirty, text available. | self |
| `P0-QUITALL-05` | A stopped Quit All is treated as a clean shutdown and clears recovery | **Fixed / Locked** | `failed_quit_all_keeps_the_recovery_snapshot` passes: the own snapshot remains after a stopped batch. Normal successful shutdown semantics are unchanged. | self |
| `P0-QUITALL-06` | Quit All cannot chain unnamed buffers through Save As | **Fixed / Locked** | `quit_all_saves_one_unnamed_buffer_and_exits`, `quit_all_saves_multiple_unnamed_buffers_and_exits`, cancel and write-failure tests pass. Each unnamed document is activated, named through the real Save As, and the batch rescans modified ids. | self |
| `P0-QUITALL-07` | Quit All cannot resume after a conflict decision | **Fixed / Locked** | `quit_all_conflict_accept_then_unnamed_then_success` and `quit_all_conflict_reload_continues_and_exits` pass: accepted overwrite and explicit reload resume the batch and exit only when clean. | self |
| `P0-QUITALL-08` | Pending Quit All leaks into ordinary Save As after cancellation/failure | **Fixed / Locked** | `ordinary_save_as_after_cancelled_quit_all_does_not_quit` plus unnamed cancel/write-failure and conflict-cancel tests pass: every exit clears the pending batch, keeps `running=true` and text available. | self |
| `P0-QUITALL-09` | Ordinary Ctrl+Q save-all has different unnamed/conflict behavior or leaks its quit intent | **Fixed / Locked** | `normal_quit_save_all_chains_unnamed_buffer_and_can_be_cancelled`, `normal_quit_save_all_accepts_conflict_then_saves_later_buffer`, `normal_quit_save_all_conflict_cancel...`, and `escaping_the_quit_prompt_does_not_quit_when_closing_the_last_tab` pass. | self |
| `P0-REPLACE-01` | Replace All edits a prefix when the confirming full rescan is still capped | **Fixed / Locked** | `replace_all_does_not_edit_a_prefix_after_a_capped_full_rescan` passes: over-cap performs zero edits, restores the pre-attempt search state, and opens a persistent actionable error. |
| `P0-REPLACE-02` | Exact-cap scans are wrongly refused or over-cap scans are allowed | **Fixed / Locked** | `replace_all_proceeds_when_the_full_scan_exactly_fills_the_budget` and the over-cap regression pass. The confirming scan probes `full_limit + 1`, so exactly the budget proceeds and one more refuses. |
| `P0-REPLACE-03` | Valid Replace All loses captures/undo/multiline/multicursor or leaves stale search | **Locked** | Capture/backreference, multiline regex, extra-caret, one-undo, zero-match and refreshed-search tests pass; `features` and `multi_cursor` suites remain green. |
| `P0-ATOMIC-01` | Temp file is created with umask permissions and chmodded only after write+fsync, so a private target is briefly exposed | **Unresolved (inspection)** | `filesystem::save`: `OpenOptions::create_new` (0666 & ~umask) → `write_all` → `sync_all` → `set_permissions(target mode)`. Source comment claims "no window". No deterministic observation without a test hook. | self; needs Phase 1 test hook |
| `P0-ATOMIC-02` | Atomic rename breaks hard links | **Reproduced (red test); policy resolved** | `tests/p0_atomic_save.rs::atomic_save_updates_every_hard_link_to_the_file` FAILED: sibling link still read `old\n`, primary read `new\n`. Policy: **safe actionable refusal** when the target has `nlink > 1`; all links must remain unchanged. The current red test encodes the earlier "preserve every link" expectation and will be replaced with the refusal assertion in the atomic-save packet. | self; policy set |
| `P0-ATOMIC-03` | A dangling symlink is replaced by a regular file instead of being followed | **Reproduced** | `tests/p0_atomic_save.rs::atomic_save_follows_a_dangling_symlink_instead_of_replacing_it` FAILED: `symlink_metadata().file_type().is_symlink()` was false and the target was never created. `canonicalize` fails for a dangling link, so the link itself is renamed over. | self |
| `P0-ATOMIC-04` | Permission, directory-fsync and canonicalisation failures are silently ignored | **Unresolved (inspection)** | `let _ = fs::set_permissions(...)`; `sync_dir` ignores open/sync errors; `canonicalize` failure silently falls back to the link path. No injectable failure point; see verification method. | self |
| `P0-ATOMIC-05` | UTF-16 LE BOM + CRLF is corrupted by load/save | **Refuted / Locked** | `atomic_save_preserves_utf16le_bom_and_crlf` passed byte-for-byte. | self |
| `P0-ATOMIC-06` | Mixed CRLF/LF is written back mixed or with the wrong convention | **Refuted / Locked** | `atomic_save_normalises_mixed_line_endings_to_the_dominant_one` passed: mixed input rewritten as CRLF (dominant, `mixed_eol=true` on load). | self |
| `P0-ATOMIC-07` | Existing permissions are not preserved | **Refuted / Locked** | `atomic_save_preserves_existing_permissions` passed (0600 stays 0600) and the existing unit test agrees. | self |
| `P0-ATOMIC-08` | A failed save leaves `.vibe-tmp` files behind | **Refuted / Locked** | `a_failed_atomic_save_leaves_no_temp_file_behind` passed under an unwritable directory; original untouched. | self |

### Evidence classification (atomic save)

`P0-ATOMIC-01` (temp creation mode) and `P0-ATOMIC-04` (ignored chmod/dir-fsync/
canonicalisation errors) are **inspection-only**: no deterministic failure
injection point exists yet. `P0-ATOMIC-02` (hard links) and `P0-ATOMIC-03`
(dangling symlinks) are backed by currently failing regression tests.

All Unix-only locks and red tests (`save_preserves_existing_permissions`,
`a_failed_atomic_save_leaves_no_temp_file_behind`, hard links, symlinks) are
compiled under `#[cfg(unix)]` and were executed on **macOS 27.2.1 arm64 only**.
They have not been run on Linux or on a non-APFS filesystem; POSIX semantics are
expected to hold, but that is an inference, not evidence.

### Focused command evidence

```
# Phase 1 packet 1.1 (after implementation)
cargo test --test p0_save_as -- --test-threads=1
  14 passed; 0 failed

cargo test --test editing_core --test workflow --test watch -- --test-threads=1
  27 passed; 0 failed   (editing_core)
   8 passed; 0 failed   (watch)
  25 passed; 0 failed   (workflow)

cargo test --lib -- --test-threads=1
  327 passed; 1 failed (the known P0-REPLACE-01 red), 0 ignored
```

```
# Phase 1 packet 1.2a (after implementation)
cargo test --test p0_save_flows -- --test-threads=1
  12 passed; 0 failed

cargo test --test p0_save_as --test workflow --test watch --test recovery -- --test-threads=1
  14 passed; 0 failed   (p0_save_as)
  25 passed; 0 failed   (workflow)
   8 passed; 0 failed   (watch)
  10 passed; 0 failed   (recovery)

cargo test --lib -- --test-threads=1
  327 passed; 1 failed (the known P0-REPLACE-01 red), 0 ignored
```

```
# Phase 1 packet 1.2b (after implementation)
cargo test --test p0_save_flows --test p0_save_as -- --test-threads=1
  25 passed; 0 failed   (p0_save_flows)
  18 passed; 0 failed   (p0_save_as)

cargo test --test workflow --test watch --test recovery -- --test-threads=1
  25 passed; 0 failed   (workflow)
   8 passed; 0 failed   (watch)
  10 passed; 0 failed   (recovery)

cargo test --lib -- --test-threads=1
  327 passed; 1 failed (the known P0-REPLACE-01 red), 0 ignored
```

```
# Phase 1 packet 1.3 (after implementation)
cargo test --lib -- --test-threads=1
  333 passed; 0 failed; 0 ignored

cargo test --test workflow --test search_large --test features --test multi_cursor -- --test-threads=1
  25 passed; 0 failed   (workflow)
   7 passed; 0 failed   (search_large)
  24 passed; 0 failed   (features)
  19 passed; 0 failed   (multi_cursor)

cargo test --test p0_save_as --test p0_save_flows -- --test-threads=1
  18 passed; 0 failed   (p0_save_as smoke)
  25 passed; 0 failed   (p0_save_flows smoke)
```

```text
# Phase 0 historical results (before packet 1.1)
cargo test --test p0_save_as -- --test-threads=1
  1 passed; 2 failed
  FAILED save_as_over_an_existing_destination_requires_confirmation
  FAILED a_failed_save_as_keeps_the_original_path_and_file
  ok     save_as_carries_encoding_and_eol_to_the_new_path

cargo test --test p0_save_flows -- --test-threads=1
  0 passed; 2 failed
  FAILED save_all_does_not_write_a_clean_buffer_over_an_external_change
  FAILED save_all_and_quit_does_not_force_overwrite_external_changes

cargo test --test p0_atomic_save -- --test-threads=1
  4 passed; 2 failed
  FAILED atomic_save_updates_every_hard_link_to_the_file
  FAILED atomic_save_follows_a_dangling_symlink_instead_of_replacing_it
  ok     atomic_save_preserves_utf16le_bom_and_crlf
  ok     atomic_save_normalises_mixed_line_endings_to_the_dominant_one
  ok     atomic_save_preserves_existing_permissions
  ok     a_failed_atomic_save_leaves_no_temp_file_behind

cargo test --lib app::prompts::p0_regression::replace_all_does_not_edit_a_prefix_after_a_capped_full_rescan -- --exact
  0 passed; 1 failed
  left:  "z z z a a a a a a a"
  right: "a a a a a a a a a a"
```

`cargo fmt --all -- --check` and `cargo clippy --all-targets --all-features -- -D
warnings` both pass after the additions (clippy exit 0).

## Feature/domain matrix

Only P0 domains are populated. Everything else is **Pending audit**: the existing
suite may cover parts of it, but this phase did not review those tests or claim
their guarantees. Each row names the intended first verification method.

| Domain | P0 tasks | Current evidence | State |
|---|---|---|---|
| Startup / CLI | — | `tests/workflow.rs`, `src/main.rs` not audited | Pending audit |
| Core editing | — | `tests/editing_core.rs` not audited | Pending audit |
| Clipboard | — | `tests/clipboard.rs` not audited | Pending audit |
| Autopairs | — | `tests/autopair.rs` not audited | Pending audit |
| Multicursor | — | `tests/multi_cursor.rs` not audited | Pending audit |
| Search | `P0-REPLACE-01/02/03` | capped/complete boundary, persistent refusal, captures, multiline, multicursor, undo and refreshed search green; existing large-search suite green | P0 populated; 1.3 complete |
| Files / tabs | `P0-SAVEAS-01..10`, `P0-SAVEALL-01..03`, `P0-QUITALL-01..09` | Save As, Save All and Quit All flows green, including unnamed/conflict continuation | P0 populated; 1.1 + 1.2a/b complete |
| Encodings / EOL | `P0-ATOMIC-05/06` | UTF-16 LE BOM + CRLF, mixed CR+LF lock tests; existing unit tests | P0 populated |
| Recovery | — | `tests/recovery.rs` not audited | Pending audit |
| Splits / panes | — | `tests/split.rs` not audited | Pending audit |
| Diff | — | `tests/diff.rs` not audited | Pending audit |
| Bookmarks | — | `tests/bookmarks.rs` not audited | Pending audit |
| Folds | — | `tests/folding.rs` not audited | Pending audit |
| Navigation | — | `tests/scrolling.rs`, `tests/repeat.rs` not audited | Pending audit |
| UI / rendering | — | `tests/ui_render.rs`, `tests/ui_style.rs` not audited | Pending audit |
| Terminal lifecycle | — | `src/terminal.rs`; no focused regression in this phase | Pending audit |
| Configuration | — | `src/config.rs`; no focused regression in this phase | Pending audit |
| Performance | — | `benches/core_bench.rs`, `tests/search_large.rs` not audited | Pending audit |
| Documentation | — | `docs/architecture.md` claims reviewed only where P0 contradicted them | Pending audit |

## Unresolved issues and decisions needed

1. **Intentionally red tests.** Phase 0 ended with **seven** failing tests (the
   earlier "six" was a documentation error). Packet 1.1 fixed the two Save As
   reds, packet 1.2a fixed the two batch reds and packet 1.3 fixed Replace All;
   **two remain**: `P0-ATOMIC-02/03`. They must not be merged to a green
   branch until their packets land, or must be quarantined explicitly by the
   integrator. The full suite was not rerun after adding them.
2. **Replace All seam.** `replace_all_with` uses a private
   `replace_all_with_full_limit` seam so tests can inject a small budget; the
   confirming scan probes `full_limit + 1`, so exactly-at-cap proceeds and
   over-cap refuses with zero edits and a persistent error. Production's
   4,000,000 threshold is the same branch but was not run at real scale; the
   reduced-budget regressions are the evidence.
3. **Hard links — resolved policy.** Refuse safely and actionably when the
   destination has `nlink > 1`; do not rewrite in place and do not break the
   other links. All link contents stay unchanged. The existing red test still
   expects the old "preserve every link" behaviour and will be replaced by the
   refusal assertion in the atomic-save packet.
4. **Permission window (`P0-ATOMIC-01`).** Fix direction: create the temp file
   with `OpenOptionsExt::mode(target_mode)` in the same `open` call, then the
   post-write chmod is unnecessary. Verification method: after the change, a
   test can assert the temp creation mode via a small testable helper (or an
   injected observer); until then this is inspection-only.
5. **Ignored errors (`P0-ATOMIC-04`).** Verification method: propagate
   `set_permissions` and `sync_dir` errors into `Error::save`; add unit tests
   around a helper that performs the final metadata/rename steps with injectable
   failures. Ownership/ACL/xattr preservation remains out of scope unless the
   product promises it.
6. **External deletion.** `changed_on_disk` returns false when the file is
   missing, so saving recreates a deleted file without warning. Not reproduced
   as a P0 test; candidate for the Files/tabs audit.
7. **Save All messaging.** Partial stops now name the blocking buffer and never
   claim success, but the successful summary remains count-only (`Saved N
   buffer(s)`); per-buffer detail is still a later UX refinement.
8. **Save As residual risks.** Destination-change detection reuses the existing
   mtime+length machinery; a same-length rewrite within the filesystem's
   timestamp granularity could still evade it. A destination created after the
   pre-write existence check has a small TOCTOU window because `filesystem::save`
   (out of packet scope) overwrites by rename. Untitled Quit All and the ordinary
   Quit dialog's Save-all branch are now wired through Save As; normal
   `Ctrl+Q` with `confirm_unsaved=false` still follows its documented discard
   path. Save-time normalisation runs before the write, so a failed Save As can leave
   the buffer's trailing whitespace/final newline normalised while still dirty;
   the on-disk bytes are untouched.
9. **Batch continuation — 1.2b done.** Quit All and the ordinary Quit dialog's
   "Save all and quit" choice both resume by document id after each Save As,
   accepted conflict and explicit reload; multiple unnamed buffers and multiple
   conflicts are covered. Save All intentionally pauses after naming an unnamed
   buffer and asks for an explicit repeat. Cancelling Save As or a conflict clears
   the pending batch, so a later ordinary Save As cannot quit.
10. **GLM findings carried forward.** (a) The existing Save As write-failure test
    and the atomic permission/temp-cleanup tests use an unwritable directory, so
    they need root-safe failure injection before broad CI use. (b) A
    new-destination `expect-absent` precondition and stronger conflict identity
    (content/identity beyond mtime+length) remain owned by packet 1.4. (c) Save
    As inherits the dangling-symlink fix from `P0-ATOMIC-03`; it is not fixed in
    1.2.
11. **Multi-process recovery.** The recovery snapshot uses one fixed file per
    data directory. A failed/cancelled batch no longer reaches shutdown, so its
    own snapshot is retained (`P0-QUITALL-05`), but two processes sharing a data
    directory still cannot distinguish ownership. That needs Phase 2 design;
    this packet only guarantees no premature clear.
12. **Ordinary Quit with `confirm_unsaved=false`.** A normal `Ctrl+Q` may still
    discard without the prompt, as documented. Quit All does not: it always
    saves and never exits dirty.

## Recommended Phase 1 packets

Bounded, independently reviewable, each starting from the red tests:

1. **Save As transaction + confirmation — done in packet 1.1.** Resolve path
   and check the destination before mutating the document; overwrite confirm
   with Cancel default; recheck destination metadata on accept; rebind
   path/watch only after a successful write; untitled Save-and-close.
   Targets `P0-SAVEAS-01..09`.
2. **Save All / Quit All safety — 1.2a done.** Modified buffers only; no
   forced user-batch writes; stop at conflict/unnamed/I/O; Quit All exits only
   when clean and works with `confirm_unsaved` false. Targets
   `P0-SAVEALL-01/02`, `P0-QUITALL-01..05`.
2b. **Batch continuation — 1.2b done.** Chain unnamed buffers through the
   transactional Save As and resume Quit All after accepted conflicts and explicit
   reloads, keyed by document id. Save All pauses with an explicit repeat message.
3. **Replace All cap — done in packet 1.3.** Probe one past the budget; exactly
   at the cap proceeds, over the cap makes zero edits and keeps a persistent
   error. Targets `P0-REPLACE-01/02/03`.
4. **Atomic-save hardening.** Create temp with the target mode at open time;
   propagate chmod/dir-fsync errors; implement the resolved hard-link refusal
   policy (`nlink > 1` → actionable error, all links unchanged) and preserve
   dangling-symlink targets. Targets `P0-ATOMIC-01..04`.
5. **Matrix expansion.** Audit one domain at a time against the domain matrix,
   replacing "Pending audit" with task IDs and evidence.

## Files changed

Phase 0:

- `docs/validation.md` (new; this document)
- `tests/p0_save_as.rs` (new)
- `tests/p0_save_flows.rs` (new)
- `tests/p0_atomic_save.rs` (new)
- `src/app/prompts.rs` (test-only seam: private `replace_all_with_full_limit`
  plus a `#[cfg(test)]` regression module; no behavioural change)

Phase 1 packet 1.1 (Save As):

- `src/app/files.rs` — `save_to_path` is now transactional; shared
  `write_buffer_at`; destination metadata capture/recheck; same-file identity;
  `adopt_saved_path`; pending Save-and-close.
- `src/app/mod.rs` — `pending_close_after_save: Option<usize>` (document id).
- `src/app/prompts.rs` — Save As/Esc and overwrite-confirm/Esc clear the pending
  close; close-save routes untitled buffers to Save As.
- `src/ui/mod.rs` — `ConfirmAction::SaveAsOverwrite { id, path, expected }`.
- `tests/p0_save_as.rs` — expanded to 14 real-App tests covering prompt/default
  cancel, accept, late conflict, write failure, same/canonical path, directory,
  encoding, untitled save-close success/cancel/failure/existing destination.
- `tests/common/mod.rs` — `type_save_as_path` helper; `save_as` reuses it.

Phase 1 packet 1.2a (Save All / Quit All):

- `src/app/files.rs` — modified-only Save All with deterministic stop; shared
  partial-stop message; the batch save path no longer forces writes and stops at
  the first blocker; Quit All saves before exiting, independent of
  `confirm_unsaved`; conflict acceptance targets the captured document id.
- `src/ui/mod.rs` — `ConfirmAction::OverwriteExternal { id }` so a batch conflict
  writes/reloads the buffer that raised it, not whichever tab is active.
- `tests/p0_save_flows.rs` — 12 real-App tests covering clean external changes,
  dirty conflicts, deterministic stops, unnamed failures, later I/O failures,
  `confirm_unsaved` true/false, all-clean exit, conflict accept/cancel, and
  snapshot retention.
- `tests/workflow.rs` — the existing failed-quit test now expects the preserved
  `Error` level instead of a generic `Warn`.

Phase 1 packet 1.2b (batch continuation):

- `src/app/mod.rs` — narrow `BatchKind { SaveAll, QuitAll }` pending state; no
  event-loop queue.
- `src/app/files.rs` — unnamed buffers activate and open the real Save As;
  Quit All rescans modified document ids after each save/conflict/reload; Save
  All pauses with `repeat Save All`; every cancel/failure clears pending state;
  ordinary Save As clears any inherited batch.
- `src/app/prompts.rs` — Esc on a batch conflict cancels the pending Quit All.
- `tests/p0_save_flows.rs` — 25 real-App tests, adding Save All unnamed
  success/cancel, Quit All one/multiple unnamed success/cancel/failure, conflict
  accept → unnamed → success, conflict reload continuation, normal Ctrl+Q
  save-all chaining/cancel, Esc-then-close regression, Save All conflict-cancel
  state check, multiple-conflict continuation, and ordinary Save As after a
  cancelled Quit All. `tests/p0_save_as.rs` adds 4 named Save-and-close conflict
  tests (overwrite/cancel/reload/failure).

Phase 1 packet 1.3 (Replace All):

- `src/app/prompts.rs` — confirming rescan probes `full_limit + 1`; over-cap
  restores the pre-attempt `SearchState`, makes zero edits and opens a
  persistent dismissible error. `replace_all_with` returns whether it applied,
  so the replace bar is not restored over the refusal.
- `src/search.rs` — `SearchState` is cloneable for exact pre-attempt snapshot
  restore; no search algorithm change.
- `src/ui/mod.rs` / `src/app/files.rs` — minimal `ConfirmAction::Dismiss` for
  the persistent error dialog.
- `src/app/prompts.rs` tests — 6 regressions for over-cap refusal, exact-cap
  proceed, zero matches, captures/backrefs, multiline regex, extra carets, one
  undo and refreshed search.

No dependency was changed; no commit, tag, push or publish was performed.
`filesystem.rs`, atomic tests, recovery internals and site code were not
modified. Save As and Save All/Quit All behavior remain green in smoke tests.
