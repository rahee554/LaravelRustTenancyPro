# ADR-0004: Per-tenant isolation scope

Status: accepted (task ARCH-002, decision topic `isolation-scope`). Extends ADR-0002, D-010, D-011 and D-013. Supersedes nothing.

**Implementation status (checked against `src/` on 2026-12-20).** This ADR is the design, written before the code, so its "(planned)" markers below are the design-time state. Built since: resolver step `InitializeTenancy`, `TenantScope` (ISO-SCOPE-001), route groups (`src/routes/`), `TenantJob` and tenant queue names (`src/queue/`), `TenantCache` and the `RepositoryBackend` adapter (`src/cache/`), `tenant_disk` and `TenantDisk` (`src/storage/`), the session guard and session boot checks (`src/session/`), tenant channel names and authorization (`src/broadcasting.rs`), tenant id in logs and redaction (`src/logging.rs`), mail settings and helpers (`src/mail.rs`). Since 2026-12-25 also `tenancy::within_tenant`, `current_tenant`, `marked_tenant`, and `tenancy::spawn`, `stream` and `hold` (`src/tenancy/`, see the note in section 1). **Still not built:** the `tenant` framework cache store, the `tenant` mail driver (ISO-MAIL-001, blocked: the framework has no per-tenant mailer), boot checks for the cache, queue and mail settings (only the session checks exist), `tenancy:cache-prune`, and registration of tenant broadcast channels with the framework. Operator view with the same status: [ISOLATION.md](../ISOLATION.md).

Written for: engineers implementing and reviewing tenant isolation. This file holds the rationale, the rules and the evidence for the decisions recorded in `plan/DECISIONS.md`. The operator view (settings, rules for tenant code, limits) is [ISOLATION.md](../ISOLATION.md) and is not repeated here.

**Sources.** Paths are relative to `$CARGO_HOME/registry/src/index.crates.io-*/`, the laravel-rust 0.3.0 crates locked in `Cargo.lock`. Citations added in this revision were read on 2026-12-10. Citations carried over from the 2026-12-09 revision were verified then, and the queue, cache, context and database ones were read again on 2026-12-10. Short names: `lr` = `laravel-rust-0.3.0`, `core` = `laravel-rust-core-0.3.0`, `db` = `laravel-rust-database-0.3.0`, `http` = `laravel-rust-http-0.3.0`, `queue` = `laravel-rust-queue-0.3.0`, `cache` = `laravel-rust-cache-0.3.0`, `notif` = `laravel-rust-notifications-0.3.0`, `events` = `laravel-rust-events-0.3.0`, `search` = `laravel-rust-search-0.3.0`, `workflow` = `laravel-rust-workflow-0.3.0`. Framework guides linked from that source: `https://github.com/laravel/rust-framework/blob/0.x/docs/{queues,cache,session,filesystem,mail,broadcasting,context}.md` (0.x branch; links at lr `src/queue.rs:6`, `src/cache/mod.rs:30`, `src/session/mod.rs:7`, `src/storage.rs:9`, `src/mail.rs:46`, `src/broadcast.rs:28`, `src/context.rs:20`). Paths starting `src/` without a short name are this crate.

## Context
The owner requires queues, API routes, cache, sessions, storage, mail, logs and broadcasting to be isolated per tenant, each with a real 0.3.0 API. Framework facts:

- **F1 Connection scope.** `db::using_connection` (db `src/db.rs:607-614`; manager method `:358-361`) sets a `tokio::task_local!` default (core `src/db/defaults.rs:8-45`). `default_connection_name` reads it first (db `src/db.rs:317-321`); `default_connection` uses that name (`:369-372`). Stores whose `connection` is `None` resolve the connection on every operation and so follow the scope: database cache values (lr `src/cache/database.rs:62-67`) and locks (`:72-81`), database sessions (lr `src/session/database.rs:49-57`), database queue (queue `src/queue/database.rs:36-38`, `:374-376`).
- **F2 Context values.** `context::add` / `add_hidden` / `get_hidden` / `forget_hidden` (core `src/context/values.rs:44-46`, `:60-62`, `:91-93`, `:127-129`; re-exported lr `src/context.rs:24-26`). Log lines carry logged values, never hidden ones (lr `src/foundation/logging.rs:598-613`, `:798-802`). A dispatch copies both maps into the payload when the dispatch is awaited (`send`, queue `src/queue/dispatch.rs:129-137`, copy at `:135`; `src/queue/payload.rs:89-97`); the job runs in a fresh context with them restored (`payload.rs:332-343`). A fresh context starts with an empty connection scope (core `src/context/mod.rs:649`, `:653-659`) but keeps the caller's transaction (`:526-529`).
- **F3 Spawned work.** `laravel::task::spawn` and `task::background` carry the context and the scope (core `src/task.rs:203-212`, `:282-290`; captured at `src/context/mod.rs:438-447`, restored at `:484-492`). Inside a raw `tokio::spawn`, `Context::current()` is `None` (`:436-439`) and the context helpers panic (lr `src/context.rs:16-18`).
- **F4 Different lifetimes.** The connection scope is task-local and ends with its future (core `src/db/defaults.rs:30-45`). Context values are shared by every clone of a context (core `src/context/mod.rs:44`), including tasks started with `task::spawn`.

## Decision

### 1. Tenant marker, connection scope and accessors
**Writers.** Three places write the tenant state, and they always write the marker and the scope together from one `TenantId`:
1. The tenancy middleware. `TenantConnection` (`src/middleware/layer.rs:63-90`) runs the request inside `db::using_connection("tenant:<id>")` (name from `src/pool/connection.rs:7-9`) and refuses, without running the handler, a request it cannot give a tenant connection (`src/middleware/routing.rs:53-63`). **Refusal statuses** (`RoutingError::status`, `src/middleware/routing.rs:41-47`, sent by `src/middleware/layer.rs:81-84`, `:97-102`):
   - 404 for a missing or non-servable tenant (`routing.rs:43`);
   - 503 when the pool budget is exhausted or the tenant's settings changed under a leased pool (`routing.rs:44`; D-013);
   - 500 when the tenant's database settings are invalid (`routing.rs:45`; checked before any pool, `layer.rs:67-71`).

   Elsewhere this ADR says "refused (404, 503 or 500)" for this set. The middleware will also set (planned) `context::add("tenant", <id>)`, a log tag, and `context::add_hidden("tenancy_pro.tenant_id", <id>)`, the authoritative marker.
2. The `TenantJob` job middleware (planned, section 3).
3. A `tenancy::within_tenant(id, fut)` helper for commands, schedules and `failed` hooks (planned). It resolves the tenant, checks its status, leases its pool (D-013), and sets marker and scope around `fut` through a guard (below).

Application code never calls `add_hidden("tenancy_pro.tenant_id", ..)` or `db::using_connection("tenant:..")` itself. This is a review rule, and a planned test greps for both strings outside `src/`.

