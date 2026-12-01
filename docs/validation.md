# Validation and task matrix

Living source of truth for the hardening phases. Every finding is traceable to a
task ID below; a task either has a regression test, a passing lock test, or an
explicit future verification method. Statuses describe **current evidence**, not
intent.

Last updated: 2026-12-01 (Phase 5 audit, Phase 6 documentation, Phase 7 release readiness).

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
| Phase 1 packet 1.3 focused gates | library 333/333 (6 Replace All regressions), `features` 24/24, `multi_cursor` 19/19, `search_large` 7/7, `workflow` 25/25 |
| Phase 1 packet 1.4a focused gates | `p0_atomic_save` 10/10, filesystem unit tests 22/22, `p0_save_as` 18/18; full suite 817 passed |
| Phase 1 packet 1.4b focused gates | `p0_atomic_save` 10/10, filesystem unit tests 34/34, `p0_save_as` 20/20, `p0_save_flows` 25/25, `workflow` 25/25, `watch` 8/8, `recovery` 10/10; full `cargo test --all-features` **831 passed, 1 ignored, 0 failed** |
| Phase 1 packet 1.4c focused gates | `p0_atomic_save` 13/13, filesystem unit tests 37/37, `p0_save_as` 20/20, full `cargo test --all-features` **837 passed, 1 ignored, 0 failed** |
| Phase 1 packet 1.5 focused gates | `external_conflict` 15/15, filesystem unit tests 39/39, `p0_save_flows` 25/25, `p0_save_as` 20/20, `workflow` 25/25; full `cargo test --all-features` **854 passed, 1 ignored, 0 failed** |
| Phase 2 packet 2.1a focused gates | `recovery_isolation` 28/28, legacy `recovery` 10/10, `recovery::*` unit tests 27/27 (v2 codecs/fs 17, legacy v1 7, App policy 3); packet-file rustfmt check clean; strict clippy `--all-targets --all-features -- -D warnings` clean |
| Phase 2 packets 2.1b/2.2/2.3 focused gates | `recovery` 25/25, `recovery_isolation` 28/28, `app::recovery` unit tests 7/7, `recovery::*` library tests 31/31, `p0_save_flows` 25/25, `p0_save_as` 20/20, `p0_atomic_save` 13/13, `external_conflict` 15/15, `workflow` 25/25, `features` 24/24; full `cargo test --all-features` **929 passed, 3 ignored, 0 failed**; `cargo fmt --all -- --check` exit 0; strict clippy `--all-targets --all-features -- -D warnings` clean |
| Phase 2.4 terminal gate | `terminal::tests` 10/10; `tests/terminal_lifecycle.rs` 4/4 (1 ignored child case); PTY cases cover watcher exit and event-loop bridge consumption | `cargo test --test terminal_lifecycle` |
| Phase 3.1 focused gate | `tests/loading.rs` 8/8 (independent opens all land once, duplicate joins the in-flight load, one failure does not abort a valid open, session cursor restored on arrival) |
| Phase 3.3 focused gate | `syntax::tests` 14/14 (deletion re-lexes later multiline state, truncation drops later states, extending a construct invalidates later lines, cold jump lexes ≤2049 lines, invalidation before the window reanchors) |
| Phase 3.4 focused gate | `tests/diff.rs` 24/24 (mutating command refused with a visible message, external change flagged instead of reloaded, row list and text stay in step) |
| Phase 3.5 focused gate | `tests/palette.rs` 18/18 (indexing placeholder, recents first and deduplicated, `files.find_root` honoured, cap reported); `fuzzy::tests` 9/9 (top-k selection, zero and oversized limits) |
| Phase 3 overall gate | `cargo test --all-features` **943 passed, 2 ignored, 0 failed**; `cargo fmt --all -- --check` exit 0; strict clippy `--all-targets --all-features -- -D warnings` clean. Review state: self-review plus targeted regressions; independent GLM review of Phase 3 is **outstanding** (provider usage limit) |
| Phase 4 focused gate | `tests/phase4.rs` 18/18 (section-level config recovery, unknown section/key/field warnings, value warnings, undo cap honoured and default unchanged, error outlives the timeout while info does not, message centre list/clear, palette blocked row + refusal message, bookmark toggle from the palette, Super+C is not text, tab strip keeps the active tab with `…N`, cell-width truncation, startup cursor); `tests/cli.rs` 10/10 (`--`, `+LINE[:COL]`, `--line`/`--column` defaults, malformed jump refused, stdin refused, unknown option names the way out, style spellings); `theme::tests` 7/7 including measured WCAG ratios for the contrast theme |
| Phase 4 overall gate | `cargo test --all-features` **973 passed, 2 ignored, 0 failed**; fmt clean; strict clippy clean. Not done in this phase and documented as limits: stdin input, read-only mode, `--diff`, automatic diff recomputation, `.gitignore` filtering |
| Phase 5 domain audit | 19 domains read against the documented promise; `cargo test --all-features` **1011 passed, 3 ignored, 0 failed**. Gaps named rather than papered over: the OS pasteboard is never exercised, UTF-16BE has no direct save test, and only `vibe-contrast` has asserted contrast ratios |
| Phase 6 documentation gate | `tests/docs.rs` 6/6: one version across README, `docs/index.html` and `Cargo.toml`; `docs/commands.md` agrees with the registry on count and ids; every internal anchor in both HTML pages resolves; every README link exists. Published site checked: returns 200 and shows 0.15.0, i.e. it lags `main` by design — nothing was deployed |
| Phase 7 release readiness | MSRV checked in CI from `Cargo.toml` (1.91, verified locally with `cargo +1.91 check`); `cargo audit` on change and weekly; Windows build+test advisory; `scripts/measure.sh` reproducible startup (32.5 ms median, 25 runs; the script now resolves the real target directory instead of assuming `./target`); crate metadata complete; release checklist and changelog written. Nothing pushed, tagged or published |
| Phase 1 overall gate | **Passed GLM independent review**: no known silent overwrite, force-write conflict, partial replacement or failed-save corruption in reviewed paths. macOS runtime evidence; Windows/non-Unix identity and replacement limits remain explicitly unverified until Phase 7 |

## Phase checklist

