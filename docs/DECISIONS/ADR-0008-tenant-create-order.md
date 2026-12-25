# ADR-0008: tenant create order, rollback and scheduled deletion

Status: accepted. Tasks: CMD-001, OPS-002.

## Context

`tenant:create` used to call one opaque port method. Whether the tenant row or the database came first was left to each application, so a failure could leave a database with no tenant row (an orphan no command can reach) or a row with no database. CMD-001 failed review three times on this.

## Decision: create order

`ops::admin::create_tenant` drives the steps. The `TenantAdmin` port implements one step per method and nothing more.

1. Validate (id, domain, database name) and refuse: central database, duplicate id, domain or database. No write happens before this passes.
2. `reserve`: insert the tenant row, status `inactive`, provisioning marker set. The store enforces unique id, domain and database atomically.
3. `database_exists`, then `create_database` (skipped when the database exists and the row is being resumed).
4. `migrate_database`: tenant migrations; safe to repeat.
5. `finish_create`: clear the provisioning marker. The tenant stays `inactive`; an operator activates it.

The row is written first, so a database is never created without a row that names it.

## Rollback

A failure after `reserve` rolls back in reverse, and only what this call made:

- The database is dropped (`drop_database`, idempotent) only if this call created it, which means its `create_database` returned success. A database that already existed is never dropped.
- A failed `create_database` never drops: the failure may be "database exists" (MySQL 1007) for a database someone else created between the existence check and the create, and dropping it would be data loss. The command asks `database_exists`: if the database does not exist, nothing was made and the row is released as usual. Otherwise (it exists, or the check fails) the database and the provisioning row are both kept and reported as leftovers; the operator checks who made the database before running `tenant:drop`.
- The row is released (`release`) only if this call reserved it, and only after the database drop succeeded. If the drop fails the row is kept so `tenant:drop` can still reach the database.
- (2026-12-25) Two runs of one create may overlap: a second one resumes the row while the first still works. So the drop runs while the tenant's row is locked in a central transaction, and only when the row is still provisioning; the `DROP DATABASE` goes over another connection, because it commits its own. The dropped database is taken out of the row in the same transaction, and `finish_create` refuses a dedicated tenant whose row does not record a made database.
- The error is `AdminError::CreateFailed { step, cause, leftovers }`. `leftovers` is empty after a complete rollback and otherwise names each remnant (`database x`, `row for tenant y (provisioning)`). The text says "rolled back, nothing left" or "rollback incomplete, left behind: ...".

Operator cleanup of any leftover: the row is listed and shown as `inactive`, and `tenant:drop <id> --confirm=<id> --now --no-backup` removes it, dropping the database first (already gone is fine) and the row second. Tests: `tests/admin_ops.rs` (each step's failure and rollback), `tests/commands_admin.rs` and `tests/commands_admin_rollback.rs` (console: failure after the database step, kept row listed, shown and dropped).

## Retry and idempotence

- After a complete rollback nothing remains; the same command starts from scratch.
- A row still marked provisioning, with the same domain and database, is resumed by the same `tenant:create`: the existing database is reused (and not dropped on a later failure), migrations are repeated, the marker is cleared. Any other existing row is a duplicate (`already exists`).
- A resumed run never releases the row; it reports leftovers instead.
- A resumed run goes on where the row says. A `--host` or `--server` that names another server than the stored one is refused (`AdminError::OtherServer`) before anything is written.

## Secrets and exit codes

- The password is a `Secret`. Port errors are redacted of the password text before they reach `CreateFailed`; ports must still never include it or a connection string.
- Any refusal or failure returns an error, so the process exits non-zero. Success prints `Created tenant: <id> (status inactive)`.
- Failed create prints a next step that names the tenant id and commands only.

## `tenant:drop`

(2026-12-25) Without `--now` it drops nothing and prints the `tenant:schedule-drop` command. With `--now` it makes a backup first, and a failed backup stops the drop; `--no-backup` skips it. The database of a tenant whose create never recorded one of its own (MySQL `provisioning = 1`, SQLite without the `.creating` file) is left alone: it may be somebody else's.

Otherwise unchanged: needs `--confirm=<id>` equal to the id; refuses unknown, active and central-database tenants before any write; port drops the database first, then the record; rerun is safe.

## Scheduled deletion (OPS-002)

`ops::delete`, commands `tenant:schedule-drop` and `tenant:purge-due`.

- `tenant:schedule-drop <id> --confirm=<id> [--days=N]` records a purge time (1 to 3650 days, default 30) in the `DeletionSchedule`: the central table `tenant_deletions` with the MySQL backend (`SqlDeletionSchedule`), or one the application registers. Its row goes with the tenant record, so a new tenant with the same id has no schedule; activating a tenant removes it too. It needs the same refusals as `tenant:drop` and drops nothing. `--cancel` removes the schedule.
- `tenant:purge-due` is a dry run by default. `--execute` re-reads every due tenant, then: the schedule itself (also again right before the drop: cancelled or moved => skipped); active => skipped and schedule cancelled; unknown => schedule cleared; central database => skipped; otherwise run the before-drop hook, then `TenantAdmin::drop_tenant`, then clear the schedule.
- The hook is a backup through the existing `backup_tenant` (needs `TENANCY_PRO_BACKUP_DIR`, `TenantConnections`, `ProcessRunner`). A failed backup means that tenant is not dropped and stays scheduled. After a drop that failed half way the database may be gone, so the backup of a rerun fails: finish with `tenant:drop <id> --confirm=<id> --now --no-backup`. `--no-backup` is the explicit opt-out.
- (2026-12-25) `MysqlTenantAdmin` reads the `tenant_deletions` row again inside the drop's transaction, after it has locked the tenant's row. `cancel` takes the same lock first, so a cancel that returned is never followed by a drop. The hook holds the tenant's backup lock until the drop has returned.
- One tenant's failure does not stop the others; the command exits non-zero if any failed. The central database is never touched: only `drop_tenant` of a non-active, non-central tenant runs.
