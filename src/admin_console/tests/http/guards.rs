//! What the security review asked for: reasons that do not come back, the notice's cache, the
//! page's words and a job page that keeps no session alive.

use laravel::db::{Values, col};
use laravel::testing::MakesConsoleRequests;

use super::actions::ready;
use crate::admin_console::notices::ConsoleNotices;
use crate::admin_console::tests::central;
use crate::lifecycle::{TenantDropped, fire};
use crate::middleware::SuspensionNotice as _;
use crate::tenant::{TenantId, TenantStatus};

const SHOWN: [(&str, &str); 3] = [("to", "suspended"), ("reason", "Unpaid"), ("visible", "1")];

#[laravel::test]
async fn a_reason_does_not_come_back_after_a_change_by_command() {
    let ready = ready(&[]).await;
    assert_eq!(ready.act("/tenants/acme/status", &SHOWN).await.0, 303);
    for command in ["tenant:activate acme", "tenant:suspend acme"] {
        ready.site.app.command(command).await.assert_successful();
        assert_eq!(
            ready.site.count("tenancy_admin_suspensions").await,
            0,
            "{command}"
        );
    }
    assert_eq!(ready.status().await, "suspended");
    assert_eq!(ready.notice().await, None);

    // A dropped tenant's id may be used again.
    assert_eq!(ready.act("/tenants/acme/status", &SHOWN).await.0, 303);
    assert_eq!(ready.site.count("tenancy_admin_suspensions").await, 1);
    ready
        .site
        .app
        .scope(async || {
            let id = TenantId::new("acme").expect("an id");
            fire(TenantDropped::new(&id, TenantStatus::Suspended)).await;
        })
        .await;
    assert_eq!(ready.site.count("tenancy_admin_suspensions").await, 0);
}

#[laravel::test]
async fn a_notice_and_its_absence_are_kept_a_few_seconds() {
    let ready = ready(&[]).await;
    let kept = ConsoleNotices::default();
    let none = ConsoleNotices::default();
    let ask = async |notices: &ConsoleNotices| {
        ready
            .site
            .app
            .scope(async || notices.message("acme.test").await)
            .await
    };
    assert_eq!(ask(&none).await, None);
    assert_eq!(ready.act("/tenants/acme/status", &SHOWN).await.0, 303);
    assert_eq!(ask(&none).await, None);
    assert_eq!(ask(&kept).await.as_deref(), Some("Unpaid"));
    ready
        .site
        .app
        .scope(async || {
            central()
                .table("tenancy_admin_suspensions")
                .filter(col("tenant_id").eq("acme"))
                .update(Values::new().set("reason", "Changed"))
                .await
                .expect("updates");
        })
        .await;
    assert_eq!(ask(&kept).await.as_deref(), Some("Unpaid"));
}

#[laravel::test]
async fn the_actions_are_grouped_and_say_what_they_do() {
    let ready = ready(&[]).await;
    let page = ready.page("/tenants/acme").await;
    for heading in [
        "<h3>Back up</h3>",
        "<h3>Migrate</h3>",
        "<h3>Check</h3>",
        "<h3>Maintenance</h3>",
        "<h2 id=\"suspend\">Suspend</h2>",
    ] {
        assert!(page.contains(heading), "{heading}");
    }
    // The choice stands between its own heading and its own button.
    let heading = page.find("<h3>Migrate</h3>").expect("the heading");
    let choice = page.find("Back up first").expect("the choice");
    let button = page.find(">Migrate now<").expect("the button");
    assert!(heading < choice && choice < button);
    assert!(
        page.contains("other servers within about 30 seconds"),
        "{page}"
    );
}

#[laravel::test]
async fn watching_a_job_does_not_keep_the_session() {
    let ready = ready(&[]).await;
    let key = ready.key().await;
    let fields = [("request", key.as_str())];
    let (_, to) = ready.act("/tenants/acme/backup", &fields).await;
    ready.finished(&to).await;
    let seen = async || {
        ready
            .site
            .app
            .scope(async || {
                let row = central()
                    .table("tenancy_admin_sessions")
                    .select(["last_seen_at"])
                    .first::<(i64,)>()
                    .await
                    .expect("reads");
                row.expect("a session").0
            })
            .await
    };
    let earlier = crate::admin_console::now() - 120;
    ready
        .site
        .app
        .scope(async || {
            central()
                .table("tenancy_admin_sessions")
                .update(Values::new().set("last_seen_at", earlier))
                .await
                .expect("updates");
        })
        .await;
    let (_, job) = to.split_once("/jobs/").expect("a job");
    ready.page(&format!("/jobs/{job}/state")).await;
    ready.page(&format!("/jobs/{job}?poll=1")).await;
    assert_eq!(seen().await, earlier);
    ready.page(&format!("/jobs/{job}")).await;
    assert!(seen().await > earlier);
}