| Phase | Packet | Owner | State | Evidence | Review |
|---|---|---|---|---|---|
| 0 | Baseline + P0 reproduction + matrix | Phase 0 subagent | Complete; GLM gate passed | this document; focused runs below | independently verified by GLM |
| 1.1 | Transactional, conflict-safe Save As + untitled save-close | DeepSeek | Complete | `P0-SAVEAS-01..10`; focused and full-suite gates green | **GLM passed**; destination race closed in 1.4b/1.5 |
| 1.2a | Save All / Quit All: modified-only, non-forced, cannot exit dirty | DeepSeek | Complete | `P0-SAVEALL-01/02`, `P0-QUITALL-01/03/04/05`; focused and full-suite gates green | **GLM passed** after routing fixes in 1.2b |
| 1.2b | Unnamed Save As and conflict continuation in batch flows | DeepSeek | Complete | `P0-SAVEALL-03`, `P0-QUITALL-06..09`; 25 batch tests green | **GLM passed**; stale quit intent and routing findings resolved |
| 1.3 | Replace All capped-rescan behaviour | DeepSeek | Complete | `P0-REPLACE-01/02/03`; focused and full-suite gates green | **GLM passed** |
| 1.4a | Atomic-save primitive hardening | DeepSeek | Complete | `P0-ATOMIC-01..04/08..10`; failure-injection and full-suite gates green | **GLM passed** after long-name and cleanup fixes |
| 1.4b | Save As no-clobber publication + confirmed identity | DeepSeek | Complete | `P0-ATOMIC-11..15`; race and failure-injection gates green | **GLM passed** after published-state diagnostics fix |
| 1.4c | Ownership/ACL/xattr policy + Windows semantic checks | DeepSeek | Complete on macOS | `P0-ATOMIC-16/17/18`; metadata and unsafe-wrapper review green | **GLM passed**; Linux/Windows runtime remains Phase 7 |
| 1.5 | External deletion/change compare, reload and save choices | DeepSeek + Kimi integration | Complete on macOS | `P0-EXTERNAL-01..06`; 15 focused tests and 854-test suite green | **GLM passed overall Phase 1** after single-capture and compare-baseline fixes |
| 2.1a | Versioned per-process recovery storage, App policy unchanged | DeepSeek | Complete on macOS (storage only) | `tests/recovery_isolation.rs` 28/28; legacy `tests/recovery.rs` 10/10; format/fs unit tests 27/27; consume identity/refusal tests; isolated child-process orphan test; fmt and strict clippy clean | **GLM passed storage gate** |
| 2.1b/2.2/2.3 | App v2 recovery integration, bounded latest-wins worker, orphan adoption, format-preserving restore, safe shutdown | DeepSeek | Complete on macOS | `tests/recovery.rs` 25/25 (crash/clean, external/missing conflict, UTF-16LE/BE+BOM+CRLF, >8 MiB, two Apps, newest-first orphan conflicts with older retained, identical duplicate dedupe, forced shutdown inside debounce, orphan publish-before-consume, repeated adoption, closed/saved removal, dirty shutdown, real child crash); `app::recovery` 7/7 (aborted shutdown queues latest text, disconnected worker visible, retry/fingerprint/latest-wins); isolation 28/28; save/conflict/workflow/features focused suites green; full suite 928 passed/0 failed; fmt and strict clippy clean | **GLM passed core integration gate** after final-state queueing, newest-first adoption and worker-error fixes |
| 2.4 | Staged transactional terminal setup, exactly-once restoration, signal watcher, event-loop signal bridge | DeepSeek | Complete on macOS (Unix) | `src/terminal.rs` unit tests 10/10 (per-stage rollback, rejected enhancement is degradation, pop-once, panic-claim/guard-once, first-signal-wins); `tests/terminal_lifecycle.rs` 4/4 PTY child tests (SIGINT/TERM/HUP/QUIT each restore once with `128+signal`; watcher and event-loop bridge paths; explicit/Drop restore once; panic hook once); full suite 929 passed/3 ignored/0 failed; fmt and strict clippy clean | Self-review only: independent GLM review unavailable (provider usage limit); bridge and watcher have dedicated PTY regressions |
| 3.1 | Per-request identity for independent async opens, dedupe, session cursor on arrival | DeepSeek | Complete | `tests/loading.rs` 8/8; `App::open_path` returns the request id, `pending_opens`/`pending_open_cursor` keyed by it | Self-review; GLM Phase 3 gate outstanding |
| 3.2 | Bounded loader pool (4 workers) for async opens; synchronous save documented as a measured limit | DeepSeek | Complete (loads bounded) | `src/app/files.rs::load_queue` — one process-wide pool, queue may be long but only 4 reads run at once; a failed thread spawn degrades to inline loads with a warning | Self-review; save/reload remain on the input thread and are documented in `docs/architecture.md` |
| 3.3 | Syntax state cache correctness and bounded cold path | DeepSeek | Complete | `syntax::tests` 14/14; `MAX_COLD_CATCHUP` 2 048-line window instead of whole-file lexing on a cold jump | Self-review; approximate highlighting above a cold window is documented |
| 3.4 | Read-only comparison: refuse mutating commands, flag external changes, no silent reload | DeepSeek | Complete | `Command::allowed_in_diff` allowlist, palette Open/Compare blocked, `watch.rs` flags instead of reloading; `tests/diff.rs` 24/24 | Self-review; automatic recomputation was chosen over blocking only, see architecture |
| 3.5 | Bounded file finder, visible indexing/limit state, `files.find_root`, top-k ranking, `.gitignore` | DeepSeek | Complete | `tests/palette.rs` 18/18; `tests/phase4.rs` 21/21 including nested `.gitignore`, negation and the off switch; `fuzzy::tests` 9/9; `FileSettings::find_files` (default 50 000, clamped 1..=1 000 000) | Self-review; the `ignore` crate is a new dependency, recorded in architecture.md |
| 4.1 | Persistent errors, message timeout, keyboard message centre, contextual palette rows | DeepSeek | Complete | `tests/phase4.rs`: error survives a zero timeout while info expires, history keeps old messages out of the toast stack, the centre lists level+age and clears with `c`, palette rows say "close the comparison first (Esc)" and selecting one refuses instead of editing | Self-review |
| 4.2 | Config diagnostics, undo caps, ANSI colour names, contrast theme | DeepSeek | Complete | `Config::from_toml` recovers per section; unknown sections/keys/fields, bad theme/clipboard/chord/command/colour all warn; `--print-config`/`--list-keys` print warnings to stderr and exit 2; `max_undo_entries`/`max_undo_mb` applied through `App::adopt` and `blank_document`; 16 ANSI names parse; `vibe-contrast` passes measured WCAG ratios | Self-review |
| 4.3 | CLI `--`, `+LINE[:COL]`, `--line`/`--column`, `--diff`, exit codes, warnings | DeepSeek | Complete for the implemented grammar | `src/cli.rs` (extracted from `main.rs` so it is testable); `tests/cli.rs` 11/11; `tests/diff.rs` covers the wiring `--diff` uses | stdin and read-only mode deliberately not added — no complete workflow behind them, and `docs/manual.html` says so |
| 4.4 | Super/Cmd exclusion, bookmark command, terminal-safe fallbacks | DeepSeek | Complete | Super/Hyper/Meta character events are not text (`tests/phase4.rs`); `view.toggleBookmark` reachable from the palette with no default chord; existing Ctrl+K fallback and Ctrl+C copy behaviour unchanged | Self-review |
| 4.5 | Active tab visible on overflow, display-cell chrome, mixed CR+LF | DeepSeek | Complete | `tab_window` windows around the active tab with `…N` on both sides; `fit` and tab widths measure cells; mixed CR+LF warning was already in `install` | Self-review; contrast work covers the "reasonable target" item with measured pairs |
| 3.2b | Asynchronous save of large buffers: worker, epoch-guarded dirty state, refusal while in flight, precondition enforced at write time; Save All and Quit All resumable across worker writes | DeepSeek | Complete on macOS | `tests/async_save.rs` 11/11 (editor stays responsive and the file holds the pre-save text; snapshot not the later text is written; clean on completion; small saves stay synchronous; injected worker failure reports and keeps dirty; destination changed during the write survives; close/quit/Save As refused with a message; second save refused; status bar shows `saving…`). Measured: 64 MiB buffer, `Ctrl+S` returns in 0.12 ms, write completes in 104 ms (synchronous path: 100 ms blocked) | Self-review; the recovery-record interaction is source-reviewed, not record-level tested |
| 5 | Domain audit of every feature area | DeepSeek | Complete (documentation-level audit) | matrix rows above name the file, the test count and the specific guarantees; three gaps recorded (OS pasteboard, UTF-16BE save, dark/light contrast) | Self-review; no independent review of the audit itself |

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
| `P0-ATOMIC-01` | Temp file is created with umask permissions and chmodded only after write+fsync, so a private target is briefly exposed | **Fixed / Locked** | Temp is opened with `OpenOptionsExt::mode`: 0600 for a new file, at most the target's mode for an existing file. A deterministic `after_open` observer proves the initial mode has no bits outside the target (0640) and the new-file temp has no group/other bits; checked chmod restores the exact target mode. | self |
| `P0-ATOMIC-02` | Atomic rename breaks hard links | **Fixed / Locked** | `atomic_save_refuses_a_hard_linked_target_without_touching_any_link` passes: `nlink > 1` is detected on the resolved target before temp creation, the error names the link count and remedy, and both link sentinels keep `old\n`. | self |
| `P0-ATOMIC-03` | A dangling symlink is replaced by a regular file instead of being followed | **Fixed / Locked** | Manual final-link resolution follows absolute and relative dangling links, creates the resolved target transactionally and leaves the link in place. Relative-target and valid-link locks pass; symlink cycles fail with an actionable error and no link replacement. | self |
| `P0-ATOMIC-04` | Permission, directory-fsync and canonicalisation failures are silently ignored | **Fixed / Locked** | The save path now propagates open, write, flush, chmod, file-sync, rename and directory-sync errors. Symlink resolution errors are returned instead of falling back to the link. Per-call `SaveOps` injection fails each stage deterministically; pre-rename failures clean the temp and leave the original, while post-rename dir-sync failure is reported as durability-uncertain with the new bytes visible. | self |
| `P0-ATOMIC-05` | UTF-16 LE BOM + CRLF is corrupted by load/save | **Refuted / Locked** | `atomic_save_preserves_utf16le_bom_and_crlf` passed byte-for-byte. | self |
| `P0-ATOMIC-06` | Mixed CRLF/LF is written back mixed or with the wrong convention | **Refuted / Locked** | `atomic_save_normalises_mixed_line_endings_to_the_dominant_one` passed: mixed input rewritten as CRLF (dominant, `mixed_eol=true` on load). | self |
| `P0-ATOMIC-07` | Existing permissions are not preserved | **Refuted / Locked** | `atomic_save_preserves_existing_permissions` passed (0600 stays 0600) and the existing unit test agrees. | self |
| `P0-ATOMIC-08` | A failed save leaves `.vibe-tmp` files behind | **Fixed / Locked** | Injecting failure at open/write/flush/chmod/file-sync/rename cleans the temp and leaves the original sentinel; the success path also leaves no temp. Directory-sync failure occurs after rename, so the cleanup hook is asserted **not** to run against the stale temp path and the new target is visible. | self |
| `P0-ATOMIC-09` | Failure stages cannot be exercised deterministically without root/permissions | **Fixed / Locked** | Production-identical `save_with_ops` with a per-call `SaveOps` implementation drives open, write, flush, chmod, file-sync, rename, dir-sync and hard-link failures without root, sleeps, global hooks or permission assumptions. The app path exposes a one-shot `inject_save_failure` seam; confirmed overwrite fails at `Write`, new publication at `HardLink`. The two workflow `0500` fixtures now use the same seam. |
| `P0-ATOMIC-10` | Legal long target names or absolute dangling links break the primitive | **Fixed / Locked** | Temp names no longer embed the target stem (`<dir>/.vibe-tmp-<pid>-<nanos>-<counter>`), so a 254-byte legal filename saves. Absolute dangling symlink coverage proves the link survives, the resolved target is written, and no temp remains in either directory. |
| `P0-ATOMIC-11` | New Save As rewrites a destination created after the initial check | **Fixed / Locked** | `save_new` writes/fsyncs the sibling temp, then publishes with `hard_link(temp,target)`: a competitor wins with `AlreadyExists`, keeps its exact bytes, and the temp is removed. Destination-appeared-before-link and unsupported-hard-link tests pass. |
| `P0-ATOMIC-12` | Confirmed overwrite misses same-length/inode-recreated destinations | **Fixed / Locked** | `DestinationSnapshot` carries mtime+len and Unix dev/ino/ctime/ctime_nsec. It is captured at confirmation and rechecked at the app accept and again via `SaveOps` immediately before rename; same-length inode replacement and mutation-after-file-sync fail without overwriting. |
| `P0-ATOMIC-13` | Concurrent linking between initial and final replacement | **Fixed / Mitigated** | Hard-link count is checked before temp creation and again immediately before rename. Forced final `nlink=2` refuses safely. The final check→rename window remains non-atomic and is documented, not claimed eliminated. |
| `P0-ATOMIC-14` | Workflow save-failure tests still depend on root/permissions | **Fixed / Locked** | Both `tests/workflow.rs` failures now use the one-shot app injection at `Write`; no `0500` permission setup remains in the changed save tests. |
| `P0-ATOMIC-15` | A published new destination is reported without explaining incomplete finalization/temp cleanup | **Fixed / Locked** | Dedicated tests fail first and second temp removal and dir-sync after publication. Errors say the destination **WAS published**, that finalization did not complete, whether the retry removed the temp, and (when stale) the exact temp path plus "remove it before retrying"; the destination has the new bytes and the buffer is not marked clean. |
| `P0-ATOMIC-16` | Atomic replacement drops owner/group/ACL/xattrs | **Fixed / Tested on macOS; Linux runtime unverified** | Existing targets preserve same-owner/group (fchown), all listed xattrs (safe rustix list/get/set, including a >4 KiB value), and macOS ACLs (narrow fcopyfile ACL wrapper). Ordering is chown → xattrs → ACL → final chmod → file sync → publication. Metadata read/copy/chown failures fail the save, clean the temp and keep the original. |
| `P0-ATOMIC-17` | New direct dependency or unsafe wrapper is unnecessary/unjustified | **Accepted / narrow** | `rustix 1.1.5` was already transitive; it becomes a direct dependency with only `fs`+`std`, adding no packages or version change. Exactly one new 1.4c unsafe block exists: macOS `fcopyfile(COPYFILE_ACL)` with manually paired `copyfile_state_alloc`/`copyfile_state_free` and SAFETY comments. The doc-hidden `SaveFailureStage` is `#[non_exhaustive]`. |
| `P0-ATOMIC-18` | Windows replacement semantics unstated/unvalidated | **Documented; runtime unverified (Phase 7)** | `tests` contain `cfg(windows)` source-level checks for replace-existing and hard-link new publication/safe-unsupported error. Docs cite current stable `std::fs::rename` replace behavior. No Windows runtime is claimed on this macOS host. |
| `P0-EXTERNAL-01` | Deleted files are silently recreated; appeared files at new paths are overwritten | **Fixed / Locked** | `changed_on_disk` now treats baseline→missing and no-baseline→appeared as changes; missing→missing is unchanged. Unit and real-App deletion/appearance tests pass. |
| `P0-EXTERNAL-02` | Conflict menu cannot inspect the disk without reloading; temp comparison buffers leak | **Fixed / Locked** | Menu is Overwrite/Reload/Compare/Cancel (Cancel default). Compare uses a read-only decoded point-in-time snapshot, labels both sides, and supports missing disk. Snapshot buffer cleanup and close-diff behavior are asserted; original dirty buffer/pending quit remain intact. |
| `P0-EXTERNAL-03` | Explicit Overwrite can clobber a second change or a reappeared file | **Fixed / Locked** | `OverwriteExternal` captures `Option<DestinationSnapshot>` at prompt and saves with `Snapshot` or `Absent`, rechecking before publication. Late same-file change and deleted-file reappearance tests abort with original/competitor bytes intact. |
| `P0-EXTERNAL-04` | Normal save/close/quit routes bypass deletion safety or Reload discards the last copy | **Fixed / Locked** | Normal Save and Save All/Quit All use the same conflict route; missing-file Reload errors and keeps text/dirty. Deleted dirty Cancel/reload/overwrite and named save-and-close Compare tests pass. |
| `P0-EXTERNAL-05` | Ordinary save reads the destination twice or uses `Replace`, so a post-check create/change is clobbered | **Fixed / Locked** | `write_buffer` captures `Option<DestinationSnapshot>` once and uses it for the conflict decision, dialog identity and precondition. Baseline absent always chooses `Absent`, even with warnings disabled; baseline present chooses `Snapshot(captured)`. Two injected post-check tests preserve text/dirty and sentinels with `warn_external_change=false`. |
| `P0-EXTERNAL-06` | The Compare snapshot has a path but no disk baseline and could be saved through a misleading no-baseline dialog | **Fixed / Locked** | The snapshot now carries `set_disk_meta(loaded.mtime, Some(loaded.len))`. A real-App test focuses it, writes newer disk bytes, proves the loaded baseline, and shows Ctrl+S conflicts while preserving the newer file; comparison buffers still clean up. |

