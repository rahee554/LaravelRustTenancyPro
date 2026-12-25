# Pending verification

Changes listed here were checked with real runs on 2026-12-21, using the pieces script (`scripts/test-pieces.sh`). Results are recorded in the status section below.

Test names marked "(located by grep)" were found in the source but have not been run. Items marked "no named test" have no dedicated test yet; the full suite is the only check.

## Build environment

Follow the project rule in `CLAUDE.md`: all builds, target dirs and caches go to the shared Rust build root, never the repo or the system drive.

- PowerShell: run `. .\scripts\cargo-env.ps1` before any cargo command. This sets `CARGO_TARGET_DIR`, `CARGO_HOME`, `SCCACHE_DIR` and `TEMP` for the process.
- Bash: `CARGO_TARGET_DIR=<shared-root>/builds/tenancy-pro CARGO_HOME=<shared-root>/cargo CARGO_INCREMENTAL=1 RUSTC_WRAPPER= cargo <command>`, where `<shared-root>` is the build root set up for this machine
- Build incrementally. Do not run `cargo clean`. Do not wrap cargo in a short `timeout`. Run long jobs in the background.
- No `target/` folder may appear in the repo.

## Verification commands, in order

1. `cargo fmt --all -- --check`
2. `cargo clippy --all-targets --features mysql -- -D warnings`
3. `cargo test --features mysql`
4. `cargo test`
5. `cargo check --manifest-path examples/basic/Cargo.toml`
6. `cargo clippy --features postgres -- -D warnings` (PG-DRIVER-001 only)
7. `cargo test --features postgres` (PG-DRIVER-001 only)

## Checklist

### 1. Mail sender recipient check

- [x] **Files:** `src/mail.rs` (around line 122, and line 230), `src/mail/validate.rs` (`recipient_ok`, line 60), `src/mail/tests.rs`
- **Test:** `comma_list_sender_is_refused` (`src/mail/tests.rs`, line 117)
- **Result 2026-12-21:** verified. `--features mysql --lib` passed (558 passed, 0 failed); `mail_isolation` passed (4).
- **Change:** `recipient_ok` now gates the sender address and each recipient, so a comma-separated list is refused.
- **Risk:** Valid multi-recipient mail could be refused if `recipient_ok` is stricter than intended. Confirm the mail tests still pass for normal addresses.
- **Verify:** `cargo test --features mysql comma_list_sender_is_refused` then `cargo test --features mysql mail`

### 2. Origin port check via Domain::parse

- [x] **Files:** `src/resolver/origin.rs` (`parse_origin`, line 58), `src/resolver/tests.rs`
- **Tests:** `parse_origin_refuses_out_of_range_ports` (line 276), `parse_origin_accepts_only_serialised_web_origins` (line 256)
- **Change:** `parse_origin` validates the port through `Domain::parse`, so out-of-range ports return `None`.
- **Risk:** Origins with a default or unusual but valid port could be rejected. The accept test covers the normal case.
- **Verify:** `cargo test --features mysql parse_origin`
- **Result 2026-12-21:** verified by the lib run (558 passed, 0 failed).

### 3. Sentinel default check

- [x] **Files:** `src/database/fail_closed.rs` (`scoped_connection`, line 75; `application_default`, line 96), `src/database/fail_closed/tests.rs`, `src/database/mod.rs` (re-export)
- **Test:** `a_default_moved_off_the_sentinel_after_boot_is_refused` (`src/database/fail_closed/tests.rs`, line 88)
- **Change:** `scoped_connection` refuses when the application default connection has moved off `NO_TENANT_CONNECTION` after boot. The check is made with `application_default`.
- **Risk:** Two known costs. `application_default` runs on a short-lived thread for each call. It panics if called outside an app context. Check the thread cost under load before relying on it.
- **Verify:** `cargo test --features mysql a_default_moved_off_the_sentinel_after_boot_is_refused` then `cargo test --features mysql fail_closed`
- **Result 2026-12-21:** verified by the lib run (558 passed, 0 failed). The thread-cost risk is not measured and stays open.

### 4. Backup restore: refuse user variables