**No panics outside the application.** `add`, `add_hidden`, `get_hidden` and `forget_hidden` panic outside the application (their `# Panics` sections, core `src/context/values.rs:40-46`, `:56-62`, `:86-93`, `:121-129`). Each calls `Context::expect`, which calls `Context::current()` and panics on `None` (core `src/context/mod.rs:666-673`, panic at `:451-460`). The method that reads a value without panicking, `Context::value`, is private (`values.rs:179`). So every writer above, both accessors below and the guard's drop call `Context::current()` first. On `None` they return `NoTenant::OutsideApplication` (or skip the restore) and never call a context helper.

**Keeping them consistent (F4).** The scope belongs to one future. The marker belongs to the whole context, and every clone of a context shares its values (core `src/context/mod.rs:44`), including tasks started with `task::spawn`, `spawn_blocking` or `background` (core `src/task.rs:186-187`, `:219`, `:249`). So:
- In a request or job context, the marker is written once and never changed. The middleware and `TenantJob` each run in their own context (a request, or a fresh job context per F2).
- In a command or schedule, the context outlives each tenant. A loop that sets the marker for tenant A, then tenant B, is unsafe in two ways:
  - A task spawned for A shares the context, so it sees marker B while its scope is still `tenant:A`. A dropped `JoinHandle` does not cancel the task (`task.rs:188`), so the loop cannot reliably await it.
  - An error or panic that leaves the iteration early would leave marker A set. A dispatch after the loop would then copy A into its payload (F2), and `marked_tenant()` would return A in central code.
- Rule, in order of preference:
  1. **One job per tenant.** The command does only the dispatch inside `within_tenant`. The payload copies the marker when the dispatch is first awaited (queue `src/queue/dispatch.rs:129-135`), and the job runs in its own fresh context (F2).
  2. **`within_tenant` with a guard.** It refuses (`NoTenant::Conflict`) when the context already carries another tenant's marker. It saves the previous marker and tag, and a drop guard restores them (`forget_hidden` / `forget` when there were none). The guard runs on normal return, on `?` errors, on panic unwind and when the future is dropped.
     - Its drop calls `Context::current()` before any context helper. That returns `None` only when no task-local context is set (core `src/context/mod.rs:436-439`).
     - On `None`, the drop skips the restore and calls no helper, so it cannot panic. The marker then stays in that context's values. Only clones of the context can still read it, and rule 3 forbids spawning the tasks that would hold them.
     - Not verified: whether a guard dropped during task teardown sees `Some` or `None`. That depends on tokio's task-local drop order, which was not checked.
  3. **No spawning inside `within_tenant`.** Code inside it does not call `task::spawn`, `spawn_blocking` or `background`. This is a review rule, because no API reports whether a context is shared.
- **Dated note (2026-12-25, PARITY-CONTEXT-001, laravel-rust 0.5.0): `within_tenant` has no guard; it uses a context of its own.** A guard puts the marker back only at the end. While the work waits, code beside it in the same context (another `join!` branch, a task the command started) would read the wrong tenant's marker. `Internals::fresh`, `restore_values` and `run_work` (`laravel-rust-core-0.5.0/src/context/mod.rs:829`, `:964`, `:789`) make a new context with a copy of the caller's values, the way the queue enters a job (`laravel-rust-queue-0.5.0/src/queue/payload.rs:380-396`). The caller's context is never written, so return, error, panic and cancellation need no restore, and the open question about the guard's drop is gone. Rule 3 no longer applies: `tenancy::spawn` is allowed inside `within_tenant`. `Internals` is public in `laravel-rust-core` but not exported by the `laravel` facade; check it at each framework upgrade.
- **Dated note (2026-12-25): spawned work holds the lease.** Each path that enters a tenant leaves a weak reference to its pool lease in the context (`src/tenancy/hold.rs`). `spawn`, `stream` and `hold` turn it into a strong one; when the work that held the lease has ended, they refuse (`NoTenant::Ended`).
- The accessor checks for divergence (below), so any remaining divergence is an error and never a cross-tenant read.

**Accessors (planned).**
- `current_tenant() -> Result<TenantId, NoTenant>` is used by every adapter that touches tenant data. It returns the id only when all of these hold:
  1. `Context::current()` is `Some` (core `src/context/mod.rs:436-447`). Otherwise it returns `NoTenant::OutsideApplication`. This check runs first because `get_hidden` and `db::manager()` panic outside the application (core `src/context/values.rs:86-93`; db `src/db.rs:491-500`). **This is the panic guard: the accessor uses `Context::current`, not the panicking helpers, to detect "no context", and calls `get_hidden` only after it returns `Some`.**
  2. `get_hidden::<String>("tenancy_pro.tenant_id")` is `Some`. That call also returns `None` for a value that does not deserialize (`values.rs:82-84`). Otherwise `NoTenant::Missing`.
  3. `TenantId::new` accepts the value (`src/tenant.rs:58-71`). It is never unwrapped. Otherwise `NoTenant::Invalid`.
  4. `db::manager().default_connection_name()` equals `tenant_connection_name(&id)` (db `src/db.rs:317-321`; `src/pool/connection.rs:7-9`). Otherwise `NoTenant::ScopeMismatch`.
- `marked_tenant()` runs checks 1-3 only. It is for code that must find the tenant before any scope exists: `TenantJob`, `within_tenant` called from a `failed` hook, and the mail transport. Each of these then resolves the tenant through the registry and checks its status before acting.

Today `src/` has no `current_tenant` and writes no context values (searched `src/` for `context::`, `get_hidden`, `add_hidden`). The only tenant accessor in use, `TenantContext::tenant` (`src/middleware/context.rs:18-21`), returns a borrowed `&Tenant` and cannot panic. `TenantConnection` reads it through `request.extension()` (an `Option`) and maps every error to a response (`layer.rs:64-89`).

**Missing marker means an error.** No adapter falls back to the central database, a central namespace or a default tenant.

**Central fallback flag.** `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` is read in one place: the boot check that refuses it while strict mode is on (`src/config.rs:65-68`, run by `src/provider.rs:25-34`). No code path reads it to serve a request, job or task from the central database. With strict mode off, it is accepted and has no effect. Its doc comment (`src/config.rs:20`) describes behaviour that does not exist; correcting it is a code task (gap G16). Giving the flag any runtime effect needs a new ADR that supersedes this section.

`TenantId` is `[a-z0-9][a-z0-9_-]{0,63}` (`src/tenant.rs:58-71`; `a/../b` is rejected, `:174`). It contains no `/`, `.` or `:`, so it is safe as a path segment, a key prefix and a channel segment.

### 2. Mechanisms per resource

