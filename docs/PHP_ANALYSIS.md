Written for: engineers implementing laravel-rust-tenancy-pro and reviewing PHP parity. Source: read-only review of `g:/Web Development/appRepositories/Packages/tenancy-pro` (not modified).

# PHP reference analysis (artflow-studio/tenancy)

Scope: core tenancy behaviour. Admin UI, PWA, SEO and analytics extras were skimmed only. Not read in full: BootstrapTenancy and RevertToCentralContext listeners, QueueTenancyManager, CentralCache, the full Filesystem and Session bootstrappers, the Tenancy events.

Note: the review found no `.env.example` in the PHP repo. A root-level `.env.example` does exist (8466 bytes); treat that as the authoritative env reference and re-check it.

## 1. Tenant identification flow
1. `TenancyServiceProvider.php:63-64` prepends `InitializeTenancyByDomain` to the `web` group.
2. `InitializeTenancyByDomain.php:30` reads `$request->getHost()`.
3. `:32-34` exact-matches `central_domains`; a match skips tenancy.
4. `:37` calls `DomainResolver::resolve()` (`DomainResolver.php:48`):
   - Health-checks the primary cache store once per process, with fallback to `resolver_fallback_store` (`:119-130`).
   - Cache key `tenancy_pro:domain:{host}`, TTL `resolver_ttl` (default 3600), through `CentralCache` (`:57-61`, key at `:193-196`).
   - Miss: `domains JOIN tenants ON tenant_id WHERE domain = host AND tenants.status = 'active'` (`:154-180`).
   - Null results are not cached and throw `TenantCouldNotBeIdentifiedException` (`:74-76`).
5. `:38` calls `Tenancy::initialize()` (`Tenancy.php:27-46`), which fires `InitializingTenancy` then `TenancyInitialized`.
6. Unknown host (`:40-53`): config `unknown_domain_action` (default `'404'`) decides. `'404'` aborts, `'redirect'` redirects, anything else continues on the central DB.

## 2. Schema (migration `9999_create_tenants_and_domains_tables.php`)
- `tenants`: `id` string PK; `data`, `settings`, `pwa_config`, `seo_config` JSON nullable; `name` nullable; `database` string unique nullable; `status` enum(active, inactive, suspended, blocked) default active; `has_homepage`, `pwa_enabled`, `seo_enabled` bool default false; `last_accessed_at` nullable; timestamps. Indexes: PK(id), UNIQUE(database), INDEX(status), INDEX(last_accessed_at). No credentials column, no soft deletes.
- `domains`: unsigned auto-increment PK; `domain` string(255) UNIQUE; `tenant_id` string INDEX, FK to tenants.id ON UPDATE CASCADE ON DELETE CASCADE; timestamps.
- Comment at `:30` says the status enum must match `config('artflow-tenancy.statuses')`; that key does not exist in the config.

## 3. Naming and credentials
- Tenant DB name is free-form, stored in `tenants.database` (`HasDatabase.php:17`). No derivation found in the code read. Config `database.prefix` = `tenant_` (config line 491), application point unconfirmed.
- `MySQLDatabaseManager.php:38,:70` validates names with `^[A-Za-z0-9_]{1,64}$` (`DatabaseNameValidator.php:22`) on create and drop only, not on connect.
- Credentials are plaintext. Tenant connections reuse the `tenant_template` connection config or the central connection (`HasDatabase.php:30-40`), i.e. the same `DB_USERNAME`/`DB_PASSWORD` for all tenants.
- Root credentials `DB_ROOT_USERNAME`/`DB_ROOT_PASSWORD` are read via `env()` in a closure (`TenancyServiceProvider.php:146-147`) and copied into the tenancy config array.

## 4. Per-request switch and restore
- `DatabaseBootstrapper::bootstrap` (`:26-43`) calls `DatabaseManager::connectToTenant` (`DatabaseManager.php:25-30`): purges the `tenant` connection (`:60-65`), sets `database.connections.tenant` (`:57`), sets `database.default` = `tenant` and calls `setDefaultConnection` (`:67-71`).
- `revert()` restores `artflow-tenancy.central_connection` (`:35-41`).
- Global config mutation throughout. Keys touched: `database.connections.tenant`, `database.default`, `cache.prefix`, `cache.stores.database.connection`, `session.connection`, `session.table`, `session.cookie`, `session.domain`, `session.files`, `filesystems.disks`, `queue.batching.database`. Not safe under long-lived workers unless every key is reverted. The Rust port must avoid this entirely.

