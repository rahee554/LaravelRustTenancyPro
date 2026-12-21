# laravel-rust-tenancy-pro: Claude Code instructions

@AGENTS.md

## Project rules (from the specification and plan/DECISIONS.md)
- Build on the Laravel Rust framework's own APIs. Verify each one against the crate source (`laravel-rust` 0.4.0) before using it. Never invent framework APIs.
- Keep the core framework-independent. Framework code lives behind the `laravel` feature.
- No `unsafe` code. The crate has `#![forbid(unsafe_code)]`.
- Tenant identification fails closed. A missing or invalid tenant never falls back to the central database unless `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` is set, and strict mode refuses that setting.
- Credentials never appear in `Debug`, `Display`, logs or serialized output. Use `Secret`.
- Central and tenant migrations and seeders are separate registries (D-005 to D-007).
- One concern per file. Split a source file before it passes about 300 lines (D-012)    .
- Axonloop owns the task plan. Change tasks only through `python .axonloop/axonloop.py project ...`, never by editing `plan.json`.
- Do not push, publish or merge without explicit owner authorization.

## Build environment (owner rule)
- All builds, target dirs, caches and temp files live in the shared Rust root `Z:\RUST` (project name `tenancy-pro`), never in the repo or on C:. Before any cargo command in PowerShell run `. .\scripts\cargo-env.ps1` (sets `CARGO_TARGET_DIR`, `CARGO_HOME`, `SCCACHE_DIR`, `TEMP`; process scope only). In Bash, set the same variables: `CARGO_TARGET_DIR=Z:/RUST/builds/tenancy-pro`, `CARGO_HOME=Z:/RUST/cargo`, `CARGO_INCREMENTAL=1`, `RUSTC_WRAPPER=` (empty: sccache refuses incremental builds here, so dev and test builds use incremental in the Z: target dir without it).
- Always build and test incrementally (`CARGO_INCREMENTAL=1`, already set by the script and `.cargo/config.toml`). Do not run `cargo clean`, and do not wrap cargo in a short `timeout` (linking is slow; run long jobs in the background).
- Never put a machine path in a checked-in file. No `target/` folder may appear in the repo.

## Verification commands
- `cargo fmt --all -- --check`
- `cargo clippy --all-targets --features mysql -- -D warnings`
- `cargo test --features mysql`
- `cargo test` (default build, without the framework)

<!-- axonloop:setup -->
## AxonLoop (managed section)
This project is run through AxonLoop. The rules are in [AGENTS.md](AGENTS.md); Claude Code also loads `.claude/CLAUDE.md`.

1. Every session starts with `python .axonloop/axonloop.py project-setup status`.
2. While setup is incomplete, follow the **project-setup** skill step by step. Never skip, merge or reorder a step, and never claim a task or start the runner before `project-setup complete` succeeds.
3. After setup: `python .axonloop/axonloop.py answer next`, then the **project-run** skill. Change the plan only through `axonloop.py project`.
4. Anything AxonLoop does not cover: search online, then record it with `axonloop.py learn add`.
5. On Windows, if `python` prints "Python was not found", use `py -3` in place of `python`.
<!-- /axonloop:setup -->
