title: Different tables for each kind of tenant
description: Describe your modules and types of tenant in one JSON file, so that each customer gets only the tables and columns it needs.

# Different tables for each kind of tenant
> One application, different customers. A shop gets sales tables, a pharmacy also gets expiry dates, a workshop gets repairs. You write it down in one JSON file.

{{state:module-file}}

## The file {#file}
Put `modules.json` beside `Cargo.toml`. It names your modules, the migrations and starting data of each one, and your types of tenant.

```json modules.json
{
  "version": 1,
  "modules": {
    "core": { "migrations": ["create_sessions_table", "create_customers_table"] },
    "inventory": {
      "label": "Stock",
      "migrations": ["create_units_table", "create_products_table"],
      "seeders": ["UnitsSeeder"]
    },
    "sales": {
      "needs": ["inventory"],
      "migrations": [
        "create_invoices_table",
        "create_invoice_lines_table",
        { "name": "add_batch_no_to_invoice_lines_table", "with": ["pharmacy"] }
      ]
    },
    "repairs": { "migrations": ["create_repair_jobs_table"] },
    "pharmacy": {
      "needs": ["inventory"],
      "migrations": ["add_expires_on_to_products_table"]
    }
  },
  "tenant_types": {
    "shop": { "modules": ["sales"] },
    "pharmacy": { "modules": ["sales", "pharmacy"] },
    "workshop": { "modules": ["inventory", "repairs"] }
  }
}
```

The migrations stay normal Laravel Rust files. The file only says who gets them.

| Table or column | Shop | Pharmacy | Workshop |
|---|---|---|---|
| `products` | yes | yes | yes |
| `invoices`, `invoice_lines` | yes | yes | no |
| `products.expires_on` | no | yes | no |
| `invoice_lines.batch_no` | no | yes | no |
| `repair_jobs` | no | no | yes |

## A column for some tenants only {#columns}
Make the column a migration of its own, and list it in the module that needs it. Here `products.expires_on` belongs to `pharmacy`.

When the column needs two modules, use `with`. `invoice_lines.batch_no` is in `sales`, `with` `pharmacy`: it arrives when both are on, whichever you turn on last.

Make such a column nullable or give it a default, because the table may already hold rows.

## Use it in your application {#use}
```rust src/tenancy.rs
laravel::db::migrations!(pub fn tenant_migrations = "src/tenant_migrations");

let modules = AppModules::from_json(
    include_str!("../modules.json"),
    tenant_migrations(),
    ModuleSeeders::new().register("UnitsSeeder", Arc::new(units)),
)?;
```

Give `modules.catalog`, `modules.migrations` and `modules.seeders` to `MysqlTenancy::new`. A file with a mistake stops the start and names what to write instead. Check it without a database, for example in CI:

```shell
cargo run -- tenant:module:check
```

## Create tenants of a type {#create}
```shell
cargo run -- tenant:create corner-shop --domain=shop.example.test --type=shop
cargo run -- tenant:create city-pharmacy --domain=pharmacy.example.test --type=pharmacy
cargo run -- tenant:module:show city-pharmacy
```

The last command lists each module, why the tenant has it, and which migrations are done or waiting.

## Change the file later {#change}
Nothing happens to a tenant by itself. After a deploy, see what each one is missing before anything changes:

```shell
cargo run -- tenant:module:plan
cargo run -- tenant:module:plan --save
```

The first command only reads. The second turns the missing modules on. Then run `tenant:migrate` for those tenants.

A change of type only adds. No command here drops a table or a column.

## Ask in your code {#ask}
A shop has no `products.expires_on`, so code that reads it must ask first.

```rust
if current_modules().await?.allows("pharmacy") {
    // the column belongs to this tenant
}
```

For whole routes use `ModuleGate::new("pharmacy")`. A tenant without the module gets 404.

Every field, command and error message is explained in the [complete guide](repo:docs/MODULES.md).
