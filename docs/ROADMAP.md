# Status and roadmap

Printed from `site/status.json` by `python site/build.py --roadmap`. Change that file, not this one.

Last updated: 2026-12-25. Version 0.1.0-beta.1, on crates.io.

## Now

- Finishing the full test run of the code, and the browser tests, on the final code.
- Backup and restore for SQLite and PostgreSQL: fixing two serious PostgreSQL problems found in review. Do not use tenant:restore for PostgreSQL tenants yet.
- The admin console: pages, sign-in, and the owner-only restore, deletion and purge pages are in the code. They are off by default. Live runs are still to do.
- Copying a tenant and moving it to another database engine: the design is being written (ADR-0012).
- tenant:run: written and tested on SQLite. Not reviewed yet.

## Achieved

### Requests

- **One database per tenant, chosen for each request.** The request is matched to a tenant and its handler runs on that tenant's own connection. Shown by: Two-tenant live tests on MySQL 8.4 and MariaDB 10.4: tests/mysql_integration.rs and tests/concurrency.rs.
- **Five ways to find the tenant.** Domain, path, header, query or origin. The last three are read only from a proxy you trust. Shown by: Unit tests, and tests/resolver_headers.rs, resolver_query.rs and resolver_origin.rs.
- **Refusal instead of a guess.** No tenant, an unknown tenant and a tenant that is switched off all get the same 404. Shown by: Tests under tests/isolation/, and the recorded run of examples/basic.
- **Settings checked at start.** The application does not start on a bad tenancy or session setting. It lists every problem at once. Shown by: tests/provider_boot.rs and tests/session_boot.rs.
- **A homepage per tenant.** A page with the tenant's own title, colours and logo, from the tenant's profile. Shown by: tests/site_http.rs, site_isolation.rs and site_hardening.rs.

### Tenants and modules

- **Modules per tenant.** Each tenant has only the modules it enabled, with their migrations and seeders. Disabling one keeps its tables. Shown by: Unit tests, and the documented setup run live in tests/agent_setup_wiring/.
- **Create, activate, suspend and drop.** Commands that check first and undo what they made when a step fails. Shown by: tests/commands_admin.rs and commands_admin_rollback.rs, and a live run from an empty server to a dropped tenant.
- **Maintenance for one tenant, all tenants or the central application.** Answers 503 with your message without changing the tenant's status. Shown by: Tests in process and on an SQLite central table. Not yet run on a live MySQL server.
- **Deletion after a grace period.** Schedule a deletion, change your mind, or let the purge back the tenant up and drop it. Shown by: Unit tests and a live MySQL 8.4 run on 2026-12-25.
- **Settings and lifecycle events.** Settings stored per tenant, and events when a tenant is created, activated, suspended or dropped. Shown by: Unit tests.

### Isolation

- **Cache, sessions, files, logs and channels kept apart.** Helpers that put the tenant in the key, the folder, the log line and the channel name, and fail without one. Shown by: Tests under tests/isolation/, tests/storage_isolation.rs and session_boot.rs.
- **Queued jobs that carry their tenant.** A job enters its own tenant before it runs. A job without a valid tenant never runs. Shown by: Unit tests with the framework's queue:work on an in-memory queue.
- **Mail with the tenant's own sender.** Sender and server settings per tenant. Your application supplies the part that sends. Shown by: tests/mail_isolation.rs and mail_sink.rs.
- **Rate and sign-in limits per tenant.** One tenant's traffic cannot use up another tenant's limit. Shown by: Unit tests of TenantThrottle and tenant_login_key.
- **Sign in to a tenant with a one-time token.** For support staff. It needs your policy and writes an audit record first. Login handoff works the same way and is experimental. Shown by: Unit tests of every decision. Your application supplies the routes. Handoff has had no independent review.

### Databases

