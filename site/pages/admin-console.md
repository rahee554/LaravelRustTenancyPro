title: The Admin Console
description: A signed-in web console for your tenants: create, check, back up, migrate, put in maintenance, suspend, edit homepages, see database sizes and errors. Off unless you turn it on.

# The Admin Console
> A web console for the people who run your tenants. Operators sign in with a one-time code; every change is checked, written to the audit log and can be done from the command line too.

{{state:admin-console}}

The console is for production servers as well as your own computer. It is off by default. When it is on, it answers only on your central domain and only to signed-in operators. Each person has one of three roles (see [Roles](#roles)), and each page and action checks the role again.

This page shows what the console does now, and what is not finished yet ([see below](#not-finished)). The screenshots use made-up tenants.

## Turn it on {#on}
Four things, with the settings below. With the console on and a setting wrong, the application does not start and says why.

1. Register the provider in your application, after the tenancy provider: `TenancyAdminProvider`. Build with the `admin-console` feature.
2. Set `TENANCY_PRO_ADMIN=true`.
3. Set the server token (see [Sign in](#sign-in)).
4. Outside `APP_ENV` `local` and `testing`, list who may reach the console in `TENANCY_PRO_ADMIN_ALLOW_IPS`.

| Setting | Default | What it does |
|---|---|---|
| `TENANCY_PRO_ADMIN` | `false` | Turns the console on |
| `TENANCY_PRO_ADMIN_HOST` | empty | The central domain the console answers on. May stay empty only when the application has exactly one central domain |
| `TENANCY_PRO_ADMIN_TOKEN` | none | The server token: 64 hex digits from `tenancy:admin-token`. Required while the console is on. Never printed |
| `TENANCY_PRO_ADMIN_ALLOW_IPS` | empty | Addresses and networks that may connect, comma separated. Required outside `local` and `testing`; empty there means loopback only |
| `TENANCY_PRO_ADMIN_PROXIES` | empty | Proxies allowed to report the client's address. A listed proxy must add to `X-Forwarded-For` itself and send `X-Forwarded-Proto: https` |
| `TENANCY_PRO_ADMIN_SECOND_FACTOR` | `true` | Asks for the one-time code at sign-in. Turn it off only on a loopback host with no proxy |
| `TENANCY_PRO_ADMIN_IDLE` | `900` | Seconds a session may sit idle, at most 3600 |
| `TENANCY_PRO_ADMIN_LIFETIME` | `28800` | Seconds before a session ends, at most 86400 |
| `TENANCY_PRO_ADMIN_ROW_LIMIT` | `50` | Rows per page where lists show them, at most 200 |
| `TENANCY_PRO_ADMIN_SIZE_KEEP_DAYS` | `90` | Days of database-size history kept per tenant |
| `TENANCY_PRO_ADMIN_SIZE_WARN_MB` | `0` | Marks a tenant bigger than this many MB. `0` turns the mark off; nothing is blocked |

`TENANCY_PRO_ADMIN_DANGEROUS` (default `false`) turns on the owner's restore, deletion, purge, central migration and root login pages. Until it is `true` those pages refuse. `TENANCY_PRO_ADMIN_ROWS` (default `false`) is a second switch for the row view; the page that uses it is not covered here.

:::note
Behind a reverse proxy, the console trusts the proxy only when it is listed both in `TENANCY_PRO_ADMIN_PROXIES` and in your application's trusted proxies. Without HTTPS from that proxy, sign-in is refused.
:::

## Sign in {#sign-in}
There is no password. Each sign-in needs three things:

1. A **sign-in key**, from a link the server prints. A link works once and for 10 minutes.
2. A **6-digit code** from an authenticator app.
3. The **server token**, the value of `TENANCY_PRO_ADMIN_TOKEN`.

Set it up once, on the server:

```text
tenancy:admin-token                  prints TENANCY_PRO_ADMIN_TOKEN=...; put it in your environment
tenancy:admin-operator ana --role owner
tenancy:admin-totp ana               add the one-time code to an authenticator app
tenancy:admin-link ana               prints a sign-in link for ana, valid 10 minutes
```

Open the link, enter the code and the server token, and sign in. A new server token ends every session and every unused link, and each running process must be restarted before the new token counts.

![The sign-in page, with the sign-in key filled in](/assets/admin-console/sign-in.png)

| Command | What it does |
|---|---|
| `tenancy:admin-token` | Prints a new server token. Writes nothing |
| `tenancy:admin-operator NAME --role ROLE` | Creates an operator or changes the role. `--disable` and `--enable` turn one off or on; `--list` lists them |
| `tenancy:admin-totp NAME` | Sets up the one-time code. `--remove` takes it away |
| `tenancy:admin-link NAME` | Prints a single-use sign-in link |
| `tenancy:admin-sessions` | Lists sessions. `--end-all` ends every session and unused link |
| `tenancy:admin-check [TENANT]` | Checks tenant databases for the lists. Without a tenant, all of them |

## Roles {#roles}
A higher role may do everything a lower one may.

| Role | Can |
|---|---|
| Viewer | Read every page: tenants, a tenant's tabs, migrations, backups, databases, errors, jobs |
| Operator | Viewer, plus: maintenance, suspend and activate, back up, migrate, check, edit and switch homepages, measure database sizes, mark errors solved, cancel jobs, set up and seed modules for one tenant |
| Owner | Operator, plus: create tenants, rename, add and remove domains, set module rules and the default homepage for new tenants, the audit log, sessions, and the test page |

A viewer who opens a changing address gets a refusal with a link back. Changes are POST requests with a token and the exact origin; the audit row is written before the change.

## Tenants {#tenants}
The **Tenants** page lists every tenant, 50 to a page, with its status, engine, size, pending migrations, last backup and when it was last checked, and the reason if a check failed. Search by id, name or domain. **Check all** reads each tenant's engine, size and pending migrations. The lists read the figures stored by the last check and do not open tenant databases.

Each tenant has tabs with their own addresses:

| Tab | Shows |
|---|---|
| Overview | The facts and the one-click actions. Uses the last check and opens no tenant database |
| Database | The tables, columns, indexes and migrations, read live with a time limit |
| Modules | Each module's tables and migrations for this tenant |
| Homepage | The tenant's homepage: on or off, editor, preview |
| Backups | The tenant's backup files on this server |
| Errors | Recent errors of this tenant |

![A tenant's Overview, with the one-click actions](/assets/admin-console/tenant-overview.png)

### One-click actions {#actions}
Every action on the Overview tab is one button. Each one shows what it does first, and the change is written to the audit log.

- **Maintenance** (operator): visitors read a maintenance page with your message. No data changes. You can change the message or end maintenance. A panel shows which other servers follow the change.
- **Suspend** (operator): visitors are turned away until somebody activates the tenant. A reason is required. Tick **Show the reason to visitors** to show it; otherwise visitors see the same plain answer as for an unknown tenant. **Activate** serves the tenant again.
- **Back up now** saves a copy of the tenant's database on this server.
- **Migrate now** runs the pending migrations. **Back up first** is ticked by default.
- **Check now** reads the engine, the size and what is pending.

![A tenant in maintenance. The message is shown in the form and the button ends it](/assets/admin-console/maintenance-on.png)

![A suspended tenant, with its reason and the activate button](/assets/admin-console/suspended.png)

Long work runs as a job. The **Jobs** page shows progress, and an operator can cancel a job that has not finished.

### Create a tenant {#create}
Owners use **New tenant**. Give an id (small letters, digits, `-` and `_`; it cannot be changed later), an optional name and the first domain. The server makes the tenant's database and its login, so there is no password to type. The new tenant stays inactive until you activate it. A checkbox sets whether it starts with its homepage on; the owner default applies if you leave it.

![The New tenant form](/assets/admin-console/new-tenant.png)

## Modules {#modules}
A module is a part of your application with its own tables and, if it has them, default data. The **Modules** page lists the modules of your application and how many tenants have each one. On a tenant's **Modules** tab, turn a module on or off. Turning a module on adds what it needs; turning one off keeps its data and is refused while another module needs it. **Migrate and seed** runs the module's migrations and then its default data, with a backup first ticked.

Owners set a rule for each module: **every tenant**, **ticked for new tenants**, or **only on request**. The rule decides what `tenant:create` and the create form turn on. "Every tenant" starts a job over the tenants that lack the module; a save applies to at most 1000 at a time, so save again for the rest.

Default data runs **at least once**. A seeder that fails or stops runs again from its start, so write seeders that are safe to repeat. Do not run `tenant:seed` for a tenant while a console job works on it.

## Homepages {#homepage}
A tenant can have a simple homepage: a title, two colours, a logo and up to 20 sections of text. On the **Homepage** tab, turn it on or off with one click, edit it, preview it and save. The preview opens in a new tab. Owners choose the default for new tenants on **Homepage of new tenants**.

The homepage is shown at `/` of the tenant's domain only if your application adds it. One line in the provider does that, and your own page for `/` always wins:

```rust
TenancyServiceProvider::new()
    .with_http(resolver, tenancy)
    .with_homepage(&central_domains, StorageSettings::local())
```

## Database sizes {#sizes}
The **Databases** page shows the total size of the tenant databases, the size per engine, each tenant's size and its growth over 7 days. **Measure sizes** measures every tenant as one job. A tenant's Database tab also measures that tenant while you wait, with a time limit.

![The Databases page after a measurement. Two tenants could not be reached; their older figure is used and the reason is shown](/assets/admin-console/databases.png)

SQLite tenants show their file size. The rows-per-table and data-versus-index split need SQLite's `dbstat` option; without it only the file total is shown. MySQL and MariaDB figures are estimates, because a tenant login cannot read every index size. Tenants in a shared database have no size of their own. One measurement per tenant per day is kept for `TENANCY_PRO_ADMIN_SIZE_KEEP_DAYS` days. `tenant:usage --store` makes the same measurement from the command line, for a daily schedule.

## Errors {#errors}
The **Errors** page lists failures of requests, queue jobs, commands, migrations, backups and console jobs. Filter by tenant (or `@central`), kind, state and time. An operator marks an error solved; it opens again if it happens again. Errors are stored in the central table `tenancy_error_log` (run `migrate` after upgrading).

| Setting | Default | Meaning |
|---|---|---|
| `TENANCY_PRO_ERROR_LOG` | `true` | `false` records nothing |
| `TENANCY_PRO_ERROR_LOG_DAYS` | `30` | Entries not seen this long are removed |
| `TENANCY_PRO_ERROR_LOG_PER_TENANT` | `200` | Most entries of one tenant |
| `TENANCY_PRO_ERROR_LOG_MAX_ROWS` | `5000` | Most entries in all |

Secrets are not stored: only listed words of a message are kept, a request is named by its route pattern, and no body, header, query value or SQL value is read.

## Restore, deletion and purge {#danger}
Owners see these pages only when `TENANCY_PRO_ADMIN_DANGEROUS=true`. Each one shows what will happen before it changes anything, and asks for the tenant id again.

- **Restore** a tenant from a backup file (`/tenants/{id}/restore`).
- **Schedule a deletion** after a grace period, or cancel it (`/tenants/{id}/deletion`).
- **Purge** the tenants whose grace period has ended (`/deletions/purge`).
- **Central migrations** (`/migrations/central`).

The same actions exist on the command line: `tenant:restore`, `tenant:schedule-drop` and `tenant:purge-due`.

## Database root logins {#root-logins}
An owner can store the login of the database administrator that creates and drops tenant databases: **Databases**, then **Root logins** (`/databases/logins`). There is one for MySQL or MariaDB and one for PostgreSQL. It needs `TENANCY_PRO_ADMIN_DANGEROUS=true` and the central migrations.

- The login is tested first. One that cannot connect is not stored. The test also says whether the account may create databases and users.
- Server, user and password are stored encrypted, with `TENANCY_PRO_ROOT_KEY` (`base64:` and 32 random bytes) or else with `APP_KEY`. The password is never shown again, and the audit log never has it.
- While a login is stored, only that one is used. If it cannot be decrypted or the server refuses it, creating and dropping tenants stops with a message. Remove it to use the configured connection again.

:::note
The encryption protects a copy of the database. Whoever has both the database and the key can decrypt the login, so keep the key out of the database's backups.
:::

## Tests page for owners {#tests}
Owners see the test page at `/tenancy-pro/tests`. It is for checking the console and your tenants from the browser; viewers and operators do not see it. Its screenshot follows later.

## PostgreSQL tenants {#postgres}
The console works with tenants on MySQL and MariaDB, SQLite and PostgreSQL. A PostgreSQL tenant is created, migrated, seeded and dropped by the package itself when the `postgres` feature is on; it needs a PostgreSQL server you have configured. The create form offers only engines your application has configured. Two limits: PostgreSQL shared-database tenants (row-level security) are refused by the new loader, and the admin login needs `CREATEDB` and `CREATEROLE` on PostgreSQL 15 or newer. On 14 and older it needs a superuser. See [Databases](/databases/) for the server setup.

## Commands and pages at a glance {#glance}
| Page | Role | Address |
|---|---|---|
| Tenants and a tenant's tabs | viewer | `/tenancy-pro/tenants`, `/tenancy-pro/tenants/{id}` |
| New tenant | owner | `/tenancy-pro/tenants/new` |
| Modules | viewer (rules: owner) | `/tenancy-pro/modules` |
| Migrations, Backups, Databases, Errors | viewer | `/tenancy-pro/migrations`, `/backups`, `/databases`, `/errors` |
| Root logins | owner | `/tenancy-pro/databases/logins` |
| Jobs | viewer (cancel: operator) | `/tenancy-pro/jobs` |
| Audit, Sessions, Tests | owner | `/tenancy-pro/audit`, `/sessions`, `/tests` |

## Not finished {#not-finished}
- **Restore, scheduled deletion and purge** are in the console, but off until `TENANCY_PRO_ADMIN_DANGEROUS=true`. Their live runs on a real server are still to do.
- **Live tests on real servers** for the newest parts (modules on each engine, the error log, sizes, PostgreSQL tenants) are still to run. They have not been run against real servers yet.
- **The visitor's suspension reason** was checked by hand in a real browser on the demo (SQLite, 2026-12-25): the reason was shown escaped, and activating the tenant served it again. A repeatable automated test of it is still to be added.
- **The Modules and Tests screenshots** follow later.
