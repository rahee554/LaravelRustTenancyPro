# ADR-0015: the package's TenantAdmin for PostgreSQL

Status: proposed. Builds on ADR-0008 (create order) and ADR-0010 (a role per tenant).

## Context

`tenant:create` and the Admin Console had a `TenantAdmin` for MySQL and one for SQLite. A
PostgreSQL application had to write its own.

## Decision

`PostgresTenantAdmin`, registered by `PostgresTenancy`. Every tenant gets a database and a login
role of its own.

- Settings name three things: the central connection (any engine) and database, a PostgreSQL admin
  connection with typed options (`CREATEDB`, `CREATEROLE`), and the tenant connection settings. The
  settings hold no credential.
- Order: refuse an existing database or role name; reserve the row; `CREATE DATABASE` with
  `ALLOW_CONNECTIONS false`; revoke `PUBLIC`; put a comment on it that names the tenant; allow
  connections; migrate as the admin; create the role;
  read the server's catalog to prove the isolation; log in as the role; end the provisioning state.
- Ownership is the comment on the database (roles carry ADR-0010's comment). The central
  `provisioning` column is a boolean, so it cannot record it. A database without the mark is never
  adopted or dropped, and neither is one that another role than the admin owns.
- Before the comment exists, the proof is a connection limit that the `CREATE DATABASE` statement
  itself writes: a value derived from the random placeholder password of the tenant's row. A
  database counts as this create's only when the admin role owns it, it refuses connections, it
  has no comment and its limit is that value.
- Every statement of the administrator names `pg_catalog`, and its connections for them set
  `search_path = pg_catalog`. `PUBLIC` may connect to the admin's database and, on 14 and older or
  upgraded servers, create in its `public` schema: the isolation check refuses that.
- One advisory lock per database, held on a connection of its own, keeps two runs apart.
- The isolation check fails the create when `PUBLIC` may still connect to the tenant database, the
  role may connect to another database with the prefix, `PUBLIC` or the role may use the central
  database on the same server, or the role may create in `public` of the admin's database. A
  PostgreSQL central connection must be on the configured central database.
- A rollback keeps the tenant's row locked while it removes a database or role.
- Before a database is dropped the admin makes itself a member of the tenant's marked roles, so
  that `DROP DATABASE ... WITH (FORCE)` may end their sessions without superuser rights.
- With other engines, the application gives this admin the other one. The stored `db_engine`
  decides who handles an existing tenant (empty means the default engine). A new tenant goes to
  the default engine.

## Where a stop leaves things

| Stopped after | Running the same command again |
|---|---|
| the row | creates the database and goes on |
| `CREATE DATABASE`, before the comment | recognises the database by owner and limit, closes, marks, opens and migrates it |
| the comment, before connections are allowed | allows them and goes on |
| opening, or during migrations | adopts the database and goes on |
| `CREATE ROLE`, before the row is finished | drops the marked role, makes a new one |
| `DROP DATABASE` or the role drop, in `tenant:drop` | finishes the removal |

## Consequences

- PostgreSQL 14 and older need a superuser as the admin: a tenant database's `public` schema
  belongs to the bootstrap superuser there.
- A tenant whose database was made another way (an application's own admin, a copy) has no mark,
  and this admin will not drop its database.
- The central database, and every database with the tenant prefix, must be closed to `PUBLIC`,
  or creates fail.
- Driver error texts are not shown, because they can hold connection details.

## The mark carries the create

The database comment is `laravel-rust-tenancy-pro:tenant:<id>:<proof>` and the role comment
`laravel-rust-tenancy-pro:<database>:<proof>`, where `<proof>` is the number derived from the
row's placeholder password. While a create is unfinished only that exact comment counts, so two
installations with one server, admin login and prefix cannot take over or drop each other's
tenant from a half-made row. Such a stale row cannot be cleared by `tenant:drop` while the other
installation's database of that name exists; the operator deletes the row (and its domain) by
hand. A finished row has no placeholder, so it accepts any proof; a role
that `tenant:db-users` made has none.

Known gap: a central database copied from production onto the same server has finished rows that
match, so `tenant:drop` there drops the real database. Follow-up: an installation id that is not
stored in the central database, set in the application's configuration and added to the mark,
would refuse this when the copy is given another id. A copied environment file would defeat it.

## The backend

`ModuleBackend` is the package's `TenancyBackend` for PostgreSQL and SQLite tenants, with a tenant
loader and a connection lookup over the same rows. It builds a tenant's migration set from the
module catalog and the stored modules, so an application gives only those, the migrations and the
seeders. Tenants on MySQL and MariaDB go to the other stack's backend and loader.

- PostgreSQL migrations log in as the admin, only into a prefixed database on the admin's server.
- The lock is a transaction-level advisory lock in the database being migrated: tenants and
  applications cannot share it, and a pooler keeps one server session for a transaction. The
  session is asked afterwards whether it still holds it. The MySQL central database uses a named
  lock that includes the database name; SQLite runs are serialised within one process and
  by a lock file beside the tenant's file.
- `tenant:seed` takes "enabled" from the module store, as the console does, when one is
  registered.
- `TenancyModules` registers the backend only on request (`with_backend`); `PostgresTenancy`
  unless `without_backend` is called. A registration replaces earlier ones. One made later is
  found at boot and by `tenant:doctor`, which compare the container's ports with the package's,
  unless `allow_replacement` was called. The boot check needs `TenancyServiceProvider`; without
  it only `tenant:doctor` checks. A backend registered before `register` is replaced without a
  message (`without_backend` keeps it), except `MysqlTenancy`'s without `in_front_of`, which is
  reported.
- `tenant:migrate` and the create take the same migration lock. `tenant:migrate` refuses an
  unfinished tenant; only the SQLite create may migrate its own.
- Without a PostgreSQL stack, PostgreSQL tenants are refused.
- Two stacks must have the same module keys, migration names and seeder names.
- Refused: shared-database (default mode) rows.
