# ADR-0012: copy a tenant, and convert a tenant to another database engine

Status: **proposed** (task TENANT-CONVERT-001). Part A points 1 to 4 and 6 are written (MOVE-001, see "As built" below); not compiled or run yet. The rest is design only. Extends ADR-0004, 0005, 0008, 0009 and 0010. Changes ADR-0009: the engine becomes a property of each tenant.

Written for: the engineers who implement and review it. Paths starting `src/` are this crate, read on 2026-12-25 while the SQLite and PostgreSQL backup work was in progress. Framework paths are `laravel-rust-database-0.5.0` (`db/`) and `laravel-rust-core-0.5.0` (`core/`). [S1] to [S12] are at the end.

## Context
The owner asked for a database copy, and for conversion between MySQL, PostgreSQL and SQLite.

- `tenant:copy` clones a tenant (its database, optionally its files) into a new tenant with a new id and domain.
- `tenant:convert --to=sqlite|mysql|mariadb|pgsql` moves an existing tenant to another engine.

**Can one application serve tenants on different engines today? No.** The engine is one value per process and is stored nowhere per tenant:

| Where | Today |
|---|---|
| `TenantEngine` (`src/middleware/engine.rs`) | `MySql`, `MariaDb` or `Sqlite`; no PostgreSQL. Its doc says it is "never read from the tenant record" |
| HTTP, queue, `tenant:seed` | one `TenantEngine` from `TenantConnection`, `TenantJobRuntime` or the container. PostgreSQL has a separate `PostgresTenantConnection` that the worker and `tenant:seed` do not know |
| `tenants` table, `TenantDatabase` | no engine column or field |
| `PoolBudget::acquire` | another engine for the same tenant is `EngineMismatch`, even when the pool is idle |
| `MysqlBackend` (`src/mysql/targets.rs`, `admin/`) | migrations, create, drop and users always go to the MySQL or MariaDB admin server |
| `BackupEngine` (`src/ops/tenant_backup.rs`) | one per process |
| Maintenance | engine-free, but only `InitializeTenancy` checks it. **Queue jobs and `tenant:seed` run during maintenance** |

So the engine per tenant (part A) comes first. Copy and conversion (part B) are built on it.

## Part A: the engine is a property of the tenant

**As built (MOVE-001).** Differences from the points below:
- The migration is `2026_01_01_000006_add_db_engine_to_tenants_table.rs` and adds only the column. `tenant_moves` gets a migration of its own with the work that uses it (slice 5).
- The pool rule is stricter than point 6. `EngineMismatch` is also given, before anything else, to a caller whose engine is not the stored one, so no custom sink can open a tenant on another engine. An idle pool of another engine is replaced only when the *stored* engine changed.
- Point 5: `TenantConnection`, `TenantJobRuntime` (so also `run_each`) and `tenant:seed` use `resolve`. Until the per-engine servers of point 7 exist, `MysqlBackend` refuses to migrate, create or drop a tenant that is not on MySQL or MariaDB. `BackupEngine` is still one per process and refuses a tenant stored on another engine.
- The provider registers a single `TenantEngine` only when there is exactly one, so code that asks for one engine finds none instead of the wrong one.

1. **Stored in `tenants.db_engine`**: nullable string (16), one of `mysql`, `mariadb`, `pgsql`, `sqlite`. It is a column and not a key in `data`, because it decides which server receives credentials. An unknown value is a `RowError`, never a default.
2. **Existing installs.** A new central migration, `2026_01_01_000006_add_tenant_engine_and_moves.rs`, adds the nullable column and the `tenant_moves` table (B5). `NULL` means "the application's default engine", so no row is rewritten and nothing changes until a tenant is converted. Deploy order: run the central migration, then deploy the new binary (it selects the new column) to every server and worker, and only then convert a tenant.
3. **`TenantDatabase.engine: Option<ConnectionEngine>`.** `TenantDatabase::new` leaves it `None`. This breaks struct literals (45 in 34 files of this repository, a mechanical edit), which ADR-0009 already foresaw. `ConnectionEngine` gets `as_str` and `FromStr`; no second enum is added.
4. **`TenantEngine::Postgres(PostgresConnectionSettings)`** (feature `postgres`), and in `src/middleware/engines.rs`:
   ```rust
   pub struct TenantEngines { /* the default and at most one other of each kind */ }
   impl TenantEngines {
       pub fn new(default: TenantEngine) -> Self;
       pub fn with(self, other: TenantEngine) -> Result<Self, EngineError>; // refuses a second of one kind
       /// The tenant's engine; `None` in the record is the default. Refuses one that is not configured.
       pub fn resolve(&self, database: &TenantDatabase) -> Result<&TenantEngine, EngineError>;
   }
   impl From<TenantEngine> for TenantEngines {}
   ```
   `TenantConnection::with_engine`, `TenantJobRuntime::with_engine` and the container take `impl Into<TenantEngines>`, so today's wiring still compiles. A tenant whose engine is not configured or not compiled in gets the fixed 500; its job fails. Nothing falls back.
