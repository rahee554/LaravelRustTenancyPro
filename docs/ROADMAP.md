# Roadmap

Status of every planned task, read from the ForgeLoop plan. Nothing is marked done unless its acceptance checks passed and its reviews met the quorum.

## Done
- **Domain normalization and central-domain check**: tenant hosts are normalized and matched exactly.
- **Tenant identity, status and secret redaction**: `TenantId`, `TenantStatus`, `Secret` (never shown in `Debug` or `Display`).
- **Tenant registry**: bounded, time-limited cache with explicit invalidation and an invalidation epoch.
- **Central schema**: tenants, domains and module tables as framework migrations.
- **Module assignments and route visibility**: a tenant sees only its enabled modules.
- **Per-tenant connection routing and pool budget**: pools are bounded and leased pools are never evicted.
- **Tenant migration and status commands (first slice)**: `tenant:migrate` and `tenancy:check` against a backend you supply.
- **Module seeders with first-enable hook**: seeders run once per tenant and module.
- **Security review** of identifiers, secrets and fail-closed paths.
- **Isolation design (ADR-0004)**: the decision for every resource, recorded.
- **Per-tenant API surface**: tenant-only, central-only and universal route groups.
- **Tenant-isolated sessions and cookies**.
- **Tenant-rooted storage** with path traversal prevention.
- **Tenant-scoped broadcasting channels** and authorization.

## In progress
- **Tenant-scoped queues**: tenant identity on jobs and separate queue placement (in review).
- **Tenant-namespaced cache keys** and tenant-only cache clearing (in review).
- **Tenant-specific mail configuration** without global mutation (in review).

## Planned
- **Tenant id in structured logs** and redaction of tenant secrets. ADR-0004 currently tags logs only; per-tenant log isolation is an open owner question.
- **Cross-tenant canary isolation suite**: one test per isolated resource that tries to read another tenant's data.
- **Example Laravel Rust application** using the crate end to end.
- **Final pass on the user guide and logic docs** against the finished crate.

## Blocked on Docker Desktop
- **Real MySQL integration tests** on a disposable container.
- **Concurrency and pool-limit stress tests** (in-process checks pass; the MySQL run is pending).
- **Central migrations against a live MySQL** instance.

## Not in scope yet
- Publishing to crates.io. Requires explicit owner authorization.
- PostgreSQL and SQLite drivers (the design allows them; no driver is built).
- Redis-backed registry invalidation across instances.
- Deployment tooling for dedicated instances.
