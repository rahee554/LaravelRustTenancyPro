# laravel-rust-tenancy-pro: user guide

laravel-rust-tenancy-pro lets one Laravel Rust application serve many customers (tenants). Each tenant gets its own database, so one customer's data never mixes with another's. It also lets each tenant use only the ERP modules it has bought. This guide was checked against the code on 2026-12-21. Anything marked "not run" has code and tests but no recorded real run. With the `mysql` feature the crate ships `MysqlBackend` and `MysqlTenantAdmin` (`src/mysql/`); without it, and for the other ports (`TenantConnections`, `TenantLoader`, `TenantJobRuntime`), your application supplies the implementation. No live MySQL or PostgreSQL run is recorded. Full scope map: [ROADMAP.md](ROADMAP.md).

**Contents:** [What you can do](#what-you-can-do) · [Install](#install) · [First steps](#first-steps) · [Everyday tasks](#everyday-tasks) · [Configuration](#configuration) · [Troubleshooting](#troubleshooting) · [FAQ](#faq) · [Glossary](#glossary)

## What you can do
| Feature | What it gives you | Status |
|---|---|---|
| Tenant database per customer | Each tenant's data lives in its own database, reached through a `tenant:<id>` connection | ready as code with unit tests; not yet run against a live MySQL |
| Safe refusal | A request with no known tenant gets a 404. It never reaches the central database by accident | ready. `TenancyServiceProvider::new()` alone answers `web` and `api` with 404; `with_http(resolver, tenancy)` serves tenant requests |
| Strict configuration check | The application will not start with a bad tenancy setting | ready |
| Per-tenant module list | A tenant sees only the modules it has enabled | ready (catalog, visibility, migration selection) |
| Migrate one tenant | `tenant:migrate` | command ready; needs your application's `TenancyBackend` |
| Check pending work | `tenancy:check`, `tenant:migrate-status` | commands ready; same backend |
| Create, list, show, drop tenants | `tenant:create`, `tenant:list`, `tenant:show`, `tenant:drop` | commands ready; need your application's `TenantAdmin` |
| Activate and suspend tenants | `tenant:activate`, `tenant:suspend` | commands ready with unit tests; not run; need a central connection |
| Database servers | `tenancy:server-list`, `tenancy:server-show`, `tenancy:server-status` (read only) | commands ready with unit tests; not run; need a `ServerDirectory` (`MysqlTenantAdmin` implements it) |
| Schedule a deletion | `tenant:schedule-drop`, `tenant:purge-due` | commands ready with unit tests; not run |
| PostgreSQL tenant connections | `postgres` feature, TLS required by default | feature builds; not run against a live PostgreSQL |
| PostgreSQL role per tenant | `PostgresDatabaseManager::create_tenant_role`: a login role with data access in its own database, checked after the grants and refused (fail closed) if it can still create objects or temporary tables (opt in, ADR-0010). It keeps `PUBLIC`'s `CONNECT` on the central database unless you revoke it there: `REVOKE CONNECT, TEMPORARY ON DATABASE "<central>" FROM PUBLIC` (then grant `CONNECT` to the app role) or a `pg_hba.conf` reject line. On PostgreSQL 14 and older also run `REVOKE CREATE ON SCHEMA public FROM PUBLIC` in `postgres`, `template1` (reachable too; its objects are copied into later databases) and the central database, or a tenant role can hijack names there (CVE-2018-1058 style). `PUBLIC` also keeps `EXECUTE` on functions in the tenant database; optionally `REVOKE EXECUTE ... FROM PUBLIC` plus default privileges (ADR-0010, Limits) | unit tested; live canary passed on PostgreSQL 16 (13 and 14 not run) |
| Back up and restore a tenant | `tenant:backup`, `tenant:restore` (`mysqldump` and `mysql`) | commands ready; need `TENANCY_PRO_BACKUP_DIR` and a `TenantConnections` |
| Look up a tenant by domain | Domain, path, header, query or origin resolver and a cached registry | ready; the loader that reads the central database is yours |
| Tenant cache, sessions, queues, files, broadcast channels | Kept separate per tenant | ready as code (`TenantCache`, session guard, `TenantJob`, `TenantDisk`, channel names); live Redis and MySQL tests are not run |
| Tenant mail | Tenant sender and settings | partly ready: settings and helpers only. The framework has no per-tenant mailer |
| Per-tenant homepage | A tenant-branded page from the tenant's own profile file | ready |
| Suspend or block a tenant | Stop a tenant from being served | `tenant:suspend` and `tenant:activate` (see above); only `active` is served |
| Per-tenant database user | A tenant connects as its own MySQL user limited to its database (opt in, ADR-0005) | built; the access-denied canary passed on MySQL 8.4 once, its live part is `#[ignore]`d |
| SQLite tenants | Each tenant routes to its own file (feature `sqlite`, ADR-0009) | ready; run once by `examples/basic` |
| Impersonation and login handoff | A one-time token signs a central user in to a tenant. Issuing needs an `AdminAuthorization` (or `HandoffAuthorization`), built only by calling your central-admin policy; redeeming returns the user only after `finalize_redeem` wrote the start audit record, and fails closed if the write fails. Your application supplies the policy and the audit sink, marks the token used and signs in | decisions unit tested; handoff is experimental and has had no independent review |
| Tenant domains with custom names | Let a tenant use its own domain | not fully: the framework host check can reject them (see the host trust note in [ARCHITECTURE.md](ARCHITECTURE.md)) |

## Install
**You need:**
- Rust 1.99 or later. Check with `rustc --version`. It should show `rustc 1.99` or a newer version.
- Cargo, which comes with Rust. Check with `cargo --version`.
- A MySQL server, for the database features (the `mysql` feature). The crate does not yet state a tested server version, and its tests have not been run against one.
- `mysqldump` and `mysql` on the machine that runs `tenant:backup` and `tenant:restore` (only for those two commands).
- A Laravel Rust 0.4.0 application (the crate depends on `laravel-rust` 0.4.0).

1. Add the crate to your application's `Cargo.toml`. This crate is not published to crates.io by this project yet, so use the path to your local copy:
   ```toml
   [dependencies]
   laravel-rust-tenancy-pro = { path = "../laravel-rust-tenancy-pro", features = ["mysql"] }
   ```
   Use `features = ["laravel"]` instead if you do not need MySQL. The `redis` feature only lets the tests build the framework Redis cache store.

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

   Tenant databases are MySQL unless you choose otherwise. For SQLite files (feature `sqlite`, ADR-0009) build the layer with `TenantConnection::from_config(&config)?.with_sqlite_directory(SqliteDirectory::new(dir)?)`. Every path that opens a tenant database must use the same engine: `with_http` registers `tenancy.engine()` in the container for `tenant:seed`, and the queue worker needs `TenantJobRuntime::new(loader, tenancy.pools().clone(), tenancy.settings()).with_engine(tenancy.engine().clone())`. Without `with_http`, register the engine yourself (`app.instance(TenantEngine::MySql)` or your SQLite engine); `tenant:seed` and the queue worker refuse to run without one. A `TenantJobRuntime` built without `with_engine` takes the engine registered in the container, and fails each job when there is none: it never assumes MySQL. A runtime engine that differs from the container's, and a job or request whose engine (or SQLite directory) differs from the pool already open for its tenant, are refused (`PoolError::EngineMismatch`), never served on the other engine. `tenant:seed` runs on a private `seed:tenant:<id>` connection, so seeders must use `SeedTarget::connection()`.

   **Warning: `MysqlBackend` tenant migrations ignore `TenantEngine`.** `tenant:migrate` and `tenant:migrate-status` through `MysqlBackend` build the tenant's connection from its row as MySQL (`src/mysql/targets.rs:81-84`), even when the HTTP layer serves SQLite files. Do not run them for SQLite tenants; migrate the tenant files with your own code (ADR-0009, "Re-review fixes").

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

### Seed a module when you enable it

Enabling a module (`ModuleAssignments::enable`) only records it. It does not run the module's seeders. Pass the keys it returns to `seeding::on_modules_enabled` with the seed ledger, the module seeders and the tenant's seed target. A module's seed data is missing until you do.

### Check your tenancy settings before you deploy
1. Set the `TENANCY_PRO_*` variables you need (see [Configuration](#configuration)).
2. Start the application. A bad value stops the start with a message such as `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true is refused while TENANCY_PRO_STRICT_MODE=true`.
3. Fix each listed problem and start again.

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

Your application must register a `TenancyBackend` for these commands (see the module docs in `src/commands.rs`). With the `mysql` feature, `MysqlBackend` is one; the other implementation in the crate is the test double `src/fake_backend.rs`. Without a registered backend, the command fails with the container's error and writes nothing. Not run against a live database.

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
These commands need a `TenantAdmin` registered with `Registrar::instance_as::<dyn TenantAdmin>` (see `src/commands/tenant_admin.rs`); with the `mysql` feature `MysqlTenantAdmin` is one. Not run against a live database.

```
tenant:create acme --domain=acme.example.com --database=tenant_acme --username=acme_app --password-file=./acme.pw
tenant:list
tenant:show acme
tenant:drop acme --confirm=acme
```
`tenant:create` makes the tenant `inactive`. `tenant:drop` refuses an active tenant and needs `--confirm=<tenant id>`. `--username` and `--password-file` are optional and go together: with `--username` the password file is required (it opts in to a per-tenant database user, ADR-0005). The password is read from a file so it never appears in the shell history or argv.

`tenant:suspend acme` stops a tenant from being served. `tenant:activate acme` serves it again. Both take `--connection` for the central database connection. Both refuse an unknown tenant and the central database row. Not run against a live database. `tenant:activate` also refuses a tenant whose `tenant:create` has not finished. Setting the status a tenant already has changes nothing. Running servers see the change when their tenant cache entry expires, or at once when the application calls `registry().invalidate_tenant`.

### Put a tenant, every tenant or the central app in maintenance
Maintenance answers requests with a 503 and your message, without changing the tenant's status. Pick one scope: a tenant id, `--all` (every tenant) or `--central` (your landlord application).

```
tenant:maintenance on acme --confirm=acme --message="Back at 14:00" --retry-after=600
tenant:maintenance on --all --confirm=all
tenant:maintenance on --central --confirm=central
tenant:maintenance off acme          # or --all, or --central
tenant:maintenance status
```

- `on` needs `--confirm` with the exact tenant id, `all` or `central`; anything else is refused before anything is read or written. A tenant must exist. Running `on` again with a new `--message` or `--retry-after` updates the entry and keeps its start time; the same values change nothing.
- `off` needs no confirmation. `status` lists every entry. All three take `--connection` for the central database connection, and need a `TenantAdmin` registered, like `tenant:drop`.
- The message is at most 500 characters, not blank, with no control characters. Without one, the 503 says `Service Unavailable: down for maintenance`. `--retry-after` is 1 to 604800 seconds (default 60).
- A tenant entry sends `TenantMaintenanceStarted` when it starts or its message changes, and `TenantMaintenanceEnded` when it ends. `--all` and `--central` send no event.

Entries live in the central `tenancy_maintenance` table, which the central `create_tenants_table` migration creates. To enforce them, build one cache and give it to the tenant middleware and, if you want, to your central routes:

```rust
let maintenance = MaintenanceCache::with_default_ttl(Arc::new(SqlMaintenanceStore::new("mysql")));
let resolution = InitializeTenancy::from_config(resolver, backend, loader, "X-Tenant", &config)
    .with_maintenance(maintenance.clone());
// Central routes you want closed during central maintenance:
route.get("/dashboard", dashboard).middleware(CentralMaintenance::new(maintenance.clone()));
// Or ask directly: maintenance.is_central_in_maintenance().await
```

A tenant in maintenance gets the 503 (`Cache-Control: no-store`, `Retry-After`, your message) before its database pool is touched. An unknown or suspended tenant still gets the normal 404. A tenant's own entry wins over the `--all` one. If the table cannot be read, tenant requests get the usual "Service Unavailable" 503 and `is_central_in_maintenance` returns `true`: it fails closed.

Each process caches the table for 30 seconds (`DEFAULT_MAINTENANCE_TTL`; pick another with `MaintenanceCache::new`). The command runs in its own process, so servers start and stop maintenance up to 30 seconds late, unless your application calls `maintenance.invalidate()`. Tested in-process and on a SQLite central table; not run against a live MySQL database.

### See the database servers
```
tenancy:server-list
tenancy:server-show <host[:port]>
tenancy:server-status
```
All three only read. They need a `ServerDirectory` registered by the application (`MysqlTenantAdmin` implements it). An unknown server is refused. Not run.

### Back up and restore a tenant
Set `TENANCY_PRO_BACKUP_DIR` (required). `TENANCY_PRO_MYSQLDUMP` and `TENANCY_PRO_MYSQL` override the tool paths. Your application registers a `TenantConnections` implementation. The login password goes to the tools in a private option file (`--defaults-file`), not in the environment or the command line.

```
tenant:backup acme
tenant:suspend acme
# wait for TENANCY_PRO_CACHE_TTL (default 300 seconds)
tenant:restore acme <dump file name> --confirm=acme
tenant:activate acme
```
`tenant:restore` refuses a dump that names another database, or that it cannot fully read. `--force` skips only the database-name check. The live tests (`tests/backup_live.rs`, `tests/ops_backup.rs`) are `#[ignore]`d: see `docs/TESTING.md`.

`tenant:restore` also needs a registered `TenantAdmin` (it reads the tenant record and its status; without one the command fails and touches nothing) and guards the tenant it overwrites:
- `--confirm=<id>` must repeat the tenant id exactly. It is checked before any file or database access.
- The tenant record must exist, must not name the central database, and must name the same database as the tenant's connection. A failed lookup refuses the restore.
- An active tenant is refused unless you pass `--live`. Suspend it first and wait for `TENANCY_PRO_CACHE_TTL`: running servers keep serving a tenant from their cache until the entry expires (or the application calls `registry().invalidate_tenant`), so without the wait requests can still reach the database while it is replaced.
- Before the dump is loaded, the command writes a backup of the current data, `<id>-<time>.sql`, in the backup directory (routines as `TENANCY_PRO_BACKUP_ROUTINES` says, not `--allow-routines`). It runs only after the dump was checked and accepted, and never overwrites a file. If the backup fails, nothing is restored. `--no-backup` skips it and is refused together with `--live`.
- The status is read again after the backup; a tenant that became active meanwhile is refused unless `--live` was given.

Stored routines, triggers and events are off by default. `tenant:backup` writes them only when `TENANCY_PRO_BACKUP_ROUTINES=true` (otherwise it passes `--skip-routines --skip-triggers --skip-events`), and `tenant:restore` accepts a dump that has them only with `--allow-routines`. `--force` does not turn this on. Their bodies run later with the tenant's rights and the restore check reads them against a deny list only, so opt in only for dumps you trust. A `$` outside a string, comment or backtick name is refused, because newer `mysql` clients read it as the start of a dollar-quoted string.

Restore only accepts files as `mysqldump` wrote them. The check refuses, with a reason, what `mysqldump` does not write and the `mysql` client could read differently: a `/* */` or `#` comment, a `--` comment that is not on its own line, a line break inside a string (these three are allowed inside a routine), `--` without a space after it, a letter outside ASCII that is not in quotes, backticks or a comment (also inside a routine), and `DELIMITER` anywhere but on its own line after a statement. So do not edit a dump by hand. A view, routine or trigger that was made over a connection that does not use utf8 (`latin1`, `cp850`) makes `mysqldump` write that character set, which restore refuses: recreate it over a `utf8mb4` connection before you rely on its backup. A dump written on Windows with routines in it (CRLF line ends) can only be restored on Windows. A dump that starts with MariaDB's `/*M!999999\- enable the sandbox mode */` line is refused; its `mysqldump` also has no `--set-gtid-purged` option, so use the Oracle MySQL client tools for both commands.

### Delete a tenant after a grace period
```
tenant:suspend acme
tenant:schedule-drop acme --confirm=acme --days=30
tenant:purge-due             # dry run: lists what is due
tenant:purge-due --execute   # backs each due tenant up, then drops it
```
With the MySQL backend the schedule is in the central table `tenant_deletions`, which the package's own migration creates; run your central migrations once after the upgrade. `tenant:schedule-drop acme --cancel` removes a schedule, and so does dropping the tenant: a new tenant with the same id starts without one. Activating a tenant removes its schedule too, and a schedule cancelled or moved while a purge is running still counts. A failed backup means that tenant is not dropped and stays scheduled; if an earlier drop failed half way, finish it with `tenant:drop acme --confirm=acme`. The backup holds routines, triggers and events only with `TENANCY_PRO_BACKUP_ROUTINES=true`. Run `tenant:purge-due --execute` from your scheduler, for example once a day.

### Run tenant jobs on a queue worker
Give each tenant job the `TenantJob` middleware and more than one try:

```rust
#[job(tries = 5)]
impl SendInvoice {
    fn middleware(&self) -> impl IntoMiddleware { TenantJob }
    async fn handle(self) -> laravel::Result<()> { /* runs on the tenant's connection */ Ok(()) }
}
```

`TenantJob` refuses a job with a missing, invalid or mismatched tenant, and an unknown or inactive tenant, as `JobPolicy` says; those never run and are not retried. Two failures are temporary and are retried:

- **All tenant connection slots are in use.** The worker first waits in place for up to 2 seconds, polling with growing, random pauses, so a short burst costs no try. If the slots are still full, the job is released.
- **The tenant lookup failed** (`JobRefusal::LookupFailed`, for example the central database is down for a moment). The job is released. It never runs without its tenant.

A release waits 2.5 to 5 seconds after the first attempt, then doubles each attempt, up to 30 to 60 seconds. The wait is random within each range, so released jobs do not all come back at once. Each release is logged at warn (`tenancy_pro::queue`).

The framework counts every release as an attempt, and its default is **one try**. With one try, a released job fails as soon as it comes back ("attempted more than its 1 `tries` allow"). Give tenant jobs `tries = 5` or more, or a `retry_for` window. The middleware cannot read a job's `tries`, so it cannot check this for you. On the `sync` connection, which drops released jobs, both failures fail the job at once.

Tested with the framework's real `queue:work` on an in-memory queue driver (`src/queue/worker/retry_tests.rs`); not run against a live database or Redis queue.

## Configuration
All settings are environment variables. Each one has a default, so you only set what you need.

| Setting | What it does | Default | Example |
|---|---|---|---|
| `TENANCY_PRO_ENABLED` | Turns tenancy on. When off, every request through the tenancy middleware is refused with 404 before any lookup | `true` | `false` |
| `TENANCY_PRO_STRICT_MODE` | A request with no tenant is refused. The central DB is never used silently | `true` | `true` |
| `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` | Lets tenant-less requests use the central DB. Refused while strict mode is on | `false` | `false` |
| `TENANCY_PRO_RESOLVER` | Resolver strategy: `domain`, `path`, `header`, `query` or `origin`. An unknown name stops boot | `domain` | `domain` |
| `TENANCY_PRO_POOL_MAX_CONNECTIONS` | Connections one tenant may open. At least 1 | `3` | `3` |
| `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` | Connections all tenants may open together. Not less than the per-tenant value | `300` | `300` |
| `TENANCY_PRO_MAX_ACTIVE_POOLS` | Tenant pools open at once. The idle pool used least recently closes first. At least 1 | `100` | `100` |
| `TENANCY_PRO_POOL_IDLE_TIMEOUT` | Seconds an unused tenant pool stays open | `300` | `300` |
| `TENANCY_PRO_POOL_ACQUIRE_TIMEOUT` | Seconds a request waits for a connection | `10` | `10` |
| `TENANCY_PRO_CACHE_TTL` | Seconds a found tenant stays in the cache | `300` | `300` |
| `TENANCY_PRO_NEGATIVE_CACHE_TTL` | Seconds an unknown host is remembered | `60` | `60` |
| `TENANCY_PRO_CACHE_MAX_ENTRIES` | Tenants the cache may hold. At least 1 | `10000` | `10000` |

Notes:
- `TENANCY_PRO_RESOLVER` is a field of `TenancyConfig`; your application passes `resolver_kind()` to `resolver::build`.
- `TENANCY_PRO_BACKUP_DIR`, `TENANCY_PRO_MYSQLDUMP`, `TENANCY_PRO_MYSQL` and `TENANCY_PRO_BACKUP_ROUTINES` (`true` or `false`, default `false`) are read by the backup commands, not by `TenancyConfig`, so boot does not validate them.
- The PHP package uses other names for some of these settings. See [FEATURE_PARITY.md](FEATURE_PARITY.md).

## Troubleshooting
| You see | Why | Fix |
|---|---|---|
| `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true is refused while TENANCY_PRO_STRICT_MODE=true` | Both settings are on. Strict mode forbids the fallback | Remove `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` or set it to `false` |
| `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS must be at least TENANCY_PRO_POOL_MAX_CONNECTIONS` | The total is smaller than one tenant's limit | Raise the total or lower the per-tenant value |
| ``unknown TENANCY_PRO_RESOLVER `...` `` | The resolver name is not one of the five | Use `domain`, `path`, `header`, `query` or `origin` |
| `no tenant owns the domain ...` | No tenant has this domain in the central DB | Check the spelling. Add the domain to the tenant first |
| `invalid domain: ...` | The host has a port in the wrong place, a path, a wildcard, an IP address or another invalid part | Give only the host name, for example `shop.example.com` |
| `tenant connections are busy; retry later` (HTTP 503) | All tenant connection slots are in use | Wait and retry. Raise `TENANCY_PRO_MAX_ACTIVE_POOLS` or the connection limits if this is common |
| A tenant job fails with "attempted more than its 1 `tries` allow" | The job was released (busy connection slots or a failed tenant lookup), and the framework counts the release as a try. The default is one try | Give the job `#[job(tries = 5)]` or more, or a `retry_for` (see "Run tenant jobs on a queue worker") |
| `Service Unavailable` (HTTP 503, `Retry-After`, `Cache-Control: no-store`) | The central database or tenant loader failed while looking up the tenant. The request is refused, not sent to the central database | Check the central database. Clients and CDNs retry; the response is never cached |
| `no tenant for this request` or HTTP 404 | The request did not match an active tenant | Check the host name and that the tenant is `Active` |
| `tenant database settings are invalid` (HTTP 500) | The tenant's database host or port cannot be used | Check the tenant's database host and port settings |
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
Not fully yet. The framework's `TrustHosts` check rejects unknown hosts outside `local` and `testing` (see the host trust note in [ARCHITECTURE.md](ARCHITECTURE.md)).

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