5. **Callers that must use `resolve`:** `TenantConnection`, `TenantJobRuntime::job_engine`, `tenant:seed`, `MysqlBackend::config_for`, `tenant:migrate` and its status, `tenant:drop` and `tenant:purge-due`, and backup and restore (`BackupEngine` picked per tenant). The engine's own default host and port apply when the row has none; `TenantRow::server` must not give a PostgreSQL row port 3306.
6. **Pool budget.** `acquire` compares the tenant's settings (engine included) first. Changed settings and an idle pool: unregister and register again. Changed settings and a leased pool: `SettingsChanged` (503), as today. An older record of another place is refused in both cases, and after the pool was evicted (POOL-MOVED-RECORD-001, `src/pool/places.rs`). `EngineMismatch` stays for equal settings with a sink of another engine or directory, which is a wiring error.
7. **Console side: one `EngineServer` per kind**, registered by the application. It is the only code that knows an admin connection.
   ```rust
   pub trait EngineServer: Send + Sync {
       fn kind(&self) -> ConnectionEngine;
       fn check(&self) -> BoxFuture<'_, BackendResult<()>>;            // reachable, read only
       fn exists<'a>(&'a self, tenant: &'a TenantId, db: &'a DatabaseName) -> BoxFuture<'a, BackendResult<bool>>;
       fn create<'a>(&'a self, tenant: &'a TenantId, db: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>>;
       fn owner_config(&self, tenant: &TenantId, db: &DatabaseName) -> BackendResult<ConnectionConfig>;
       fn create_login<'a>(&'a self, tenant: &'a TenantId, db: &'a DatabaseName) -> BoxFuture<'a, BackendResult<TenantDatabase>>;
       fn drop<'a>(&'a self, tenant: &'a TenantId, stored: &'a StoredPlace) -> BoxFuture<'a, BackendResult<()>>;
   }
   ```
   - MySQL and MariaDB wrap `src/mysql/admin` and `create_limited_user`. PostgreSQL wraps `PostgresDatabaseManager`, `create_tenant_role` and `drop_tenant_role`. SQLite wraps `SqliteDirectory::create_folder` and `TenantFile::for_tenant`.
   - `StoredPlace` is engine, host, port, database, user and user host: no password.
   - `owner_config` is the admin connection's typed options with the database replaced. An admin connection configured by URL is refused, with a message that says so.
   - **Logins follow the existing ADRs.** PostgreSQL: a role per tenant, always (ADR-0010). MySQL: a user when `with_db_users` is on (ADR-0005). MariaDB: refused when `with_db_users` is on (current ADR-0005 rule), else the shared login.
8. **Migrations.** `run_locked` uses `GET_LOCK`, which only MySQL and MariaDB have. PostgreSQL uses `pg_try_advisory_lock` on a connection of its own; SQLite uses the tenant's `OperationLock`. PostgreSQL migrations run through `owner_config`, because the tenant role may not run DDL.
9. **Maintenance also stops jobs and seeders.** `TenantJobRuntime::with_maintenance(MaintenanceCache)`: a job of a tenant in maintenance is released (failed on `sync`); an unreadable table counts as maintenance. Each release uses up a try, so for a long conversion the operator pauses the workers; jobs that run out of tries are in `failed_jobs` for `queue:retry`. `tenant:seed`, `tenant:migrate` and `tenant:restore` refuse a tenant that has an open move (B5).

The central database stays on MySQL or MariaDB (`MysqlBackend`). Only tenant databases move.

## Part B: copy and conversion

**As built (MOVE-003 to MOVE-008).** The owner's order wins over the text below: create, clone, verify, change the central record, switch; the old database is kept until someone removes it. Code: `src/moves.rs`, `src/moves/` and `src/transfer/`. Differences from the points below:
- The states are `open`, `creating`, `verified`, `switched`, `done`, `cleaning`, `aborted`, `returning`, `back_switched`, `returned`, `discarding` and `discarded` (`src/moves/state.rs`). The order is code over a trait (`steps.rs`), and `model_tests.rs` runs it with a crash, an error, a lost answer, a late commit or another command at every call.
- A failure before the switch, and a repeated command after a crash, remove the half-made database and start again from nothing. A copy is not resumed in the middle.
- The new name always ends in `_v` and ten random characters. There is no `--database`: a database of that name can only be the move's own.
- `tenant_moves` holds the login of the database that is not in use, readable, as in `tenants` (ADR-0004, section 7). Going back needs it. It is wiped when that database is removed.
- There is a way back, `tenant:convert --back`. Without `--confirm` it prints the rows that would be lost. The old database is refused as a place to go back to only when it is gone.
- One database can be kept per tenant. The next move, `tenant:drop` and `tenant:purge-due` refuse until `tenant:discard-old` ran. It writes a backup first; there is no option to skip that.
- Servers per engine are `MoveServer` (`src/moves/server.rs`), not the `EngineServer` of part A7. A tenant on a server added with `tenancy:server-add` is refused as source and target.
- `tenant:copy --with-files` copies the original's `files` folder beside the new tenant's place before the switch, reads every file back, and renames it into place after the switch (`src/moves/files.rs`). Undoing a copy removes only that folder. Without the option the report says that no files were copied. The files part of `tenant:backup` (`src/ops/tenant_backup/scoped`) reads the same folder; its rules for links and names are the place to share code.
- `tenant:convert`, `--back` and `tenant:copy` do not begin unless visitors are stopped by maintenance (`src/moves/wired.rs`). `TenancyServiceProvider::with_http` wires that by itself (`src/request_path.rs`). For routes wired by hand the application registers their cache in the container and so vouches for them: a console process has no way to see those routes' middleware. The store must be `SqlMaintenanceStore` (or say `knows_moves`), the wait must be longer than the cache's lifetime, and the request path's store must see the entry the move wrote.
- The registered `TenancyBackend` and `TenantAdmin` must say that they serve the new engine (`serves`, no by default), or the move is refused before anything is made. `PostgresTenancy` now also hands tenants on SQLite files to the crate's SQLite admin, so they can be dropped.
- The mark that says whose a database is (`tenancy_identity`, `src/identity.rs`) is never copied, compared or counted. A move writes the new database's own mark after the rows, and the tenant's own login reads it back before the switch, with `TENANCY_PRO_DATABASE_IDENTITY` on or off. A current database with another tenant's mark is refused before anything is made; with the setting on, one without a mark too.
- A copy also takes the original's rows of `tenant_types` and `tenant_module_exceptions`.
- Jobs ask the journal before they get a connection (`lease_context`): one small central query for each job. A job of a tenant that moves is tried later, and so is one when the journal cannot be read. An application without the provider and without a maintenance cache cannot begin a move and is not asked.
- A move takes no backup of its own before it starts: the old database is the backup.

