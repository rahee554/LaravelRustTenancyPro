title: Operations
description: Create, activate, suspend and delete tenants, and put a tenant in maintenance.

# Operations
> A tenant is created inactive, served while it is active, and deleted only after you have switched it off. These are the tasks in that life, and the commands for them.

Every command is run through your application, as `cargo run -- <command>` while you develop and `./app <command>` in production. The [command reference](/commands/) has all options.

## Create a tenant {#create}
{{state:lifecycle}}

```shell
cargo run -- tenant:create acme --domain=acme.example.com --database=tenant_acme
```

The id uses lower-case letters, digits, `_` and `-`, 64 characters at most. The command checks everything first. Then it reserves the tenant, creates the database, runs the core migrations and marks the tenant as finished. When a step fails, it removes what this run made and nothing else. If the command was interrupted, run it again: it goes on from where it was.

## The four states of a tenant {#states}
| State | Served | How it gets there |
|---|---|---|
| `active` | Yes | `tenant:activate` |
| `inactive` | No, 404 | `tenant:create` |
| `suspended` | No, 404 | `tenant:suspend` |
| `blocked` | No, 404 | Set by your own code |

```shell
cargo run -- tenant:suspend acme
cargo run -- tenant:activate acme
```

A running server remembers a tenant for up to `TENANCY_PRO_CACHE_TTL` seconds, 300 unless you change it. Until then it can go on serving a suspended tenant, or answer 404 for one you just activated. [How long a tenant is remembered](/guide/requests/#cache) says how to make it immediate.

Requests and jobs that are already running finish. The next job of a suspended tenant fails. Retry it after you activate the tenant.

## Look at your tenants {#look}
```shell
cargo run -- tenant:list
cargo run -- tenant:show acme
cargo run -- tenancy:check
cargo run -- tenancy:server-status
```

`tenancy:check` lists migrations and seeders that still have to run, for the central database and every tenant. `tenancy:server-status` pings the admin connection's server and ends with an error when it does not answer. For the other servers it only warns. All four only read.

## Maintenance {#maintenance}
{{state:maintenance}}

Maintenance answers 503 with your message and leaves the tenant's state alone. Use it for one tenant, for all, or for your central application:

```shell
cargo run -- tenant:maintenance on acme --confirm=acme --message="Back at 14:00" --retry-after=600
cargo run -- tenant:maintenance on --all --confirm=all
cargo run -- tenant:maintenance on --central --confirm=central
cargo run -- tenant:maintenance status
cargo run -- tenant:maintenance off acme
```

The command only stores the entry. Your application has to look at it, so connect it once:

```rust
let maintenance = MaintenanceCache::with_default_ttl(Arc::new(SqlMaintenanceStore::new("mysql")));

let resolution = InitializeTenancy::from_config(resolver, backend, loader, "X-Tenant", &config)
    .with_maintenance(maintenance.clone());

// Central routes that should close too
route.get("/dashboard", dashboard).middleware(CentralMaintenance::new(maintenance.clone()));
```

A running server notices a change within 30 seconds, or at once when you call `maintenance.invalidate()`. When the entries cannot be read, tenant requests get a 503. An unknown tenant still gets its 404.

## Delete a tenant {#delete}
{{state:scheduled-deletion}}

The safe way gives you time to change your mind:

```shell
cargo run -- tenant:suspend acme
cargo run -- tenant:schedule-drop acme --confirm=acme --days=30
```

Then let your scheduler run this once a day:

```shell
cargo run -- tenant:purge-due --execute
```

It backs each due tenant up and then drops its database and its record. When the backup fails, that tenant is not dropped and stays on the list. Without `--execute` the command shows what is due and deletes nothing.

To stop a deletion, run `tenant:schedule-drop acme --cancel`, or activate the tenant.

To delete at once, suspend the tenant and run `tenant:drop acme --confirm=acme`. **This makes no backup.** Both ways refuse an active tenant and the central database.
