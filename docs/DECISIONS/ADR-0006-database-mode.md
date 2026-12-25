# ADR-0006: Database mode (default and dedicated)

Status: accepted; the logic is implemented and tested (task DBMODE-001 done), the `database_mode` column exists and `tenant:create` stores the mode, but it is off by default. ADR-0014 serves it on PostgreSQL only, with row-level security in place of the application-side filters of section 5. Extends ADR-0004 (isolation scope). Supersedes nothing. ADR-0005 stays reserved for per-tenant database users (task ISO-DBUSER-001); this file does not change it.

Written for: engineers implementing and reviewing where tenant data lives. Code: `src/database_mode.rs`. Tests: `tests/database_mode.rs`.

## Context
Until now every `Tenant` carries database settings (`src/tenant.rs`, `TenantDatabase`) and every request gets a `tenant:<id>` connection (`src/pool/connection.rs`). That is database-per-tenant only. Many tenants (small, many, or on a plan that does not pay for a database) are better served by the application's main database, with rows separated by `TenantScope` (ADR-0004, ISO-SCOPE-001). The owner wants: tenants use the main database by default, and get their own database when needed.

A shared database is weaker isolation than a database of one's own: one missing row filter reads another tenant's rows, and a database-level user cannot help (ISO-DBUSER-001 grants per schema). So the choice must be explicit, visible and refusable.

## Decision

### 1. Two modes, stored per tenant
| Mode | Stored text | Data lives in | Connection | Isolation |
|---|---|---|---|---|
| Default (central) | `default` | The application's main database | The operator-configured default connection (`DefaultConnection`, for example `mysql`) | Row-scoped. Every repository takes a `TenantScope` (ADR-0004); queries on this connection must carry the tenant filter |
| Dedicated | `dedicated` | The tenant's own database (`TenantDatabase`) | `tenant:<id>` (`tenant_connection_name`) | Physical. **Preferred for isolation** and required where a tenant needs database-enforced isolation (ISO-DBUSER-001) |

The mode is a stored value of the tenant record, in the central `tenants` data. Code reads it through `DatabasePlacement::from_parts(mode, dedicated)` and turns it into a connection with `resolve_target(policy, tenant_id, placement)`.

**Default for new tenants.** Once the operator enables default mode (below), a new tenant is created in `default` mode and moves to `dedicated` when it needs its own database. That is an application and command decision (CMD-001); this crate never changes a stored mode by itself. Until default mode is enabled, only `dedicated` tenants are served.

### 2. Explicit, never silent
The mode is never inferred from other columns, never defaulted when missing, and never changed when a database is missing. Resolution has exactly three outcomes for a stored placement:

| Stored | Result |
|---|---|
| `default`, no database settings, default mode enabled | `ConnectionTarget::Default` (default connection, row scope required) |
| `dedicated`, database settings present | `ConnectionTarget::Dedicated` (`tenant:<id>` connection) |
| anything else | an error (`DatabaseModeError`) |

