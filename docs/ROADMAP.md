# Roadmap

Status of every task, read from `plan.md` (generated from the AxonLoop plan) and checked against `src/` on 2026-12-20. Nothing is marked done unless its acceptance checks passed and its reviews met the quorum. "Done" means done in the plan; whether the code is tested against a live database is stated separately in [TEST-COVERAGE.md](TEST-COVERAGE.md).

## Done (27 entries)
- **Domain normalization and central-domain check** (FEAT-001): tenant hosts are normalized and matched exactly.
- **Tenant identity, status and secret redaction** (FEAT-002): `TenantId`, `TenantStatus`, `Secret`.
- **Tenant registry** (FEAT-003): bounded, time-limited cache with explicit invalidation and an invalidation epoch.
- **Central schema** (FEAT-004): `tenants`, `domains` and `tenant_modules` as framework migrations. Not run on a live MySQL yet (FEAT-004-F3).
- **Module assignments and route visibility** (FEAT-005).
- **Per-tenant connection routing and pool budget** (FEAT-006).
- **Tenant migration and status commands, first slice** (FEAT-007), against a backend you supply.
- **Module seeders with first-enable hook** (FEAT-008).
- **Security review** of identifiers, secrets and fail-closed paths (SEC-001).
- **Isolation design** (ARCH-002, ADR-0004) and its implementation tasks: queues (ISO-QUEUE-001), route groups (ISO-API-001), cache keys (ISO-CACHE-001), sessions (ISO-SESSION-001), storage (ISO-STORAGE-001), logging (ISO-LOG-001), broadcasting (ISO-BROADCAST-001), tenant scope type (ISO-SCOPE-001).
- **Per-tenant homepage** (SITE-001).
- **Uniform 404 end to end** (SITE-001-F1): unknown host, suspended tenant and unprofiled tenant return identical responses (`tests/site_http.rs`).
- **Database mode**, default or dedicated (DBMODE-001, ADR-0006): the logic exists; the column exists and `tenant:create` stores the mode, but default mode cannot be served (not wired into `TenantConnection`).
- **Redis cache keys** with namespace isolation (CACHE-REDIS-001): the live Redis test is `#[ignore]`d.
- **Header resolver trust policy** and response headers (RESOLVER-002).
- **Package quality gates** (PKG-QUALITY-001): MSRV, `cargo-deny`, `cargo-audit`, fuzz target, property tests, CI workflows.
- **Docs**: architecture and parity docs (ARCH-001), best practices (DOC-002), architecture refresh (DOC-004).
- **Security gates and fail-closed default** (SEC-LOW-GATES, SEC-M1-FAIL-CLOSED-DEFAULT): completed 2026-12-21.
- **Tenant mail without global mutation** (ISO-MAIL-001, ADR-0007): completed 2026-12-21. The tenant transport is a caller-supplied sink.
- **Tenant mail queues and configuration** (MAIL-QUEUE-001): completed 2026-12-21.
- **PostgreSQL driver and roles** (PG-DRIVER-001, `postgres` feature): completed 2026-12-21.
- **Signed URLs** (SIGNED-URL-001): completed 2026-12-21.
- **Reference deep audit** (REF-AUDIT-001): completed 2026-12-21; see `docs/REF-AUDIT.md`.
- **Laravel Rust 0.4.0 verification** (REL-VERIFY-LARAVEL-040): completed 2026-12-21.
- **Lifecycle events** (EVENTS-001): fire on create, drop and purge. Activate and suspend events are still open.
- **Typed tenant settings** (SETTINGS-001): `get_as`, `get_as_or` and `set_as`. The live MySQL round-trip is still pending.

## Running
- **Per-tenant backup and restore commands** (BACKUP-001): `tenant:backup` and `tenant:restore` are built; the restore check passed its security review on 2026-12-24 (round 10). The plan waits for the owner's answer to Q-0009 before it can close the task and its follow-up BACKUP-001-F1.
- **Tenant backup, restore and scheduled deletion commands** (OPS-002): built, tested and reviewed; scheduled deletion is stored in the central table `tenant_deletions` (`src/ops/delete/sql.rs`). The live test passed on a MariaDB 10.4 server on 2026-12-24. Waits for the final verification in the plan.

