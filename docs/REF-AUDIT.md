# REF-AUDIT: deep audit of `references/laravel-rust-tenancy`

Task: REF-AUDIT-001. Read-only audit. No code was changed and nothing was built or run.

Conventions:
- Reference paths are relative to `references/laravel-rust-tenancy/`. `src/settings.rs:47` means `references/laravel-rust-tenancy/src/settings.rs`, line 47.
- TenancyPro paths are relative to the repository root.
- "Ours" means the current TenancyPro tree. "No file" means no `src/` file with that name or purpose exists, checked with `ls src`.

Scope: settings, lifecycle events, server admin commands, per-tenant config, resolvers, impersonation and handoff, storage, drivers, plus the module list. Each claim cites a reference line.

## 1. Public modules of the reference

Source: `src/lib.rs:39-111` (module declarations), `src/lib.rs:113-120` (re-exports). Feature-gated modules are marked (F).

| # | Module (file) | Purpose (from its `//!` header) |
|---|---|---|
| 1 | `auth` (`src/auth.rs`) | Keeps signed-in users inside their own tenant (single-database mode) |
| 2 | `backup` (`src/backup.rs`) (F) | Back up and restore tenant databases (`tenants:backup`, `tenants:restore`) |
| 3 | `broadcast` (`src/broadcast.rs`) | Tenant-scoped broadcast channels; refuses another tenant's |
| 4 | `cache` (`src/cache.rs`, `src/cache/database.rs`, `src/cache/redis.rs`) | Cache that keeps each tenant's keys apart |
| 5 | `commands` (`src/commands.rs`) (F) | Console commands for tenants, registered by the provider |
| 6 | `database` (`src/database/mod.rs`, `mysql.rs`, `postgres.rs`, `sqlite.rs`) | Create and drop tenant databases on PostgreSQL, MySQL or SQLite |
| 7 | `default_tenant` (`src/default_tenant/mod.rs`) (F) | Ready-made central tenant model (`default-tenant` feature) |
| 8 | `deletion` (`src/deletion.rs`) | Scheduled deletion after a grace period |
| 9 | `handoff` (`src/handoff.rs`) (F) | Login handoff from the central domain to a tenant domain |
| 10 | `impersonation` (`src/impersonation.rs`) | Signing in to a tenant as one of its users from central code |
| 11 | `install` (`src/install.rs`) | `tenancy:install`: writes files a new app needs |
| 12 | `jobs` (`src/jobs.rs`) | Queued jobs that run as the tenant they were dispatched for |
| 13 | `lifecycle` (`src/lifecycle.rs`) (F) | Framework events dispatched on tenant lifecycle changes |
| 14 | `maintenance` (`src/maintenance.rs`) | Maintenance mode for one tenant at a time |
| 15 | `middleware` (`src/middleware.rs`) | HTTP middleware that sets the tenant, or keeps routes central |
| 16 | `migrations` (`src/migrations.rs`) (F) | Tenant migration set that runs in each tenant database |
| 17 | `models` (`src/models.rs`) | Tenant-scoped models: queries, writes, route binding, job fields |
| 18 | `mysql_users` (`src/lib.rs:78`) | Deprecated alias of `tenant_users` |
| 19 | `pending` (`src/pending.rs`) (F) | Pending tenant databases made ahead of time |
| 20 | `postgres_roles` (`src/postgres_roles.rs`) | One PostgreSQL role per tenant |
| 21 | `provisioning` (`src/provisioning.rs`) (F) | Create a tenant's database, migrate it, mark it ready |
| 22 | `resolvers` (`src/resolvers.rs`) | Finds which tenant a request is for |
| 23 | `rolling` (`src/rolling.rs`) | Rolling tenant migrations (`tenants:migrate --rolling`) |
| 24 | `seeders` (`src/seeders.rs`) | Seeders that run in each tenant database |
| 25 | `servers` (`src/servers.rs`) | Central registry of approved database servers |
| 26 | `session` (`src/session.rs`) (private) | Session tenant guard (private; no `pub mod`) |
| 27 | `settings` (`src/settings.rs`) | Per-tenant named values stored in `tenant_settings` |
| 28 | `signed` (`src/signed.rs`) | Signed URLs that belong to one tenant |
| 29 | `storage` (`src/storage.rs`) | Tenant files under per-tenant prefixes on a disk |
| 30 | `syncing` (`src/syncing.rs`) | Central row copied into tenants and kept up to date |
| 31 | `tenancy` (`src/tenancy.rs`) | Current tenant; running work as a tenant or centrally |
| 32 | `tenant_commands` (`src/tenant_commands.rs`) | Run the app's own console commands as tenants (`tenants:run`) |
| 33 | `tenant_users` (`src/tenant_users.rs`) | Per-tenant database accounts (MySQL users, PostgreSQL roles) |
| 34 | `testing` (`src/testing.rs`) (F) | Test helpers, `testing` feature |
| 35 | `urls` (`src/urls.rs`) | URLs on a tenant's own host, from anywhere |
| 36 | `workflows` (`src/workflows.rs`) | Tenant-aware workflows |
| 37 | private modules: `boot_check`, `central_guard`, `config`, `connections`, `directory`, `driver`, `error`, `key`, `protected`, `provider`, `single_guard`, `sql`, `tenant`, `tenant_guard`, `tenant_lock` | Internal; re-exported only through items in `src/lib.rs:113-120` |