### B1. One path for every pair
Never translate DDL. The target schema comes from the application's registered tenant migrations (core plus the tenant's modules) run on the target engine. Then rows are copied, value by value. Same-engine copies use the same path, so there is one thing to test.

- **Migrations must match.** Migrations pending on the source, or recorded there but not registered, are refused before anything is made. The target keeps its own `migrations` table; that one table is not copied.
- **Tables no migration creates** are refused and listed. `--skip-table=NAME` (repeatable) leaves one behind, and the report repeats it. The comparison runs on the migrated target, both ways: a table or a column that only one side has is a refusal.
- **Views and stored routines** no migration creates are listed as a warning; they are never copied.
- **Rows the migrations inserted** in the target are deleted before the copy.
- **Triggers in the target** are refused: they would run once more for each copied row.
- **Not supported, refused with table and column:** geometry, geography, vector, `SET`, `BIT`, PostgreSQL arrays, ranges, composites and extension types other than `citext`, MySQL tables that are not InnoDB, and partitions attached in PostgreSQL.

### B2. Order of `tenant:convert`
This differs from the starting proposal: the target is built **before** maintenance, because that never touches the tenant and shortens the time it is unavailable.

| # | Step | Tenant is served |
|---|---|---|
| 1 | **Preflight**, read only: engine configured and compiled in, not already on it, tenant known and not provisioning, no open move, `EngineServer::check`, migrations match, catalog and type check (B4), backup tools found | yes |
| 2 | Take the tenant's `OperationLock`; open the journal row (B5) with the new database's name | yes |
| 3 | Create the target (refused if it exists), migrate it, compare tables and columns, empty it | yes |
| 4 | **Maintenance on** for this tenant; wait `--drain` seconds (default 60, at least 30) | **no** |
| 5 | Backup of the source with `TenantBackups` (skip with `--no-backup`) | no |
| 6 | Copy every table from the **locked** source (B3) | no |
| 7 | Constraints, next ids, then verify the target against the source's digests (B3) | no |
| 8 | Create the tenant's login on the target; connect with it and read one table | no |
| 9 | **Switch** (B5) while the source is still locked; then release the lock | no |
| 10 | Maintenance off, if this run turned it on; report | yes |

**Draining.** The console cannot see other processes' leases. The wait covers the maintenance cache (30 s) and requests that already started. A request or job that is still writing after it makes step 6 wait for its lock and, past the engine's lock timeout, end the run cleanly.

**`tenant:copy`** needs no maintenance. It runs the ADR-0008 create steps for the new tenant with one more step, "copy rows", between `migrate_database` and `finish_create`, so ADR-0008's rollback applies as it is. The source is read from a snapshot and stays in service. The new tenant stays `inactive`.
- Copied: rows, enabled modules, seed ledger. With `--with-files`: `TenantFolders::files`, local disk only, regular files and folders only; a link is refused and S3 is refused.
- **Not copied:** the rows of `sessions`, `cache`, `cache_locks`, `jobs`, `job_batches`, `failed_jobs`, `password_reset_tokens` and `personal_access_tokens`, because they are live credentials or pending work. `--all-rows` copies them. The central `tenants.settings`, `data` and domains are not copied either: they can hold credentials (mail, S3).
- The report warns that the clone holds the original's personal data, and that values naming the old tenant id are not rewritten.
- **A clone is also the rehearsal.** `tenant:copy shop shop-try --domain=.. --to=pgsql` runs the whole conversion on real data with no downtime. Therefore no separate rehearsal mode.

### B3. Reading, writing, verifying
**Source transaction.** One transaction reads every table. It is one connection from `DatabaseManager::connect` (`db.rs:406`), never a registered one.

