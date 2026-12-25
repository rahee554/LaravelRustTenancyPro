# Testing

## Offline tests

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --features mysql -- -D warnings
cargo test --features mysql
cargo test
```

CI also runs clippy and tests for `--features postgres` and `--features sqlite` (`.github/workflows/ci.yml`).

The central test console (feature `central-console`, ADR-0011) runs in the central-console CI job (`.github/workflows/ci.yml`). To run the same checks locally:

```sh
cargo clippy --lib --tests --features mysql,central-console -- -D warnings
cargo test --features mysql,central-console --lib central_console
```

The default build (`cargo test`) compiles no console code.

### Browser tests of the console

`tests/browser/` tests the page itself with [Playwright](https://playwright.dev) against a running application. They are not part of the published package.

1. Start any application that has the demo (see "Test your tenants in the browser" in `GUIDE.md`), for example on port 9090, and make a sign-in link with `tenancy:demo-link`.
2. Install Playwright anywhere Node finds it, for example `npm install --no-save @playwright/test` in this repository. The tests use the installed Chrome; `PLAYWRIGHT_CHANNEL=chromium` uses Playwright's own.
3. Set `TENANCY_TEST_PORT=9090`, `TENANCY_TEST_LINK` (the link) and `TENANCY_PRO_ADMIN_TOKEN` (the server's value) in the environment, then run `npx playwright test --config tests/browser/playwright.config.mjs`. It signs in first; a link works once, so make a new one for each run.
4. `node --test tests/browser/escaping.test.mjs` needs no server, no browser and no package. It runs the page's scripts on a stub of the browser, with hostile texts in every answer, and checks that none of them becomes markup.

### Run the tests in pieces

Do not run one `cargo test` over everything. It links every integration test binary at once, and on Windows that stalled in the link phase for over 30 minutes. Use `scripts/test-pieces.sh` instead. It builds the lib unit tests once and reports them per module, then runs each integration test on its own with `--test`. Debug info is off, so each piece takes 4 to 20 seconds when the build is incremental.

Run it from the repo root, after the build environment is set (see `CLAUDE.md`; on Windows, `. ./scripts/cargo-env.ps1` in PowerShell).

```sh
scripts/test-pieces.sh                                  # lib, then every tests/*.rs
scripts/test-pieces.sh lib                              # lib unit tests only
scripts/test-pieces.sh mail_isolation                   # one integration test
scripts/test-pieces.sh mail_isolation sqlite_isolation  # chosen integration tests
FEATURES=postgres scripts/test-pieces.sh lib            # another feature set (default: mysql)
FEATURES= scripts/test-pieces.sh lib                    # default features, no framework
```

Each piece writes its own log under the test log directory (`TEST_LOG_DIR`, default `$CARGO_TARGET_DIR/test-pieces`). A failure points at one area. The script exits 0 only when every piece passed.

A test file gated on another feature runs 0 tests under `FEATURES=mysql`. Run it with its own feature, for example `FEATURES=sqlite scripts/test-pieces.sh sqlite_isolation`.

## Queue isolation under load (`queue_worker_isolation`)

`tests/queue_worker_isolation.rs` (helpers in `tests/queue_worker_isolation/`) dispatches many jobs from
several tenants onto their own queues and runs several real `queue:work` workers at once. Each attempt writes
to its default connection, which `TenantJob` points at the job's tenant. The tests check that every job ran
exactly once, that every row landed in its own tenant's database, that bodies of at least two tenants were
in flight at the same moment and every attempt still saw its own tenant's connection, that a worker on one
tenant's queue leaves the others' jobs waiting, that a job pushed onto another tenant's queue, a job with no
tenant stamp and a job of a suspended tenant never run (each is recorded once in `failed_jobs`), that a
failing tenant's job writes its row on each of its three attempts in that tenant only, and that two tenants'
unique ids do not collide. The measured numbers (jobs, workers, seconds, jobs per second) are printed; no
test asserts on speed.

The test file is gated on both `laravel` and `sqlite`. Pass `sqlite` with every part, as shown below:
`--features redis` or `--features mysql` alone compile the file to zero tests, which reports green while
proving nothing.

| Part | Tests | Features | Needs | Command |
|---|---|---|---|---|
| SQLite tenant files, central database queue | 5, run by default | `laravel,sqlite` | nothing (a temp directory) | `cargo test --features laravel,sqlite --test queue_worker_isolation` |
| Redis queue, SQLite tenant files | 5, `#[ignore]` | `redis,sqlite` | a throw-away Redis, `TENANCY_PRO_TEST_REDIS_URL` | `cargo test --features redis,sqlite --test queue_worker_isolation -- --ignored redis_ --test-threads=1` |
| MySQL tenant databases and central queue | 5, `#[ignore]` | `mysql,sqlite` | a disposable MySQL 8 server, `TENANCY_PRO_TEST_MYSQL_URL` | `cargo test --features mysql,sqlite --test queue_worker_isolation -- --ignored mysql_ --test-threads=1` |

