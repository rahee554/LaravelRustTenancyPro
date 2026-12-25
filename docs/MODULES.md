# Modules: one application, different tables for each kind of tenant

You build one application. A shop, a pharmacy and a workshop all use it. The pharmacy needs an expiry date on its products. The shop does not. The workshop needs repair jobs and no invoices.

You write this down in one JSON file:

- which **modules** your application has,
- which **migrations** and default data belong to each module,
- which **types of tenant** you have, and which modules each type gets.

Each tenant then gets only its own tables and columns. You do not write any selection code.

The file names things. Rust defines them: your migrations and seeders stay normal Laravel Rust code. The file holds no passwords and no tenant names.

- [The words](#the-words)
- [The complete example](#the-complete-example)
- [Step by step: from an empty application to two different tenants](#step-by-step-from-an-empty-application-to-two-different-tenants)
- [Add a column for one type later](#add-a-column-for-one-type-later)
- [Change a tenant's type](#change-a-tenants-type)
- [Give one tenant more or less than its type](#give-one-tenant-more-or-less-than-its-type)
- [Ask in your code which modules a tenant has](#ask-in-your-code-which-modules-a-tenant-has)
- [What happens when I change the file](#what-happens-when-i-change-the-file)
- [Every field](#every-field)
- [Every command](#every-command)
- [The rules for order](#the-rules-for-order)
- [Common errors](#common-errors)
- [Limits](#limits)

## The words

| Word | Meaning |
|---|---|
| Module | A part of your application with its own tables, such as `sales`. |
| `core` | The module every tenant has. You do not turn it on. |
| Migration | A Rust file that makes or changes a table. |
| Tenant type | A kind of customer, such as `pharmacy`. It is a list of modules. |
| Exception | One tenant has a module more, or a module less, than its type. |

## The complete example

This file has seven modules and three types. The tests of this package run exactly this file (`tests/fixtures/erp/modules.json`).

<!-- modules.json -->
```json
{
  "version": 1,
  "modules": {
    "core": {
      "migrations": ["create_sessions_table", "create_customers_table"]
    },
    "activity": {
      "label": "Activity log",
      "rule": "always",
      "migrations": ["create_activity_log_table"]
    },
    "inventory": {
      "label": "Stock",
      "migrations": ["create_units_table", "create_products_table"],
      "seeders": ["UnitsSeeder"]
    },
    "sales": {
      "label": "Sales",
      "needs": ["inventory"],
      "migrations": [
        "create_invoices_table",
        "create_invoice_lines_table",
        { "name": "add_batch_no_to_invoice_lines_table", "with": ["pharmacy"] }
      ]
    },
    "loyalty": {
      "label": "Loyalty points",
      "needs": ["sales"],
      "rule": "default",
      "migrations": ["create_loyalty_points_table"]
    },
    "repairs": {
      "label": "Repairs",
      "migrations": ["create_repair_jobs_table"]
    },
    "pharmacy": {
      "label": "Pharmacy",
      "needs": ["inventory"],
      "migrations": ["add_expires_on_to_products_table"]
    }
  },
  "tenant_types": {
    "shop": { "label": "Shop", "modules": ["sales"] },
    "pharmacy": { "label": "Pharmacy", "modules": ["sales", "pharmacy"] },
    "workshop": { "label": "Workshop", "modules": ["inventory", "repairs"] }
  }
}
```

What it shows:

- **Default data.** `UnitsSeeder` belongs to `inventory`. It runs once for each tenant that has stock.
- **A column for one type only.** `add_expires_on_to_products_table` is in the module `pharmacy`. Only a tenant with that module gets the column `products.expires_on`.
- **A migration that needs two modules.** `add_batch_no_to_invoice_lines_table` is in `sales`, `with` `pharmacy`. It runs only when both are on, whichever you turn on last.
- **A module for everybody.** `activity` has the rule `always`.

What each type gets, checked by the tests in real databases:

| Table or column | Shop | Pharmacy | Workshop |
|---|---|---|---|
| `sessions`, `customers`, `activity_log` | yes | yes | yes |
| `units`, `products` | yes | yes | yes |
| `invoices`, `invoice_lines` | yes | yes | no |
| `products.expires_on` | no | yes | no |
| `invoice_lines.batch_no` | no | yes | no |
| `repair_jobs` | no | no | yes |

## Step by step: from an empty application to two different tenants

You need an application with this package installed and a central database. If you do not have that yet, do steps 1 to 5 of [AGENT-SETUP.md](AGENT-SETUP.md) first.

### 1. Write the migrations

Put every tenant migration in one folder, for example `src/tenant_migrations/`. The name of a file starts with its date.

```
src/tenant_migrations/
  2026_01_10_000001_create_sessions_table.rs
  2026_01_10_000002_create_customers_table.rs
  2026_01_12_000001_create_activity_log_table.rs
  2026_01_15_000001_create_units_table.rs
  2026_01_15_000002_create_products_table.rs
  2026_01_20_000001_create_invoices_table.rs
  2026_01_20_000002_create_invoice_lines_table.rs
  2026_02_03_000001_create_loyalty_points_table.rs
  2026_02_10_000001_create_repair_jobs_table.rs
  2026_03_01_000001_add_expires_on_to_products_table.rs
  2026_03_02_000001_add_batch_no_to_invoice_lines_table.rs
```

The first one is one line. With `SESSION_DRIVER=database`, every tenant needs this table:

```rust
laravel::session::table!();
```

A table:

```rust
use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("products", define).await
}

fn define(table: &mut Blueprint) {
    table.id();
    table.string("name");
    table.big_integer("unit_id");
}
```

A column that only some tenants need is a migration of its own:

```rust
use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().alter("products", define).await
}

fn define(table: &mut Blueprint) {
    table.date("expires_on").nullable();
}
```

Make such a column nullable, or give it a default. The table may already hold rows when the column arrives.

### 2. Write `modules.json`

Put it beside `Cargo.toml`. Use the example above. A migration is named by its file name without `.rs`. You may leave the date out while the rest of the name is unique.

### 3. Hand both to the package

In the file that builds your tenancy (`src/tenancy.rs`), replace the catalog, the migrations and the seeders by one call:

```rust
use std::sync::Arc;

use laravel::db::{self, Values, col};
use laravel_rust_tenancy_pro::seeding::{ModuleSeeders, SeedFuture, SeedTarget};
use laravel_rust_tenancy_pro::{AppModules, BackendError};

laravel::db::migrations!(pub fn tenant_migrations = "src/tenant_migrations");

fn units(_: SeedTarget) -> SeedFuture {
    Box::pin(async {
        let failed = |_: laravel::Error| BackendError::new("adding the units");
        for name in ["piece", "box", "hour"] {
            let there = db::table("units").filter(col("name").eq(name)).count();
            if there.await.map_err(failed)? == 0 {
                let row = Values::new().set("name", name);
                db::table("units").insert(row).await.map_err(failed)?;
            }
        }
        Ok(())
    })
}

fn modules() -> Result<AppModules, laravel_rust_tenancy_pro::ModuleFileError> {
    AppModules::from_json(
        include_str!("../modules.json"),
        tenant_migrations(),
        ModuleSeeders::new().register("UnitsSeeder", Arc::new(units)),
    )
}
```

`include_str!` puts the file into your program. So the file and the migrations always fit together. A changed file needs a new build.

Then give the three parts to your stack. Pass the error on with `?`, so that a wrong file stops the start.

| Tenants on | Code |
|---|---|
| MySQL, MariaDB | `let m = modules()?;` `MysqlTenancy::new(settings, m.catalog, m.migrations, m.seeders)` |
| PostgreSQL | `let m = modules()?;` `PostgresTenancy::new(settings, m.catalog, m.migrations).with_seeders(m.seeders)` |
| SQLite | `TenancyModules::from(modules()?).with_backend()` |
| Your own backend | `TenancyModules::from(modules()?)`, and build each tenant's set with `ModuleMigrations::for_tenant` |

### 4. Check the file

```
cargo run -- tenant:module:check
```
```
OK: 7 modules, 11 migrations, 3 tenant types.
```

This reads no database, so you can run it in CI. A mistake is named, with what to write instead.

See what a type gives:

```
cargo run -- tenant:module:show --type=pharmacy
```

### 5. Prepare the central database

```
cargo run -- migrate --database=mysql
```

Use the name of your central connection. This makes the tables that keep each tenant's type and exceptions.

### 6. Create two tenants

```
cargo run -- tenant:create corner-shop --domain=shop.example.com --type=shop
cargo run -- tenant:create city-pharmacy --domain=pharmacy.example.com --type=pharmacy
```

Each command makes the tenant's database and runs its migrations. A wrong type creates nothing.

`tenant:create` makes databases on MySQL, MariaDB and PostgreSQL. For SQLite tenants use the Admin Console (Tenants, New tenant), or register a `TenantAdmin` of your own.

### 7. Look at the difference

```
cargo run -- tenant:module:show corner-shop
cargo run -- tenant:module:show city-pharmacy
```

You see each module, why the tenant has it, and each migration with `(done)` or `(waiting)`. In the database, `products` of `city-pharmacy` has the column `expires_on`. The one of `corner-shop` does not.

### 8. Add the default data

```
cargo run -- tenant:activate corner-shop
cargo run -- tenant:seed --domain=shop.example.com --module=inventory
```

The tenant must be active. A second run says `Already seeded: inventory` and adds nothing.

Write a seeder so that it may run again after a crash: look for a row before you insert it, as `units` does above.

## Add a column for one type later

Pharmacies now need the temperature at which a product is stored.

1. Write the migration `2026_05_04_000001_add_storage_temp_to_products_table.rs`. Use today's date, so that it runs after the ones before it.
2. Add its name to the module `pharmacy`:
   ```json
   "migrations": ["add_expires_on_to_products_table", "add_storage_temp_to_products_table"]
   ```
3. Run `tenant:module:check`.
4. Deploy. Then see who waits for it, and migrate those tenants:
   ```
   cargo run -- tenant:module:plan
   cargo run -- tenant:migrate --domain=pharmacy.example.com
   ```

Tenants without `pharmacy` never get the column.

If the column belongs to a table of **another** module that a tenant may not have, name that module in `with`. The table `invoice_lines` belongs to `sales`, so a pharmacy column in it needs both:

```json
{ "name": "add_batch_no_to_invoice_lines_table", "with": ["pharmacy"] }
```

If **only one type** should have a column and no module fits, make a small module for it and add that module to the type.

## Change a tenant's type

Look at the plan first. Nothing is changed:

```
cargo run -- tenant:module:type city-workshop shop
```
```
Type of city-workshop: workshop -> shop
Turns on: sales
Stays on, though not from the new type: repairs
Nothing was changed. Give --save to change it.
```

Then do it:

```
cargo run -- tenant:module:type city-workshop shop --save
cargo run -- tenant:migrate --domain=workshop.example.com
```

- A change of type **only adds**. It drops no table and no column.
- A module that the new type does not have stays on. Turn it off yourself if you want: `tenant:module:disable city-workshop repairs`. Its data stays in the database.
- A module that you turned off for this tenant stays off.
- If the tenant changed between the plan and the save, the command stops and changes nothing.

In the Admin Console: open the tenant, then Modules. Choose the other type to see its plan, then Change type.

A tenant without a type works as before. Its modules are the ones you turned on. You can give it a type at any time with the same command.

## Give one tenant more or less than its type

```
cargo run -- tenant:module:enable corner-shop repairs
cargo run -- tenant:module:disable city-pharmacy pharmacy
```

Run `tenant:migrate` after turning a module on.

Both are exceptions. They stay when you change the file, apply the plan or set the type again. `tenant:module:show` and the tenant's Modules page list them:

- **More:** the module is on, but not from the type.
- **Less:** the module was turned off for this tenant. It stays off until somebody turns it on again. Modules that need it stay off too.

A module with the rule `always` cannot be turned off.

## Ask in your code which modules a tenant has

A shop has no column `expires_on`. Code that reads it would fail there. So ask first.

**Whole routes.** A tenant without the module gets 404, as if the page did not exist:

```rust
route.middleware(ModuleGate::new("pharmacy")?).group(|route| {
    route.get("/expiring", expiring);
});
```

`ModuleGate` is in `laravel_rust_tenancy_pro::visibility`. It must stand inside your tenant routes, where the tenant is known. It never opens by mistake: without a tenant or without registered modules it answers 404, and when the modules cannot be read the request fails with an error.

**In code**, in a request, a job or `within_tenant`:

```rust
use laravel_rust_tenancy_pro::module_store::current_modules;

if current_modules().await?.allows("pharmacy") {
    // the column `expires_on` belongs to this tenant
}
```

For another tenant there is `modules_of(&tenant_id)`. Both read the central database at each call, so ask once and keep the answer. An unknown tenant is an error, never an empty list.

A module can be on while its migrations still wait. Run `tenant:migrate` right after you turn a module on.

## What happens when I change the file

Nothing happens to a tenant by itself. After a deploy, this command lists what is different for each tenant. It changes nothing:

```
cargo run -- tenant:module:plan
```

| You change | What happens to tenants you already have |
|---|---|
| A new migration in a module | It waits for every tenant with that module. The plan lists it. `tenant:migrate` runs it. |
| A module added to a type | The tenants of that type do **not** get it by themselves. The plan says `Missing modules`. `tenant:module:plan --save` turns it on for all of them, except where it was turned off for one tenant. Then migrate. |
| A module taken out of a type | Tenants keep it. It is now an exception, "more than its type". |
| A module's rule changed to `always` | Tenants without it are listed as missing it. `--save` turns it on. |
| A migration moved to another module | A tenant that ran it never runs it again, because the database remembers it by name. A tenant that gets it only now runs it once. Do not rename the file. |
| A migration removed | It stays recorded and its table stays. The plan lists it as "Done and not expected now". |
| A module removed | A tenant that has it is listed as `PROBLEM`. **It gets no migrations at all** until you turn the module off there: `tenant:module:disable <id> <module>`. Its tables stay. |
| A type removed | Its tenants keep their modules and are listed as `PROBLEM`. Give them another type. |
| A `needs` added | A tenant with the module has the needed one too from now on, and gets its migrations. |
| A seeder added to a module | New tenants get it. Tenants whose default data for this module was added before do **not**: that is remembered for the whole module. Add the rows in a migration instead. |

The plan ends with an error (exit code 1) when a tenant has a `PROBLEM`. So a deploy script can stop there.

The start of the application checks the file, but not the tenants: it does not read your databases for this.

### The file and the console

Modules, migrations and types come only from the file. The console cannot change them.

An owner can change a module's **rule** in the console. That is stored in the central database and wins over the file. The Modules page then says "changed here; the file says: ...". The button "Use the file's rules" goes back.

## Every field

| Field | Where | Must | Meaning |
|---|---|---|---|
| `version` | top | yes | Always `1`. |
| `modules` | top | yes | One entry for each module. The key uses small letters, digits, `_` and `-`, at most 64. |
| `tenant_types` | top | no | One entry for each type. The key follows the same rule. |
| `label` | module, type | no | The name people read in the console. At most 60 characters. Without it they see the key. |
| `needs` | module | no | Modules this one cannot work without. They are turned on with it and cannot be turned off before it. |
| `rule` | module | no | `"always"`: every tenant has it. `"default"`: ticked for a new tenant **without a type**. `"request"`: only when a type or a person asks for it. Without the field: `"request"`. |
| `migrations` | module | no | Its migrations, in the order of their names. |
| `seeders` | module | no | Its default data: the names you gave to `ModuleSeeders::register`. They run in this order. |
| `name` | migration | with `with` | The migration, when it needs other modules too. |
| `with` | migration | with `name` | The other modules that must be on. At least one. |
| `modules` | type | yes | The modules of the type. What they need comes with them. The list may be empty. |

`core` may have `label`, `migrations` and `seeders`. It takes no `needs` and no `rule`, and you never list it in a type or in `with`.

## Every command

| Command | What it does |
|---|---|
| `tenant:module:check` | Checks the file. Reads no database. |
| `tenant:module:show <id>` | The tenant's type, modules, why it has each one, migrations, what is missing. |
| `tenant:module:show --type=<type>` | The modules and migrations a type gives. |
| `tenant:module:plan [<id>] [--save] [--by=<name>]` | What each tenant lacks after a change. `--save` turns the missing modules on. It never turns one off and does not migrate. |
| `tenant:module:type <id> <type> [--save] [--by=<name>]` | Shows what a type would add. `--save` stores it. |
| `tenant:module:enable <id> <module>` | Turns one module on, with what it needs. |
| `tenant:module:disable <id> <module>` | Turns one module off. The data stays. |
| `tenant:create <id> --domain=<host> --type=<type>` | A new tenant with the modules of a type. Without `--type`: the modules with the rule `default` or `always`. |
| `tenant:migrate --domain=<host>` | Runs what waits for one tenant. |
| `tenant:migrate-status [<id>]` | Lists what waits. |
| `tenant:seed --domain=<host> --module=<module>` | Adds a module's default data once. |

## The rules for order

The framework runs migrations **in the order of their names**, so in the order of their dates. The place in the file does not change that. A new tenant and an old tenant run the same order.

The file is checked for it:

- The list of a module must be in the order of the names.
- A migration with `with` must be dated after the first migration of each module it names.

A module that needs another one should have later dates than it. The check cannot refuse the opposite, because you may add a need later. `tenant:module:check` prints a `Note:` for it. Read it: the older migration must not use a table of the newer module.

A module can be turned on for a tenant years later. Its old migrations then run after newer ones of other modules. So do not rename or drop a column that a migration of another module uses.

## Common errors

Every message starts with `module file:`.

| Message | Fix |
|---|---|
| ``no module names the migration `...` `` | You added a file and did not list it. Add the name to a module. |
| ``module `x` names the migration `...`, which the application does not have`` | The name is misspelled, or the file is not in the folder. Write the file name without `.rs`. |
| ``the migration `...` is named twice`` | Keep it in one module. If it needs two modules, use `with`. |
| ``can be any of ...; write the whole name`` | Two files have the same name after the date. Write the name with the date. |
| ``lists `a` before `b`, but migrations run in the order of their names`` | Swap the two names in the list. If the file has not run anywhere yet, you can give it a later date instead. |
| ``is `with` the module `x`, but runs before that module's first migration`` | Give the migration a later date, if it has not run anywhere yet. |
| ``names the module `...`, which is not in the file`` | A misspelled module in `needs`, `with` or a type. The message lists the right ones. |
| `` `needs` goes in a circle`` | Two modules need each other. Take one `needs` out, or make them one module. |
| ``unknown field `...` `` | A misspelled field. The message lists the right ones and the line. |
| ``stands here twice`` | The same key twice in one object. JSON would silently keep only one. |
| `` `version` is 2, and this crate reads version 1`` | The file is for a newer version of the package. Update the package. |
| ``names the seeder `...`, which the application does not register`` | Register it with `ModuleSeeders::new().register("...", ..)`, with the same name. |

Other problems:

| You see | Fix |
|---|---|
| `There is no tenant type ...` at `tenant:create` | The message lists the types. Nothing was created. |
| An error about the table `tenant_types` | Run `migrate` on the central database. |
| `PROBLEM: has the module ...` in the plan | You removed a module that this tenant has. Turn it off there: `tenant:module:disable`. |
| `the tenant's modules or the rules changed since the plan was shown` | Somebody changed the tenant meanwhile. Run the command again and read the new plan. |
| A page answers 500 with "unknown column" for some tenants | The code reads a column of a module that the tenant lacks. Ask first, see [above](#ask-in-your-code-which-modules-a-tenant-has). |
| A page answers 404 for one tenant only | Its `ModuleGate` module is off for this tenant. See `tenant:module:show`. |

## Limits

- A changed file needs a new build and a deploy.
- Turning a module off never removes its tables.
- With MySQL and PostgreSQL tenants in one application, both stacks must get the same `AppModules`. Clone it.
- To undo a migration, write a new one.
- The Rust way (`ModuleCatalog`, `ModuleMigrations::register`) still works. Use one of the two. A label, a rule and types can be given there as well: `ModuleSpec::label`, `ModuleSpec::start`, `ModuleCatalog::with_types`.
