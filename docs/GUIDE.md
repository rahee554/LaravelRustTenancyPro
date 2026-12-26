# laravel-rust-tenancy-pro: user guide

laravel-rust-tenancy-pro lets one Laravel Rust application serve many customers (tenants). Each tenant gets its own database, so one customer's data never mixes with another's. It also lets each tenant use only the ERP modules it has bought. This guide was checked against the code on 2026-12-21. Anything marked "not run" has code and tests but no recorded real run. With the `mysql` feature the crate ships `MysqlBackend` and `MysqlTenantAdmin` (`src/mysql/`); without it, and for the other ports (`TenantConnections`, `TenantLoader`, `TenantJobRuntime`), your application supplies the implementation. Live runs are listed in [TEST-COVERAGE.md](TEST-COVERAGE.md). Full scope map: [ROADMAP.md](ROADMAP.md).

**Contents:** [What you can do](#what-you-can-do) · [Install](#install) · [First steps](#first-steps) · [Everyday tasks](#everyday-tasks) · [Configuration](#configuration) · [Troubleshooting](#troubleshooting) · [FAQ](#faq) · [Glossary](#glossary)

## What you can do
| Feature | What it gives you | Status |
|---|---|---|
| Tenant database per customer | Each tenant's data lives in its own database, reached through a `tenant:<id>` connection | ready; the live suites passed on MariaDB 10.4 and MySQL 8.4.13 |
| Safe refusal | A request with no known tenant gets a 404. It never reaches the central database by accident | ready. `TenancyServiceProvider::new()` alone answers `web` and `api` with 404; `with_http(resolver, tenancy)` serves tenant requests |
| Strict configuration check | The application will not start with a bad tenancy setting | ready |
| Per-tenant module list | A tenant sees only the modules it has enabled | ready (catalog, visibility, migration selection) |
| Migrate one tenant | `tenant:migrate` | command ready; needs your application's `TenancyBackend` |
| Migrate every tenant step by step | `tenant:rollout`: a canary first, then batches, with pause, resume, cancel and retry | written with tests; not run yet; needs your application's `TenancyBackend` |
| Check pending work | `tenancy:check`, `tenant:migrate-status` | commands ready; same backend |
| Create, list, show, drop tenants | `tenant:create`, `tenant:list`, `tenant:show`, `tenant:drop` | commands ready; need your application's `TenantAdmin` |
| Activate and suspend tenants | `tenant:activate`, `tenant:suspend` | ready; ran in the live setup test on MariaDB 10.4 and MySQL 8.4.13; need a central connection |
| Database servers | `tenancy:server-list`, `-show`, `-status`, `-check` (read only), `-add`, `-trust`, `-remove`, `tenant:create --server` | MySQL and MariaDB; written with tests, not run; `MysqlTenancy` registers what they need |
| Schedule a deletion | `tenant:schedule-drop`, `tenant:purge-due` | commands ready with unit tests; the deletion code ran in a live test on MariaDB 10.4 and MySQL 8.4.13 (not the commands themselves) |
| PostgreSQL tenant connections | `postgres` feature, TLS required by default | the live canary passed on PostgreSQL 16; not re-run on Laravel Rust 0.5.0 |
| PostgreSQL role per tenant | `PostgresDatabaseManager::create_tenant_role`: a login role with data access in its own database, checked after the grants and refused (fail closed) if it can still create objects or temporary tables (opt in, ADR-0010). It keeps `PUBLIC`'s `CONNECT` on the central database unless you revoke it there: `REVOKE CONNECT, TEMPORARY ON DATABASE "<central>" FROM PUBLIC` (then grant `CONNECT` to the app role) or a `pg_hba.conf` reject line. On PostgreSQL 14 and older also run `REVOKE CREATE ON SCHEMA public FROM PUBLIC` in `postgres`, `template1` (reachable too; its objects are copied into later databases) and the central database, or a tenant role can hijack names there (CVE-2018-1058 style). `PUBLIC` also keeps `EXECUTE` on functions in the tenant database; optionally `REVOKE EXECUTE ... FROM PUBLIC` plus default privileges (ADR-0010, Limits) | unit tested; live canary passed on PostgreSQL 16 (13 and 14 not run) |
| Many tenants in one database | `SharedDatabase` (feature `postgres`): PostgreSQL row-level security keeps the tenants apart, also in raw SQL. Off by default; other engines are refused | written with unit tests; the live test was not run yet |
| Back up and restore a tenant | `tenant:backup`, `tenant:restore` for MySQL, MariaDB, SQLite and PostgreSQL | ready for MySQL and MariaDB; SQLite: tested on real files (13 tests). PostgreSQL: in progress, not tested yet. Need a `TenantConnections`, and the client tools of MySQL or PostgreSQL |
| Test console in the browser | A section of the Admin Console that tests every tenant, for signed-in owners, with load tests, comparisons and tenant operations; can bring its own demo tenants (feature `central-console`) | beta, off by default; owner sign-in in the Admin Console (`/tenancy-pro/tests`) |
| Look up a tenant by domain | Domain, subdomain, path, header, query or origin resolver and a cached registry | ready; the loader that reads the central database is yours |
| Tenant cache, sessions, queues, files, broadcast channels | Kept separate per tenant | ready as code (`CACHE_STORE=tenant`, `TenantCache`, session guard, `TenantJob`, `TenantDisk`, channel names); live Redis and MySQL tests are not run |
| Tenant mail | Tenant sender and settings | partly ready: settings and helpers only. The framework has no per-tenant mailer |
| Per-tenant homepage | A tenant-branded page from the tenant's own profile file | ready |
| Suspend or block a tenant | Stop a tenant from being served | `tenant:suspend` and `tenant:activate` (see above); only `active` is served |
| Per-tenant database user | A tenant connects as its own MySQL user limited to its database (opt in, ADR-0005) | built; the access-denied canary passed on MySQL 8.4 once, its live part is `#[ignore]`d |
| SQLite tenants | Each tenant routes to its own file (feature `sqlite`, ADR-0009) | ready; run once by `examples/basic` |
| Impersonation and login handoff | Support staff act as a tenant's user, or a person signed in on the central site continues on their tenant, through a one-time link. Ready routes for both sides, off until you add them; your policy decides who may. See [Sign in to a tenant from the central site](#sign-in-to-a-tenant-from-the-central-site) | built; not run in a browser and no independent review yet |
| Tenant domains with custom names | Let a tenant use its own domain | not fully: the framework host check can reject them (see the host trust note in [ARCHITECTURE.md](ARCHITECTURE.md)) |

## Install
**You need:**
- Rust 1.99 or later. Check with `rustc --version`. It should show `rustc 1.99` or a newer version.
- Cargo, which comes with Rust. Check with `cargo --version`.
- A MySQL server, for the database features (the `mysql` feature). The live tests ran on MariaDB 10.4 (2026-12-24) and on MySQL 8.4 (2026-12-21).
- `mysqldump` and `mysql` on the machine that runs `tenant:backup` and `tenant:restore` (only for those two commands, and only with MySQL or MariaDB). With PostgreSQL: `pg_dump` and `pg_restore`. SQLite needs no tool.
- A Laravel Rust 0.5.0 application (the crate targets `laravel-rust` 0.5.0; see "Upgrading to laravel-rust 0.5" in `docs/INSTALLATION.md` if you are on 0.4.0).

1. Add the crate to your application's `Cargo.toml`. Use the exact beta version from crates.io:
   ```toml
   [dependencies]
   laravel-rust-tenancy-pro = { version = "0.1.0-beta.1", features = ["mysql"] }
   ```
   Use `features = ["laravel"]` instead if you do not need MySQL. Add `redis` to keep the `tenant` cache store in Redis.

2. Build the project to check that everything resolves:
   ```
   cargo build
   ```
   You should see a line ending in `Finished` and no errors.

3. Add the tenancy provider to your application. Its module path is `laravel_rust_tenancy_pro::TenancyServiceProvider`. `new()` alone answers every `web` and `api` route with 404, so also call `with_http` to serve tenant requests:
   ```rust
   let tenancy = TenantConnection::from_config(&config)?;
   Application::configure()
       .with_providers(|providers| {
           providers.add(
               laravel_rust_tenancy_pro::TenancyServiceProvider::new()
                   .with_http(resolver, tenancy),
           );
       })
       .run()
   ```
   `resolver` is your tenant resolver middleware (`InitializeTenancy`): it puts the request's tenant into the request, or answers 404. `tenancy` is the `TenantConnection`, built from the loaded `TenancyConfig`. `with_http` runs the resolver, then `TenantConnection`, before the other middleware of each group. This snippet is not compiled here; `examples/basic/src/app.rs` is the working version.

   Tenant databases are MySQL unless you choose otherwise. **On MariaDB** set `DATABASE_URL=mariadb://...` and build the layer with `TenantConnection::from_config(&config)?.with_mariadb()`. MariaDB needs different SQL: over the MySQL driver sessions cannot be saved there, and every tenant page answers 500. For SQLite files (feature `sqlite`, ADR-0009) build the layer with `TenantConnection::from_config(&config)?.with_sqlite_directory(SqliteDirectory::new(dir)?)`. Every path that opens a tenant database must use the same engine: `with_http` registers `tenancy.engines()` in the container for `tenant:seed`, and the queue worker needs `TenantJobRuntime::new(loader, tenancy.pools().clone(), tenancy.settings()).with_engine(tenancy.engines().clone())`. Without `with_http`, register the engine yourself (`app.instance(TenantEngine::MySql)`, `MariaDb` or your SQLite engine); `tenant:seed` and the queue worker refuse to run without one. A `TenantJobRuntime` built without `with_engine` takes the engine registered in the container, and fails each job when there is none: it never assumes MySQL. A runtime engine that differs from the container's, and a job or request whose engine (or SQLite directory) differs from the pool already open for its tenant, are refused (`PoolError::EngineMismatch`), never served on the other engine. `tenant:seed` runs on a private `seed:tenant:<id>` connection, so seeders must use `SeedTarget::connection()`.

   **`MysqlBackend` works on MySQL and MariaDB tenants only.** `tenant:migrate`, `tenant:migrate-status`, `tenant:create` and `tenant:drop` refuse a tenant on another engine, with a message that names it, whether the tenant's record or your default engine says so. Migrate SQLite and PostgreSQL tenants with your own code for now. When you registered no engine at all, a tenant without a stored engine counts as MySQL, or as MariaDB when the admin connection (by default the central one) is `mariadb://` (`src/mysql/targets.rs`).

### Tenants on different engines in one application
Each tenant can have its own engine: SQLite, MySQL, MariaDB and PostgreSQL tenants side by side (ADR-0012). The live test of `tenant:convert` runs SQLite, MariaDB 10.4 and PostgreSQL 17 tenants in one application; MySQL 8 beside them was not run. It takes two things.

**1. Tell the application which engines it serves.** The first one is the default. There can be one of each kind; SQLite needs feature `sqlite`, PostgreSQL feature `postgres`.

```rust
let engines = TenantEngines::new(TenantEngine::MySql)
    .with(TenantEngine::sqlite(SqliteDirectory::new(dir)?))?
    .with(TenantEngine::postgres(PostgresConnectionSettings::new(settings)))?;
let tenancy = TenantConnection::from_config(&config)?.with_engine(engines);

let runtime = TenantJobRuntime::new(loader, tenancy.pools().clone(), tenancy.settings())
    .with_engine(tenancy.engines().clone());
```

`with_http` registers the engines in the container for `tenant:seed`. Without it, call `app.instance(engines)` yourself. If your own code asks the container for one `TenantEngine`, change it to `TenantEngines`: with several engines there is no single one to find.

**2. Store the engine with the tenant**, in the column `tenants.db_engine`:

| `db_engine` | The tenant is served on |
|---|---|
| `NULL` (every existing tenant) | your default engine |
| `mysql`, `mariadb`, `pgsql` or `sqlite` | that engine, when you configured it |
| an engine you did not configure | nothing: requests get the fixed 500, jobs and `tenant:seed` fail |
| any other text, also `MySQL` or an empty text | nothing: the row is refused when it is read |

Nothing falls back to another engine. `tenant:convert` and `tenant:copy` set it. To register a database that exists already, write it yourself:

```sql
UPDATE tenants SET db_engine = 'pgsql', db_host = 'pg.internal', db_port = 5432,
    db_username = 'acme', db_password = '...' WHERE id = 'acme';
```

- **PostgreSQL** rows need their own host, user and password: the server settings of the MySQL backend are never used for them. Without a port it is 5432.
- **SQLite** rows use no host, port, user or password. The file is found by the tenant's id or database name in your `SqliteDirectory`.
- **Upgrade order:** run the central migrations first (`2026_01_01_000006_add_db_engine_to_tenants_table`), then start the new version. It reads the new column, so it cannot load tenants before the migration ran.
- **Changing the engine by hand** does not move the data (`tenant:convert` does). Suspend the tenant first (`tenant:suspend`): that stops its requests, jobs and seeders. In a process that knows the new record, an idle connection to the old database is replaced, and a request that comes while old work still runs gets a 503. A host whose cached record is from before the change gets one 503 there and is then served on the new database. Other processes keep the old record until `TENANCY_PRO_CACHE_TTL` ends or your code calls `registry().invalidate_tenant`; the queue worker loads the tenant for every job.
- Backups do not follow the stored engine yet: the application has one backup engine. A tenant stored on another engine is refused.

## First steps
The shortest path is the example app in `examples/basic`. It needs no external database: it uses SQLite files and `with_http`, creates two tenants, serves one request per tenant domain and one for an unknown domain, then exits. Its `cargo test` passed, and its README records one `cargo run` on Windows (fresh `storage/`, `laravel-rust` 0.4.0).

1. Open a terminal in the example folder (not run as a separate step):
   ```
   cd examples/basic
   ```
2. Start it. Port 9191 must be free (run once):
   ```
   cargo run
   ```
   The recorded output:
   ```text
   central: ran 2 migration(s): 2026_01_01_000001_create_tenants_table, 2026_01_01_000002_create_domains_table
   tenant `acme`: ran 1 tenant migration(s): 2026_01_01_000001_create_settings_table
   tenant `globex`: ran 1 tenant migration(s): 2026_01_01_000001_create_settings_table
   Server running at `http://127.0.0.1:9191`. Press Ctrl+C to stop.
   GET http://acme.example.test/api/tenant -> HTTP/1.1 200 OK {"tenant":"acme","company_name":"Acme Corporation"}
   GET http://globex.example.test/api/tenant -> HTTP/1.1 200 OK {"tenant":"globex","company_name":"Globex Industries"}
   GET http://unknown.example.test/api/tenant -> HTTP/1.1 404 Not Found Not Found
   ```
   Each tenant domain returned only its own data, and the unknown domain got a 404. The exit code is 0 only when that holds.
3. Check it again with the example's test (run once, passed):
   ```
   cargo test
   ```
   The test runs the binary in a temporary folder, so it does not create `storage/` in the repo.

Not run: a real MySQL or PostgreSQL tenant, the `tenant:*` commands, and the cache, queue and session isolation against live services. If a tenancy setting is wrong, the application stops at boot and lists each problem (covered by unit tests, not by the recorded run).

## Everyday tasks

### Run commands (`php artisan` and `tinker` in PHP)
There is no `artisan` file. Your application's own binary is the console:

| PHP | Rust, while you develop | Rust, in production |
|---|---|---|
| `php artisan list` | `laravel list` or `cargo run -- list` | `./app list` |
| `php artisan migrate` | `laravel migrate --database=mysql` or `cargo run -- migrate --database=mysql` | `./app migrate --database=mysql --force` |
| `php artisan tenant:list` | `laravel tenant:list` | `./app tenant:list` |
| `php artisan serve` | `laravel serve` or `cargo run` | `./app` |
| `php artisan make:command` | add a file under `src/console/`, as below | |

`laravel` is the Laravel CLI. It builds your application, then runs the command. `laravel help <command>` shows a command's options.

**Name the central connection.** With tenancy on, the framework's `migrate`, `migrate:status` and `migrate:fresh` need `--database=<name>`, where the name is your `DB_CONNECTION`, for example `mysql`. Without it they stop with ``database connection `tenancy-pro:no-tenant-scope` isn't defined`` and change nothing. This is on purpose: nothing may reach the central database by accident. Pass it to `db:seed` too, so your seeders write to the central database. The `tenant:*` commands do not need it.

Your own command is an async function in a file under `src/console/`. Declare the file with `mod` in `src/console/mod.rs`; there is nothing else to register:

```rust
use laravel::console::{Console, command};
use laravel::db;

/// Count the tenants.
#[command("tenants:count")]
async fn count_tenants(console: &mut Console) -> laravel::Result<()> {
    // Name the central connection: with tenancy on, the default connection refuses every query.
    let central = db::connection(&laravel::config().database.default)?;
    let count = central
        .query("SELECT COUNT(*) FROM tenants")
        .scalar::<i64>()
        .await?;
    console.line(format!("{} tenants", count.unwrap_or(0)));
    Ok(())
}
```

**There is no `tinker`.** Rust code is compiled, so the framework has no prompt that runs a line of it, and this package has no `tenant:tinker`. Use one of these instead:
- to look something up: `tenant:list`, `tenant:show`, `tenancy:check`, `route:list`, or your database client;
- to try some code: a test with `#[laravel::test]`, or a small command as above that you delete afterwards;
- to change data in one tenant's database: a module seeder, run with `tenant:seed --domain=<host> --module=<module>`, or a job with the `TenantJob` middleware. Both run on that tenant's own connection. A plain command does not.

### Run something for every tenant

`tenant:run` runs a command for each tenant, inside that tenant:

```text
tenant:run search:reindex
tenant:run search:reindex --tenant=acme --tenant=globex
tenant:run search:reindex --concurrency=4 --stop-on-failure -- --fresh
```

It runs only what your application registered, as a type that implements `TenantCommand`. Any other name, `migrate:fresh` included, is refused with the list of the allowed ones. It does not start ordinary console commands: laravel-rust 0.5.0 runs a command started from another command in a new context, which drops the tenant's connection.

```rust
use laravel_rust_tenancy_pro::backend::BoxFuture;
use laravel_rust_tenancy_pro::run_each::{TaskFailure, TenantCommand, TenantCommands, TenantRun};

struct Reindex;

impl TenantCommand for Reindex {
    fn handle<'a>(
        &'a self,
        run: TenantRun,
        args: &'a [String],
    ) -> BoxFuture<'a, Result<(), TaskFailure>> {
        Box::pin(async move {
            // The default connection is this tenant's database.
            run.line("reindexed");
            Ok(())
        })
    }
}

// In your service provider's `register`:
let mut commands = TenantCommands::new();
commands.register("search:reindex", Reindex).expect("valid name");
app.instance(commands);
```

The command also needs a registered `TenantJobRuntime` (the one your queue worker uses). It lists tenants from the central `tenants` table and reads maintenance from `tenancy_maintenance`, both on the default connection, unless you register your own `dyn TenantSource` or `dyn MaintenanceStore`. Tenants that are inactive, suspended, blocked or in maintenance are reported as skipped. Maintenance is read once per page of 100 tenants, so a tenant put into maintenance after its page was read still runs. A `dyn TenantSource` or `dyn MaintenanceStore` you registered that cannot be built fails the command; the tables are never used in its place.

The exit status is 1 when a tenant failed. With `--stop-on-failure`, tenants already running finish and no further tenant starts. If the tenant list or the maintenance entries cannot be read part way, the command prints what was run, says that it broke off and exits 1. Ctrl+C (and `SIGTERM` on Unix) starts no further tenant, waits for the running ones, prints the report and exits 130. A tenant that hangs is not cut off by Ctrl+C.

The same is available as a function, `RunEach`:

```rust
use std::sync::Arc;
use laravel_rust_tenancy_pro::run_each::{CancelToken, RunEach, SqlTenantSource};

let cancel = CancelToken::default();
let report = RunEach::new(runtime, Arc::new(SqlTenantSource::new("mysql")))
    .with_application(app.clone())
    .concurrency(4)
    .stop_on_failure(true)
    .cancel_token(cancel.clone())
    .on_progress(|event| println!("{event:?}"))
    .run(|tenant| async move {
        tenant.line("done");
        Ok(())
    })
    .await?;
println!("{} ok, {} failed", report.succeeded(), report.failed());
```

- A run that cannot go on returns `RunFailure`: `.error()` says why and `.report()` holds the outcomes up to then.
- `.only([..])` names the tenants; one that does not exist refuses the whole run. `.with_maintenance(store)` skips tenants in maintenance; leave it out for work that must run during maintenance.
- At most `concurrency` tasks run, never more than the pool budget holds (`TENANCY_PRO_MAX_ACTIVE_POOLS`). They share the caller's task: blocking code blocks the others, and `tokio::spawn` does not inherit the tenant connection (use `tenancy::spawn`). Neither do `context::on_finish` callbacks registered by a task: they run when the context ends, on the application's default connection (the central one, or none when tenancy fails closed).
- An error passed up with `?` is sent to your error reporter; the report says only `the task failed`. Use `TaskFailure::new` for a message that is safe to show. A panic is that tenant's failure (the panic message still goes to the process's panic output).
- With `.with_application(..)` a job dispatched by a task runs for that task's tenant. Without it a tenant job dispatched by a task is refused by the worker.
- `run` refuses to start inside a tenant's request or job, and inside a task of another run (it cannot see this from work that task spawned).
- Engines: the tenant's own engine, when the runtime has it (MySQL, MariaDB, SQLite or PostgreSQL). Only SQLite is tested with `run_each`.

