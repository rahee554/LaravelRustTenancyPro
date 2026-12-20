# Plan

Generated from AxonLoop. [x] done, [ ] remaining.

## Done (33)
- [x] ARCH-001: Write architecture and feature-parity docs from verified facts
- [x] FEAT-001: Domain normalization and central-domain check
- [x] FEAT-002: Tenant identity, status and secret redaction
- [x] FEAT-003: Tenant registry with bounded TTL cache and explicit invalidation
- [x] FEAT-004: Central schema as package migrations
- [x] FEAT-005: Module assignment persistence and route visibility
- [x] FEAT-006: Per-tenant connection routing and pool budget
- [x] FEAT-007: Tenant migration and status commands (first slice)
- [x] FEAT-008: Module seeders with first-enable hook
- [x] SEC-001: Security review of identifiers, secrets and fail-closed paths
- [x] FEAT-002-F1: Close critic-tests FAIL: secret.rs exact Debug/Display marker asserts (assert_eq on 'Secret("[redacted]")' and '[redacte
- [x] FEAT-004-F1: Close critic-tests FAIL: add a test that calls TenancyServiceProvider::register on a Registrar and asserts the central m
- [x] FEAT-004-F2: Parity follow-up: add PHP profile columns to tenants in a new migration (not an edit of the existing files): data, setti
- [x] FEAT-003-F1: Close critic-architecture FAIL: add a module-doc paragraph in src/registry.rs saying the caches are per-process (invalid
- [x] FEAT-003-F2: Fix reliability and test FAILs: (1) invalidation race: add epoch to TenantRegistry, bump in invalidate_tenant/forget_hos
- [x] ARCH-002: Decide per-tenant isolation scope and record ADR-0004
- [x] ISO-QUEUE-001: Tenant-scoped queues: tenant identity on jobs and separate queue placement
- [x] ISO-API-001: Per-tenant API surface: tenant-only, central-only and universal route groups
- [x] ISO-CACHE-001: Tenant-namespaced cache keys and tenant-only cache clearing
- [x] ISO-SESSION-001: Tenant-isolated sessions and cookies
- [x] ISO-STORAGE-001: Tenant-rooted storage with path traversal prevention
- [x] ISO-LOG-001: Tenant id in structured logs and redaction of tenant secrets
- [x] ISO-BROADCAST-001: Tenant-scoped broadcasting channels and authorization
- [x] ARCH-002-F1: Correctness review (pass with fixes): (1) add lock_connection (core src/config/cache.rs:278, DB_CACHE_LOCK_CONNECTION) t
- [x] ARCH-002-F2: Correctness fixes, cont.: (4) per-tenant cache prune not covered (cache/database.rs:101-128): add a consequence line or 
- [x] DOC-002: Write docs/BEST-PRACTICES.md from researched, verified practice
- [x] DOC-004: Refresh stale docs/ARCHITECTURE.md rows against src/provider.rs
- [x] ISO-SCOPE-001: TenantScope type required by tenant-owned repositories (fail closed by construction)
- [x] SITE-001: Per-tenant homepage: tenant-branded site served from the resolved tenant
- [x] PKG-QUALITY-001: State-of-the-art package quality gates: MSRV, cargo-deny, cargo-audit, fuzzing, property tests
- [x] DBMODE-001: Database mode: central default with optional dedicated database per tenant
- [x] CACHE-REDIS-001: Tenant cache keys over Redis with namespace isolation and tests
- [x] RESOLVER-002: Header resolver trust policy and faster resolution headers

## Running (2)
- [ ] BACKUP-001: Per-tenant database backup and restore commands
- [ ] SITE-001-F1: Uniform 404 end to end: unknown host, suspended tenant and unprofiled tenant must return identical body, type and header

## Planned (9)
- [ ] EXAMPLE-001: Example Laravel Rust application using the crate
- [ ] DOC-001: README and command reference from verified behaviour
- [ ] ISO-TEST-001: Cross-tenant canary isolation suite
- [ ] DOC-003: Final pass on docs/GUIDE.md and docs/LOGIC.md against the finished crate
- [ ] OPS-002: Tenant backup, restore and scheduled deletion commands
- [ ] CMD-001: Tenant lifecycle commands: create, list, show, drop, migrate-status
- [ ] MAIL-QUEUE-001: Per-tenant mail queues and tenant mail configuration
- [ ] CHANGELOG-002: Detailed CHANGELOG for every feature added so far
- [ ] BACKUP-001-F1: Audit fixes applied (collision no longer deletes an existing backup; path_in_dir rejects backslash and colon; collision 

## Blocked (9)
- [ ] TEST-001: Real MySQL integration tests on a disposable container
- [ ] TEST-002: Concurrency and pool-limit stress tests
- [ ] FEAT-004-F3: Run central migrations (tenants, domains) against a disposable MySQL instance and record the result; SQL is currently un
- [ ] ISO-MAIL-001: Tenant-specific mail configuration without global mutation
- [ ] ISO-DBUSER-001: Per-tenant database user with grants limited to the tenant's database (ADR-0005)
- [ ] COMPAT-001: Compatibility check against the latest laravel-rust release on every verify run
- [ ] TEST-ALL-001: Test every public module: coverage gate and gap list
- [ ] RESOLVER-002-F1: Wire the resolver into the HTTP layer: build RequestParts with the peer address and apply tenant_response_headers to ten
- [ ] RESOLVER-002-F1-F1: Blocked: the HTTP resolver middleware does not exist. No production code puts a TenantContext into a request, and the pe

## Cancelled (4)
- [-] FEAT-001-F1: tests.rs:179 map_or(true) asserts nothing; assert the ZWSP behaviour explicitly and document it (ex\u200Bample.com -> ex
- [-] FEAT-001-F2: tests.rs:41-61 loose matches! on ports: assert InvalidPort exactly for a.com:0, a.com:65536, a.com:123456
- [-] FEAT-001-F3: normalize.rs:43 ideographic full stop (U+3002) not stripped as trailing dot; fails closed; add a test documenting it
- [-] FEAT-001-F4: tests.rs:179 weak map_or(true) assertion for U+200B: assert exact result; normalize.rs:43 non-ASCII trailing dot (U+3002