Expected result: the default command reports `5 passed`; each ignored command reports `5 passed` (not
`0 passed`). Add `-- --nocapture` to see the numbers.

Every database, queue and tenant id a run creates carries a per-process run tag, so `prepare` creates only
new names and `finish` drops only those, even after a panic (the panic is resumed afterwards). The SQLite
test connections use a 30-second busy timeout. The Redis part deletes only the keys of its own queues
(never `FLUSHALL`). The MySQL part creates and drops only `tp_qwi_*` databases. `TENANCY_PRO_TEST_MYSQL_URL`
may carry percent-encoded credentials and a query string; the test decodes the login and keeps the query on
every database URL. Run the MySQL and Redis parts one at a time (`--test-threads=1`).

## Live MySQL tests

Live tests are `#[ignore]` and never run by default. They need a disposable MySQL 8 server.

Environment variables:

| Variable | Purpose |
|---|---|
| `TENANCY_PRO_TEST_MYSQL_URL` | `mysql://user:password@host:port/database` for a throw-away server. Never point it at real data: the tests create and drop tables and databases. |
| `TENANCY_PRO_TEST_MYSQL_ROOT_PASSWORD` | Root password for the compose service. Generate a random value; do not record it in the repo. |
| `TENANCY_PRO_TEST_MYSQL_PORT` | Host port for the compose service (default `33306`, bound to 127.0.0.1). |
| `TENANCY_PRO_TEST_CONTAINER_NAME` | Optional container name (default `tenancypro-test`). |

Start the server (requires Docker Desktop running):

```sh
docker compose -f docker-compose.test.yml up -d --wait
export TENANCY_PRO_TEST_MYSQL_URL="mysql://root:<password>@127.0.0.1:33306/tenancy_central"
cargo test --features mysql -- --ignored
docker compose -f docker-compose.test.yml down -v
```

The compose file uses tmpfs for data, so `down -v` only removes the container.

Run a single live suite:

```sh
cargo test --features mysql --test backup_live -- --ignored
cargo test --features mysql --test ops_backup -- --ignored --test-threads=1
cargo test --features mysql --test concurrency -- --ignored
cargo test --features mysql --test central_migrations_live -- --ignored --test-threads=1
cargo test --features mysql --test mysql_integration -- --ignored --test-threads=1
cargo test --features mysql --test tenant_user -- --ignored --test-threads=1
cargo test --features mysql --test agent_setup_wiring -- --ignored
```

`postgres_backup_live` (feature `postgres`, `tp_bk_*` objects) needs a superuser URL of a scratch server in `TENANCY_PG_URL` and `pg_dump` and `pg_restore` of the server's major version, on `PATH` or named by `TENANCY_PRO_PG_DUMP` and `TENANCY_PRO_PG_RESTORE`:

```
cargo test --features postgres --test postgres_backup_live -- --ignored
```

`shared_database_live` (feature `postgres`, database `tp_pg_shared`, roles `tp_pg_shared_app` and `tp_pg_shared_definer`, ADR-0014) needs the same superuser URL and no client tools. It was not run yet:

```
cargo test --features postgres --test shared_database_live -- --ignored
```

`backup_live` and `ops_backup` also need the Oracle MySQL client tools `mysqldump` and `mysql` on `PATH`.

`agent_setup_wiring` runs the setup of `docs/AGENT-SETUP.md`, from an empty server to a dropped tenant. For a MariaDB server give it a `mariadb://` URL: over `mysql://` the session cannot be saved there, and the test fails with a 500.

## Commands and test databases of an application

`tests/central_commands.rs` runs the framework's `migrate`, `migrate:status` and `migrate:fresh` with tenancy on, against a central SQLite file: without `--database=<central>` they are refused and write nothing; with it `migrate` creates the central tables. It also checks that `refresh_database()` gives a test its own copy of the central database.