| Resource | Mechanism | Framework API (file:line) | When the tenant is missing |
|---|---|---|---|
| Queue | One central queue on an explicitly named central connection; marker in the payload; `TenantJob` re-enters the tenant (section 3) | `queue::Middleware` (queue `src/queue/middleware.rs:48-53`), `Job::middleware` (`src/queue/job.rs:37-44`), `Attempt::fail` / `release` / `connection` (`src/queue/attempt.rs:131-134`, `:118-124`, `:96-100`), `DatabaseQueue.connection` (core `src/config/queue.rs:282-284`, env `:309`) | `TenantJob` fails the job (section 3) |
| API routes | Tenancy middleware (resolver (planned) + `TenantConnection`) prepended to the `api` and `web` groups by the provider | `Registrar::middleware` (lr `src/container/registrar.rs:334-336`), `MiddlewareConfig::web` / `api` (http `src/http/middleware/pipeline.rs:1113-1123`), `MiddlewareGroup::prepend` (`:643-647`), `Routing::api` (http `src/routing/files.rs:31-36`) | Refused (404, 503 or 500, section 1); the handler never runs. Routes outside both groups (`Routing::routes`, `files.rs:38-42`) are central-only and restricted to central hosts (section 9, "Central routes") |
| Cache | Default store `database` with neither `connection` nor `lock_connection` fixed, so values and locks both live in the tenant DB. Redis or memory only through a named `tenant` store (planned) with keys prefixed `t:<id>:` | `DatabaseStore` fields `connection` / `lock_connection` (core `src/config/cache.rs:272-284`; env `DB_CACHE_CONNECTION`, `DB_CACHE_LOCK_CONNECTION`, `:300-313`); runtime resolution (lr `src/cache/database.rs:62-81`); `Drivers::extend` (cache `src/cache/drivers.rs:79-93`); `cache::store(name)` (cache `src/cache.rs:305`) | The `tenant` store errors and refuses `flush` (a flush empties every prefix, cache `src/cache/store.rs:106`). Strict boot refuses shared stores (section 9) |
| Session | `database` driver with no fixed connection, plus `TenantSessionGuard` (planned, section 5) | lr `src/session/database.rs:49-57`; `StartSession` (http `src/session/middleware.rs:59-116`); `Session::get` / `put` / `invalidate` (http `src/session/mod.rs:146`, `:194`, `:311-318`); `MiddlewareGroup::append` (pipeline.rs:637-641) | Refused (404, 503 or 500) before the session starts; the guard errors without a marker |
| Storage | Per-tenant disk built at run time (planned `tenant_disk()`): local root `storage/tenants/<id>/files/`, or one S3 bucket per tenant with its own credentials (section 7) | `storage::build` (http `src/storage.rs:267-277`; panics outside the application, `:273-275`), `LocalDisk` (core `src/config/filesystems.rs:125-136`), `S3Disk` (`:198-215`) | `tenant_disk()` errors, and calls `storage::build` only after `current_tenant()` succeeds |
| Mail | Default mailer = custom `tenant` mailer; its transport (planned) picks the tenant's settings at send time. Central mail names a `central` mailer | `Registrar::mail` (lr `src/container/registrar.rs:283-285`), `mail::Drivers::extend` (notif `src/mail/drivers.rs:81-95`), `Transport` (notif `src/mail/transport.rs:39-46`, run in the sender's task `:77-88`), `PendingMail::mailer` (notif `src/mail/pending.rs:60-66`) | The transport errors without a marker or for a non-active tenant, and refuses a `From` that is not a verified sender of the tenant |
| Logs | Tag only: each line in a tenant context carries `context.tenant`. No per-tenant sinks | `context::add`; JSON `context` object (lr `src/foundation/logging.rs:598-613`) | Untagged lines are central by construction |
| Broadcasting | Private or presence channels `tenant.<id>.<rest>` only, authorized against `current_tenant()` (section 6) | `Channels::private` / `presence` (http `src/broadcast/channels.rs:136-185`), `Routing::channels` (`:461-475`), `Channel` name rules (http `src/broadcast/mod.rs:123-137`) | The channel helper errors; the auth handler answers 403 |

**Mail configuration and its owner.** A mailer exists only for a key of `mail.mailers`: `MailManager::new` builds one mailer per key at startup (notif `src/mail.rs:232-236`). The framework defaults define only `resend`, `ses`, `log` and `failover` (core `src/config/mail.rs:71-74`). So the scheme needs three config entries and one driver:
- `mail.mailers["tenant"] = MailerConfig::custom("tenant")` (core `src/config/mail.rs:150-155`), added with `Mail::add_mailer` (`:115-119`) in the application's `mail` config section (example at `:30-42`). **Owner: the application operator.**
- `mail.default = "tenant"`, read from `MAIL_MAILER` (`:18`, `:93`). **Owner: the operator.**
- A `central` mailer entry with the central sending settings, for example `Resend` or `Ses`. **Owner: the operator.**
- The `tenant` driver (transport factory), registered with `Registrar::mail().extend("tenant", ..)` (lr `src/container/registrar.rs:259-285`). **Owner: `TenancyServiceProvider`** (planned).

The provider does not write the config entries, because it does not change the application's config (Alternatives rejected). Startup fails when the default mailer is not defined or a mailer's driver is not registered (check at notif `src/mail/drivers.rs:111-121`; error lr `src/foundation/mod.rs:1374-1377`; notif `src/mail.rs:298`). So a missing entry or a missing provider stops the application; it never sends tenant mail with central settings. Boot check 4 (section 9) also checks the `tenant` entry. The driver's factory runs once, on the mailer's first send (notif `src/mail/drivers.rs:76-80`; lr `src/container/registrar.rs:259-260`), so one transport value serves every tenant in the process. It must read the tenant on each `send`, never when it is built.

### 3. Queue

**Dispatch and transactions (atomicity).**
- `dispatch`, `bulk`, `chain` and `batch` inside a database transaction hold the push until the outermost transaction commits. They discard it if the transaction rolls back (queue `src/queue/dispatch.rs:25-30`, `:155-174`; `src/queue.rs:686-687`, `:743-744`).
- The transaction is detected on any connection (core `src/db/callbacks.rs:385-391`). So a job dispatched inside a tenant-connection transaction that rolls back is never pushed, and no worker sees it.
- The marker is copied when the payload is built, before the hold (`dispatch.rs:135`), so it is the dispatching tenant's even though the push runs later.
- The commit (tenant DB) and the push (central DB) are separate databases and are not atomic together. The push happens at most once. The job is lost if the process exits between commit and push. A failed push returns an `AfterCommitError` while the tenant data stays committed (`dispatch.rs:27-30`). Work that must not be lost needs an outbox in the tenant DB (gap G13).
- `dispatch_sync` does **not** wait for a commit (`src/queue.rs:792-797`). Its job runs in a fresh context that keeps the caller's transaction "so a job run now with `dispatch_sync` sees its caller's rows" (core `src/context/mod.rs:526-529`, `:653-659`). If the caller rolls back afterwards, the job's database writes roll back with it, but its side effects (mail, HTTP calls, broadcasts) do not. Rule: tenant code does not call `dispatch_sync` inside a transaction.
- The queue connection must name the central DB. With `connection: None`, the push would follow the tenant scope into the tenant DB's `jobs` table, where no worker polls (queue `src/queue/database.rs:36-38`, `:374-376`).