- **MySQL tenants.** The complete path: tenants, migrations, commands, backup and restore. Shown by: Eight live suites on MySQL 8.4.13, 2026-12-25.
- **MariaDB tenants.** The same path with MariaDB's own SQL. Per-tenant database users are refused. Shown by: Six live suites on MariaDB 10.4.32, 2026-12-24.
- **SQLite tenants.** One file per tenant. Your application creates and migrates the files. Shown by: tests/sqlite_isolation.rs and the recorded run of examples/basic (made before each tenant got its own folder).
- **PostgreSQL tenant connections.** TLS required by default. There is no tenant:create for PostgreSQL yet. Shown by: Isolation canary on PostgreSQL 17 with laravel-rust 0.5.0 (run reported by the coordinator). Earlier runs on PostgreSQL 16 on 2026-12-21 and 2026-12-23. Versions 13 and 14 have not been run.
- **A database user per tenant.** Opt in. The server itself then refuses one tenant's login on another tenant's database. Shown by: tests/tenant_user.rs on MySQL 8.4 and tests/postgres_canary.rs on PostgreSQL 16.

### Backup and data

- **Backup and restore for MySQL and MariaDB.** One tenant at a time. A dump is read and checked before anything is loaded. Shown by: tests/backup_live.rs and ops_backup.rs on MySQL 8.4.13 and MariaDB 10.4.32.

## In progress

### Requests

- **Tenant links and custom domains.** Build and sign links to a tenant, manage its own domains and redirect to the main one. Tenant domain commands (tenant:domain:attach, detach, list, primary) and the admin pages are in the code. Live runs are still to do.
- **Subdomain resolver.** Read the tenant from a subdomain: one label below a configured base domain. Routes made for a tenant in the path are not finished. The domain, path, header, query and origin resolvers are there too. Subdomain resolver: unit tests, passed on 2026-12-25 with all features. Path tenant routes are not finished.

### Tenants and modules

- **One command for all tenants.** Run a command of your own, or a piece of code, for every tenant or for the ones you name, and get a result for each. tenant:run is in the code with tests in src/run_each and src/commands/tenant_run. Not yet run on a live MySQL server.
- **Rolling migrations.** Try a few tenants first, then go on in batches. Pause, resume and retry the ones that failed. Code and unit tests in src/rolling; tests/rolling_live.rs exists. Live run not recorded yet.
- **A guarded migrate-fresh.** Empty one tenant and migrate it again, with checks that make it hard to do by mistake. tenant:migrate-fresh is in the code with tests in src/commands/tenant_migrate_fresh. Live run not recorded yet.
- **Install and doctor commands.** Set the package up with one command, and find lost databases and wrong settings with another. tenancy:install and tenant:doctor are in the code, with tests in src/commands. Live run not recorded yet.
- **Encrypted tenant settings.** Settings that are not readable in the central database. Code in src/tenant_settings. Live run not recorded yet.

### Isolation

- **Isolation tests with a real queue worker.** The same checks with a separate worker process and a real queue, not one in memory. tests/queue_worker_isolation.rs exists. Its run on a real queue worker is still to record.
- **Tenant sign-in checks and ready routes.** Check that a user belongs to the tenant, with routes for impersonation and handoff that you only have to add. Impersonation and handoff are in the code with tests (src/impersonation, src/handoff_tests.rs). Live run not recorded yet.
- **The tenant in spawned tasks and streams.** Work that goes on after the handler returns stays inside its tenant. Written. No test file found for it yet.
- **Tenant-aware workflows.** Laravel Rust workflows whose runs belong to one tenant. Code in src/workflows. Live run not recorded yet.

### Databases

- **Commands for database users.** Create, repair and change the password of each tenant's own database user. tenant:db-users is in the code (src/commands/tenant_db_users.rs). Live runs on PostgreSQL are in tests/db_users_live_postgres.rs.
- **Databases made ahead of time.** A new tenant takes a database that is already there. tenant:pending-create, -list, -migrate and -clear are in the code, with tests/pending_live.rs. Live run not recorded yet.
- **A registry of database servers.** Add servers by name and check them. Today the commands only read. tenancy:server-* commands and src/servers are in the code. Live run not recorded yet.
- **Tenants that share one database.** Rows of several tenants in the same tables, with row-level security on PostgreSQL. Refused today: every tenant needs its own database. Code in src/shared_database and tests/shared_database_live.rs. Not served in the default mode (ADR-0006).
- **One database engine per tenant.** Each tenant records which engine its database uses, and the crate resolves it for each tenant. Engine per tenant is in the code (src/database_mode and the tenant engine types). Live runs on mixed engines are still to do.

### Testing and release

