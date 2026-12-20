# How laravel-rust-tenancy-pro works

Each tenant has its own database, and the central database only knows which tenant owns which domain and which modules it has enabled. A request is first matched to a tenant, and a tenant that cannot be matched or is not active is refused, never sent to the central database. Only then is the request run on that tenant's connection.

**Status:** the pieces below exist in `src/` and have unit tests. Nothing in the crate yet loads a tenant from the central database or puts a tenant into a running request, so the end-to-end request flow is planned. Each flow says which part is planned.

**Flows:** [Boot](#flow-1-application-boot) · [Request](#flow-2-handling-a-request-planned-end-to-end) · [tenant:migrate](#flow-3-migrating-one-tenant) · [Rules](#rules-and-invariants) · [States](#states-and-lifecycles) · [Errors](#errors-and-retries) · [Concurrency](#concurrency)

## Flow 1: Application boot
**Starts when:** the application starts with `TenancyServiceProvider` in its provider list. **Ends with:** the application runs, or stops with the problem list.

1. `config` discovers the `TENANCY_PRO_*` settings for this crate (`src/provider.rs`, `src/config.rs`).
2. `register` adds the central migrations and the `tenant:migrate` and `tenancy:check` commands (`src/migrations.rs`, `src/commands.rs`).
3. `boot` reads `TenancyConfig` and calls `problems()`. Any problem stops the application with all problems joined by `; ` (`src/provider.rs`).
4. Pool limits are checked when a `TenantConnection` is built from config (`src/pool/limits.rs`). No database is contacted at boot.

```mermaid
sequenceDiagram
  participant App as Application
  participant P as TenancyServiceProvider
  participant C as TenancyConfig
  App->>P: config (discover TENANCY_PRO_*)
  App->>P: register (central migrations, commands)
  App->>P: boot
  P->>C: problems()
  alt problems found
    P-->>App: error, application does not start
  else none
    P-->>App: Ok
  end
```

## Flow 2: Handling a request (planned end to end)
**Starts when:** an HTTP request arrives. **Ends with:** a response from the tenant's database, or a refusal (404, 503 or 500).

1. The host is normalized into a `Domain` (lowercase, no port, no trailing dot, IDN to punycode). Invalid hosts are refused (`src/domain/normalize.rs`).
2. The resolver chooses a tenant key from the request. The built-in strategies are domain, path and header (`src/resolver.rs`). The strategy is chosen by code today; reading `TENANCY_PRO_RESOLVER` is not wired yet.
3. The registry returns the tenant for the key: a cache hit, or one call to the caller's loader on a miss (`src/registry.rs`). The loader that reads the central database is planned.
4. The middleware refuses a request with no tenant, or a tenant whose status is not `active` (`src/middleware/routing.rs`).
5. The middleware leases a pool for the tenant from the shared budget. It registers the connection name `tenant:<id>` if the pool is new (`src/middleware/layer.rs`, `src/pool/`).
6. The rest of the stack runs inside `laravel::db::using_connection("tenant:<id>", ...)`, so default-connection queries go to the tenant database. The lease is kept until the response is ready (`src/middleware/layer.rs`).

```mermaid
sequenceDiagram
  participant C as Client
  participant M as TenantConnection middleware
  participant R as Registry (cache)
  participant L as Central loader (planned)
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

The application supplies the backend. The crate ships no MySQL backend yet, so the command fails with the container's error when none is registered (`src/commands.rs`). The runner for tenant migrations is blocked (see [ARCHITECTURE.md](ARCHITECTURE.md), B-1).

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

Only `Active` passes `is_servable()`, and the middleware checks it on every request. The crate does not yet change a tenant's status. Operator commands and the transitions between states are planned (see [FEATURE_PARITY.md](FEATURE_PARITY.md), P05).

Pool lease (`src/pool/`, decision D-013):

```mermaid
stateDiagram-v2
  [*] --> Idle: registered on first use
  Idle --> Leased: request acquires
  Leased --> Idle: request finishes
  Idle --> Evicted: idle timeout or LRU when budget is full
  Evicted --> [*]
```

A leased pool is never evicted. A pool whose tenant settings changed is unregistered and registered again once it is idle. While it is leased, new requests get 503.

## Errors and retries
| Failure | What the system does | What the user sees |
|---|---|---|
| Host missing or not a valid domain (`ResolveError::BadHost`) | Request refused before any lookup | 404 when run through the middleware (planned resolver) |
| No tenant context (`MissingTenant`) | Refused, nothing registered | 404, no body detail |
| Tenant not active (`NotServable`) | Refused | 404, "tenant is not available" in logs |
| Pool budget full (`PoolError::Exhausted`) | Refused, nothing leased | 503 "tenant connections are busy; retry later" |
| Settings changed under a leased pool (`SettingsChanged`) | Refused until the lease is released | 503, same message |
| Tenant host or port invalid (`InvalidSettings`) | Refused before any pool is registered | 500 |
| Invalid `TENANCY_PRO_*` value | Application does not start | Boot error listing every problem |
| Unknown tenant on a command (`--domain`) | Command stops | "no tenant owns the domain" |
| Backend error on a command | Command stops with the backend's message | Error text from the backend |

There is no automatic retry in the crate. A 503 tells the client to retry later. A host that matches no tenant is kept in the negative cache for `TENANCY_PRO_NEGATIVE_CACHE_TTL` seconds, so repeated unknown hosts do not reach the central DB on every request (`src/registry.rs`).

## Concurrency
- **Registry cache** (`src/registry.rs`, `moka`): concurrent misses for the same host share one loader call (single flight). Invalidation by tenant or host removes entries. A load that runs during an invalidation is not cached. Each process has its own cache, so an invalidation on one instance is not seen by others until the TTL expires.
- **Pool budget** (`src/pool/budget.rs`): one shared budget per `TenantConnection` and its clones. Its state sits behind one `Mutex`, so pool registration and leases are serialized. Concurrency tests are in `src/pool/concurrency_tests.rs`.
- **Connection scope** (`laravel::db::using_connection`): the tenant name lives in a `tokio::task_local!`. It ends when the request future ends, so the next request on the same thread does not inherit it.
- **Spawned tasks** do not inherit the scope with a plain `tokio::spawn`. Tenant work in background tasks must use the framework's task helper or set the connection itself. A spawned task also does not hold the lease, so its queries can fail after the request ends, but they never reach another tenant or the central DB (see `src/middleware/mod.rs`, ARCHITECTURE B-3).
- **Live MySQL concurrency test**: the test that checks two tenants see only their own rows is `#[ignore]` and needs a running MySQL server (`tests/concurrency.rs`). It has not been run in this document's review.