Public re-exports (`src/lib.rs:113-120`): `TenancyConfig`, `Mode`, `HostSource`, `Unresolved`, `CentralTableRule`, `TenantUserPasswords`, `Tenants`, `TenantEntry`, `TenantResults`, `TenantWalk`, `TenancyError`, `TenantKey`, `TenancyServiceProvider`, `Tenant`, `StoredIdentity`.

Totals: 35 public modules (including the deprecated `mysql_users` alias), 16 private modules (including `session`), 15 re-exported items.

## 2. Gap table: what the reference has that TenancyPro lacks

Each row names the reference file that implements the feature and the TenancyPro file that would hold the port. "Ours" checks use `ls src`.

| Gap | Reference file:line | TenancyPro target | Category |
|---|---|---|---|
| G1 Per-tenant settings store | `src/settings.rs:47-59, 80, 173, 189, 198, 220, 286, 314, 357-448` | new `src/tenant_settings.rs` (+ migration). Note: `src/middleware/settings.rs` in ours is connection timeouts, not tenant settings; do not reuse that name | Settings |
| G2 Lifecycle events | `src/lifecycle.rs:68` (`TenantEvent`), `:83`, `:104`, `:118`, `:130`, `:140`, `:210` (`as_tenant`) | new `src/lifecycle.rs` behind `laravel` feature; dispatch from `src/ops/admin.rs`, `src/ops/delete.rs` | Lifecycle |
| G3 Maintenance mode per tenant | `src/maintenance.rs:61, 67, 215 (down), 273 (up), 311 (status)` | new `src/maintenance.rs`. No file in ours | Admin |
| G4 Database server registry | `src/servers.rs:70`; `src/commands.rs:2241` (add), `:2324` (list), `:2373` (check), `:2448` (trust), `:2477` (remove) | new `src/servers.rs`. Ours has only `src/mysql/admin/endpoint.rs` (refusal logic) | Server admin |
| G5 Tenant console command set | `src/commands.rs:8-28` (table), `:177`-`:2477` | `src/commands/tenant_admin.rs` (ours has create/list/show/drop only) | Server admin |
| G6 Run app commands as tenants | `src/tenant_commands.rs:76, 96, 122` | new `src/commands/tenant_run.rs` | Server admin |
| G7 Impersonation | `src/impersonation.rs:70` (`SESSION_KEY`), `:73` (default 60 s), `:76` (max 15 min), `:86`, `:138`, `:147`, `:230` (`create`), `:363` (`consume`), `:532` (`end`) | new `src/impersonation.rs`. No file in ours | Impersonation |
| G8 Login handoff | `src/handoff.rs:81, 91, 126, 135, 163` | new `src/handoff.rs`. No file in ours | Impersonation |
| G9 Signed URLs | `src/signed.rs:74, 92, 116` | new `src/signed.rs`. No file in ours | Resolvers/URLs |
| G10 Tenant URLs | `src/urls.rs` (module header), `src/config.rs:140, 143` | new `src/urls.rs` | Per-tenant config |
| G11 Query, header, path, subdomain and domain resolvers | `src/resolvers.rs:655` (`SubdomainResolver`), `:741` (`DomainResolver`), `:858` (`HeaderResolver`), `:926` (`QueryResolver`), `:1001` (`PathResolver`), `:771` (`HostLookup`) | `src/resolver.rs` (ours has the fail-closed resolver) | Resolvers |
| G12 Origin-header resolution | `src/resolvers.rs:823` (`origin_host`), `:840` (`parse_origin`) | `src/resolver.rs`, behind the trusted-proxy gate ours already has | Resolvers |
| G13 Request host normalisation | `src/resolvers.rs:29` (`normalize_host`), `:61` (`request_host`) | `src/resolver.rs` | Resolvers |
| G14 PostgreSQL driver | `src/database/postgres.rs:34, 51, 79, 107`; `src/postgres_roles.rs` (module) | `src/database/` (new). Ours is MySQL only (ADR-0005) | Drivers |
| G15 SQLite driver | `src/database/sqlite.rs:60, 74, 93, 110, 139` | new `src/database/sqlite.rs`. Useful for tests without Docker | Drivers |
| G16 Per-tenant database accounts (MySQL users + PG roles) | `src/tenant_users.rs`; `src/tenant_users/definers.rs`; `src/postgres_roles.rs` | `src/mysql/sql.rs` already covers MySQL users | Drivers |
| G17 Storage isolation | `src/storage.rs:44, 54, 66, 113, 148, 160, 171, 204-371` | `src/storage.rs` (ours exists; compare prefix rules and `delete_storage_on_deprovision`, `src/config.rs:137`) | Storage |
| G18 Pending databases | `src/pending.rs` (F); `src/commands.rs:2048, 2088, 2135` | new `src/pending.rs`. No file in ours | Admin |
| G19 Scheduled deletion | `src/deletion.rs:156` (`schedule`), `:246` (`cancel`), `:354` (`delete_due`), `:378` (`due_now`) | `src/ops/delete.rs`, `src/commands/tenant_delete.rs` (ours exists; add grace period) | Lifecycle |
| G20 Rolling migrations | `src/rolling.rs`; `src/commands.rs:443` (`MigrateTenants`) | new `src/rolling.rs` | Admin |
| G21 Per-tenant config breadth | `src/config.rs:32-217` (about 40 fields), enums `:437-527` | `src/config.rs` (ours is narrower). Adopt: `readiness_revalidate_interval` (`:111`), `migration_lock_timeout` (`:118`), `reserved_keys` (`:125`), `connection_cache_size` (`:86`), `pending_pool_size` (`:212`) | Per-tenant config |
| G22 Tenant workflows | `src/workflows.rs:236, 949, 977` | defer; out of scope for the next sprint | Other |
| G23 Maintenance/rotation audit events | `src/postgres_roles.rs:2104` (`DatabaseAccountRotated` via `announce`) | `src/lifecycle.rs` (see G2) | Lifecycle |
| G24 Tenant-scoped cache with store naming | `src/cache.rs:63, 86, 97, 114, 123-269` | `src/cache.rs` (ours already namespaces keys; compare APIs `put`, `remember`, `lock`, `attempt`) | Storage/cache |
| G25 Tenant run and spawn | `src/tenancy.rs:229` (`run`), `:262` (`run_in_server`), `:399` (`spawn`) | `src/tenant.rs`, `src/queue/dispatch.rs` (ours has the marker; compare `spawn`) | Resolvers/scope |

