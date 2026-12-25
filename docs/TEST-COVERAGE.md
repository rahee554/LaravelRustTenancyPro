# Test coverage

Status: **line-coverage percentages are not measured.** `cargo llvm-cov` instrumented builds fail on the Windows development host (`rustc` exited with code 101 while compiling the `laravel-rust` 0.4.0 dependency; the package now targets 0.5.0, and that host run is not repeated). Percentages will be recorded once the run works (on Linux CI, or with a fix for that host). Owner decision for TEST-ALL-001: the coverage gate is per-module tests plus the gap list below. Percentages are not measured and no tool is installed to measure them.

Run the tests in pieces with `scripts/test-pieces.sh` (see [TESTING.md](TESTING.md)). Real results from 2026-12-21: `--features mysql --lib` 558 passed, 0 failed, 2 ignored; the sqlite, postgres and default lib counts and the integration-file pass claim come from earlier runs in this session and are not re-run in this review. The live MySQL and MariaDB runs, the browser tests and the load runs are listed in the next section.

The attribute counts below were re-taken on 2026-12-21 with `grep -rE '#\[(tokio::)?test\]'`: 631 in `src/`, 184 in `tests/` (35 top-level test files), and 13 `#[ignore` lines across both. They list test attributes found by searching the source (`#[test]`, `#[tokio::test]`, `#[laravel::test]`). It is **not** a pass/fail report: it counts tests that exist, not tests that were run in this review.

- Unit tests under `src/`: 631 attributes (2026-12-21 search; some are feature-gated, so this is not a pass count)
- Integration tests under `tests/`: 237 test attributes in 39 top-level `.rs` files (2026-12-24 `grep -rhoE` count over `tests/`, including the subdirectory modules; not a run)
- Compile-fail cases (`trybuild`, `tests/ui/`, run by `tests/scope_compile.rs`): 9
- Property test: `tests/prop_host.rs` (8 tests, with `prop_host.proptest-regressions`); fuzz target `fuzz/fuzz_targets/host.rs`
- `#[ignore]`d (need a live server): 9 `#[ignore]` attributes under `tests/` (2026-12-24 grep): `tests/backup_live.rs` (3), `tests/central_migrations_live.rs`, `tests/concurrency.rs`, `tests/mysql_integration.rs`, `tests/ops_backup.rs`, `tests/postgres_canary.rs`, `tests/tenant_user/live.rs`. Also `src/cache/tests/redis.rs` (needs `REDIS_URL`) and `src/mysql/admin/remove/tests.rs` under `src/`. A skipped `#[ignore]` test is not a pass: it runs only with `-- --ignored`.

## Live, browser and load runs

These runs used throw-away servers and one local computer. None of them ran in CI, and GitHub has not run the workflows yet. Each row is evidence for its date and setup only.

| Date | What ran | Setup | Result |
|---|---|---|---|
| 2026-12-21 | PostgreSQL 16 live canary (`tests/postgres_canary.rs`, feature `postgres`) | `postgres:16` (16.16), throw-away | 1 test passed |
| 2026-12-23 | The same canary, re-run after the undo fix (recorded in `docs/TESTING.md`) | `postgres:16` | 1 test passed. Not yet re-run on Laravel Rust 0.5.0 |
| 2026-12-24 | Tests that need no server (features `mysql` and `sqlite`, laravel-rust 0.5.0) | Local | 1,059 passed, 0 failed, 14 ignored (they need a live server) |
| 2026-12-24 | Live suites: `mysql_integration`, `central_migrations_live`, `concurrency`, `backup_live`, `ops_backup`, and the live test of `agent_setup_wiring` | MariaDB 10.4.32, throw-away. The two backup suites also ran with the MySQL 8.4 client tools | Passed |
| 2026-12-25 | Live suites: `backup_live` (3 tests), `mysql_integration`, `central_migrations_live`, `ops_backup`, `agent_setup_wiring`, the drop-tenant lib test, `tenant_user`, `concurrency` | MySQL 8.4.13, throw-away, data in memory | 8 suites passed |
| 2026-12-25 | Browser tests of a sample application, every test | Redis, MySQL 8 and PostgreSQL, data in memory. The four that could not run are sessions on the second and third servers | 262 passed, 0 failed, 4 not testable, no browser console messages |
| 2026-12-25 | Mixed load for one minute: 14 tenants and 56 clients on MySQL 8, PostgreSQL 16 and SQLite at the same time | One local computer. MySQL and PostgreSQL on Docker tmpfs. SQLite on a file on disk | 35,043 replies, 2,102,580 database operations, 0 errors, 0 answers from another tenant |
| 2026-12-25 | Mixed load for twenty seconds with MariaDB added | Same as the row above | 11,944 replies, 716,640 database operations, 0 errors, 0 answers from another tenant |
| 2026-12-25 | The `tenant` cache store: one suite of entries, counters, locks, rate limits and clearing (`--lib cache::isolated::tests::live`) | MariaDB 10.4 (`mariadb://`), MySQL 8.4, PostgreSQL 17 and Redis, throw-away | 4 of 4 passed |

