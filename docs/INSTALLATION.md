# Installation

This guide takes a Laravel Rust application from nothing to a running tenant-aware setup. It assumes the crate is used from a local path, because it is not on crates.io yet.

## 1. Requirements

| Need | Version | Check |
|---|---|---|
| Rust toolchain | 1.99 or later (edition 2024) | `rustc --version` |
| Laravel Rust framework | `laravel-rust` 0.3.0 (pulled in by the crate) | `Cargo.lock` |
| MySQL | any version your framework supports | connect with your client |
| Docker Desktop | optional, for the MySQL tests only | `docker info` |

The crate works without MySQL for the core parts (domain rules, identifiers, secrets, the module catalog). The framework integration needs the `laravel` feature.

## 2. Add the crate

Put the crate next to your application, then depend on it by path:

```toml
[dependencies]
laravel-rust-tenancy-pro = { path = "../laravel-rust-tenancy-pro", features = ["mysql"] }
```

Feature choices:

| Feature | Builds |
|---|---|
| *(none)* | the framework-independent core only |
| `laravel` | the framework integration (provider, config, migrations, middleware) |
| `mysql` | `laravel`, plus the MySQL driver |
| `redis` | `laravel`, plus the framework Redis cache store. Used by the tests only (`src/cache/tests/redis.rs`) |
| `postgres` | `laravel`, plus the framework PostgreSQL driver. Written, not yet compiled or tested |

PostgreSQL tenant connections require TLS by default (`SslMode::Require`), so they never fall back to plaintext. For a local server without TLS, call `with_ssl_mode` on `PostgresConnectionSettings` with a mode that does not require TLS (see `src/postgres/connection.rs`).

Check the build:

```
cargo build --features mysql
```

## 3. Configure the environment

The crate reads its settings from `TENANCY_PRO_*` variables and the framework's own database variables. The framework reads `.env` in the working directory; real environment variables take precedence over it.

Set the central database connection with the framework's variables (`DB_CONNECTION`, `DATABASE_URL`). Then set any tenancy settings you need. The defaults below are the values used when a variable is unset:

| Variable | Default | Meaning |
|---|---|---|
| `TENANCY_PRO_ENABLED` | `true` | turn tenancy on or off |
| `TENANCY_PRO_STRICT_MODE` | `true` | a request with no tenant fails closed |
| `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` | `false` | refused while strict mode is on |
| `TENANCY_PRO_DB_PREFIX` | `tenant_` | validated (`[A-Za-z0-9_]`, at most 32 characters) but not applied to any name |
| `TENANCY_PRO_POOL_MAX_CONNECTIONS` | `3` | connections one tenant pool may open |
| `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` | `300` | connections all tenant pools may open together |
| `TENANCY_PRO_MAX_ACTIVE_POOLS` | `100` | tenant pools open at once |
| `TENANCY_PRO_POOL_IDLE_TIMEOUT` | `300` | seconds before an idle pool closes |
| `TENANCY_PRO_POOL_ACQUIRE_TIMEOUT` | `10` | seconds a request waits for a connection |
| `TENANCY_PRO_CACHE_TTL` | `300` | seconds a resolved tenant stays cached |
| `TENANCY_PRO_NEGATIVE_CACHE_TTL` | `60` | seconds an unknown host is remembered |
| `TENANCY_PRO_CACHE_MAX_ENTRIES` | `10000` | tenant entries the cache may hold |

Three more variables are read by the backup commands directly (`src/commands/backup.rs`), not by `TenancyConfig`, so boot does not validate them:

| Variable | Default | Meaning |
|---|---|---|
| `TENANCY_PRO_BACKUP_DIR` | none | directory for `tenant:backup` and `tenant:restore`; required, the commands fail without it |
| `TENANCY_PRO_MYSQLDUMP` | `mysqldump` on `PATH` | path of the dump tool |
| `TENANCY_PRO_MYSQL` | `mysql` on `PATH` | path of the client used by restore |

`TENANCY_PRO_RESOLVER` (`domain`, `path`, `header`) is parsed by `ResolverKind::from_str` and is not part of `TenancyConfig`; your application reads it.