Counts per category (gap table, 25 rows):
- Settings: 1 (G1)
- Lifecycle: 3 (G2, G19, G23)
- Server admin: 4 (G3, G4, G5, G6)
- Admin: 2 (G18, G20)
- Impersonation: 2 (G7, G8)
- Resolvers and URLs: 5 (G9, G11, G12, G13, G25)
- Drivers: 3 (G14, G15, G16)
- Storage and cache: 2 (G17, G24)
- Per-tenant config: 2 (G10, G21)
- Other: 1 (G22)

Total 25 gap rows.

## 3. Items verified in the reference, by area

### Settings (per-tenant configuration)
- `src/settings.rs:1-29`: the store is the package's answer to per-tenant configuration, because the framework reads config once at boot.
- Constants: `APP_NAME` (`:47`), `MAIL_FROM_ADDRESS` (`:49`), `MAIL_FROM_NAME` (`:51`), `CACHE_TTL` 5 minutes (`:54`), name limit 191 bytes (`:57`), value limit 60,000 bytes as JSON (`:59`).
- Every function requires a tenant scope; outside one it fails with `NoTenant` (`:10-13`). `set` checks the key first (`:220-235`).
- The cache is TTL-based: a row changed directly in the database shows up within `CACHE_TTL` (`:33`).
- Typed helpers: `app_name` (`:357`), `set_app_name` (`:373`), `mail_from` (`:405`), `set_mail_from` (`:448`).