## Planned
- **Example Laravel Rust application** (EXAMPLE-001). `examples/basic` boots the provider only.
- **README and command reference** from verified behaviour (DOC-001).
- **Cross-tenant canary isolation suite** (ISO-TEST-001): one test per isolated resource that tries to read another tenant's data.
- **Final pass on GUIDE.md and LOGIC.md** against the finished crate (DOC-003).
- **Tenant lifecycle commands** (CMD-001): `tenant:create`, `list`, `show`, `drop`, `migrate-status` exist in `src/commands/tenant_admin.rs`; the task is not closed in the plan.
- **Detailed CHANGELOG** for every feature added so far (CHANGELOG-002).
- **Backup audit fixes** (BACKUP-001-F1).

## Implemented, not yet live-tested
These are built and covered by unit tests, but no live server run has happened.
- **Per-tenant database user** with grants limited to the tenant's database (ISO-DBUSER-001, ADR-0005 accepted, opt in, account host `localhost` by default): the code is in `src/mysql/`. The access-denied canary (`tests/tenant_user.rs`, live part `#[ignore]`d) passed against MySQL 8.4.

## Blocked
- **Real MySQL integration tests** on a disposable container (TEST-001; needs Docker Desktop).
- **Concurrency and pool-limit stress tests** (TEST-002): in-process checks exist; the MySQL run is pending.
- **Central migrations against a live MySQL** (FEAT-004-F3).
- **Compatibility check against the latest `laravel-rust`** on every verify run (COMPAT-001): `scripts/check-framework-version.sh` exists; CI wiring is not done.
- **Test every public module**: coverage gate and gap list (TEST-ALL-001; needs the coverage build).
- **Wire the resolver into the HTTP layer with the peer address** (RESOLVER-002-F1 and RESOLVER-002-F1-F1): `InitializeTenancy` exists, but the code reads the peer from `ConnectInfo` and gates header, query and origin on a trusted proxy; only the build and test evidence is blocked.

## Status updates (2026-12-21)
Real runs on 2026-12-21, through `scripts/test-pieces.sh`: `--features mysql --lib` 558 passed, 0 failed, 2 ignored; all 24 integration test files pass under mysql; `--features sqlite` lib 391 passed; `--features postgres --lib` 538 passed, 1 ignored; default `--lib` 387 passed. fmt and clippy are clean. Live MySQL tests have not run.
- **Still in progress:** `tenant:activate` and `tenant:suspend`; activate and suspend lifecycle events (EVENTS-001).
- **In review:** SEC-H1-ADMIN-HOST, SEC-H2-SEED-TENANT-CONN, SEC-M5-REQUEST-CACHE, SEC-LOW-HOSTS, BACKUP-001, CMD-001, SQLITE-DRIVER-001.
- **Covered by the lib run (no live MySQL):** the mail comma-list refusal, origin port check, sentinel default check, restore user-variable refusal, PostgreSQL TLS default, typed settings and lifecycle events on create, drop and purge.
- Owner decisions are in [OWNER-DECISIONS.md](OWNER-DECISIONS.md). Test status is in [PENDING-VERIFY.md](PENDING-VERIFY.md).

## Not in scope yet
- Publishing to crates.io. Requires explicit owner authorization.
- PostgreSQL and SQLite drivers (the design allows them; no driver is built).
- Redis-backed registry invalidation across instances.
- Deployment tooling for dedicated instances.
- A MySQL implementation of `TenancyBackend`, `TenantLoader`, `TenantAdmin` and `TenantConnections`: not on the plan yet. The crate defines these ports; applications implement them.
- Most PHP commands (installer, health, doctor, PWA, SEO, FastPanel, tinker, workers, and so on): see [COMMANDS_PARITY.md](COMMANDS_PARITY.md).
