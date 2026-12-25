//! Runs through the framework's engine with the `memory` store and the `sync` queue, so every
//! advance that is due runs at once. Tenants are SQLite files.

use laravel::Application;
use laravel::context::add_hidden;
use laravel::db;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::queue::Queueable;
use laravel::testing::MakesHttpRequests;
use laravel::time::{Moment, Timestamp, ToSpan as _};
use laravel::workflow::{self, Resumed, Run, RunId, Started, Status, workflow};

use super::*;
use crate::queue::TENANT_MARKER;
use crate::run_each::fixtures::{Fixture, owners};
use crate::tenancy::within_tenant;
use crate::tenant::{TenantId, TenantStatus};

/// The framework's own test key.
const KEY: &str = "base64:2fl+Ktvkfl+Fuz4Qp/A75G2RTiWVA/ZoKZvp6fiiM10=";

/// Waits for `decision`, then returns it with the rows of the database its step runs on.
#[derive(Queueable)]
pub(super) struct Approval {}

#[workflow(name = "tenancy_pro.tests.approval")]
impl Approval {
    async fn handle(self, run: &Run) -> laravel::Result<String> {
        let decision: String = run.wait_for("decision").await?;
        let rows = run.step("read", in_tenant(|_| owners())).await?;
        Ok(format!("{rows}:{decision}"))
    }
}

/// Enters the tenant of the `x-test-tenant` header, as the tenancy middleware would.
#[derive(Clone, Copy, Debug)]
struct TestTenant;

impl Middleware for TestTenant {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let id = request
            .header("x-test-tenant")
            .and_then(|id| TenantId::new(id).ok());
        let Some(id) = id else {
            return Ok(next.run(request).await);
        };
        add_hidden(TENANT_MARKER, id.as_str());
        Ok(db::using_connection(format!("tenant:{id}"), next.run(request)).await)
    }
}

fn application(fixture: &Fixture) -> Application {
    let runtime = fixture.runtime.clone();
    fixture.application_with(
        |config| {
            config.app.key = Some(KEY.to_owned());
            config.queue.default = "sync".into();
            config.workflow.default = "memory".into();
            configure(config);
        },
        move |app| {
            app.instance(runtime);
            register(app);
        },
        |routing| {
            routing.routes(|route| {
                route.middleware(TestTenant).group(routes);
            });
        },
    )
}

pub(super) fn id(text: &str) -> TenantId {
    TenantId::new(text).expect("valid id")
}

pub(super) async fn start(tenant: &str) -> RunId {
    within_tenant(&id(tenant), |_| async { Approval {}.start().await })
        .await
        .expect("tenant")
        .expect("started")
}

pub(super) async fn output(run: RunId) -> Option<String> {
    let info = workflow::find(run).await.expect("find").expect("run");
    info.output().expect("output")
}

#[laravel::test]
async fn two_tenants_share_a_token_name_and_never_a_run() {
    let fixture = Fixture::new(&["a", "b"], 2);
    application(&fixture)
        .scope(async || {
            let (a, b) = (start("a").await, start("b").await);
            // Central code holds no tenant's token.
            let central = workflow::resume("decision", "central".to_owned()).await;
            assert_eq!(central.unwrap(), Resumed::NotFound);

            within_tenant(&id("a"), |_| async {
                assert!(workflow::find(b).await.unwrap().is_none());
                assert!(!workflow::cancel(b).await.unwrap());
                let listed = workflow::runs().await.unwrap();
                assert_eq!(listed.iter().map(|run| run.id).collect::<Vec<_>>(), [a]);
                let resumed = workflow::resume("decision", "yes".to_owned()).await;
                assert_eq!(resumed.unwrap(), Resumed::Delivered);
                assert!(workflow::find(a).await.unwrap().is_some());
            })
            .await
            .unwrap();

            assert_eq!(output(a).await.as_deref(), Some("a:yes"));
            let other = workflow::find(b).await.unwrap().unwrap();
            assert_eq!(other.status(), Status::Waiting);
            assert_eq!(
                other.attributes().get("tenant").map(String::as_str),
                Some("b")
            );
        })
        .await;
}

#[laravel::test]
async fn a_unique_key_is_unique_per_tenant() {
    let fixture = Fixture::new(&["a", "b"], 2);
    application(&fixture)
        .scope(async || {
            let mut started = Vec::new();
            for tenant in ["a", "b", "a"] {
                let one = within_tenant(&id(tenant), |_| async {
                    Approval {}.start().unique("order.1").claim(tenant).await
                })
                .await
                .unwrap()
                .unwrap();
                started.push(one);
            }
            assert!(matches!(started[0], Started::New(_)));
            assert!(matches!(started[1], Started::New(_)));
            assert_eq!(started[2], Started::Existing(started[0].id()));
        })
        .await;
}