## 5. Isolation implemented
- Cache: prefix `af_tenant_{scope}` (`CacheBootstrapper.php:41`); database cache store pointed at tenant connection (`:44-46`); prior prefix handed to `CentralCache` so the resolver can still read its entries.
- Session: database driver switches connection and table (`SessionBootstrapper.php:49-61`); per-host cookie suffix (`:103-110`); cookie Domain scoping off by default (`:117`).
- Filesystem: `session.files` to `storage/framework/sessions/tenants/{scope}` (`FilesystemBootstrapper.php:42-48`); tenant public/private disks; directories created on `eloquent.saved` (`TenancyServiceProvider.php:469-523`), removed on delete (`:547-573`).
- Queue: tenant key stamped into payload at dispatch (`:197-198`), restored on `JobProcessing` (`:202-205`), torn down after each job (`:212-226`).
- Mail: `X-Tenant-Id` header, optional sandbox redirect, optional from-address requirement (`:234-265`).
- Rate limiting keyed by tenant scope (`:285-293`). Redis isolation is opt-in only.

## 6. Weaknesses and bugs (carry into FEATURE_PARITY.md security column)
1. `HasDatabase.php:17`, `DatabaseBootstrapper.php:42`: `database` column flows into connection config without name validation. A bad row can point tenant context at the central DB or another schema. Rust: validate identifiers at load time and bind to a tenant-only account.
2. `HasDatabase.php:30-42`, `DatabaseManager.php:57`: all tenants share one credential set. Isolation is by database name only, not grants. Rust: per-tenant credentials (spec §8).
3. `TenancyServiceProvider.php:146-147`: root DB credentials copied into config; `env()` returns null under `config:cache`, and the password can land in the cached config file. Rust: separate provisioning credentials, never serialized.
4. `TenancyServiceProvider.php:165-169`: maintenance bypass key is an HMAC of `app.key` alone, so one key works for every tenant. `TenantMaintenanceMode.php:166` accepts it from the query string (leaks into logs and Referer). `TenantMaintenanceModeCommand.php:820-821` prints it. Rust: per-tenant keys, header-only.
5. `Tenant.php:103-111`: activate, deactivate and enableHomepage never call `DomainResolver::invalidateForTenant`; a deactivated tenant resolves for up to 3600 s. Rust: status changes invalidate immediately (spec §6).
6. `DomainResolver.php:57-76`: unknown hosts never cached, so every unknown Host header hits the DB, and `InitializeTenancyByDomain.php:42` logs a warning each time. Log and DB amplification. Rust: bounded negative cache.
7. Config line 51: `'404'` is described as the only safe production value, but nothing enforces it; `UNKNOWN_DOMAIN_ACTION=central` is not restricted to local (unlike `admin_disable_auth`, config `:113-114`). Rust: fail closed by default, no central fallback unless explicitly allowed (`TENANCY_PRO_ALLOW_CENTRAL_FALLBACK`).
8. `TenantContextCache.php:51,:55` forget keys under the current (possibly tenant) prefix without `CentralCache`; `DomainResolver.php:86-89` writes under the central prefix, so invalidation from tenant context misses. `:77-78` always warms the `redis` store while the resolver reads `resolver_store` (default `database`), so warm-up is ineffective by default. `:107-108` `Cache::flush()` clears the whole store.
9. `DomainResolver.php:154-177`: cached rows include `settings`, `pwa_config`, `seo_config` in plaintext; `settings.mail` may hold tenant mail data. Rust: cache only the minimal tenant context, never secrets.
10. Config line 344, `TenancyServiceProvider.php:259-262`: `require_tenant_from` defaults false, so tenant mail silently sends as the platform identity.
11. Config lines 135-150: admin terminal allows `*` in local/testing; blocked list omits `tenant:create`, `tinker`, `db:seed`.
12. Config lines 244-246: default scoping by `domain`; domain rename orphans files and cache (`TenantScope.php:19-21`). Design issue, not a security one. Rust: scope by immutable tenant id.
13. Migration line 49: `domain` string(255) UNIQUE under utf8mb4 may exceed old MySQL index key limits. Unverified.

