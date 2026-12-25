title: Comparison
description: TenancyPro next to laravel-rust-tenancy, feature by feature, with the version each statement was checked against.

# Comparison with laravel-rust-tenancy
> There is another tenancy package for Laravel Rust, and today it does more than this one. Use this page to find out which one fits you.

:::note
**Choose laravel-rust-tenancy** if you want a published package, PostgreSQL with all commands, tenants that share a database, or one command that migrates every tenant.

**Consider TenancyPro** if your servers run MariaDB, if you are on Laravel Rust 0.5.0, or if tenants have different sets of modules. Accept that it is a beta.
:::

## What was compared {#checked}
| | TenancyPro | laravel-rust-tenancy |
|---|---|---|
| Version | 0.1.0, the development version of {{updated}} | [0.4.0-beta.2](https://jonobuilds.github.io/laravel-rust-tenancy/project/changelog), of 22 December 2026 |
| Checked against | The source code | Its [documentation](https://jonobuilds.github.io/laravel-rust-tenancy/guide/introduction), read on 25 December 2026. Its code was not run |
| Works with | Laravel Rust 0.5.0 | [Laravel Rust 0.4.0 only](https://jonobuilds.github.io/laravel-rust-tenancy/reference/version-pairing) |
| Where to get it | crates.io, as 0.1.0-beta.1 | crates.io, as a beta |
| Outside review | None yet | [Security reviews](https://jonobuilds.github.io/laravel-rust-tenancy/project/security-reviews) dated December 2026. Their page says one was written by the author and the others by reviewers who did not write the package |

Neither package is part of the framework or made by its authors. Speed was not compared. Its documentation also has an open list of [known limits](https://jonobuilds.github.io/laravel-rust-tenancy/project/known-limits), which is worth reading for both packages, because many of them come from the framework.

Their statements come from their published documentation for 0.4.0-beta.2, not from the older copy we keep locally (0.3.0-beta.1). An earlier version of this page was based on their version 0.3 and was out of date. This one replaces it.

## The count {#counts}
{{counts}}

Something that is still being built here counts as not there. The tables below are the source of these numbers.

## Where theirs goes further {#theirs}
- PostgreSQL has the full set of commands, and a role per tenant with passwords that can be changed.
- Migrations run for every tenant in one command, or [in batches with a first small group](https://jonobuilds.github.io/laravel-rust-tenancy/database/rolling-migrations).
- Tenants can [share one database](https://jonobuilds.github.io/laravel-rust-tenancy/database/choosing-a-mode). They call this experimental.
- Backup for three engines, workflows, tenant links, resource syncing, usage figures, an installer and test helpers.

Much of it is in progress: see [our roadmap](/roadmap/#in-progress).

## Where ours goes further {#ours}
- MariaDB is supported and tested. [Theirs refuses it](https://jonobuilds.github.io/laravel-rust-tenancy/database/mysql).
- Each tenant can have its own set of modules, with their migrations and starting data.
- Queued mail keeps its tenant, and each tenant can have its own sender.
- One limit covers the connections of all tenants together.

## Features {#features}
{count:Features}
| Feature | TenancyPro | laravel-rust-tenancy | Result |
|---|---|---|---|
| A database per tenant | Yes | Yes | Both |
| Tenants in one shared database | In the code; not yet run live | Experimental | Theirs |
| MySQL | Tested on 8.4 | Tested on 8.4 | Both |
| MariaDB | Tested on 10.4 | Refused | Ours |
| PostgreSQL | Connections and roles, no commands to create or migrate | Complete | Theirs |
| SQLite | Connections and one file per tenant. Backup works. No migrate command for SQLite tenants yet | Commands too, experimental | Theirs |
| One database engine per tenant | In progress: in the code; not yet run live | Not in its documentation | None |
| A database user per tenant | MySQL and PostgreSQL, when you ask for it | MySQL and PostgreSQL, with password change and repair | Theirs |
| Databases made ahead of time | In progress: in the code; not yet run live, for MySQL and MariaDB | PostgreSQL and SQLite | Theirs |
| Several database servers | A host per tenant, on the admin connection's server only. Commands list and check them | A registry with add, check and remove | Theirs |
| Limit on connections | Per tenant and for all tenants together | Per tenant, and on the number of idle tenants | Ours |
| Tenant from domain, path, header, query or origin | Yes | Yes | Both |
| Tenant from a subdomain | Yes, one label below a configured base domain | Yes | Both |
| No tenant, no central data | Refused | Refused | Both |
| Host names compared in one form | Yes | Yes | Both |
| Main domain and redirect to it | In progress: in the code; not yet run live | Yes | Theirs |
| Links and signed links for a tenant | Checks a signature and writes the tenant parameter. Building links is not done | Yes | Partly |
| Modules per tenant | Yes, with migrations and seeders | Not in its documentation | Ours |
| Migrate all tenants, in batches | In progress: in the code; not yet run live | Yes, with pause and retry | Theirs |
| Seeders for tenants | Per module, recorded so they run once | Yes | Both |
| Homepage from the tenant's profile | Yes | Not in its documentation | Ours |
| Settings per tenant | Yes, with typed values | Yes | Both |
| Events when a tenant changes | Yes | Yes | Both |
| Queued jobs that keep their tenant | Yes. Real workers are still being tested | Yes | Both |
| Queued mail that keeps its tenant | Yes | [Not possible, send from a job](https://jonobuilds.github.io/laravel-rust-tenancy/features/queued-jobs) | Ours |
| Mail sender per tenant | Yes. You supply the part that sends | Not in its documentation | Ours |
| Cache and locks | Tenant-prefixed cache keys; no lock helper | Tenant-aware cache stores; locks, rate limits and password resets are per tenant when one is the default store | Theirs |
| Request and sign-in limits per tenant | Yes | Yes | Both |
| Files per tenant | Yes | Yes | Both |
| Sessions per tenant | Yes | Yes | Both |
| Broadcast channels per tenant | Partly: naming and authorization are functions that the application registers | Yes | Theirs |
| Tenant in log lines | Yes | Yes | Both |
| Spawned tasks and streams | In progress: in the code; not yet run live | Yes | Theirs |
| Workflows | Written, not tested yet | Yes | Theirs |
| Maintenance | One tenant, all, or the central application | One tenant or all. Also holds back their jobs | Both |
| Deletion after a grace period | Yes, with a backup first | Experimental | Both |
| Backup | MySQL and MariaDB | Three engines, with an encrypted manifest | Theirs |
| Restore | MySQL and MariaDB. Backs up the current data first. PostgreSQL restore is being fixed: do not use it yet | Three engines, experimental | Partly |
| Sign in as a customer | Token, policy and audit record. Sign-in routes are being in the code; not yet run live | Token, sign-in and the end of it | Partly |
| Sign-in handed from the central site to a tenant | Token only, experimental | Experimental | Partly |
| Central rows copied into tenants | In progress: in the code; not yet run live | Experimental | Theirs |
| Test helpers for your application | In progress: in the code; not yet run live | Yes | Theirs |

## Commands {#commands}
Their names are from the [command reference](https://jonobuilds.github.io/laravel-rust-tenancy/reference/console-commands) of 0.4.0-beta.2.

{count:Commands}
| Task | TenancyPro | laravel-rust-tenancy | Result |
|---|---|---|---|
| Set up an application | In progress: `tenancy:install` in the code; not yet run live | `tenancy:install` | Theirs |
| Create a tenant | `tenant:create` also adds the tenant and its domain | `tenants:create-database` for tenants your code added | Ours |
| List tenants | `tenant:list` | `tenants:list`, also as JSON | Theirs |
| Show one tenant | `tenant:show` | `tenants:list --tenant` | Both |
| Switch a tenant on or off | `tenant:activate`, `tenant:suspend` | None | Ours |
| Migrate | `tenant:migrate`, one tenant, with a dry run | `tenants:migrate`, one or all | Theirs |
| Migrate in batches | In progress: `tenant:rollout` in the code; not yet run live | `tenants:migrate --rolling` | Theirs |
| Migration status | `tenant:migrate-status` | `tenants:migrate:status` | Both |
| Start again with an empty database | In progress: `tenant:migrate-fresh` in the code; not yet run live | `tenants:migrate-fresh` | Theirs |
| Add starting data | `tenant:seed`, one tenant and module | `tenants:seed`, one or all | Theirs |
| Switch modules on and off | `tenant:module:enable`, `tenant:module:disable` | None | Ours |
| Run your own command per tenant | In progress: `tenant:run` written and tested on SQLite, not reviewed | `tenants:run` | Theirs |
| Maintenance | `tenant:maintenance` | `tenants:down`, `tenants:up` | Both |
| Find problems | `tenancy:check`, for pending work. `tenant:doctor` is in progress: in the code; not yet run live | `tenants:doctor`, also for lost databases and wrong rights | Theirs |
| Back up | `tenant:backup`, one tenant | `tenants:backup`, one or all | Theirs |
| Restore | `tenant:restore`, MySQL and MariaDB. Not for PostgreSQL yet | `tenants:restore`, experimental | Partly |
| Drop a tenant | `tenant:drop` | `tenants:drop-database` | Both |
| Schedule a deletion | `tenant:schedule-drop`, `tenant:purge-due` | `tenants:schedule-deletion`, `tenants:delete-due` | Both |
| Database users | In progress: `tenant:db-users` in the code; not yet run live | `tenants:db-users` | Theirs |
| Databases made ahead of time | In progress: in the code; not yet run live, for MySQL and MariaDB | `tenants:pending-create`, `-list`, `-clear` | Theirs |
| Database servers | Commands list, show and report status. In progress: `tenancy:server-add`, `-trust`, `-check`, `-remove` in the code; not yet run live | `tenants:server-add`, `-list`, `-check`, `-trust`, `-remove` | Partly |
| Size of each tenant | In progress: `tenant:usage` in the code; not yet run live | `tenants:usage` | Theirs |
| Copy central rows again | In progress: `tenant:sync` in the code; not yet run live | `tenants:sync` | Theirs |
| Record a database's identity | None yet | `tenants:mark-ready`, `tenants:record-identity` | None |

Did we get something wrong about the other package? [Tell us in an issue](https://github.com/rahee554/LaravelRustTenancyPro/issues) and we will correct it.
