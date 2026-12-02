# Pull request — hardening, 0.16.0

Ready to paste. Remove this file after the merge, together with
`docs/review-0.16.md`.

## Title

```
Hardening: save integrity, crash recovery, bounded async work, and honest docs
```

## Body

```markdown
Twenty-nine commits that make the editor's promises true rather than aspirational.
Nothing here adds a feature you did not ask for; the work is in what happens when
things go wrong.

**Saves cannot lose a file.** Save As is transactional (confirm, then replace, and
a failure leaves path, file and text untouched); Save All and Quit All stop and
name the buffer instead of discarding or reporting a partial batch as success; the
atomic primitive creates the temp with its final permissions, reports every stage
failure, and preserves ownership, ACLs and xattrs — refusing rather than
publishing with the wrong ones. Files with multiple hard links are refused instead
of silently split; symlinks survive. Replace All makes no edit at all when
completeness cannot be proven.

**Recovery survives a second editor.** Snapshots moved to versioned, per-process
sessions guarded by an advisory lock, with encoding, EOL, BOM and cursor restored,
large buffers included, and corrupt records set aside rather than deleted.

**Async work is bounded and cannot go stale.** Opens carry their own identity (a
slow large file is no longer cancelled by the next one); loads share four workers;
the syntax cache invalidates from the edit; a cold jump lexes a bounded window
instead of the file; the diff view is read-only; Quick Open reports that it is
indexing and honours `files.find_root` and `files.find_files`; a save above 16 MiB
runs on a worker (64 MiB: 0.12 ms to return instead of ~100 ms blocked) and never
claims to have written text it did not see.

**Failures stay visible, configuration explains itself.** Errors no longer expire
after four seconds and a message centre lists the session; a typo in one section
no longer resets the rest of the config; unknown sections, keys, chords, colours
and themes are named; `--print-config` prints warnings and exits 2.

**The command line an `$EDITOR` needs.** `--`, `+LINE[:COL]`, `--line`,
`--column`; a malformed jump is an error, not a silent line 1.

**The docs match the build.** A user manual, a README cut to what a reader needs,
and `tests/docs.rs` to fail the build when the version, the command table or an
anchor drifts. Claims that could not be reproduced were removed, not softened: the
2 GB open time, "never loses your work", "single static binary", and a 7 ms
startup figure that came from a binary predating half this work.

## Verification

- `cargo test --all-features` — 1011 passed, 3 ignored, 0 failed
- `cargo fmt --all -- --check` — clean
- `cargo clippy --all-targets --all-features -- -D warnings` — clean
- `cargo +1.91 check --all-features` — the declared MSRV, checked in CI
- `cargo build --release && vibe --smoke` — exit 0
- `cargo bench --no-run` — benchmarks compile
- `./scripts/measure.sh` — startup measured, not remembered

## Not in this PR

Windows stays unsupported (built in CI, never run for real); the OS pasteboard
test is opt-in; no stdin input and no read-only mode.
```

## Merge commit message

```
Merge branch 'agent/vibe-hardening'

Save integrity, crash recovery, bounded async work, and documentation that
matches the build. Twenty-nine commits, each one behaviour, each with the test
that fails if it regresses. See docs/validation.md for the task matrix and
docs/review-0.16.md for where to look first.

Full suite at merge: 1011 passed, 3 ignored, 0 failed. MSRV 1.91.

One dependency was added: `ignore` (with globset, bstr, crossbeam-deque and
crossbeam-epoch), for `.gitignore` support in Quick Open. `rustix` became a
direct dependency rather than a transitive one. Nothing else moved.
```

## After the merge

1. Delete `docs/review-0.16.md` and this file.
2. Tag `v0.16.0` only after the version bump in the release commit is on `main`.
3. Check the published site: it is branch-deployed from `main`, so it should show
   `0.16.0` within a minute of the merge. A green workflow is not evidence that
   the page changed.
