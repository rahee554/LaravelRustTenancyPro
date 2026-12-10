# ADR-0003: Migrations are scoped by module and kept in separate registries

Status: accepted (plan D-001 to D-007).

Context: the framework's migrator runs every registered migration. Tenants in one business (for example clothing) must not run another business's modules (for example electronics).

Decision: the module catalog (src/modules.rs) decides each tenant's migration set. src/laravel.rs builds a per-tenant `Migrations` set in dependency order and fails closed for unregistered modules. Central and tenant migrations are separate registries, and seeders run only when needed.

Consequences: each tenant's enabled modules are the only migrations it runs. Existing tests cover the catalog and the migration-set bridge. Open issue: src/modules.rs exceeds 300 lines and is pending a split (D-012).
