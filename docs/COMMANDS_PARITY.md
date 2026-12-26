Written for: engineers implementing and operating laravel-rust-tenancy-pro. Source: PHP `artflow-studio/tenancy` `src/Console/Commands` (read-only).

# Command parity with the PHP package

Status values: **planned** (named, not implemented), **done** (implemented and tested), **n/a** (replaced by a framework or design choice; the reason is given).
Nothing is marked done until it has a test. Checked against `src/commands.rs`, `src/commands/` and `tests/` on 2026-12-21: each **done** row below names the test that covers it (a test by path is `tests/<file>.rs::<fn>`; a lib test is `module::tests::<fn>`). A row without a named test is not done. Commands that need data access run through traits the application implements (`TenancyBackend`, `TenantAdmin`, `TenantConnections`); the crate ships MySQL implementations of them in `src/mysql/`, but the rows below are "done" only where a test covers them, and that test is usually against fakes. Live MySQL suites are separate from these rows and no row is marked done on the strength of one. `CHANGELOG.md` records which live and integration runs were made on 2026-12-21; it says not every file under `tests/` was run. A command is partial when it has tests but no recorded run.

Implemented commands: `tenant:migrate`, `tenancy:check`, `tenant:seed`, `tenant:backup`, `tenant:restore`, `tenant:create`, `tenant:list`, `tenant:show`, `tenant:drop`, `tenant:migrate-status`, `tenancy:server-list`, `tenancy:server-show`, `tenancy:server-status`. `tenant:activate`, `tenant:suspend`, `tenant:module:enable` and `tenant:module:disable` ran in the live setup test on MariaDB 10.4 and MySQL 8.4.13. `tenant:maintenance`, `tenant:schedule-drop`, `tenant:purge-due`, `tenant:run` and `tenant:rollout` are partial (written with tests, no recorded live run of the command). Every other command in this file is planned.

## Central and tenant migrations and seeders (D-005 to D-007)
| PHP command | Rust command | Status | Notes |
|---|---|---|---|
| (migration files, run by `migrate`) | `tenancy:migrate --central` | planned | Central registry only (D-005). |
| (migration files, run per tenant) | `tenant:migrate [<id> \| --domain=H \| --all] [--dry-run]` | done (fake backend) | Only pending work runs (D-007). With the MySQL backend a tenant on SQLite or PostgreSQL is refused. `--all` runs one tenant after the other (`tests/sqlite_commands.rs::tenant_migrate_takes_an_id_or_all`); `--concurrency` is `tenant:rollout`. Tests: `commands::tests::migrate_through_the_console_writes_only_pending`, `commands::tests::dry_run_through_the_console_leaves_the_row_count_unchanged`. The live MySQL test is `#[ignore]`d. |
| (none) | `tenant:rollout start [--canary=N \| --canary-tenant=ID...] [--batch=N] [--batch-pause=N]`, `tenant:rollout status`, `pause`, `resume`, `cancel`, `retry` | partial | Every tenant, a canary first, then batches; the state is in the central tables `tenant_rollouts` and `tenant_rollout_tenants`. Goes through the application's `TenancyBackend`. Tests written, no recorded run yet: `commands::tenant_rollout::tests`, `rolling::tests` (SQLite), `rolling::state::tests` (every state with every event). Live tests `tests/rolling_live.rs` (MySQL, MariaDB) and `tests/postgres_central_live.rs` are `#[ignore]`d. |
| tenants:run | `tenant:run <command> [--tenant=ID]... [--stop-on-failure] [--concurrency=N] [-- ARGS...]` | partial | Runs only a typed handler the application registered in `TenantCommands`, not any console command (see `docs/GUIDE.md`). Tenants are named by id, not domain. PostgreSQL tenants run when the runtime has that engine; no live run yet. Tests written for SQLite only: `commands::tenant_run::tests` (no recorded run yet), `run_each::tests`. |
| tenants:sync | `tenant:sync <resource> [--tenant=ID]... [--dry-run] [--delete --confirm=<resource> [--force]] [--concurrency=N] [--queue]` | partial | Copies the columns of a resource registered in `SyncResources` from central into tenants, one way (see `docs/GUIDE.md`). MySQL, MariaDB, SQLite and PostgreSQL tenants, on the engine stored with the tenant; no live run yet on any of them. Tests written: `syncing::tests` (SQLite), live type round trips `#[ignore]`d. No recorded run yet. |
| (none) | `db:seed --central` / `tenant:seed --domain=H --module=M` | `tenant:seed` done (fake backend); `db:seed --central` planned | Explicit only (D-006). `tenant:seed` refuses an inactive tenant and a module the tenant has not enabled, and runs each seeder on the tenant's private connection `seed:tenant:<id>`, on the engine stored with the tenant (`tenants.db_engine`); an engine that is not configured is refused. Tests: `commands::tenant_seed::tests::seeders_run_on_the_tenant_connection_once`, `a_module_that_is_not_enabled_or_has_no_seeder_is_refused`. |
| (none) | `tenancy:check [--domain=H]` | done (fake backend) | Pending migrations and seeders, read-only (D-007). Test: `commands::tests::check_through_the_console_is_read_only`. |

