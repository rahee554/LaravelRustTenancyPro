# ADR-0005 amendment: rotating a tenant's database account

Status: implemented (task PARITY-DBUSERS-001). Related: ADR-0005, ADR-0010.

## Problem
A password change must not lock a tenant out, also when the command dies half way, and running servers must keep working until they have reloaded the tenant.

MySQL 8 can hold two passwords (`RETAIN CURRENT PASSWORD`), but the server does not say which of the two a stored password is. After a crash between `ALTER USER` and the central update, a second rotation with `RETAIN` would discard the stored password, and one without it could too. PostgreSQL has one password per role.

## Decision
Each tenant has two fixed account names on both engines: `u_`/`v_<database>` (MySQL), `tr_`/`tq_<database>` (PostgreSQL). The tenant row names the one in use. Rotation only ever creates the other one.

| Step of `rotate` | A crash after it leaves | Next run |
|---|---|---|
| Mark the account in use | one extra comment | nothing to do |
| Create the other account and grant it | a marked account the row does not name | `rotate` says to run `retire`, which drops it |
| Log in with it | the same | the same |
| Store it in the row (one transaction, row locked) | either the old or the new account in the row, both working | `retire` drops the other |

`retire` is the only step that removes a login that worked. It runs only while the account in use logs in, and after the operator has waited for every server to reload the tenant.

An account is the crate's own when it is named in the row under one of the two names (MySQL: with `db_user_host`), or carries the comment `laravel-rust-tenancy-pro:<database>`. Nothing else is altered or dropped. The comment needs MySQL 8.0.21.

## Open pools
The pool budget registers a changed login over the same connection name even while the pool is leased (`src/pool/budget.rs`). New queries use the new login and running ones keep their connection, so no request gets `SettingsChanged` for a rotation. A process notes, with a counter and not a clock, when it read each tenant record (`src/pool/read_time.rs`). A record read before the pool's, such as one still cached for another host, is served on the open pool and does not bring the old login back. Do not use the id of a dropped tenant again until the registry's time to live has passed, or restart the servers: a process that still has the old host cached serves it on the new tenant's pool. A changed host or database under a lease is still refused.

## Consequences
- MySQL 8.0.18 to 8.0.20 cannot use the command.
- Grants added by hand to one account do not follow to the other.
- `tenant:drop` and `drop_tenant_role` accept either name and also drop a marked second account.
