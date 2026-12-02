# Bug log — closed

This file used to be a working report. Every item in it is fixed and has a
regression test, so keeping the report in the repository only created a second,
staler list of what is broken. The evidence now lives where it can be checked:

- [`docs/validation.md`](docs/validation.md) — the live task and feature matrix:
  every defect, its status, and the test that locks it.
- `cargo test --all-features` — the tests themselves.
- `git log` — the fix commits, one behaviour per commit.

## What was here

| Item | Outcome |
| --- | --- |
| Whole-word search truncated its results | Fixed: filtering happens before the match budget; `Scan { ranges, truncated }` carries the truth. Locked by the search suite. |
| Incremental search could install stale matches | Fixed: results are gated by `Ticket { generation, doc, revision }`. |
| Pane focus restore could leave a stale insert mode | Resolved by the invariant that a prompt is application-modal; locked by `a_prompt_keeps_the_keyboard_away_from_both_panes`. |
| Pane status bar could paint before focus settled | Fixed: one pass, draw before poll. |
| `Ctrl+S` inside a prompt discarded typed characters | Fixed: the prompt refuses the save and says why. |
| Search jumps did not open the fold they landed in | Fixed: a jump opens the fold it lands in. |
| Undo/redo left folds pointing at the wrong lines | Fixed: folds are remapped through the transaction. |
| Extra carets ignored folds | Fixed: caret motion steps over folded ranges. |
| Deleting a fold header left the fold behind | Fixed: the fold follows the text. |
| A click on the fold affordance folded the selection | Fixed: the click is handled before the selection logic. |

Nothing in this list is open. If you find a new defect, add it to
[`docs/validation.md`](docs/validation.md) with a failing test rather than
starting a second report.