## Installation and lifecycle
| PHP command | Rust command | Status | Tests / reason |
|---|---|---|---|
| tenancypro:install | `tenancy:install [--engine=mysql\|mariadb\|postgres\|sqlite] [--dry-run]` | partial | Creates new files only. The written wiring runs in `tests/setup_sqlite.rs`, `tests/setup_postgres.rs` and `tests/agent_setup_wiring.rs`. Tests in `commands::tenancy_install::tests` (no recorded run yet). |
| tenancypro:uninstall | tenancy:uninstall | planned | not built |
| tenant:create | `tenant:create <id> --domain [--database] [--username --password-file] [--host \| --server]` | done (fake `TenantAdmin`) | `tests/commands_admin.rs::create_needs_a_password_file_with_a_username_and_never_prints_the_password`; `--password-file` is optional: `tests/commands_create_credentials.rs::create_without_a_username_or_password_file_succeeds` |
| tenant:pending-create | `tenant:pending-create [--count=N]` | partial (MySQL and MariaDB; no live run) | `tests/pending_create.rs::the_commands_fill_list_and_clear_and_need_a_pool`, `pending::tests::fill_tops_up_once_and_migrates_outdated_databases_first` |
| tenant:pending-list | `tenant:pending-list` | partial | `tests/pending_create.rs::the_commands_fill_list_and_clear_and_need_a_pool` |
| tenant:pending-clear | `tenant:pending-clear --confirm=pending [--force]` | partial | `commands::tenant_pending::tests::clear_needs_the_exact_word_and_force_in_production_for_every_input`, `pending::tests::clear_never_drops_a_database_that_a_tenant_names` |
| (none in reference) | `tenant:pending-migrate` | partial | `pending::tests::fill_tops_up_once_and_migrates_outdated_databases_first` (the logic, not the command) |
| tenant:delete | `tenant:drop <id> --confirm=<id> --now [--no-backup]` (renamed; without `--now` it names the scheduled deletion) | done (fake `TenantAdmin`) | With the MySQL backend a tenant on SQLite or PostgreSQL is refused. `tests/commands_admin.rs::drop_succeeds_only_with_confirm_and_refuses_otherwise` |
| tenant:list | `tenant:list` | done (fake `TenantAdmin`) | `tests/commands_admin.rs::list_and_show_print_no_credentials_and_unknown_fails` |
| tenant:activate | `tenant:activate <id> [--connection]` | done | `tests/agent_setup_wiring/live.rs::the_documented_setup_runs_from_an_empty_server_to_a_dropped_tenant` (live, MariaDB 10.4, 2026-12-24), `commands::tenant_status::tests::status_commands_are_in_the_framework_command_list`, `ops::admin::status::tests::active_activates_and_suspended_or_blocked_suspend`. Reference has no equivalent. |
| tenant:suspend | `tenant:suspend <id> [--connection]` | done | The same live test, `ops::admin::status::tests::activating_an_unfinished_create_is_refused_but_suspending_it_is_not`. |
| (none in reference) | `tenant:module:enable <id> <module>`, `tenant:module:disable <id> <module>` | done | Source `src/commands/tenant_module.rs`. Tests: `commands::tenant_module::tests` (in-memory store); the MySQL store (`src/mysql/modules.rs`) in the same live test. |
| (none in reference) | `tenant:module:check`, `tenant:module:show <id>` or `--type=<type>`, `tenant:module:plan [<id>] [--save]`, `tenant:module:type <id> <type> [--save]`, `tenant:create --type=<type>` | partial | Source `src/commands/tenant_module/`. Test on real SQLite tenant files: `module_file::scenario_tests::the_example_works_from_the_first_tenant_to_a_removed_module`. The same steps for MySQL, MariaDB and PostgreSQL are in `tests/erp_live.rs`; no recorded run yet. |
| tenant:migrate:fresh | `tenant:migrate-fresh <id> --confirm=<id> --force [--production] [--live] [--no-backup] [--seed]` | partial | Source `src/commands/tenant_migrate_fresh.rs` over `ops::fresh`. One tenant only; `--all` is refused. Tests (no recorded run yet): `ops::fresh::tests::every_combination_of_the_guards_drops_only_when_all_are_met`, `commands::tenant_migrate_fresh::tests::only_the_named_tenant_is_rebuilt_backed_up_and_seeded` (SQLite). No MySQL, MariaDB or PostgreSQL run. |
| (none in reference) | `tenant:schedule-drop <id> --confirm=<id> [--days=N] [--cancel]` | done | Source `src/commands/tenant_delete.rs` over `ops::delete`. Tests: `ops::delete::tests::schedule_refuses_without_confirm_active_central_unknown_and_bad_grace`, `ops::delete::tests::cancel_removes_the_schedule_and_unknown_tenants_error`; live: `tests/ops_backup.rs`, run on 2026-12-24. Reference has no equivalent. |
| (none in reference) | `tenant:purge-due [--execute] [--no-backup]` | done | Dry run unless `--execute`. Tests: `ops::delete::tests::dry_run_is_the_default_and_writes_nothing`, `ops::delete::tests::execute_backs_up_then_drops_then_clears_the_schedule`, `ops::delete::tests::a_failed_backup_means_no_drop_and_the_schedule_stays`, `ops::delete::tests::a_failed_drop_is_reported_and_stays_scheduled_for_retry`; live: `tests/ops_backup.rs`, run on 2026-12-24. Reference has no equivalent. |
| (none as a command) | `tenant:domain:list <id>`, `tenant:domain:attach <id> <domain>`, `tenant:domain:detach <id> <domain>`, `tenant:domain:primary <id> <domain>` | partial | Source `src/commands/tenant_domain.rs` over `urls::DomainManager`. Tests written against an in-memory `TenantAdmin`: `commands::tenant_domain::tests::the_domain_commands_attach_list_make_primary_and_detach`, `commands::tenant_domain::tests::refused_domain_commands_fail_and_write_nothing` (no recorded run yet). The MySQL statements (`src/mysql/admin/domains.rs`) have no live run. Guide: "Custom domains, the primary domain and tenant links". |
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
| tenant:db-users | `tenant:db-users list\|create\|repair\|rotate\|retire [<id>] [--all] [--confirm=] [--force]` (MySQL 8.0.21+, PostgreSQL) | partial | Written with tests over a fake server (`db_users::tests`, `db_users::plan::tests`, `commands::tenant_db_users::tests`); live tests `db_users_live_mysql` and `db_users_live_postgres` not run yet. |
| tenant:check-privileges | tenant:check-privileges | planned |
| tenancypro:cleanup-orphaned | tenancy:cleanup-orphaned | planned |
| tenancypro:debug-connection {domain} | tenancy:debug-connection {domain} | planned |
| tenancy:fix-databases | tenancy:fix-databases | planned |
| tenancy:test-connections | tenancy:test-connections | planned |
| tenant:tinker | tenant:tinker | planned; the framework has no `tinker` to build on. What to use instead: "Run commands" in [GUIDE.md](GUIDE.md) |
| tenancy:workers | tenancy:workers | planned |