**Worker and `TenantJob` (planned).**
- Jobs run in a fresh context with the restored values and no connection scope (F2). `TenantJob` calls `marked_tenant()`, resolves the tenant through the registry, checks its status, leases its pool (D-013), and wraps `next.run()` in `db::using_connection`. Outcomes:
  - No marker, an invalid marker, or an unknown tenant: `Attempt::fail` with a typed `TenantUnavailable` error. The job fails for good and is not retried.
  - Tenant not `active`: `Attempt::fail` (section 8).
  - Pool budget exhausted: `Attempt::release` with a backoff on a queued connection. On an inline run it uses `Attempt::fail` instead (next bullet).
- **The `sync` connection drops released jobs.** "The `sync` connection doesn't run released jobs again" (queue `src/queue/attempt.rs:120-121`). `Payload::run_once` returns `Ok(())` for a released outcome (queue `src/queue/payload.rs:243-257`), so the caller sees success while the job never ran.
  - Consequence: on an inline run, `TenantJob` never releases. When `attempt.connection()` is `"sync"`, it fails the job so the caller gets the error. That is the name `dispatch_sync` uses (queue `src/queue/dispatch.rs:341-351`). It does the same for a connection the boot check lists as `ConnectionConfig::Sync` (core `src/config/queue.rs:130-131`).
  - An application job that calls `attempt.release` itself on `sync` is still dropped. This is framework behaviour, recorded here, not changed.
- **Before middleware.** Model fields are restored before job middleware runs (queue `src/queue/job.rs:372-391`), on the worker's default connection, which is central. Rule: tenant jobs carry keys, not `Model` fields (G1).
- **`failed` hooks.** The `failed` hook runs without middleware (queue `src/queue/middleware.rs:40-43`; `job.rs:393-403`) but with the restored values (`payload.rs:284-321`). A tenant job's `failed` hook enters the tenant with `within_tenant(marked_tenant()?, ..)`, which fails closed (G2).
- **Chain and batch callbacks** also run without job middleware, in a fresh context with the restored values and no scope (`payload.rs:209-222`, `:285-302`). They enter the tenant the same way.
- **Central-scope framework checks.** The debounce check runs before restore (`payload.rs:145`; `job.rs:52-57`). The batch-cancelled check runs before the run (`payload.rs:119-123`). The `max_errors` count runs in the worker before the attempt (queue `src/queue/worker.rs:216-221`; `job.rs:102-104`). All use central stores. Tenant jobs do not use `debounce_for` (G4).
- **Dated note (2026-12-24, laravel-rust 0.5.0):** unique and debounce keys are not tenant-scoped by the framework. A tenant job that sets `unique_for`, `unique` or `debounce_for` must build its `unique_id` and `debounce_id` with `tenant_unique_id` (`src/queue/dispatch.rs`). Without it, one tenant's dispatch can suppress another tenant's job. The framework computes the ids at dispatch (`laravel-rust-queue-0.5.0/src/queue/chain.rs:62-70`).

**Accepted risk: the central queue tables are trusted.**
- A pending row in `jobs` holds the payload as plain JSON (queue `src/queue/payload.rs:110-116`). The push inserts it as is (`src/queue/database.rs:59-62`, `:117-120`). That payload includes the job name, its data and `hidden_context` with the marker (`payload.rs:22-35`, `:89-97`).
- The payload is not signed. A search of the queue crate for `hmac`, `signature`, `sign(` and `encrypt` found only a decrypt in the cloud dashboard client (`src/queue/cloud/dashboard.rs:63`).
- The worker restores `hidden_context` into the job's fresh context (`payload.rs:334-342`), and `TenantJob` trusts the marker it finds there.
- **Consequence:** anyone who can write the central queue tables can run any registered job as any tenant. They can insert a row into `jobs`, or edit a `failed_jobs` row that `queue:retry` later decodes and pushes again unchanged (queue `src/queue/commands/failed.rs:168-175`).
- **Mitigation (operator):** only the application and its workers get write access to `jobs`, `failed_jobs`, `job_batches` and `job_batch_jobs` (table names from core `src/config/queue.rs:861-868`). Treat that access as access to every tenant.
- The search above found no payload signing in the 0.3.0 queue crate. Adding signing is out of scope for this crate.

**Failed-job records.**
- Location: the worker writes them to `queue.failed` (core `src/config/queue.rs:53`, `:753-816`; env `DB_QUEUE_FAILED_CONNECTION`, `:813`). The store binds its connection when the worker or the `queue:*` command builds it (queue `src/queue/worker.rs:47-53`; `src/queue/database.rs:293-296`).
  - Workers and commands start without a tenant scope, so even `connection: None` resolves to the central DB today. The strict check still requires an explicit name, so the location does not depend on where a worker is started.
- Not tenant-scoped: one central `failed_jobs` table holds every tenant's failures.
  - Each row stores the full payload, including `hidden_context` with the marker and the job's data, as plain JSON, plus the error text (`worker.rs:169-185`; `payload.rs:96-97`).
  - `queue:failed`, `queue:retry all`, `queue:forget` and `queue:flush` act across all tenants (queue `src/queue/commands/failed.rs:15-21`, `:85-90`).
  - `queue:retry` re-pushes the stored payload unchanged (`failed.rs:151-154`), so a retried job re-enters the same tenant through `TenantJob`.
  - Consequences: job data carries keys only (no personal data), error messages carry no tenant data, and access to `failed_jobs` is operator-level access to every tenant's job metadata.
- `sync` and `dispatch_sync` failures are not recorded. `run_once` runs the `failed` hook and returns the error to the caller (`payload.rs:243-251`).
- If `queue.failed` is `Discard`, failures are reported and dropped (core `src/config/queue.rs:764-765`).

### 4. Framework-owned jobs
Found by searching every `laravel-rust*-0.3.0` crate for `Job for`. **This crate does not isolate any of these jobs. None runs `TenantJob`, because their `middleware()` is the default or comes from application code.** Each runs in a fresh context with the marker restored and no connection scope (F2).

