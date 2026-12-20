Written for: engineers implementing and operating laravel-rust-tenancy-pro. Source: PHP `artflow-studio/tenancy` `src/Console/Commands` (read-only).

# Command parity with the PHP package

Status values: **planned** (named, not implemented), **done** (implemented and tested), **n/a** (replaced by a framework or design choice; the reason is given).
Nothing is marked done until it has a test. As of this commit, no command is done.

## Central and tenant migrations and seeders (D-005 to D-007)
| PHP command | Rust command | Status | Notes |
|---|---|---|---|
| (migration files, run by `migrate`) | `tenancy:migrate --central` | planned | Central registry only (D-005). |
| (migration files, run per tenant) | `tenant:migrate [--domain=H] [--tenant=ID] [--all] [--dry-run] [--concurrency=N]` | planned | Only pending work runs (D-007). Domain-scoped. |
| tenants:run | `tenant:run <command> [--domain=H] [--all]` | planned | Runs any command per tenant. |
| (none) | `db:seed --central` / `tenant:seed [--domain=H]` | planned | Explicit only (D-006). |
| (none) | `tenancy:check [--domain=H]` | planned | Pending migrations and seeders, read-only (D-007). |

## Installation and lifecycle
| PHP command | Rust command | Status |
|---|---|---|
| tenancy-pro:install | tenancy:install | planned |
| tenancy-pro:uninstall | tenancy:uninstall | planned |
| tenant:create | tenant:create | planned |
| tenant:delete | tenant:delete | planned |
| tenant:list | tenant:list | planned |
| tenant:link | tenant:link | planned |
| tenant:manage | tenant:manage | planned |
| tenant:directories | tenant:directories | planned |
| tenancy:create-test-tenants | tenancy:create-test-tenants | planned |
| tenant:git:track | tenant:git:track | planned |
| tenancy-pro:link-assets | tenancy:link-assets | planned |
| tenancy:validate-integrations | tenancy:validate-integrations | planned |
| tenancy:migrate-scope | tenancy:migrate-scope | planned |

## Database
| PHP command | Rust command | Status |
|---|---|---|
| tenant:db | tenant:db | planned |
| tenant:check-privileges | tenant:check-privileges | planned |
| tenancy-pro:cleanup-orphaned | tenancy:cleanup-orphaned | planned |
| tenancy-pro:debug-connection {domain} | tenancy:debug-connection {domain} | planned |
| tenancy:fix-databases | tenancy:fix-databases | planned |
| tenancy:test-connections | tenancy:test-connections | planned |
| tenant:tinker | tenant:tinker | planned |
| tenancy:workers | tenancy:workers | planned |

## Cache, health and diagnostics
| PHP command | Rust command | Status |
|---|---|---|
| tenancy:cache-driver | tenancy:cache-driver | planned |
| tenancy:cache:warm | tenancy:cache:warm | planned |
| tenancy:clear-stale-cache | tenancy:cache-clear | planned |
| tenancy:doctor | tenancy:doctor | planned |
| tenancy:health | tenancy:health [--detailed] | planned |
| tenancy:health-check | tenancy:health | planned (merged into tenancy:health) |
| tenancy:diagnose-performance | tenancy:diagnose-performance | planned |
| tenancy-pro:check-routes | tenancy:check-routes | planned |
| tenants:maintenance | tenants:maintenance | planned |

## Feature modules (PWA, SEO)
| PHP command | Rust command | Status | Notes |
|---|---|---|---|
| tenant:pwa:enable / disable / status / test | tenant:pwa:enable / disable / status / test | planned | Maps to a module (D-002). |
| tenant:seo:enable / disable / status / generate-sitemap | tenant:seo:enable / disable / status / generate-sitemap | planned | Maps to a module (D-002). |

## Fastpanel (hosting panel integration, optional)
| PHP command | Rust command | Status | Notes |
|---|---|---|---|
| tenant:create-fastpanel | tenant:create-fastpanel | planned | Optional integration module only. |
| tenant:link-fastpanel | tenant:link-fastpanel | planned | Optional integration module only. |
| fastpanel:databases / users / sync-database / verify-deployment | fastpanel:* | planned | Optional integration module only. |

## Commands the specification adds (no PHP equivalent)
tenant:show, tenant:update, tenant:activate, tenant:suspend, tenant:clone, tenant:restore, tenant:health, tenant:pools, tenant:stats, tenant:cache-clear, tenant:rotate-credentials, tenancy:config, tenancy:status, tenant:migrate, tenant:seed, tenant:run.

Mapped to existing PHP commands: PHP `tenant:backup` maps to `tenant:backup` (same name, now also `tenant:restore`). PHP `tenant:analytics` maps to `tenant:stats`.
