# Changelog

All notable changes to TenancyPro (`laravel-rust-tenancy-pro`) are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project aims to follow [Semantic Versioning](https://semver.org/) once it is released.

## [Unreleased]

First development series, working towards 0.1.0 (`Cargo.toml` already declares `version = "0.1.0"`). Nothing has been published to crates.io yet. Each entry names its module and test file; paths were checked to exist on 2026-12-21.

### Changed

- `PgRoleSettings::with_schema` now refuses `information_schema` and any `pg_`-prefixed name (new `PgIdentifierError::ReservedSchema`, `validate_pg_schema`). `IssueRequest` is no longer `Clone`, so one approval cannot issue several tokens. `ModuleAssignments::enable` docs state that the caller must run `seeding::on_modules_enabled`.

### Added

**Core**
- Tenant domain normalization and exact central-domain check: `src/domain/`, tests `src/domain/tests.rs`, `tests/prop_host.rs`.
- Tenant identity and status: `src/tenant.rs`; `Secret` redaction (passwords print as `[redacted]`): `src/secret.rs`.
- Registry with bounded, time-limited cache, negative cache and epoch-guarded invalidation: `src/registry.rs`, tests `src/registry/tests.rs`.
- `TenantScope`, required by tenant-owned repositories so isolation fails closed by construction: `src/scope.rs`, tests `src/scope/tests.rs`, compile-fail cases `tests/ui/`, `tests/scope_compile.rs`.
- `TENANCY_PRO_*` configuration validated at boot: `src/config.rs`.
- Typed per-tenant settings (`get_as`, `get_as_or`, `set_as`; `SettingsError::Decode` never shows the stored value): `src/tenant_settings.rs`, tests `src/tenant_settings/tests.rs`.
- Lifecycle events on `create_tenant`, `drop_tenant` and `purge`: `src/lifecycle.rs`.

**Database and drivers**
- Central schema as framework migrations: `src/database/migrations/`; modules, route visibility and seeders: `src/modules.rs`, `src/assignments.rs`, `src/seeding.rs`.
- Per-tenant connection routing with a bounded pool budget (idle and LRU eviction; leased pools never evicted): `src/pool/`, tests `src/pool/tests.rs`, `src/pool/concurrency_tests.rs`.
- Database mode, central by default with an optional dedicated database per tenant: `src/database_mode.rs`, tests `tests/database_mode.rs`.
- Per-tenant MySQL users (ADR-0005; host defaults to `localhost`): `src/mysql/user.rs`, `src/mysql/account.rs`, tests `src/mysql/user/tests.rs`, `tests/tenant_user.rs`. The live canary passed on MySQL 8.4.
- SEC-M2 account host: stored in `tenants.db_user_host`; `tenant:drop` drops exactly that `user@host` and refuses an invalid stored host before any `DROP`; `tenant:create` refuses when `u_<db>` exists at any host: `src/mysql/admin/remove.rs`, tests `src/mysql/admin/remove/account_tests.rs`.
- Postgres role per tenant (ADR-0010, feature `postgres`, opt in): deterministic `tr_<db>` login role (63-byte limit, hashed when longer), `CONNECT` plus `SELECT/INSERT/UPDATE/DELETE` and sequence use in one schema, no `TEMPORARY`, `CREATE` or grant option; password generated in Rust, server receives only the SCRAM-SHA-256 verifier, returned once as a `Secret`; failure after `CREATE ROLE` revokes and drops; `drop_tenant_role` refuses a non-generated stored name. Modules `src/postgres/role*.rs`, `src/postgres/scram.rs`, tests `src/postgres/tests_roles.rs`, `src/postgres/tests_roles_drop.rs`. New optional dependencies `hmac`, `sha2`, `base64` (already in `Cargo.lock`).
- SQLite tenant connections (ADR-0009): `src/sqlite/`, tests `src/sqlite/tests.rs`, `tests/sqlite_isolation.rs`. Windows device names (CON, nul, COM1) are refused as file names.

**Request path**
- Resolvers by domain, path segment or header with a header trust policy: `src/resolver.rs`, tests `tests/resolver_headers.rs`.
- Resolver query-string and origin strategies: `src/resolver/query.rs`, `src/resolver/origin.rs`, tests `tests/resolver_query.rs`, `tests/resolver_origin.rs`.
- Request cache for resolved tenants: `src/middleware/resolution.rs`, tests `src/middleware/resolution/cache_tests.rs`.
- Tenant-only, central-only and universal route groups: `src/routes/groups.rs`; per-tenant homepage: `src/site.rs`, tests `tests/site_http.rs`, `tests/site_isolation.rs`.

**Isolation** (ADR-0004, `docs/ISOLATION.md`)
- Queues `src/queue.rs`, cache `src/cache.rs` (Redis behind the `redis` feature), sessions `src/session.rs`, storage with path-traversal prevention `src/storage.rs`, logging `src/logging.rs`, broadcasting `src/broadcasting.rs`, mail `src/mail.rs`.
- Isolation suite `tests/isolation.rs` with `tests/isolation/` (72 tests passing).

**Commands**
- `tenant:migrate`, `tenant:migrate-status`, `tenant:seed` (`src/commands/tenant_seed.rs`), `tenancy:check`; lifecycle `tenant:create`, `tenant:list`, `tenant:show`, `tenant:drop` (`src/commands/tenant_admin.rs`, `src/commands/tenant_delete.rs`; tests `tests/commands_admin.rs`, `tests/admin_ops.rs`).
- Optional `tenant:create --password-file`: required only with `--username`, refused without it; with neither, the default user or a generated limited per-tenant user is used (security review M6).
- `tenancy:server-list`, `tenancy:server-show`, `tenancy:server-status` over a `ServerDirectory` port; read only, never print a credential (SERVER-CMD-001): `src/commands/server_admin.rs`, tests `src/commands/server_admin/tests.rs`. No `server-reload`: nothing is cached.
- `tenant:backup` and `tenant:restore`: `src/ops/backup.rs`, `src/ops/restore.rs`, tests `tests/backup_restore.rs`, `tests/backup_isolation.rs`. A collision never deletes an existing backup; backup paths reject backslash and colon.
- Backup option file: the password reaches `mysqldump` and `mysql` through a private `--defaults-file` (0600 on Unix, current-user ACL on Windows, removed after the run), never `MYSQL_PWD` or argv: `src/ops/backup/option_file.rs`, tests `src/ops/backup/tests/defaults_file.rs`.
- Restore scanner hardening, including refusing `--` followed by a bare CR unless CRLF: `src/ops/restore/scan.rs`, tests `src/ops/restore/tests/refusals.rs`, `src/ops/restore/tests/regressions.rs`.
- Impersonation audit (start and stop with tenant id and actor, never the token, through an app-supplied sink): `src/impersonation/audit.rs`, tests `src/impersonation/audit_tests.rs`. Issuing or redeeming an impersonation or handoff token for a non-servable tenant is refused (`TenantNotServable`): `src/impersonation/decide.rs`, `src/handoff.rs`, tests `src/impersonation/status_tests.rs`, `src/handoff_tests.rs`.

**Examples and live test suites**
- Example application `examples/basic` (test `examples/basic/tests/run.rs`).
- Live suites, which need a real database and are ignored or gated by default: `tests/central_migrations_live.rs`, `tests/mysql_integration.rs`, `tests/concurrency.rs`, `tests/tenant_user.rs`, `tests/backup_live.rs`. `tests/postgres_canary.rs` is written but has not been run.

**Quality gates and docs**
- MSRV 1.99, `cargo-deny` policy, GitHub Actions CI (fmt, clippy, tests, Redis build, supply chain, fuzzing, PostgreSQL and SQLite clippy and tests), property tests and a host-normalization fuzz target.
- Guides, brand kit and a GitHub Pages docs site; `docs/GUIDE.md` and `docs/LOGIC.md` aligned with the `examples/basic` run (DOC-003); command parity table in `docs/COMMANDS_PARITY.md`.

### Changed
- Renamed the project from AF-MultiTenancy / AF-Tenancy to **TenancyPro**: crate `laravel-rust-tenancy-pro`, `TENANCY_PRO_` environment prefix, repository `rahee554/LaravelRustTenancyPro`.
- `Cargo.toml` metadata: homepage, `exclude` list, `mysql` keyword and `database` category.
- Impersonation tokens come from `laravel-rust-core` 0.4.0 `str::try_random` through a new optional direct dependency `laravel_core` (already in `Cargo.lock`).
- Settings store methods are `async fn`.
- PostgreSQL TLS default is `Require` (was `Prefer`).
- Request-cache invalidation after a tenant change is the caller's job (documented).
- `tenants.status` default covered by `status_defaults_to_inactive` (L7).

### Breaking
- `queue::restore_tenant` is now `pub(crate)` (security review L4). Outside code gets a tenant context only through `queue::run_in_tenant` or the framework request and worker paths. Tests now use `run_in_tenant(Some(id), policy, loader, |ctx| async move { ctx })`.
- `IssueRequest::new`, `handoff::request` and `RedeemRequest.tenant` take a `Tenant` instead of a `TenantId`.
- IMPERSONATE-001: `IssueRequest::new(AdminAuthorization, guard)` and `handoff::request(HandoffAuthorization, guard)` replace the `(tenant, user_id, guard)` forms; `IssueRequest::started_by` is removed (the approved actor is recorded). `impersonation::decide` and `audit::record_start` are now crate-internal: redeem an impersonation with `impersonation::accept` then `impersonation::finalize_redeem`, whose audit sink returns a `Result`. New `IssueError::NotCentralDomain` and `IssueError::NotAuthorized`.
- `ToolCommand` has a new `client_password` field; struct-literal construction must set it.

### Security
- Credentials never appear in `Debug`, `Display`, logs or serialized output.
- An unmatched request gets 404 with no silent central-database fallback; `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` is off and strict mode refuses it.
- Mail: comma-separated sender or recipient refused; IPv4 literal hosts refused by the SSRF check (SEC-LOW-HOSTS, in review): `src/mail/policy.rs`, `src/mail/validate.rs`.
- Signed URLs: SIGNED-URL-001 acceptance complete: `src/signed.rs`.
- Impersonation (IMPERSONATE-001, in review): no token is issued without the application's central-admin policy approving it on a central domain (`src/impersonation/authorization.rs`), and no impersonation sign-in is returned unless the start audit record was written; a failed audit write refuses the sign-in (`src/impersonation/redeem.rs`). Tests `src/impersonation/authorization_tests.rs`, `src/impersonation/redeem_tests.rs`, `src/handoff_tests.rs`.
- Per-tenant MySQL and Postgres accounts, and backup option file, as listed under Added.

### Verification status (2026-12-21)
- Real runs: `cargo fmt --all -- --check` clean; clippy `-D warnings` clean with `mysql`, `postgres`, `sqlite`; `--features mysql --lib` 558 passed, 2 ignored (live MySQL); all 24 integration files pass under `mysql` one at a time; sqlite lib 391 and `sqlite_isolation` 8; `postgres --lib` 538 passed, 1 ignored; default `--lib` 387; the Laravel Rust 0.4 test app passes `cargo check`.
- Run tests in pieces with `scripts/test-pieces.sh`: a full `cargo test` stalled linking 24 binaries.
- In review: SEC-H1-ADMIN-HOST, SEC-H2-SEED-TENANT-CONN, SEC-M5-REQUEST-CACHE, SEC-LOW-HOSTS, CMD-001, SQLITE-DRIVER-001. Owner decisions are in `docs/OWNER-DECISIONS.md`.

### Known limits and not yet built
- Coverage percentages have not been measured.
- Postgres live canary (`tests/postgres_canary.rs`) written, not run.
- `mysqldump` live round trip not run (tools missing).
- BACKUP-001 is not accepted: blocked on an owner question.
- API-token isolation is not built.
- Settings round trip, a central-row seeding canary and refusal of tenant mail found on a central queue still need live MySQL.
- `tenant:activate` and `tenant:suspend` are in progress (`src/commands/tenant_status.rs`); activate and suspend lifecycle events are pending.
- HTTP resolver middleware wiring (RESOLVER-002-F1) and uniform 404 for unknown host, suspended and unprofiled tenant are not verified end to end.
- Per-tenant log isolation is an open owner question (ADR-0004 currently tags logs).
- Pool stress tests need a Docker daemon.
