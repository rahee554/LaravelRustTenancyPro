title: Security and isolation
description: What keeps tenants apart, what you have to set, the risks that stay with you and how to report a problem.

# Security and isolation
> The rule is short: when it is not certain which tenant some work belongs to, the work stops with an error. It never goes on with the central database.

## What keeps tenants apart {#layers}
1. **The request.** A request without a known, active tenant is refused before your code runs. Your handler cannot forget the check.
2. **The connection.** Inside a request, a job or a seeder, the default connection is that tenant's. Outside one, a query that does not name its connection is refused.
3. **The helpers.** Cache, files, mail, channels and limits ask for a tenant. Without one they return an error.
4. **The start.** The application does not start with the tenancy or session settings that would weaken this. Cache, queue and mail settings are not checked at start (see below).
5. **The server, if you want it.** With a [database user per tenant](#database-users), the database itself refuses a tenant's connection on another tenant's data.

Layers 1 to 4 are application code. They do not stop a query that names another database on purpose. Layer 5 does.

## What you have to set {#required}
Strict mode checks the session settings when the application starts. **Nothing checks the cache, queue and mail settings yet**, so go through this list yourself.

| Setting | Value | Why |
|---|---|---|
| `SESSION_DRIVER` | `database` | Sessions stay in the tenant's database and can be ended |
| `SESSION_CONNECTION`, `SESSION_DOMAIN` | Not set | One would put all sessions in one place, the other would share the cookie between hosts |
| `CACHE_STORE` | `database` | `memory` and `redis` are shared by all tenants |
| `DB_CACHE_CONNECTION`, `DB_CACHE_LOCK_CONNECTION` | Not set | A fixed connection puts every tenant's cache or locks in one database |
| `DB_QUEUE_CONNECTION`, `DB_QUEUE_FAILED_CONNECTION` | The central connection | The queue is shared, and workers look there |
| `TENANCY_PRO_STRICT_MODE` | `true`, the default | Turning it off turns the session checks into warnings |

## A database user per tenant {#database-users}
{{state:db-users}}

It is off unless you ask for it. On MySQL 8.0.18 and later the crate makes a restricted user for each new tenant, with a random password. Turn it on in your settings:

```rust
let settings = settings.with_db_users(DbUserSettings { enabled: true, ..Default::default() });
```

`--username` and `--password-file` do not make a user. They store the login and password of a user you made yourself, and the central database keeps that password. Use both or neither:

```shell
cargo run -- tenant:create acme --domain=acme.example.com --database=tenant_acme --username=acme_app --password-file=acme.pass
```

The file holds the password and nothing else, not even a line end. Keep it outside the repository and delete it afterwards.

A user that the crate makes gets all privileges on its tenant's database, and on no other. It may sign in from `localhost`. Set `host` when your application runs on another computer, and keep it as narrow as you can. On PostgreSQL the same thing is a [role](/databases/#postgresql). The crate refuses to make the user on MariaDB. A login you store with `--username` is not checked against the server.

{{state:db-accounts}}

## Sign in as a customer {#impersonation}
{{state:impersonation}}

A token works once, for 60 seconds unless you choose longer, and for 15 minutes at most. Only a hash of it is stored. Two things cannot be skipped: your own policy has to approve the person before a token is made, and the audit record has to be written before the sign-in is returned.

You write the policy, the place the audit record goes, the route, and the update that marks the token as used. Do that update in a transaction, or a dropped connection can make a valid first use look like a second one.

## What is not kept apart {#not-isolated}
These parts of Laravel Rust 0.5.0 are shared. Do not use them for a tenant's data:
- search indexes
- workflows
- SMS senders
- notification channels of your own that write to a database
- Slack interactions

The queue tables are shared too. `queue:failed`, `queue:retry all` and `queue:flush` act on the jobs of every tenant.

## Risks that stay with you {#risks}
- **Tenant passwords are readable in the central database.** `Secret` keeps them out of logs and output, but they are not encrypted where they are stored. Whoever can read the central database, or a backup of it, can read them.
- **Whoever can write to the queue tables can run a job as any tenant.** Jobs are not signed. Give only the application and its workers that right.
- **Your own raw SQL is not checked.** A query that names another database is stopped only by the server, with a database user per tenant.
- **A tenant job without `TenantJob` is a central job.** The framework has no way to add the middleware to every job.

## Checked by machine {#machine}
The rules that matter most are also checked by machine, for every input of a model: 28 checks over about 1.5 million cases. Seven of them are proofs of known defects in the PostgreSQL restore and the purge, which are being fixed. These checks cover models of the rules, not the Rust code, so they do not replace the tests. The contracts are in `proofs/`, and `python .axonloop/axonloop.py prove` runs them.

## Report a problem {#report}
Please do not open a public issue. [SECURITY.md](repo:SECURITY.md) says how to report it in private. The [review of the code](repo:docs/SECURITY-REVIEW.md) from 20 December 2026 lists what was found and corrected. It was made by the project, not by an outside party.