### Metadata policy matrix

| Metadata | Behavior | Evidence |
|---|---|---|
| Unix mode | Preserved; new file 0600 | macOS tests; existing mode/initial-mode locks |
| Owner/group (same user/group) | Preserved with safe `fchown` before ACL/xattrs and final chmod | macOS test asserts uid/gid before/after |
| Owner/group (different owner or not permitted) | **Preserve-or-refuse**: fchown EPERM/EACCES fails the save, cleans the temp and leaves the original intact. A writable shared-group file owned by another account is intentionally not saved. | Not runtime-tested without root; code path is unconditional and commented |
| User xattrs | Listed/read/set with safe rustix APIs; unreadable/uncopyable xattrs fail the save | macOS round trip including 5000-byte value; injected read/copy failure cleanup |
| macOS ACL | Copied with `fcopyfile(COPYFILE_ACL)` after chown; failure cleans temp | Real `chmod +a` round-trip test; independently rerun by director and passed |
| Linux POSIX ACL/privileged xattrs | `security.*`, `system.posix_acl_access`, and every other listed xattr are copied when permitted. EPERM/EACCES or any read/write failure is **refused**, not skipped; test source is `cfg(target_os="linux")` | Source + CI-ready; **not executed on this macOS host** |
| No-new-user-xattr / preexisting user xattr | Preexisting `user.*` survives; saving adds no new `user.*` | macOS test independent of provenance/version stamping; Linux zero-xattr test is `cfg(target_os="linux")` and not run here |
| Windows metadata | **No guarantee**; replacement behavior is source/CI-ready only | Compile/runtime remains Phase 7 |
| Root-owned/foreign-owner target | Expected fchown refusal with cleanup | Not runtime-tested without root; no permission-based test added |
| New file in a directory with a default ACL | Mode is 0600; inherited ACL behavior is platform-dependent and not overridden | Untested; new-file mode lock only |
| Temp-inherited xattrs not present on target | Target xattrs are copied; extra inherited temp xattrs are not explicitly stripped | Untested/known platform nuance; no silent claim of exact xattr equality |

