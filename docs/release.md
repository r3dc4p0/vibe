# Release checklist

Nothing here is automated away: a release is a decision, and the checks below are
the ones that have actually gone wrong before.

## 1. The tree is green

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo build --release
cargo bench --no-run
```

CI runs the same four on Linux and macOS. The Windows job is advisory and does
not gate a release yet — do not describe Windows as supported on the strength of
it.

## 2. The version is one version

1. Bump `version` in `Cargo.toml`.
2. Update `README.md`, `docs/index.html` (three places: the badge, the top-bar
   screenshot and the "Pre-release" line) and `CHANGELOG.md`.
3. Run `cargo test --test docs`. It fails if any published page still says an
   older version, if `docs/commands.md` disagrees with the command registry about
   how many commands exist, or if a link points at a section that was renamed.

## 3. The claims match the build

- Re-run `./scripts/measure.sh` on the release machine and update the startup
  figure in `README.md`, `docs/index.html` and `docs/performance.md` together.
  Do not mix a startup number measured one way with one measured another.
- Check `docs/validation.md`: no row may be `Failed—blocks release`, and every
  "Partially validated" row must name its limit.
- No page may promise crash immunity or "never loses work". The precise wording
  is in the manual, §11.

## 4. The website

The site is published from `main` with **branch deployment** (`docs/`,
`.nojekyll`), not with a Pages Actions workflow. Two publishers for one site is
how a stale page survives, so do not add one while the branch deployment is in
place.

- Open the deployed page after the merge and confirm the version and the manual
  link. A green workflow is not evidence that the published page changed.
- Last verified: 2026-12-01 — `https://r3dc4p0.github.io/vibe/` returned 200 and
  showed `v0.15.0`, i.e. it lagged `main`'s `0.15.1` by design because the
  hardening work was on a branch. Nothing was deployed from the branch.

## 5. Packaging

- `cargo package --list` includes the files you expect and no local state.
- The crate name `vibe` may already be taken on crates.io. Publishing under a
  different crate name while keeping the binary called `vibe` is acceptable; a
  rename of the binary is not, because every `$EDITOR` configuration in the world
  would break.
- Binaries are built from tags only, with checksums, for platforms that CI
  actually tests.

## 6. Publish

Pushing a tag, publishing to crates.io, creating a release and deploying the site
are separate acts. Each needs explicit approval; none happens as a side effect of
the others.