- [x] **Files:** `src/ops/restore/stmt.rs` (`USER_VAR`, line 54; check at line 218), `src/ops/restore/head.rs`, `src/ops/restore/tests/refusals.rs`, `tests/backup_restore_refusals.rs`
- **Note:** The path `tests/refusals.rs` does not exist. The integration test is `tests/backup_restore_refusals.rs`. The unit tests are in `src/ops/restore/tests/refusals.rs`.
- **Change:** A restore refuses a user or system variable (`@x`, `@@x`) in a CREATE statement or body.
- **Known gap (owner decision):** `SET x=@var` that reads from a saved variable is still accepted. Decide whether to refuse it.
- **Risk:** Restores with legitimate variable use may now be refused. The gap means the refusal is incomplete.
- **Verify:** `cargo test --features mysql backup_restore_refusals` then `cargo test --features mysql restore`
- **Result 2026-12-21:** verified by the lib run (558 passed, 0 failed). The known gap (`SET x=@var`) stays open for an owner decision.

### 5. SEC-M5 request-path cache

- [x] **Files:** `src/registry.rs`, `src/registry/tests.rs`, `src/registry/types.rs`, `src/cache/repository.rs`
- **Test:** `unknown_host_is_negative_cached_with_its_own_ttl` (`src/registry/tests.rs`, line 129, located by grep)
- **Change:** The request path resolves tenants through `TenantRegistry`, which caches positive and negative lookups, each with its own TTL.
- **Risk:** Stale negative entries could hide a newly added tenant until the TTL expires. Timing-based tests may be flaky under load.
- **Verify:** `cargo test --features mysql registry`
- **Result 2026-12-21:** verified by the lib run (558 passed, 0 failed).

### 6. PG-DRIVER-001: PostgreSQL driver and roles (postgres feature)

- [x] **Files:** `src/postgres/` (`connection.rs`, `identifier.rs`, `manager.rs`, `middleware.rs`, `mod.rs`, `retry.rs`, `routing.rs`, `sql.rs`), `src/postgres/tests.rs`, `src/postgres/tests_retry.rs`, `src/postgres/tests_routing.rs`
- **Change:** Adds a PostgreSQL database manager and roles behind the `postgres` feature. Not built with that feature.
- **Risk:** Feature-gated code may not compile with `--features postgres`, and the framework-independent core must still build without the feature. Check both.
- **Verify:** `cargo clippy --features postgres -- -D warnings` then `cargo test --features postgres`. Also run `cargo test` to confirm the default build still passes.
- **Result 2026-12-21:** verified. Clippy with `postgres` is clean. `--features postgres --lib` passed (538 passed, 1 ignored). The default build `--lib` passed (387 passed).

### 7. SERVER-CMD-001: read-only server commands

- [x] **Files:** `src/commands/server_admin.rs`, plus the `tenants:server-*` command wiring (`tenants:server-add`, `-list`, `-check`, `-trust`, `-remove`; the file header says all three are read-only)
- **Change:** Adds read-only commands that list and check the database servers TenancyPro knows about.
- **Risk:** Command registration may conflict with existing commands. Confirm the command names match the docs.
- **Verify:** `cargo test --features mysql commands` and `cargo test --features mysql server`. Run `cargo test --features mysql commands_admin` for the admin command tests.
- **Result 2026-12-21:** verified by the lib run and `commands_admin` (10 passed).

### 8. Tenant settings store

- [x] **Files:** `src/tenant_settings/store.rs` (`CentralSettingsStore`, line 62), `src/tenant_settings/validate.rs`, `src/tenant_settings/store/`
- **Change:** A central store for tenant settings, with get, put, forget and forget_all. The store uses row locks and shape checks.
- **Risk:** No named test was found for this store. Locking and transaction behaviour is untested. Review it with a MySQL integration test before relying on it.
- **Verify:** `cargo test --features mysql tenant_settings`. If that filter matches nothing, the full suite `cargo test --features mysql` is the only check.
- **Result 2026-12-21:** verified by the lib run (558 passed, 0 failed). The settings round-trip against a live MySQL server is still pending.

### 9. Lifecycle dispatch (not wired)

- [x] **Files:** `src/lifecycle/dispatch.rs` (`fire`, line 136)
- **Change:** Adds a dispatch function for tenant lifecycle events. It is not called from anywhere yet.
- **Risk:** Dead code until wired. No named test was found. Clippy may flag it as unused if it is not exported.
- **Verify:** `cargo clippy --all-targets --features mysql -- -D warnings` and `cargo test --features mysql lifecycle`
- **Update 2026-12-21:** Lifecycle events now fire on `create_tenant`, `drop_tenant` and `purge`. Verified by the lib run (558 passed, 0 failed). Activate and suspend events were added later (`src/ops/admin/status.rs`).

