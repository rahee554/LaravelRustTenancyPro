title: Getting started
description: Add TenancyPro to a Laravel Rust application, create the first tenant and open it on its own domain.

# Install TenancyPro
> At the end of this page one tenant answers on its own domain, from its own database, and an unknown domain gets a 404.

:::note
The crate is on crates.io as `0.1.0-beta.1`. Add that exact version, as step 1 shows. Its interface can still change before 0.1.0.
:::

These steps are for a new application on MySQL or MariaDB. If your application already has customers in it, read [Convert an existing application](/guide/existing-app/) first. The files and commands below were run against live MySQL 8.4 and MariaDB 10.4 servers, from an empty server to a deleted tenant, inside the crate's own test application.

## What you need {#requirements}
- Rust 1.99 or later.
- An application on Laravel Rust 0.5.0.
- A MySQL or MariaDB server, and an account on it that may create databases.

## 1. Add the crate {#add}
```toml Cargo.toml
[dependencies]
laravel-rust = { version = "0.5.0", default-features = false, features = ["database-mysql"] }
laravel-rust-tenancy-pro = { version = "0.1.0-beta.1", features = ["mysql"] }
```

Change the path to where your copy is. The crate has no default features, so name the one you need:

| Feature | What it adds |
|---|---|
| `laravel` | The framework part: the provider, commands, middleware |
| `mysql` | `laravel`, and the MySQL and MariaDB backend these steps use |
| `postgres` | [PostgreSQL tenant connections](/databases/#postgresql) |
| `sqlite` | [One SQLite file per tenant](/databases/#sqlite). Use it with `laravel`: `features = ["laravel", "sqlite"]` |
| `central-console` | [The test page](/test-page/). Leave it out of a production build |

## 2. Write the settings {#env}
```dotenv .env
# The central database. Write mariadb:// here for a MariaDB server.
DB_CONNECTION=mysql
DATABASE_URL=mysql://CENTRAL_USER:CENTRAL_PASSWORD@127.0.0.1:3306/CENTRAL_DATABASE

# Sessions live in each tenant's own database. The framework's default is refused at start.
SESSION_DRIVER=database

# Read by src/tenancy.rs in step 4, not by the crate.
CENTRAL_DB_NAME=CENTRAL_DATABASE
CENTRAL_DOMAIN=central.example.test
TENANT_DB_HOST=127.0.0.1:3306
TENANT_DB_USERNAME=TENANT_SERVER_USER
TENANT_DB_PASSWORD=TENANT_SERVER_PASSWORD
```

Do not commit this file. The crate's own settings all have safe defaults, so there is nothing more to set yet. They are in the [settings reference](/configuration/).

:::note
**On MariaDB, write `mariadb://`.** With `mysql://` a MariaDB server refuses the SQL that saves a session, and every tenant page answers 500.
:::

## 3. Write the tenant migrations {#tenant-migrations}
Tenant tables go in folders of their own, one per module. The module `core` belongs to every tenant. It must create the `sessions` table:

```rust src/tenant_migrations/core/2026_01_01_000001_create_sessions_table.rs
laravel::session::table!();
```

Put the tables of your first module in `src/tenant_migrations/inventory/`. Use another name if you like, and change it in step 4 as well.

:::note
**Never add a tenant table to your application's own migrations.** The framework's `migrate` runs those on the central database.
:::

## 4. Connect it to your application {#wiring}
This file builds everything in one place. Change the module name and the routes to yours.

```rust src/tenancy.rs
@@code docs/AGENT-SETUP.md use std::error::Error;
```

```rust src/main.rs
@@code docs/AGENT-SETUP.md mod tenancy;
```

A new framework application sets the session driver for its tests in `src/testing.rs`, over your `.env`. Change `SESSION_DRIVER` to `database` there too, or the tests stop at start.

## 5. Create the central tables {#central}
```shell
cargo run -- migrate --database=mysql
cargo run -- tenancy:check
```

`mysql` is the name in `DB_CONNECTION`. Name it every time you run the framework's `migrate`, `migrate:status`, `migrate:fresh` or `db:seed`. Outside a tenant the default connection refuses every query, so without the name these commands stop and change nothing.

## 6. Create a tenant {#first-tenant}
```shell
cargo run -- tenant:create acme --domain=acme.example.test --database=tenant_acme
cargo run -- tenant:module:enable acme inventory
cargo run -- tenant:migrate --domain=acme.example.test --dry-run
cargo run -- tenant:migrate --domain=acme.example.test
cargo run -- tenant:activate acme
```

The first command creates the tenant and its database and leaves it inactive. The dry run lists the migrations and writes nothing. A tenant is served only after `tenant:activate`.

## 7. Check it {#check}
Start the application with `cargo run`, and use the port it prints:

```shell
curl -i -H "Host: acme.example.test" http://127.0.0.1:PORT/orders
curl -i -H "Host: unknown.example.test" http://127.0.0.1:PORT/orders
```

The first answers `200` with `tenant orders`. The second answers `404`. If the first is a 404 too, look at [Every tenant route answers 404](/troubleshooting/#http).

## Before you go to production {#production}
1. Tell the framework [which hosts to trust](/guide/requests/#trusted-hosts). In production it answers 400 to a host it does not know, before TenancyPro runs.
2. Set the [cache and queue settings](/security/#required). They are not checked at start.
3. [Size the connection pools](/databases/#pools) for your server.
4. Try a [backup and a restore](/backup/) of one tenant.
5. Read [what has not been tested yet](/roadmap/).

## Try the example instead {#example}
`examples/basic` in the repository needs no database server. It creates two tenants with SQLite files, sends one request to each and one to a domain nobody owns, and stops.

```shell
cd examples/basic
cargo run
```

```text The recorded output, with Laravel Rust 0.4.0
GET http://acme.example.test/api/tenant -> HTTP/1.1 200 OK {"tenant":"acme","company_name":"Acme Corporation"}
GET http://globex.example.test/api/tenant -> HTTP/1.1 200 OK {"tenant":"globex","company_name":"Globex Industries"}
GET http://unknown.example.test/api/tenant -> HTTP/1.1 404 Not Found Not Found
```

Port 9191 has to be free.