The preserve-or-refuse policy is intentional: losing an ACL, security label or
foreign owner is worse than refusing a save. A writable shared-group file whose
ownership cannot be preserved therefore fails with the original intact. This is
an availability tradeoff, explicitly not silent metadata loss.

### Evidence classification (atomic save)

All four original atomic findings now have deterministic evidence:
`P0-ATOMIC-01` uses a per-call `after_open` observer to inspect the temp's real
mode; `P0-ATOMIC-04/09` use a production-identical `save_with_ops` helper whose
`SaveOps` implementation fails one named stage at a time. No global hooks,
permissions, root or sleeps are involved.

Failure-stage semantics:

| Stage | Result |
|---|---|
| open / write / flush / chmod / file-sync / rename | Error propagated, own temp removed, original target unchanged |
| directory sync **after rename** | Error propagated, temp is gone and the **new bytes remain visible**; durability is uncertain because the rename may not survive a crash. It is not rolled back and must not be described as “original bytes preserved”. The app layer sees a failed save and keeps the buffer dirty. |
| hard-linked target | Refusal before temp creation; every link unchanged |
| new publication: temp unlink fails twice | Destination is published with new bytes; no retry remains; error names the exact stale temp and says to remove it before retrying |
| new publication: temp unlink fails, retry succeeds | Destination is published; error explains the first failure and that the retry removed the temp (no temp remains) |
| new publication: directory sync after unlink fails | Destination is published, temp is gone, durability is uncertain; error distinguishes this from a preserved original |
| symlink cycle / unresolved parent | Error before temp creation; links unchanged |

