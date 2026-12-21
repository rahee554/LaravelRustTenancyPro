# Testing

## Offline tests

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --features mysql -- -D warnings
cargo test --features mysql
cargo test
```

CI also runs clippy and tests for `--features postgres` and `--features sqlite` (`.github/workflows/ci.yml`).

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
cargo test --features mysql --test concurrency -- --ignored
cargo test --features mysql --test central_migrations_live -- --ignored --test-threads=1
cargo test --features mysql --test mysql_integration -- --ignored --test-threads=1
cargo test --features mysql --test tenant_user -- --ignored --test-threads=1
```

The backup live round trip also needs `mysqldump` and `mysql` on `PATH` (see the header of
`tests/backup_live.rs`).

## Live PostgreSQL canary

`tests/postgres_canary.rs` (PG-LIVE-001, ADR-0010) checks per-tenant PostgreSQL roles against a real server. Steps are in `tests/postgres_canary/isolation.rs` and `tests/postgres_canary/lifecycle.rs`; helpers in `tests/postgres_canary/support.rs`. It is `#[ignore]`d and gated on the `postgres` feature.

| Variable | Purpose |
|---|---|
| `TENANCY_PG_URL` | `postgres://user:password@host:port/postgres?sslmode=disable` for a throw-away PostgreSQL 13+ server. The login needs `CREATEDB` and `CREATEROLE` (a superuser is simplest). Percent-encode `/`, `@` and `?` in the password. The `sslmode` is used for the tenant connections too. Never point it at real data. |

```sh
export TENANCY_PG_URL="postgres://postgres:<password>@127.0.0.1:5432/postgres?sslmode=disable"
cargo test --features postgres --test postgres_canary -- --ignored --test-threads=1
```

What it proves, each refusal checked by the server's SQLSTATE:

- Two databases are made by `PostgresDatabaseManager::create` and two roles by `create_tenant_role`. Each role reads and writes its own `canary` table and sees none of the other tenant's rows.
- Tenant A's credentials pointed at tenant B's database are refused at login (`42501`), and the other way round as well.
- In its own database, A's role is refused (`42501`) `CREATE TABLE` in `public`, temporary tables, `TRUNCATE`, `DROP TABLE`, `CREATE DATABASE`, `CREATE ROLE`, `SET ROLE` to B, `ALTER ROLE ... CREATEDB` and reading `pg_authid`.
- The catalog, read as the admin, shows the role's attributes (`LOGIN`, nothing else) and that it belongs to no role. It has `CONNECT` on its own database only, `USAGE` on the schema, and `SELECT`, `INSERT`, `UPDATE` and `DELETE` on the table. It has no `CREATE`, `TEMPORARY`, `TRUNCATE`, `REFERENCES`, `TRIGGER` or grant option.
- `drop_tenant_role` refuses B's role passed as A's stored name. With A's real name it drops A's role and keeps B's. A's old login then fails (`28P01` or `28000`).
- Creating B's role again is refused, and B still logs in with its original password. A role of C's generated name made beforehand (`NOLOGIN`, `CONNECTION LIMIT 3`) is refused and left unchanged, with no `CONNECT` granted.

Scratch objects are the databases `tp_pg_a`, `tp_pg_b`, `tp_pg_c` and `tp_pg_intruder`, and the roles `tr_tp_pg_a`, `tr_tp_pg_b`, `tr_tp_pg_c` (the names the crate generates for those databases) and `tp_pg_intruder`. Each is dropped by its exact name before and after the run, including after a failure. The URL and passwords are never printed. Every refusal also checks that no password appears in the error.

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

## Status

- The compose file and the live-test gating are in place.
- Live suites exist: `tests/central_migrations_live.rs` (FEAT-004-F3; creates and drops the scratch database
  `tp_f3_central`), `tests/mysql_integration.rs` (TEST-001; `tp_t001_*` databases), `tests/concurrency.rs`
  (TEST-002) and `tests/tenant_user/live.rs` (ISO-DBUSER-001; `tp_dbuser_*` objects). Each is `#[ignore]`
  without `TENANCY_PRO_TEST_MYSQL_URL`. The URL needs a database name, for example `/mysql`.
- The PostgreSQL canary `tests/postgres_canary.rs` (PG-LIVE-001; `tp_pg_*` objects) compiles and lints, and its offline test passes. It has not yet been run against a live server here (no PostgreSQL server was available). Its first live run is the CI `postgres-canary` job.
- A run that could not start MySQL or compile is not a pass. Record it as blocked, not as passed.
