title: Jobs, cache, files and mail
description: Keep queued jobs, cache keys, uploads, mail and rate limits apart for every tenant.

# Jobs, cache, files and mail
> A database per tenant keeps the tables apart. Everything else that holds a customer's data needs the tenant in its key, its folder or its name. These helpers put it there, and give an error when there is no tenant.

{{state:resources}}

| Resource | Kept apart by | What you do |
|---|---|---|
| Database queries | The tenant's connection | Nothing |
| Sessions | The `sessions` table in the tenant's database | `SESSION_DRIVER=database` |
| Cache | The cache tables in the tenant's database, or `TenantCache` | `CACHE_STORE=database` |
| Jobs | The tenant's id in the job | Add `TenantJob` to each job |
| Files | One folder or one bucket per tenant | Use `tenant_disk` |
| Mail | The tenant's own sender and server | Use `TenantMailers` |
| Rate limits | The tenant's id in the counter | Use `TenantThrottle` |
| Channels | The tenant's id in the channel name | Use `tenant_channel` |
| Logs | The tenant's id in every line | Nothing. The log is shared |

## Jobs {#jobs}
Give every tenant job the `TenantJob` middleware and five tries or more:

```rust
#[job(tries = 5)]
impl SendInvoice {
    fn middleware(&self) -> impl IntoMiddleware { TenantJob }

    async fn handle(self) -> laravel::Result<()> {
        // Queries run on the tenant's own connection here.
        Ok(())
    }
}
```

The tenant is written into the job when you dispatch it. The worker reads it, loads the tenant and opens its database before `handle` runs. A job without a tenant, or for one that is unknown or not active, fails and never runs.

The framework gives a job **one** try. When all connections are in use or the tenant cannot be looked up, `TenantJob` puts the job back in the queue, and that uses a try. With one try the job is lost at that moment.

The worker needs a `TenantJobRuntime`. The provider does not register one:

```rust
let runtime = TenantJobRuntime::new(loader, tenancy.pools().clone(), tenancy.settings())
    .with_engine(tenancy.engine().clone());
```

Also keep to these rules:
- Set `DB_QUEUE_CONNECTION` to the name of the central connection. Without it, a job sent from a tenant's request lands in the tenant's database, where no worker looks.
- Put keys in a job, not models.
- For a job that must be unique, build the id with `queue::tenant_unique_id`. The framework's own id has no tenant in it, so one tenant's job could stop another's.
- Use `laravel::task::spawn` for work after the response, never `tokio::spawn`, which loses the tenant.

{{state:queue-worker}}

## Cache {#cache}
With `CACHE_STORE=database`, and `DB_CACHE_CONNECTION` and `DB_CACHE_LOCK_CONNECTION` unset, the cache is in each tenant's own database. Add the tables to the `core` migrations:

```rust src/tenant_migrations/core/2026_01_01_000002_create_cache_tables.rs
laravel::cache::tables!();
```

`memory`, the framework's default, and `redis` are shared by all tenants. To use a shared store, go through `TenantCache`, which puts the tenant in every key:

```rust
let cache = TenantCache::new(&backend, &scope);
cache.get("report").await?;
cache.clear().await?; // this tenant's entries only
```

Never call `flush` on a shared store: it empties the cache of every tenant. Rows that have expired in a tenant's cache tables are not cleaned on a schedule yet.

## Files {#files}
```rust
let disk = tenant_disk(&manager, &context, &StorageSettings::local())?;
disk.put("invoices/2026-01.pdf", bytes).await?;
```

Each tenant has its own folder, or its own S3 bucket with its own keys. A path that tries to leave the folder is refused. For S3 without keys of its own the disk is not built, because the server's keys could open every bucket.

Send a file from a tenant route with a download response. Do not put tenant files on a public disk. Which folder is used is changing at the moment: see [one folder per tenant](/backup/#folder).

## Mail {#mail}
{{state:mail}}

The framework has one mail configuration for the whole application. `TenantMailers` holds a sender and server settings for each tenant, and refuses a tenant that has none or is not active. You write the part that sends, a `MailSink`, with the mail service you use. No sending code comes with the crate.

`queue_tenant_mail` puts a message in the queue. The tenant and the message are sealed together with your `APP_KEY`, so a message cannot be moved to another tenant. The worker needs a `TenantMailService` next to the job runtime.

## Rate and sign-in limits {#limits}
The framework's own `Throttle` and sign-in throttle count without the tenant. On a shared cache one tenant can use up another's limit, and a good sign-in on one resets the count on another. Use these instead:

```rust
// On a tenant route
.middleware(TenantThrottle::new("messages", Throttle::per_minute(60)))

// Before you check a password
let key = tenant_login_key(&request, &email).or_abort(404)?;
rate_limit::attempt(&key, Limit::per_minute(5)).await??;
auth.attempt(&email, &password).await?;
rate_limit::clear(&key).await?;
```

## Channels {#channels}
Name a tenant's broadcast channel with `tenant_channel(&scope, "orders")`. The result is `tenant.acme.orders`. Decide who may listen with `authorize_channel`, which refuses a visitor of another tenant. Use private or presence channels only. Anyone can listen to a public one.

## Logs {#logs}
All tenants write to the same log. Lines written for a tenant carry its id, so you can filter on it. Values held in `Secret` print as `[redacted]`.
