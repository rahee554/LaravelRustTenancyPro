use laravel::console::Signal;
use laravel::db;
use laravel::testing::MakesConsoleRequests;

use super::*;
use crate::backend::BoxFuture;
use crate::maintenance::{MaintenanceStore, MemoryMaintenanceStore};
use crate::run_each::fixtures::{Fixture, Paged, owners};
use crate::run_each::{TaskFailure, TenantCommand, TenantRun};
use crate::tenant::TenantStatus;

/// Prints its tenant's row and its arguments; fails for the tenant named by `--fail=`.
struct Probe;

impl TenantCommand for Probe {
    fn handle<'a>(
        &'a self,
        run: TenantRun,
        args: &'a [String],
    ) -> BoxFuture<'a, Result<(), TaskFailure>> {
        Box::pin(async move {
            run.line(format!("owner={} args={}", owners().await?, args.join(" ")));
            if args.iter().any(|a| a == "--slow") {
                laravel::task::sleep(std::time::Duration::from_millis(100)).await;
            }
            let fail = format!("--fail={}", run.scope().tenant_id());
            if args.contains(&fail) {
                return Err(TaskFailure::new("asked to fail"));
            }
            Ok(())
        })
    }
}

fn app(fixture: &Fixture) -> Application {
    app_with(fixture, |_| {})
}

fn app_with(
    fixture: &Fixture,
    services: impl FnOnce(&mut Registrar) + Send + 'static,
) -> Application {
    let runtime = fixture.runtime.clone();
    fixture.application(move |app| {
        services(app);
        register(app);
        app.instance(runtime);
        let mut commands = TenantCommands::new();
        commands.register("probe", Probe).expect("valid name");
        app.instance(commands);
    })
}

fn fixture() -> Fixture {
    Fixture::with_status(
        &[
            ("a", TenantStatus::Active),
            ("b", TenantStatus::Suspended),
            ("c", TenantStatus::Active),
        ],
        10,
    )
}

#[laravel::test]
async fn a_registered_command_runs_for_every_tenant_with_its_arguments() {
    let fixture = fixture();
    app(&fixture)
        .command("tenant:run probe --concurrency=2 -- --fast x")
        .await
        .assert_successful()
        .assert_output_contains("owner=a args=--fast x")
        .assert_output_contains("owner=c args=--fast x")
        .assert_output_contains("b: skipped: suspended")
        .assert_output_contains("2 ok, 0 failed, 1 skipped");
}

#[laravel::test]
async fn a_failed_tenant_fails_the_command_and_stop_on_failure_stops() {
    let fixture = fixture();
    let app = app(&fixture);
    app.command("tenant:run probe -- --fail=a")
        .await
        .assert_failed()
        .assert_output_contains("a: failed: asked to fail")
        .assert_output_contains("c: ok");
    app.command("tenant:run probe --stop-on-failure -- --fail=a")
        .await
        .assert_failed()
        .assert_output_contains("c: skipped: not started");
}

#[laravel::test]
async fn named_tenants_only_and_unknown_tenants_and_commands_are_refused() {
    let fixture = fixture();
    let app = app(&fixture);
    app.command("tenant:run probe --tenant=c")
        .await
        .assert_successful()
        .assert_output_contains("1 ok, 0 failed, 0 skipped");
    app.command("tenant:run probe --tenant=c --tenant=nobody")
        .await
        .assert_failed()
        .assert_error_output_contains("unknown tenant `nobody`");
    app.command("tenant:run probe --tenant=Bad.Id")
        .await
        .assert_failed();
    app.command("tenant:run probe --concurrency=0")
        .await
        .assert_failed();
    app.command("tenant:run migrate:fresh")
        .await
        .assert_failed()
        .assert_error_output_contains("`migrate:fresh` is not registered")
        .assert_error_output_contains("Allowed: probe");
    app.command("tenant:run probe --tenant=c --tenant=c")
        .await
        .assert_successful()
        .assert_output_contains("1 ok, 0 failed, 0 skipped");
}

#[laravel::test]
async fn a_tenant_in_maintenance_is_skipped() {
    let fixture = fixture();
    let app = app(&fixture);
    app.scope(async || {
        db::default_connection()
            .unwrap()
            .query("INSERT INTO tenancy_maintenance VALUES ('tenant:c', NULL, NULL, 1)")
            .statement()
            .await
            .unwrap();
    })
    .await;
    app.command("tenant:run probe")
        .await
        .assert_successful()
        .assert_output_contains("c: skipped: in maintenance")
        .assert_output_contains("1 ok, 0 failed, 2 skipped");
}

#[laravel::test]
async fn a_registered_maintenance_store_is_used_and_never_replaced_when_it_cannot_be_built() {
    let fixture = fixture();
    let store = Arc::new(MemoryMaintenanceStore::new());
    store.set_failing(true);
    app_with(&fixture, move |app| {
        app.instance_as::<dyn MaintenanceStore>(store);
    })
    .command("tenant:run probe")
    .await
    .assert_failed()
    .assert_output_missing("a: ok")
    .assert_error_output_contains("the maintenance entries could not be read");

    app_with(&fixture, |app| {
        app.singleton_as::<dyn MaintenanceStore, _, _>(|_| async {
            Err(laravel::Error::msg("no store today"))
        });
    })
    .command("tenant:run probe")
    .await
    .assert_failed()
    .assert_output_missing("a: ok")
    .assert_error_output_contains("no store today");
}

#[laravel::test]
async fn a_run_that_breaks_off_prints_what_was_run() {
    let fixture = fixture();
    app_with(&fixture, |app| {
        app.instance_as::<dyn TenantSource>(Arc::new(Paged(vec![Some(vec!["a"]), None])));
    })
    .command("tenant:run probe")
    .await
    .assert_failed()
    .assert_output_contains("a: ok")
    .assert_output_contains("owner=a")
    .assert_output_contains("The run broke off")
    .assert_output_missing("hunter2")
    .assert_error_output_contains("the list of tenants could not be read");
}

#[laravel::test]
async fn an_interrupt_starts_no_further_tenant_and_still_reports() {
    let fixture = fixture();
    app(&fixture)
        .command("tenant:run probe --tenant=a --tenant=c -- --slow")
        .sends_signal(Signal::Interrupt)
        .await
        .assert_exit_code(130)
        .assert_output_contains("c: skipped: not started")
        .assert_output_contains("Interrupted");
}
