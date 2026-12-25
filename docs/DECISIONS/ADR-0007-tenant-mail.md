# ADR-0007: Tenant mail and tenant mail queueing

Status: accepted (tasks ISO-MAIL-001 and MAIL-QUEUE-001). Extends ADR-0004 (isolation scope). Decided autonomously and recorded here; the owner can overrule it.

Written for: engineers sending or queueing email for a tenant. Code: `src/mail.rs`, `src/mail/error.rs`, `src/mail/policy.rs`, `src/mail/validate.rs`, `src/mail/queued.rs`, `src/mail/queue_job.rs`, `src/mail/framework.rs`, `src/queue/worker/runtime.rs` (`scope_for`). Tests: `src/mail/tests.rs`, `src/mail/policy/tests.rs`, `src/mail/queued/tests.rs`, `src/mail/queue_job/tests.rs`.

## Context
A tenant needs its own sender and transport credentials, and its queued mail must never be sent as another tenant. Both tasks were blocked on laravel-rust 0.3.0, which has no per-tenant mailer without changing global configuration.

## Findings on laravel-rust 0.4.0 (checked in the cargo registry source)
- Mailers are built once from the global `mail` config section at startup (`laravel-rust-notifications-0.4.0/src/mail.rs:232-236`, `MailManager::new`). `mail::mailer(name)` and `PendingMail` only select a mailer by name (`laravel-rust-0.4.0/src/mail.rs:123`).
- `Mail::add_mailer` mutates the global config (`laravel-rust-core-0.4.0/src/config/mail.rs:115`). `Drivers::extend` registers a driver factory by name, not a runtime tenant mailer (`.../mail/drivers.rs:81`).
- A `Message` can carry a `TransportOption` (`.../mail/message.rs:254`), but an option is data a transport reads (a Resend template or topic), not credentials, and it does not choose a mailer.
- The framework's queued delivery job `Deliver` stores a mailer name and the sealed email (`.../mail/pending.rs:408-411`) and sends through `MailManager::mailer(&name)` (`:425-427`). It cannot carry a tenant transport, and it has no tenant stamp.
- The 0.3.0 to 0.4.0 diff of the notifications crate for mail is limited to fake assertions (`assert_sent_to`, `assert_queued_to`), tracing spans and a `Debug` derive. The queue crate changed no signature used here (`Job`, `Queueable`, `PendingDispatch::on_queue`). So 0.4.0 does not remove the blocker.

## Decision
Option (b): a caller-supplied sink, as already built for ISO-MAIL-001, plus a crate-owned queue job for tenant mail. The crate neither adds a mailer to global config nor calls `add_mailer`.

1. **Settings per tenant, not global.** `TenantMailSettings` holds the sender and transport; the API key is a `Secret`. `TenantMailers::resolve` and `send_as` take a `TenantScope`, so no code can name a tenant by bare id. A tenant without settings gets `MailError::NoSettings`; there is no fallback to the default mailer or sender.
2. **Hardening kept.** Endpoints must be `https`, without userinfo and not private or loopback (SSRF). Recipients and subject refuse control characters and non-plain addresses (header injection). Errors never echo values. `Debug` of a transport prints the key as `[redacted]` and the endpoint as scheme and host only.
2a. **Status and sender (ADR-0004).** A status recorded with `TenantMailers::set_status` that is not `Active` refuses every resolve, send and queueing with `MailError::TenantNotServable`; replacing settings does not reset it. Mail always leaves with the tenant's one configured sender. A caller that names a `From` (`resolve_from`, `send_from`) is refused with `MailError::SenderMismatch` unless it equals that sender (local part exact, domain case-insensitive). Several verified senders per tenant are deferred.
3. **Queueing.** `queue_tenant_mail(scope, mailers, message)` validates now (a tenant without settings or a bad message queues nothing), seals the tenant id, recipients, subject and body together with the application key and pushes `TenantMailJob` to `tenant_queue_name(scope)`. The payload holds the tenant id and the sealed message and never a credential.
4. **Worker.** `TenantMailJob` opens the seal, requires the sealed tenant to equal the one shown in the payload, loads the tenant through `TenantJobRuntime::scope_for` (no pool lease, because mail needs no tenant database), refuses a tenant-mismatched queue, resolves the settings at send time and delivers through the registered `TenantMailService` sink. Missing, invalid, unknown or inactive tenants fail the job (or delete it, as `JobPolicy` says). A sink failure is retried (5 tries, 30 s then 2 min backoff); its own text is dropped.
   *Changed on 2026-12-24:* the tenant used to travel as `TENANT_MARKER` in the hidden context. Tasks spawned from one context share those values, so mails queued at the same time for two tenants could be stamped with each other's tenant, or leave a marker behind.
5. **Framework glue** (`tenant_message`, `tenant_mailer_config`) only builds values. Sending through `mail::to(..).send(tenant_message(..))` still uses the default mailer's transport; applications that need tenant credentials use the sink.

## Consequences
- The application implements `MailSink` (its HTTP client for Resend or its SMTP library). The crate ships no transport. A sink should be quick: `MailSink::deliver` is synchronous and runs inside the worker task.
- Queued mail needs `APP_KEY` and a registered `TenantJobRuntime` and `TenantMailService`. A worker without them fails the job; it never sends.
- Rotating a tenant's key takes effect for jobs already queued, because settings are read at send time. Removing a tenant's settings fails its queued mail.
- Mail does not appear in `mail::fake()` assertions, because it does not use the framework mail queue; use `queue::fake()` and `TenantMailJob`.

## Remaining risks
- `TenantMailSettings::new` does not prove that the tenant owns the `From` domain (DNS or provider verification is the application's job). The crate only enforces that mail uses the configured sender.
- A recorded status is a copy. `TenantMailService` holds its `TenantMailers` behind an `Arc`, so a status change after boot reaches a worker only through `TenantJobRuntime::scope_for`, which reloads the tenant and refuses an inactive one.
- A DNS name that resolves to a private address passes the endpoint check; the sink's transport must pin or re-check the resolved address.
- If the framework later adds per-message mailer selection by value, this ADR should be revisited so the sink can be replaced by a framework transport.