Unix-only tests (`save_preserves_existing_permissions`, hard links, symlinks,
mode observer, stage injection, macOS xattr/ACL) were run on **macOS 27.2.1
arm64 only**. Linux xattr/ACL tests are `cfg(target_os="linux")` and were not
executed here. Windows source-level tests were not executed; runtime validation
is Phase 7. See the metadata policy matrix for exact tested/refused/unverified
cases.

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

```
# Phase 1 packet 1.4a (after implementation)
cargo test --test p0_atomic_save -- --test-threads=1
  10 passed; 0 failed

cargo test --lib filesystem::tests -- --test-threads=1
  22 passed; 0 failed

cargo test --lib -- --test-threads=1
  342 passed; 0 failed; 0 ignored

cargo test --test p0_save_as --test p0_save_flows --test workflow --test watch --test recovery -- --test-threads=1
  18 passed; 0 failed   (p0_save_as)
  25 passed; 0 failed   (p0_save_flows)
  25 passed; 0 failed   (workflow)
   8 passed; 0 failed   (watch)
  10 passed; 0 failed   (recovery)

cargo test --all-features
  817 passed; 1 ignored; 0 failed
```

```
# Phase 1 packet 1.4b (after implementation)
cargo test --test p0_atomic_save --test p0_save_as -- --test-threads=1
  10 passed; 0 failed   (p0_atomic_save)
  20 passed; 0 failed   (p0_save_as)

cargo test --lib filesystem::tests -- --test-threads=1
  34 passed; 0 failed

cargo test --lib -- --test-threads=1
  354 passed; 0 failed; 0 ignored

cargo test --test p0_save_flows --test workflow --test watch --test recovery -- --test-threads=1
  25 passed; 0 failed   (p0_save_flows)
  25 passed; 0 failed   (workflow)
   8 passed; 0 failed   (watch)
  10 passed; 0 failed   (recovery)

cargo test --all-features
  831 passed; 1 ignored; 0 failed
```

```
# Phase 1 packet 1.4c (after implementation)
cargo test --test p0_atomic_save --test p0_save_as -- --test-threads=1
  13 passed; 0 failed   (p0_atomic_save)
  20 passed; 0 failed   (p0_save_as)

cargo test --lib filesystem::tests -- --test-threads=1
  37 passed; 0 failed

cargo test --lib -- --test-threads=1
  357 passed; 0 failed; 0 ignored

cargo test --test workflow --test watch --test recovery -- --test-threads=1
  25 passed; 0 failed   (workflow)
   8 passed; 0 failed   (watch)
  10 passed; 0 failed   (recovery)

cargo test --all-features
  837 passed; 1 ignored; 0 failed
```

```
# Phase 1 packet 1.5 (after implementation)
cargo test --test external_conflict -- --test-threads=1
  15 passed; 0 failed

cargo test --lib filesystem::tests -- --test-threads=1
  39 passed; 0 failed

cargo test --lib -- --test-threads=1
  359 passed; 0 failed; 0 ignored

cargo test --test p0_save_flows --test p0_save_as --test workflow -- --test-threads=1
  25 passed; 0 failed   (p0_save_flows)
  20 passed; 0 failed   (p0_save_as)
  25 passed; 0 failed   (workflow)

cargo test --all-features
  854 passed; 1 ignored; 0 failed
```