| Job (`NAME`) | Source | Touches the default DB? | Isolation |
|---|---|---|---|
| `laravel.broadcast.deliver.v1` | events `src/broadcast.rs:217-243` | No. Channels and payload are fixed at dispatch; credentials come from the worker's config (lr `src/broadcast.rs:32-38`) | Safe by channel naming (section 6). Not stopped by suspension |
| `laravel.mail.deliver.v1` | notif `src/mail/pending.rs:414-438` | No. Sends through the named mailer | Only through the `tenant` transport, which reads `marked_tenant()` and checks status |
| `laravel.sms.deliver.v1` | notif `src/sms/pending.rs:276-301` | No. Senders come from central `config.sms` (`:294-295`) | **Not isolated.** All tenants share the configured senders (G14) |
| notification channel jobs (`C::NAME`) | notif `src/notification.rs:383-407` | `C::send` runs in central scope | **Not isolated.** A channel that writes to the default DB writes to the central DB. Tenant channels must not use the default DB, or must enter the tenant themselves |
| queued listeners (`L::NAME`) | events `src/event/queued.rs:177-199` | Yes, as the listener's code does | Middleware come from `QueuedListener::middleware` (`:72`, `:184-186`). Isolated only when the listener declares `TenantJob` (same rule as jobs) |
| Slack actions (`A::NAME`) | notif `src/slack/interaction.rs:399-423` | `action.handle` runs in central scope | **Not isolated.** Actions enter the tenant themselves |
| `laravel.search.sync` | search `src/search/sync.rs:576-629` | Yes: reads rows on the worker's default (central) connection (`:390-398`) and deletes index entries for keys it does not find (`:388-389`); uses `debounce_for` (`:591-598`); index names share one global prefix (`:611`) | **Not isolated and harmful.** Tenant models must not be `Searchable` in 0.3.0 (G11) |
| `laravel.workflow.advance.v1` | workflow `src/workflow/advance.rs:391-429` | Yes: the run store uses the default connection unless `DB_WORKFLOW_CONNECTION` is set (core `src/config/workflow.rs:171-213`); steps run in a fresh context with restored values (`advance.rs:68-93`) and no scope | **Not isolated.** No workflows for tenant work in 0.3.0 (G12) |

### 5. Sessions: cookie adoption
How a session can cross tenants:
- **One cookie name for all tenants.** The cookie name is one application-wide value (`SESSION_COOKIE`, core `src/config/session.rs:47-50`), and so is the cookie path (`:51-53`).
  - With the `path` or `header` resolver (`src/resolver.rs:64-73`, `:114-150`), many tenants share one host, so the browser sends the same cookie to all of them.
  - With the `domain` resolver, a set `SESSION_DOMAIN` (`:54-57`) sends one cookie to every subdomain.
  - In every mode, a user can copy a cookie value from one tenant's host to another.
- **`cookie` driver: the session is adopted.** The whole session is in the cookie, encrypted with the one application key. `StartSession` decrypts it and starts the session with its attributes and id (http `src/session/middleware.rs:150-156`). This includes the logged-in user id `_auth.web.id` (http `src/session/mod.rs:518-520`). An old copy of the cookie keeps working until it expires, even after `regenerate` or `invalidate` (`mod.rs:290-292`, `:304-306`).
- **`database` driver: no adoption.** The id is looked up in the current tenant's own `sessions` table. An unknown id starts a new, random session (`middleware.rs:139-147`). Under `path` or `header`, the new cookie replaces the other tenant's cookie in that browser, so a browser holds one tenant session per host at a time.

What prevents adoption (planned `TenantSessionGuard`, appended to the `web` group so it runs after `StartSession`; default `web` order at http `pipeline.rs:989`):
- Session key `tenancy_pro.tenant_id` equals `current_tenant()`: continue.
- Key present and different: `Session::invalidate` (clears the attributes, new id and CSRF token, `mod.rs:311-318`), then write the current id, then continue as a guest.
- Key absent: also `invalidate`, then write the key. A session is never stamped with a tenant it was not created under, so cookie sessions issued before the guard existed cannot be adopted.
- No marker: the guard errors. In practice the tenancy middleware has already refused the request (404, 503 or 500, section 1).

The guard must run before anything reads the session's user. A planned HTTP test checks that a cookie copied from tenant A to tenant B yields a guest on B, for both drivers.

**Strict mode refuses the `cookie` driver** (boot check 3, section 9). It also refuses `SESSION_DOMAIN`.
- `cookie` is the framework default (core `src/config/session.rs:18-20`, `:107-109`), so a strict deployment sets `SESSION_DRIVER=database`.
- Why refuse it instead of allowing it with the guard: the boot check reads only configuration. It would also have to prove that the guard is in the `web` group as it ends up after the application's own middleware configuration.
  - `MiddlewareGroup::contains` exists (http `src/http/middleware/pipeline.rs:677-682`).
  - No API was verified that lets the provider read the final `web` group at boot. A group can also lose the guard later through `remove` (`:651`).
  - A cookie session also cannot be revoked (`mod.rs:290-292`, `:304-306`).
- With strict mode off, `cookie` is a warning, and the guard is still required.

### 6. Broadcast channel naming
- **Name.** Every channel carrying tenant data is private or presence and named `tenant.<id>.<rest>`. On the wire that is `private-tenant.<id>.<rest>` or `presence-tenant.<id>.<rest>`.
  - Allowed bytes are ASCII letters, digits and `_ - = @ , . ;`, and the full name, prefix included, is at most 200 bytes (http `src/broadcast/mod.rs:123-137`).
  - `TenantId` bytes are a subset of these, and an id has no `.`, so the `{tenant}` segment is unambiguous (pattern segments split on `.`, http `src/broadcast/channels.rs:204-223`, `:306-318`).
  - Length: `presence-` (9) + `tenant.` (7) + id (up to 64) + `.` (1) = 81 bytes, so `<rest>` is at most 119 bytes.
- **Publishing.**
  - A broadcast event names `private = "tenant.{tenant}.<rest>"` and holds a private field `tenant: TenantId` set from `current_tenant()?`. Placeholders may name private fields, and only `pub` fields are published (lr `src/broadcast.rs:4-5`, `:55-56`).
  - Anonymous sends use a planned `tenant_channel(rest) -> Result<String, NoTenant>` with `broadcast::private` / `presence` (events `src/broadcast/anonymous.rs:38`, `:47`).
  - Channel names are fixed at dispatch, so the delivery job needs no tenant (section 4).
- **Authorization.**
  - A planned wrapper registers `tenant.{tenant}.<rest>` on `Channels` and compares the `tenant` capture with `current_tenant()` before the application's handler runs. On a mismatch or a missing marker it denies, which `Channels` answers with 403 (`channels.rs:147-151`, `:177-181`).
  - The first matching pattern decides; a denial never falls through to another pattern (`channels.rs:130-131`).
  - The `/broadcasting/auth` route is in the `web` group (`channels.rs:461-475`), so the tenancy middleware has already set the tenant. Clients call the auth endpoint on the tenant's own host or path.
  - Presence member data comes from the authenticated user, never from request input (`channels.rs:24-26`).
