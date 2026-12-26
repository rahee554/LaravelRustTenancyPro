# Structure

Generated from the source tree. Line counts are measured (`wc -l`, 2026-12-20), not estimated. Single files are listed by line count; a folder shows its file count and total lines, including its `tests` files.

## Top-level modules (`src/lib.rs`)
| Path | Lines | Concern | Feature |
|---|---|---|---|
| src/lib.rs | 100 | Public modules and re-exports | |
| src/config.rs | 129 | `TenancyConfig` (`TENANCY_PRO_*` env), boot validation | `laravel` |
| src/provider.rs | 111 | `TenancyServiceProvider`: config, register (central migrations, commands, middleware groups, session guard), boot | `laravel` |
| src/laravel.rs | 163 | Module migration sets (`ModuleMigrations`) | `laravel` |
| src/migrations.rs | 45 | Central migrations registration | `laravel` |
| src/commands.rs | 290 | `tenant:migrate`, `tenancy:check`, `tenant:seed`; `register` also adds the backup and admin commands | `laravel` |
| src/backend.rs | 87 | `TenancyBackend` trait: storage side of the migration commands | |
| src/fake_backend.rs | 235 | In-process test double for `TenancyBackend` (`#[cfg(test)]` only, not shipped) | |
| src/identifiers.rs | 264 | SQL identifier validation and quoting (SEC-001) | |
| src/modules.rs | 257 | Module catalog, ordering, disable rules (`modules/error.rs` 74: ModuleError and key validation; `modules/tests.rs` 150) | |
| src/plan.rs | 116 | Migration status, seeding decisions | |
| src/registry.rs | 287 | Tenant registry and cache (`registry/types.rs` 78: config and error types; `registry/tests.rs` 418) | |
| src/resolver.rs | 208 | Domain, path and header resolvers, response headers (D-011) | |
| src/visibility.rs | 153 | Module visibility | |
| src/tenant.rs | 287 | `Tenant`, `TenantId`, `TenantStatus`, `DatabaseName`, `TenantDatabase` | |
| src/secret.rs | 77 | Credential wrapper, redacted `Debug` and `Display` | |
| src/assignments.rs | 137 | Tenant module assignments (tests in `src/assignments/tests.rs`, 80 lines more) | |
| src/seeding.rs | 107 | Module seeders, seed ledger trait | |
| src/scope.rs | 177 | `TenantScope` and `CentralScope` (ISO-SCOPE-001) | |
| src/database_mode.rs | 264 | Default or dedicated database placement (ADR-0006) | |
| src/logging.rs | 209 | Tenant id in log lines, secret redaction | |
| src/queue.rs | 49 | Tenant queue names; worker in `src/queue/` | worker: `laravel` |
| src/storage.rs | 20 | Tenant-rooted disks; code in `src/storage/` | |
| src/cache.rs | 276 | `TenantCache` over a `CacheBackend` | |
| src/mail.rs | 224 | Tenant mail settings, `TenantMailers`; framework glue in `src/mail/framework.rs` | |
| src/broadcasting.rs | 100 | Tenant channel names and authorization | |
| src/session.rs | 72 | Session guard decisions; code in `src/session/` | guard: `laravel` |
| src/site.rs | 272 | Per-tenant homepage (SITE-001); code in `src/site/` | routes: `laravel` |
| src/ops.rs | 190 | Framework-independent logic behind the commands; code in `src/ops/` | |

## Folders
| Path | Files | Lines | Concern |
|---|---|---|---|
| src/domain/ | 6 | 605 | Host normalization, central domain set |
| src/pool/ | 8 | 1030 | Per-tenant pool budget, leases, limits |
| src/middleware/ | 14 | 1607 | Resolver step (`InitializeTenancy`), `TenantConnection` layer, not-found response, settings |
| src/routes/ | 6 | 661 | Tenant-only, central-only and universal route groups, guards |
| src/ops/ | 20 | 3175 | Migrate, admin (`TenantAdmin`), backup (`mysqldump`), restore (dump scanner) |
| src/commands/ | 2 | 335 | `backup.rs` (`tenant:backup`, `tenant:restore`), `tenant_admin.rs` (`tenant:create`, `list`, `show`, `drop`, `migrate-status`) |
| src/cache/ | 7 | 980 | Framework `Repository` adapter, generations, fakes, tests (Redis test is `#[ignore]`) |
| src/cache/isolated/ | 21 | 3325 | The cache stores `tenant` and `central`: keys, locks, generations, own database and Redis stores, boot checks, tests |
| src/queue/ | 6 | 824 | `TenantStamp`, `JobPolicy`, `TenantJob` middleware, dispatch, worker runtime |
| src/session/ | 6 | 806 | Boot checks, session guard, tests |
| src/site/ | 4 | 527 | Profile file source, renderer, assets, routes |
| src/storage/ | 4 | 491 | `TenantDisk`, path rules, settings |
| src/tenant_auth/ | 19 | 2976 | Tenant users: impersonation and handoff routes, session guard, member check, central table `tenancy_sign_ins` |
| src/mail/ | 2 | 324 | Includes `tests.rs`; `framework.rs` builds a framework `Message` and `MailerConfig` |
| src/central_console/ | 93 | 12000 | The test page of the Admin Console (ADR-0011, feature `central-console`); its routes and gate are in `src/admin_console/test_page/`. `provider.rs`, `mounting.rs` and `gate.rs` (switches), `call.rs` (what the console may ask), `guard.rs`, `access.rs`, `door.rs` (tenant probes), `options.rs`; `central/` runs the checks, `probes/` answers on tenant hosts, `operations/` maintenance, backup and restore, `demo/` the demo tenants; pages in `resources/central-console/` and `resources/tenant-console/` |
| src/rolling/ | 14 | 2420 | Rolling tenant migrations: `state.rs` (pure state machine), `store.rs` (central tables), `control.rs` (start, pause, resume, cancel, retry), `claim.rs` and `work.rs` (the worker), `status.rs`; the command is `src/commands/tenant_rollout.rs` |
| src/database/migrations/ | 9 | 536 | `000001` tenants, `000002` domains, `000003` tenant_seed_ledger, `000004` tenant_modules, `000005` tenant_deletions, `000006` the `db_engine` column of tenants, `2026_12_25_000001` tenant_rollouts and tenant_rollout_tenants, `2026_12_25_000009` tenant_pending_databases, `2026_12_25_000020` database_servers |

Rule: one concern per file, split before about 300 lines (D-012). Files over the limit today, tests apart: `src/tenant.rs` (403) and `src/tenant_settings.rs` (381).

## Outside `src/`
| Path | Concern |
|---|---|
| tests/ | 19 integration test files (about 96 tests) plus helpers `admin_common/` and `backup_common/`; `tests/ui/` holds 9 compile-fail cases (`trybuild`, run by `tests/scope_compile.rs`) |
| examples/basic/ | Example app: provider only, one `/tenancy/status` route in the `api` group (answers 404 without `with_http`) |
| fuzz/ | Fuzz targets (PKG-QUALITY-001) |
| scripts/ | `check-framework-version.sh`, `build-pages.sh` |
| docs/ | These Markdown files, `docs/DECISIONS/`, and the static site (`index.html`, `site/`) |
| plan/DECISIONS.md | Decision log |
| assets/ | Brand files (logo, mark, banner, brand kit) |
| .github/workflows/ | `ci.yml`, `pages.yml` |