```text
# Phase 0 historical results (before packet 1.1)
# Test names below are the historical ones; hard-link/dangling-symlink tests
# were renamed and the root/permission cleanup test was replaced by stage injection.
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
  FAILED atomic_save_follows_a_dangling_symlink_and_preserves_the_link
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

**Audit method.** Every row below was audited by reading the named test files
against the behaviour the manual and the help screen promise, and by running
them. The evidence column gives the file, the number of tests in it, and the
specific guarantees that the test names and bodies actually assert. Where a
promise is not covered, the row says so under **Gaps** rather than claiming it.

Statuses: **Audited** = the tests were read and match the documented behaviour;
**Audited, gap** = covered except for the named case; **Not covered** = no test
exists and the behaviour is not claimed.

| Domain | Documented promise | Evidence | Status | Gaps |
|---|---|---|---|---|
| Startup / CLI | `vibe [opts] [file…]`, `--`, `+LINE[:COL]`, `--line`, `--column`, config/keys/report/smoke flags | `tests/cli.rs` 10 (grammar, `--`, jumps, malformed jump refused, stdin refused, option-lookalike message, style spellings); `tests/workflow.rs` 25 (open missing path, directory reported, reopen focuses, buffers switch); `src/main.rs` smoke path in CI | Audited | `--smoke` is exercised by CI only; no test asserts its exit status in-process |
| Core editing | typing, Enter/auto-indent, backspace/delete, undo/redo, selection, word motion, Tab, line transforms | `tests/editing_core.rs` 27 (each of the above, CRLF round trip, dirty flag through undo/save, comment toggle per language); `tests/indent.rs` 19; `tests/line_commands.rs` 11 (each line command at two carets, adjacent carets merged, one undo step, caret columns kept, boundary refusal, single-caret behaviour unchanged) | Audited | — |
| Clipboard | system → OSC 52 fallback → internal, with a message saying which | `tests/clipboard.rs` 7 + 1 opt-in (OSC 52 sequence, refusal message when it cannot leave, terminal mode message, cut copies a bare line, setting chooses the channel; the ignored test writes and reads the real pasteboard) | Audited | The pasteboard test is `#[ignore]`d so a test run never overwrites the user's clipboard; it passes when run deliberately (verified 2026-12-01) |
| Autopairs | openers pair, closers step over, backspace removes a pair, Enter opens a block, quotes only where a string can start | `tests/autopair.rs` 31 (incl. `don't`, lifetimes, selection surround, one undo step, per-caret pairs, toggle) | Audited | — |
| Multicursor | stack, add-at-occurrence, Alt+click, typing/Enter/copy reach every caret, one undo | `tests/multi_cursor.rs` 19 (plus per-caret autopair and fold interaction in their own suites) | Audited | Deleting across carets is covered; line commands are not (see Core editing) |
| Search | incremental, case/word/regex, replace with captures, Replace All complete-or-nothing, capped live scan | `tests/features.rs` 24 (backreferences incl. case-insensitive, whole word, regex replace); `tests/workflow.rs` 25 (find seeding, undo); `tests/search_large.rs` 7 (live cap, commit finds all, wrap, Replace All past the cap); library `search::tests` | Audited | Regex on a very large file is not incremental — documented |
| Files / tabs | atomic saves, Save As transaction, Save All/Quit All, external changes, tabs | `tests/p0_atomic_save.rs` 14, `p0_save_as.rs` 20, `p0_save_flows.rs` 25, `external_conflict.rs` 15, `workflow.rs` 25, `features.rs` 24 | Audited | Root/owner-dependent paths are not runtime-tested (see item 3 and 8) |
| Encodings / EOL | UTF-8/UTF-16 with BOM, LF/CRLF/CR preserved, mixed warned, binary refused | `p0_atomic_save` 14 (UTF-16LE and UTF-16BE BOM + CRLF round trip, mixed EOL normalisation), `features.rs` (UTF-16 round trip, CR file, binary refused), `filesystem` unit tests | Audited | — |
| Recovery | per-process sessions, orphan adoption, format-preserving restore, safe shutdown, opt-in recovery centre | `tests/recovery.rs` 28 (adds: the centre lists before restoring, postponing leaves the session on disk, only marked records are restored), `recovery_isolation.rs` 28, `app::recovery` 7, `terminal_lifecycle.rs` 5 | Audited | Non-Unix session creation returns `Unsupported`; the Windows path is source-reviewed only |
| Splits / panes | two panes over one document, independent scroll, focus, mouse | `tests/split.rs` 29 (layout, focus wrap, click mapping, wheel, narrow-window refusal, prompt keeps keyboard) | Audited | — |
| Diff | read-only comparison, `]`/`[` navigation, external change flagged | `tests/diff.rs` 24 (refusal message, no silent reload, missing disk, cleanup) | Audited | Very large comparison buffers are read synchronously — documented |
| Bookmarks | gutter click, caption editing, panel across buffers, undo, no dirty flag | `tests/bookmarks.rs` 17 (phantom rows, scroll, undo steps, panel navigation) | Audited | Keyboard-only toggle added in 4.4 (`tests/phase4.rs`) |
| Folds | fold block/selection/all, arrows step over, click toggles, survives edits, never dirty | `tests/folding.rs` 24 (undo/redo, header deletion, wrap, jump opens, search opens, stacked cursor) | Audited | — |
| Navigation | scrolling, detached view, wheel, repeat slot, safe prefix layer | `tests/scrolling.rs` 11, `repeat.rs` 10, `safe_prefix.rs` 12, `hints.rs` 14, `mouse.rs` 10 | Audited | — |
| UI / rendering | topbar, status bar, gutters, overlays, wrap, themes, tiny terminals | `tests/ui_render.rs` 17, `ui_style.rs` 10, `word_wrap.rs` 13, `indent_guides.rs` 9, `keyreport.rs` 19, `phase4.rs` 21 (messages, tabs, cell widths, gitignore); `theme::tests` 8 with measured AA ratios for all three themes | Audited | — |
| Terminal lifecycle | staged setup, exactly-once restore, signal handling, keyboard protocol | `terminal_lifecycle.rs` 5 PTY tests (SIGINT/TERM/HUP/QUIT, bridge, panic hook), `terminal::tests` 10 | Audited | One child case is `#[ignore]`d; real terminals beyond the PTY are not exercised |
| Configuration | defaults, partial files, section-level recovery, diagnostics, limits wired | `config::tests` 9, `tests/phase4.rs` 18 (section recovery, unknown keys, value warnings, undo caps, timeout), `tests/docs.rs` 6 | Audited | `--print-config` exit code is asserted through `Config` and `cli`, not by running the binary |
| Performance | bounded async loads, bounded finder, bounded lexing, measured hot paths | `tests/loading.rs` 8, `search_large.rs` 7, `palette.rs` 18, `benches/core_bench.rs`, `scripts/measure.sh` | Audited, gap | The 2 GB case advertised earlier was never reproducible and has been removed from every page; no benchmark covers saves (they are synchronous by design) |
| Documentation | manual, README, command table, anchors, versions | `tests/docs.rs` 6 (version everywhere, command table vs registry, anchors, README links) | Audited | Prose accuracy is a human judgement; the test only catches drift that can be computed |

## Unresolved issues and decisions needed

1. **Intentionally red tests.** Phase 0 ended with seven failing tests; packets
   1.1, 1.2a, 1.3, 1.4a, 1.4b and 1.4c fixed all seven. `cargo test
   --all-features` is now **1011 passed, 3 ignored, 0 failed** (Phase 5).
2. **Replace All seam.** `replace_all_with` uses a private
   `replace_all_with_full_limit` seam so tests can inject a small budget; the
   confirming scan probes `full_limit + 1`, so exactly-at-cap proceeds and
   over-cap refuses with zero edits and a persistent error. Production's
   4,000,000 threshold is the same branch but was not run at real scale; the
   reduced-budget regressions are the evidence.
3. **Hard links — implemented.** `nlink > 1` on the resolved target is refused
   before temp creation with an actionable error; every link keeps its bytes.
   The test asserts the refusal, the link count and both sentinels.
4. **Permission window (`P0-ATOMIC-01`) — implemented.** The temp is opened with
   `OpenOptionsExt::mode`: 0600 for a new file and at most the target's mode for
   an existing one. A per-call `after_open` observer verifies the initial mode;
   a checked chmod restores the exact target mode before the final file sync.
