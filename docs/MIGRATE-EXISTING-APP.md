# Convert an existing single-database app to multi-tenant

Use this guide with [AGENT-SETUP.md](AGENT-SETUP.md). AGENT-SETUP covers the wiring. This file covers the data and the cut-over.

Verified on 2026-12-20 against the crate source and the framework 0.4.0 source. **NOT VERIFIED:** nothing here was run against a live server (the build drive was full). Items marked NOT VERIFIED need a rehearsal on a copy of the data before production.

---

## 0. Decide the strategy first

| Strategy | Status in this crate | Use when |
|---|---|---|
| **A. Dedicated copy** (existing DB becomes tenant #1 in its own database) | Supported: `tenant:create` makes the tenant database; you restore a dump into it | Always, for now |
| **B. In-place default mode** (existing DB is shared by central and tenant #1, rows filtered by tenant) | **Not available.** The MySQL loader refuses default-mode tenants (`src/mysql/loader.rs`, doc comment). ADR-0006 section "What is implemented" lists the gaps | Do not use |

Strategy A is the only supported path: version 0.1 is dedicated-copy only (ADR-0006, "Release 0.1"). Do not try to make the old database serve as a tenant in place.

The result of strategy A:
- A **new, empty central database** holds `tenants`, `domains`, `tenant_seed_ledger`, `tenant_modules` and the app's global (central) tables.
- Each tenant has its **own database**. Tenant #1 is a restored copy of the old database.

## 1. Audit checklist (do this before any code change)

Record each finding in a table with the file, the risk and the decision. Each row needs a decision: `tenant`, `central`, `shared-global`, or `remove`.

| Area | What to find | Why it matters | Crate API to use |
|---|---|---|---|
| Global state | `static`, `lazy_static`, `once_cell`, `OnceLock`, process-wide `Mutex` holding tenant data | Shared across tenants in one process | Move it into request state keyed by `TenantContext` |
| In-process caches | Any map keyed without a tenant id | One tenant reads another's entry | `TenantCache::new(&backend, &scope)` (`src/cache.rs`) |
| Sessions | `SESSION_DRIVER` other than `database`; `SESSION_CONNECTION`, `SESSION_DOMAIN`, schema-qualified `SESSION_TABLE` | Strict mode refuses them; the cookie cannot be revoked | `SESSION_DRIVER=database` (`src/session/check.rs`) |
| Queues | Jobs dispatched without a tenant | Run on the central connection | `TenantJob`, `TenantJobRuntime`, `tenant_queue_name` (`src/queue/`) |
| Storage | Paths built from user input or a shared root | Files of one tenant readable by another | `tenant_disk` and `validate_relative_path` (`src/storage/`) |
| Mail | Transport, `from` address, template store | Mail sent with one tenant's identity | `TenantMailers`, `tenant_mailer_config` (`src/mail/`). **Not wired by the provider.** Framework per-tenant mailer is not built (AI-GUIDE, ADR-0007) |
| Scheduled jobs | Cron-like tasks that loop over all users | Must run per tenant, or be central by design | No scheduler integration in the crate. **NOT VERIFIED** |
| Seeders | Seed data run at deploy | Must run once per tenant | `ModuleSeeders`, `SeedLedger`, `tenant:seed` (`src/seeding.rs`) |
| Central data | Admin users, billing, the list of customers | Must not live in a tenant database | Keep in `app.migrations()` (central) |
| Config | `APP_URL`, mail `from`, storage roots, third-party keys that differ per customer | Wrong values leak between tenants | Per-tenant settings in the `tenants` row or the app's own central table |
| Credentials | Database passwords in code or in tenant rows | Exposed by dumps and logs | `Secret`; never in `Debug` (`src/secret.rs`) |

Blocking findings: any global state holding tenant data, any cache without a tenant key, a cookie session driver, and mail that uses one tenant's identity for all tenants. Fix these before step 2.

## 2. Split the schema: central and tenant migrations

Current migrations of the app are one set. Split them:

| Table kind | Registry | Folder |
|---|---|---|
| Central: `tenants`, `domains`, admin and billing tables | `app.migrations()` (central DB) | your existing folder, minus the tenant tables |
| Tenant: every business table, and `sessions` (strict mode keeps sessions in each tenant's database; AGENT-SETUP step 6) | `ModuleMigrations` under `CORE` or a module key | `src/tenant_migrations/core/` or `src/tenant_migrations/<module>/` |

Rules:
1. **Copy, do not move, the original migration files.** The new tenant folder gets a copy with the **same migration name**. The tenant database already has the old names in its `migrations` table after the restore (step 4), so the copy must use the same names or the runner will try to run them again.
2. Do not add a tenant migration to `app.migrations()`. The framework's `migrate` would create it on the central database (`laravel-rust-0.5.0/docs/migrations.md`).
3. Put every table a tenant owns in a module. Core is always included (`CORE`, `src/modules.rs`). A table shared by two modules goes into `core`.
4. Keep the crate's central schema registration (done by the provider in AGENT-SETUP step 4). Do not copy it.

Check that the split is right:

```shell
cargo run -- migrate --database=mysql
cargo run -- tenant:migrate --domain=acme.example.test --dry-run
```

Expected: `migrate` changes only the central database. The dry run lists the tenant migrations as pending or already recorded, and writes nothing. **NOT VERIFIED** for exact output.

## 3. Prepare the new central database

1. Create an empty database, for example `shop_central`.
2. Set `CENTRAL_DB_NAME=shop_central` and `DB_CONNECTION=mysql`, with `DATABASE_URL` pointing to it (AGENT-SETUP step 3).
3. Run `cargo run -- migrate --database=mysql`. It creates the central tables. Name the central connection: without it the command is refused (AGENT-SETUP step 3).

The old database is not touched in this step.

## 4. Make the old data tenant #1

Freeze writes for the migration window. Then:

1. Dump the old database with the standard MySQL client (`mysqldump` is the program the crate's own backup uses, `TENANCY_PRO_MYSQLDUMP`):

   ```shell
   mysqldump --single-transaction --routines --triggers -h OLD_HOST -u OLD_USER -p OLD_DB > /absolute/path/to/shop.sql
   ```

2. Create tenant #1 with the crate. This creates an empty dedicated database:

   ```shell
   printf '%s' 'TENANT_PASSWORD' > /absolute/path/to/acme.pass
   cargo run -- tenant:create acme --domain=acme.example.test --database=tenant_acme --username=acme_app --password-file=/absolute/path/to/acme.pass
   rm /absolute/path/to/acme.pass
   ```

   Flags: `--database` must not be the central database. `--password-file` keeps the password out of argv. `--username` names a user that already exists: the command stores its login and does not create it. See `src/commands/tenant_admin.rs`.

3. Restore the dump into the **tenant's** database, not the central one:

   ```shell
   mysql -h TENANT_HOST -u TENANT_USER -p tenant_acme < /absolute/path/to/shop.sql
   ```

   Caution: if the old app had central tables (for example a `tenants` table of its own, or staff logins), do not restore them into the tenant database. Remove them from the dump first. A tenant database holds tenant data only.

4. Check the recorded migration names on the tenant database. The crate records names in each database's `migrations` table (`src/mysql/backend.rs`). **NOT VERIFIED:** that this is the same table, with the same name format, that the old app's framework `migrate` wrote. Confirm it on the rehearsal copy first. Then compare the recorded names with the names the tenant module sets expect. `tenancy:check` only checks the modules the tenant has enabled, so enable them first (step 5):

   ```shell
   cargo run -- tenancy:check --domain=acme.example.test
   ```

   - Every expected name is recorded: the tenant is up to date.
   - A name is pending: its table is missing in the dump. Stop and investigate. Do not run the migration blindly, because it may fail on existing tables.
   - A recorded name is orphaned: the name is not in any module set. Rename the tenant migration to match, or leave it recorded and accept the report. Do not delete the row without a backup.

   **NOT VERIFIED:** the exact output of `tenancy:check` and whether orphaned names are reported as such.

## 5. Enable modules, activate, verify

Enable each module, then activate the tenant. The crate's setup test ran these commands live on MariaDB 10.4 and MySQL 8.4.13. Your app's own steps are not verified:

```shell
cargo run -- tenant:module:enable acme shop --by=migration
cargo run -- tenant:activate acme
```

Verify the data:

```sql
-- Run on the OLD database and on the tenant database, for every table:
SELECT COUNT(*) FROM orders;
```

Compare row counts for every tenant table. Compare a checksum on the largest table if the counts match. Keep the output as evidence.

Then run the request checks in AGENT-SETUP step 10.

## 6. Cut-over plan

1. Announce the window. Freeze writes to the old app.
2. Take the final dump (step 4.1) after the freeze, so no write is lost.
3. Restore into the tenant database. Run the row-count check (step 5).
4. Activate the tenant and enable its modules (step 5).
5. Deploy the new binary (the tenant-aware app) with `.env` pointing to the new central database.
6. Point the tenant's domain at the new app. Keep the old app and its database running but unused.
7. Run the request checks (AGENT-SETUP step 10). Watch the logs for `tenant` ids and errors for 30 minutes.
8. Only after the checks pass, end the window.

## 7. Rollback plan

Rollback is possible until step 6.7 is complete. Do it in this order:

1. Point the domain back to the old app. The old database is unchanged, because the migration only read from it (step 4 used a dump).
2. Suspend the tenant so no new requests reach the tenant database. A running server can take up to `TENANCY_PRO_CACHE_TTL` seconds to notice:

   ```shell
   cargo run -- tenant:suspend acme
   ```

3. Keep the tenant database for forensics. `tenant:drop` refuses an active tenant, and `tenant:schedule-drop` gives a grace period (`src/commands/tenant_delete.rs`). Use them only when the rollback is final.
4. Writes made to the tenant after cut-over are not in the old database. Export them before you roll back, or accept the loss in writing. There is no automatic reconciliation.

## 8. Worked example: a shop app with one database

Starting point: an app with one database `shop` and tables `users`, `products`, `orders`. `users` holds the staff login (central); `products` and `orders` are business data (tenant).

**Audit** (step 1): `users` (staff login) -> central. `products`, `orders` -> module `shop`. No global state. One cache keyed by product id -> wrap in `TenantCache`. Session driver is `cookie` -> change to `database`.

**Migrations** (step 2):
- `app.migrations()` keeps the staff login migration.
- `src/tenant_migrations/core/` gets an empty set (core has no tables here).
- `src/tenant_migrations/shop/` gets copies of the `products` and `orders` migrations with their original names.

**Commands:**

```shell
# Central
cargo run -- migrate --database=mysql

# Tenant #1 (dump first, see step 4.1)
printf '%s' 'PASSWORD' > /abs/acme.pass
cargo run -- tenant:create acme --domain=acme.example.test --database=tenant_acme --username=acme_app --password-file=/abs/acme.pass
rm /abs/acme.pass
mysql -h TENANT_HOST -u TENANT_USER -p tenant_acme < /abs/shop.sql

cargo run -- tenancy:check --domain=acme.example.test
```

**Commands:**

```shell
cargo run -- tenant:module:enable acme shop --by=migration
cargo run -- tenant:activate acme
```

**Verify:**

```shell
curl -i -H "Host: acme.example.test" http://127.0.0.1:PORT/orders
```

Expected: the tenant's orders, status 200. A second tenant on another host gets its own data. **NOT VERIFIED.**

## 9. Things the crate does not do for you

- Row filtering: not needed in strategy A (the database is the boundary). It is needed in mode B, which is not available.
- Central queries from tenant code: `CentralScope` has no public constructor (`src/scope.rs`). Do not read central data from inside a tenant request. Move that read to a central route.
- Per-tenant mail transport, the framework scheduler, and queue worker wiring: see AGENT-SETUP section 11.
- Conversion of the old app's `migrations` table: check it by hand (step 4.4). See [ROADMAP.md](ROADMAP.md).

## 10. Final checklist

- [ ] Audit table written; every row has a decision.
- [ ] No blocking finding is left (global tenant state, untagged cache, cookie sessions, shared mail identity).
- [ ] Central migrations only in `app.migrations()`; tenant migrations in `ModuleMigrations` with the original names.
- [ ] Central database is new and empty before `cargo run -- migrate --database=mysql`.
- [ ] Old database dumped after the write freeze; the dump was restored into the tenant database only.
- [ ] `tenancy:check --domain=...` shows no pending or orphaned names, or each one is explained.
- [ ] Row counts match for every tenant table, and the output is saved.
- [ ] Tenant is `active`, modules inserted, request checks pass.
- [ ] Rollback steps rehearsed on a copy.
- [ ] No password in the dump, the logs or the repository. The password file was deleted.
