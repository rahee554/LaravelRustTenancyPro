title: Troubleshooting
description: Error messages of TenancyPro with their cause and the fix, for start, requests, commands and jobs.

# Troubleshooting
> Look for the message or the status code you see. Messages are shown here as the crate prints them.

## The application does not start {#start}
| Message | Fix |
|---|---|
| `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true is refused while TENANCY_PRO_STRICT_MODE=true` | Remove `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` |
| `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS must be at least TENANCY_PRO_POOL_MAX_CONNECTIONS` | Raise the total or lower the number for one tenant |
| `` unknown TENANCY_PRO_RESOLVER `...`; use domain, subdomain, path, header, query or origin `` | Use a name from the message. `subdomain` is in the beta; it needs `TENANCY_PRO_BASE_DOMAINS` |
| `SESSION_DRIVER=cookie ... cannot be revoked` | Set `SESSION_DRIVER=database` |
| `SESSION_DRIVER=memory stores every tenant's sessions in one place` | In your tests: set `SESSION_DRIVER` to `database` in `src/testing.rs`, which a new application sets to `memory` |
| `SESSION_CONNECTION is set` or `SESSION_DOMAIN is set` | Remove that setting |

## A page answers with an error {#http}
| You see | Why | Fix |
|---|---|---|
| 404 on every tenant route | The domain belongs to no tenant, the tenant is not active, or the provider was registered without `with_http` | Run `tenant:list`. Compare your code with [step 4](/getting-started/#wiring) |
| 404 for a tenant you just activated | The server remembers the earlier answer | Wait for `TENANCY_PRO_CACHE_TTL`, or restart the server while you develop |
| 400 before your code runs | The framework does not trust the host | Add the tenant's host to the [trusted hosts](/guide/requests/#trusted-hosts) |
| 500, `Table '....sessions' doesn't exist` | The tenant's database has no session table | Add the sessions migration to your core tenant migrations and run `tenant:migrate` |
| 500, `You have an error in your SQL syntax ... on duplicate key update` | A MariaDB server is used as if it were MySQL | Start `DATABASE_URL` with `mariadb://` and call `with_mariadb()` |
| 503, `tenant connections are busy; retry later` | The connection budget for tenants in this process is full, so the request is refused at once | Raise the [connection settings](/configuration/#connections), within what the server allows |
| 503, `Service Unavailable` with `Retry-After` | The central database could not be read | Check the central database. The request was refused, not sent somewhere else |

## A query or command is refused {#queries}
| Message | Why | Fix |
|---|---|---|
| `` database connection `tenancy-pro:no-tenant-scope` isn't defined `` | Something used the default connection outside a tenant | For a command, add `--database=mysql`, with your central connection's name. In code, name the connection |
| `no tenant owns the domain ...` | The domain is not in the central database | Check the spelling, or create the tenant |
| `invalid domain: ...` | The host has a path, a wildcard, an IP address or a wrong port | Give only the host name, such as `shop.example.com` |
| `module X is enabled but has no migrations registered` | The module is missing in `ModuleMigrations` | Register it, as in [modules](/guide/modules/) |
| `--username needs --password-file` | Only one of the two was given | Give both or neither |
| `tenant ... is active; suspend, block or deactivate it first` | `tenant:drop` refuses active tenants | Run `tenant:suspend` first |
| `tenant uses default database mode, which cannot be served yet` | The tenant has no database of its own | Every tenant needs one. [Why](/databases/#shared) |

When a migration fails half way, the ones before it stay applied. Correct it and run `tenant:migrate` again.

## Jobs {#jobs}
**A job fails with "attempted more than its 1 tries allow".** The job was put back because no connection was free or the tenant could not be looked up. The framework counts that as a try, and one try is the default. Give tenant jobs more: `#[job(tries = 5)]`.

**A job of a suspended tenant fails.** That is intended. Activate the tenant and retry the job.

## Still stuck {#more}
The [setup runbook](repo:docs/AGENT-SETUP.md) lists more cases, each with the source file behind it. If you think one tenant can see another one's data, [report it in private](/security/#report).
