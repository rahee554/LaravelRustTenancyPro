# Structure

Generated from the source tree. Line counts are measured (`wc -l`, 2026-12-09), not estimated.

| Path | Lines | Concern |
|---|---|---|
| src/lib.rs | 67 | Public re-exports |
| src/config.rs | 96 | TenancyConfig (TENANCY_PRO_* env), boot validation |
| src/provider.rs | 34 | ServiceProvider: config, register (central migrations, commands), boot |
| src/laravel.rs | 163 | Module migration sets for the framework |
| src/migrations.rs | 45 | Central migrations (`tenants`, `domains`) registration |
| src/commands.rs | 152 | Console commands `tenant:migrate`, `tenancy:check` (D-007) |
| src/ops.rs | 264 | Framework-independent logic behind the commands |
| src/backend.rs | 76 | `TenancyBackend` trait: storage side of the commands |
| src/fake_backend.rs | 199 | In-process test double for `TenancyBackend` |
| src/identifiers.rs | 199 | SQL identifier validation and quoting (SEC-001) |
| src/modules.rs | 476 | Module catalog, ordering, disable rules. **Over the 300-line limit (D-012); split pending.** |
| src/plan.rs | 116 | Migration status, seeding decisions |
| src/registry.rs | 770 | Tenant registry and cache. **Over the 300-line limit (D-012); split pending.** |
| src/resolver.rs | 258 | Tenant resolution strategies (D-011) |
| src/visibility.rs | 153 | Module visibility |
| src/tenant.rs | 269 | Tenant, status, identifiers |
| src/secret.rs | 77 | Credential wrapper, redacted Debug and Display |
| src/assignments.rs | 137 | Tenant module assignments (tests in `src/assignments/tests.rs`, 210) |
| src/domain/ | 6 files, max 277 | Domain normalization, central domain set |
| src/pool/ | 8 files, max 265 | Per-tenant pool budget, leases, limits |
| src/middleware/ | 10 files, max 287 | Tenant context middleware |
| tests/provider_boot.rs | 64 | Real Application boot tests |
| tests/concurrency.rs | 173 | MySQL concurrency test (`#[ignore]`, needs a live server) |
| examples/basic/ | 22 | Example app, /tenancy/status route |

Rule: one concern per file, split before about 300 lines (D-012).
