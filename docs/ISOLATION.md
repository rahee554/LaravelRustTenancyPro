# Tenant isolation

Written for: operators deploying an application that uses laravel-rust-tenancy-pro, and developers writing tenant code in it. This page says what to configure and what to do. The reasons and the framework source references (laravel-rust 0.3.0) are in [ADR-0004](DECISIONS/ADR-0004-tenant-isolation-scope.md), cited below as "ADR §n". Parts marked (planned) are not built yet (checked against `src/` on 2026-12-20).

## The rule
Every request, job or task that touches tenant data runs with a tenant marker and the tenant's database connection. Both are set together:
- by the tenancy middleware for requests (`InitializeTenancy` and `TenantConnection`, installed by `with_http`);
- by `TenantJob` for jobs (`src/queue/worker.rs`; the application must register a `TenantJobRuntime`);
- by `tenancy::within_tenant` for commands (planned).

Tenant resources check that the marker and the connection agree. **If either is missing or they disagree, the result is an error, never the central database or a shared namespace** (ADR §1).

`TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` does nothing at run time. Strict mode refuses it at boot, and nothing ever serves central data in place of a tenant's.

## What is isolated, and how

| Resource | How | Without a tenant |
|---|---|---|
| Database | Each request runs on its tenant's connection | Refused (404, 503 or 500); the handler never runs |
| API and web routes | Tenancy middleware runs first in the `api` and `web` groups once `with_http` is called. Without it, both groups answer 404 | Refused (404, 503 or 500) |
| Cache | `database` store: values and locks in the tenant's own tables. Redis only through `TenantCache` over a `RepositoryBackend` (`src/cache.rs`, built); a framework `tenant` store is (planned), keys shaped `tenant:<id>:g<generation>:<name>` | `tenant` store errors; flush refused once the `tenant` store exists (`Repository::flush` is still public in 0.3.0) |
| Sessions | Sessions in the tenant's own table. The session guard (`src/session/guard.rs`, feature `laravel`) is added to the `web` group and drops a session that carries another tenant's id or none | Refused (404, 503 or 500) before the session starts |
| Queue | Shared central queue. Each job carries its tenant (`stamp_dispatch`); `TenantJob` switches to it | Job fails |
| Storage | Per-tenant disk (`tenant_disk()`, `TenantDisk`, built): `storage/tenants/<id>/`, or one S3 bucket per tenant with its own credentials | `tenant_disk()` errors |
| Mail | Tenant settings and senders (`TenantMailers`, built as helpers). A default `tenant` mailer is (planned, blocked: the framework has no per-tenant mailer) | Send errors |
| Logs | Shared sinks; tenant lines carry `"context":{"tenant":"<id>"}` (`src/logging.rs`, built, with secret redaction) | Line is central |
| Broadcasting | Private or presence channels `tenant.<id>.<name>`, authorized against the current tenant | Subscription denied (403) |

**Refused** means the tenancy middleware answers without running the handler (ADR §1):
- 404 when the request has no tenant or the tenant is not active;
- 503 when the process's tenant pool budget is full (every open pool is in use), or the tenant's database settings changed while a request was using its pool. Both are temporary; the client may retry;
- 500 when the tenant's stored database settings (host or port) are invalid. Fix the tenant's settings.

**Not isolated in laravel-rust 0.3.0 (ADR §4).** Do not use these features for tenant data:
- search indexing (`Searchable` models);
- workflows;
- SMS (senders are shared);
- custom notification channels that write to the database;
- Slack interaction actions.

## Central only (shared, never holds tenant data)
- Central database: tenants, domains, modules, provisioning state, seed ledger, central migrations.
- Queue tables `jobs`, `failed_jobs`, `job_batches`, `job_batch_jobs`.
  - `failed_jobs` holds every tenant's failed jobs. Each row includes the tenant id and the job's data.
  - `queue:failed`, `queue:retry all` and `queue:flush` act on all tenants at once. `queue:retry <id>` and `queue:forget <id>` act on any tenant's failed job, with no tenant check.
  - Pending rows in `jobs` hold readable, unsigned job data and the tenant marker. See "Accepted risks".
