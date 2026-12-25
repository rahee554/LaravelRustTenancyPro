# ADR-0014: Shared database for many tenants, kept apart by PostgreSQL

Status: accepted by the implementer for task PARITY-SINGLE-DB-001; waits for a security review. Builds on ADR-0004 (isolation scope) and ADR-0006 (database mode). Code: `src/shared_database.rs`, `src/shared_database/`. Tests: `src/shared_database/tests.rs`, `tests/shared_database_live.rs` (live, `#[ignore]`d).

## Context
Some applications have many small tenants and want one database for all of them. The danger is one forgotten `WHERE tenant_id = ...`: it shows another customer's rows. Filters added by application code (scopes, macros on models) do not cover raw SQL, joins or a bulk update. So the database itself must keep the tenants apart.

## Decision
1. **PostgreSQL row-level security, or refuse.** MySQL, MariaDB and SQLite do not have it. They are refused with a message that names the engine.
2. **A login without power.** The shared connection logs in with a role that owns nothing, is no superuser, has no `BYPASSRLS` and is a member of no other role. The migrations run as another role, the owner. `FORCE ROW LEVEL SECURITY` covers the owner too.
3. **The tenant belongs to a transaction.** `SharedDatabase` begins a transaction and sets `tenancy_pro.tenant_id` with `set_config(..., true)`. PostgreSQL forgets the value at commit and at rollback, so a pooled connection never carries it to the next user. A request runs in one such transaction; other code uses `SharedDatabase::run`.
4. **No tenant, no rows.** The policy compares `tenant_id` with the setting. Without a setting the comparison is `NULL`: reads find nothing, inserts are refused. This is true for raw SQL as well.
5. **Two policies per table.** A permissive one gives access and a restrictive one with the same condition limits it, so a permissive policy added later cannot widen access.
6. **Check, do not trust.** The first use in a process looks for the known ways in which the login could reach rows without a tenant (`SharedDatabase::problems`) and refuses when it finds one. A connection with a separate `read` endpoint is refused, because its login is not checked. The login's power to bypass is checked again in every transaction, in the statement that sets the tenant.
7. **Off by default, never by accident.** It needs a `default`-mode tenant record, `DatabaseModePolicy::with_default` and `TenantConnection::with_shared_database`. Without one of them the tenant is refused. `Tenant::shared` carries an empty host, database name and login, so code that only knows databases per tenant cannot open anything for it.

## Threat model

| Threat | Result |
|---|---|
| A query, model, join or raw SQL without a tenant filter | Only the current tenant's rows |
| A guessed id of another tenant (read, update, delete) | No row found |
| An insert or update with another `tenant_id` | Refused by the server |
| Code that runs without a tenant (a command, a spawned task, a streamed body) | No rows, writes refused |
| A connection reused after another tenant, an error or a dropped request | The setting ended with the transaction; the next transaction refuses to start if one is still there |
| A new table that nobody protected, a view, a foreign key without `tenant_id` | `problems()` lists it; new processes refuse to serve |
| A login that is a superuser, owner, member of a role, or gets `BYPASSRLS` later | Refused |
| A `SECURITY DEFINER` function that the login may execute, also through `PUBLIC` | It runs with its owner's rights, so `problems()` lists each one, whoever owns it. Revoke `EXECUTE` |
| A replica (`read` endpoint) with a stronger login | Refused |
| A temporary table left on the connection | `TEMPORARY` must be revoked; `problems()` checks it |

**Not covered.** Choose a database per tenant when one of these matters:
- **SQL that sets another tenant on purpose**, such as an SQL injection. The setting is not a secret. Bind every value.
- An error for a duplicate value in a unique index without `tenant_id` tells that another tenant has it. Put `tenant_id` first in every unique index.
- Shared side channels: advisory locks, `NOTIFY`, large objects, timing, and the query text in `pg_stat_activity`, which the login can see for its own sessions. Bound values are not in that text.
- **Objects of extensions.** `problems()` does not look at the tables, views and functions that an extension owns. Install only extensions whose objects you trust with every tenant's rows, and revoke what the login does not need.
- A process checks the tables once. A table that is opened to the login later is found at the next start, or by calling `problems()` in a test.
- One busy tenant slows the others, and there is no backup, restore or drop for one tenant yet.

## Consequences
- A request holds one connection of the shared pool until it ends. The pool size is the number of shared requests that run at the same time.
- An answer of 500 or more rolls the request back. Other errors that the handler turns into an answer below 500 are committed.
- The framework's `database` session store works when the `sessions` table is protected: its `tenant_id` is filled by the column default. The `database` cache store does not: its key is unique for all tenants, so a second tenant with the same key is refused. Use `TenantCache`.
- Jobs: the tenant travels with the job, but the `TenantJob` middleware opens a database per tenant and refuses a shared one. Use `run_in_tenant` with `SharedDatabase::run` in the job.
- `tenant:migrate`, `tenant:seed`, `tenant:run`, `tenant:backup`, `tenant:drop` and conversions refuse a shared tenant, because it has no database of its own.

## Alternatives
- **Filters in application code** (scopes or macros, as the reference package does): one raw query passes them. They can be added on top for clearer queries.
- **One role and `SET ROLE` per tenant:** a role for each tenant, and any SQL can still `RESET ROLE`.
- **One login per tenant:** protects against injected SQL too, but needs one pool per tenant, and then a database per tenant (ADR-0010) costs the same and separates more.
- **A signed setting** checked by a function in the policy: stops a forged tenant only while the key stays unreadable to the same login, and runs on every row. More to get wrong than it gives.
- **Triggers or views on MySQL, MariaDB and SQLite:** triggers do not see reads, and views do not cover raw SQL on the tables.