| Engine | Copy: snapshot, tenant in service | Convert: locked, no other writer |
|---|---|---|
| PostgreSQL | `begin()`, then `SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY` as its first statement [S5] | the same without `READ ONLY`, then `LOCK TABLE <all> IN SHARE MODE` **before the first `SELECT`** [S4] |
| MySQL, MariaDB | session at `REPEATABLE READ` through `ConnectionConfig::initialize`; the first read fixes the snapshot [S1] | every table read with `LOCK IN SHARE MODE`: a full scan locks all rows and gaps, so other sessions cannot insert, change or delete [S2] |
| SQLite | `SqliteOptions::read_only(true)`: the framework then sends `BEGIN`, a WAL snapshot [S9] | read-write connection: the framework sends `BEGIN IMMEDIATE` (`db/transaction.rs:811`), which stops other writers [S9] |

Before the switch the source transaction must still answer a query. If its connection was lost the locks are gone, and the run aborts.

**Streaming.** `Query::cursor()` (`db/query.rs:828`) with `laravel::stream::TryStreamExt`, so memory holds one batch. No key is needed, so tables without a primary key work and key order does not matter. This replaces "batches by key" from the starting proposal.

**Reading values.** `Row` has no public untyped read (`Row::value` is `pub(crate)`), and the framework's decoders lose or refuse some stored values: SQLite text is read lossily, SQLite decimals are rounded, MySQL zero dates fail. So the select list is built per column:

| Family | MySQL, MariaDB | PostgreSQL | SQLite |
|---|---|---|---|
| integer, float, text, binary | the column | the column (`citext` and enum as `::text`) | `typeof(c)` and `CASE typeof(c) WHEN 'text' THEN CAST(c AS BLOB) ELSE c END`; text is then checked as UTF-8 |
| decimal, date, time, JSON, UUID, enum | `CAST(c AS CHAR)` | `c::text`, with `SET LOCAL DateStyle = 'ISO'` | the same as above |

Each value becomes a `Cell`: `Null`, `Bool`, `Int(i64)`, `UInt(u64)`, `Real(f64)`, `Text(String)` or `Bytes(Vec<u8>)`. Decimals never pass through a float or a fixed-size decimal type.

**Writing.** Multi-row `INSERT` with `Query::bind`; one transaction per batch. A batch holds at most 500 rows, 1 MiB (or one row) and the engine's parameter limit: 32766 on SQLite [S8], 65535 on the others. On PostgreSQL a text parameter has no declared type, so the server reads it as the column's type (`db/driver/postgres.rs:500-516`); booleans must be bound as `bool`.
- MySQL and MariaDB session: `sql_mode = 'STRICT_ALL_TABLES,NO_ZERO_DATE,NO_ZERO_IN_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_AUTO_VALUE_ON_ZERO,NO_ENGINE_SUBSTITUTION'` [S3]. Strict makes a value that does not fit an error; `NO_AUTO_VALUE_ON_ZERO` keeps an id of 0.
- PostgreSQL: `OVERRIDING SYSTEM VALUE` when the table has an identity column.

**Foreign keys.** Load order cannot solve cycles, and `Schema::without_foreign_key_constraints` only defers keys declared `deferrable` on PostgreSQL. So:
- PostgreSQL: read each constraint with `pg_get_constraintdef`, drop it, and add it again after the copy. Adding it checks every row.
- MySQL, MariaDB: `FOREIGN_KEY_CHECKS = 0` on the target session. It does not check afterwards, so one orphan query runs per foreign key.
- SQLite: `SqliteOptions::foreign_keys(false)`, then `PRAGMA foreign_key_check`.