### Lifecycle events
- `src/lifecycle.rs:22-23`: every event is dispatched with tenancy suspended, whoever dispatched it.
- `src/lifecycle.rs:31`: events fire after the operation finishes, so its locks are released.
- Event types: `TenantProvisioned` (`:83`), `TenantDeprovisioned` (`:104`), `TenantMaintenanceStarted` (`:118`), `TenantMaintenanceEnded` (`:130`), `DatabaseAccountRotated` (`:140`).
- `as_tenant` (`:210-230`) re-finds the tenant, refuses a deprovisioned tenant (`TenantNotReady`) and refuses a stale identity (`StaleLifecycleEvent`).
- Dispatch sites: `src/maintenance.rs:218-231` and `:297`; `src/postgres_roles.rs:2104`; `src/provisioning.rs:855-860`.

### Server admin commands
- `src/commands.rs:1-6`: commands walk tenants in chunks (`--chunk`, default 100), continue past a failure, and exit 1 when any tenant failed. Our `ops` layer should keep the same policy.
- `src/commands.rs:8-28`: the full command table (`tenants:list`, `usage`, `migrate` with `--rolling`, `migrate:status`, `mark-ready`, `record-identity`, `create-database`, `drop-database`, `down`, `up`, `db-users`, `seed`, `migrate-fresh`, `pending-create`, `pending-clear`, `pending-list`, `doctor`).
- `src/commands.rs:2241-2260`: `AddDatabaseServer` takes name, host, port, admin username, admin database and `--password-env`. The password is read from an environment variable, not a flag.
- `src/commands.rs:2448-2460`: `TrustDatabaseServer` refuses unless database mode is on, then pins a fingerprint.
- `src/tenant_commands.rs:76-122`: `TenantCommands` lets the app's own console commands run per tenant.

### Per-tenant config (`TenancyConfig`, `src/config.rs`)
- Fields with notable defaults or rules: `mode` (`:34`), `central_domains` (`:36`), `verify_tenant_database` (`:55`), `check_tenant_readiness` (`:63`), `unresolved` (`:88`), `not_ready_status` (`:92`), `allow_shared_default_cache` (`:104`), `readiness_revalidate_interval` (`:111`), `migration_lock_timeout` (`:118`), `reserved_keys` (`:125`), `host_source` (`:129`), `storage_prefix` (`:133`), `delete_storage_on_deprovision` (`:137`), `tenant_url_scheme` (`:140`), `tenant_url_domain` (`:143`), `mysql_tenant_users` (`:151`), `tenant_database_users` (`:166`), `tenant_user_passwords` (`:190`), `sql_backstop` (`:201`), `check_tenant_maintenance_per_request` (`:207`), `pending_pool_size` (`:212`).
- Enums: `CentralTableRule` (`:437`), `TenantUserPasswords` (`:462`), `Mode` (`:487`), `Unresolved` (`:504`), `HostSource` (`:527`).