## Usage (PARITY-USAGE-001)
| Reference command | Rust command | Status | Tests |
|---|---|---|---|
| tenants:usage | `tenant:usage [<id>...] [--all] [--json]` | partial (written with tests, no recorded run) | `commands::tenant_usage::tests::sqlite_sizes_match_the_files_and_a_missing_one_gives_exit_1`, `ops::usage::tests::one_unreachable_tenant_does_not_stop_the_rest_and_central_is_not_measured`, `ops::usage::tests::totals_and_failures_over_every_combination`. Live, ignored: `ops::usage::tests::a_live_mysql_database_is_measured`. No PostgreSQL run. Unlike the reference's `--disk`, only the tenant's local folders are measured. |

## Copy and conversion (TENANT-CONVERT-001)
These have no counterpart in the PHP package.

| Rust command | What it does | Tests |
|---|---|---|
| `tenant:convert <id> --to=ENGINE [--dry-run] [--confirm=<id>] [--status] [--abort] [--back]` | moves a tenant to another engine; keeps the old database | `moves::model_tests`, `transfer::`, `tests/convert_live.rs` |
| `tenant:copy <id> <new-id> --domain=HOST [--to=ENGINE] [--dry-run] [--all-rows] [--with-files]` | a new, inactive tenant from another one | the same |
| `tenant:discard-old <id> --confirm=<id> [--changed]` | removes the database a move kept, after a backup | the same |