```shell
cargo test --features sqlite --test central_commands
```

## Live PostgreSQL canary

`tests/postgres_canary.rs` (PG-LIVE-001, ADR-0010) checks per-tenant PostgreSQL roles against a real server. Steps are in `tests/postgres_canary/isolation.rs`, `central.rs`, `lifecycle.rs` and `nonsuper.rs`; helpers in `tests/postgres_canary/support.rs` and `secrets.rs`. It is `#[ignore]`d and gated on the `postgres` feature.

| Variable | Purpose |
|---|---|
| `TENANCY_PG_URL` | `postgres://user:password@host:port/postgres?sslmode=disable` for a throw-away PostgreSQL 13+ server. The login must be a superuser: the canary makes its own non-superuser admin and rebuilds a PostgreSQL 14 schema state. Percent-encode `/`, `@` and `?` in the password. The `sslmode` is used for the tenant connections too. Never point it at real data. |

```sh
export TENANCY_PG_URL="postgres://postgres:<password>@127.0.0.1:5432/postgres?sslmode=disable"
cargo test --features postgres --test postgres_canary -- --ignored --test-threads=1
```

What it proves, each refusal checked by the server's SQLSTATE:

- Two databases are made by `PostgresDatabaseManager::create` (from `template0`) and two roles by `create_tenant_role`. Each role reads and writes its own `canary` table.
- Sequences: A inserts through the `serial` default of a table made before its role and one made after it (default privileges), and `setval` on either is refused (`42501`).
- Tenant A's credentials pointed at tenant B's database are refused at login (`42501`) for `SELECT` and `INSERT`, and B's on A's database as well.
- In its own database, A's role is refused (`42501`) `CREATE TABLE` in `public`, temporary tables, `TRUNCATE`, `DROP TABLE`, `CREATE DATABASE`, `CREATE ROLE`, `SET ROLE` to B, `ALTER ROLE ... CREATEDB` and reading `pg_authid`.
- The catalog, read as the admin, shows the role's attributes (`LOGIN`, nothing else) and that it belongs to no role. It has `CONNECT` on its own database only, `USAGE` on the schema, and `SELECT`, `INSERT`, `UPDATE` and `DELETE` on the table. It has no `CREATE`, `TEMPORARY`, `TRUNCATE`, `REFERENCES`, `TRIGGER`, sequence `UPDATE` or grant option, and B's role has no `CONNECT` on A's database.
- Central database (security verification D3): the canary makes `tp_pg_central`, revokes `PUBLIC`'s `CONNECT` and `TEMPORARY` on it as ADR-0010 tells operators to do for the central database, and A's login there is refused (`42501` from the privilege check, or `28000` if `pg_hba.conf` rejects it first; the run prints which). It also prints whether A holds `CONNECT` on the URL's own database (by default it does; the canary does not change that database).
- `drop_tenant_role` refuses B's role passed as A's stored name. With A's real name it drops A's role and keeps B's. A's old login then fails (`28P01` or `28000`).
- Creating B's role again is refused, and B still logs in with its original password. A role of C's generated name made beforehand (`NOLOGIN`, `CONNECTION LIMIT 3`) is refused and left unchanged, with no `CONNECT` granted.
- Non-superuser admin: the canary creates `tp_pg_admin_ns` (`LOGIN CREATEDB CREATEROLE`, a random in-memory password) and repeats the provisioning as it. On PostgreSQL 15+ the create succeeds and the role is refused `CREATE` in `public` and temporary tables. Then the PostgreSQL 14 state is rebuilt on `tp_pg_ns_b` (the superuser owns `public` and grants `CREATE` to `PUBLIC`), so the admin's `REVOKE` is only a warning: the create must fail closed with "still holds CREATE on its schema", the role must be dropped again, and `PUBLIC` must still hold `CREATE` (proving the revoke was a no-op). On 13 and 14 that state is the default and the success step is skipped.

Scratch objects are the databases `tp_pg_a`, `tp_pg_b`, `tp_pg_c`, `tp_pg_intruder`, `tp_pg_central`, `tp_pg_ns_a` and `tp_pg_ns_b`, and the roles `tr_tp_pg_a`, `tr_tp_pg_b`, `tr_tp_pg_c`, `tr_tp_pg_ns_a`, `tr_tp_pg_ns_b` (the names the crate generates for those databases), `tp_pg_intruder` and `tp_pg_admin_ns`. Each is dropped by its exact name before and after the run, including after a failure. The URL and passwords are never printed. Every refusal checks that no password appears in the error, and every error text from the crate is scanned for the passwords before it is printed (`secrets.rs`).