- Worker and command cache traffic (`queue:restart`, `queue:pause`, error counts, debounce records), in the central `cache` table.
- Tenant registry cache and connection-pool budget (in process).
- Application key; broadcast connections and Reverb credentials; SMS senders; log sinks.
- The `central` mailer, the default disk, central routes (`Routing::routes`, restricted to central hosts except the shared-host exception in rule 7) and the health route.
- Scheduler and console commands, until they enter a tenant explicitly.

## Required configuration
Strict mode (`TENANCY_PRO_STRICT_MODE=true`, the default) checks the session settings (`SESSION_DRIVER`, `SESSION_CONNECTION`, `SESSION_TABLE`, `SESSION_DOMAIN`) at boot (`src/session/boot.rs`) and refuses to start if one is wrong. Without strict mode each is a warning. **The cache, queue and mail rows are not checked at boot yet (planned); you must set them correctly.** The last two rows are different:
- `tenant_disk()` checks the "Tenant S3 credentials" row each time it builds a disk.
- The "Server AWS credentials" row is your IAM requirement. This crate cannot check it.

| Setting | Required value | Why |
|---|---|---|
| `CACHE_STORE` | `database`, or the `tenant` store. A failover store may list only these | `memory` (the framework default) and `redis` are shared |
| `DB_CACHE_CONNECTION` | unset | A fixed connection puts every tenant's cache in one database, and its locks too, because an unset lock connection uses this one |
| `DB_CACHE_LOCK_CONNECTION` | unset | A fixed lock connection puts every tenant's locks in one table, where tenants block each other's same-named locks |
| `SESSION_DRIVER` | `database`, with `SESSION_CONNECTION` unset. Strict mode refuses `cookie`, which is the framework default, so set this explicitly | `file`, `redis` and `memory` are shared. A `cookie` session cannot be revoked, and the boot check cannot confirm that the session guard is in the `web` group. Without strict mode, `cookie` is a warning, and you must keep the session guard in the `web` group (ADR §5) |
| `SESSION_DOMAIN` | unset | Keeps the session cookie on one host |
| `DB_QUEUE_CONNECTION` | the central connection name | Unset, jobs pushed from a tenant request land in the tenant database, where no worker looks |
| `DB_QUEUE_FAILED_CONNECTION` and the batches connection | the central connection name | The batches connection has no environment variable; set `queue.batches.connection` in a config section. This covers every `database` queue connection, including the broadcast, mail and SMS queue connections |
| `MAIL_MAILER` and `mail.mailers` | `MAIL_MAILER=tenant`. In the application's `mail` config section, add `mail.add_mailer("tenant", MailerConfig::custom("tenant"))` and a `central` mailer with the central sending settings | You own these entries; the tenancy provider only registers the `tenant` driver. A mailer exists only for a `mail.mailers` key, and the defaults have no `tenant` or `central` mailer. Central mail names the `central` mailer (ADR §2) |
| Tenant S3 credentials | Set per tenant, each limited to that tenant's bucket | Without them the disk would use the server's own AWS credentials, which are the same for every tenant. `tenant_disk()` refuses to build a disk without them (ADR §7) |
| Server AWS credentials (instance role, environment) | No access to tenant buckets | Keeps the central disk's credentials from reaching tenant files. You enforce this with an IAM policy. Not checked at boot or when a disk is built |

Migrations:
- Tenant migrations include `laravel::cache::tables!()` and `laravel::session::table!()`.
- Central migrations include `laravel::queue::tables!()` and `laravel::cache::tables!()`.