/// A run's tenant as it is after the start: every status, and a tenant that is gone.
#[laravel::test]
async fn an_advance_is_refused_for_every_tenant_that_is_not_active() {
    let fixture = Fixture::with_status(
        &[
            ("a", TenantStatus::Active),
            ("off", TenantStatus::Inactive),
            ("sus", TenantStatus::Suspended),
            ("blo", TenantStatus::Blocked),
        ],
        1,
    );
    let app = application(&fixture);
    let cases = [
        ("a", Status::Waiting),
        ("off", Status::Pending),
        ("sus", Status::Pending),
        ("blo", Status::Pending),
        ("gone", Status::Cancelled),
    ];
    for (tenant, expected) in cases {
        app.scope(async || {
            add_hidden(TENANT_MARKER, tenant);
            let run = Approval {}.start().await.expect("saved");
            let found = workflow::find(run).await.unwrap().unwrap();
            assert_eq!(found.status(), expected, "{tenant}");
        })
        .await;
    }
}

/// The path and query of an absolute URL.
fn path_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.find('/').map_or("/", |at| &rest[at..]).to_owned()
}

#[laravel::test]
async fn a_link_resumes_only_its_own_tenant_once_and_until_it_expires() {
    let fixture = Fixture::new(&["a", "b"], 2);
    let app = application(&fixture);
    let (run_a, run_b, yes, no, late, hook) = app
        .scope(async || {
            let (a, b) = (start("a").await, start("b").await);
            let links = within_tenant(&id("a"), |_| async {
                let link = |value: &str, expires: Moment| {
                    let url = resume_url("decision", value.to_owned(), expires, Vec::new());
                    path_of(&url.expect("link"))
                };
                let hook = webhook_url("decision", 5.minutes(), Vec::new()).expect("link");
                (
                    link("yes", 5.minutes().into()),
                    link("no", 5.minutes().into()),
                    // A point in time: the framework reads a negative span as "now", and a link
                    // is valid to the end of the second it expires in.
                    link("late", (Timestamp::now() - 5.minutes()).into()),
                    path_of(&hook),
                )
            })
            .await
            .unwrap();
            (a, b, links.0, links.1, links.2, links.3)
        })
        .await;

    // Another tenant, no tenant, a changed tenant, step or value, an expired link, a bare GET of
    // a webhook: nothing is resumed.
    app.get(&yes)
        .header("x-test-tenant", "b")
        .await
        .assert_status(403);
    app.get(&yes).await.assert_status(403);
    let moved = yes.replace("_tenant=a", "_tenant=b");
    app.get(&moved)
        .header("x-test-tenant", "b")
        .await
        .assert_status(403);
    for changed in [
        yes.replace("token=decision", "token=other"),
        yes.replace("yes", "nay"),
        late,
    ] {
        app.get(&changed)
            .header("x-test-tenant", "a")
            .await
            .assert_status(403);
    }
    app.get(&hook)
        .header("x-test-tenant", "a")
        .await
        .assert_status(405);
    app.scope(async || {
        for run in [run_a, run_b] {
            let found = workflow::find(run).await.unwrap().unwrap();
            assert_eq!(found.status(), Status::Waiting);
        }
    })
    .await;

    app.get(&yes)
        .header("x-test-tenant", "a")
        .await
        .assert_status(202);
    // The run has ended, so the second choice goes nowhere.
    app.get(&no)
        .header("x-test-tenant", "a")
        .await
        .assert_status(404);
    app.post(&hook)
        .header("x-test-tenant", "a")
        .json("again")
        .await
        .assert_status(404);
    app.scope(async || {
        assert_eq!(output(run_a).await.as_deref(), Some("a:yes"));
        let other = workflow::find(run_b).await.unwrap().unwrap();
        assert_eq!(other.status(), Status::Waiting);
    })
    .await;
}

#[test]
fn a_store_that_is_not_tenant_aware_stops_the_boot() {
    let mut config = laravel::config::Config::default();
    assert_eq!(
        boot_problem(&config),
        None,
        "not configured by the provider"
    );
    configure(&mut config);
    assert_eq!(boot_problem(&config), None);
    config.workflow.default = "database".into();
    assert!(boot_problem(&config).is_some());
    configure(&mut config);
    assert_eq!(boot_problem(&config), None);
}