Run it against a throw-away container only, with a password generated in the shell and never written to a file:

```sh
PW=$(python -c "import secrets;print(secrets.token_hex(16))")
docker run -d --name tp-pg-fix --memory 512m -p 127.0.0.1:55432:5432 -e POSTGRES_PASSWORD="$PW" postgres:16
# wait until `docker exec tp-pg-fix pg_isready -U postgres -h 127.0.0.1` succeeds
TENANCY_PG_URL="postgres://postgres:$PW@127.0.0.1:55432/postgres?sslmode=disable" \
  cargo test --features postgres --test postgres_canary -- --ignored --test-threads=1 --nocapture
docker rm -f tp-pg-fix; unset PW
```

Last live run (2026-12-21, PostgreSQL 16.16 in `postgres:16`, after the security verification fixes D1 to D5): 1 passed. It printed: A holds `CONNECT` on the URL's own database (`postgres`, the default); A on the closed central test database refused with `42501` (the `CONNECT` privilege check); the non-superuser admin's provisioning succeeded and the role is confined; with the rebuilt PostgreSQL 14 state the create failed closed. PostgreSQL 13 and 14 have not been run. Re-run on 2026-12-23 with the post-F1 undo fix (`revoke_and_drop` always attempts the drop): 1 passed against `postgres:16` (recorded only here; commit bdf905d). Not yet re-run on Laravel Rust 0.5.0.

Without `TENANCY_PG_URL` the live test writes a `SKIPPED ...` line to stderr and returns. libtest still counts it as passed, so a skipped run is not evidence. `cargo test --features postgres --test postgres_canary` with no flags runs only the offline URL-handling test, which prints the same skip line.

CI runs the canary in the `postgres-canary` job (`.github/workflows/ci.yml`). The job uses a health-checked `postgres:16` service container whose password is a throw-away literal for that container.

## CI live canary jobs

`.github/workflows/ci.yml` runs two live jobs, each against a health-checked service container with a throw-away literal password for that container only (LIVE-CANARY-MYSQL-CI-001).

| Job | Container | Runs | Proves |
|---|---|---|---|
| `mysql-canary` | `mysql:8.4` | `mysql_integration`, `tenant_user`, `central_migrations_live`, `isolation` (the first three with `--ignored`; `isolation` runs without it and is an offline suite, so the live MySQL cross-tenant assertions come from `mysql_integration` and `tenant_user`) with `--test-threads=1` | Tenant databases and users are separate, no tenant sees another tenant's rows, per-tenant MySQL users are confined, and central migrations stay central. Any cross-tenant row fails an assertion and fails the job. |
| `postgres-canary` | `postgres:16` | `postgres_canary` | The per-tenant role checks listed above. |

Each job has an "Assert live URL is set" step that fails when `TENANCY_PRO_TEST_MYSQL_URL` or `TENANCY_PG_URL` is empty, because a skipped live test counts as passed. `backup_live` needs `mysql` and `mysqldump` on `PATH` and is not run in CI; run it locally.

Run the MySQL job locally (Docker required; use your own generated password):

```sh
docker run -d --name tp-mysql-canary -e MYSQL_ROOT_PASSWORD=<password> -e MYSQL_DATABASE=tenancy_central -p 127.0.0.1:3306:3306 mysql:8.4
# wait until `docker exec tp-mysql-canary mysqladmin ping -uroot -p<password>` succeeds
export TENANCY_PRO_TEST_MYSQL_URL="mysql://root:<password>@127.0.0.1:3306/tenancy_central"
for t in mysql_integration tenant_user central_migrations_live; do
  cargo test --features mysql --test "$t" -- --ignored --test-threads=1 || break
done
cargo test --features mysql --test isolation -- --test-threads=1
docker rm -f tp-mysql-canary
```

For PostgreSQL use the command in the PostgreSQL section against a `postgres:16` container.

## Live run notes and recorded status

- Point `TENANCY_PRO_TEST_MYSQL_URL` only at a dedicated, disposable test database. Never use a shared server or one that holds real data; the suites create and drop tables and databases.
- Run one live binary at a time, with `--ignored`:

