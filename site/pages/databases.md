title: Databases
description: What works on MySQL, MariaDB, PostgreSQL and SQLite tenants, connection pools and measured load.

# Databases
> MySQL and MariaDB have the complete set of commands. PostgreSQL and SQLite tenants work, with parts you write yourself.

| | MySQL | MariaDB | PostgreSQL | SQLite |
|---|---|---|---|---|
| Tenant requests | Yes | Yes | Yes | Yes |
| Tested on | 8.4 | 10.4 | 16 | Files |
| Create and migrate with a command | Yes | Yes | No | No |
| A database user per tenant | Yes, from 8.0.18 | No | Yes, as a role | Not applicable |
| Backup and restore | Yes | Yes | In progress | In progress |

One application uses one engine for its tenants. A tenant that would open on another engine is refused.

## MySQL {#mysql}
{{state:mysql}}
The [installation guide](/getting-started/) uses it from start to end. The feature is `mysql`.

## MariaDB {#mariadb}
{{state:mariadb}}
Two things are different from MySQL:

1. Write `DATABASE_URL=mariadb://…`.
2. Build the connection layer with `with_mariadb()`. The wiring in the installation guide does this when it sees that address.

```rust
let tenancy = TenantConnection::from_config(&config)?.with_mariadb();
```

If your central database is MySQL and your tenants are on MariaDB, call `with_mariadb()` yourself. A database user per tenant is refused on MariaDB.

## PostgreSQL {#postgresql}
{{state:postgres}}
The feature is `postgres`. Connections ask for TLS unless you say otherwise. Creating a tenant from the console is not there yet: create the database and the role in your own code with `PostgresDatabaseManager`.

A role per tenant is granted `CONNECT` on its own database only, and it cannot create objects. The server still lets a role connect to any database that `PUBLIC` may connect to, the central database included. Take that right away:

```sql
REVOKE CONNECT, TEMPORARY ON DATABASE "central" FROM PUBLIC;
```

Other existing databases, such as `postgres` and `template1`, stay open to `PUBLIC` unless you revoke it as well. The crate revokes it on each database it creates.

On PostgreSQL 14 and older, also run `REVOKE CREATE ON SCHEMA public FROM PUBLIC` in `postgres`, `template1` and the central database. [ADR-0010](repo:docs/DECISIONS/ADR-0010-postgres-tenant-role.md) has the reasons and the remaining limits.

## SQLite {#sqlite}
{{state:sqlite}}
The features are `laravel` and `sqlite`: `features = ["laravel", "sqlite"]`. Each tenant has a file, `database/<name>.sqlite`, in its own folder below the folder you name. That folder must exist, and its path must be absolute:

```rust
let tenancy = TenantConnection::from_config(&config)?
    .with_sqlite_directory(SqliteDirectory::new(&base_path.join("storage/tenants"))?);
```

`SqliteDirectory::flat` keeps all files next to each other instead. The folder per tenant is [new and not finished](/backup/#folder). Your application creates the files and runs their migrations. `examples/basic` shows how.

:::note
**Do not run `tenant:migrate` for SQLite tenants.** With the MySQL backend that command always connects to a MySQL or MariaDB server, whatever the requests use.
:::

## Size the connection pools {#pools}
Each tenant in use has a small pool of connections. Three settings limit them:

| Setting | Default | Meaning |
|---|---|---|
| `TENANCY_PRO_POOL_MAX_CONNECTIONS` | 3 | Connections for one tenant |
| `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` | 300 | Connections for all tenants together |
| `TENANCY_PRO_MAX_ACTIVE_POOLS` | 100 | Tenants with an open pool |

The number of tenants that can be active at the same moment is the smaller of the third setting and the second divided by the first. With the defaults that is 100.

1. Look up `max_connections` on your database server.
2. Take off what the central database, your workers and your own tools need, and leave some room. A pool that is being closed keeps its connections until they are returned.
3. Divide by the number of servers you run. The limits count for one process.
4. Set the total to what is left.

When a new tenant needs a pool and there is no room, the pool that has been idle longest is closed. When every pool is in use, the request gets a 503.

## Sharing one database {#shared}
{{state:shared-database}}
A tenant stored with `database_mode = default` is refused with `tenant uses default database mode, which cannot be served yet`. Give each tenant a database of its own. [ADR-0006](repo:docs/DECISIONS/ADR-0006-database-mode.md) explains why.

## How the engines compared under load {#load}
These figures are from one computer on 25 December 2026, with an older build of a sample application. The three servers kept their data in memory, SQLite was on a hard disk, and other programs were compiling at the time. They show that the crate works on each engine under load. **They do not rank the databases.**

| Engine | 1 client | 16 clients | 64 clients |
|---|---|---|---|
| SQLite | 4,533 | 7,849 | 7,371 |
| MySQL 8 | 644 | 1,187 | 1,044 |
| PostgreSQL 16 | 768 | 1,577 | 1,410 |
| MariaDB 10.11 | 731 | 1,168 | 1,073 |

Operations per second, the middle value of repeated runs. A second set of runs on PostgreSQL was lower: 712, 1,060 and 1,053. There were 90 runs, no errors and no answer from the wrong tenant. On a server that stores its data on a hard disk, the same code reached about 7 operations a second, because one commit took around 750 milliseconds. Your disk matters more than anything in this table.