- **Everything else is central.**
  - A pattern without the `tenant.{tenant}.` prefix is a central channel and carries no tenant data.
  - `public` channels never carry tenant data.
  - `Channels` implements `Debug` with every `(kind, pattern)` (`channels.rs:113-121`), so a planned test asserts each pattern is either tenant-prefixed or on an explicit central allow-list.
- **Why the name matters.** All tenants share one Reverb app (G7). The only thing keeping tenant A's client out of tenant B's channel is that tenant A's auth endpoint never signs a grant for a name whose `{tenant}` is B.

### 7. Storage: S3 credentials
- **Risk.** An `S3Disk` whose `credentials` is `None` signs requests with the AWS SDK's default credential chain (core `src/config/filesystems.rs:211`; http `src/storage/s3.rs:55-82`, credentials applied only at `:65-73`). `S3Disk::from_env` leaves `credentials` as `None` unless both `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` are set (`filesystems.rs:217-240`).
  - A tenant disk built without credentials therefore uses whatever credentials the process has, and they are the same for every tenant.
  - If those credentials can reach every tenant bucket, the bucket name chosen in code is the only isolation. A wrong bucket name then reads another tenant's files.
- **Decision.**
  - `tenant_disk()` (planned) builds an S3 disk only with the tenant's own credentials. These are stored as `Secret` in the tenant's storage settings in the central DB (planned; `Tenant` has only database settings today, `src/tenant.rs:154-163`). Each credential should reach only that tenant's bucket.
  - With no credentials, `tenant_disk()` returns an error and never builds a disk with `credentials: None`.
  - The process's own (ambient) credentials, used by the central default disk, must not be allowed to reach tenant buckets. That is an IAM policy for the operator; this crate cannot check it.
  - `copy_from` copies across buckets using the destination disk's client (`s3.rs:84-104`), so per-tenant credentials also stop cross-tenant copies.
- **Accepted risk: `Secret` hides output, not stored values.**
  - `Secret` replaces the value in `Debug` and `Display` and has no `Serialize` (`src/secret.rs:5-8`, `:22-32`). It does not encrypt.
  - `expose` returns the plain value (`:16-19`). The tenant's database password (`src/tenant.rs:153-154`) and the planned S3 keys are both `Secret` values.
  - When these are stored in the central DB as planned, they are stored readable. Nothing in `src/` encrypts a stored credential. Every `Secret::new` call in `src/` is in test code (for example `src/registry.rs:393`, inside `#[cfg(test)]` at `:350`), and no code writes credentials to a database yet.
  - **Consequence:** anyone who can read the central `tenants` data, or a backup of it, can read every tenant's database and storage credentials.
  - **Mitigation (operator):** restrict read access to the central DB and its backups to the application and to operators who already have access to every tenant.
  - Encryption at rest is out of scope for this crate.
- **Cost.** Each built `S3` value creates its own client lazily (`s3.rs:21-27`, `:55-57`), so building a disk per request builds a client per request (cost unmeasured). A per-tenant disk cache keyed by tenant and credential version is a follow-up.
- **Local disks.** Root `storage/tenants/<id>/files/`; the id cannot escape the root (section 1). Owner decision, 2026-12-25: `storage/tenants/<id>/` is the tenant's folder and holds everything of the tenant: `files/` (the disk), `database/` (its SQLite file) and `backups/`. The disk root is `files/` and not the folder itself, so no disk path, also not a public one, reaches the database or a backup. `TenantFolders` (`src/tenant_folder.rs`) is the one place that computes these paths, from a `TenantId` only.

### 8. Suspension and in-flight work
Statuses: `active` serves, while `inactive`, `suspended` and `blocked` serve nothing (`src/tenant.rs:107-125`). When a tenant leaves `active`:
- **New requests.** In a process whose registry has dropped the tenant (`invalidate_tenant`, `src/registry.rs:307-318`), new requests get 404 before any pool or handler (`src/middleware/layer.rs:67-74`, `src/middleware/routing.rs:58-61`; test `src/middleware/layer/tests/suspended.rs:8-38`). Other processes keep serving until the cache entry expires, up to `TENANCY_PRO_CACHE_TTL` (default 300 s, `src/config.rs:48-50`; "affects this process only", `registry.rs:311`).
- **In-flight requests** that already hold a lease run to completion on the tenant connection (`layer.rs:85-87`). Nothing cancels them.
- **Spawned work** carrying the scope keeps running. It holds no lease (D-013, B-3).
- **The tenant's open pool** is not closed by suspension. It is evicted as an idle pool (D-013) or explicitly with `PoolBudget::evict` (`src/pool/budget.rs:198`).
- **Queued jobs.**
  - A running job finishes. On its next attempt, `TenantJob` fails it with `TenantUnavailable`, so it goes to `failed_jobs` (section 3).
  - Its `failed` hook cannot enter the tenant, because `within_tenant` refuses a non-active tenant.
  - After the tenant is reactivated, an operator runs `queue:retry <ids>`, which re-pushes the payload with the marker intact.
  - Releasing instead was rejected (see Alternatives).
- **Framework-owned jobs.** Queued mail fails in the `tenant` transport. Broadcast deliveries already queued are still published (section 4).
- **Broadcasting.** Existing Reverb subscriptions are not revoked, because authorization happens only when a client subscribes (`channels.rs:233-285`). New subscriptions get 404 from the tenancy middleware.
- **Commands and schedules.** `within_tenant` refuses a non-active tenant.
- **Data at rest** (DB, cache, sessions, files) stays in place.

### 9. Central-only resources and strict-mode boot checks
**Why some resources stay central.** A resource is central when no 0.3.0 API can scope it to a tenant at run time, or when the framework uses it before any tenant is entered:
- it is configured once per process at startup (mailers G6, broadcast connections G7, log sinks G8, SMS senders G14);
- or workers and commands use it before job middleware runs (queue tables and `failed_jobs`, section 3; worker cache traffic such as `queue:restart` / `queue:pause`, lr `src/queue.rs:80-84`).

These resources never hold tenant data. Their inventory is kept only in ISOLATION.md ("Central only").

**Strict-mode boot checks** (planned). They run in `TenancyServiceProvider::boot`, which already reads `laravel::config()` (`src/provider.rs:25-34`). In strict mode each finding is a boot error; otherwise it is a warning. The settings and their required values are listed only in ISOLATION.md ("Required configuration"). The ADR keeps what each check reads and why:
1. **Queue storage is named central.** The check reads every `database` queue connection's `connection`, `queue.failed` and `queue.batches.connection` (core `src/config/queue.rs:282-284`, `:753-816`, `:851-870`). It covers the broadcast, mail and SMS queue connections (core `src/config/broadcasting.rs:26-28`, `src/config/mail.rs:95`, `src/config/sms.rs:78`). Reason: an unnamed connection follows the tenant scope, so a push lands in a tenant DB where no worker polls (section 3). The checker also records which connections are `ConnectionConfig::Sync`, for `TenantJob` (`:130-131`, section 3).
2. **The default cache store keeps values and locks in the tenant DB.** The check reads the default store (core `src/config/cache.rs:17`, `:58`; failover `:19`, `:67`) and a `database` store's `connection` and `lock_connection` (`:274`, `:278`; env `DB_CACHE_CONNECTION`, `DB_CACHE_LOCK_CONNECTION`, `:307`, `:309`). Reasons:
   - `memory` and `redis` are one namespace for all tenants.
   - A fixed `connection` puts every tenant's values in one database. A `lock_connection` of `None` falls back to that connection (`:277`; lr `src/cache/database.rs:72-76`).
   - A fixed `lock_connection` puts every tenant's locks, and their key names, in one `cache_locks` table, where same-named locks of two tenants block each other.
   - A failover is refused when any of its stores is refused.
