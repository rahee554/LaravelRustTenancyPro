# Test coverage

Status: **line-coverage percentages are not measured.** `cargo llvm-cov` instrumented builds fail on the Windows development host (`rustc` exited with code 101 while compiling the `laravel-rust` 0.4.0 dependency). Percentages will be recorded once the run works (on Linux CI, or with a fix for that host). Owner decision for TEST-ALL-001: the coverage gate is per-module tests plus the gap list below. Percentages are not measured and no tool is installed to measure them.

Run the tests in pieces with `scripts/test-pieces.sh` (see [TESTING.md](TESTING.md)). Real results from 2026-12-21: `--features mysql --lib` 558 passed, 0 failed, 2 ignored; the sqlite, postgres and default lib counts and the integration-file pass claim come from earlier runs in this session and are not re-run in this review. The live MySQL isolation and backup tests passed once on MySQL 8.4 (separate run).

The attribute counts below were re-taken on 2026-12-21 with `grep -rE '#\[(tokio::)?test\]'`: 631 in `src/`, 184 in `tests/` (35 top-level test files), and 13 `#[ignore` lines across both. They list test attributes found by searching the source (`#[test]`, `#[tokio::test]`, `#[laravel::test]`). It is **not** a pass/fail report: it counts tests that exist, not tests that were run in this review.

- Unit tests under `src/`: 631 attributes (2026-12-21 search; some are feature-gated, so this is not a pass count)
- Integration tests under `tests/`: 184 attributes in 35 top-level files (2026-12-21 search)
- Compile-fail cases (`trybuild`, `tests/ui/`, run by `tests/scope_compile.rs`): 9
- Property test: `tests/prop_host.rs` (8 tests, with `prop_host.proptest-regressions`); fuzz target `fuzz/fuzz_targets/host.rs`
- `#[ignore]`d (need a live server): incomplete list (a grep finds more, for example `src/mysql/admin/remove/tests.rs`, `tests/central_migrations_live.rs`, `tests/mysql_integration.rs`, `tests/postgres_canary.rs`, `tests/tenant_user.rs`): `src/commands.rs` (central migrations on MySQL, FEAT-004-F3), `src/cache/tests/redis.rs` (needs `REDIS_URL`), `tests/backup_live.rs`, `tests/concurrency.rs`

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
| postgres | `tests/postgres_canary.rs::live_canary_gate_and_url_handling` (offline gate); live, `#[ignore]`d and not run: `tests/postgres_canary.rs::tenant_a_role_is_refused_tenant_b_and_drop_removes_only_a` (feature `postgres`) |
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
| handoff | `src/handoff_tests.rs::a_fresh_handoff_token_signs_in_on_its_own_tenant_host` (unit only) |
| impersonation | `src/impersonation/token.rs::tokens_parse_only_in_their_exact_shape` (unit only) |
| signed | `src/signed.rs::signing_fails_closed_without_a_tenant` (unit only) |

## Gap list

1. Live MySQL: the isolation suite and the backup round trip passed once on MySQL 8.4 (2026-12-21, see the roadmap and CHANGELOG). The live PostgreSQL canary passed once on postgres:16; its CI run is pending a pushed branch (PG-LIVE-001-F). Repeated or CI runs are not recorded.
2. `handoff`, `impersonation` and `signed` have unit tests only. Next step: an integration test through a booted app (needs the framework request path).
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
