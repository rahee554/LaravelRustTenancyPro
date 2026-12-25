//! The framework's `database` store on a central SQLite file: a run waits in one application and
//! is finished by another, as after a restart.

use laravel::Application;
use laravel::config::workflow::DatabaseStore;
use laravel::testing::MakesConsoleRequests;
use laravel::workflow::{self, Resumed};

use super::tests::{Approval, id, output, start};
use super::{configure, register};
use crate::run_each::fixtures::Fixture;
use crate::tenancy::within_tenant;

#[allow(missing_docs)]
mod generated {
    laravel::db::migrations!(pub fn workflow_tables = "src/workflows/test_migrations");
}

fn application(fixture: &Fixture, connection: Option<&'static str>) -> Application {
    let runtime = fixture.runtime.clone();
    fixture.application_with(
        move |config| {
            config.queue.default = "sync".into();
            if let Some(name) = connection {
                let store = DatabaseStore::new().connection(name);
                config.workflow.add_store("database", store);
            }
            configure(config);
        },
        move |app| {
            app.instance(runtime);
            register(app);
            app.migrations().add(generated::workflow_tables());
        },
        |_| {},
    )
}

#[laravel::test]
async fn a_run_resumes_in_its_tenant_after_a_restart() {
    let mut fixture = Fixture::new(&["a", "b"], 2);

    let first = application(&fixture, Some("central"));
    first.command("migrate --force").await.assert_successful();
    let run = first.scope(async || start("a").await).await;
    drop(first);
    fixture.restart();

    application(&fixture, Some("central"))
        .scope(async || {
            for (tenant, expected) in [("b", Resumed::NotFound), ("a", Resumed::Delivered)] {
                let resumed = within_tenant(&id(tenant), |_| async {
                    workflow::resume("decision", "yes".to_owned()).await
                })
                .await
                .unwrap()
                .unwrap();
                assert_eq!(resumed, expected, "{tenant}");
            }
            assert_eq!(output(run).await.as_deref(), Some("a:yes"));
        })
        .await;
}

#[laravel::test]
async fn a_database_store_without_a_central_connection_is_refused() {
    let fixture = Fixture::new(&["a"], 1);
    application(&fixture, None)
        .scope(async || {
            let refused = within_tenant(&id("a"), |_| async { Approval {}.start().await })
                .await
                .unwrap();
            let error = format!("{:#}", refused.expect_err("refused"));
            assert!(error.contains("DB_WORKFLOW_CONNECTION"), "{error}");
        })
        .await;
}