### Keep the tenant in tasks, streams and commands

A request or a tenant job is in its tenant only until the handler returns. For other work use `laravel_rust_tenancy_pro::tenancy` (feature `laravel`):

| Work | Use |
|---|---|
| A task that goes on after the response | `tenancy::spawn(future)?` |
| A response body made while it is sent (`Streamed::new`, `JsonStream`, `EventStream::new`, `Download::stream`) | `tenancy::stream(stream)?` |
| The producer of `Streamed::channel` or `EventStream::channel`, or `laravel::task::background` | `let tenant = tenancy::hold()?;` in the handler, then `tenant.run(future)` |
| A command, a schedule, a job's `failed` hook, a chain or batch callback | `tenancy::within_tenant(&id, \|tenant\| async move { .. }).await?` |

```rust
use laravel::http::Streamed;
use laravel::stream::stream;
use laravel_rust_tenancy_pro::tenancy;

async fn export() -> laravel::Result<Streamed> {
    // Goes on after the response, in this tenant.
    tenancy::spawn(async { count_the_export().await })?;

    // Each page is read while the body is sent, from this tenant's database.
    Ok(Streamed::new(tenancy::stream(stream! {
        for page in 1..=3 {
            yield orders_as_csv(page).await;
        }
    })?))
}
```

In a job, the framework runs `failed` without the job's middleware, so enter the tenant there:

```rust
async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
    let tenant = tenancy::marked_tenant()?;
    tenancy::within_tenant(&tenant, |_| async move { mark_as_failed(self.id).await }).await?
}
```

- **Without a helper the work fails.** It gets `NoTenant` or a database error. It never reads another tenant, and it reads the central database only with `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true`.
- **Held work keeps the tenant's pool open** until the task ends, the stream ends or the client disconnects. It counts against `TENANCY_PRO_MAX_ACTIVE_POOLS`, so a slow client keeps a pool. Do not wrap a stream that needs no database.
- Call `spawn`, `stream` and `hold` while the request or job still runs. Later they refuse with `NoTenant::Ended`.
- Held work is not part of the caller's database transaction. Suspending the tenant does not stop it.
- Shutdown does not wait for `spawn`. For work it should wait for, use `laravel::task::background(tenancy::hold()?.run(..))?`. For work that must happen, dispatch a job.
- `within_tenant` needs the registered `TenantJobRuntime` of your queue worker. It loads the tenant again, enters only an active one, and refuses to go from one tenant into another. It has no request: URL helpers start with `APP_URL`. To go over many tenants use `tenant:run` or `RunEach`.
- In a `RunEach` task, `spawn`, `stream` and `hold` need `.with_application(..)`; without it they refuse with `NoTenant::Missing`.
- `tenancy::current_tenant()` gives the id of the tenant the code is in, or why it is in none.
- **Engines:** `spawn`, `stream` and `hold` use the connection the request already has, on MySQL, MariaDB, SQLite and PostgreSQL. `within_tenant` opens the tenant on its stored engine, PostgreSQL included when your `TenantJobRuntime` has that engine (no live run yet).

### Copy central rows into tenant databases

Some rows live in the central database and every tenant needs a copy, for example a list of plans. Register which rows, which columns and which tenants:

```rust
use laravel_rust_tenancy_pro::syncing::{ColumnType, SyncResource, SyncResources};

// In your service provider's `register`:
let mut resources = SyncResources::new();
resources
    .register(
        SyncResource::new("plans", "plans", "code", ColumnType::Text)
            .column("name", ColumnType::Text)
            .column("price", ColumnType::Decimal)
            .only_where("published", true),
    )
    .expect("valid resource");
app.instance(resources);
```

Make the `plans` table in the tenant databases with a tenant migration; `code` must be its primary or unique key. Then:

```text
tenant:sync plans --dry-run
tenant:sync plans
tenant:sync plans --tenant=acme --tenant=globex
tenant:sync plans --delete --confirm=plans
tenant:sync plans --queue
```

For two tenants and two published plans, the first real run prints:

```text
acme: ok
  inserted 2, updated 0, unchanged 0, deleted 0, stale 0, conflicts 0
globex: ok
  inserted 2, updated 0, unchanged 0, deleted 0, stale 0, conflicts 0
2 ok, 0 failed, 0 skipped
```

To push after a change, queue the job from central code once the change is committed, or call `syncing::sync` to run it at once:

```rust
use laravel_rust_tenancy_pro::syncing::SyncJob;

laravel::queue::dispatch(SyncJob::all("plans")).await?;
```

What you can rely on:

- **One way.** Central to tenant only. A tenant's change to its copy is overwritten by the next sync and never reaches the central row. Nothing syncs from inside a tenant's request or job.
- **Only the listed columns** are read and written.
- **One tenant is all or nothing.** Each tenant and resource is one transaction. A tenant that fails does not stop the others; the command then exits 1. Running again is safe.
- **No older data over newer.** Two runs for one tenant wait for each other, and the central rows are read after the wait.
- **Not immediate.** A tenant has the old values until a sync for it succeeds. Skipped tenants (inactive, suspended, blocked, maintenance) get the rows at a later run, so run it on a schedule too.
- **Deleting is opt-in.** Without `--delete`, a row whose central row is gone or no longer chosen is kept and counted as `stale`. With it, only rows the sync inserted are deleted. The command wants `--confirm=<resource>`, and `--force` in production.
- **Your rows are left alone.** A row the tenant already had under a synced key, with other values, is a `conflict`: it is not changed and the tenant is reported as failed. `.adopt_existing()` overwrites such rows instead; they are still never deleted.

Other choices: `.per_tenant("team_id")` gives each tenant only the rows whose column holds its id, `.only_tenants([..])` limits the tenants, `.tenant_table("..")` renames the copy, and `.max_rows(n)` changes the limit of 10 000 rows per tenant. The column types are text, integer, float, boolean, decimal, bytes, date, date-time, timestamp and UUID. JSON columns are not supported.

Do not use a tenant table whose key the tenant also generates by itself, such as an auto increment id. The sync keeps two small tables of its own in each tenant database, `tenancy_sync_rows` and `tenancy_sync_locks`, so the tenant's database account needs the right to create tables.

**Engines:** the central database can be MySQL, MariaDB, PostgreSQL or SQLite. Tenant databases can be MySQL, MariaDB, SQLite or PostgreSQL, each on the engine stored with the tenant; a tenant on an engine your runtime does not have fails. No live run yet on PostgreSQL. The command needs the registered `TenantJobRuntime` of your queue worker.

### Give each kind of tenant its own tables
A shop and a pharmacy can use the same application with different tables and columns. You write the modules, their migrations and the types of tenant in one JSON file, and create a tenant with `tenant:create <id> --domain=<host> --type=<type>`. [MODULES.md](MODULES.md) shows a complete example, step by step.

### Seed a module when you enable it

`tenant:module:enable` and `tenant:create` only turn a module on. Add its default data with `tenant:seed --domain=<host> --module=<module>`, or press "Migrate and seed" on the tenant's Modules page.

In your own code, enabling a module (`ModuleAssignments::enable`) only records it. It does not run the module's seeders. Pass the keys it returns to `seeding::on_modules_enabled` with the seed ledger, the module seeders and the tenant's seed target. A module's seed data is missing until you do.

Module seeders, run this way or by `tenant:seed`, do not run inside a transaction. After a lost connection laravel-rust 0.5.0 sends a query again, so one write can apply twice. Make every seeder idempotent (`upsert` or `first_or_create` on a unique key), or open a transaction in the seeder. A transaction stops the repeated write, but a seeder can still run again after a crash, so it must be safe to repeat in both cases.