Cache pruning (ADR Consequences, G18):
- `cache:prune` from the console cleans only the central database. Tenant cache tables are pruned by a planned `tenancy:cache-prune` job (not in `src/` yet), which runs hourly through the scheduler and dispatches one prune per active tenant. The mechanics and the lock behaviour are in ADR §Consequences, G18.
- Run the framework scheduler and a queue worker so that job runs.
- Until that job exists, no supported step removes tenant cache rows on a schedule. The automatic prune clears one database per interval per process, so most tenants' expired rows stay until their key is used again.

## Rules for tenant code
1. **Jobs** (ADR §3).
   - Declare `TenantJob` in `middleware()`. This includes queued event listeners.
   - Store keys, not `Model` fields.
   - In `failed` and in chain or batch callbacks, enter the tenant with `tenancy::within_tenant` (planned).
   - Do not use `debounce_for`.
   - Do not call `dispatch_sync` inside a transaction.
   - Do not call `attempt.release` on the `sync` connection: it drops the job without an error.
2. **Dispatch inside a transaction** waits for the commit and is discarded on rollback. The job can still be lost if the process stops between the commit and the push (ADR §3).
3. **Spawned work.** Use `laravel::task::spawn` or `task::background`, never a raw `tokio::spawn`. Never spawn inside `within_tenant` (rule 8).
4. **Files.** Use `tenant_disk()` (planned), never the default-disk functions. Serve tenant files with `Disk::download` from a tenant route. Attach tenant files to mail with `Attachment::from_bytes`.
5. **Cache.** Use the default store, `cache::store("tenant")`, or `TenantCache` for a shared store. Never flush a shared store. Never wrap a memoized repository (`Repository::memo()`) in `RepositoryBackend`: a memo keeps reads, misses included, for the rest of the request, so a `clear` from another process is not seen until the request ends.
6. **Broadcasts** (ADR §6).
   - Tenant events use `private` or `presence` channels named `tenant.{tenant}.<name>`, with a private `tenant` field set from the current tenant.
   - Name and authorize them with `tenant_channel` and `authorize_channel` (`src/broadcasting.rs`). Registering them with the framework's broadcasting is (planned).
   - `<name>` is at most 119 bytes.
   - Never put tenant data on `public` channels.
7. **Routes** (ADR §9, "Central routes"; D-010 in `plan/DECISIONS.md`).
   - Do not opt tenant routes out of the tenancy middleware.
   - Central routes are those registered with `Routing::routes`, plus the health route. They run without the tenancy middleware, on the central database.
   - **Central administration and central sign-in need the `domain` resolver, or a separate central host** that tenants never use. Register each central route inside `route.domain("<central host>")`. A route without a domain answers on every trusted host, tenant hosts included.
   - Never serve on a tenant host any central route that touches central data. The health route is the only exception.
   - On a shared tenant host, only central routes that touch no central data may appear, and under `path` no tenant id may equal their first path segment.
   - The crate cannot check these rules at boot; a planned test covers them.
8. **Commands and schedules** (ADR §1).
   - Prefer one job per tenant: inside `within_tenant`, only dispatch the job. The job does the tenant's work in its own context.
   - If the work must run in the command, run it inside `within_tenant`, one tenant at a time. On exit, including on an error or a panic, `within_tenant` restores the previous tenant marker. It refuses to switch from one tenant to another.
   - Inside `within_tenant`, do not call `task::spawn`, `task::spawn_blocking` or `task::background`. A spawned task shares the command's context, so it would see the next tenant's marker.
   - Never set the tenant marker (`tenancy_pro.tenant_id`) yourself.

## Resolvers and refusals

Every refusal, whatever the resolver or the reason, is the same 404: same status, headers and body. A client cannot tell a missing value from an unknown or invalid one. Nothing falls back to the central database. Domain and origin keys go through the shared registry cache (an unknown host is remembered). Id keys (path, header, query) do not use that cache; each one loads the tenant by id.

Header, query and origin trust their value only when the direct peer is in the trusted-proxy list. An absent peer is untrusted. `::ffff:10.0.0.1` counts as `10.0.0.1`. Domain and path have no trust rule, because the host and the path are the request itself.