```sh
cargo test --features mysql --test <name> -- --ignored --test-threads=1
```

- PostgreSQL: start a throw-away `postgres:16` container and set `TENANCY_PG_URL` as in the PostgreSQL section above. Remove the container afterwards.
- Do not write URLs or passwords with credentials into this file, a log or a commit.

Recorded status (last local runs):

| Suite | Server | Result |
|---|---|---|
| `mysql_integration` | MariaDB 10.4.32 throw-away server, 2026-12-24 | passing |
| `central_migrations_live` | MariaDB 10.4.32 throw-away server, 2026-12-24 | passing |
| `concurrency` | MariaDB 10.4.32 throw-away server, 2026-12-24 | passing |
| `agent_setup_wiring` | MariaDB 10.4.32 throw-away server over `mariadb://`, 2026-12-24 | passing |
| `backup_live` | MariaDB 10.4.32 throw-away server, 2026-12-24; Oracle 8.4 client tools, and MariaDB 10.4 tools with `--set-gtid-purged` removed | passing |
| `ops_backup` | the same | passing |
| `tenant_user` | MariaDB 11, 127.0.0.1:3306 test database | fails closed by design on MariaDB |
| `backup_live`, `mysql_integration`, `central_migrations_live`, `ops_backup`, `agent_setup_wiring`, `tenant_user`, `concurrency` | MySQL 8.4.13 throw-away server, 2026-12-25 | passing (the record lists the drop-tenant lib test too) |
| Browser tests of the sample application (Playwright) | Redis, MySQL 8 and PostgreSQL, data in memory, 2026-12-25 | 262 passed, 0 failed, 4 not testable (see [TEST-COVERAGE.md](TEST-COVERAGE.md)) |
| `postgres_canary` | `postgres:17` with Laravel Rust 0.5.0 (run reported by the maintainer; not in the repository) | passing |
| `postgres_canary` | `postgres:16` (16.16), 2026-12-21 and again 2026-12-23 | passing on 16; the 0.5.0 run is the row above |
| `postgres_canary` | `postgres:16` container | passing |

A failing suite is not a pass. On MariaDB, `tenant_user` asserts the refusal (`per-tenant DB users need MySQL 8.0.18+`, with no database, row or account left); that is not the per-tenant user canary. The canary itself runs only on MySQL 8.0.18+ and must be re-run there before it counts as verified.

## Status

- The compose file and the live-test gating are in place.
- Live suites exist: `tests/central_migrations_live.rs` (FEAT-004-F3; creates and drops the scratch database
  `tp_f3_central`), `tests/mysql_integration.rs` (TEST-001; `tp_t001_*` databases), `tests/concurrency.rs`
  (TEST-002) and `tests/tenant_user/live.rs` (ISO-DBUSER-001; `tp_dbuser_*` objects). Each is `#[ignore]`
  without `TENANCY_PRO_TEST_MYSQL_URL`. The URL needs a database name, for example `/mysql`.
- The PostgreSQL canary `tests/postgres_canary.rs` (PG-LIVE-001; `tp_pg_*` objects) passed live against a throw-away `postgres:16` container (see the PostgreSQL section). CI runs it in the `postgres-canary` job (`.github/workflows/ci.yml`). The live pass recorded here is separate evidence from that CI run. It has not been recorded on PostgreSQL 13 or 14.
- A run that could not start MySQL or compile is not a pass. Record it as blocked, not as passed.

## Checks still open

These are the checks a contributor can still run or needs to know about. Each one is still open unless a recorded run is listed above.

- The tenant settings round-trip (`src/tenant_settings`) against a live MySQL server. Unit tests pass; the live run is not recorded.
- A central-row canary for seeding.
- Refusal of tenant mail found on a central queue.
- The `postgres-canary` CI job has not run on GitHub. It needs a pushed branch.
- `SET x=@var` that reads a saved variable is still accepted by restore. Only `@x` and `@@x` in CREATE statements and bodies are refused. This is an owner decision.
- `application_default` runs on a short-lived thread for each call. Its cost under load is not measured.
- A `SEC-M5` negative cache entry can hide a new tenant until its TTL expires. Timing-based tests may be flaky under load.
- The restore and backup live runs were made before the per-tenant folder and the SQLite and PostgreSQL backups. Run them again on the final code.

Run the offline checks with the commands in "Run the tests in pieces" above.