## 7. Env variables the Rust port must keep (compatibility)
- Core: `DB_CONNECTION`, `DB_ROOT_USERNAME`, `DB_ROOT_PASSWORD`, `APP_DOMAIN`, `UNKNOWN_DOMAIN_ACTION`, `UNKNOWN_DOMAIN_REDIRECT`, `TENANCY_PRO_PREFIX`, `TENANCY_PRO_API_PREFIX`, `TENANCY_PRO_ADMIN_DISABLE_AUTH`, `TENANCY_PRO_TERMINAL_ENABLED`.
- Database: `TENANT_DB_PREFIX`, `TENANT_TEMPLATE_CONNECTION`, `TENANT_CONNECTION_NAME`, `TENANT_DB_CHARSET`, `TENANT_DB_COLLATION`.
- Scoping and cache: `TENANCY_PRO_SCOPE_KEY`, `TENANCY_PRO_CACHE_STORE`, `TENANCY_PRO_CACHE_FALLBACK_STORE`, `TENANCY_PRO_CACHE_TTL`, `TENANCY_PRO_TRACK_INTERVAL`, `TENANT_REDIS_STRICT`, `TENANT_REDIS_PREFIX_PATTERN`.
- Queue: `TENANT_QUEUE_ISOLATE`, `TENANT_QUEUE_STRATEGY`, `TENANT_QUEUE_FAIL_CLOSED`, `TENANT_QUEUE_FAILED_TABLE`, `TENANT_QUEUE_ISOLATE_BATCHES`, `TENANT_QUEUE_PROCESSES`, `TENANT_QUEUE_SHARED_PROCESSES`, `TENANT_QUEUE_CONNECTIONS_PER_WORKER`, `TENANT_QUEUE_CONNECTION_BUDGET`, `TENANT_QUEUE_MAX_DEDICATED`, `TENANT_QUEUE_FORCE_ROOT_URL`.
- Mail: `TENANT_MAIL_REQUIRE_FROM`, `TENANT_MAIL_SANDBOX_TO`, `TENANT_MAIL_TAG_MESSAGES`.
- Logging: `TENANT_LOGGING_ENABLED`, `TENANT_LOGGING_STRATEGY`, `TENANT_LOGGING_DRIVER`, `TENANT_LOGGING_LEVEL`, `TENANT_LOGGING_DAYS`.
- Session, broadcast, rate limit: `TENANT_SESSION_TABLE`, `TENANT_SESSION_SCOPE_COOKIE`, `TENANT_SESSION_SCOPE_DOMAIN`, `TENANT_BROADCAST_PREFIX`, `TENANT_BROADCAST_CHANNEL_PREFIX`, `TENANT_RATE_LIMITING_ENABLED`, `TENANT_RATE_LIMITING_OVERRIDE`, `TENANT_RATE_LIMIT_API`.
- Migrations: `TENANT_SKIP_EXISTING_TABLES`, `TENANT_DROP_ON_ROLLBACK`.
- Maintenance, API, features, homepage, directories: `TENANCY_MAINTENANCE_CACHE_TTL`, `TENANT_API_KEY`, `TENANT_API_NO_AUTH`, `TENANT_API_ALLOW_LOCALHOST`, `TENANT_API_RATE_LIMIT`, `TENANT_API_RATE_LIMIT_ATTEMPTS`, `TENANT_API_RATE_LIMIT_DECAY`, `TENANT_BACKUP_DISK`, `TENANT_BACKUP_COMPRESS`, `TENANT_BACKUP_MYSQLDUMP_PATH`, `TENANT_BACKUP_MYSQL_PATH`, `TENANT_FEATURE_PWA`, `TENANT_FEATURE_SEO`, `TENANT_FEATURE_ANALYTICS`, `FASTPANEL_ENABLED`, `TENANT_HOMEPAGE_VIEW_PATH`, `TENANT_HOMEPAGE_AUTO_CREATE_DIR`, `TENANT_HOMEPAGE_FALLBACK_REDIRECT`, `TENANT_AUTO_CREATE_DIRS`, `TENANT_AUTO_CREATE_DIRS_ON_REQUEST`.

## Open questions
- Whether listener-driven bootstrapper reverts are correct under nested initialize (listeners not read).
- Whether `TENANT_QUEUE_FAIL_CLOSED` and per-tenant queue paths are fully implemented (`QueueTenancyManager` not read).
- Whether tenant DB name prefixing is applied anywhere (`database.prefix`).