| Resolver | Input read | Unknown value | Invalid value | Trusted-proxy rule | Tests |
|---|---|---|---|---|---|
| host/domain (default) | `Host` header, normalized | Not owned by any tenant: 404, remembered in the negative cache | Missing or malformed host or port: 404 | None | `domain_resolver_normalizes_the_host`, `domain_resolver_refuses_a_missing_or_bad_host` (`src/resolver/tests.rs`); `an_unknown_domain_is_refused_as_unknown_never_central` (`src/middleware/resolution/tests.rs`); `an_unknown_host_flood_reaches_the_central_database_once`, `a_foreign_record_is_never_cached_as_the_host_tenant` (`cache_tests.rs`) |
| path | First path segment, as a tenant id | No tenant with that id: 404 | Empty or invalid segment: 404 | None | `path_resolver_takes_the_first_segment`, `path_resolver_refuses_empty_or_invalid_segments` (`src/resolver/tests.rs`); `a_path_segment_resolves_by_id_without_the_backend`, `no_tenant_named_in_the_path_is_refused` (`src/middleware/resolution/tests.rs`) |
| header | The configured tenant header | Absent header names no tenant: 404. An id with no tenant: 404 | Invalid id: 404. Same header twice with different values: 404 | Header from a non-trusted or absent peer is refused. The default build trusts no proxy | `header_resolver_is_none_when_the_header_is_absent`, `header_resolver_reads_a_valid_id_and_refuses_an_invalid_one`, `header_from_an_untrusted_address_is_refused_not_used`, `header_without_a_known_peer_is_refused`, `with_no_trusted_proxies_every_tenant_header_is_refused` (`src/resolver/tests.rs`); `a_client_cannot_choose_a_tenant_by_sending_the_header_itself`, `the_default_build_trusts_no_proxy`, `a_duplicated_tenant_header_with_different_values_is_refused`, `an_ipv4_mapped_peer_is_the_same_peer_as_the_plain_ipv4_proxy` (`tests/resolver_headers.rs`) |
| query (opt-in) | `tenant` query parameter, matched exactly, not percent-decoded | Absent or empty value names no tenant: 404. An id with no tenant: 404 | Not a valid id (lowercase letters, digits, `_`, `-`, at most 64): 404. Repeated with different values: 404 | Value from a non-trusted or absent peer is refused before it is read | `query_from_an_untrusted_or_absent_peer_is_refused`, `absent_query_parameter_names_no_tenant`, `query_parameter_repeated_with_different_values_is_refused` (`src/resolver/tests.rs`); `an_invalid_value_is_bad_query_not_an_unknown_tenant`, `an_empty_value_names_no_tenant`, `the_parameter_name_is_matched_exactly` (`src/resolver/query_tests.rs`); `the_default_strategy_ignores_the_query_value`, `a_missing_unknown_or_invalid_query_value_is_the_uniform_404`, `the_query_value_from_an_untrusted_peer_gets_the_uniform_404` (`tests/resolver_query.rs`) |
| origin | Host of the `Origin` header, looked up as a domain | Absent header names no tenant: 404. A host no tenant owns: 404, remembered in the negative cache | Not an `http` or `https` origin with a valid host, or repeated with different values: 404 | Header from a non-trusted or absent peer is refused | `origin_from_an_untrusted_peer_is_refused`, `malformed_origin_is_refused_and_absent_origin_names_no_tenant`, `parse_origin_accepts_only_serialised_web_origins`, `parse_origin_refuses_out_of_range_ports` (`src/resolver/tests.rs`); `a_missing_or_unknown_origin_is_the_uniform_404`, `the_same_origin_from_an_untrusted_peer_gets_the_uniform_404`, `a_spoofed_forwarded_host_from_an_untrusted_peer_is_ignored` (`tests/resolver_origin.rs`); `the_origin_path_shares_the_cache_with_the_host_path`, `an_unknown_origin_is_remembered_across_both_domain_paths` (`src/middleware/resolution/bypass_tests.rs`) |

