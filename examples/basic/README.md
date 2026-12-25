# basic: laravel-rust-tenancy-pro with SQLite only

A standalone Laravel Rust app that uses the crate by path (features `mysql`, `sqlite`). It needs no
external database. One run:

1. boots the app with `TenancyServiceProvider` (domain resolver and `TenantConnection::with_sqlite_directory`, ADR-0009);
2. runs the central migrations on `storage/central.sqlite`;
3. creates two tenants (`acme`, `globex`) and runs the tenant migrations on each tenant's own file, `storage/tenants/<id>/database/<name>.sqlite`;
4. serves on `127.0.0.1:9191` and sends one request per tenant domain, plus one for an unknown domain, then exits.

`storage/` is created in the working directory and is git-ignored. Running again is safe: migrations
run once and rows are only added when missing.

## Run

```sh
cd examples/basic
cargo run
```

The exit code is 0 only when each tenant domain returned its own tenant's data and the unknown
domain was refused. Port 9191 must be free.

## Test

```sh
cd examples/basic
cargo test
```

`tests/run.rs` runs the built binary in a fresh temp directory (so `storage/` is not created in the
repo, and the directory is removed afterwards). It asserts exit code 0, that `acme` and `globex` each
returned only their own JSON, and that the unknown domain got a 404. Port 9191 must be free. CI runs
`cargo test --manifest-path examples/basic/Cargo.toml` after the example's `cargo check`.

## Recorded output

Fresh `storage/`, `cargo run` on Windows, framework `laravel-rust` 0.4.0. This is the last recorded run. The example now targets 0.5.0, and no run on 0.5.0 is recorded yet:

```text
central: ran 2 migration(s): 2026_01_01_000001_create_tenants_table, 2026_01_01_000002_create_domains_table
tenant `acme`: ran 1 tenant migration(s): 2026_01_01_000001_create_settings_table
tenant `globex`: ran 1 tenant migration(s): 2026_01_01_000001_create_settings_table
Server running at `http://127.0.0.1:9191`. Press Ctrl+C to stop.
GET http://acme.example.test/api/tenant -> HTTP/1.1 200 OK {"tenant":"acme","company_name":"Acme Corporation"}
GET http://globex.example.test/api/tenant -> HTTP/1.1 200 OK {"tenant":"globex","company_name":"Globex Industries"}
GET http://unknown.example.test/api/tenant -> HTTP/1.1 404 Not Found Not Found
```

## Files

- `src/app.rs`: builder, env, tenancy provider, trusted hosts.
- `src/registry.rs`: central registry (`TenancyBackend`, `TenantLoader`).
- `src/migrations.rs`: separate central and tenant migration lists and a small runner.
- `src/provisioning.rs`: creates a tenant and migrates its file.
- `src/routes.rs`: `GET /api/tenant`, reads the tenant's own table.
- `src/client.rs`, `src/main.rs`: the demo driver.

## Notes

- The package's own central migrations are written for MySQL, so this SQLite example keeps its schema in `src/migrations.rs` and does not call `laravel::db::migrate`.
- Requests are sent to `127.0.0.1` with a chosen `Host` header, so no hosts-file entry is needed. `*.example.test` is trusted through `trust_hosts`.