3. **Sessions stay per host and in the tenant DB.** The check reads `session.domain` and the driver with its `connection` (core `src/config/session.rs:35-38`, `:54-57`, `:93-114`). The only accepted driver is `database` with no `connection`. Reasons:
   - A cookie domain spans tenants (section 5).
   - `file`, `redis`, `memory` or a fixed connection are shared stores.
   - `cookie` is refused because the check cannot see whether `TenantSessionGuard` is in the final `web` group, and a cookie session cannot be revoked (section 5).
   - A custom driver cannot be classified, so it is a warning, even in strict mode.
4. **Tenant mail goes through the `tenant` transport.** The check reads the default mailer (`mail.default`) and the `mail.mailers["tenant"]` entry, which must be a custom mailer whose driver is `tenant` (`MailerConfig::driver`, core `src/config/mail.rs:177-187`). Reason: any other default sends tenant mail with central settings (section 2, "Mail configuration and its owner").

**Central routes (D-010).** `Routing::routes` registers routes without a middleware group (http `src/routing/files.rs:38-42`). The tenancy middleware never runs on them, so they run in central scope on the central connection. Routes without a domain "answer on every trusted host" (http `src/routing/router.rs:326-327`), so a central route registered plainly would also answer on a tenant's host. Rules:
- **Which routes are central:** every route registered through `Routing::routes`, plus the health route, which runs before any middleware on every host (http `src/routing/files.rs:65-69`) and carries no tenant data.
- **Host restriction, `domain` resolver.** Every central route is registered inside `route.domain("<central host>")` (http `src/routing/router.rs:318-340`), one group per central domain. A domain pattern of literal labels matches one host exactly (http `src/routing/domain.rs:46-59`). The hosts are the D-010 central list, the same hosts as `trust_hosts` and `CentralDomains` (`src/domain/central.rs:7-34`).
- **A central path requested on a tenant host** matches no central route. If a `web` or `api` route has the same path, that route runs behind the tenancy middleware as the tenant. Otherwise the router answers 404 (http `src/routing/table.rs:782-783`, `:816-818`). A central route never runs for a tenant host.
- **Never served on a tenant host:** any route that runs without the tenancy middleware and reads or writes central data, such as tenant, domain and module administration, provisioning, operator tools and central sign-in. The health route is the only exception: it returns only a status (`files.rs:65-67`).
- **A tenant path requested on a central host** runs the tenancy middleware, which finds no tenant and answers 404 (`src/middleware/routing.rs:43`). The resolver step that sets the tenant is planned and must leave central hosts without a tenant (`CentralDomains::is_central`, `src/domain/central.rs:31-34`). Today `TenantConnection` answers 404 whenever no `TenantContext` was set (`routing.rs:58`).
- **A host that `TrustHosts` does not trust** gets 400 before routing (http `src/http/middleware/hosts.rs:9-17`). Tenant custom domains are not in the static list; that is B-2 in ARCHITECTURE.md.
- **`path` and `header` resolvers.** These resolvers ignore the host (`src/resolver.rs:118-130`, `:138-150`). On a host that tenants share, the router cannot keep a central route away from tenant requests. So the "never served on a tenant host" rule needs one of two setups:
  - **Central administration and central sign-in require the `domain` resolver, or a separate central host.** With `path` or `header`, every route that reads or writes central data is registered inside `route.domain("<central host>")` (http `src/routing/router.rs:338-340`). That host is on the D-010 central list and is never a host that tenants use.
    - On the central host, a central route takes precedence over a tenant route with the same path, because routes with a domain win over routes without one (`router.rs:326-327`).
    - Tenant routes still answer there, because they have no domain. The planned resolver step therefore checks `CentralDomains::is_central` (`src/domain/central.rs:31-34`) before it runs any strategy, so a central host never gets a tenant and the tenancy middleware answers 404. Today the `path` and `header` strategies do not do this.
  - **On the shared host, only central routes that touch no central data are allowed**, such as a public landing page. These are told apart by path only. Under `path`, a tenant id equal to such a route's first path segment would make the two ambiguous, so those first segments are reserved as tenant ids (planned check, G17).
  - This crate cannot check either setup at boot, because no route-table introspection API was verified (G10). It is a review rule, and the planned HTTP test below covers it.
- A planned HTTP test requests each central route on a tenant host and expects 404.

## Gaps in 0.3.0 (named, not invented around)
- **G1** No worker hook before job restore; model fields load on the central connection (`job.rs:372-391`). Mitigation: no `Model` fields in tenant jobs.
- **G2** Job middleware do not wrap `failed` (`middleware.rs:40-43`). Mitigation: `within_tenant` in `failed`.
- **G3** No global job middleware and no before-processing hook (events are `JobProcessed` and `JobFailed`, queue `src/queue/events.rs:47`, `:59`).
  - A tenant-dispatched job without `TenantJob` runs in central scope.
  - Its `current_tenant()` calls fail with `ScopeMismatch`, so the adapters refuse, but raw queries go to the central DB.
  - Mitigation: a review rule plus a test helper that asserts tenant jobs declare `TenantJob`.
- **G4** Debounce, batch-cancel and `max_errors` use central stores before or outside middleware. Debounce writes in tenant scope and reads in central scope.
- **G5** No storage driver extension point (the `Registrar` driver accessors, lr `src/container/registrar.rs:152-324`) and no per-request default disk.
  - `S3Disk` has no key prefix, so tenants use one bucket each (core `src/config/filesystems.rs:198-215`).
  - Built disks have no mount and so no local URLs (http `src/storage.rs:124-126`).
  - `Attachment::from_storage*` read only the default disk or a named disk (notif `src/mail/attachment.rs:113-129`, `:393-394`), so tenant files are attached with `from_bytes` (`:105-107`).