### Resolvers
- `src/resolvers.rs:158` `TenantResolver` trait; `:195` `TenantFinder` trait; `:771` `HostLookup`.
- Built-in resolvers: subdomain (`:655`), domain (`:741`), header (`:858`), query (`:926`), path (`:1001`).
- `origin_host` (`:823`) and `parse_origin` (`:840`) read the Origin header.
- `src/resolvers.rs:50-52`: `X-Forwarded-Host` is ignored even when a proxy is trusted; `HostSource::ForwardedHost` follows a trusted proxy's `X-Forwarded-Host` through the framework's `Request::host()`. Ours should keep its trusted-proxy gate on any header-based path (see section 4).

### Impersonation and handoff
- `src/impersonation.rs:73-76`: default token life 60 seconds, maximum 15 minutes. Tokens are stored in a table (`:86`, `:138`).
- `src/impersonation.rs:363-` `consume` redeems a token, with a purpose check, and sets `Impersonated` (`:311`) in the session under `_tenancy_impersonation` (`:70`).
- `src/impersonation.rs:532` `end` clears the session marker.
- `src/handoff.rs:163` `consume` uses the same redeem path with `Purpose::Handoff`.

### Storage
- `src/storage.rs:44` `disk` and `:54` `default_disk` return `TenantDisk`. `for_tenant` (`:148`) builds the prefix from the tenant key, and `path` (`:171`) joins it.
- Operations: `put`, `get`, `exists`, `delete`, `copy`, `move_to`, `files`, `directories`, `delete_directory`, `delete_all`, `url`, `temporary_url`, `download` (`:204-371`).

### Drivers
- `src/database/mod.rs:19` `TenantDatabaseManager` trait. Implementations: MySQL (`mysql.rs:35`, `restrict_to_prefix` at `:95`), PostgreSQL (`postgres.rs:34`, `restrict_to_prefix` at `:107`), SQLite (`sqlite.rs:60`, `path` at `:139`).

## 4. What we should adapt (ranked)

1. **Per-tenant settings store (G1).** This is the largest gap and the reference's answer to per-tenant config. Port `src/settings.rs` as `src/tenant_settings.rs`: a central `tenant_settings` table, JSON values, the 191-byte name and 60,000-byte value limits (`settings.rs:57-59`), and a tenant-scope requirement on every call. Keep our fail-closed rule: no tenant means an error, never a central read.
2. **Lifecycle events with an `as_tenant` guard (G2, G23).** Port `src/lifecycle.rs`. Adopt the stale-identity check (`lifecycle.rs:210-230`) and the rule that events fire after the operation's locks are released (`:31`). Keep events under the `laravel` feature so the core stays framework-independent (CLAUDE.md).
3. **Impersonation and handoff (G7, G8).** Port with the reference's limits: 60-second default, 15-minute cap (`impersonation.rs:73-76`), purpose-checked tokens, and a session marker (`:70`). Improve on the reference: require the trusted-proxy gate on any Origin-based path, and never log the token secret (`:297`).

Also worth adopting, lower priority: the server registry with fingerprint trust (G4, `commands.rs:2448`), and the chunked, continue-on-failure command policy (`commands.rs:1-6`).

## 5. Where TenancyPro is stronger (not to be replaced)

- Fail-closed resolution with strict boot checks (ours: `src/resolver.rs`, ADR-0002). The reference's `TenantResolver::resolve` returns `Option<String>` (`src/resolvers.rs:158-165`); ours keeps the central-fallback refusal in the resolver path by default. Compare both before porting.
- `Secret` type for credentials (ours: `src/secret.rs`). The reference has no dedicated type.
- Restore charset and comment hardening (ours: `src/ops/restore/`).
- Per-tenant mail sink with status and sender checks (ours: `src/mail.rs`, ADR-0007).

## 6. Caveats

- Reference line numbers come from reading the reference crate at `references/laravel-rust-tenancy`. Re-verify before porting.
- No run was done. This is a reading audit only, per the session rule.
- The reference's own `REVIEW*.md` files and `docs/project/known-limits.md` were not read in depth; they may list known defects.