Throughput, the median of the runs on 2026-12-25 (operations per second at 1, 16 and 64 clients; SQLite on a file on disk, the servers on Docker tmpfs):

| Engine | 1 client | 16 clients | 64 clients |
|---|---|---|---|
| SQLite | 4,533 | 7,849 | 7,371 |
| MySQL 8.4 | 644 | 1,187 | 1,044 |
| PostgreSQL 16 | 768 | 1,577 | 1,410 |
| PostgreSQL 16, second sitting | 712 | 1,060 | 1,053 |
| MariaDB 10.11 | 731 | 1,168 | 1,073 |

Errors and answers from another tenant were 0 in all 90 of these runs.

Limits:

- One local computer, busy compiling during the runs, so the numbers carry noise. The second PostgreSQL sitting differed by up to a third.
- With MySQL 8.4 data on the Docker disk, not tmpfs, the server managed about 7 operations per second (one commit about 750 ms), and a 500-operation run hit the 30-second request limit. The code was the same.
- These are not benchmarks. They used an earlier build of the sample application.
- The runs were made before per-tenant folders, SQLite and PostgreSQL backups and the package's own test page were added. Run them again on the final code.

## Machine-checked rules {#machine-checked}

The critical rules are also checked by machine, for every input of a model. The contracts are in `proofs/`. Run them with `python .axonloop/axonloop.py prove`. The last run proved 28 contracts over 1,534,349 cases. Seven of the contracts are proofs of known defects in the PostgreSQL restore and in the purge. They show that the defects exist in the model, and those defects are being fixed.

These checks cover models of the rules, written in Python. They do not run the Rust code, so they do not replace the tests.

## Inventory by module (`src/lib.rs`)

Each row names one test that calls the module's public API (file::test, checked by grep on 2026-12-21). `src/` tests are unit tests; `tests/` files are integration tests.