The query strategy is off unless the application builds it (`resolver::build` with `ResolverKind::Query`; `TENANCY_PRO_RESOLVER` is only a name in `TenancyConfig`; the application builds the resolver). With the default domain strategy, `?tenant=` is ignored.

## Suspending a tenant (ADR §8)
- New requests get 404 in processes whose registry was invalidated, and in all processes after `TENANCY_PRO_CACHE_TTL` (default 300 s).
- Requests and jobs already running finish.
- A queued job's next attempt fails into `failed_jobs`. After reactivation, run `queue:retry <ids>`.
- Broadcast deliveries already queued are still sent. Existing broadcast subscriptions stay open until the client disconnects.
- Data stays in place.

## Accepted risks (you control these)
- **Tenant credentials are stored readable in the central database** (ADR §7). `Secret` keeps tenant database passwords and (planned) S3 keys out of `Debug`, `Display` and serialized output. Code that logs the value from `expose()` leaks it. `Secret` does not encrypt the values. Anyone who can read the central database, or a backup of it, can read every tenant's credentials. Limit read access to the central database and its backups to the application and to operators who already have access to every tenant. Encryption at rest is out of scope for this crate.
- **Anyone who can write the central queue tables can run a job as any tenant** (ADR §3). Job rows in `jobs` and `failed_jobs` are plain, unsigned JSON. `TenantJob` trusts the tenant marker they carry, and `queue:retry` pushes a `failed_jobs` row again unchanged. Give write access to `jobs`, `failed_jobs`, `job_batches` and `job_batch_jobs` only to the application and its workers.

## Known limits in laravel-rust 0.3.0
- No global job middleware: a tenant job that forgets `TenantJob` sends raw queries to the central database. The tenant adapters refuse to run in it. A test helper (planned) checks for the middleware.
- One Reverb application for all tenants; isolation rests on channel names and authorization.
- No per-tenant log files; lines are tagged instead.
- No shared-bucket prefix for S3: one bucket per tenant.
- Mailers are fixed at startup; per-tenant sending lives in the custom transport.
- A Redis-backed `tenant` cache store needs its own client or must wrap `cache::store("redis")`.
- `Repository::flush` is public in 0.3.0 and empties every prefix of a shared store. The flush refusal in the isolation table applies only once the `tenant` store exists; until then, never call `flush` on a shared store.
- The rule that central code must not use cache keys starting with `tenant:` is not enforced; it is a convention. `TenantCache` cannot stop central code from writing or reading such a key directly.
- Losing or evicting a tenant's generation key (`tenant:<id>:gen`) drops that tenant's whole cache: every entry becomes unreachable and the next call starts a new namespace. That is a miss, never a leak, because a new generation is a never-used token.
- A repaired malformed generation is written with `put`, not compare-and-swap. Two concurrent repairers can each write a token; the effect is a miss only, never cross-tenant.
- A memoized repository (`Repository::memo()`) keeps reads for the rest of the request (`laravel-rust-cache-0.3.0/src/cache/repository.rs:82-107`). Do not wrap one in `RepositoryBackend`; a `clear` from another process would stay unseen until the request ends.
- A generation value that another process stored as a non-string (number or object) is treated as malformed and overwritten, so it cannot make every call for the tenant fail.
- `TenantCache::clear` hides a tenant's entries; it does not delete them. They stay in the shared store until their own TTL (at most 30 days) runs out.
- With the `path` or `header` resolver, all tenants share one session cookie per host. A browser holds one tenant session at a time.
- Host trust (B-2 in [ARCHITECTURE.md](ARCHITECTURE.md)): `TrustHosts` rejects tenant custom domains until D-010 is revised.
- No live-database run: the isolation tests use fakes and in-process stores. The MySQL and Redis tests are `#[ignore]`d.
