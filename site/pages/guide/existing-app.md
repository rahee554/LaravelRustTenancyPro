title: Existing application
description: Make the data of a running Laravel Rust application the first tenant, and keep the old database until you are sure.

# Convert an existing application
> Your application has one database and its customers are rows in it, or it has one customer today and will have more. This page makes the existing data the first tenant and leaves the old database untouched until you are sure.

:::note
**Rehearse this on a copy first.** The steps were checked against the source code. The whole conversion has not been run on a live server.
:::

There is one supported way: a new, empty central database, and the old data copied into a database of its own for tenant number one. Keeping several customers in the old tables is not supported. If your old database already holds several customers, you have to split their rows yourself, because no command does it.

## 1. Find what is shared {#audit}
Look for each of these and decide for each whether it belongs to a tenant or to the central application.

| Look for | Why it matters | What to use |
|---|---|---|
| `static`, `OnceLock` or a global `Mutex` with customer data | All tenants run in one process and would share it | State keyed by the tenant of the request |
| A cache without the customer in its key | One tenant reads another's entry | The database cache, or [`TenantCache`](/guide/resources/#cache) |
| A session driver other than `database` | Strict mode does not start with it | `SESSION_DRIVER=database` |
| Jobs that do not know their customer | They would run on the central connection | [`TenantJob`](/guide/resources/#jobs) |
| File paths made from user input, or one shared folder | One tenant could reach another's files | [`tenant_disk`](/guide/resources/#files) |
| One sender address for all mail | Mail leaves with the wrong identity | [`TenantMailers`](/guide/resources/#mail) |
| Scheduled work that walks through all customers | It has to run once per tenant | One job per tenant, sent by your schedule |
| Staff accounts, billing, the customer list | They must not be in a tenant database | Your central tables |

Fix global state, shared caches, cookie sessions and shared mail identity before you go on.

## 2. Split the migrations {#split}
- Leave the central tables in your application's own migrations: staff accounts, billing, anything about customers as a whole.
- **Copy** the migrations of all business tables into `src/tenant_migrations/core/`, or into a folder per module. Keep the file names exactly as they are. The copied database already has those names in its `migrations` table, and a new name would run the migration again.
- Add the `sessions` table to `core`, as in [step 3 of the installation](/getting-started/#tenant-migrations).

Then connect the crate as in [step 4](/getting-started/#wiring).

## 3. Make the new central database {#central}
Create an empty database, point `DATABASE_URL` and `CENTRAL_DB_NAME` at it, and run:

```shell
cargo run -- migrate --database=mysql
```

The old database is not involved yet.

## 4. Copy the data into the first tenant {#copy}
Stop writes to the old application, then:

```shell
mysqldump --single-transaction --routines --triggers -h OLD_HOST -u OLD_USER -p OLD_DB > shop.sql
cargo run -- tenant:create acme --domain=acme.example.test --database=tenant_acme
cargo run -- tenant:module:enable acme shop
mysql -h TENANT_HOST -u TENANT_USER -p tenant_acme < shop.sql
cargo run -- tenancy:check --domain=acme.example.test
```

`tenant:create` runs the migrations of `core` in the new database before you load the dump. A dump from `mysqldump` replaces the tables it contains. Take the central tables out of the dump first: a tenant database holds tenant data only.

`tenancy:check` only checks the modules the tenant has enabled, so enable `shop` before it runs. If `tenancy:check` lists a migration as pending, stop and find out why. Its table is missing from the dump, or its name changed.

## 5. Check the copy {#verify}
```shell
cargo run -- tenant:activate acme
```

Count the rows of every table in both databases and compare. Then send the two requests of [step 7 of the installation](/getting-started/#check).

## 6. Switch over {#cutover}
1. Announce the time and stop writes to the old application.
2. Take the last dump, load it, and compare the row counts again.
3. Activate the tenant and enable its modules.
4. Start the new application on the new central database.
5. Point the tenant's domain at it. Leave the old application installed and stopped.
6. Send the check requests and watch the log for half an hour.

## If you have to go back {#rollback}
1. Point the domain at the old application. Its database has not changed.
2. Run `tenant:suspend acme`, so nothing more is written to the new database.
3. Keep the tenant database until you know what was written to it after the switch. Nothing copies those rows back for you.

The [full guide](repo:docs/MIGRATE-EXISTING-APP.md) has a worked example and a checklist.