- **A test page inside the package.** A page inside the Admin Console, at /tenancy-pro/tests, for signed-in owners. It shows whether tenants are kept apart. Off by default. Routes, page and tests are in the code, and the library tests passed on 2026-12-25. Demo sign-in was checked by hand on SQLite.
- **Test helpers for applications.** Make a tenant in a test, work in it and remove it. The testing feature and src/testing are in the code. Not yet used in a release run.
- **Release 0.1.0-beta.1 on crates.io.** The beta is ready to publish. Install it with the exact version 0.1.0-beta.1. Not yet published. The owner releases it through the release workflow.
- **The documentation website.** The guides, commands, settings and this status page, built from site/ by scripts/build-pages.sh. Not compiled, tested or published yet. Being written.

### Backup and data

- **Backup and restore for SQLite and PostgreSQL.** The same two commands on the other two engines. Either all of a restore is applied or none of it. Do not use tenant:restore for PostgreSQL tenants yet. SQLite: 13 tests on real files (tests/backup_sqlite.rs). PostgreSQL: tests/postgres_backup_live.rs, not re-run on the final code yet.
- **One folder per tenant.** Files, an SQLite database and backups of a tenant together in storage/tenants/<id>/. The code uses this layout now. The full set of checks has not been run on it yet.
- **The admin console.** A signed-in web console for operators. Off by default: TENANCY_PRO_ADMIN, a central domain and a secret token. Pages for tenants, maintenance, suspend with a reason, create, migrations, modules, homepages, sizes, errors, jobs and the audit log. Pages, sign-in and the owner-only restore, deletion and purge pages are in the code (src/admin_console/routes/danger.rs). They are off until TENANCY_PRO_ADMIN_DANGEROUS=true. Live runs on a real server are still to do.
- **A usage report.** How much database and file space each tenant uses. tenant:usage is in the code (src/commands/tenant_usage.rs). Live run not recorded yet.
- **Central rows copied into tenants.** Keep a copy of a central row, such as a user, up to date in every tenant that needs it. tenant:sync is in the code (src/syncing). Live run not recorded yet.
- **Row transfer values for copy and conversion.** The cells, families, canonical form and digests that move rows between database engines. Part of copying a tenant. Code and tests in src/transfer. No copy or conversion command uses it yet.

## Planned

### Backup and data

- **Copy a tenant, or move it to another database engine.** Between SQLite, MySQL, MariaDB and PostgreSQL. The design is being written. Design in ADR-0012. No copy or conversion command exists in the code yet.

## Test runs

| What was run | Date | Result | Conditions |
|---|---|---|---|
| MySQL 8.4.13 | 2026-12-25 | 8 live suites passed | A throw-away server with its data in memory. Tenants, central migrations, the documented setup, backup and restore, dropping a tenant, database users and concurrent tenants. |
| Browser tests of a sample application | 2026-12-25 | 262 passed, 0 failed, 4 could not be tested | Redis, MySQL 8 and PostgreSQL with data in memory. The four that could not run are sessions on the second and third servers. Record: docs/TEST-COVERAGE.md. |
| One minute of mixed load | 2026-12-25 | 35,043 replies, 0 errors, 0 answers from another tenant | 14 tenants and 56 clients on MySQL 8, PostgreSQL and SQLite at the same time, on one local computer. Record: docs/TEST-COVERAGE.md. |
| Twenty seconds of mixed load with MariaDB | 2026-12-25 | 11,944 replies, 0 errors, 0 answers from another tenant | The same sample application, with MariaDB added. Record: docs/TEST-COVERAGE.md. |
| MariaDB 10.4.32 | 2026-12-24 | 6 live suites passed | The two backup suites were also run with the MySQL 8.4 client tools. |
| Tests that need no server | 2026-12-24 | 1,059 passed, 0 failed, 14 skipped | Features mysql and sqlite on Laravel Rust 0.5.0. The 14 need a live server. |
| PostgreSQL 16 | 2026-12-21 | Isolation canary passed | Two tenant databases and roles, each refused by the other. Versions 13 and 14 have not been run. |

All runs listed here were made before per-tenant folders, SQLite and PostgreSQL backups and the package's own test page were added. The records are in docs/TEST-COVERAGE.md. The full set has to run again on the finished code. These checks have not run on GitHub's servers yet, and line coverage has not been measured.