**Next ids.** For each auto-increment column, next = max(the source's next value, highest id + 1), so an id the tenant deleted is not used again.
- PostgreSQL: `setval(pg_get_serial_sequence(..), next, false)` [S10].
- MySQL, MariaDB: `ALTER TABLE .. AUTO_INCREMENT = next`. On a MySQL source `information_schema_stats_expiry` is set to 0 first, or the value read can be stale.
- SQLite: the `sqlite_sequence` row, for `AUTOINCREMENT` tables only.

**Verification.** For each table: the row count, and the sum modulo 2^256 of the SHA-256 of each row. The sum does not depend on order and counts duplicate rows. A row's bytes are its columns by name, each as family tag, length and canonical value (B4). The source's digest is taken while copying, **before** a value is encoded for the target. The target is then read back in full through the same reader. Any difference refuses the switch and names the table. This detects accidents, not an attacker with write access to the target.

### B4. Types and values
The type family of a column comes from the catalogs: `Schema::columns` (`db/schema/inspect.rs:483`) plus one catalog query per engine for generated columns, which `Column` does not report. A pair of families outside this table is refused in preflight.

**One rule covers every row below: a value the target cannot hold exactly is an error that names table and column, never the value.** The exceptions are written as "canonical".

| Trap | Decision |
|---|---|
| Booleans | `tinyint(1)` to PostgreSQL `boolean`: only 0 and 1, anything else is refused. Back: 1 and 0. Canonical: 0 or 1 |
| Integers | Range-checked against the target type. An unsigned value above `i64::MAX` is refused for PostgreSQL and SQLite (both are signed 64-bit) |
| Decimals | Carried as text. To SQLite: at most 15 significant digits unless the column has text affinity, because `decimal` becomes `numeric` there and is stored as a float [S7]. `NaN` and `Infinity` refused outside PostgreSQL. Canonical: no exponent, no trailing zeros |
| Floats | Double to a 4-byte column only if the value survives the round trip. `NaN` and infinities only from PostgreSQL to PostgreSQL. Canonical: the bits of the `f64`, with -0 as 0 |
| Date and time | Sessions are UTC. A wall-clock column keeps its text; `timestamptz` is an instant in UTC. More fractional digits than the target keeps are refused, never rounded. PostgreSQL `infinity` and BC dates are refused for the others |
| Zero dates (`0000-00-00`, `2024-00-10`) | Refused with a count per column. `--zero-dates=null` turns them into `NULL`, in nullable columns only |
| MySQL `TIME` outside 00:00 to 23:59:59.999999 | Refused for the other engines |
| Date and time in SQLite | Written as `YYYY-MM-DDTHH:MM:SS[.fff]+00:00`, the form the framework gives a `Timestamp` (`db/temporal.rs:60`), which its models use for `created_at`. SQLite's catalog cannot tell a `DateTime` column (written with a space) apart; both read back correctly, but comparing the two forms in SQL is wrong on the same day. Same-engine SQLite copies keep the text as it is. Reading accepts both forms and integer Unix seconds; a Julian day (`REAL`) is refused |
| JSON | Canonical: parsed, keys sorted, whitespace dropped. Duplicate keys: the last one wins, as in `jsonb` [S6] and in every reader. Text that is not JSON is refused. To MySQL: a number of more than 17 significant digits is refused, because MySQL stores it as a double. `\u0000` in a string is refused for `jsonb` [S6] |
| Binary | Always bound as bytes. Text is never sent to a binary column or the reverse |
| NUL in text | PostgreSQL cannot store it [S11]: refused, with table and column. No silent removal |
| Text encodings | The MySQL server converts to `utf8mb4` for the session. SQLite text that is not valid UTF-8 is refused |
| `char(n)` | Canonical: without trailing spaces, because PostgreSQL pads and MySQL strips [S11] |
| Collations | Going to MySQL or MariaDB, a unique index can collide (`a@x` and `A@x` under a `_ci` collation). The insert fails; the error names the table. Going from MySQL to the others, unique indexes and lookups become case-sensitive: always a warning in the report, because the application's login by e-mail may depend on it |
| Enums | Carried as text. The target's own `enum` or check constraint decides; a value outside it (MySQL's `''` error value) is refused |
| UUID | Canonical: lower case with hyphens when either side has a UUID type |
| Empty string and `NULL` | Always kept apart; all four engines do. `NULL` into a `NOT NULL` column is refused |
| Auto-increment ids | Copied as they are, 0 included. See "Next ids" |
| Generated columns | Not read and not written. The target computes them; they are not verified |
| SQLite's loose types | `typeof` of each value is checked against the declared family: text in an integer column is refused. An integer in a text column is taken as its text |

### B5. Journal, switch and stale servers
**`tenant_moves`** is a new central table: one row per run, no password. Columns: `id`, `tenant_id`, `kind`, `state` (`building`, `copying`, `switched`, `failed`, `discarded`), `active` (1 or `NULL`), `from_*` and `to_*` (each a `StoredPlace`), `own_maintenance`, `digests` (JSON, per table: columns with their canonical family, row count, sum; so the old database can be read again the same way later, whatever the new one has become), `skipped`, `beat_at`, `started_at`, `switched_at`. A unique key on (`tenant_id`, `active`) allows one open move per tenant on **all** machines; `OperationLock` covers only one machine. `beat_at` is written at most every 10 seconds.

**Switch.** One central transaction: lock the tenant's row and the journal row; compare the row's engine, host, port, database, user and user host with `from_*`; write the new engine, place and login; set the journal to `switched` with `active` `NULL`. If the row changed, the run aborts. If the outcome of the commit is unknown, both rows are read again: `switched` means go on, anything else means abort, unreadable means stop and touch nothing.

**Servers with an old record.** `PoolBudget::evict` in the console reaches no other process. Each server keeps a tenant record for `TENANCY_PRO_CACHE_TTL` (300 s by default, up to a day) and would write to the **old** database after maintenance ends. So:
- `SqlMaintenanceStore::load` reads the maintenance rows and **after them** the id and tenant of each move switched within the last day (the longest allowed TTL). `MaintenanceSnapshot` carries them.
- `InitializeTenancy` remembers the last move id it handled for each tenant. On a new one it calls `TenantRegistry::invalidate_tenant` and resolves again before it goes on. The pool is then replaced by rule A6.
- That order, and a drain at least as long as the snapshot's 30 s, leaves no window. `--drain` must be raised if the application set a longer maintenance TTL.
- Without the `tenant_moves` table (checked with `Schema::has_table` until it is found) there are no moves, so a server deployed before the migration keeps working.
- (Closed.) Maintenance was optional wiring when this was written. The provider wires it now, and a move does not begin without it.

