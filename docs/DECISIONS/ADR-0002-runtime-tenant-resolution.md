# ADR-0002: Tenant identification is a runtime strategy

Status: accepted (plan D-011, D-010).

Context: applications identify tenants differently (domain, path, header, authenticated user). A single fixed rule would not fit every laravel-rust application.

Decision: `TenantResolver` is a trait. `ResolverKind` picks one strategy at runtime. Host trust stays with the framework list plus the tenant resolver.

Consequences: unknown or invalid input fails closed. No tenant falls back to the central database. `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` has no effect at run time, and strict mode (the default) refuses it at boot. Resolver tests in src/resolver.rs cover each strategy.
