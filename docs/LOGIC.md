# How laravel-rust-tenancy-pro works

Each tenant has its own database, and the central database only knows which tenant owns which domain and which modules it has enabled. A request is first matched to a tenant, and a tenant that cannot be matched or is not active is refused, never sent to the central database. Only then is the request run on that tenant's connection.

**Status (checked against `src/` on 2026-12-21):** the pieces below exist in `src/` and have unit tests. The resolver step (`InitializeTenancy`) puts a tenant into a running request when you build the provider with `with_http`. With the `mysql` feature the crate ships `MysqlBackend`, `MysqlTenantAdmin` and a loader (`src/mysql/`); otherwise reading the central database is application code (`TenancyBackend`, `TenantLoader`). Live runs are listed in [TEST-COVERAGE.md](TEST-COVERAGE.md): MariaDB 10.4 and MySQL 8.4.13 (2026-12-24 and 2026-12-25), PostgreSQL 16 (2026-12-21). `examples/basic` ran once with SQLite tenants (its README holds the output). Each flow says which part is yours.

**Flows:** [Boot](#flow-1-application-boot) · [Request](#flow-2-handling-a-request) · [tenant:migrate](#flow-3-migrating-one-tenant) · [Create and drop](#flow-4-creating-activating-and-dropping-a-tenant) · [Queue](#flow-5-a-queued-job) · [Impersonation](#flow-6-impersonation-and-login-handoff) · [Rules](#rules-and-invariants) · [States](#states-and-lifecycles) · [Errors](#errors-and-retries) · [Concurrency](#concurrency)

## Flow 1: Application boot
**Starts when:** the application starts with `TenancyServiceProvider` in its provider list. **Ends with:** the application runs, or stops with the problem list.

1. `config` discovers the `TENANCY_PRO_*` settings for this crate (`src/provider.rs`, `src/config.rs`).
2. `register` adds the central migrations (`tenants`, `domains`, `tenant_modules`), the console commands (`src/commands.rs`, `src/commands/`: migrate, check, seed, create, list, show, drop, migrate-status, activate, suspend, backup, restore, schedule-drop, purge-due and the three `tenancy:server-*` commands), the tenancy middleware in front of the `web` and `api` groups (the 404 refusal unless `with_http` was used) and the session guard (`src/provider.rs`, `src/session/`).
3. `boot` reads `TenancyConfig`, calls `problems()` and adds the session-setting problems (`session::boot_problems`; warnings instead of errors when strict mode is off). Any problem stops the application with all problems joined by `; ` (`src/provider.rs`).
4. Pool limits are checked when a `TenantConnection` is built from config (`src/pool/limits.rs`). No database is contacted at boot.

```mermaid
sequenceDiagram
  participant App as Application
  participant P as TenancyServiceProvider
  participant C as TenancyConfig
  App->>P: config (discover TENANCY_PRO_*)
  App->>P: register (central migrations, commands, middleware groups)
  App->>P: boot
  P->>C: problems()
  alt problems found
    P-->>App: error, application does not start
  else none
    P-->>App: Ok
  end
```

## Flow 2: Handling a request
**Starts when:** an HTTP request arrives. **Ends with:** a response from the tenant's database, or a refusal (404, 503 or 500).

0. If `TENANCY_PRO_ENABLED` is off, every route in the `web` and `api` groups answers 404 before any lookup, central routes included. Routes registered with `Routing::routes` still answer (`src/provider.rs:139-151`, `src/middleware/resolution.rs:251`).
1. The host is normalized into a `Domain` (lowercase, no port, no trailing dot, IDN to punycode). Invalid hosts are refused (`src/domain/normalize.rs`).
2. The resolver chooses a tenant key from the request. The built-in strategies are domain, subdomain, path, header, query and origin (`src/resolver.rs`). The strategy is chosen by your code with `resolver::build` (`TenancyConfig::resolver_kind` reads `TENANCY_PRO_RESOLVER`). The header, query and origin keys are honoured only when the direct peer (`ConnectInfo<SocketAddr>`, `src/middleware/resolution.rs`) is a configured trusted proxy; a missing or untrusted peer is refused.
3. For a domain key, the registry returns the tenant: a cache hit, or on a miss `TenancyBackend::tenant_for_domain` followed by `TenantLoader::load`. A loader that returns a different tenant than asked for is treated as unknown (`src/registry.rs`, `src/middleware/resolution/lookup.rs`). An id key (path, header, query) is not cached: it goes straight to `TenantLoader::load`, and a non-active tenant is refused there. A failed lookup is refused and never cached.
4. `InitializeTenancy` (`src/middleware/resolution.rs`) puts a `TenantContext` into the request or answers the canonical 404, and adds the tenant `Vary` and `Cache-Control` headers to either response. `TenantConnection` then refuses a request with no tenant, or a tenant whose status is not `active` (`src/middleware/routing.rs`).
5. The middleware leases a pool for the tenant from the shared budget. It registers the connection name `tenant:<id>` if the pool is new (`src/middleware/layer.rs`, `src/pool/`).
6. The rest of the stack runs inside `laravel::db::using_connection("tenant:<id>", ...)`, so default-connection queries go to the tenant database. The lease is kept until the response is ready (`src/middleware/layer.rs`).

```mermaid
sequenceDiagram
  participant C as Client
  participant M as TenantConnection middleware
  participant R as Registry (cache)
  participant L as Central loader (application)
  participant P as Pool budget
  participant H as Handler
  C->>M: GET / (Host: shop.example.com)
  M->>R: lookup(domain)
  alt cache miss
    R->>L: load by domain
    L-->>R: tenant or none
  end
  R-->>M: tenant (or none, negative cached)
  alt no tenant, or status not active
    M-->>C: 404
  else active tenant
    M->>P: acquire(tenant)
    alt budget full or settings changed
      M-->>C: 503 tenant connections are busy
    else lease granted
      M->>H: run inside using_connection("tenant:<id>")
      H-->>C: response from tenant database
    end
  end
```

## Flow 3: Migrating one tenant
**Starts when:** `tenant:migrate --domain=<host>` runs. **Ends with:** the pending migrations of that tenant are recorded, or the command stops with an error.

1. The host is parsed. An invalid host stops the command (`src/ops.rs`).
2. The backend looks up the tenant that owns the domain. No owner stops the command. It never falls back to the central database (`src/ops.rs`).
3. The expected migrations are only those of the tenant's enabled modules (D-001, `src/plan.rs`, `src/laravel.rs`).
4. Pending = expected minus recorded. With `--dry-run` the list is printed and nothing is written (`src/commands.rs`, `src/ops.rs`).
5. Otherwise the backend runs and records exactly the pending migrations (`TenancyBackend::apply_migrations`, `src/backend.rs`).

The backend comes from the application: `MysqlBackend` (feature `mysql`, `src/mysql/backend.rs`) or the test double `src/fake_backend.rs`. With none registered the command fails with the container's error (`src/commands.rs`). The MySQL run is not recorded against a live server.

## Flow 4: Creating, activating and dropping a tenant
**Starts when:** `tenant:create`, `tenant:activate`, `tenant:suspend` or `tenant:drop` runs. **Ends with:** the change is recorded, or a refusal that wrote nothing.

1. `tenant:create` validates everything first, then (ADR-0008, `src/ops/admin/provision.rs`): `reserve` the row (inactive, provisioning), create the database, migrate it, `finish_create` (with the opt-in limited MySQL user, ADR-0005, then clearing the marker). A failure rolls back in reverse, and only what this call made. When the last step fails and the row cannot be read either, the tenant may be finished: nothing is dropped, and the error says so. An interrupted run is resumed by the same command.
2. `tenant:activate` and `tenant:suspend` (`src/ops/admin/status.rs`) read the row, refuse an unknown tenant, the central database row, and activating a tenant whose create has not finished. One conditional `UPDATE` writes the new status, then a lifecycle event is sent. The same status again writes nothing. The request cache is not touched: servers see the change when the cache entry expires, or at once if the application calls `registry().invalidate_tenant`.
3. `tenant:drop` without `--now` drops nothing and names the scheduled deletion. With it, it needs `--confirm=<id>`, a tenant that is not active and a database that is not the central one; then it makes a backup (unless `--no-backup`; a failed backup stops here), holds the tenant's lock until the drop has returned, so no restore runs beside it, and drops the database (and the generated user) and the record (`src/ops/admin.rs`, `src/mysql/admin/remove.rs`). The application invalidates the cache entry.

## Flow 5: A queued job
**Starts when:** a request dispatches a job. **Ends with:** the job runs in its own tenant's context, or fails.

1. On dispatch the tenant id of the request is stamped into the job payload (`TenantStamp`, `src/queue/`).
2. The worker reads the stamp. A missing or invalid id fails the job (`src/queue/tenant_job.rs`).
3. The crate-private `restore_tenant` loads the tenant through the application's loader and refuses an unknown or not active tenant (per `JobPolicy`: fail by default) and a loader that returns another id. Application code reaches it through `run_in_tenant` or the framework worker, not directly.
4. The job body receives only that tenant's `TenantContext`. A job from the queue of one tenant that carries another's marker is refused (`QueueMismatch`).

## Flow 6: Impersonation and login handoff
**Starts when:** the central application issues a token. **Ends with:** a user signed in on the tenant, or a refusal.

1. The central application gets an `AdminAuthorization` from `AdminAuthorization::central_admin`, which refuses off a central domain or with an empty actor or user, then asks the application's own central-admin policy (`src/impersonation/authorization.rs`). `IssueRequest::new` requires that witness, so no token exists without the policy approving it; the approved actor becomes the row's `started_by`. It then issues a one-time token for a freshly loaded, servable tenant, the approved user and a session guard. Lifetime is 60 seconds by default and 15 minutes at most. Only a hash of the secret is stored (`src/impersonation.rs`, `src/impersonation/token.rs`).
2. The tenant's consume route reads the row by selector, verifies the secret, and `accept` returns the first refusal or an `Accepted` token, in a fixed order (central domain, no tenant, tenant not servable, malformed or unknown token, wrong secret, purpose, tenant, guard, database, redirect, already used, expired: `src/impersonation/decide.rs`, `src/impersonation/redeem.rs`). The caller marks the row used with one conditional update (not used yet, not expired), so of two racing requests one wins. That update runs in a transaction, and its error is passed on as a failure: outside a transaction, laravel-rust 0.5.0 sends a query again after a lost connection, and the repeated update would report a valid first use as already used.
3. `finalize_redeem` takes the accepted token, whether the update changed a row, and the application's audit sink. It writes the start record and returns the `SignIn` (user, guard, redirect) only if the sink succeeded; a lost race or a failed audit write signs nobody in. `audit::record_stop` runs when the session ends. Neither records the token.
4. A handoff (`src/handoff.rs`, experimental) is the same with `Purpose::Handoff` and a `HandoffAuthorization` (the application confirms the central user is the tenant user named): the user is signed in as themselves, and a token of the other purpose is refused (`WrongPurpose`).
5. The ready routes in `src/tenant_auth/` do the caller's part. The central route asks the `SignInPolicy`, stores the row in `tenancy_sign_ins` and redirects to the tenant with the token behind a `#` (`central.rs`, `service.rs`). The tenant's route checks the token, finds the user, uses the token up with one conditional update, then starts a new session with this tenant's stamp, signs the user in and marks the session (`enter.rs`).
6. `ImpersonationGuard` runs at the end of the `web` group. For a marked session it reads the central row on every request; `standing` answers live, expired or over (`mark.rs`). A session that is not live is dropped and answered with 403. When the mark or the signed-in user changed during the request, it records the end (`guard.rs`).

Without the ready routes, the policy, the signing in and the used-marking are the application's; the crate makes the policy call and the start audit mandatory. No run against a live MySQL, MariaDB or PostgreSQL server is recorded.

## Rules and invariants
| Rule | Why | Enforced in |
|---|---|---|
| A missing or invalid tenant is refused, never served from the central connection | Data of one tenant must not reach another or the central DB | `src/middleware/routing.rs` (`MissingTenant` to 404) |
| Central fallback is off by default and refused while strict mode is on | Fail closed by default | `src/config.rs` (`problems()`), `tests/provider_boot.rs` |
| Only `active` tenants are served | Suspended, inactive and blocked tenants get nothing | `src/tenant.rs` (`TenantStatus::is_servable`), `src/middleware/routing.rs` |
| Tenant ids, database names and status are validated again when loaded from the central DB | The central DB is trusted less than code | `src/tenant.rs` (`TenantId::new`, `DatabaseName::new`) |
| Credentials are held in `Secret`, which prints `[redacted]` and has no `Serialize` | Passwords must not reach logs or output | `src/secret.rs` |
| Each tenant's pool size is at most `TENANCY_PRO_POOL_MAX_CONNECTIONS`, and all pools together at most `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` | One tenant cannot exhaust the database | `src/pool/limits.rs`, `src/pool/budget.rs` |
| Central and tenant migrations are separate registries | Central schema and tenant schema change for different reasons (D-005 to D-007) | `src/migrations.rs` (central), `src/laravel.rs` (tenant set) |
| A tenant's set of migrations is only its enabled modules | Disabled modules leave no migrations to run (D-001) | `src/laravel.rs`, `src/plan.rs` |
| Disabling a module keeps its tables | Dropping tables would destroy data (D-003) | `src/modules.rs`, `src/plan.rs` |
| A tenant's database is never the application default | Other code must not switch by accident | `src/middleware/layer.rs` (`using_connection`) |

## States and lifecycles
Tenant status (`src/tenant.rs`). The values match the PHP enum strings:

| State | Meaning | Served? |
|---|---|---|
| `Active` | Serves requests | yes |
| `Inactive` | Exists but is switched off | no, 404 |
| `Suspended` | Blocked temporarily by an operator | no, 404 |
| `Blocked` | Blocked for a policy reason | no, 404 |

Only `Active` passes `is_servable()`, and the middleware checks it on every request. `tenant:create` makes a tenant `inactive`; `tenant:activate` and `tenant:suspend` change the status (unit tested, and run live on MariaDB 10.4 and MySQL 8.4.13 by `tests/agent_setup_wiring/live.rs`). See Flow 4.

Pool lease (`src/pool/`, decision D-013):

```mermaid
stateDiagram-v2
  [*] --> Idle: registered on first use
  Idle --> Leased: request acquires
  Leased --> Idle: request finishes
  Idle --> Evicted: idle timeout or LRU when budget is full
  Evicted --> [*]
```

A leased pool is never evicted. A pool whose tenant settings changed is unregistered and registered again once it is idle. While it is leased, a changed login alone is registered over the same name and served; after any other change new requests get 503. A login from a record that was read earlier than the pool's, such as one still cached for another host, never replaces a newer one: its request runs on the open pool. A record of another server, database or engine is used only when it was read after every record of the tenant's present place. An older one is refused with 503 while the pool is in use, idle or evicted (the shared database of ADR-0014 counts as a place too), and dropped from the cache, so the next request reads the new record. The process remembers the newest place of 100,000 tenants; when that is full it forgets the half read longest ago, and a forgotten tenant is served only from a record read after that. A process that has not read the new record yet still uses the old place until its cached one ends (`TENANCY_PRO_CACHE_TTL`), so suspend a tenant before you move it. A move between its own database and the shared one also needs its running work finished before the switch: suspending does not stop it, and it goes on writing to the old place. Do not use the id of a dropped tenant again until the registry's time to live has passed, or restart the servers: a process that still has the old host cached serves it on the new tenant's pool.

## Errors and retries
| Failure | What the system does | What the user sees |
|---|---|---|
| Host missing or not a valid domain (`ResolveError::BadHost`) | Request refused before any lookup | 404 through `InitializeTenancy` |
| No tenant context (`MissingTenant`) | Refused, nothing registered | 404, no body detail |
| Tenant not active (`NotServable`) | Refused | 404, "tenant is not available" in logs |
| Pool budget full (`PoolError::Exhausted`) | Refused, nothing leased | 503 "tenant connections are busy; retry later" |
| Host, database or engine changed under a leased pool (`SettingsChanged`) | Refused until the lease is released; the old record gets no new lease either. A changed login alone is registered over the same name and served | 503, same message |
| A job, `tenant:run` or `within_tenant` read the record just before the tenant moved | The record is read again, for up to two seconds | Nothing; after that the job is released, or the tenant's run fails with "the tenant has just moved to another database; try again" |
| Cached record from before the tenant moved (`SettingsChanged`) | Refused, no pool opened or closed. The record is dropped from the cache | 503 once, then served on the new place |
| Tenant host or port invalid (`InvalidSettings`) | Refused before any pool is registered | 500 |
| Invalid `TENANCY_PRO_*` value | Application does not start | Boot error listing every problem |
| Unknown tenant on a command (`--domain`) | Command stops | "no tenant owns the domain" |
| Backend error on a command | Command stops with the backend's message | Error text from the backend |

There is no automatic retry in the crate. A 503 tells the client to retry later. A host that matches no tenant is kept in the negative cache for `TENANCY_PRO_NEGATIVE_CACHE_TTL` seconds, so repeated unknown hosts do not reach the central DB on every request (`src/registry.rs`).

## Concurrency
- **Registry cache** (`src/registry.rs`, `moka`): concurrent misses for the same host share one loader call (single flight). Invalidation by tenant or host removes entries. A load that runs during an invalidation is not cached. Each process has its own cache, so an invalidation on one instance is not seen by others until the TTL expires.
- **Pool budget** (`src/pool/budget.rs`): one shared budget per `TenantConnection` and its clones. Its state sits behind one `Mutex`, so pool registration and leases are serialized. Concurrency tests are in `src/pool/concurrency_tests.rs` (in process).
- **Connection scope** (`laravel::db::using_connection`): the tenant name lives in a `tokio::task_local!`. It ends when the request future ends, so the next request on the same thread does not inherit it.
- **Spawned tasks** do not inherit the scope with a plain `tokio::spawn`. The framework's `task::spawn` inherits it but does not hold the lease, so its queries can fail after the request ends; they never reach another tenant or the central DB (see `src/middleware/mod.rs`, ARCHITECTURE B-3). `tenancy::spawn` holds the lease until the task ends (`src/tenancy/hold.rs`).
- **Live MySQL concurrency test**: the test that checks two tenants see only their own rows is `#[ignore]` and needs a running MySQL server (`tests/concurrency.rs`). It passed on MariaDB 10.4 on 2026-12-24 and on MySQL 8.4.13 on 2026-12-25.
