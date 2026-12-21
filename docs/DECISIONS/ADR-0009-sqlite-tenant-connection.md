# ADR-0009: SQLite tenant connections

Status: accepted. Extends ADR-0006 (a dedicated tenant's database can be a SQLite file). Code: `src/middleware/settings/sqlite.rs`, `src/middleware/layer.rs`. Tests: `src/middleware/settings/sqlite/tests.rs`, `src/middleware/layer/sqlite_tests.rs`.

## Context

`TenantConnection` registered every tenant's `tenant:<id>` connection as MySQL. An application whose tenant databases are SQLite files (the test app keeps one file per tenant in `storage/tenants/`) had no way to say so. Anything that ran on the default connection inside the tenant scope, such as the framework's database session store that strict mode requires, went to a MySQL server that does not exist, and the request failed with "couldn't acquire a connection to database `tenant:<id>`". The `sqlite` feature only held path checks (`SqliteDirectory`, `TenantFile`) and did not turn on the framework's SQLite driver.

## Decision

- The driver is a deployment choice, written in the application's wiring, as with PostgreSQL (`PostgresTenantConnection`). `TenantConnection::with_sqlite_directory(SqliteDirectory)` (feature `sqlite`) makes every tenant that middleware serves a SQLite file in that directory. It is not read from the tenant record: no host text, user name or empty password means "SQLite". `Tenant` and `TenantDatabase` are unchanged, so no struct literal breaks.
- The `tenant:<id>` connection is `ConnectionConfig::sqlite` for the tenant's `TenantFile`: `{database name}.sqlite`, directly inside the directory. `ConnectionSettings::sqlite_connection_config` builds it with the same timeouts and pool size as MySQL. The host, user and password are ignored.
- Fail closed. The request is refused with the fixed 500 answer ("tenant database settings are invalid"), before any connection is registered, when the directory moved or vanished, the name is a Windows device name, or the path is a link, a directory, a hard-linked file or resolves elsewhere (`TenantFile::new`), and when the file does not exist. `create_if_missing` stays off, so a file deleted after the check is an open error, never a new empty database. Nothing falls back to MySQL, the central database or another tenant's file.
- Cargo: `sqlite = ["laravel-rust?/database-sqlite"]`. Alone, `sqlite` stays std-only. With `laravel` (or `mysql`) it also turns on the framework's SQLite driver.

## Not covered

- The queue worker (`src/queue/worker/runtime.rs`) and `tenant:seed` still build MySQL configs through `ConnectionSettings::connection_config`. They can call `sqlite_connection_config` when they gain a SQLite option.
- Creating the tenant file and running tenant migrations into it (including the `sessions` table that the database session driver needs) is the application's job, as for a MySQL database.

## Alternatives rejected

- **Infer SQLite from the host text** (for example a host of `sqlite` or an empty password). A typo or a lost column would switch drivers silently.
- **Add a driver field to `TenantDatabase` or a field to `ConnectionSettings`.** Both have public fields built as struct literals across many files. Mixed-driver deployments can add a per-tenant field later with the breaking change ADR-0006 already plans for `Tenant`.