Invalid values stop the application at boot, with every problem listed at once. For example, `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` must be at least `TENANCY_PRO_POOL_MAX_CONNECTIONS`.

These names come from `src/config.rs`, which is the source of truth. A copy-ready `.env.example` is not in the repository yet; creating it is tracked in the project plan.

## 4. Register the provider

```rust
use laravel_rust_tenancy_pro::TenancyServiceProvider;

Application::configure()
    .with_providers(|providers| {
        providers.add(TenancyServiceProvider::new());
    })
    .run()
```

This validates your configuration when the application boots. Tenant routes answer 404 until you add an HTTP resolver. See the [usage guide](GUIDE.md#first-steps).

## 5. Run the checks

From the crate root:

```
cargo fmt --all -- --check
cargo clippy --all-targets --features mysql -- -D warnings
cargo test --features mysql
cargo test
cargo clippy --all-targets --features redis -- -D warnings
cargo clippy --all-targets --features postgres -- -D warnings
cargo test --features postgres
cargo clippy --all-targets --features sqlite -- -D warnings
cargo test --features sqlite
```

CI runs the `postgres` and `sqlite` clippy and test commands too (`.github/workflows/ci.yml`). They have not been run in this documentation review.

`cargo test` without features runs the core tests. Four tests are `#[ignore]`d because they need a live server (MySQL for `tests/concurrency.rs`, `tests/backup_live.rs` and one test in `src/commands.rs`; Redis for `src/cache/tests/redis.rs`, which needs `REDIS_URL` and `--features redis`). Run `cargo test --features mysql -- --ignored` with a server available to include the MySQL ones. They have not been run in this documentation review.

## 6. Troubleshooting

| Symptom | Cause and fix |
|---|---|
| The application will not start and lists `TENANCY_PRO_*` problems | fix the listed values; they are checked at boot |
| `python` prints "Python was not found" (Windows, Axonloop tooling only) | use `py -3` in place of `python` |
| Docker tests fail with a missing pipe `dockerDesktopLinuxEngine` | start Docker Desktop, then retry |
| Every tenant route answers 404 | expected until an HTTP resolver is added with `with_http` |

## 7. Upgrading the framework

The crate pins one `laravel-rust` version. Check for a newer stable release by running this from the crate root (the directory that holds `Cargo.toml`):

```bash
bash scripts/check-framework-version.sh
```

The script reads `Cargo.toml` by default. To check another manifest, pass its path as the only argument: `bash scripts/check-framework-version.sh path/to/Cargo.toml`.

The script needs `bash`, `curl`, `grep`, `sed` and `sort`. On Windows, run it from Git Bash or WSL, or from PowerShell with the Git for Windows bash (which ships all of these tools):

```powershell
& 'C:\Program Files\Git\bin\bash.exe' scripts/check-framework-version.sh
```

The network call has a 30 second timeout and 2 retries; a failure exits with `3`.

Exit codes: `0` up to date, or the pin is ahead of crates.io; `1` a newer stable release exists; `2` the pin could not be read; `3` crates.io could not be queried or gave no plain `x.y.z` `max_stable_version` (fails closed, no fallback to pre-releases); `4` the pin is not a plain `x.y.z` version. The script prints the pin it reads, so it checks whatever version `Cargo.toml` pins at that moment.

Notes: the Git Bash path above assumes a default Git for Windows install. On Windows checkouts with CRLF line endings, bash fails on the script, so set `.gitattributes` (`*.sh text eol=lf`) or `core.autocrlf` accordingly.

To upgrade:

1. Read the `laravel-rust` changelog and upgrade notes for every version between the pin and the new one.
2. Change the `version` values of both `laravel-rust` and `laravel-rust-database` in `Cargo.toml` together (they must match), then run `cargo update -p laravel-rust -p laravel-rust-database`.
3. Run `cargo fmt --all -- --check`, `cargo clippy --all-targets --features mysql -- -D warnings`, `cargo test --features mysql` and `cargo test` (default build).
4. Record what changed in `CHANGELOG.md`.

Do not bump the pin without the full test set passing.