## Cache, health and diagnostics
| PHP command | Rust command | Status |
|---|---|---|
| tenancy:cache-driver | tenancy:cache-driver | planned |
| tenancy:cache:warm | tenancy:cache:warm | planned |
| tenancy:clear-stale-cache | tenancy:cache-clear | planned |
| tenancy:doctor | `tenant:doctor [<id>] [--json]` (renamed) | partial: read-only checks, exit 1 on a failure. Tests in `commands::tenant_doctor::tests` (no recorded run yet) |
| (none) | `tenant:mark <id>` or `--all`, `[--apply]` | done: marks a tenant database as its own; only shows without `--apply`. Tests in `commands::tenant_mark::tests` and `identity::tests` |
| tenancy:health | tenancy:health [--detailed] | planned |
| tenancy:health-check | tenancy:health | planned (merged into tenancy:health) |
| tenancy:diagnose-performance | tenancy:diagnose-performance | planned |
| tenancypro:check-routes | tenancy:check-routes | planned |
| tenants:maintenance | `tenant:maintenance on` / `off` / `status` | done (`commands::tenant_maintenance::tests::on_status_and_off_round_trip_through_the_central_table`). Rust name is `tenant:maintenance`. |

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

Implemented from this list, with tests: `tenant:show` (`tests/commands_admin.rs::list_and_show_print_no_credentials_and_unknown_fails`), `tenant:restore` (`tests/backup_restore.rs::restore_refuses_another_tenants_dump_unless_forced`; the live round trip `tests/backup_live.rs` needs MySQL), `tenant:schedule-drop` and `tenant:purge-due` (`tests/ops_backup.rs`), `tenant:migrate`, `tenant:seed`, and `tenant:migrate-status` (`tests/commands_admin.rs::migrate_status_is_read_only_and_refuses_unknown_tenant`). Also implemented: `tenant:activate` and `tenant:suspend` have a live run on MariaDB 10.4 and MySQL 8.4.13; `tenant:maintenance` has tests and no recorded live run. Not implemented: `tenant:update`, `tenant:clone`, `tenant:health`, `tenant:pools`, `tenant:stats`, `tenant:cache-clear`, `tenant:rotate-credentials`, `tenancy:config`, `tenancy:status`.

