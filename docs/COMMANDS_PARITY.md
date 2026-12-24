Written for: engineers implementing and operating laravel-rust-tenancy-pro. Source: PHP `artflow-studio/tenancy` `src/Console/Commands` (read-only).

# Command parity with the PHP package

Status values: **planned** (named, not implemented), **done** (implemented and tested), **n/a** (replaced by a framework or design choice; the reason is given).
Nothing is marked done until it has a test. Checked against `src/commands.rs`, `src/commands/` and `tests/` on 2026-12-21: each **done** row below names the test that covers it (a test by path is `tests/<file>.rs::<fn>`; a lib test is `module::tests::<fn>`). A row without a named test is not done. Commands that need data access run through traits the application implements (`TenancyBackend`, `TenantAdmin`, `TenantConnections`); the crate ships MySQL implementations of them in `src/mysql/`, but the rows below are "done" only where a test covers them, and that test is usually against fakes. Live MySQL suites are separate from these rows and no row is marked done on the strength of one. `CHANGELOG.md` records which live and integration runs were made on 2026-12-21; it says not every file under `tests/` was run. A command is partial when it has tests but no recorded run.

Implemented commands: `tenant:migrate`, `tenancy:check`, `tenant:seed`, `tenant:backup`, `tenant:restore`, `tenant:create`, `tenant:list`, `tenant:show`, `tenant:drop`, `tenant:migrate-status`, `tenancy:server-list`, `tenancy:server-show`, `tenancy:server-status`. `tenant:activate`, `tenant:suspend`, `tenant:maintenance`, `tenant:schedule-drop`, `tenant:purge-due`, `tenant:module:enable` and `tenant:module:disable` are partial (written with tests, no recorded run). Every other command in this file is planned.

## Central and tenant migrations and seeders (D-005 to D-007)
| PHP command | Rust command | Status | Notes |
|---|---|---|---|
| (migration files, run by `migrate`) | `tenancy:migrate --central` | planned | Central registry only (D-005). |
| (migration files, run per tenant) | `tenant:migrate --domain=H [--dry-run]` | done (fake backend) | Only pending work runs (D-007). Domain-scoped. `--tenant`, `--all` and `--concurrency` are planned. Tests: `commands::tests::migrate_through_the_console_writes_only_pending`, `commands::tests::dry_run_through_the_console_leaves_the_row_count_unchanged`. The live MySQL test is `#[ignore]`d. |
| tenants:run | `tenant:run <command> [--domain=H] [--all]` | planned | Runs any command per tenant. |
| (none) | `db:seed --central` / `tenant:seed --domain=H --module=M` | `tenant:seed` done (fake backend); `db:seed --central` planned | Explicit only (D-006). `tenant:seed` refuses an inactive tenant and a module the tenant has not enabled, and runs each seeder on the tenant's connection `tenant:<id>`. Tests: `commands::tenant_seed::tests::seeders_run_on_the_tenant_connection_once`, `a_module_that_is_not_enabled_or_has_no_seeder_is_refused`. |
| (none) | `tenancy:check [--domain=H]` | done (fake backend) | Pending migrations and seeders, read-only (D-007). Test: `commands::tests::check_through_the_console_is_read_only`. |

## Installation and lifecycle
| PHP command | Rust command | Status | Tests / reason |
|---|---|---|---|
| tenancypro:install | tenancy:install | planned | not built |
| tenancypro:uninstall | tenancy:uninstall | planned | not built |
| tenant:create | `tenant:create <id> --domain --database [--username --password-file] [--host]` | done (fake `TenantAdmin`) | `tests/commands_admin.rs::create_needs_a_password_file_with_a_username_and_never_prints_the_password`; `--password-file` is optional: `tests/commands_create_credentials.rs::create_without_a_username_or_password_file_succeeds` |
| tenant:delete | `tenant:drop <id> --confirm=<id>` (renamed) | done (fake `TenantAdmin`) | `tests/commands_admin.rs::drop_succeeds_only_with_confirm_and_refuses_otherwise` |
| tenant:list | `tenant:list` | done (fake `TenantAdmin`) | `tests/commands_admin.rs::list_and_show_print_no_credentials_and_unknown_fails` |
| tenant:activate | `tenant:activate <id> [--connection]` | partial | `commands::tenant_status::tests::status_commands_are_in_the_framework_command_list`, `ops::admin::status::tests::active_activates_and_suspended_or_blocked_suspend`; no run recorded. Reference has no equivalent. |
| tenant:suspend | `tenant:suspend <id> [--connection]` | partial | `ops::admin::status::tests::activating_an_unfinished_create_is_refused_but_suspending_it_is_not`; no run recorded. |
| (none in reference) | `tenant:module:enable <id> <module>`, `tenant:module:disable <id> <module>` | partial | Source `src/commands/tenant_module.rs`. Tests: `commands::tenant_module::tests` (in-memory store); the MySQL store (`src/mysql/modules.rs`) has not been run against a server. |
| (none in reference) | `tenant:schedule-drop <id> --confirm=<id> [--days=N] [--cancel]` | done | Source `src/commands/tenant_delete.rs` over `ops::delete`. Tests: `ops::delete::tests::schedule_refuses_without_confirm_active_central_unknown_and_bad_grace`, `ops::delete::tests::cancel_removes_the_schedule_and_unknown_tenants_error`; live: `tests/ops_backup.rs`, run on 2026-12-24. Reference has no equivalent. |
| (none in reference) | `tenant:purge-due [--execute] [--no-backup]` | done | Dry run unless `--execute`. Tests: `ops::delete::tests::dry_run_is_the_default_and_writes_nothing`, `ops::delete::tests::execute_backs_up_then_drops_then_clears_the_schedule`, `ops::delete::tests::a_failed_backup_means_no_drop_and_the_schedule_stays`, `ops::delete::tests::a_failed_drop_is_reported_and_stays_scheduled_for_retry`; live: `tests/ops_backup.rs`, run on 2026-12-24. Reference has no equivalent. |
| tenant:link | tenant:link | planned | not built |
| tenant:manage | tenant:manage | planned | not built |
| tenant:directories | tenant:directories | planned | not built |
| tenancy:create-test-tenants | tenancy:create-test-tenants | planned | not built |
| tenant:git:track | tenant:git:track | planned | not built |
| tenancypro:link-assets | tenancy:link-assets | planned | not built |
| tenancy:validate-integrations | tenancy:validate-integrations | planned | not built |
| tenancy:migrate-scope | tenancy:migrate-scope | planned | not built |

