# Installation

This guide takes a Laravel Rust application from nothing to a running tenant-aware setup. It uses the crate from crates.io, version `0.1.0-beta.1`.

## 1. Requirements

| Need | Version | Check |
|---|---|---|
| Rust toolchain | 1.99 or later (edition 2024) | `rustc --version` |
| Laravel Rust framework | `laravel-rust` 0.5.0 (pulled in by the crate; the crate targets 0.5.0) | `Cargo.lock` |
| MySQL | any version your framework supports | connect with your client |
| Docker Desktop | optional, for the MySQL tests only | `docker info` |

The crate works without MySQL for the core parts (domain rules, identifiers, secrets, the module catalog). The framework integration needs the `laravel` feature.

## 2. Add the crate

Put the crate next to your application, then depend on it by path:

```toml
[dependencies]
laravel-rust-tenancy-pro = { version = "0.1.0-beta.1", features = ["mysql"] }
```

Feature choices:

| Feature | Builds |
|---|---|
| *(none)* | the framework-independent core only |
| `laravel` | the framework integration (provider, config, migrations, middleware) |
| `mysql` | `laravel`, plus the MySQL driver |
| `redis` | `laravel`, plus Redis for the `tenant` cache store (`TENANCY_PRO_CACHE_BACKEND=redis`) |
| `postgres` | `laravel`, plus the framework PostgreSQL driver. Compiled and tested: the live canary passed on PostgreSQL 16 (2026-12-21) |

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
| `TENANCY_PRO_RESOLVER` | `domain` | `domain`, `subdomain`, `path`, `header`, `query` or `origin`; pass `resolver_kind()` and the header name to `resolver::build(kind, header_name)`, or use `resolver::build_with` for the base domains and reserved names |
| `TENANCY_PRO_BASE_DOMAINS` | empty | required by `subdomain`; see "Tenants by subdomain or path" in [GUIDE.md](GUIDE.md#tenants-by-subdomain-or-path) |
| `TENANCY_PRO_RESERVED_NAMES` | empty | extra reserved names for `subdomain` and `path` |
| `TENANCY_PRO_RESERVED_NAMES_REPLACE` | `false` | the list replaces the default reserved names |
| `TENANCY_PRO_POOL_MAX_CONNECTIONS` | `3` | connections one tenant pool may open |
| `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` | `300` | connections all tenant pools may open together |
| `TENANCY_PRO_MAX_ACTIVE_POOLS` | `100` | tenant pools open at once |
| `TENANCY_PRO_POOL_IDLE_TIMEOUT` | `300` | seconds before an idle pool closes |
| `TENANCY_PRO_POOL_ACQUIRE_TIMEOUT` | `10` | seconds the driver waits for a free connection in one tenant's pool, then the query fails |
| `TENANCY_PRO_CACHE_BACKEND` | unset | what the `tenant` and `central` cache stores use: `memory`, `database` or `redis`. Checked at boot |
| `TENANCY_PRO_TENANT_CACHE_STORES` | empty | more cache stores used with `TenantCache`, cleared when a tenant id is used again. An unknown name stops the start |
| `TENANCY_PRO_CACHE_WORKER_KEYS` | `false` | `true` lets queue workers keep their own keys in the central entries of the `tenant` store |
| `TENANCY_PRO_CACHE_TTL` | `300` | seconds a resolved tenant stays cached |
| `TENANCY_PRO_NEGATIVE_CACHE_TTL` | `60` | seconds an unknown host is remembered |
| `TENANCY_PRO_CACHE_MAX_ENTRIES` | `10000` | tenant entries the cache may hold |
| `TENANCY_PRO_DATABASE_IDENTITY` | `false` | `true`: a tenant uses only a database that is marked as its own; `tenant:mark` marks the tenants you had before |
| `TENANCY_PRO_REGISTRY_KEY` | unset | needed for the database server registry (`mysql`): a random value of at least 32 characters, the same in every process, that seals the server records; see "Put tenants on another database server" in [GUIDE.md](GUIDE.md). Not checked at boot |

These variables are read by the backup commands directly (`src/commands/backup.rs`), not by `TenancyConfig`, so boot does not validate them:

| Variable | Default | Meaning |
|---|---|---|
| `TENANCY_PRO_BACKUP_DIR` | `storage/tenants/<id>/backups/` | one existing directory for the backups of all tenants; the default is on the same disk as the data |
| `TENANCY_PRO_MYSQLDUMP` | `mysqldump` on `PATH` | path of the dump tool |
| `TENANCY_PRO_PG_DUMP`, `TENANCY_PRO_PG_RESTORE` | `pg_dump`, `pg_restore` on `PATH` | paths of the PostgreSQL tools |
| `TENANCY_PRO_MYSQL` | `mysql` on `PATH` | path of the client used by restore |
| `TENANCY_PRO_BACKUP_ROUTINES` | `false` | `true` makes backups hold stored routines, triggers and events |
| `TENANCY_PRO_BACKUP_TIMEOUT` | `1800` | seconds one run of either tool may take before it is killed; at least 1 |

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

### Tenant domains and trusted hosts

Outside `local` and `testing`, the framework answers `400 Bad Request` to a host it does not trust, before tenancy runs. By default it trusts the host in `APP_URL` and its subdomains. Your tenants' domains decide what to set:

| Tenant domains | Setting in `with_middleware` |
|---|---|
| Subdomains of the `APP_URL` host | nothing |
| Subdomains of another domain | `middleware.trust_hosts(["example.com", "*.example.com"])`, central host included |
| Their own domains | `middleware.trust_hosts(["*"])`, with the two rules below |

With `["*"]` the framework checks no host, so the tenant resolver has to:

1. Use the `domain` resolver (`TENANCY_PRO_RESOLVER=domain`, the default). It answers 404 to a host that no tenant owns.
2. Bind every central route to a central host, with `route.domain("admin.example.com")` or `routes::central_only`. A central route without a host answers on every host. The links it builds, such as a password reset link, then carry whatever `Host` the client sent.

Two kinds of framework route also answer on every host then. Workflow resume links need a valid signature. Files on a public local disk are served on any host, so keep tenant files on a private disk.

Behind a proxy, let the proxy set `X-Forwarded-Host` itself and never pass on the one a client sent: the framework believes it from a trusted proxy. A request that carries the header twice with different values is refused.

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

`cargo test` without features runs the core tests. Tests that need a live server are `#[ignore]`d. Give them a disposable server only; they create and drop databases and accounts:

| Server | Setting | Tests |
|---|---|---|
| MySQL or MariaDB | `TENANCY_PRO_TEST_MYSQL_URL` | `--features mysql`: `mysql_integration`, `concurrency`, `central_migrations_live`, `agent_setup_wiring`, `backup_live`, `ops_backup` (the last two need `mysqldump` and `mysql` on `PATH`). Write the URL as `mysql://`, also for MariaDB, except for `agent_setup_wiring`, which needs `mariadb://` there |
| MySQL 8 | `TENANCY_PRO_TEST_MYSQL_URL` | `--features mysql`: `tenant_user` |
| PostgreSQL 13 or later | `TENANCY_PG_URL` | `--features postgres`: `postgres_canary`; `--features mysql,postgres`: `postgres_central_live` |
| Redis | `REDIS_URL` | `--features redis --lib cache::tests::redis`; `--features redis --lib cache::isolated::tests::live` |
| MySQL, MariaDB or PostgreSQL, for the `tenant` cache store | as above | `--features mysql,postgres --lib cache::isolated::tests::live` |

Run one with, for example, `cargo test --features mysql --test concurrency -- --ignored`.

## 6. Troubleshooting

| Symptom | Cause and fix |
|---|---|
| The application will not start and lists `TENANCY_PRO_*` problems | fix the listed values; they are checked at boot |
| `python` prints "Python was not found" (Windows, Axonloop tooling only) | use `py -3` in place of `python` |
| Docker tests fail with a missing pipe `dockerDesktopLinuxEngine` | start Docker Desktop, then retry |
| Every tenant route answers 404 | expected until an HTTP resolver is added with `with_http` |
| Tenant domains answer 400 in production but work locally | the framework does not trust the host; see [Tenant domains and trusted hosts](#tenant-domains-and-trusted-hosts) |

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
2. Change the `version` values of `laravel-rust`, `laravel-rust-database` and `laravel-rust-core` in `Cargo.toml` together (they must match), then run `cargo update -p laravel-rust -p laravel-rust-database -p laravel-rust-core`.
3. Run `cargo fmt --all -- --check`, `cargo clippy --all-targets --features mysql -- -D warnings`, `cargo test --features mysql` and `cargo test` (default build).
4. Record what changed in `CHANGELOG.md`.

Do not bump the pin without the full test set passing.

### Upgrading to laravel-rust 0.5

The crate targets `laravel-rust` 0.5.0. Upgrading from 0.4.0 takes these steps, checked against the 0.5.0 upgrade notes (`docs/upgrade.md`, section v0.5.0):

1. **Version bump.** Set `version = "0.5.0"` on both `laravel-rust` and `laravel-rust-database` in `Cargo.toml`, then run `cargo update -p laravel-rust -p laravel-rust-database`. The two versions must match.
2. **Job dispatch returns an `Option`.** `queue::dispatch(job).await` returns `Option<JobId>`, `queue::bulk` returns `Vec<Option<JobId>>`, and `queue::chain` returns `Option<ChainDispatched>`. `None` means a unique job was skipped because its lock was already held. Handle `None` wherever you store or return the ID. Code that ignores the value compiles unchanged.
3. **Lost connections are retried, including writes.** `Query::retry_on_lost_connection` is removed; delete each call. From 0.5.0 the framework reconnects and runs a query once more when the connection drops, for every query except cursors and queries inside a transaction. If the database committed the write before the connection dropped, the retry applies it a second time. For tenant code this means:
   - Protect writes that must not happen twice, such as creating a row that must be unique, with a unique index. The second insert then fails instead of duplicating.
   - Wrap a multi-statement write in a transaction. A transaction is not retried, so it fails once and the caller decides.
   - Do not rely on per-session state across a retried query, such as `GET_LOCK`, `SET SESSION` or advisory locks. The retry runs on a new connection.
   - Admin statements in the tenancy commands (for example `CREATE DATABASE` or `CREATE USER`) can apply twice. Check for the object before you create it, or run them once by hand after a failure.
4. **IPv6 network rate limits.** Guest limits and login throttling now count a whole IPv6 `/64` network together. IPv4 still counts per address. If you build your own limit keys from `request.ip()`, use `request.ip_network()` to match. Expect fewer independent buckets per IPv6 client.
5. **`APP_LOCALE`.** `config::app::App` gains `locale` and `fallback_locale`, read from `APP_LOCALE` and `APP_FALLBACK_LOCALE`; both default to `en`. Set `APP_LOCALE` in `.env` if your application needs a locale other than `en`. A struct literal of `App` that lists every field no longer compiles: add both fields, or fill the rest with `..App::from_env(env)`.