| Module | Test |
|---|---|
| domain | `tests/prop_host.rs`; `src/domain/tests.rs::lowercases_uppercase_input` |
| tenant, secret | `tests/admin_ops.rs::create_validates_and_registers_with_a_normalised_domain`; `src/secret.rs::debug_and_display_are_exact_and_hide_the_value` |
| identifiers | `tests/public_api_pure.rs::identifiers_accept_safe_names_and_refuse_quotes` |
| modules | `tests/public_api_pure.rs::modules_resolve_in_dependency_order_with_core_first` |
| assignments | `src/assignments/tests.rs::load_builds_set_with_core_and_dependencies` |
| visibility | `tests/public_api_pure.rs::visibility_hides_modules_the_tenant_lacks_and_fails_closed` |
| plan | `tests/commands_admin.rs`; `src/plan.rs::only_missing_migrations_are_pending_in_run_order` |
| seeding | `src/seeding/tests.rs::enabling_a_module_twice_seeds_once` |
| laravel (module migrations) | `src/laravel.rs::tenant_gets_only_its_modules_in_dependency_order`; `tests/provider_boot.rs` |
| migrations (central) | `src/migrations.rs::register_adds_central_migrations_to_the_application_set`; live: `tests/central_migrations_live.rs` |
| config | `src/config.rs::central_fallback_is_refused_in_strict_mode_and_drives_fail_closed`; `tests/provider_boot.rs::central_fallback_is_refused_in_strict_mode` |
| provider | `tests/provider_boot.rs::default_configuration_boots` |
| backend | trait only; used through `tests/admin_ops.rs` with the test double |
| ops | `tests/admin_ops.rs::create_refuses_bad_input_duplicates_and_the_central_database`; `tests/isolation/backup.rs::backup_file_names_are_per_tenant` |
| commands | `tests/commands_admin.rs::commands_are_registered` |
| mysql | `src/mysql/account.rs::users_and_hosts_use_an_allow_list`; live (`#[ignore]`): `tests/tenant_user/live.rs` |
| postgres | `tests/postgres_canary.rs::live_canary_gate_and_url_handling` (offline gate); live, `#[ignore]`d, passed on PostgreSQL 16 (2026-12-21 and 2026-12-23), not re-run on Laravel Rust 0.5.0: `tests/postgres_canary.rs::tenant_a_role_is_refused_tenant_b_and_drop_removes_only_a` (feature `postgres`) |
| sqlite | `tests/sqlite_isolation.rs::each_tenant_gets_its_own_file_inside_the_directory` (feature `sqlite`) |
| database_mode | `tests/database_mode.rs::dedicated_tenant_uses_its_own_connection_never_the_default` |
| lifecycle | `src/lifecycle.rs::matching_tenant_enters_scope` |
| logging | `tests/isolation/logging.rs::secret_canary_never_appears_in_a_rendered_line` |
| scope | `tests/isolation/scope_queue.rs::job_body_receives_its_own_tenant_and_nothing_else`; `tests/scope_compile.rs` |
| tenant_settings | `src/tenant_settings/store/tests.rs::only_objects_or_null_are_accepted` |
| database | `src/database/endpoint.rs::splits_every_accepted_shape` |
| registry | `src/registry/tests.rs::warm_host_costs_one_loader_call` |
| resolver | `tests/resolver_headers.rs::a_client_cannot_choose_a_tenant_by_sending_the_header_itself`; `tests/isolation/resolver.rs::domain_names_its_own_tenant_and_no_other` |
| pool | `tests/concurrency.rs::ten_concurrent_tenants_stay_within_pool_limits`; `tests/isolation/routing.rs::each_tenant_leases_only_its_own_connection` |
| middleware | `tests/isolation/resolve_request.rs::unknown_forged_and_unmapped_hosts_are_refused_not_served` |
| routes | `tests/public_api_pure.rs::routes_classify_hosts_exactly` |
| queue | `tests/isolation/scope_queue.rs::job_restores_only_the_tenant_it_was_stamped_for` |
| storage | `tests/storage_isolation.rs::tenant_a_cannot_read_tenant_b_by_crafted_path`; `tests/isolation/storage_paths.rs::traversal_and_absolute_paths_are_refused` |
| cache | `tests/isolation/cache.rs::tenant_reads_only_its_own_value_for_the_same_name` |
| mail | `tests/mail_sink.rs::sender_of_another_tenant_is_refused_before_any_connection` |
| broadcasting | `tests/isolation/broadcast.rs::subscriber_is_authorized_for_its_own_tenant_channel_only` |
| session | `tests/session_boot.rs::strict_mode_refuses_shared_session_stores` |
| site | `tests/isolation/site.rs::each_tenant_sees_only_its_own_homepage` |
| handoff | `src/handoff_tests.rs::a_fresh_handoff_token_signs_in_on_its_own_tenant_host`; over HTTP `src/tenant_auth/tests/http.rs::a_handoff_is_an_ordinary_sign_in_and_a_missing_user_keeps_the_token` |
| impersonation | `src/tenant_auth/tests/store.rs::every_combination_redeems_as_decided_and_only_once`; over HTTP `src/tenant_auth/tests/http.rs::a_link_signs_in_once_on_its_own_tenant_with_a_new_session` |
| tenant_auth | `src/tenant_auth/tests/http.rs::a_session_of_one_tenant_is_a_guest_on_another_with_the_same_user_id` |
| signed | `src/signed.rs::signing_fails_closed_without_a_tenant` (unit only) |

## Gap list

1. Live MySQL: the suites passed on MySQL 8.4.13 (2026-12-25) and on MariaDB 10.4 (2026-12-24), see the table above. The live PostgreSQL canary passed on postgres:16 (2026-12-21 and 2026-12-23) and was not re-run on Laravel Rust 0.5.0; its CI run is pending a pushed branch (PG-LIVE-001-F). CI runs are not recorded.
2. `signed` has unit tests only. Next step: an integration test through a booted app (needs the framework request path). `tenant_auth` has HTTP tests on a SQLite central database; its live tests for MySQL, MariaDB and PostgreSQL (`src/tenant_auth/tests/live.rs`) are `#[ignore]`d, and there is no browser test.
3. `assignments`, `seeding`, `registry`, `tenant_settings`, `database`, `lifecycle` have unit tests only (they need a store or loader double). Next step: integration tests with the `tests/admin_common` builders.
4. `backend` is a trait with only a test double; no real implementation is tested without a live server.
5. `postgres` and `sqlite` tests run only with their features. Earlier 2026-12-21 runs: `--features postgres --lib` 538 passed, 1 ignored; `--features sqlite` lib 391 passed, `sqlite_isolation` 8 passed. Not re-run for this docs revision.
6. Line-coverage percentages are not measured (instrumented builds fail on this host; no tool installation allowed).

## Last run (2026-12-21, per piece, `--features mysql`, one cargo job at a time)

| Command | Result |
|---|---|
| `--test public_api_pure` | 5 passed, 0 failed |
| `--lib resolver::` | 25 passed |
| `--lib middleware::` | 43 passed |
| `--lib registry::` | 14 passed |
| `--lib pool::` | 18 passed |
| `--lib cache::` | 27 passed |
| `--lib mail::` | 39 passed |
| `--lib session::` | 15 passed |
| `--lib site::` | 12 passed |
| `cargo clippy --all-targets --features mysql -- -D warnings` | clean |
| `rustfmt --check tests/public_api_pure.rs` | clean |