**Known limit.** A request that began before maintenance and is still blocked on the source's lock at the switch can write to the old database afterwards. Nothing is overwritten and the write is not lost silently: `tenant:discard-old` reads the old database again and refuses when its digests changed.

**The old database is kept** and named in the report. `tenant:discard-old` removes it with its generated login, through `EngineServer::drop`, only when: the tenant is on the new place, no tenant row names the old one, it is not the central database, and its digests are unchanged (`--changed` accepts the change after the operator looked). After several conversions it goes through every kept database, oldest first. While one is kept, `tenant:drop` and `tenant:purge-due` refuse the tenant and name this command; otherwise its data would outlive it.

**There is no undo by pointing back**, because rows written since the switch would vanish. Going back is another `tenant:convert`.

### B6. Failures
Rule: before step 9 the tenant is on its old database, unchanged. After it, the tenant is on the new one, verified.

| Failure | Tenant | Left behind | What to do |
|---|---|---|---|
| Refusal in preflight | served, old | nothing | fix what is listed |
| Create, migrate or compare fails (2, 3) | served, old | nothing; the target is dropped | fix, run again |
| Copy, verify or login fails; Ctrl-C or SIGTERM (4 to 8) | served again, old | the backup file | run again |
| Dropping the target fails as well | served again, old | target database or login, named in the error | `tenant:convert <id> --abort` |
| Process killed, power lost | old, but **503** if maintenance was on | open journal row, target | `--abort`, then run again |
| Central database unreachable at the switch | old; 503 | as above | as above, once it is back |
| Commit of the switch unknown | old or new, never half; 503 | journal row | run again: it reads the row, then finishes or aborts |
| Maintenance cannot be ended (10) | new; 503 | the entry | run again (it only finishes), or `tenant:maintenance off <id>` |
| `tenant:copy` fails | source untouched | as in ADR-0008 | run again |

- **What a run may drop.** Only a database its own `create` call made (ADR-0008 rule: a failed `CREATE` never drops), named in its journal row, and named by no tenant row. A database that already exists is refused, never emptied.
- **`--abort`** takes the `OperationLock`, requires `beat_at` to be 2 minutes old, and reads the tenant's row first. If the switch happened, it finishes the run instead. Otherwise it drops target and login, ends the maintenance the run started and closes the row.
- **Finishing a run.** `tenant:convert` to the engine the tenant is already on is `SameEngine`, except when its last move is `switched`, has `own_maintenance` and the entry is still there: then it only ends the maintenance.
- **Cancellation** is checked between batches and tables and is ignored from step 9 on. After cancellation the source transaction is rolled back.
- **Maintenance the operator started** before the run stays on after it.