## Open plan tasks (updated 2026-12-24)

The crate targets `laravel-rust` 0.5.0. Results on 0.5.0 so far, on throw-away servers:

- 2026-12-24, features `mysql,sqlite`: 1059 passed, 0 failed, 14 ignored (the ignored ones need a live server).
- 2026-12-24, MariaDB 10.4: `mysql_integration`, `central_migrations_live`, `backup_live`, `ops_backup`, `concurrency` and the live test of `agent_setup_wiring` passed.
- 2026-12-25, MySQL 8.4.13: the same suites, plus `tenant_user` (one tenant's database user cannot read another tenant's database), passed.

These runs were made before the per-tenant folder, SQLite and PostgreSQL backups and the package-owned test page were added. The full set has to run again on the final code, for every feature.

Open tasks in the AxonLoop plan, as of this update:

- [ ] **BACKUP-001**: `tenant:backup` and `tenant:restore` are built; the restore check passed its security review (round 10, 2026-12-24). Waits for the owner's answer to Q-0009 before it can close.
- [ ] **BACKUP-001-F1**: backup audit fixes (follow-up of BACKUP-001).
- [ ] **PG-LIVE-001** and **PG-LIVE-001-F**: live PostgreSQL run of the `postgres` driver and roles. It passed on PostgreSQL 16 on 2026-12-21 and again on 2026-12-23 after the undo fix (recorded in `docs/TESTING.md`). It is not yet re-run on `laravel-rust` 0.5.0, and the CI run is still open.
- [ ] **OPS-002**: tenant backup, restore and scheduled deletion. The live test `tests/ops_backup.rs` passed on MariaDB 10.4 on 2026-12-24; waits for the final verification in the plan.
- [ ] **SEC-LOW-CREDS**, **SEC-M3-BACKUP-ENDPOINT** and **SEC-M4-RESTORE-QUALIFIED**: finished as part of the backup work; they close with BACKUP-001.
- [ ] **LIVE-CANARY-MYSQL-CI-001**: the live MySQL and PostgreSQL tests as a GitHub job. The job has never run; it needs a pushed branch.

Live runs in the table below were done against a throw-away server (MariaDB 10.4.32), not the owner's MySQL data.

## Status as of 2026-12-21

Each item below is one of three states: **verified**, **pending live**, or **in progress**. Only "verified" has evidence from a real run.

### Verified (real runs, 2026-12-21)

- [x] `cargo fmt --all -- --check` is clean.
- [x] `cargo clippy --all-targets -D warnings` is clean with `--features mysql`, `postgres` and `sqlite`.
- [x] `--features mysql --lib`: 558 passed, 0 failed, 2 ignored (live MySQL).
- [x] All 24 integration test files pass under `mysql`, run one at a time through `scripts/test-pieces.sh`.
- [x] `--features sqlite`: lib 391 passed; `sqlite_isolation` 8 passed.
- [x] `--features postgres --lib`: 538 passed, 1 ignored.
- [x] Default build (no features) `--lib`: 387 passed.
- [x] A Laravel Rust 0.4 test app that uses this package by path passes `cargo check`.
- [x] Fixes made in this round: SQLite refuses Windows device names (CON, nul, COM1); the restore scanner refuses `--` followed by a bare CR unless it is a CRLF; CI gained PostgreSQL and SQLite clippy and test steps.

### Pending live (needs Docker and a MySQL server)

- [x] The ignored live MySQL tests (TEST-001, TEST-002, FEAT-004-F3): passed on MariaDB 10.4 on 2026-12-24.
- [ ] The tenant settings round-trip against a live MySQL server.
- [ ] A central-row canary for seeding (FEAT-008-F, H2).
- [ ] Refusing tenant mail found on a central queue.
- [x] The access-denied canary for the per-tenant database user (ISO-DBUSER-001): `tests/tenant_user.rs` live test passed on MySQL 8.4.

### Finished since

- [x] `tenant:activate` and `tenant:suspend` commands, run live on MariaDB 10.4 on 2026-12-24.
- [x] Activate and suspend lifecycle events (see item 9).
- [x] The shared host parser with the IPv4-literal refusal (SEC-LOW-HOSTS).

### Owner decisions

Recorded in the project plan. None of them is a verification result.