- **G6** Mailers are built once at startup (notif `src/mail.rs:222-243`) and a transport cannot change an `Email` (notif `src/mail/email.rs:18-22`).
- **G7** Broadcast connections are fixed at startup, and `Channels::via` picks only among configured connections (http `src/broadcast/channels.rs:187-192`). All tenants share one Reverb app.
- **G8** No per-tenant log sink. A `tracing` layer through `Registrar::logging` (lr `src/container/registrar.rs:346-348`) is deferred.
- **G9** No public API starts a fresh child context inside a running one.
  - `Internals::fresh` is not exported (core `src/context/mod.rs:518-529`).
  - `Application::scope` (lr `src/foundation/mod.rs:179-183`) needs the `Application` value, and no public way to get it inside a running command was found.
  - Hence the command rule; see section 1.
- **G10** Routes can opt out with `without_middleware::<TenantConnection>()` (http `src/routing/router.rs:352-356`). No route-table introspection API was verified. Mitigation: review and a route test.
- **G11** Search sync is not tenant-aware (section 4). Tenant models are not `Searchable` until a tenant-aware sync exists.
- **G12** Workflow runs and steps are not tenant-aware (section 4).
- **G13** Dispatch after a tenant commit is not atomic with the central push. A tenant-DB outbox is deferred.
- **G14** SMS senders are central config (notif `src/sms/pending.rs:292-297`). Per-tenant SMS would need a custom sender, not verified.
- **G15** No public runtime Redis cache store: only the config type is public (core `src/config/cache.rs:395`; cache `src/cache.rs:34-36`). A Redis `tenant` store must wrap `cache::store("redis")` or bring its own client.
- **G16** Doc comment `src/config.rs:20` claims a central-fallback behaviour that no code implements (section 1). Code task.
- **G17** Under the `path` resolver, nothing stops a tenant id from equalling a central route's first path segment (section 9, "Central routes"). Code task: refuse such ids when a tenant is created and at boot.
- **G18** Automatic database cache pruning is gated once per interval per process and per store, and also by a prune lock in the database it runs on. It does not reach every tenant DB (lr `src/cache/database.rs:20-22`, `:101-141`). See Consequences. Code task: the per-tenant prune job.
- **B-2** (`TrustHosts` rejects dynamic tenant domains, docs/ARCHITECTURE.md) still applies to every HTTP resource.

## Alternatives rejected
- **Per-tenant queue tables in tenant DBs:** no worker polls N tenant databases.
- **A per-tenant prefix on the framework cache manager:** the prefix is one application-wide string (cache `src/cache.rs:41-50`, `:101`).
- **Per-tenant mailers or Reverb apps in config:** config is fixed at startup (G6, G7).
- **Overriding the host application's cache, session or queue config from the provider:** silent changes. Checks and errors instead (section 9).
- **Tagging only:** labels do not stop cross-tenant reads.
- **Falling back to a central namespace when the marker is missing:** indistinguishable from lost context; violates fail-closed.
- **One accessor that trusts the marker alone:** misses marker and scope divergence (F4).
- **Releasing jobs of a suspended tenant:** each release counts toward `tries` (`attempt.rs:120`) and the `sync` connection drops released jobs. A long suspension would end in failure anyway, just later and less visibly.
- **Stamping a session that has no tenant key:** it would adopt cookie sessions issued before the guard.

## Consequences
- Tenant data at rest is physically separated for the DB, the default cache (values and locks), sessions and files. It is logically separated (prefix, channel name, tag) for a Redis `tenant` cache, broadcasting and logs.
- `failed_jobs` is a central store holding every tenant's job metadata (section 3).
- **Tenant databases can accumulate expired cache rows until a prune runs for that tenant (G18).**
  - The database store's background prune is gated by one `next_prune_check` per store per process (lr `src/cache/database.rs:20-22`, `:106-116`). It starts only after a write (`add`, `put_many`, `acquire_lock`, `:192`, `:308`, `:328`), and at most once per `prune_every`, default one hour (core `src/config/cache.rs:281-283`, `:296`).
  - The prune runs through `task::background` (`database.rs:122`), which carries the caller's connection scope (F3). It deletes expired rows from the `cache` and `cache_locks` tables of that one connection (`:145-158`).
  - **A second gate, in the database.** Before deleting, `prune_once_per_interval` takes the lock `laravel:cache:prune:<table>` (`<table>` is the values table, default `cache`), with a TTL equal to the interval. It takes the lock through the store's own `acquire_lock` (`database.rs:134-141`), which writes the lock to the `cache_locks` table of the scoped connection (`:327-343`, `:72-89`; default lock table `cache_locks`, core `src/config/cache.rs:295`). If the lock is held, the prune is skipped (`:136-138`). Nothing releases the lock, so it expires after one interval. The effect is at most one automatic prune per interval for each database, across all processes that share it.
  - So per interval each process prunes only the one DB, a tenant's or the central one, whose write came first after the interval passed, and only when the `laravel:cache:prune:<table>` lock in that DB is free. One store value serves every tenant in the process (`CacheManager::store` creates a store once and shares it, cache `src/cache.rs:124`, `:147-172`). Other tenants' expired rows stay. The prune never crosses tenants: it deletes only on the scope it was started in.
  - Single-key operations remove only the expired keys they touch (`get`, `:178-181`; `add`, `:195-199`; `forget`, `:249`). Expired rows that are never touched again stay until a prune runs on that tenant's DB. Expired rows are never returned as values (`get` `:179`, `many` `:300`, `increment` `:221`), so the cost is table growth, not a wrong read.
  - `cache:prune` (lr `src/cache/commands.rs:45-67`) resolves the default connection at call time (`database.rs:62-67`, `:322-325`). Run from the console with no tenant scope, it prunes only the central DB.
  - **Decision: a per-tenant prune job (planned).** The provider registers a `tenancy:cache-prune` command (`Registrar::commands`, lr `src/container/registrar.rs:385-387`) and an hourly schedule entry (`Registrar::schedule`, `:389-405`). They dispatch one job per active tenant (section 1, rule 1). Each job declares `TenantJob` and calls `cache::store(<default store>)?.prune()` (cache `src/cache.rs:305`; `Repository::prune`, `src/cache/repository.rs:604-614`), so it prunes that tenant's tables. That call reaches the store's `prune` (`repository.rs:612-614`; lr `src/cache/database.rs:322-325`), which takes no prune lock, so the job runs even when the automatic prune's lock is held.
  - **Operator step:** run the framework scheduler so the schedule entry fires, and keep a queue worker running for the jobs. Until the job exists, no supported step prunes tenant cache tables.
- Search, workflows, SMS, notification channel jobs and Slack actions are not isolated in 0.3.0 (section 4). Using them for tenant data is a review failure until gaps G11, G12 and G14 close.
- Every gap is a review rule with a test, or a deferred task. Operator settings and code rules: ISOLATION.md.

## Decision record
Decisions 1-7 are in `plan/DECISIONS.md`, section "ARCH-002 decision record". That section also lists the decisions not yet in the `axonloop.py` decision log, and says the recorded text wins if it disagrees with this ADR. The rules and evidence are in sections 1-9, Gaps, Alternatives and Consequences of this ADR.
