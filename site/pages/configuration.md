title: Settings
description: Every TENANCY_PRO_ setting with its default and limits, and the framework settings a tenant application needs.

# Settings
> TenancyPro reads its settings from the environment when the application starts. When something is wrong it does not start, and lists every problem at once.

{{state:boot-checks}}

## Finding the tenant {#tenant}
| Setting | Default | Meaning |
|---|---|---|
| `TENANCY_PRO_ENABLED` | `true` | With `false`, every route in the `web` and `api` groups answers 404, central ones included. Routes registered with `Routing::routes` still answer |
| `TENANCY_PRO_RESOLVER` | `domain` | `domain`, `path`, `header`, `query` or `origin`. [Which one to use](/guide/requests/#ways) |
| `TENANCY_PRO_STRICT_MODE` | `true` | Refuses unsafe session settings and the next setting. Leave it on in production |
| `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` | `false` | Refused in strict mode. Without strict mode it lets work outside a tenant use the central connection. Tenant routes still answer 404 |

## Connections {#connections}
| Setting | Default | Meaning |
|---|---|---|
| `TENANCY_PRO_POOL_MAX_CONNECTIONS` | `3` | Connections for one tenant, in one process |
| `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` | `300` | Connections for all tenants together, in one process. At least the number above |
| `TENANCY_PRO_MAX_ACTIVE_POOLS` | `100` | Tenants with open connections at the same time |
| `TENANCY_PRO_POOL_IDLE_TIMEOUT` | `300` | Seconds until an unused tenant's connections are closed |
| `TENANCY_PRO_POOL_ACQUIRE_TIMEOUT` | `10` | Seconds the database driver waits for a free connection in one tenant's pool. Then the query fails. When the connection budget is full, the request gets a 503 at once, not after this wait |

[How to choose these numbers](/databases/#pools)

## Remembered tenants {#cache}
| Setting | Default | Meaning |
|---|---|---|
| `TENANCY_PRO_CACHE_TTL` | `300` | Seconds a tenant is remembered. `0` looks it up every time, 86,400 is the limit |
| `TENANCY_PRO_NEGATIVE_CACHE_TTL` | `60` | The same for a name that belongs to nobody |
| `TENANCY_PRO_CACHE_MAX_ENTRIES` | `10000` | Tenants remembered at most |

## Backup {#backup}
These are read when a backup command runs, not when the application starts.

| Setting | Default | Meaning |
|---|---|---|
| `TENANCY_PRO_BACKUP_DIR` | The tenant's own folder | An existing folder for all backups, as an absolute path |
| `TENANCY_PRO_BACKUP_TIMEOUT` | `1800` | Seconds one backup or restore may take |
| `TENANCY_PRO_BACKUP_ROUTINES` | `false` | Include stored routines, triggers and events |
| `TENANCY_PRO_MYSQLDUMP`, `TENANCY_PRO_MYSQL` | `mysqldump`, `mysql` | Where the MySQL tools are |
| `TENANCY_PRO_PG_DUMP`, `TENANCY_PRO_PG_RESTORE` | `pg_dump`, `pg_restore` | Where the PostgreSQL tools are |

## The test page {#test-page}
| Setting | Default | Meaning |
|---|---|---|
| `TENANCY_PRO_CONSOLE` | `false` | One of the [four switches](/test-page/#on) of the test page |
| `TENANCY_PRO_ADMIN_HOST` | empty | The central domain the Admin Console answers on |
| `TENANCY_PRO_CONSOLE_API_PREFIX` | `/api` | Where your API routes start |

## Settings of the framework {#framework}
| Setting | Value |
|---|---|
| `DB_CONNECTION` | The name of your central connection, for example `mysql` |
| `DATABASE_URL` | The central database. Start it with `mariadb://` for MariaDB |
| `SESSION_DRIVER` | `database`. Strict mode refuses the others |
| `CACHE_STORE` | `database`, so that each tenant has its own cache table |

[The complete list of values that keep tenants apart](/security/#required)