Mapped to existing PHP commands: PHP `tenant:backup` maps to `tenant:backup` (same name, done, test `tests/backup_isolation.rs::backup_dumps_only_the_named_tenants_database_without_leaking_credentials`, with `tenant:restore`). Both work for MySQL and MariaDB (`mysqldump`, `mysql`). In progress, not tested yet: SQLite (`tests/backup_sqlite.rs`) and PostgreSQL (`pg_dump`, `pg_restore`, `tests/postgres_backup_live.rs`). They write to `storage/tenants/<id>/backups/` unless `TENANCY_PRO_BACKUP_DIR` is set; `TENANCY_PRO_MYSQLDUMP`, `TENANCY_PRO_MYSQL`, `TENANCY_PRO_PG_DUMP` and `TENANCY_PRO_PG_RESTORE` override the tool paths. `tenant:purge-due` makes the same backup for every engine. Stored routines, triggers and events are off by default: `tenant:backup` dumps those of MySQL only with `TENANCY_PRO_BACKUP_ROUTINES=true`, and `tenant:restore` accepts them only with `--allow-routines` (`--force` does not imply it). PHP `tenant:analytics` maps to `tenant:stats`, which is planned (not implemented).

## Workflows (PARITY-WORKFLOWS-001)
No command is added. The framework's `workflow:list`, `workflow:show`, `workflow:cancel`, `workflow:retry` and `workflow:recover` run as central code and see every tenant's runs. A tenant's runs carry the attribute `tenant`, so `workflow:list --attribute tenant=acme` lists acme's. Run inside `tenant:run`, they see that tenant's runs only.

## Database servers (SERVER-CMD-001)
Names are `tenancy:server-*` (the reference uses `tenants:server-*`). The server list is derived on every call from the application's default server, the admin connection's server, the tenants' stored placements and the registered servers (PARITY-SERVERS-001). No password is stored or printed: a registered server names the environment variable that holds it. Registry engines are MySQL and MariaDB; `pgsql` and `sqlite` are refused by name.

| Reference command | Rust command | Status | Tests |
|---|---|---|---|
| tenants:server-list | `tenancy:server-list` | done (fake `ServerDirectory`) | `commands::server_admin::tests::list_prints_one_line_per_server`, `directory::tests::list_prints_one_tab_separated_line_per_server` |
| (none) | `tenancy:server-show <host[:port]>` | done (fake `ServerDirectory`) | `commands::server_admin::tests::show_prints_one_server_and_fails_for_an_unknown_one`, `directory::tests::show_prints_one_server_and_refuses_an_unknown_one` |
| tenants:server-check | `tenancy:server-status` (exit 1 on a failed check) | done (fake `ServerDirectory`) | `commands::server_admin::tests::status_exits_zero_with_warnings_and_one_on_a_failed_check` |
| (none) | no command is output-shaped to leak a credential | done | `commands::server_admin::tests::no_server_command_prints_a_credential` |
| tenants:server-add | `tenancy:server-add <name> --engine --host --username --password-env --ca-file` | written, not run | `commands::server_admin::registry::tests` |
| tenants:server-trust | `tenancy:server-trust <name> [--confirm=<name>] [--force]` | written, not run | `servers::tests::trust_and_check_over_every_combination` |
| (none) | `tenancy:server-distrust <name> --confirm=<name> [--force]` | done (fake store) | `commands::server_admin::distrust::tests::trust_is_taken_back_only_when_confirmed_and_can_be_given_again` |
| (none) | `tenancy:server-check <name>` | written, not run | `commands::server_admin::registry::tests` |
| tenants:server-remove | `tenancy:server-remove <name> --confirm=<name> [--force]` | written, not run | `servers::tests::a_server_with_tenants_is_not_removed` |
| (none) | `tenant:create ... --server=<name>` | written, not run | no live test |
| (server reload) | n/a | n/a | Nothing is cached, so every call already re-reads the directory; a reload command would do nothing. |