5. **Stage failures (`P0-ATOMIC-04/08/09/11`) — implemented.**
   `save_with_ops` propagates open/write/flush/chmod/file-sync/rename/
   hard-link/dir-sync errors through a per-call `SaveOps` implementation.
   Pre-rename failures clean the temp and preserve the original; post-rename
   dir-sync failure reports an error with new bytes visible and durability
   uncertain. 1.4c adds existing-target ownership/group, xattr and macOS ACL
   preservation; see the metadata policy matrix.
6. **External deletion — 1.5 done.** Baseline→missing and
   no-baseline→appeared are changes; missing→missing is unchanged. Deleted
   dirty files require explicit Overwrite, and a reappearing file aborts that
   choice. Compare provides a read-only snapshot without discarding text.
7. **Save All messaging.** Partial stops now name the blocking buffer and never
   claim success, but the successful summary remains count-only (`Saved N
   buffer(s)`); per-buffer detail is still a later UX refinement.
8. **Save As residual risks.** New destinations publish with a no-clobber
   hard link, so a destination appearing after the initial check cannot be
   replaced. Confirmed overwrite identity includes Unix dev/ino/ctime, but the
   final check→rename window remains non-atomic: a writer changing the file
   between that check and rename can still race. Unsupported hard-link
   publication fails safely. Non-Unix identity falls back to mtime+length.
   Save-time normalisation runs before the write, so a failed Save As can leave
   the buffer's trailing whitespace/final newline normalised while still dirty;
   the on-disk bytes are untouched.
9. **Batch continuation — 1.2b done.** Quit All and the ordinary Quit dialog's
   "Save all and quit" choice both resume by document id after each Save As,
   accepted conflict and explicit reload; multiple unnamed buffers and multiple
   conflicts are covered. Save All intentionally pauses after naming an unnamed
   buffer and asks for an explicit repeat. Cancelling Save As or a conflict clears
   the pending batch, so a later ordinary Save As cannot quit.
10. **GLM findings.** (a) Root/permission-dependent Save As and workflow
    save-failure tests now use the one-shot app injection (`Write`/`HardLink`);
    atomic cleanup uses per-call stage injection. (b) New-destination
    `expect-absent` publication and stronger confirmed identity are implemented
    in 1.4b. (c) Save As inherits the fixed dangling-symlink behavior; both
    primitive and real-App dangling-link tests cover the link-preserving path.
11. **Multi-process recovery — resolved in Phase 2.** v1 used one fixed file per
    data directory, so two live processes could not distinguish ownership. v2
    gives every process a private session namespace guarded by `flock`; the App
    path never writes v1. Diagnostics for orphan sessions remain manual by design.
12. **Ordinary Quit with `confirm_unsaved=false`.** A normal `Ctrl+Q` may still
    discard without the prompt, as documented. Quit All does not: it always
    saves and never exits dirty.
13. **Packet 1.4c — complete with explicit platform limits.** macOS metadata
    behavior is tested; Linux xattr/ACL tests are source/CI-ready but not run on
    this macOS host; Windows replacement and metadata behavior are documented and
    source-level tested only, with runtime validation deferred to Phase 7.
    Cross-owner/root-owned fchown refusal is code-path-only. Platform-specific
    directory-sync guarantees remain platform-dependent.
14. **External Compare lifecycle limits.** The disk snapshot is read
    synchronously and held as an in-memory document for the read-only diff, so a
    very large file can block the UI and costs one extra copy; async comparison is
    Phase 3 work. The snapshot is point-in-time and never auto-refreshes while the
    comparison is open.
15. **Phase 2.1b/2.2/2.3 App recovery integration.** The App production path now
    uses one v2 session (`<data>/recovery-v2`) and a single bounded writer; the v1
    codec remains readable as migration data only. Unix `flock` is the liveness
    authority. Non-Unix session creation/discovery/consume returns `Unsupported`
    explicitly rather than classifying by PID. The Windows `MoveFileExW`
    replacement path and directory-durability semantics are source-reviewed but
    not runtime-tested on this macOS host; Windows runtime remains Phase 7. A
    session directory whose `lock` file is absent is reported as `MissingLock` and
    left alone. Orphan adoption is newest-session-first and publishes
    replacements into the live session before `consume_orphan`; a crash can
    duplicate adoption but cannot lose a published record. Identical duplicate
    paths already adopted in one start are skipped and consumed; an older
    conflicting version is left on disk with a visible warning rather than
    silently merged or deleted. A non-clean shutdown queues the current in-memory
    state before draining the worker, so an edit inside the debounce window is not
    lost; a clean shutdown deliberately does not queue discarded/saved records.
    Worker publish/remove failures are retried three times immediately and
    surfaced through App messages; a missing or disconnected worker is also
    surfaced once through App error handling and shutdown. The existing
    removal-failure injection seam covers atomic rename, not partial namespace
    removal, so that branch is source-reviewed. The actual-crash test
    re-invokes the recovery test binary itself with an env-gated helper, an exact
    test filter and a temp root; it does not run the suite recursively or touch
    the real profile. If `warn_external_change` is disabled, the save-conflict
    prompt remains subject to that user setting even though the recovered baseline
    itself is correct.
16. **Phase 3 limits, stated precisely.** (a) Async *opens* are bounded and
    independent, but saves, reloads and recovery serialisation still run on the
    input thread; a multi-second save on a very large buffer freezes input. This
    is measured in Phase 7 and documented in `docs/architecture.md`, not claimed
    away. (b) ~~The finder has no `.gitignore` engine~~ — resolved: the `ignore`
    crate handles nested rules and negation, `files.respect_gitignore` turns it
    off, and the fixed skip list remains as the fallback for trees with no
    ignore file. (c) A cold jump past `MAX_COLD_CATCHUP` highlights from a normal
    state for the first lines of the new window; a multiline construct opened
    above the window is coloured approximately until it is scrolled through
    again. Correctness is eventually restored, not immediate. (d) The comparison
    refuses mutating commands rather than recomputing the row list after each
    edit; closing it is the documented way out. (e) Phase 3 has no independent
    GLM review yet — provider usage limit — so its evidence is self-review plus
    the focused regressions listed above.
17. **Phase 3.2 — resolved for saves.** Large saves now run on a worker
    (packet 3.2b). What remains synchronous is stated rather than implied: Save
    As, Save All and the overwrite after a conflict prompt. Cancellation is not
    offered for a save: once the rename has happened, "cancel" would be a lie
    about what is on disk. Progress is a `saving…` status segment and a message
    at completion, not a byte percentage, because the write path does not report
    bytes and inventing a number would be worse than showing none.