### 3. Refusal rules
Each is an error that the caller maps to a refusal (the HTTP mapping is the middleware's, ADR-0004 section 1: settings problems are 500, an unknown tenant 404). None falls back.

| # | Condition | Error | Why |
|---|---|---|---|
| R1 | Mode missing (`NULL`) | `MissingMode` | A missing mode cannot be told from a lost column; guessing `default` would put a dedicated tenant's requests in the shared database |
| R2 | Mode is not exactly `default` or `dedicated` (case, spaces) | `UnknownMode` | Same strictness as `TenantStatus` |
| R3 | `dedicated` with no database settings | `MissingDedicatedDatabase` | A dedicated tenant never falls back to the default database, with or without `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` |
| R4 | `default` that also carries database settings | `ConflictingDatabase` | Ambiguous: which one holds the data? |
| R5 | `default`, but the operator configured no default connection | `DefaultModeRefused` | Default mode is opt-in. `DatabaseModePolicy` has no `Default` implementation, so it is never on by accident |
| R6 | Default connection name not `[A-Za-z0-9_-]{1,64}` | `InvalidConnectionName` | The set has no `:`, so a default connection can never equal `tenant:<id>`, and the two modes can never share a connection name |

A dedicated tenant resolves to its own connection under every policy. It never resolves to the default connection, because its connection name is built from its id (`tenant:<id>`) and the default name cannot contain `:` (R6).

### 4. Relation to the central fallback flag and strict mode
`TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` (CLAUDE.md, ADR-0004 section 1) answers a different question: whether a request with **no resolved tenant** may use the central database. It stays refused in strict mode and has no runtime effect.

Database mode answers: where does a **resolved** tenant's data live. The two do not interact:
- The flag does not turn on default mode, and does not rescue R1 to R5.
- Default mode does not make a missing or invalid tenant fall back to the central database. A request with no tenant is still refused. A default-mode tenant is a real tenant with a stored mode, resolved through the registry like any other.
- Strict mode (`TENANCY_PRO_STRICT_MODE`) does not refuse default mode, because it is explicit, stored and row-scoped. It keeps refusing the fallback flag.

### 5. Shared database obligations
`ConnectionTarget::Default` reports `requires_row_scope() == true`. For a default-mode tenant:
- Every tenant-owned table has a tenant key column, and every query on it goes through a repository that takes `TenantScope` (ISO-SCOPE-001). Raw queries on the default connection are central code and must not read tenant rows.
- Central tables (tenants, domains, assignments) and tenant tables share one database. A tenant table must never be an unfiltered join target for tenant code.
- The queue, cache, session and storage adapters (ADR-0004) are unchanged: their tenant key is the `TenantId`, not the connection. Adapters that rely on a tenant database (database cache, database sessions, tenant-DB `cache_locks`) resolve to the default connection for a default-mode tenant and so share one table. Their keys are not tenant-prefixed today. **Until the owner decides how to prefix them (below), default mode is not served by those adapters; this is not implemented here.**
- Dropping a default-mode tenant deletes its rows by tenant key (CMD-001), not a database.

### 6. Moving between modes
Out of scope here. A move from `default` to `dedicated` copies the tenant's rows into a new database, then flips the stored mode, then invalidates the registry entry (`TenantRegistry::invalidate_tenant`). Two things must hold when it is built: the old rows are not deleted before the flip is confirmed, and no request is served from both places. Task CMD-001 / BACKUP-001 own this.

## What is implemented, and what is not
Implemented (this task): the `DatabaseMode`, `DefaultConnection`, `DatabaseModePolicy`, `DatabasePlacement`, `ConnectionTarget` types and `resolve_target`, framework-independent, with tests that cover R1 to R6 and the default and dedicated resolution.

Not implemented by this task (named so nobody assumes it; ADR-0014 later added `Tenant::shared`, the loader and the middleware for PostgreSQL):
- `Tenant` still always carries a `TenantDatabase`, and the registry, `TenantConnection` middleware, `ConnectionSettings` and `PoolBudget` still treat every tenant as dedicated. A `default`-mode tenant cannot be loaded through the registry yet. That needs a breaking change to `Tenant` (a placement in place of `database`) across files outside this task: `src/middleware/*`, `src/pool/*`, and many tests.
- The column exists and is nullable. The column is added to the `create_tenants_table` migration in place, not in a new migration, because the project is local and pre-release (owner direction; nothing has been released or applied elsewhere).
- No config key for the default connection (planned `TENANCY_PRO_DEFAULT_CONNECTION`) and no provider code that reads the framework's default connection name.
- Follow-up requirements from review: (1) bind the tenant id to its placement (carry the id inside the placement, or take a `&Tenant`/`&TenantScope`), because `resolve_target` takes them separately today and a caller could pair one tenant's id with another's database; (2) delete `impl From<&Tenant> for DatabasePlacement`, which infers `dedicated` and contradicts "stored, never inferred" once `Tenant` carries a placement; (3) make the pool use `dedicated_connection_name` instead of its own copy.
- Row-level enforcement is the scope's job (ISO-SCOPE-001); this crate cannot prove an application's queries carry the filter.

## Release 0.1: dedicated-copy only
Decided 2026-12-24 (task DOC-001-F). Default mode is not served in 0.1. An existing app becomes tenant #1 by copying its data into a dedicated database ([MIGRATE-EXISTING-APP.md](../MIGRATE-EXISTING-APP.md)), not in place. The MySQL loader refuses a default-mode tenant (`src/mysql/loader.rs`), so the refusal is fail-closed. Serving default mode needs the breaking change to `Tenant`, the pool and the middleware listed above.

## Owner decisions needed
1. **Is default mode on by default?** Recommended: no. Off until the operator names a default connection (`DatabaseModePolicy::with_default`), so a deployment that wants database-per-tenant has nothing to turn off. The text above ("new tenants are created in `default` mode once enabled") follows this.
2. **Adapters in default mode.** Database cache, sessions and locks are keyed per database today. For shared-database tenants they need a tenant key (a prefix or a column). Options: refuse default mode while those drivers are configured (strict check, recommended), or add per-tenant keys to each adapter.
3. **Name of the column and the config key** (`tenants.database_mode`; `TENANCY_PRO_DEFAULT_CONNECTION`).

## Alternatives rejected
- **Infer the mode from "has database settings".** A lost or `NULL` settings column would silently move a dedicated tenant into the shared database (the exact fallback R3 forbids).
- **Make the default connection the fallback when a dedicated database is missing.** Cross-tenant reads on an operational error; violates fail-closed.
- **Reuse `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` to enable default mode.** The flag means "serve no-tenant requests from central", is refused in strict mode, and would make the safe default depend on an unrelated unsafe switch.
- **Add a `mode` field to `Tenant` now.** Breaks every struct literal of `Tenant` in files owned by other tasks at the same time. A follow-up task changes it once, with the middleware and pool.

## Evidence
- `tests/database_mode.rs`: default tenant uses the default connection and needs row scope; dedicated tenant uses `tenant:<id>` under every policy; missing dedicated database, missing and unknown mode, conflicting settings, and a disabled default mode are errors; default connection names cannot collide with `tenant:<id>`; passwords and stored values do not appear in `Debug` or error text.
- `src/database_mode.rs` unit test: the dedicated connection name equals `pool::tenant_connection_name`.
