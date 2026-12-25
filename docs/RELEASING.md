# Releasing

For the repo owner. This describes the workflows that exist in `.github/workflows/`. Nothing here has been run against a remote yet (see Status).

## Status

- `ci.yml`, `release.yml` and `pages.yml` are committed but have never run on GitHub. They have not been linted locally either.
- The `postgres-canary` and `mysql-canary` jobs have not run in CI. Expect first-run fixes.
- A version published to crates.io cannot be undone; it can only be yanked.

## One-time setup

1. crates.io: create an API token with the `publish-new` and `publish-update` scopes, limited to this crate.
2. GitHub: Settings > Environments > create `crates-io`. Add the token as the environment secret `CARGO_REGISTRY_TOKEN`. Add yourself as a required reviewer so every publish needs your approval.
3. GitHub: Settings > Pages > Build and deployment > Source: "GitHub Actions".
4. Never commit the token to the repository, an `.env` file or a workflow.
5. Owner step, before the first release: pin every third-party action (`actions/checkout`, `dtolnay/rust-toolchain`, and the ones in `ci.yml` and `pages.yml`) to a full commit SHA instead of a tag or branch (for example `uses: actions/checkout@<40-char-sha> # v4`). The workflows currently use movable tags because the SHAs have not been looked up. The release job holds the crates.io token, so this matters most there. Consider Dependabot for `github-actions` to keep the pins current.
6. Optional hardening: add a tag protection rule or ruleset for `v*` so only maintainers can create release tags.

## Pre-release checklist

1. Bump `version` in `Cargo.toml`.
2. Add a `CHANGELOG.md` entry that mentions the new version. The verify job requires a heading line `## [X.Y.Z]` for exactly that version in `CHANGELOG.md` and fails if it is absent.
3. Run `cargo package --list` and check that nothing the crate should not ship is included. Cargo.toml `exclude` controls this.
4. Confirm the MSRV matches: `rust-version` in `Cargo.toml` (currently 1.99) and the `"1.99"` entry in the `test` matrix of `ci.yml` must agree. Change both together.
5. Run `bash scripts/check-framework-version.sh` to see whether a newer `laravel-rust` exists than the pin. Exit code 1 means a newer release exists (CI turns that into a warning only).
6. Merge to `main`.

## Releasing: `.github/workflows/release.yml`

Triggers:

- Push a tag `vX.Y.Z` (the pattern is `v[0-9]+.[0-9]+.[0-9]+*`). The tag must match the `Cargo.toml` version.
- Manual run (`workflow_dispatch`) from the Actions tab. It is a dry run unless the `publish` box is ticked.

Jobs:

- `verify`: checks the tag matches the `Cargo.toml` version (tag runs only), checks `CHANGELOG.md` has a `## [X.Y.Z]` heading for the version, then runs `cargo fmt --check`, clippy (`-D warnings`) with `--features mysql`, `sqlite` and `postgres`, `cargo test` (default, `mysql`, `sqlite`, `postgres`), `cargo package --locked` and `cargo publish --dry-run --locked`.
- `publish`: needs `verify`. Runs on a tag, or on a manual run with `publish` ticked. It uses the `crates-io` environment (so the required-reviewer approval applies), has only `contents: read` and `actions: read` permissions, refuses to publish unless the tagged commit is an ancestor of `origin/main` and `ci.yml` has a successful run for that exact commit (queried with `gh api`), fails if `CARGO_REGISTRY_TOKEN` is empty, then runs `cargo publish --locked`.

Only one release runs at a time (concurrency group `release`).

## Docs site: `.github/workflows/pages.yml`

Runs on every push to `main`, on every pull request and on manual dispatch. The `build` job runs `bash scripts/build-pages.sh` (it fails on a broken local link) and uploads `_site`, so a pull request builds the site too. The `deploy` job publishes it to GitHub Pages, and runs only for `main`. Requires the one-time Pages source setting above. To check the build locally: `bash scripts/build-pages.sh`.

## CI: `.github/workflows/ci.yml`

Runs on pushes to `main` and on pull requests. Jobs:

- `test`: matrix of Rust `1.99` (MSRV) and `stable`. Format check, clippy and tests for the default build and the `mysql`, `redis` (clippy only), `postgres`, `sqlite` and `mysql,sqlite` features, plus `examples/basic`.
- `postgres-canary`: live PostgreSQL isolation canary (`tests/postgres_canary.rs`) against a `postgres:16` service container. Not yet run in CI.
- `mysql-canary`: live MySQL suites (`mysql_integration`, `tenant_user`, `central_migrations_live`, `isolation`) against a `mysql:8.4` service container. Not yet run in CI. The container passwords in the workflow are throwaway literals for the ephemeral service only.
- `framework-version`: runs `scripts/check-framework-version.sh`; a newer `laravel-rust` than the pin is a warning, not a failure.
- `supply-chain`: `cargo-deny check --all-features` (advisories, bans, licenses, sources; see `deny.toml`).
- `fuzz`: nightly `cargo fuzz` build and a 30-second smoke run of the `host` target.

## Yanking a bad version

A yank stops new projects from resolving that version; existing lockfiles still work. It does not delete anything.

```
cargo yank --version X.Y.Z
cargo yank --version X.Y.Z --undo
```

Use a token with yank rights. Then fix the problem and release a new patch version.