## Database
| PHP command | Rust command | Status |
|---|---|---|
| tenant:db | tenant:db | planned |
| tenant:check-privileges | tenant:check-privileges | planned |
| tenancypro:cleanup-orphaned | tenancy:cleanup-orphaned | planned |
| tenancypro:debug-connection {domain} | tenancy:debug-connection {domain} | planned |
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
| tenancypro:check-routes | tenancy:check-routes | planned |
| tenants:maintenance | `tenant:maintenance on` / `off` / `status` | partial (`commands::tenant_maintenance::tests::on_status_and_off_round_trip_through_the_central_table`; no run recorded). Rust name is `tenant:maintenance`. |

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

Implemented from this list, with tests: `tenant:show` (`tests/commands_admin.rs::list_and_show_print_no_credentials_and_unknown_fails`), `tenant:restore` (`tests/backup_restore.rs::restore_refuses_another_tenants_dump_unless_forced`; the live round trip `tests/backup_live.rs` needs MySQL), `tenant:schedule-drop` and `tenant:purge-due` (`tests/ops_backup.rs`), `tenant:migrate`, `tenant:seed`, and `tenant:migrate-status` (`tests/commands_admin.rs::migrate_status_is_read_only_and_refuses_unknown_tenant`). Partial (tests, no recorded run): `tenant:activate`, `tenant:suspend`, `tenant:maintenance`. Not implemented: `tenant:update`, `tenant:clone`, `tenant:health`, `tenant:pools`, `tenant:stats`, `tenant:cache-clear`, `tenant:rotate-credentials`, `tenancy:config`, `tenancy:status`, `tenant:run`.

Mapped to existing PHP commands: PHP `tenant:backup` maps to `tenant:backup` (same name, done, test `tests/backup_isolation.rs::backup_dumps_only_the_named_tenants_database_without_leaking_credentials`, with `tenant:restore`; both need `TENANCY_PRO_BACKUP_DIR`, and `TENANCY_PRO_MYSQLDUMP` / `TENANCY_PRO_MYSQL` override the tool paths). Stored routines, triggers and events are off by default: `tenant:backup` dumps them only with `TENANCY_PRO_BACKUP_ROUTINES=true`, and `tenant:restore` accepts them only with `--allow-routines` (`--force` does not imply it). PHP `tenant:analytics` maps to `tenant:stats`, which is planned (not implemented).

## Database servers (SERVER-CMD-001)
Names are `tenancy:server-*` (the reference uses `tenants:server-*`). The server list is derived on every call from the application's default server, the admin connection's server and the tenants' stored placements, so no password is held or printed (security review H1).

| Reference command | Rust command | Status | Tests |
|---|---|---|---|
| tenants:server-list | `tenancy:server-list` | done (fake `ServerDirectory`) | `commands::server_admin::tests::list_prints_one_line_per_server`, `directory::tests::list_prints_one_tab_separated_line_per_server` |
| (none) | `tenancy:server-show <host[:port]>` | done (fake `ServerDirectory`) | `commands::server_admin::tests::show_prints_one_server_and_fails_for_an_unknown_one`, `directory::tests::show_prints_one_server_and_refuses_an_unknown_one` |
| tenants:server-check | `tenancy:server-status` (exit 1 on a failed check) | done (fake `ServerDirectory`) | `commands::server_admin::tests::status_exits_zero_with_warnings_and_one_on_a_failed_check` |
| (none) | no command is output-shaped to leak a credential | done | `commands::server_admin::tests::no_server_command_prints_a_credential` |
| tenants:server-add, -trust, -remove | n/a | n/a | Stored server registry with admin passwords is not ported (H1). |
| (server reload) | n/a | n/a | Nothing is cached, so every call already re-reads the directory; a reload command would do nothing. |