### Check your tenancy settings before you deploy
1. Set the `TENANCY_PRO_*` variables you need (see [Configuration](#configuration)).
2. Start the application. A bad value stops the start with a message such as `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true is refused while TENANCY_PRO_STRICT_MODE=true`.
3. Fix each listed problem and start again.

### Set up an application (`tenancy:install`)
First add the dependency with the feature of your tenant databases (`mysql`, `postgres` or `sqlite`) and `providers.add(TenancyServiceProvider::new())`, so that the command exists. Then, from the application's root:

```
cargo run -- tenancy:install --dry-run
cargo run -- tenancy:install
```
```
created       src/tenancy.rs
created       src/tenant_migrations/core/2026_01_01_000001_create_sessions_table.rs
created       src/tenant_migrations/inventory/2026_02_02_000001_create_items_table.rs
```
After these lines it prints what to add to `Cargo.toml`, your source files, `build.rs` and `.env`. It only creates files: an existing one is kept, so a second run changes nothing. It never reads or writes `.env`. The tenant databases are MySQL unless you say otherwise: `--engine=mariadb`, `--engine=postgres` or `--engine=sqlite`. Each writes the wiring for that engine. The last printed step says how to add the Admin Console: the provider line, the settings and the first sign-in.

### Find what is wrong (`tenant:doctor`)
```
cargo run -- tenant:doctor
cargo run -- tenant:doctor acme --json
```
```
ok    central: the central database answers
FAIL  tenant acme: pending migrations: 2026_02_02_000001_create_items_table
      fix: run `tenant:migrate --domain=acme.example.test`
tenant:doctor: 1 failed, 0 warning(s)
```
It checks the settings, what the application registered, the central database, the database server, the tenant folders, the backup programs, and each tenant's domains and database. It also names databases that belong to no tenant. It changes nothing and exits 1 when something is broken. It does not print the database driver's messages; `tenancy:check` shows those. It does not try to write to a folder.

### Migrate one tenant
The command runs the migrations for the modules that tenant has enabled. It does not touch other tenants.

1. Preview what would run:
   ```
   tenant:migrate --domain=shop.example.com --dry-run
   ```
   It prints `Pending before:` with the list. Nothing is written.
2. Run it:
   ```
   tenant:migrate --domain=shop.example.com
   ```
   It prints `Pending after: none` when all migrations are applied. Running it again does nothing new.

If the domain belongs to no tenant, the command stops with `no tenant owns the domain`. It never runs on the central database instead.

**Data migrations and the connection step.** A tenant migration that writes data (not only schema) runs through the connection step, outside a transaction. From laravel-rust 0.5.0 the framework replays a query once after a lost connection, so a write in such a migration can be applied twice. Write each data migration so that a second run is harmless: check before you insert, or use `WHERE NOT EXISTS` or `INSERT IGNORE`-style statements with a unique key. Or use the transaction form (a migration `migrate(tx: &mut Transaction<'_>)`, as in `src/database/migrations/`), whose writes are not retried and roll back together on failure.

Your application must register a `TenancyBackend` for these commands (see the module docs in `src/commands.rs`). With the `mysql` feature, `MysqlBackend` is one; the other implementation in the crate is the test double `src/fake_backend.rs`. Without a registered backend, the command fails with the container's error and writes nothing. The crate's live setup test runs `migrate`, `tenancy:check`, `tenant:migrate` and `tenant:seed` on MariaDB 10.4 and MySQL 8.4.13.

### Migrate every tenant step by step
`tenant:rollout` migrates one tenant first, the canary. If that works, it migrates the others in batches. The plan and every result are kept in the central database, so you can look at it, pause it or go on with it from any terminal or server. Run your central migrations once after the upgrade: they add the tables `tenant_rollouts` and `tenant_rollout_tenants`.

```
tenant:rollout start --canary-tenant=acme --batch=5 --batch-pause=30
```
```
Rollout 1 is running. Follow it from another terminal with `tenant:rollout status`.
Rollout 1: completed
12 tenants: 10 done, 1 failed, 1 skipped, 0 gone, 0 running, 0 waiting
Canary: 1. Batches of 5, 30 seconds between batches.
  globex: failed: stopped at migration `2026_12_08_000001_add_status_to_projects`; see the error log
  initech: skipped: suspended
Run the failed and skipped tenants again with `tenant:rollout retry`.
```

| Command | What it does |
|---|---|
| `tenant:rollout start` | Starts a rollout and works on it until it ends. `--canary=N` takes the first N active tenants (default 1, `--canary=0` for none); `--canary-tenant=ID` names one, repeat it for more. `--batch=N` tenants are migrated at the same time (default 10, at most 100). `--batch-pause=N` waits N seconds after each batch, the canary's included |
| `tenant:rollout status` | Shows the latest rollout |
| `tenant:rollout pause` | Starts no further tenant. A tenant that has started is finished |
| `tenant:rollout resume` | Goes on with a paused rollout, or with one whose process was killed |
| `tenant:rollout cancel` | Ends it. Tenants that were migrated stay migrated |
| `tenant:rollout retry` | Runs the failed and skipped tenants again, in the same rollout |

- **A failed canary stops everything.** No other tenant is touched. The same happens when no canary could be migrated, because it was suspended or deleted meanwhile. Fix the cause and use `retry`: it starts with the canary again.
- **A tenant that fails later does not stop the rollout.** The status names the migration it stopped at. The database's own message goes to your error log only, because it can quote a tenant's data. On MySQL and MariaDB a migration that failed half way can leave part of its change behind; repair that before you retry.
- **Only one rollout runs at a time,** and one process works on it. That process reports every 15 seconds. When it was killed, `resume` is refused until 60 seconds have passed since its last report, then it goes on: finished tenants are left alone, and the interrupted one runs again. The servers' clocks must agree for this.
- **Ctrl+C** finishes the running tenants, pauses the rollout and exits 130. Otherwise the exit status is 0 when no tenant failed and the rollout completed, and 1 when not. A skipped tenant does not fail the command.
- **Tenants that change meanwhile.** Only active tenants are migrated; the others are reported as skipped, so run `retry` after you activate one. A deleted tenant is reported as gone. A tenant created after the start is migrated at the end. A tenant in maintenance is migrated.
- **Engines.** Each tenant is migrated through your `TenancyBackend`, as with `tenant:migrate`: `MysqlBackend` for MySQL and MariaDB, your own for SQLite and PostgreSQL. That backend must hold a lock per tenant while it migrates. The central tables work on all four.

The same from code, for example in a queued job:

```rust
use laravel_rust_tenancy_pro::rolling::{RolloutPlan, Rollouts};
use laravel_rust_tenancy_pro::run_each::CancelToken;

let rollouts = Rollouts::new("mysql"); // the central connection
let worker = rollouts.start(&RolloutPlan::default()).await?;
let state = worker.run(&*backend, &CancelToken::default()).await?;
```

`rollouts.pause()`, `resume()`, `cancel()`, `retry()` and `status()` match the commands. All of them are refused inside a tenant's request or job.

### See what is waiting
1. For one tenant:
   ```
   tenancy:check --domain=shop.example.com
   ```
2. For every tenant and the central database:
   ```
   tenancy:check
   ```
The command only reads. It lists pending migrations and seeders, for example `pending seeders: inventory`.

### Turn on strict mode (the default)
Strict mode is on by default. Leave `TENANCY_PRO_STRICT_MODE` as `true`. A request with no known tenant then gets a 404. The central fallback cannot be turned on together with strict mode.

### Create, show and drop a tenant
These commands need a `TenantAdmin` in the container. `MysqlTenancy`, `PostgresTenancy` and, for SQLite tenants, `TenancyModules::with_backend` register one; your own goes in with `Registrar::instance_as::<dyn TenantAdmin>`. The crate's live setup test runs `tenant:create`, `tenant:list` and `tenant:drop` on MariaDB 10.4 and MySQL 8.4.13.

```
tenant:create acme --domain=acme.example.com --database=tenant_acme --username=acme_app --password-file=./acme.pw
tenant:list
tenant:show acme
tenant:suspend acme
tenant:schedule-drop acme --confirm=acme
tenant:purge-due --execute
```
`tenant:create` makes the tenant `inactive`.

**An id can be used again after a drop.** Before the new tenant is finished, `tenant:create` and the console remove what is still stored under its id outside its database: cache entries and locks (the `tenant` store, and every `TenantCache`), the maintenance entry, sign-in links that were not used, and the errors, sizes and notes of the Admin Console. An impersonation that was never ended is ended. The audit log, the reports of rollouts and the record of past impersonations stay. When the cache store or the central database cannot be reached, the create fails, is undone, and says so.

- With the `memory` cache, each process has its own. The process that creates the tenant forgets the old entries, and the others do not: restart them before you use an id again, or keep the cache in `database` or `redis`.
- A `TenantCache` over a store that is neither the default one nor the one of `TENANCY_PRO_CACHE_BACKEND`: name that store in `TENANCY_PRO_TENANT_CACHE_STORES`, or its old entries stay.
- Counters that the crate's `TenantThrottle` keeps in a shared framework store end with their time window.
- Jobs of the old tenant that still wait in the queue, or that failed and are tried again, run for the new one: they name the tenant by its id. Let the queue run empty before the drop, and remove its failed jobs with `queue:forget`.
- Files stay when the tenant was dropped with `--no-backup`, or with a backup without files. Remove the tenant's folder in `storage/tenants` before you use the id again.
- Code that makes a tenant without `ops::admin::create_tenant` calls `ops::admin::clear_leftovers(&id)` before the tenant can serve.

**Delete a tenant.** Suspend it, schedule the deletion, and let `tenant:purge-due --execute` back it up and drop it when the waiting period (30 days, or `--days=N`) is over. `tenant:drop acme --confirm=acme` drops nothing: it prints these commands. To drop a tenant at once:

| Command | What it does |
|---|---|
| `tenant:drop acme --confirm=acme --now` | makes a backup, then drops. If the backup fails, nothing is dropped |
| `tenant:drop acme --confirm=acme --now --no-backup` | drops without a backup. Use it to finish a drop that stopped half-way, or to give up a tenant whose creation never finished |

Both are refused while a backup or restore of the tenant runs, and none can start until the drop is over (`tenant:purge-due --execute` does the same). An active tenant is always refused. On Windows the file of a SQLite tenant cannot be removed while a server that served it still has it open: the command says so and keeps the tenant; run it again when the connections were idle for `TENANCY_PRO_POOL_IDLE_TIMEOUT` seconds. A tenant whose creation stopped before it made its own database is given up with `--now --no-backup`: its record goes, and a database or file of the same name is not touched. A purge refuses it.
 `--username` and `--password-file` are optional and go together. `--username` names a database user that already exists: the command stores its login and password, and does not create the user. A per-tenant user is made only when `DbUserSettings` is enabled (ADR-0005). The password is read from a file so it never appears in the shell history or argv.

`tenant:suspend acme` stops a tenant from being served. `tenant:activate acme` serves it again. Both take `--connection` for the central database connection. Both refuse an unknown tenant and the central database row. The crate's live setup test ran both on MariaDB 10.4 and MySQL 8.4.13. `tenant:activate` also refuses a tenant whose `tenant:create` has not finished. Setting the status a tenant already has changes nothing. Running servers follow within about 30 seconds, or at once when the application calls `registry().invalidate_tenant`.

### Migrate one tenant or all
```
tenant:migrate acme
tenant:migrate --domain=acme.example.com
tenant:migrate --all --dry-run
tenant:migrate --all
```
Name one tenant by its id or its domain, or give `--all`. With `--all` the tenants run one after the other and each has its own line: `up to date`, `migrated N` or `FAILED` with the reason. One that fails does not stop the others, and the command then ends with an error. For many tenants at a time, with a trial group first, use `tenant:rollout`.

### Choose which modules tenants get
```
tenant:module:rules
tenant:module:rules sales=always reports=default
tenant:module:rules sales=always reports=default --save
```
A module is `always` (every tenant has it), `default` (ticked for a new tenant) or `request` (only on request). The first command shows the rules. The second shows what would change and which tenants would get a module, and saves nothing. `--save` saves the rules and turns the `always` modules on where they are missing; then run `tenant:migrate --all`. A module you do not name keeps its rule. This is the same as the Modules page of the Admin Console, and it is written to the same audit log. The rules are kept in a table of the console, so add `TenancyAdminProvider` and run your central migrations first; the console itself can stay off.

### Create a tenant in the Admin Console

An owner can do this in the browser. The page, its styles, the job and the create steps are in the package; your application needs no new file.

1. Sign in to the Admin Console and open **Tenants**, then **New tenant**.
2. Enter an id (small letters, digits, `-` and `_`), a name if you like, and the first domain. If you registered database servers (`tenancy:server-add`, `tenancy:server-trust`), you can choose one.
3. If your last 6-digit code is more than five minutes old, enter a new one.
4. Press **Create tenant**. The page shows the current step and then opens the tenant. The new tenant is inactive: press **Activate** when it is ready for visitors.

You are never asked for a database password. The server makes the tenant's own, as `tenant:create` does.

**If it stops half-way**, the page says at which step and what is left. Send the form again with the same id and domain: it continues, on the same database server. To give the tenant up instead, open its page. It names the `tenant:drop` command. An application with SQLite tenants that registers no `TenantAdmin` has a form instead: type the id and press **Give up this tenant**. That removes the tenant and its domains; a database file stays in the tenant's folder, and you must move or delete it before you use the id again. The console does not show the reason of a database failure, because such texts can hold connection details. Run `tenant:create ID --domain=DOMAIN` on the server to see it. Some ids cannot be used, such as `www`, `new` and the names in `TENANCY_PRO_RESERVED_NAMES`.

**Name and domains** on a tenant's page changes the name, adds a domain, makes one primary or removes one. A domain of the central application, of the console or of another tenant is refused. To remove the last domain, type the tenant's id. Other servers follow when their cache expires.

What your application must have: the package, its two providers (`TenancyServiceProvider` and `TenancyAdminProvider` with your central domains), and the tenancy setup you already use.

| Tenants on | What creates them |
|---|---|
| MySQL, MariaDB | the `TenantAdmin` that `MysqlTenancy` registers |
| SQLite | the package itself, with your registered engine and your tenant migrations |
| PostgreSQL | the `TenantAdmin` that `PostgresTenancy` registers |

Creating a tenant does not run seeders, in the console or with `tenant:create`. Run `tenant:seed` afterwards, as before.

### Store the database root login in the Admin Console

Creating and dropping tenants needs an administrator of the database server (`root`, `postgres`, or a user with the same rights). By default that is the admin connection of your configuration. An owner can store another login instead, under **Databases**, then **Root logins**.

1. Run `migrate` on the central database (new table `tenancy_root_logins`) and set `TENANCY_PRO_ADMIN_DANGEROUS=true`.
2. Optional but better: set `TENANCY_PRO_ROOT_KEY` to a key of its own: `base64:` followed by 32 random bytes in base64, as `key:generate --show` prints. Restart the application. Without it `APP_KEY` encrypts the login. A weak key is refused.
3. Choose the kind of server, enter host, port, user, password and TLS, type the word asked for, and press **Test and store the login**. A login that cannot connect is not stored.
4. **Test the stored login** shows whether it may create databases and users.

| Rule | Why |
|---|---|
| The password is never shown, also not to owners. Type it again for every change. | The page, the audit log and error texts never hold it. |
| While a login is stored, only that one is used. If it cannot be decrypted or the server refuses it, creating and dropping tenants fails with a message. | No silent change to another account. |
| For MySQL and MariaDB the host and port must be those of the server that new tenants are placed on. | Tenants would else be made where nobody looks for them. |
| Servers added with `tenancy:server-add` keep their own logins. | One login for each server. |
| For PostgreSQL, use the user that owns the existing tenant databases, on the same server. With another user, run `tenant:db-users repair` after later migrations. | PostgreSQL gives rights per owner. |

**What the encryption protects.** Someone who has only a copy of the central database cannot read the login. Someone who has the database and the key can, and so can someone who controls the running application. Keep the key out of the database's backups. To change `TENANCY_PRO_ROOT_KEY`, set the new key, restart, and store the login again; until then creating and dropping tenants is refused.

### PostgreSQL tenants

The package creates and drops PostgreSQL tenants itself: a database and a login role for each.
`tenant:create`, `tenant:drop` and the Admin Console use it.

```rust
use laravel_rust_tenancy_pro::middleware::TenantEngine;
use laravel_rust_tenancy_pro::postgres::{PostgresAdminSettings, PostgresTenancy};

// In `Application::with_services`.
app.instance(TenantEngine::postgres(tenant_settings));
PostgresTenancy::new(
    PostgresAdminSettings::new("central", "central_db", "pg_admin", tenant_settings),
    catalog,
    module_migrations,
)
.register(app)
.expect("one tenancy stack");
```

1. `central` is the connection of the central tables (any engine) and `central_db` its database.
2. `pg_admin` is a PostgreSQL connection with typed options (host, port, user and password from
   your environment, not a URL). On PostgreSQL 15 and later its role needs `CREATEDB` and
   `CREATEROLE`, not superuser. **On 14 and older it must be a superuser**, and you also run
   `REVOKE CREATE ON SCHEMA public FROM PUBLIC;` in the database `pg_admin` connects to: there,
   every role may create in `public` until you do, and a create refuses.
3. Tenant databases start with `tenant_` (`with_database_prefix` changes it).
4. If the central database is on the same server, close it first:
   `REVOKE CONNECT, TEMPORARY ON DATABASE central_db FROM PUBLIC;`
   Do the same for any older database with the prefix. A create fails while one is open.
5. Create a tenant without `--db-user` or a password: the package makes them.

**That is all.** `PostgresTenancy` also registers the `TenancyBackend`, the tenant loader, the
module store and the seed ledger, so the application writes no tenancy code of its own. Give the
seeders of the modules that have default data with `.with_seeders(seeders)`. To serve requests,
keep the value and pass `stack.backend()` and `stack.loader()` to `InitializeTenancy`. `register` returns
an error only for two stacks that do not match (below).

**Registration order.** `register` replaces the backend, loader and connection lookup registered
before it. One registered afterwards replaces the package's, and then the boot and `tenant:doctor`
fail. The boot check needs `TenancyServiceProvider`; without it only `tenant:doctor` checks. A
backend registered before `register` is replaced without a message: use `.without_backend()`.
`MysqlTenancy` is the exception: replacing its backend without `.in_front_of(&mysql)` is reported.
If you mean to replace them, call
`.allow_replacement()`; if the application has its own backend, call `.without_backend()`. Two of
the package's stacks that each register a backend are refused the same way.

**Migrations** run as `pg_admin` under an advisory lock in the tenant's database. A migration that
takes `&Connection` can leave partial work when it fails and starts again from its beginning next
time; prefer one that takes a `Transaction`.

**With MySQL tenants too**, register `MysqlTenancy` first, then `.in_front_of(&mysql)`, and
register your engines with `TenantEngines`. A tenant's stored engine decides who handles it; a
new tenant goes to the default engine. Both stacks must have the same module keys, migration names
and seeder names, or `register` refuses and registers nothing.

**SQLite tenants** need no PostgreSQL:
`TenancyModules::new(catalog, migrations, seeders).with_backend().register(app)` registers the
same backend and loader (with a [module file](MODULES.md):
`TenancyModules::from(app_modules).with_backend()`), and what the `tenant:*` commands need to create, change and drop tenants.
Register the engine too (`with_http` does, or `app.instance(TenantEngine::sqlite(directory))`), and give
your own domains with `.with_central_domains(..)` so that no tenant can take one. To use an admin of
your own, register it after this call. It refuses PostgreSQL tenants. A lock file beside each tenant's database
keeps two processes of one machine from migrating it at once.

**If a create stops half-way**, run the same command again. It finishes the database it made,
also when it stopped before the package could mark it, and it refuses any other database of that
name.

**What the administrator runs.** Its statements name `pg_catalog`, so nothing planted in another
schema answers for them. Before `tenant:drop` removes a database with open sessions, the
administrator makes itself a member of the tenant's roles so that it may end them; the roles are
dropped right after.

Not covered: PostgreSQL tenants in the shared database (row-level security) need a loader of
your own.

### Custom domains, the primary domain and tenant links
A tenant can have several domains. One of them can be its primary domain: the others then redirect to it, and links use it. Domains are rows of the central `domains` table, so this works the same for SQLite, MySQL, MariaDB and PostgreSQL tenant databases. The store the crate ships (`MysqlTenantAdmin`) keeps the central tables on MySQL or MariaDB. With another central database, implement `tenant_domains`, `insert_domain`, `delete_domain` and `set_primary_domain` of `TenantAdmin`.

```
tenant:domain:attach acme shop.acme.com
tenant:domain:primary acme shop.acme.com
tenant:domain:list acme
tenant:domain:detach acme www.acme.com
```

A command refuses a central domain, the `APP_URL` host, a base domain of `TENANCY_PRO_BASE_DOMAINS`, another tenant's subdomain of one, and a domain another tenant has. Pass your central domains to `MysqlSettings::with_central_domains`, or `is_central_domain` knows none of them. Running servers see a change when their caches expire. To apply it at once, change domains in the server process with `urls::DomainManager` and give it the registry and the domain cache.

The primary flag is the `is_primary` column of `domains`. It was added to the create migration (the package is not released), so a database migrated by an earlier development build needs the column added: `ALTER TABLE domains ADD COLUMN is_primary BOOLEAN NOT NULL DEFAULT FALSE`.

**Redirect to the primary domain.** Put the middleware on tenant routes, behind the tenancy step:

```rust,ignore
let rules = DomainRules::new(central_domains.clone(), Vec::new());
let redirect = RedirectToPrimaryDomain::new(admin.clone(), rules).except("/.well-known/");
route.middleware(redirect).group(tenant_routes);
```

Only `GET` and `HEAD` on one of the tenant's other stored domains are redirected (302, or 301 after `permanent()`), with the same path and query. The target host is only ever the stored primary domain, never anything from the request. A tenant without a primary domain is served as before. A signed request is not redirected, because its signature covers the host. The port of the target is the port of `APP_URL`.

**Links.** `urls::TenantUrls` builds links on a tenant's host: the primary domain, else its only domain, else (with no domain) `<id>.<first base domain>`. With several domains and no primary it refuses.

```rust,ignore
let urls = TenantUrls::new(admin.clone(), rules);
let tenant = urls.of(&TenantId::new("acme")?).await?;          // a named tenant
let here = urls.current(request.extension::<TenantContext>()).await?; // the current one

tenant.to("/dashboard")?;                  // https://shop.acme.com/dashboard
tenant.route(projects::show, 42)?;
tenant.signed_route(invoices::show, vec![("invoice".into(), "42".into())])?;
tenant.temporary_signed_route(invoices::show, 30.minutes(), params)?;
```

Protect a signed route with `urls::ValidateTenantSignature`, behind the tenancy step: a link of one tenant gets a 403 on another.

**A limit of the framework.** laravel-rust signs a URL only for the host it builds it on. Signed links therefore work in a request on the tenant's own host, or for a route in a domain group such as `route.domain("{tenant}.example.com")`. Anywhere else (a job, a command, a central page) `signed_route` returns an error instead of a link that would not verify. Plain links work everywhere. A custom domain also has to be a host the framework trusts: see [Tenant domains and trusted hosts](INSTALLATION.md#tenant-domains-and-trusted-hosts).

### Keep settings and secrets for a tenant

Each tenant can keep named values, such as its display name, and secrets, such as its own mail password. `CentralSettingsStore` (feature `laravel`) keeps them in the `settings` column of the tenant's row in the central database, which can be MySQL, MariaDB, PostgreSQL or SQLite. Every call needs the tenant's `TenantScope`, so one tenant's call never reads or writes another's row.

```rust
use laravel::crypt::Encrypter;
use laravel_rust_tenancy_pro::Secret;
use laravel_rust_tenancy_pro::tenant_settings::{CentralSettingsStore, TenantSettings};

// The name of your central database connection.
let store = CentralSettingsStore::new("mysql");
let settings = TenantSettings::new(&store);
let cipher = Encrypter::from_config(&laravel::config().app)?; // APP_KEY, APP_PREVIOUS_KEYS

settings.set(&scope, "app.name", "Acme Portal").await?;

let password = Secret::new(form.mail_password);
settings.set_secret(&scope, "mail.password", &password, &cipher).await?;

// `Some(Secret)`. Printing it shows `[redacted]`; `expose()` hands it to a driver.
let password = settings.get_secret(&scope, "mail.password", &cipher).await?;
```

- A secret is stored as `enc:v1:` and the framework's encrypted payload. It is bound to the tenant and the setting's name: a value copied to another tenant or name is refused.
- `get` and `get_as` refuse a secret, so its stored text is never used as a value. `get_secret` refuses a plain value.
- A wrong key or a damaged value is an error, never an empty or missing setting.
- Encrypting makes a value about 1.8 times longer, and the stored value may be at most 60,000 bytes.
- The crate caches no settings. Each `get_secret` reads the database and decrypts.
- Putting back an older value of the same tenant and name is not detected. The memory of a `Secret` is not zeroed when it is dropped.

**Encrypt a value you stored as plain text.** `settings.encrypt_stored(&scope, "mail.password", &cipher).await?` replaces it with a secret. It returns `false` when there is no such setting. Run it for each tenant and name. Old database backups still hold the plain text.

**Change `APP_KEY`.** Put the old key in `APP_PREVIOUS_KEYS`, restart, then call `encrypt_stored` for every secret of every tenant: it reads with the old key and writes with the new one. Remove the old key only after that. The crate has no list of which settings are secrets, so keep that list in your application.

### Pre-created databases, so a new tenant is ready at once

`tenant:pending-create` makes empty, migrated databases ahead of time. `tenant:create` without `--database` takes one. This needs the MySQL backend (`MysqlTenancy` registers the pool) and your central migrations, which add the table `tenant_pending_databases`. It works on MySQL and MariaDB. PostgreSQL and SQLite are refused.

```
$ tenant:pending-create --count=3
Created: tenant_pool_k3v9q0f2m8x1c7ab
Created: tenant_pool_...
Created: tenant_pool_...
Ready: 3
$ tenant:create acme --domain=acme.example.com
Created tenant: acme (status inactive)
Database: tenant_pool_k3v9q0f2m8x1c7ab (pre-created)
```

- `tenant:create` uses a database only when its migrations are those of a new tenant now. When none is ready, it creates `tenant_<id>` (`-` becomes `_`) as usual. With `--database=NAME` the pool is never used. It is also not used with `--host` or `--server` (the pool is on the admin connection's server), or when your default engine is not the pool's (`mysql` or `mariadb`, as the admin connection says).
- A claimed database keeps its `tenant_pool_...` name.
- `tenant:pending-create --count=N` tops the pool up to N current databases, and first migrates the outdated ones. To run it from your scheduler: `schedule.command("tenant:pending-create --count=3").hourly().without_overlapping();`. Two runs at once can make more than N.
- `tenant:pending-list` shows each database, its state and, when it is claimed, the tenant id.
- `tenant:pending-migrate` runs new tenant migrations on the ready databases. Run it after a deployment, with your other migrations.
- `tenant:pending-clear --confirm=pending` drops every pre-created database; in production it also needs `--force`. A database that a tenant record names is never dropped.
- A pre-created database is not a tenant: it has no `tenants` row, so it never resolves and is not in `tenant:list`, `--all` runs or backups. Its modules are the core module only; other modules are migrated when you enable them.
- If `tenant:create` stops after taking a database, run the same command again: it takes the same one. A database left in state `building` is removed by `tenant:pending-clear`.

### Put a tenant, every tenant or the central app in maintenance
While a tenant is in maintenance nothing of it works: every address leads to its `/maintenance` page with your message. The tenant's status does not change. Pick one scope: a tenant id, `--all` (every tenant) or `--central` (your landlord application).

```
tenant:maintenance on acme --confirm=acme --message="Back at 14:00" --retry-after=600
tenant:maintenance on --all --confirm=all
tenant:maintenance on --central --confirm=central
tenant:maintenance off acme          # or --all, or --central
tenant:maintenance status
```

- `on` needs `--confirm` with the exact tenant id, `all` or `central`; anything else is refused before anything is read or written. A tenant must exist. Running `on` again with a new `--message` or `--retry-after` updates the entry and keeps its start time; the same values change nothing.
- `off` needs no confirmation. `status` lists every entry. All three take `--connection` for the central database connection, and need a `TenantAdmin` registered, like `tenant:drop`.
- The message is at most 500 characters, not blank, with no control characters. Without one, the page shows its fixed text, and a JSON answer says `Service Unavailable: down for maintenance`. `--retry-after` is 1 to 604800 seconds (default 60).
- A tenant entry sends `TenantMaintenanceStarted` when it starts or its message changes, and `TenantMaintenanceEnded` when it ends. `--all` and `--central` send no event.

**Nothing to add in your application.** `TenancyServiceProvider` checks maintenance in front of everything else when it has `with_http` or `with_homepage`. Entries live in the central `tenancy_maintenance` table, which the central `create_tenants_table` migration creates. When no request of your application would ask about maintenance, `tenant:maintenance on` saves the entry, fails and names the line that is missing; the Admin Console and `tenant:doctor` say the same.

What a visitor of a tenant in maintenance gets:

| Request | Answer |
|---|---|
| any address and method, also files and unknown addresses | `302` to `/maintenance` (`303` after a form was sent), `Cache-Control: no-store` |
| a request that wants or sends JSON | `503` with your message as JSON, `Retry-After`, `no-store` |
| `/maintenance` | `503` with the page, `Retry-After`, `no-store` |

- No handler, session or tenant database is used. Nobody gets past, the tests of the Admin Console neither.
- The page shows the tenant's name, and the colour and logo of its homepage when it has them. It needs no outside file, works without scripts, and goes back to `/` by itself when maintenance ends.
- With maintenance off, `/maintenance` leads to `/`. A route of your own with that address is left alone.
- With the `path` resolver the page is `/acme/maintenance`; with `query` it keeps `?tenant=acme`.
- The central domain, the Admin Console and other tenants are not affected. An unknown or suspended tenant still gets the normal 404. A tenant's own entry wins over the `--all` one.
- If the table cannot be read, tenant requests get the usual "Service Unavailable" 503: it fails closed. A table that was never created counts as nobody in maintenance.
- A resolver step of your own that does not go by domain gets the 503 in place instead of the redirect.

Your own page: implement `MaintenancePage` and register it in `with_services` with `app.instance_as::<dyn MaintenancePage>(Arc::new(MyPage))`. It gets the tenant, the message and the time to retry after.

**When it takes effect.** At once in the process that changed it. Each server process reads the table again after 30 seconds, so the others follow within about 30 seconds. To use another time or another place for the entries, register your own cache; it takes the place of the package's:

```rust
app.instance(MaintenanceCache::new(Arc::new(SqlMaintenanceStore::new("mysql")), Duration::from_secs(5)));
```

An application whose default connection is not the central one, and that registers neither `MysqlTenancy` nor `PostgresTenancy`, needs that line with the name of its central connection.

Your central routes are closed only where you ask for it:

```rust
route.get("/dashboard", dashboard).middleware(CentralMaintenance::new(maintenance.clone()));
// Or ask directly: maintenance.is_central_in_maintenance().await
```

If the table cannot be read, `is_central_in_maintenance` returns `true`. Tested in process and on a SQLite central table; not run against a live MySQL database.

### See the database servers
```
tenancy:server-list
tenancy:server-show <host[:port]>
tenancy:server-status
```
All three only read. They need a `ServerDirectory` registered by the application (`MysqlTenantAdmin` implements it). An unknown server is refused. The server commands have no recorded live run.

### See how much each tenant uses
```
tenant:usage                    # every tenant (same as --all)
tenant:usage acme globex        # only these
tenant:usage acme --json
```
```
acme: database 1589248 bytes, 14 tables; files 3 (48213 bytes); backups 2 (90112 bytes)
globex: database failed: the database cannot be measured: ...; files 0 (0 bytes); backups 0 (0 bytes)
Total (2 tenants): database 1589248 bytes, 14 tables; files 3 (48213 bytes); backups 2 (90112 bytes)
1 tenant(s) could not be measured in full; the totals leave those parts out.
Database sizes are estimates from information_schema.tables, which the server may cache.
```
All sizes are bytes. The command only reads. The database, the files and the backups are measured separately: a part that fails is reported, the rest and the other tenants still are, and the exit status is 1. An unknown id refuses the whole command.

| Engine | Database size | Tables counted |
|---|---|---|
| MySQL, MariaDB | `information_schema.tables`, `data_length + index_length`. These are **estimates**; MySQL 8 caches them (`information_schema_stats_expiry`, one day by default) | base tables the tenant's login can see |
| PostgreSQL | `pg_database_size()` (the whole database, system catalogs included). Register `BackupEngine::Postgres`, as for backups | `pg_catalog.pg_tables` outside the system schemas |
| SQLite | the length of the database file plus its `-wal` file (not `-shm`) | tables in `sqlite_schema`, without SQLite's own |

The server engines are asked with the tenant's own login. A tenant record that names the central database is not measured (needs a registered `TenantAdmin`).

Files are the regular files under the tenant's local `files/` folder; backups those under its `backups/` folder, or, with `TENANCY_PRO_BACKUP_DIR`, the files in it named `<id>-<unix seconds>.*`. A size is the file's length, not the space it takes on disk, and files on S3 are not counted. Links and junctions are never followed: one inside a folder is left out, and a tenant folder that is itself a link is reported as failed.

`--json` prints one object: `engine`, `database_sizes_are_estimates`, `tenants` (each with `tenant`, `database` {`bytes`, `tables`}, `files` and `backups` {`files`, `bytes`}, and `errors`; a failed part is `null`) and `totals`. From your own code, for example an admin page, call `ops::usage::tenant_usage(&ids)`; it does not check who is asking.

### Give each tenant its own database account

`tenant:db-users` gives a tenant a database login that reaches only its own database, repairs it, and changes its password without stopping requests. It works with MySQL 8.0.21 or later (registered by `MysqlTenancy`) and PostgreSQL. MariaDB and SQLite are refused: MariaDB cannot generate the password on the server, and SQLite has no accounts.

For PostgreSQL, register it yourself. The admin connection must use typed options (not a URL), reach the tenants' server, be allowed to create roles, and be the login that runs the tenant migrations.

```rust,ignore
let accounts = PostgresDbAccounts::new(
    "pgsql_admin",
    "tenant_",
    PgRoleSettings::default(),
    PostgresConnectionSettings::new(timeouts),
);
app.instance(DbUsers::new("central", Arc::new(accounts)));
```

Move a tenant to a new password:

```text
$ artisan tenant:db-users rotate acme --confirm=acme
acme: now logs in as v_tenant_acme; u_tenant_acme is kept until `retire`

# after every server has reloaded the tenant (TENANCY_PRO_CACHE_TTL, 300 seconds by default) and running jobs ended
$ artisan tenant:db-users retire acme --confirm=acme --force
acme: dropped u_tenant_acme
```

| Command | What it does |
|---|---|
| `tenant:db-users` or `tenant:db-users list acme` | Shows the account and its state. Reads only. |
| `tenant:db-users create acme` | Gives a tenant on the shared server login its own account. |
| `tenant:db-users repair acme` | Grants again when the account works; moves to the other account when its password is refused. Refused when that would drop the previous account (see below). |
| `tenant:db-users rotate acme --confirm=acme` | Moves to the other account name with a new password. The old one keeps working. |
| `tenant:db-users retire acme --confirm=acme` | Drops the old account. Outside `local` and `testing` it also needs `--force`. |

`create`, `repair`, `rotate` and `retire` take `--all` (with `--confirm=all` for the last two); one failed tenant does not stop the rest, and the exit code is non-zero.

`repair` does not drop the previous account on its own. After a `rotate`, servers that have not reloaded the tenant still log in with it, and a login can be refused only because of where the command runs (a MySQL host pattern, or PostgreSQL's `pg_hba.conf`). So when the login is refused and the previous account still exists, first check the login from a host the account allows. If it is refused there too, run:

```text
$ artisan tenant:db-users repair acme --confirm=acme --force
```

Both options are needed in every environment. `repair --all` never drops an account. The previous account is dropped before the new one is proved to log in, so servers that still use it lose their login.

Each tenant has two account names (`u_<database>` and `v_<database>`; on PostgreSQL `tr_<database>` and `tq_<database>`). Extra grants you added by hand to one of them are not copied to the other. An account the command did not make, or one you supplied, is never changed.

If a run stops half way, the tenant still logs in: its row changes only after the new account has logged in. Run `retire` to remove a left-over account, then run the action again. After a `repair` that stopped, `retire` refuses (the login in use does not work), so run `repair` with `--confirm=<id> --force`.

### Put tenants on another database server
MySQL and MariaDB only; `pgsql` and `sqlite` are refused, because this crate creates tenants on neither through a server. Run the central migrations first (new table `database_servers`).

The server needs TLS with a certificate that names the host you give, signed by a CA whose file you have. The certificates MySQL generates for itself do not name the host and are refused. Put the admin password in a variable that starts with `TENANCY_PRO_SERVER_`; only its name is stored.

Set `TENANCY_PRO_REGISTRY_KEY` to a random value of at least 32 characters, the same in every process. It seals each server record (HMAC-SHA256), and the seal is checked before anything connects. A record changed in the database is refused. There is no key rotation yet: with a new key, remove the servers and add them again, which needs them empty of tenants, so keep the key.

```
export TENANCY_PRO_SERVER_EU_PASSWORD=...
tenancy:server-add eu --engine=mariadb --host=db-eu.internal --username=tenancy_admin \
    --password-env=TENANCY_PRO_SERVER_EU_PASSWORD --ca-file=certs/eu-ca.pem
tenancy:server-trust eu
tenant:create acme --domain=acme.example.com --database=tenant_acme --server=eu
```
`server-trust` prints `Trusted server `eu`: sha256:...`. The fingerprint covers the CA file, the host and the server's own identity. It is checked again before every create and drop there, on the connection that runs the statements; when it differs, the command refuses until you run `tenancy:server-trust eu --confirm=eu`. It does not cover the certificate itself: a new one from the same CA for the same host is accepted.

`tenancy:server-remove eu --confirm=eu` is refused while a tenant is stored on the server. In production, removing a server, taking its trust back and replacing a trusted identity also need `--force`.

The tenant is stored with the server's engine in `tenants.db_engine`. If you registered several engines, the server's engine must be one of them, and a tenant whose stored engine differs from its server's is refused.

**Tenant connections.** When `MysqlTenantLoader` (registry, queue worker) or a migration opens a tenant on a registered server, the connection must verify the server's certificate and host name against the record's CA file. It is refused when the server is not trusted, when a record was changed, or when the registry cannot be read (so run the central migrations). `tenant:backup` and `tenant:restore` refuse such a tenant, because the client tools would not verify the certificate.

- The connection trusts only that CA file. A certificate signed by any other CA, also a public one, is refused.
- The fingerprint is checked once on each new tenant pool too, with two small queries before the pool is used.
- Every request and job of such a tenant asks the registry first, also when its pool is open already. That is one small central query, and only for tenants on registered servers. So a server that is no longer trusted, is removed or has a changed record is refused from the next request or job on: status 500, or a failed job. When the central database does not answer, the answer is 503, or the job is tried again later.
- A loader you wrote yourself must read its tenants through `MysqlTenantLoader`, or the registry is never looked at. A host that is written in another way than in the registry (an IP address, an alias) is not recognised.

`tenancy:server-distrust eu --confirm=eu` takes the trust back at once, for example when the server's key may be known to someone else. Its tenants are refused until you run `tenancy:server-trust eu` again. A request that is running at that moment finishes.

Two things the registry does not do. The application's own tenant connections use its usual login (or the tenant's own user), so that login must exist on the new server. And existing tenants are not moved.

### Make each database say whose it is
The central `tenants` table says where a tenant's database is. If that record is wrong (a row edited by hand, an old central backup), a tenant could be served another tenant's data. With

```
TENANCY_PRO_DATABASE_IDENTITY=true
```

a tenant uses only a database that is marked as its own. The mark is one row in the table `tenancy_identity` of the tenant's database. Requests, jobs, seeders and commands are refused before their first query when the mark is another tenant's or is missing. It works on MySQL, MariaDB, PostgreSQL and SQLite.

The setting is off by default. `tenant:create` marks every database it makes, with the setting on or off. For tenants you had before:

```
cargo run -- tenant:mark --all           # shows what it would do, writes nothing
cargo run -- tenant:mark --all --apply
```

Check the first list: the mark says that the database the record names today is the right one. A database with another tenant's mark is never changed, and the exit status is 1. Set the variable after that and restart.

- **Cost:** one small query for each new connection pool, not for each request. A pool that is open is not asked again.
- **What a client sees:** status 500 with a fixed text; the log (`tenancy_pro::identity`) names the tenant and the reason. When the database does not answer, 503. After you correct a row of `tenants`, running servers use it when `TENANCY_PRO_CACHE_TTL` ends or after a restart.
- **Restore:** no backup file of MySQL, MariaDB or PostgreSQL holds the mark (a SQLite file is a copy, so it does), and a restore writes it anew. With `--force` and a backup of another tenant, the data belongs to the tenant you restore to. `--force` never goes over a database that is marked as another tenant's.
- **A restore that was cut off** (an error, Ctrl-C, a killed process): the database says "a restore of this tenant is not finished". With the setting on, requests and jobs are refused; `tenant:backup`, `tenant:migrate-fresh` and `tenant:mark` refuse it with the setting off too. Run `tenant:restore` again, or on PostgreSQL `tenant:restore <id> --put-back --confirm=<id>`. To give the tenant up instead: `tenant:drop <id> --confirm=<id> --now --no-backup`, because the backup before a drop is refused too. If you repaired a MySQL database by hand, drop the table `tenancy_identity` and run `tenant:mark <id> --apply`.
- **Your own `mysqldump` files:** leave the mark out, `mysqldump --ignore-table=<database>.tenancy_identity ...`. `tenant:restore` refuses a dump that holds it.
- **A SQLite file that is locked or that cannot be read** is not dropped or backed up with the setting on, because nothing says whose it is. Restore it, or set the variable to `false` for that one command. Looking at the mark never changes the database file or its log.
- **Always checked:** `tenant:drop`, `tenant:migrate-fresh`, `tenant:backup` and `tenant:restore` refuse a database with another tenant's mark, also with the setting off.
- **Not checked:** the size and structure views of the Admin Console, `tenant:usage`, and login tests. They show no rows of the application.
- **Not a protection against an attacker:** a tenant's own login can usually change its database, the mark too.
- Tenants that share one database (row-level security) have no mark.

If your code makes or copies a tenant's database itself, leave the table `tenancy_identity` out of the copy and call `identity::write_mark(&connection, &tenant_id)` on the new one. A backend of your own implements `TenancyBackend::database_mark`; without it `tenant:mark` reports the tenant as skipped.

### Move a tenant to another database engine, or copy one
Move a tenant between SQLite, MySQL, MariaDB and PostgreSQL:

```
tenant:convert acme --to=mysql --dry-run          # checks every row, changes nothing
tenant:convert acme --to=mysql --confirm=acme
tenant:convert acme --status
```

What happens, in this order: everything is checked; the tenant goes into maintenance; a new database is made; every row is copied; the new database is verified (rows, contents, foreign keys, next ids, the mark that says whose it is, a test write with the tenant's own login, and that the old one did not change); the tenant's record is changed; the tenant is opened as a request does and leaves maintenance. **The old database stays.** Whatever goes wrong before the record is changed leaves the tenant on its old database, as it was.

| You want to | Command |
|---|---|
| stop a move that runs, or clean up after a crash | `tenant:convert acme --abort`, or run the same command again |
| see what going back would lose | `tenant:convert acme --back` |
| go back to the old database | `tenant:convert acme --back --confirm=acme` |
| remove the old database, after a backup of it | `tenant:discard-old acme --confirm=acme` |
| make a new tenant from another one | `tenant:copy acme acme-test --domain=acme-test.example.com [--to=pgsql]` |

Before the first move:

1. Run the central migrations (`2026_12_25_000040_create_tenant_moves_table`).
2. Register all engines you use in `TenantEngines`, and their stacks (`MysqlTenancy`, `PostgresTenancy::in_front_of`). A second MySQL or MariaDB server needs `MysqlTenancy::register_move_target`. The registered backend and admin must serve the new engine, or `tenant:migrate` and `tenant:drop` would fail afterwards: a move to SQLite needs `PostgresTenancy` (alone or in front of MySQL, with the central tables on the default connection) or an application on SQLite only. With `MysqlTenancy` alone it is refused. A backend or admin of your own answers `serves(engine)`.
3. Give your resolver step to `TenancyServiceProvider::with_http` on **every** web server. That puts the maintenance check in front of your routes, which is how visitors are stopped and how a server learns that a tenant moved. Both commands refuse to begin without it and print the line to add. If your routes run `InitializeTenancy` themselves, register the cache it uses: `app.instance(maintenance_cache.clone())`. That is your word that every tenant route has it. A cache with a store of your own is refused; use `SqlMaintenanceStore`. A resolver step of your own must not keep tenant records after a move. The commands cannot see a web server that still runs an older release of your application.
4. Keep `--drain` (35 seconds) longer than your maintenance cache (30 seconds; a shorter one is refused) and your longest request. A request or job that runs longer can still write to the old database after the move. `tenant:discard-old` finds that and refuses; look at the rows, then use `--changed`. On Windows it also refuses while a web server has the old SQLite file open; try again when its idle connections are closed (`TENANCY_PRO_POOL_IDLE_TIMEOUT`, 300 seconds by default).

Good to know:

- Every direction between SQLite, MariaDB 10.4 and PostgreSQL 17 ran live, there and back (`tests/convert_live.rs`). MySQL 8 was not run: try it on a copy of your data first.
- A move is refused, before anything is made, for: a trigger, a column type without a counterpart, a value the other engine cannot hold (such as text in a SQLite integer column), a row whose parent is missing, and a pending migration. Leave a table out with `--skip-table=NAME`. MySQL's zero dates are refused unless you pass `--zero-dates=null`.
- Free disk space is not checked. A full disk stops the move and changes nothing.
- The new database gets the mark of its tenant (`tenancy_identity`), with `TENANCY_PRO_DATABASE_IDENTITY` on or off. A database with another tenant's mark is not moved or copied.
- A copy has the type, the modules and the exceptions of the original. It is inactive until `tenant:activate`. It has no sessions, cache entries, queued jobs or login tokens unless you pass `--all-rows`.
- `tenant:copy --with-files` also copies the original's stored files (`storage/tenants/<id>/files` on this server) and compares each one afterwards. Files on S3 or on another server are not copied. A link among the files refuses the copy, and so does a `files` folder that the new id already has. The files are read after the rows, so they are not of exactly the same moment.
- From MySQL or MariaDB to PostgreSQL or SQLite, text is compared with case afterwards: a login that found `Ann@x.org` for `ann@x.org` no longer does. The command says so.
- Tenants on a server from `tenancy:server-add` cannot be moved or copied yet.
- From your own code: `moves::convert` and `moves::copy`, with a stop flag and a progress callback. They do not check who is asking.

### Back up and restore a tenant
Works for MySQL and MariaDB. SQLite: tested on real files (13 tests). PostgreSQL: in progress, not tested yet. The engine comes from your application's wiring, never from the backup file: a file of another engine is refused. `with_http` registers the engine it serves tenants on; without it register one yourself, for MySQL `app.instance(TenantEngine::MySql)`. **There is no default:** with no engine registered, or with a `BackupEngine` and a `TenantEngine` that are not known to be the same databases, nothing is backed up, restored or purged.

| Engine | Made with | File | Restored with | If a restore fails |
|---|---|---|---|---|
| MySQL, MariaDB | `mysqldump` | `<id>-<time>.sql` | `mysql`, after a scan of the dump | the database can be partly restored; the error names the backup taken before |
| SQLite | SQLite's own online backup (no tool needed) | `<id>-<time>.sqlite` | the same, over the live file in one transaction | the earlier data is still there |
| PostgreSQL | `pg_dump` | `<id>-<time>.dump` | `pg_restore`, in one transaction, as the tenant's own login | the earlier data is put back |

**Where backups go.** Into the tenant's own folder, `storage/tenants/<id>/backups/` (see "The tenant's folder"), when `TenancyServiceProvider` is registered. Set `TENANCY_PRO_BACKUP_DIR` to an existing directory to keep the backups of all tenants there instead. **A backup on the same disk as the data does not protect you from losing that disk.** Point `TENANCY_PRO_BACKUP_DIR` at another disk, or copy the files away.

Dropping a tenant never deletes its backups or its disk files; remove `storage/tenants/<id>/` yourself when you no longer need them.

**Tools.** `TENANCY_PRO_MYSQLDUMP`, `TENANCY_PRO_MYSQL`, `TENANCY_PRO_PG_DUMP` and `TENANCY_PRO_PG_RESTORE` override the tool paths. A tool, or a copy of a SQLite file, that runs longer than `TENANCY_PRO_BACKUP_TIMEOUT` seconds (default 1800) is stopped; set it higher than your largest restore takes. Your application registers a `TenantConnections` implementation. The login password goes to the tools in a private file (`--defaults-file` for MySQL, `PGPASSFILE` for PostgreSQL), not in an environment variable or the command line.

**From your own code**, for example an admin page: `laravel_rust_tenancy_pro::backups::backup(id, StopFlag::default())` and `backups::restore(&request, allow_routines, StopFlag::default())` do the same as the two commands, for every engine and with the same guards.

```
tenant:backup acme
tenant:suspend acme
# wait for TENANCY_PRO_CACHE_TTL (default 300 seconds)
tenant:restore acme <dump file name> --confirm=acme
tenant:activate acme
```
A MySQL dump that names another database, or that cannot be fully read, is refused. A SQLite or PostgreSQL backup has a small text file beside it, `<file>.manifest`, with the tenant, the engine, the database and a SHA-256 checksum; keep the two together. `--force` skips only the check that the backup is of this tenant (or accepts a backup without a manifest). It never allows another engine, a damaged file, or a MySQL dump that writes to another database. The manifest guards against mix-ups and damage, not against somebody who can write in your backup directory. The live tests (`tests/backup_live.rs`, `tests/ops_backup.rs`, `tests/postgres_backup_live.rs`) are `#[ignore]`d: see `docs/TESTING.md`.

`tenant:restore` also needs a registered `TenantAdmin` (it reads the tenant record and its status; without one the command fails and touches nothing) and guards the tenant it overwrites:
- `--confirm=<id>` must repeat the tenant id exactly. It is checked before any file or database access.
- The tenant record must exist, must not name the central database, and must name the same database as the tenant's connection. A failed lookup refuses the restore.
- An active tenant is refused unless you pass `--live`. **What an active tenant writes after the backup that the restore makes first, and before its data is replaced, is lost: it is in no backup.** The command says so after a restore with `--live`. Suspend it first and wait for `TENANCY_PRO_CACHE_TTL`: running servers keep serving a tenant from their cache until the entry expires (or the application calls `registry().invalidate_tenant`), so without the wait requests can still reach the database while it is replaced.
- Before the backup is loaded, the command writes a backup of the current data, `<id>-<time>` with the engine's extension, in the backup directory (routines as `TENANCY_PRO_BACKUP_ROUTINES` says, not `--allow-routines`). It runs only after the dump was checked and accepted, and never overwrites a file. If the backup fails, nothing is restored. `--no-backup` skips it and is refused together with `--live`.
- One backup or restore of a tenant runs at a time; a second one is refused. For MySQL and SQLite that holds for every process that uses the same backup directory; for PostgreSQL the tenant's database holds a lock too, so it also holds for two servers. **MySQL, MariaDB and SQLite with several application servers:** each server that has a backup directory of its own has a lock of its own. A backup, also the one `tenant:purge-due` makes before it drops the tenant, can then read a database that a restore on another server has half loaded. Run `tenant:backup`, `tenant:restore` and `tenant:purge-due` on one server only, or give all of them the same backup directory on a shared disk that supports file locks.
- A MySQL dump is not loaded in one transaction. If the client fails, is killed at the time limit or you stop the command, the database can be partly restored. The error says so and names the backup that holds the earlier data: restore that file, or run the same restore again.
- Ctrl-C, `SIGTERM` and, on Unix, closing the terminal stop the command and its tool. On Linux `nohup` keeps a long run going; elsewhere use `tmux` or a service.
- The backup directory must be writable and readable for the user that runs the command. The package makes a tenant's `backups/` folder for that user only. On Linux and macOS a folder that is there already and that the group or others can use is refused (`chmod 700` it). The rights of `TENANCY_PRO_BACKUP_DIR`, and on Windows those of a folder that is there already, are yours to check.
- The status is read again after the backup; a tenant that became active meanwhile is refused unless `--live` was given.

#### MySQL and MariaDB
Stored routines, triggers and events are off by default. `tenant:backup` writes them only when `TENANCY_PRO_BACKUP_ROUTINES=true` (otherwise it passes `--skip-routines --skip-triggers --skip-events`), and `tenant:restore` accepts a dump that has them only with `--allow-routines`. `--force` does not turn this on. Their bodies run later with the tenant's rights and the restore check reads them against a deny list only, so opt in only for dumps you trust. A `$` outside a string, comment or backtick name is refused, because newer `mysql` clients read it as the start of a dollar-quoted string.

Restore only accepts files as `mysqldump` wrote them. The check refuses, with a reason, what `mysqldump` does not write and the `mysql` client could read differently: a `/* */` or `#` comment, a `--` comment that is not on its own line, a line break inside a string (these three are allowed inside a routine), `--` without a space after it, a letter outside ASCII that is not in quotes, backticks or a comment (also inside a routine), and `DELIMITER` anywhere but on its own line after a statement. So do not edit a dump by hand. A view, routine or trigger that was made over a connection that does not use utf8 (`latin1`, `cp850`) makes `mysqldump` write that character set, which restore refuses: recreate it over a `utf8mb4` connection before you rely on its backup. A dump written on Windows with routines in it (CRLF line ends) can only be restored on Windows. A dump that starts with MariaDB's `/*M!999999\- enable the sandbox mode */` line is refused; its `mysqldump` also has no `--set-gtid-purged` option, so use the Oracle MySQL client tools for both commands.

#### SQLite
The backup is one self-contained file and includes what is still in the `-wal` file, so the tenant can stay in use while it is made. A restore checks the file (header, checksum, SQLite's integrity check), then copies it over the live database inside one transaction. Open connections stay valid and see the restored data afterwards; nothing has to be closed. If a connection keeps the database locked for more than 15 seconds the restore gives up and changes nothing. A tenant whose file is missing gets the backup as its new file. A backup with triggers is restored only with `--allow-routines`; `tenant:backup` says when it holds some.

#### PostgreSQL
Register how PostgreSQL tenants are backed up. `TenantEngine::postgres` carries only the TLS mode, not the owner login, the schema or the programs a backup may need:

```rust
let pg = PgBackup::new(postgres_settings)            // the settings of your tenant connections
    .with_owner("app_owner", owner_password);        // the login that runs the tenant migrations
app.instance(BackupEngine::Postgres(pg));
```

- **Who restores.** `pg_restore` logs in as the tenant's own login, so the server itself keeps a crafted backup away from every other database. A restore is refused when another tenant's record has the same server and login, and when that login is a superuser, may create databases or roles, has one of the server's predefined roles (`pg_monitor`, `pg_signal_backend` and so on), owns another database or was given rights on one by name. Give each tenant its own login first (`create_tenant_role`, or one login that owns just that database). A shared or admin login cannot restore.
- **`with_owner`** is needed when tenants have the role `create_tenant_role` makes, which cannot create tables. The owner login makes room, gives the role `CREATE` on the emptied schema for the load only, and takes the tables over afterwards. It must own the tables and the database, must not be a superuser, and must be able to grant itself the tenant's role (the login that created the role can). Leave it out when the tenant's login owns its database. With it, a tenant login that owns the database, or may create schemas in it or objects in another schema, is refused.
- **Existing objects** are not dropped first. Everything in the tenant's schema (`public`, or the one given to `with_schema`) is moved to a new schema `tenancy_pro_before_restore`, the backup is loaded into the empty schema, and only then the old objects are dropped. While it loads, a tenant that is still in use finds no tables, so suspend it. The schema keeps its owner and its rights. Nothing outside the tenant's database is touched, and a restore is refused when the database holds anything (tables, functions, types) in other schemas.
- **A restore that is cut off** (a crash, not an error) leaves the earlier data in `tenancy_pro_before_restore`. When nothing is in its place, the next restore puts it back first. When the tenant's schema holds data, nothing is decided for you: backups and restores are refused and change nothing, because that data may be newer than any backup. Look at both, then either go back with `tenant:restore <id> --put-back --confirm=<id>`, which backs up what is there now first, always, or keep what is there: save the other schema with `pg_dump --schema=tenancy_pro_before_restore`, then drop it.
- **The lock and a lost connection.** One connection to the tenant's database holds the lock for the whole run. If it is lost (the server ends it, or the machine of the command sleeps for a while), another run can start and the tenant can be used again. So every step that changes a schema asks inside its own transaction, as the last thing before the commit, whether this run still has the lock. Without it a backup ends with an error and leaves no file, and a restore changes nothing more: it neither finishes nor undoes itself, because the undo would drop what the tenant wrote since. The error then says that the earlier data is in `tenancy_pro_before_restore`. Suspend the tenant and choose as above. One thing is left: without `with_owner`, a command that was frozen just before it starts `pg_restore` and wakes up after another restore has ended can still add tables that the other backup does not have. Nothing is overwritten or dropped by that, and it reports an error.
- **Is it a backup?** `pg_restore --list` must be able to read each new archive, and find a table when the tenant has tables, before the file gets its name.
- **What is not in the backup:** owners, and rights given to other roles. After a restore with `with_owner` the tenant's role gets the rights of ADR-0010 again; grant other roles again yourself. A backup is refused when the database holds anything in other schemas, or large objects, because it would leave them out.
- **Extensions** are not in the backup and stay installed as they are. For a restore into a new database install them first.
- **Range types** the tenant made itself (`CREATE TYPE ... AS RANGE`) cannot be moved without a superuser, so a restore of such a tenant is refused; `tenant:backup` warns about it.
- **Functions, triggers and rules** are always in the backup (`TENANCY_PRO_BACKUP_ROUTINES` is for MySQL), and a restore accepts them only with `--allow-routines`. With `with_owner`, triggers later run with the owner's rights when that login changes the tables, so accept them only from a backup you made yourself; `SECURITY DEFINER` functions are always refused there. Column defaults, checks and index expressions of a backup are kept without the flag; they can call only the server's own functions and those the flag let in.
- **Versions.** Use client tools of the server's major version. An older `pg_dump` refuses a newer server, and an archive made by a newer one can hold settings an older server does not know. On PostgreSQL 14 and older `public` belongs to the superuser: with `with_owner`, make the owner login its owner once (`ALTER SCHEMA public OWNER TO ...`), or it cannot give the tenant's role `CREATE` for the load, which then fails and is undone.

### The tenant's folder
Everything of one tenant that is on disk is in one folder:

```
storage/tenants/<tenant id>/
  files/      root of tenant_disk(); the only part application code and uploads can reach
  database/   the tenant's SQLite file with its -wal and -shm files
  backups/    what tenant:backup writes
```
`TenantFolders` computes these paths from a tenant id. `SqliteDirectory::new("storage/tenants")` uses this layout; call `create_folder(&id)` before you create a tenant's file. `SqliteDirectory::flat(dir)` keeps all files directly in one directory, as before. A tenant on S3 keeps its files there; nothing changes for it.

### Rebuild one tenant's tables
`tenant:migrate-fresh` drops every table and view of ONE tenant's database, runs that tenant's migrations again and, with `--seed`, its seeders. All data of the tenant is lost.

```
tenant:suspend acme
# wait for TENANCY_PRO_CACHE_TTL (default 300 seconds)
tenant:migrate-fresh acme --confirm=acme --force --seed
tenant:activate acme
```
It prints, for example:
```
Rebuilt tenant acme (database tenant_acme): all tables dropped, 12 migration(s) ran.
Backup taken before the drop: <backup directory>/acme-<time>.sql
Seeded: core, inventory
```

| Flag | Meaning |
|---|---|
| `--confirm=<id>` | required, must repeat the tenant id |
| `--force` | required |
| `--production` | required when `APP_ENV` is not `local` |
| `--live` | allow an active tenant; refused with `--no-backup` |
| `--no-backup` | skip the backup that is otherwise written first |
| `--seed` | run the seeders of all enabled modules, also those the seed ledger already lists |

`--all` is refused. The command also refuses the central database (by name, and by asking both connections which database or file they open), a tenant whose record names another database than its connection, and a database that two tenant records name. On a server, the same database name as the central one is refused even when it is on another server. It holds the same lock per tenant as `tenant:backup` and `tenant:restore`. `tenant:migrate` does not take that lock: do not run it for the same tenant at the same time. It needs what `tenant:restore` needs (`TenancyBackend`, `TenantConnections`, `TenantAdmin`); `--seed` also needs `TenantModuleStore`, `SeedLedger` and `ModuleSeeders`.

**Without `--seed`** the seed ledger keeps its entries, so `tenant:seed` will not seed those modules again. Use `--seed`.

**If it fails.** Before the drop nothing is changed. After the drop it is not one transaction: the error says whether tables are left, which migrations ran and which are pending, the command to run next, and the `tenant:restore` command that brings the earlier data back.

**Engines.** MySQL and MariaDB: stored procedures, functions and events are not dropped, so a migration that creates one must use `DROP ... IF EXISTS` first. SQLite: the file stays and is emptied; a missing file is refused. PostgreSQL: register `BackupEngine::Postgres`; only the schema `public` is supported; routines, types and sequences are dropped too; with `with_owner` that login drops the tables, and rights your migrations do not grant are not put back. The command's tests run on fakes and on SQLite files; it has no recorded run against a MySQL, MariaDB or PostgreSQL server.

### Keep many tenants in one database
Use this for many small tenants that do not need a database each. It works on PostgreSQL only: the server itself hides the rows of other tenants, also from raw SQL and from a query that forgot its filter. MySQL, MariaDB and SQLite cannot do that and are refused. A database per tenant stays the default and the stronger choice: here an SQL injection can still reach other tenants. Read the limits in [ADR-0014](DECISIONS/ADR-0014-shared-database.md) first.

**1. Prepare the server**, as the owner of the database. The application logs in with its own role, which owns nothing:

```sql
CREATE ROLE app_shared LOGIN PASSWORD '...' NOSUPERUSER NOBYPASSRLS NOCREATEROLE;
REVOKE TEMPORARY ON DATABASE tenants FROM PUBLIC;
REVOKE CREATE ON SCHEMA public FROM PUBLIC; -- PostgreSQL 14 and older
GRANT USAGE ON SCHEMA public TO app_shared;
```

**2. Protect every tenant table** in the migration that creates it. Run these migrations as the owner, not as `app_shared`:

```rust
use laravel::db::Transaction;
use laravel_rust_tenancy_pro::shared_database::protect_table;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("orders", |table| {
            table.id();
            table.string("tenant_id").length(64);
            table.string("number");
            table.unique(["tenant_id", "number"]);
        })
        .await?;
    protect_table(tx, "orders", "app_shared").await
}
```

Put `tenant_id` in every unique index and in every foreign key between tenant tables. Protect the `sessions` table too when `SESSION_DRIVER=database`; it needs a `tenant_id` column.

**3. Turn it on.** `tenants` is the connection in `database.connections` that logs in as `app_shared`. It must not have a `read` endpoint:

```rust
use laravel_rust_tenancy_pro::shared_database::SharedDatabase;
use laravel_rust_tenancy_pro::{DatabaseMode, DatabaseModePolicy, DefaultConnection};

let connection = DefaultConnection::new("tenants")?;
let shared = SharedDatabase::new(connection.clone());
let tenancy = TenantConnection::from_config(&config)?.with_shared_database(shared.clone());
// Lets the loader return tenants whose `database_mode` is `default`.
let settings = settings.with_modes(
    DatabaseModePolicy::with_default(connection),
    DatabaseMode::Dedicated, // the mode of tenants made by `tenant:create`
);
```

A tenant record with `database_mode = default` and no database name is now served from the shared database. If your own `TenantLoader` builds the tenants, return `Tenant::shared(id, status)` for them.

Your handlers and models do not change. A request runs in one transaction of its tenant, `tenant_id` is filled in by itself, and an answer of 500 or more rolls everything back:

```rust
// Sees the current tenant's orders only, although it has no filter.
let open: Option<i64> = db::default_connection()?
    .query("SELECT count(*) FROM orders")
    .scalar()
    .await?;
```

In a job or command, open the transaction yourself. The scope proves that the tenant exists and is active:

```rust
run_in_tenant(Some("acme"), JobPolicy::default(), loader, |context| async move {
    let scope = TenantScope::of(&context)?;
    shared
        .run(&scope, async |tx| {
            tx.query("UPDATE orders SET number = upper(number)").statement().await?;
            Ok(())
        })
        .await
})
.await??;
```

**4. Check it in a test.** The first request of a process refuses to work while a table is open. `problems()` tells you before the release:

```rust
assert_eq!(shared.problems().await?, Vec::<String>::new());
```

For a table that you forgot, the list has a line like `public.invoices: the login can change it, but it has no tenant policy`. A table that every tenant may read, such as a list of countries, needs `GRANT SELECT` only and `SharedDatabase::with_common_table("public.countries")`.

What does not work with a shared tenant yet: the `TenantJob` middleware, `tenancy::within_tenant`, the `database` cache store, and `tenant:migrate`, `tenant:seed`, `tenant:run`, `tenant:backup` and `tenant:drop`. They refuse it.

### Delete a tenant after a grace period
```
tenant:suspend acme
tenant:schedule-drop acme --confirm=acme --days=30
tenant:purge-due             # dry run: lists what is due
tenant:purge-due --execute   # backs each due tenant up, then drops it; skips active tenants and the central database
```
With the MySQL backend the schedule is in the central table `tenant_deletions`, which the package's own migration creates; run your central migrations once after the upgrade. `tenant:schedule-drop acme --cancel` removes a schedule, and so does dropping the tenant: a new tenant with the same id starts without one. Activating a tenant removes its schedule too, and a schedule cancelled or moved while a purge is running still counts: the drop reads it again under a lock, so once `--cancel` has succeeded the tenant stays. (With your own `DeletionSchedule`, or a `TenantAdmin` without `drop_due_tenant`, a cancel in the last moment before the drop can come too late.) The backup works for every engine and stays in place after the drop. A failed backup means that tenant is not dropped and stays scheduled, and so does a PostgreSQL tenant whose backup `tenant:restore` could not put back (a range type of its own, for example): save it by hand, then use `--no-backup`. The report names each backup and what it lacks. The tenant's lock is held until the drop is done; if an earlier drop failed half way, finish it with `tenant:drop acme --confirm=acme`. The backup holds routines, triggers and events only with `TENANCY_PRO_BACKUP_ROUTINES=true`. Run `tenant:purge-due --execute` from your scheduler, for example once a day.

### Test your tenants in the browser: the test console
The Admin Console has a section **Tests**: a page that tests every tenant for isolation, database load, cache, sessions, files, mail, queues, backups and more, one square per tenant and test. Only a signed-in owner can open it or start a test. It is for your own computer only. In production the section says so and no test can run.

**In an application that has no tenants yet**, the crate also makes tenants to test:

1. Add the feature: `laravel-rust-tenancy-pro = { version = "0.1.0-beta.1", features = ["central-console", "mysql", "postgres"] }`. Leave out `mysql` or `postgres` if you do not use them. SQLite is always there.
2. Add one line in `src/app.rs`:
   ```rust
   .with_providers(|providers| {
       providers.add(laravel_rust_tenancy_pro::central_console::TenancyConsoleProvider::demo());
   })
   ```
3. Your `.env` needs `APP_ENV=local`, as every application on a developer's computer has. Run `cargo run -- tenancy:demo-link`. It prints the lines that are still missing, with a new random token. Copy them into `.env`:
   ```
   TENANCY_PRO_STRICT_MODE=false
   TENANCY_PRO_CONSOLE=true
   TENANCY_PRO_ADMIN=true
   TENANCY_PRO_ADMIN_SECOND_FACTOR=false
   TENANCY_PRO_ADMIN_TOKEN=<the printed value>
   ```
4. Start the server. Run `cargo run -- tenancy:demo-link` again: now it prints a sign-in link, which works once and for 10 minutes.
5. Open the link, enter the value of `TENANCY_PRO_ADMIN_TOKEN`, choose **Tests** and then **Run every test**.

Nothing else is needed: no route, page, table or migration of your own. The demo keeps the console's tables in its own SQLite file, so your application's database is not touched. The address is `http://localhost:<port>/tenancy-pro/tests`; use `localhost`, not `127.0.0.1`.

The first start makes ten SQLite tenants in `storage/tenants/tenant1` to `tenant10`. For two tenants on a database server, give its address and administrator password: `TP_MYSQL_ADDR=127.0.0.1:3306` and `TP_MYSQL_ROOT_PASSWORD` (MySQL or MariaDB), `TP_PG_ADDR` and `TP_PG_ADMIN_PASSWORD` (PostgreSQL). Use a test server. The demo makes databases and logins named `tenancy_pro_demo_...` there and touches nothing else. It never changes a folder, database or login it did not make. `REDIS_URL` turns on the Redis tests, and `TENANCY_TEST_TENANTS` sets the number of SQLite tenants (1 to 500).

**In an application with its own tenants**, use your own provider first, then the Admin Console, then the test page. The page needs the Admin Console; without it the application does not start and says why.

```rust
providers.add(TenancyServiceProvider::new().with_http(resolver, tenancy));
providers.add(TenancyAdminProvider::new().with_central_domains(central_domains));
providers.add(TenancyConsoleProvider::new(ConsoleOptions::new().with_probe_tables()));
```

| Option | What it allows | Without it |
|---|---|---|
| `with_probe_tables()` | the page makes tables named `tenancy_pro_console_...` in your tenants' databases and writes test rows to them | those tests say why they did not run |
| `with_tenant_operations()` | maintenance, backup, activate, suspend and migrate from the page | the page shows the command |
| `with_directory(..)` | your own list of tenants (`ConsoleDirectory`) | the crate's central `tenants` and `domains` tables |
| `with_max_jobs(n)` | how many tests run at once, 1 to 32 | 4 |

The page never restores or deletes one of your own tenants, whatever you allow. It shows the command.

**When it answers.** All of these must be true: the feature is compiled in, the provider is added, `TENANCY_PRO_CONSOLE=true`, `TENANCY_PRO_ADMIN=true`, `APP_ENV` is exactly `local` or `testing`, and strict mode is off. With `TENANCY_PRO_CONSOLE=true` in another environment or in strict mode, the application does not start and says why. Owners always see the link **Tests**; while the page is off it says in one sentence how to turn it on.

The page answers only a signed-in owner on this computer. Everybody without a session gets the page your application shows for an unknown address. Every start is written to the audit log first.

**Long runs.** The open page does not keep you signed in: after 15 minutes without a click (`TENANCY_PRO_ADMIN_IDLE`) the session ends. The run goes on, and its result waits on the server until you sign in again in the same browser. Results are lost when the server stops.

**What the views are for.**

| View | What it answers |
|---|---|
| Results | Is every tenant isolated, and does every part work? Also runs real queue workers |
| Load | How many reads, inserts, changes and deletes a second, and is any change lost? How does it behave with many requests at once? |
| Compare | SQLite, MySQL and PostgreSQL side by side, and the cache with and without Redis |
| Traffic, Events | What is happening now |
| Operations | Maintenance, backup, restore, migrations and deletion of one tenant |

The numbers come from one computer, often from a debug build. Compare them with each other, not with a production server. A test that needs something this computer does not have (Redis, `mysqldump`, `pg_dump`) says "Could not be tested" and why; it never counts as passed. A tenant of which no square could be tested, such as a suspended one, is not counted as passed either.

Each tenant also has a page of its own: `/tenancy-pro/tests/tenant?tenant=tenant1`, on the console's address. No entry in your hosts file is needed.

**To remove it all**, take out the provider line, then delete the demo's folders in `storage/tenants/` (each has a file named `.tenancy-pro-demo`), `storage/framework/tenancy-pro-demo/`, and the `tenancy_pro_demo_...` databases and logins on your test servers.

### Test your application with throw-away tenants
The `testing` feature makes tenants for your own tests: one SQLite file per tenant in a temporary directory, served by a test application with the same resolver, connection step and job runtime the package uses in production. Add it in `[dev-dependencies]` only:

```toml
[dev-dependencies]
laravel-rust-tenancy-pro = { version = "0.1.0-beta.1", features = ["testing"] }
```

A whole test of a tenant page (this is `tests/testing_example.rs`):

```rust
use laravel::db;
use laravel::testing::MakesHttpRequests;
use laravel_rust_tenancy_pro::testing::TestTenants;

/// A tenant page of the application under test.
async fn notes() -> laravel::Result<String> {
    let connection = db::default_connection()?;
    let rows = connection.query("SELECT body FROM notes").select().await?;
    let bodies: Vec<String> = rows
        .iter()
        .map(|row| row.try_get::<String>("body").unwrap_or_default())
        .collect();
    Ok(bodies.join(","))
}

#[laravel::test]
async fn a_tenant_sees_its_own_notes() {
    let tenants = TestTenants::new(&["acme"]);
    tenants.sql(
        "acme",
        "CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('hello')",
    );
    let app = tenants.app(|app| {
        app.with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/notes", notes);
            });
        })
    });
    app.get(tenants.url("acme", "/notes"))
        .await
        .assert_ok()
        .assert_see("hello");
}
```

| You want to | Call |
|---|---|
| make a tenant's tables and rows | `tenants.sql("acme", "CREATE TABLE ...")` |
| request a tenant page | `app.get(tenants.url("acme", "/notes"))` |
| run code or a job as a tenant | `tenants.as_tenant(&app, "acme", async \|\| { ... }).await` |
| run a command as a tenant | register it in `TenantCommands`, then `app.command("tenant:run notes:show --tenant=acme")` |
| check a tenant holds only its own rows | `tenants.assert_only_rows("acme", "notes", "body", &["hello"])` |

What to know:
- **SQLite only.** It does not make MySQL, MariaDB or PostgreSQL tenants. Test SQL that only those engines accept against a server.
- **Your tenant migrations are not run.** Make the tables with `sql`, or run your own setup code inside `as_tenant`. Each tenant database already has the `sessions` table.
- **The application is new.** `tenants.app(..)` adds the tenancy provider itself, so give it your routes and services, not a second provider. It reads no `.env` file, and its base path is the temporary directory: set `APP_BASE_PATH` with `with_env` if your pages load views from your project.
- **Not for production.** A release build with the feature on does not compile, and the application is refused unless `APP_ENV` is `testing`.
- **Cleanup.** The files are removed when `TestTenants` is dropped, also after a panic. Declare it before the application, so the application is dropped first.

### Sign in to a tenant from the central site
Two cases, one mechanism. **Impersonation**: support staff act as a user of a tenant. **Handoff**: a person who is signed in on the central site continues, as themselves, on their tenant. Both are off until you add the provider and the routes.

1. Add the provider after `TenancyServiceProvider`, and run the central migrations (`migrate --database=<central connection>`). It makes one central table, `tenancy_sign_ins`.
   ```rust
   providers.add(TenancyServiceProvider::new().with_http(resolver, tenancy));
   providers.add(TenancySignInProvider::new()); // an impersonated session lasts one hour at most
   ```
2. Add the tenant's routes to the `web` group. The closure finds a user by id and runs on that tenant's own database.
   ```rust
   let sign_in = TenantSignIn::new(&central, |id: String| async move {
       let Ok(id) = id.parse::<u64>() else { return Ok(None) };
       User::query().find(id).await
   })
   .with_impersonation()
   .with_handoff();
   routing.web(move |route| sign_in.routes(route));
   ```
3. Write your rules and add the central routes. A rule you do not write answers "no".
   ```rust
   struct Rules;
   impl SignInPolicy for Rules {
       async fn may_impersonate(&self, request: &Request, _tenant: &Tenant, _user_id: &str)
           -> laravel::Result<Option<String>> {
           let staff = request.user::<User>().await?.filter(|user| user.is_support);
           Ok(staff.map(|user| format!("support:{}", user.id)))
       }
       async fn address(&self, tenant: &Tenant) -> laravel::Result<String> {
           Ok(format!("https://{}.example.com", tenant.id))
       }
   }

   routing.routes(move |route| {
       central_only(route, &central, |route| {
           let session = (CentralConnection, EncryptCookies::default(), StartSession);
           route.middleware(session).group(|route| {
               CentralSignIn::new(&central, Rules).with_impersonation().routes(route);
           });
       })
       .expect("a central domain is set");
   });
   ```
   `CentralConnection` runs these routes on the central database, so a `database` session works there (the central database needs its own `sessions` table).
4. Post a form with the fields `tenant`, `user` and, if you like, `redirect` to `/tenancy/issue/impersonation` on the central host. The browser is sent to
   ```
   https://acme.example.com/tenancy/impersonate#<token>
   ```
   and shows a page with a button. Pressing it signs the person in and opens `redirect` on that tenant.

**What is checked.** A token works once, for 60 seconds, for one tenant, one user and one purpose, and only while the tenant is active. Every refused token gets the same 403; the reason is in your log. You approve an id exactly as it is written: when your lookup finds user 9 for `09` or `+9`, the link is refused, so a rule that refuses user 9 cannot be passed with another spelling. The central routes give no link to a session that was made on a tenant. The sign-in starts a new session. `redirect` must be a path on the same tenant. The token stands behind a `#`, which a browser does not send to a server, so it is in no access log.

**End an impersonation.** The person posts to `/tenancy/leave`, signs out, or signs in as somebody else; or the time is over; or the central side ends it:
```rust
let sign_ins = laravel::resolve::<SignIns>().await?;
for running in sign_ins.live(&tenant_id).await? {
    sign_ins.end(&running.id, &tenant_id, "support:9").await?;
}
```
The central record is read on every request of an impersonated session, so an ended one stops at its next request with a 403.

**The record.** Each row of `tenancy_sign_ins` says who acted as whom, in which tenant, from when, until when at the latest, and who ended it. Used rows are never deleted by the crate. If somebody only closes the browser, no end is written: `session_ends_at` is then the end. The start and the end are also written to your log as `impersonation.started` and `impersonation.stopped`.

**In your pages.** `tenant_auth::current(&session)` gives the running impersonation, or `None`. Show a banner with it, and refuse what support must not do, such as changing the password.

**One user table for all tenants?** Sessions are always kept apart per tenant. But if your user type reads one central table, user 7 is the same person everywhere and could sign in on any tenant. Implement `TenantMember` for the user type and put `TenantMembersOnly::<User>::new()` on the tenant routes: a user who does not belong to the tenant loses the session and gets 403.

**Good to know**
- The central table uses the framework's query builder, for MySQL, MariaDB, PostgreSQL and SQLite. Tenants can be on any engine; nothing is written there but the session.
- The page needs JavaScript, to move the token from the address into the form.
- If your central pages send a `Content-Security-Policy` with `form-action 'self'`, allow the tenants' addresses there, or the browser stops the redirect.
- Links are for tenants found by host or path. With the header, query or origin resolver a browser cannot open them. With the path resolver, register the routes inside `route.prefix("{tenant}")`; all tenants then share one cookie, so signing in to one signs you out of the other.
- There is no request limit on the routes. The secret half of a token has about 285 bits, so it cannot be guessed; add the framework's `Throttle` if you want fewer tries in your log.

### Keep each tenant's cache apart (`CACHE_STORE=tenant`)
`cache::remember`, `cache::lock`, `laravel::rate_limit`, `Throttle`, `Auth::attempt(..).throttle(..)`, `Passwords`, unique jobs and debounced jobs all use the framework's default cache store. Make the crate's `tenant` store the default, and each of them keeps to the tenant of the running code:

```env
CACHE_STORE=tenant
TENANCY_PRO_CACHE_BACKEND=database
```

The other choices are `redis` (with the crate's feature `redis`) and `memory`. `TENANCY_PRO_CACHE_BACKEND` names the framework store whose settings are used. `database` keeps all entries on the central connection, so put `laravel::cache::tables!();` in your central migrations. `redis` uses the connections of your `redis` store. `memory` lasts as long as one process and is not shared between servers. Any other store is refused by name at start, also without strict mode.

```rust
cache::put("report", &report, 1.hours()).await?;          // this tenant's entry
cache::store("central")?.put("plans", &plans, 1.hours()).await?; // the central entry, named
cache::flush().await?;                                     // clears this tenant's entries only
```

**Outside a tenant the store refuses.** Central code has two ways:

- Name the store: `cache::store("central")`. For scheduled tasks: `schedule.use_cache("central")`.
- Framework code that cannot be given a store (`Throttle`, `Passwords`, sign-in throttling): put the `CentralCache` middleware in front of those central routes, or wrap the call in `cache::in_central_cache(..)`. Inside a tenant both change nothing: the tenant's own entries are used.

**Queue workers.** A worker reads its restart and pause signals, and the error count of jobs with `max_errors`, from the default store and outside every tenant. With `TENANCY_PRO_CACHE_WORKER_KEYS=true` those keys, and only those, go to the central entries. Without it `queue:restart` and `queue:pause` fail and `max_errors` is not enforced. Turn it on when you run workers.

Good to know:

- **Locks** stay in the tenant that took them. A guard that is refreshed or dropped after a tenant switch still releases its own tenant's lock, and so does the queue worker for a unique job. `is_locked`, `is_owned` and `force_release` do not tell the store who the owner is, so they look in the current tenant. Do not choose the same owner text for two tenants with `restore_lock`: while one holds the lock, the other is told that it is busy.
- **One store call uses one tenant.** `remember` makes several calls. If you move such a future out of its tenant, wrap it with `tenancy::hold().run(..)`.
- **`cache::flexible`** refreshes in the background. The tenant is kept there, `in_central_cache` is not: central code uses `cache::store("central")?.flexible(..)`.
- **Clearing** makes entries unreadable at once. They are removed when their own time ends. Held locks stay held. No entry is kept longer than 400 days.
- **A tenant created again** with the id of a dropped one starts with an empty cache and no held locks. With `memory`, restart the other processes first (see [an id used again](#create-show-and-drop-a-tenant)).
- **The framework's own stores are still shared.** `cache::store("redis")` or `cache::store("database")` in tenant code skips this isolation, and `flush` on them empties everything.
- On MariaDB the central connection must use `mariadb://`. With `mysql://` the framework writes MySQL 8 statements that MariaDB refuses.
- With `database`, a cache call inside an open central transaction may need a second central connection.
- If your application replaces the whole `cache` configuration section, call `laravel_rust_tenancy_pro::cache::configure(config, env)` in `with_config`. Otherwise the start fails with "default cache store `tenant` isn't defined".

### Run tenant jobs on a queue worker
Give each tenant job the `TenantJob` middleware and more than one try:

```rust
#[job(tries = 5)]
impl SendInvoice {
    fn middleware(&self) -> impl IntoMiddleware { TenantJob }
    async fn handle(self) -> laravel::Result<()> { /* runs on the tenant's connection */ Ok(()) }
}
```

> **A job's `failed` hook runs outside the tenant connection.** The worker does not wrap `failed` (`src/queue/worker.rs:15`), so it uses the default connection. Do not read or write tenant data in `failed`.

`TenantJob` refuses a job with a missing, invalid or mismatched tenant, and an unknown or inactive tenant, as `JobPolicy` says; those never run and are not retried. Two failures are temporary and are retried:

- **All tenant connection slots are in use.** The worker first waits in place for up to 2 seconds, polling with growing, random pauses, so a short burst costs no try. If the slots are still full, the job is released.
- **The tenant lookup failed** (`JobRefusal::LookupFailed`, for example the central database is down for a moment). The job is released. It never runs without its tenant.

A release waits 2.5 to 5 seconds after the first attempt, then doubles each attempt, up to 30 to 60 seconds. The wait is random within each range, so released jobs do not all come back at once. Each release is logged at warn (`tenancy_pro::queue`).

The framework counts every release as an attempt, and its default is **one try**. With one try, a released job fails as soon as it comes back ("attempted more than its 1 `tries` allow"). Give tenant jobs `tries = 5` or more, or a `retry_for` window. The middleware cannot read a job's `tries`, so it cannot check this for you. On the `sync` connection, which drops released jobs, both failures fail the job at once.

Tested with the framework's real `queue:work` on an in-memory queue driver (`src/queue/worker/retry_tests.rs`); not run against a live database or Redis queue.

### Run a workflow for a tenant

The framework's [workflows](https://github.com/laravel/rust-framework/blob/0.x/docs/workflows.md) work for tenants. The provider makes the workflow store tenant-aware: tokens and unique keys are kept per tenant, and inside a tenant `find`, `cancel`, `runs` and `resume` reach that tenant's runs only. Start a run inside the tenant, and run each step's work with `workflows::in_tenant`:

```rust,ignore
use laravel::queue::Queueable;
use laravel::time::ToSpan as _;
use laravel::workflow::{Run, workflow};
use laravel_rust_tenancy_pro::workflows;

#[derive(Queueable)]
pub struct ApproveExpense {
    pub expense_id: i64,
}

#[workflow(name = "expenses.approve")]
impl ApproveExpense {
    async fn handle(self, run: &Run) -> laravel::Result<()> {
        run.step("ask", workflows::in_tenant(|_| async move {
            // On the tenant's database.
            let link = workflows::resume_url("decision", true, 3.days(), Vec::new())?;
            mail_the_manager(self.expense_id, link).await
        }))
        .await?;
        let approved: bool = run.wait_for("decision").await?;
        Ok(())
    }
}

// In a tenant request:
ApproveExpense { expense_id: 42 }.start().await?;
```

You need:

- the workflow tables in the **central** database (a central migration with `laravel::workflow::tables!();`) and `DB_WORKFLOW_CONNECTION` set to the central connection. A `database` store without it is refused;
- `DB_QUEUE_CONNECTION` set to the central connection, and a queue worker;
- a registered `TenantJobRuntime`, as for tenant jobs.

Code outside a step (`handle` itself, `failed`, event listeners) has no tenant connection, so a query there fails. A run of a suspended or inactive tenant is not advanced; it goes on after the tenant is active again. A run of a tenant that no longer exists is cancelled. Steps refuse a PostgreSQL tenant.

**Links.** Mount `workflows::routes(route)` in routes that identify the tenant and have no CSRF check, such as `api` routes. `resume_url` carries a value; `webhook_url` takes the JSON body of a `POST`. Every link is signed, names its tenant and step, and expires; on another tenant it answers 403. It answers 202 when a run took the value and 404 when no run holds the token. For `wait_for` the first value wins; an inbox reads every value, so its links repeat. Anyone with the link can use it, and a mail scanner that opens it counts as a click. A link built in a worker is on `APP_URL`: for subdomain tenants build it in a request on the tenant's host, or mount the route in a domain group such as `{tenant}.example.com` and pass `("tenant", id)` as a parameter.

Resume links made with the framework's own `workflow::resume_url` resume only central runs.

## Configuration
All settings are environment variables. Each one has a default, so you only set what you need.

| Setting | What it does | Default | Example |
|---|---|---|---|
| `TENANCY_PRO_ENABLED` | Turns tenancy on. When off, every route in the `web` and `api` groups answers 404, central ones included. Routes registered with `Routing::routes` still answer | `true` | `false` |
| `TENANCY_PRO_STRICT_MODE` | A request with no tenant is refused. The central DB is never used silently | `true` | `true` |
| `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` | Lets tenant-less requests use the central DB. Refused while strict mode is on | `false` | `false` |
| `TENANCY_PRO_RESOLVER` | Resolver strategy: `domain`, `subdomain`, `path`, `header`, `query` or `origin`. An unknown name stops boot | `domain` | `domain` |
| `TENANCY_PRO_BASE_DOMAINS` | Base domains of the `subdomain` strategy, separated by commas. That strategy does not start without one | empty | `example.com` |
| `TENANCY_PRO_RESERVED_NAMES` | Names that never become a tenant under `subdomain` or `path`, added to the default list | empty | `billing,docs` |
| `TENANCY_PRO_RESERVED_NAMES_REPLACE` | Makes the list above replace the default list. With an empty list, nothing is reserved | `false` | `true` |
| `TENANCY_PRO_POOL_MAX_CONNECTIONS` | Connections one tenant may open. At least 1 | `3` | `3` |
| `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` | Connections all tenants may open together. Not less than the per-tenant value | `300` | `300` |
| `TENANCY_PRO_MAX_ACTIVE_POOLS` | Tenant pools open at once. The idle pool used least recently closes first. At least 1 | `100` | `100` |
| `TENANCY_PRO_POOL_IDLE_TIMEOUT` | Seconds an unused tenant pool stays open | `300` | `300` |
| `TENANCY_PRO_POOL_ACQUIRE_TIMEOUT` | Seconds the database driver waits for a free connection in one tenant's pool, then the query fails. A full connection budget gets a 503 at once | `10` | `10` |
| `TENANCY_PRO_CACHE_BACKEND` | What the cache stores `tenant` and `central` keep entries in: `memory`, `database` or `redis`. Needed with `CACHE_STORE=tenant` | unset | `database` |
| `TENANCY_PRO_CACHE_WORKER_KEYS` | `true` lets queue workers use the central entries for restart, pause and `max_errors` | `false` | `true` |
| `TENANCY_PRO_TENANT_CACHE_STORES` | More cache stores that your code gives to a `TenantCache`, separated by commas. They are cleared for an id that is used again. The default store and that of `TENANCY_PRO_CACHE_BACKEND` always are | empty | `redis,reports` |
| `TENANCY_PRO_CACHE_TTL` | Seconds a found tenant stays in the cache | `300` | `300` |
| `TENANCY_PRO_NEGATIVE_CACHE_TTL` | Seconds an unknown host is remembered | `60` | `60` |
| `TENANCY_PRO_CACHE_MAX_ENTRIES` | Tenants the cache may hold. At least 1 | `10000` | `10000` |
| `TENANCY_PRO_DATABASE_IDENTITY` | A tenant uses only a database that is marked as its own. Run `tenant:mark --all --apply` first if you have tenants | `false` | `true` |

Notes:
- `TENANCY_PRO_RESOLVER` is a field of `TenancyConfig`; your application passes `resolver_kind()` to `resolver::build`. To apply the base domains and reserved names, and always for `subdomain`, call `resolver::build_with(kind, header, proxies, &config.resolver_options()?)`.
- `TENANCY_PRO_BACKUP_DIR`, `TENANCY_PRO_MYSQLDUMP`, `TENANCY_PRO_MYSQL`, `TENANCY_PRO_PG_DUMP`, `TENANCY_PRO_PG_RESTORE`, `TENANCY_PRO_BACKUP_ROUTINES` (`true` or `false`, default `false`) and `TENANCY_PRO_BACKUP_TIMEOUT` (seconds, default `1800`) are read by the backup commands, not by `TenancyConfig`, so boot does not validate them.
- The PHP package uses other names for some of these settings. See [FEATURE_PARITY.md](FEATURE_PARITY.md).

### Tenants by subdomain or path
The `subdomain` strategy takes the tenant id from one label below a base domain. With `TENANCY_PRO_BASE_DOMAINS=example.com`, `acme.example.com` is tenant `acme`, and no domain row is needed.

- A port, one trailing dot and capital letters are accepted: `ACME.example.com.:8443` is `acme`.
- These get a 404: the base domain itself, a host outside every base (such as `evil-example.com` or `example.com.evil.com`), two labels (`a.b.example.com`) and an IP address.
- Some valid tenant ids cannot be a subdomain: one with `_`, one of 64 characters and one that ends in `-`.
- With several base domains, `acme.example.com` and `acme.example.org` are the same tenant `acme`.
- Set `ResolverOptions::central_domains` to your central domains. The first label of one that sits directly under a base domain, such as `central` in `central.example.com`, is then reserved.

The `path` strategy takes the first path segment: `/acme/orders` is tenant `acme`. The path is read as sent:

- Only one leading slash is skipped, so `//acme` gets a 404.
- Encoded characters are not decoded, so `/%61cme` gets a 404.
- Dot segments are not resolved. `/./acme` gets a 404 and `/acme/../globex` is `acme`.
- Routes in the `api` group start with `/api`, so their first segment is `api`, a reserved name, and they all get a 404. Use another strategy for them, or register tenant API routes without that prefix.

Both strategies refuse reserved names in any letter case, even when a tenant with that id exists. The default list is `admin`, `api`, `app`, `assets`, `auth`, `autodiscover`, `cdn`, `ftp`, `login`, `mail`, `mta-sts`, `ns1`, `ns2`, `smtp`, `static`, `status`, `tenancy-pro`, `webmail`, `wpad` and `www`. The other strategies do not use it, and creating a tenant with such an id is not refused. If you already use `path` and have a tenant with one of these ids, set your own list with `TENANCY_PRO_RESERVED_NAMES` and `TENANCY_PRO_RESERVED_NAMES_REPLACE=true`. These settings apply only to a resolver built with `resolver::build_with` and `config.resolver_options()`. `tenancy-pro` is the Admin Console's address, so the `path` strategy refuses it whatever your list says.

A refused request gets the same 404 as an unknown tenant. It never reaches the central database. Keep your own central pages on routes without the tenancy middleware.

Resolution happens before any database is opened, so it works the same for SQLite, MySQL, MariaDB and PostgreSQL tenants. A tenant found by id is read from the central database on every request; only domain lookups are cached.

## Troubleshooting
| You see | Why | Fix |
|---|---|---|
| `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true is refused while TENANCY_PRO_STRICT_MODE=true` | Both settings are on. Strict mode forbids the fallback | Remove `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` or set it to `false` |
| `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS must be at least TENANCY_PRO_POOL_MAX_CONNECTIONS` | The total is smaller than one tenant's limit | Raise the total or lower the per-tenant value |
| ``unknown TENANCY_PRO_RESOLVER `...` `` | The resolver name is not one of the six | Use `domain`, `subdomain`, `path`, `header`, `query` or `origin` |
| `TENANCY_PRO_RESOLVER=subdomain needs TENANCY_PRO_BASE_DOMAINS` | The `subdomain` strategy has no base domain | Set the base domain, for example `TENANCY_PRO_BASE_DOMAINS=example.com` |
| `no tenant owns the domain ...` | No tenant has this domain in the central DB | Check the spelling. Add the domain to the tenant first |
| `invalid domain: ...` | The host has a port in the wrong place, a path, a wildcard, an IP address or another invalid part | Give only the host name, for example `shop.example.com` |
| `tenant connections are busy; retry later` (HTTP 503) | All tenant connection slots are in use | Wait and retry. Raise `TENANCY_PRO_MAX_ACTIVE_POOLS` or the connection limits if this is common |
| A tenant job fails with "attempted more than its 1 `tries` allow" | The job was released (busy connection slots or a failed tenant lookup), and the framework counts the release as a try. The default is one try | Give the job `#[job(tries = 5)]` or more, or a `retry_for` (see "Run tenant jobs on a queue worker") |
| `Service Unavailable` (HTTP 503, `Retry-After`, `Cache-Control: no-store`) | The central database or tenant loader failed while looking up the tenant. The request is refused, not sent to the central database | Check the central database. Clients and CDNs retry; the response is never cached |
| `no tenant for this request` or HTTP 404 | The request did not match an active tenant | Check the host name and that the tenant is `Active` |
| `tenant database settings are invalid` (HTTP 500) | The tenant's database host or port cannot be used | Check the tenant's database host and port settings |
| `the shared database is not safe: ...` in the log (HTTP 500) | The shared login could read rows without a tenant. The text names each table or right | Do what each line says, see "Keep many tenants in one database" |
| `shared-database mode needs PostgreSQL; ...` | The shared connection is on another engine | Use PostgreSQL, or give each tenant its own database |
| The `tenant:migrate` command fails with a container error | No database backend is registered in your application | Register a `TenancyBackend` in your application (see `src/commands.rs`) |

## FAQ
**Does a request for an unknown domain ever reach the main database?**
No, in strict mode, which is the default. The request gets a 404. The central fallback exists only as a setting that strict mode refuses.

**Can two tenants see each other's data?**
Each tenant's queries run on its own connection, and the application's default database is not changed. The live MySQL test that checks this is marked `#[ignore]` and needs a running server, so it is not part of the normal test run.

**Do I need MySQL to try the crate?**
You need MySQL for the database features. The `laravel` feature alone builds the framework parts without the MySQL driver. Without the `laravel` feature, only the core types are available.

**Why is a tenant's password never shown in logs?**
Passwords are stored in a `Secret` value. It prints `[redacted]` in both debug and normal output, and it cannot be turned into JSON.

**Why does a disabled module keep its tables?**
Dropping a module's tables would delete data. Disabling a module hides its routes and stops its future migrations. The tables stay (decision D-003 in [ARCHITECTURE.md](ARCHITECTURE.md) and the decision log).

**Can I use tenant custom domains?**
Yes, with the `domain` resolver. The framework answers 400 to a host it does not trust, so you must tell it to trust tenant domains first. See [Tenant domains and trusted hosts](INSTALLATION.md#tenant-domains-and-trusted-hosts).

## Glossary
- **Tenant**: one customer of your application. It has its own database and its own domain.
- **Central database**: the shared database. It holds the list of tenants, their domains and their modules. Tenant data never lives there.
- **Domain**: the host name a tenant uses, such as `shop.example.com`. The crate lowercases it and removes the port.
- **Module**: a group of features, such as a sales module. A tenant enables the modules it needs.
- **Migration**: a script that changes a database's tables. Tenants run only the migrations of their own modules.
- **Seeder**: a script that adds starting data. Seeders run only when needed, and the central and tenant seeders are kept apart.
- **Strict mode**: the setting that refuses requests with no tenant. It is on by default.
- **Pool**: a set of open database connections kept for one tenant.
- **Secret**: a value, such as a password, that the code hides when it prints.

More detail: [Architecture](ARCHITECTURE.md) · [How it works](LOGIC.md) · [Files](STRUCTURE.md) · [Decisions](DECISIONS/README.md)