16. **Phase 2.4 terminal lifecycle.** Setup is staged and rolls back only the
    stages that succeeded; restoration is single-owner through an atomic claim,
    so `Drop`, the panic hook, the watcher and the event-loop bridge can all call
    it without writing teardown twice. Signal handlers only record the signal and
    write to a self-pipe. With no event loop active, the watcher restores and
    exits with `128 + signal`. While `App::run` is active, the bridge consumes
    the signal, performs the abnormal shutdown (queue + drain the final recovery
    state, keep the namespace) and returns `Error::Signal`; the watcher parks.
    The watcher's grace period is a bounded fallback, not a synchronization
    primitive: a loop stuck for longer than two seconds still gets the terminal
    restored and the process terminated. Unix-only plumbing; Windows terminal
    behavior is not claimed. Independent review of this packet was unavailable
    (provider usage limit), so the gate rests on the PTY regressions above.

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
4. **Atomic-save primitive — 1.4a done.** Safe initial temp mode, checked mode
   restore, hard-link refusal, dangling-symlink preservation, propagated stage
   failures and deterministic injection. Targets `P0-ATOMIC-01..04/08/09`.
4b. **Save As publication/identity — 1.4b done.** No-clobber hard-link
   publication for new destinations; `DestinationSnapshot` (mtime+len plus Unix
   dev/ino/ctime) captured and rechecked at app accept and immediately before
   rename; final hard-link count recheck. Targets `P0-ATOMIC-11/12/13/14`.
4c. **Metadata + Windows semantics — 1.4c done.** Safe rustix xattr/fchown,
   macOS ACL via a narrow fcopyfile wrapper, failure cleanup, metadata matrix,
   and Windows source-level/CI-ready replacement tests. Runtime Windows metadata
   and Linux ACL execution remain Phase 7/platform gates.
4d. **External deletion/change safety — 1.5 done.** Deletion/appearance-aware
   `changed_on_disk`, read-only Compare snapshots, and snapshot/absent-guarded
   explicit Overwrite across save/close/quit routes. Targets
   `P0-EXTERNAL-01..06`.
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

Phase 1 packet 1.4a (atomic save):

- `src/filesystem.rs` — manual final-symlink resolution (absolute/relative
  dangling, cycles); hard-link refusal before temp creation; bounded temp names
  without the target stem; temp opened with a safe initial Unix mode; checked
  chmod before final file sync; propagated
  open/write/flush/chmod/file-sync/rename/dir-sync errors; rename-success tracking
  so post-rename failures never delete the stale temp path; production-identical
  per-call `SaveOps` seam and stage tests.
- `src/app/files.rs` / `src/app/mod.rs` — one-shot `inject_save_failure` seam for
  the real Save As path; production leaves it unset.
- `tests/p0_atomic_save.rs` — 10 integration locks (hard-link refusal, dangling/relative/absolute links, valid link, cycle, near-NAME_MAX target, UTF-16/BOM/CRLF, permissions, mixed EOL).
- `tests/p0_save_as.rs` — confirmed-overwrite failure uses the one-shot app save-failure seam (`Write`), not permissions or a long-name side effect.

No dependency was changed; no commit, tag, push or publish was performed.
`filesystem.rs` changed only for packet 1.4a. Replace All, Save/Quit state
machines, recovery internals, atomic tests beyond the listed files and site code
were not otherwise modified. Full `cargo test --all-features` is green.

Phase 1 packet 1.4b (no-clobber publication + identity):

- `src/filesystem.rs` — `DestinationSnapshot` (mtime+len plus Unix
  dev/ino/ctime/ctime_nsec); `SavePrecondition::{Replace,Absent,Snapshot}`;
  `save_new` hard-link publication with separate published/temp-exists state;
  explicit post-publication/cleanup failure messages; `save_confirmed` final
  identity and hard-link recheck through `SaveOps`; bounded temp names with a
  process-local counter and NAME_MAX rationale.
- `src/app/files.rs` / `src/app/mod.rs` — new Save As uses `save_new`, confirmed
  overwrite captures/passes the snapshot, one-shot `HardLink` failure injection.
- `src/ui/mod.rs` — `SaveAsOverwrite.expected` is a `DestinationSnapshot`.
- `tests/p0_atomic_save.rs` / filesystem unit tests — destination-appeared,
  hard-link failure/cleanup, successful new publication, inode recreation,
  late identity mutation, final `nlink=2`, dangling-link publication, and
  remove-failure-twice/retry-success/post-publication-dir-sync finalization.
- `tests/p0_save_as.rs` / `tests/workflow.rs` — real-App new-publication
  conflict and root-free failure injection; two remaining `0500` fixtures
  replaced.

Phase 1 packet 1.4c (metadata + Windows semantics):

- `Cargo.toml` / `Cargo.lock` — direct `rustix 1.1` dependency with only
  `fs`+`std`; already transitive at 1.1.5, so no package/version upgrade.
- `src/filesystem.rs` — existing-target metadata ordering: chown → xattr copy →
  macOS ACL via narrow `fcopyfile` wrapper → final chmod → file sync →
  publication; safe rustix xattr list/get/set with ERANGE growth; injected
  Chown/Xattr/Acl failures.
- `tests/p0_atomic_save.rs` — macOS user-xattr (5000-byte) and `chmod +a` ACL
  round trips, same-owner/group assertions, macOS user-xattr stability,
  Linux-only no-xattr test source, `cfg(windows)` replacement/publication
  source tests.
- `docs/architecture.md` / `CONTRIBUTING.md` — metadata ordering, hard-link
  publication, Windows rename note, and the one narrow unsafe-ACL exception.
- `docs/validation.md` — metadata policy matrix and exact platform limits.

Phase 1 packet 1.5 (external deletion/compare):

- `src/filesystem.rs` — `changed_on_disk` now treats baseline→missing and
  no-baseline→appeared as changes; missing→missing remains unchanged.
- `src/app/files.rs` / `src/ui/mod.rs` — external conflict captures
  `Option<DestinationSnapshot>`, offers Overwrite/Reload/Compare/Cancel with
  Cancel default, and explicit Overwrite uses Snapshot or Absent recheck.
- `src/app/diff.rs` / `src/app/mod.rs` / `src/app/panes.rs` — ephemeral
  point-in-time disk snapshot for Compare, decoded with encoding/EOL, missing
  disk labelled explicitly, cleaned on Diff close without touching user
  documents.
- `tests/external_conflict.rs` — 15 focused deletion/appearance/compare/late
  race/quit/close tests plus filesystem deletion unit test.
- `docs/keybindings.md` / `docs/architecture.md` — visible conflict choices,
  deletion retention, and read-only Compare lifecycle.

No commit, tag, push or publish was performed.
