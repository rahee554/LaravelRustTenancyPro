# Contributing to laravel-rust-tenancy-pro

Thank you for helping. This crate guards tenant data, so the bar for a change is correctness first, then clarity.

## Before you start

1. Read [docs/ISOLATION.md](docs/ISOLATION.md) and [ADR-0004](docs/DECISIONS/ADR-0004-tenant-isolation-scope.md). A change that can send tenant data to the wrong database or cache will not be merged.
2. Read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and [docs/STRUCTURE.md](docs/STRUCTURE.md) so your change lands in the right file.
3. Check [docs/ROADMAP.md](docs/ROADMAP.md) for what is already planned.

## Ground rules

- **Verify framework APIs against the source.** Every `laravel-rust` call must be checked against the crate source at the version in `Cargo.lock`. Cite the `file:line` in your pull request. Do not invent framework APIs.
- **Keep the core framework-free.** Framework code belongs behind the `laravel` feature.
- **No `unsafe`.** The crate forbids it.
- **Fail closed.** A missing or invalid tenant never falls back to the central database.
- **Never expose credentials.** Use `Secret`. Nothing sensitive in `Debug`, `Display`, logs or serialized output.
- **One concern per file.** Split a file before it passes about 300 lines.
- **Central and tenant migrations stay separate.** See decisions D-005 to D-007.

## Development setup

```
cargo build --features mysql
```

Install the Rust toolchain from [rustup.rs](https://rustup.rs). The crate needs Rust 1.99 or later.

## Verify before you open a pull request

Run all four. Paste the real `test result:` lines into the pull request. Do not report a result you did not see.

```
cargo fmt --all -- --check
cargo clippy --all-targets --features mysql -- -D warnings
cargo test --features mysql
cargo test
```

If you change a database-facing path, also run the MySQL tests with Docker Desktop running:

```
cargo test --features mysql -- --ignored
```

## Tests

- Every behaviour change needs a test. Isolation changes need a test that tries to read another tenant's data and must fail.
- Tests must assert real invariants, not just that code runs. An `assert!(true)` or a check that passes on any input will be sent back.
- Do not mark a test ignored to get a green build. If a test needs Docker, say so in the pull request.

## Commit and pull request

- Keep each change focused on one concern.
- In the pull request, describe what changed, why, the verification you ran (with real output), and any framework `file:line` you relied on.
- Do not push to a shared branch or publish a release without the maintainer's explicit approval.

## Reporting security issues

Do not open a public issue for a vulnerability. See [SECURITY.md](SECURITY.md).

## Project planning

Work is tracked in the AxonLoop plan under `.axonloop/`. Tasks change only through `python .axonloop/fl.py project ...`. Do not edit the plan file directly.
