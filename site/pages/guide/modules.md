title: Modules and migrations
description: Give each tenant its own set of features, tables and starting data, and run tenant migrations.

# Modules, migrations and seeders
> A module is a group of features a tenant can have or not have. It decides which tables a tenant gets, which starting data, and which features you show.

{{state:modules}}

## Name your modules {#catalog}
```rust src/tenancy.rs
let catalog = ModuleCatalog::new([
    ModuleSpec::new("inventory")?,
    ModuleSpec::new("invoicing")?.requires("inventory")?,
])?;

let modules = ModuleMigrations::new()
    .register(CORE, core_migrations)
    .register("inventory", inventory_migrations)
    .register("invoicing", invoicing_migrations);
```

`core` is always there. Every tenant has it, and it cannot be disabled.

Do your customers come in kinds, such as shops and pharmacies? Then describe the modules in [one JSON file](/guide/module-file/) instead.

## Enable one for a tenant {#enable}
```shell
cargo run -- tenant:module:enable acme invoicing
cargo run -- tenant:migrate --domain=acme.example.test
```

Enabling `invoicing` enables `inventory` too, because it requires it. The command records the choice. It does not create tables or add data, so run the migration next.

`tenant:module:disable` refuses while another enabled module needs the one you name. The tables and the data stay, so a tenant that comes back finds everything where it was.

## Two sets of migrations {#migrations}
| Set | Runs on | You register it in | Command |
|---|---|---|---|
| Central | The central database only | Your application's own migrations | `migrate --database=mysql` |
| Tenant | One tenant's database, for the modules it has | `ModuleMigrations` | `tenant:migrate --domain=…` |

`tenant:migrate --dry-run` lists what would run and writes nothing. Running it again applies only what is new. When a migration fails the command stops, and the ones before it stay applied. Correct the migration and run it again.

One tenant at a time is all there is today. Migrating every tenant with one command is [planned](/roadmap/#planned).

:::note
**Write data migrations so that a second run does no harm.** Laravel Rust 0.5.0 sends a query again when the connection drops, unless it is in a transaction. Check before you insert, or use the transaction form of a migration.
:::

## Seeders {#seeders}
Register a seeder for a module in `ModuleSeeders` and pass that to `MysqlTenancy::new`. Then:

```shell
cargo run -- tenant:seed --domain=acme.example.test --module=inventory
```

It runs once for each tenant and module, and prints `Already seeded: inventory` after that. The tenant has to be active and has to have the module.

A seeder gets a `SeedTarget`. Use `db::connection(target.connection())` to be sure of the database. It does not run in a transaction, so make it safe to repeat: use `upsert` or `first_or_create` on a unique column.

## Settings and events {#events}
{{state:settings-events}}

Settings are named text values that belong to one tenant. They are stored in the tenant's row in the central database.

```rust
let store = CentralSettingsStore::new("mysql");
let settings = TenantSettings::new(&store);
settings.set(scope, "invoice.footer", "Thanks for your business").await?;
let footer = settings.get(scope, "invoice.footer").await?;
```

Anyone who can read the central database can read them, so do not keep passwords there.

The crate sends an event when a tenant is created, activated, suspended or dropped, and when its maintenance starts or ends. The change has already happened by then, and a listener that fails does not undo it. Put work that must happen in a queued listener. If it needs the tenant's database, enter the tenant with `enter_tenant`, which refuses when the tenant has been replaced since.