### B7. Security
- Identifiers come from the source's and target's catalogs and are quoted per engine by one function that doubles the quote character (the framework's own `quote` is `#[doc(hidden)]`). A name with NUL or over 64 bytes is refused. Values are always bound.
- **Database error text never reaches a `MoveError`.** Servers put row values in it (`Duplicate entry 'x'`, `Key (email)=(x)`). Errors are classed with `db::is_unique_violation`, `is_foreign_key_violation`, `is_check_violation` and `is_lost_connection`; the error holds the class, table and column.
- Passwords live only in `Secret` and in the tenant's row (ADR-0004 section 7). The journal, progress events, reports and errors have none.
- The target name is `<current name, cut to 48>_v<unix seconds>` (under the PostgreSQL prefix when that server has one), or `--database` checked by `DatabaseName`. For SQLite the path is always `TenantFile::for_tenant`, made with `create_new`; no option takes a path or a host.
- The central database is refused as source and target by name and server. An unknown tenant is an error.
- `tenant:convert` needs `--confirm=<id>`. Both commands need the registered `EngineServer`, so a web process has no such power unless the application gives it.

## Commands
```text
tenant:convert <id> --to=sqlite|mysql|mariadb|pgsql --confirm=<id> [--database=NAME]
               [--skip-table=NAME]... [--zero-dates=null] [--drain=60] [--no-backup] [--dry-run]
tenant:convert <id> --abort --confirm=<id>
tenant:copy <id> <new-id> --domain=HOST [--to=ENGINE] [--database=NAME] [--with-files]
            [--all-rows] [--skip-table=NAME]... [--zero-dates=null] [--dry-run]
tenant:discard-old <id> --confirm=<id> [--changed]
```
`--dry-run` runs step 1 and prints: from and to, tables with row counts and size, every refusal and warning, and what would be made. It writes nothing. It says plainly that two checks need the real target: whether the application's migrations run on that engine, and the exact column comparison. Free disk space is reported as "not checked": the standard library cannot read it, and a crate for an advisory number is not worth it. A full disk is an ordinary clean failure.

## Public API and layout
The commands are thin. The admin console calls the same functions.
```rust
pub struct TenantMoves<'a> {            // everything a move needs; Debug prints no path or secret
    pub admin: &'a dyn TenantAdmin,     pub servers: &'a EngineServers,
    pub journal: &'a dyn MoveJournal,   pub maintenance: &'a dyn MaintenanceStore,
    pub backups: Option<TenantBackups<'a>>,
    pub progress: &'a dyn Fn(MoveEvent), pub stop: StopFlag,
}
impl TenantMoves<'_> {
    pub async fn check(&self, request: &ConvertRequest) -> Result<MovePlan, MoveError>;     // --dry-run
    pub async fn convert(&self, request: &ConvertRequest) -> Result<MoveReport, MoveError>;
    pub async fn copy(&self, request: &CopyRequest) -> Result<MoveReport, MoveError>;
    pub async fn abort(&self, tenant: &TenantId) -> Result<MoveReport, MoveError>;
    pub async fn discard_old(&self, tenant: &TenantId, changed: bool) -> Result<(), MoveError>;
}

#[non_exhaustive]
pub enum MoveEvent {
    Step(MoveStep),
    Table { name: String, index: usize, of: usize, rows: u64 },  // when a table starts
    Rows { table: String, done: u64 },                           // at most twice a second
}

#[non_exhaustive]
pub enum MoveError {
    UnknownTenant(String), ConfirmationRequired(String), CentralDatabase,
    EngineUnavailable(ConnectionEngine), SameEngine(ConnectionEngine),
    Busy(String), OpenMove { tenant: String, started_at: u64 },
    MigrationsDiffer { pending: Vec<String>, unknown: Vec<String> },
    SchemaDiffers(Vec<SchemaProblem>),                           // every one, not the first
    TargetExists(String),
    Value { table: String, column: String, problem: ValueProblem, rows: u64 },
    Rejected { table: String, rule: RejectedRule },              // unique, foreign key, check, not null
    Mismatch { table: String }, SourceLost, RowChanged, OldDatabaseChanged,
    Cancelled, Backup(BackupError), Backend(BackendError),
    CleanupFailed { cause: Box<MoveError>, left: Vec<String> },
}
```
Progress in another process (the admin console watching a console run) comes from the journal's `state` and `beat_at`.

| Files | Hold |
|---|---|
| `src/middleware/engines.rs` | `TenantEngines` |
| `src/ops/engine_server.rs`; `src/mysql/server.rs`, `src/postgres/server.rs`, `src/sqlite/server.rs` | the port and its three implementations |
| `src/transfer.rs`, `transfer/{cell,family,canonical,json,time,decimal,digest,quote}.rs` | values; no database |
| `transfer/catalog.rs`, `catalog/{mysql,postgres,sqlite}.rs` | tables, columns, generated and identity columns, triggers |
| `transfer/{read,write,keys,next_id,run}.rs` | source transaction, inserts, foreign keys, ids, the copy and verify loop |
| `src/ops/moves.rs`, `moves/{plan,convert,copy,files,switch,abort,discard,journal,report,error}.rs` | orchestration; `MoveJournal` port |
| `src/mysql/moves.rs` | `MoveJournal` on the central connection |
| `src/commands/{tenant_convert,tenant_copy,tenant_discard}.rs` | the commands |

- `transfer` knows no tenant and no registry: two connections, a plan, events and a stop flag.
- Backup: `TenantBackups::save` becomes `pub(crate)`, because the run already holds the `OperationLock` that `backup` takes.
- Dependencies: `sha2` and `serde_json` move into the `laravel` feature. Both are already in `Cargo.lock`. No new crate and no `unsafe`.
- Conversion is available for the engines whose features are on; the commands need `mysql` for the central registry.

## Tests
**Offline, everywhere** (`--features mysql,sqlite`, no server):
- Values: canonical form for every row of the B4 table; every refusal; property tests (`proptest`, already a dev dependency) that decode(encode(x)) has the same canonical bytes for each engine's rules; the digest ignores order, counts duplicates, and changes with any one cell.
- Select, insert and quoting SQL rendered for all four engines, with names that hold quotes, dots and reserved words.
- `transfer` from SQLite to SQLite with real files: a table with no key, self and circular foreign keys, an id of 0, an `AUTOINCREMENT` gap, generated columns, wrong `typeof`, invalid UTF-8, an empty table, a batch boundary, a large blob. Another connection cannot write to a locked source.
- `moves` with SQLite engines and an in-memory journal and admin: a failure injected after **each** step gives the state in B6, a second run succeeds, and only the run's own target is dropped. Cancel at each step. Switch with a changed row and with an unknown commit. `--abort` before and after the switch. `discard-old` with a changed old database.
- Part A: one application serving two tenants on two SQLite and MySQL engine kinds picks the right configuration for HTTP, job and seed; an unconfigured engine is refused; the pool is replaced after an engine change and refused while leased; a job in maintenance is released.
- Stale servers: two registries over one store; after a switch the second serves the new place on its first request once its snapshot has expired.
- No password and no row value in any `Debug`, `Display`, event, report or journal row (canary values, as in `tests/tenant_user.rs`).

**Live, `#[ignore]`**, gated by `TENANCY_PRO_TEST_MYSQL_URL` and `TENANCY_PG_URL`, plus a new `TENANCY_PRO_TEST_MARIADB_URL`; a missing URL prints `SKIPPED` and is not evidence (docs/TESTING.md). `tests/convert_live.rs`, one binary, one test per direction:
- All 12 directions between the four engines and the 4 same-engine copies, on one fixture that holds each B4 value the pair can hold. Then back to the first engine: the digests equal the original's.
- Each refusal that needs a server: collation collision, NUL, zero dates, unsigned overflow.
- The converted tenant logs in as its own role or user, is refused another tenant's database, and serves a request, a job and a seeder.
- A writer that holds a row during the copy ends the run cleanly; one that writes during `tenant:copy` is not in the snapshot.
- One table of 1,000,000 rows: record time and peak memory (`unmeasured` until then).

## Implementation order
Each slice compiles, passes its own tests and changes no behaviour until a tenant is converted.

| # | Slice | Needs | In parallel with |
|---|---|---|---|
| 1 | Engine per tenant: column, `TenantDatabase.engine`, `TenantEngines`, PostgreSQL variant, HTTP, queue, seed, pool | - | 2 |
| 2 | `transfer` values: cells, families, canonical form, digest, SQL text | - | 1 |
| 3 | `EngineServer` for three engines; migrate, create, drop and backup pick the engine per tenant | 1 | 4, 5 |
| 4 | `transfer` on databases: catalogs, read, write, keys, ids, verify; SQLite tests, then live pairs | 2 | 3, 5 |
| 5 | Maintenance in jobs and seeders; `tenant_moves`, journal, stale-server marker | 1 | 3, 4 |
| 6 | `tenant:copy` with files | 3, 4 | - |
| 7 | `tenant:convert`, `--abort`, `tenant:discard-old`, the refusal in `tenant:drop` | 5, 6 | - |
| 8 | Live matrix in CI; GUIDE, ISOLATION, TESTING and COMMANDS_PARITY | 7 | - |

Slice 3 touches the files of the backup work in progress, so it starts after that has landed.

## Alternatives rejected
- **pgloader:** targets PostgreSQL only, builds its own schema from MySQL's and turns zero dates into `NULL` by default [S12]. It would be an external tool for three of twelve directions, with a schema that differs from the application's migrations.
- **Translating a dump** (`mysqldump` to PostgreSQL SQL): needs a SQL translator, which the project's own restore scanner shows is hard to get right even for one dialect.
- **Copying the SQLite file or `pg_dump` for same-engine copies:** faster, but a second path with its own failures. Add it if the measured time of a real tenant demands it.
- **Dual writes or replication for zero downtime:** not justified; the clone rehearsal measures the downtime first.
- **Status `suspended` instead of maintenance:** the status is cached for up to a day and the site would answer 404, not 503.
- **Engine in `tenants.data`, or guessed from the host:** see A1 and ADR-0009.

## Consequences
- One application can serve tenants on all four engines, converted or not.
- A tenant is unavailable from step 4 to 10: the time to back up, copy and read back its data, plus the drain. The clone rehearsal gives the number.
- MySQL holds shared locks on every row of the source until the switch. A very large tenant can exhaust InnoDB's lock memory; the run then fails cleanly.
- Backups made before a conversion are of the old engine; `tenant:restore` refuses them for the converted tenant (`BackupError::WrongEngine`). To use one, convert back first.
- Application SQL that is specific to one engine is the application's concern. The clone is where it is found.

## Sources (read 2026-12-25)
- [S1] MySQL 8.4, consistent nonlocking reads: https://dev.mysql.com/doc/refman/8.4/en/innodb-consistent-read.html
- [S2] MySQL 8.4, locks set by statements (a full scan "blocks all inserts by other users") and locking reads (`LOCK IN SHARE MODE` equals `FOR SHARE`): https://dev.mysql.com/doc/refman/8.4/en/innodb-locks-set.html, https://dev.mysql.com/doc/refman/8.4/en/innodb-locking-reads.html. MariaDB's behaviour was not looked up; the live test must prove it.
- [S3] MySQL 8.4, SQL modes: https://dev.mysql.com/doc/refman/8.4/en/sql-mode.html
- [S4] PostgreSQL 17, `LOCK`: https://www.postgresql.org/docs/17/sql-lock.html
- [S5] PostgreSQL 17, transaction isolation: https://www.postgresql.org/docs/17/transaction-iso.html
- [S6] PostgreSQL 17, JSON types: https://www.postgresql.org/docs/17/datatype-json.html
- [S7] SQLite 3, datatypes and affinity: https://www.sqlite.org/datatype3.html; the 15 digits are the framework's own rounding on read (`db/driver/sqlite.rs:943-945`)
- [S8] SQLite 3.32 and later, limits: https://www.sqlite.org/limits.html
- [S9] SQLite 3, isolation: https://www.sqlite.org/isolation.html
- [S10] PostgreSQL 17, sequence functions: https://www.postgresql.org/docs/17/functions-sequence.html
- [S11] PostgreSQL 17, character types: https://www.postgresql.org/docs/17/datatype-character.html
- [S12] pgloader, MySQL reference (`latest`, no version shown): https://pgloader.readthedocs.io/en/latest/ref/mysql.html
- From general knowledge, not looked up, to be proven by the live tests: the 65535 parameter limit, `information_schema_stats_expiry`, and that MySQL stores large JSON numbers as doubles.
