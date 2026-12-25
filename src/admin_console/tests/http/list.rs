//! The tenants list: links to the sites, what needs attention, and the actions of a row.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::db::{self, Values};

use super::owner::Owner;
use crate::admin_console::now;
use crate::admin_console::role::AdminRole;
use crate::admin_console::store::facts::{self, Facts};
use crate::admin_console::tests::central;

/// The row of one tenant.
pub(super) fn row<'a>(page: &'a str, id: &str) -> &'a str {
    page.split("<tr")
        .find(|row| row.contains(&format!("aria-label=\"Actions for {id}\"")))
        .and_then(|row| row.split("</tr>").next())
        .expect("a row")
}

impl Owner {
    pub(super) async fn tenant(&self, id: &str, status: &str, domains: &[&str]) {
        let app = &self.site.app;
        app.scope(async || self.world.tenant(id, id, status, domains, None).await)
            .await;
    }

    async fn insert(&self, table: &'static str, row: Values) {
        let insert = async || central().table(table).insert(row).await.expect("a row");
        self.site.app.scope(insert).await;
    }

    async fn error(&self, tenant: &str, n: i64, solved: Option<i64>) {
        let row = Values::new()
            .set("fingerprint", format!("{tenant}-{n}").as_str())
            .set("tenant_id", tenant)
            .set("kind", "request")
            .set("error_type", "Error")
            .set("message", "It failed")
            .set("place", "GET /x")
            .set("first_at", now())
            .set("last_at", now())
            .set("hits", 40i64)
            .set("solved_at", solved)
            .set("solved_by", solved.map(|_| "alice"));
        self.insert("tenancy_error_log", row).await;
    }

    async fn maintenance(&self, scope: &str, message: Option<&str>) {
        let row = Values::new()
            .set("scope", scope)
            .set("message", message)
            .set("started_at", now());
        self.insert("tenancy_maintenance", row).await;
    }
}

#[laravel::test]
async fn domains_are_links_and_a_hostile_one_stays_text() {
    let owner = Owner::new().await;
    let hostile = "x.test\" onmouseover=\"a()";
    let many = ["a.test", "b.test", "c.test", "d.test"];
    owner.tenant("acme", "active", &["acme.test"]).await;
    owner.tenant("globex", "active", &[hostile]).await;
    owner.tenant("initech", "active", &many).await;
    let page = owner.page("/tenants").await;

    let acme = row(&page, "acme");
    assert!(acme.contains("://acme.test"), "{acme}");
    assert!(acme.contains("target=\"_blank\" rel=\"noopener noreferrer\">acme.test"));
    assert!(acme.contains("opens in a new tab"));
    let globex = row(&page, "globex");
    assert!(!globex.contains("_blank") && !globex.contains(hostile));
    assert!(globex.contains("x.test&quot; onmouseover"), "{globex}");
    let initech = row(&page, "initech");
    assert_eq!(initech.matches("_blank").count(), 2, "{initech}");
    assert!(initech.contains("/tenants/initech\">+2 more</a>"));

    // The tenant's own pages have the same links, and all of them.
    let overview = owner.page("/tenants/initech").await;
    assert!(overview.matches("rel=\"noopener noreferrer\"").count() >= many.len());
    let overview = owner.page("/tenants/globex").await;
    assert!(!overview.contains(hostile), "{overview}");
}

#[laravel::test]
async fn a_row_with_open_errors_or_a_failed_check_stands_out_and_says_why() {
    let owner = Owner::new().await;
    for id in ["acme", "globex", "initech", "umbrella"] {
        owner.tenant(id, "active", &[]).await;
    }
    for n in 0..3 {
        owner.error("acme", n, None).await;
    }
    // Neither a solved entry nor one of the central application counts.
    owner.error("acme", 3, Some(now())).await;
    owner.error("globex", 0, None).await;
    owner.error("initech", 0, Some(now())).await;
    owner.error("", 0, None).await;
    let failed = Facts {
        tenant_id: "umbrella".to_owned(),
        engine: "SQLite".to_owned(),
        size_bytes: None,
        tables: None,
        pending: None,
        problem: Some("The database did not answer".to_owned()),
        checked_at: now(),
    };
    let save = async || facts::save(&central(), &failed).await.expect("saves");
    owner.site.app.scope(save).await;

    let page = owner.page("/tenants").await;
    let marked = " class=\"attention\"";
    let acme = row(&page, "acme");
    assert!(acme.starts_with(marked), "{acme}");
    assert!(
        acme.contains("/tenants/acme/errors\">3 errors</a>"),
        "{acme}"
    );
    let globex = row(&page, "globex");
    assert!(globex.starts_with(marked) && globex.contains(">1 error</a>"));
    let initech = row(&page, "initech");
    assert!(!initech.starts_with(marked) && !initech.contains("/errors"));
    let umbrella = row(&page, "umbrella");
    assert!(umbrella.starts_with(marked), "{umbrella}");
    assert!(umbrella.contains("The database did not answer"));
}

#[laravel::test]
async fn maintenance_is_marked_in_its_row_and_once_for_all_tenants() {
    let owner = Owner::new().await;
    owner.tenant("acme", "active", &[]).await;
    owner.tenant("globex", "active", &[]).await;
    let message = format!("<b>Back</b> {}", "soon ".repeat(30));
    owner.maintenance("tenant:acme", Some(&message)).await;
    let page = owner.page("/tenants").await;
    let acme = row(&page, "acme");
    assert!(acme.contains(">Maintenance</span>") && acme.contains("End maintenance"));
    assert!(
        acme.contains("&lt;b&gt;Back") && acme.contains('\u{2026}'),
        "{acme}"
    );
    assert!(!acme.contains(&"soon ".repeat(30)));
    let globex = row(&page, "globex");
    assert!(!globex.contains(">Maintenance</span>") && globex.contains("Start maintenance"));
    assert!(!page.contains("All tenants are in maintenance"));

    owner.maintenance("all", Some("<i>Moving</i>")).await;
    let page = owner.page("/tenants").await;
    assert_eq!(page.matches("All tenants are in maintenance").count(), 1);
    assert!(page.contains("&lt;i&gt;Moving") && !page.contains("<i>Moving"));
    assert!(!row(&page, "globex").contains(">Maintenance</span>"));
}

#[laravel::test]
async fn a_row_shows_only_what_the_role_may_do() {
    let owner = Owner::new().await;
    owner.tenant("acme", "active", &[]).await;
    owner.tenant("globex", "suspended", &[]).await;
    let page = owner.page("/tenants").await;
    let acme = row(&page, "acme");
    for shown in [
        "Start maintenance",
        "Back up",
        "#suspend\">Suspend</a>",
        ">Open</a>",
    ] {
        assert!(acme.contains(shown), "{shown}: {acme}");
    }
    assert!(!acme.contains("Activate"));
    let globex = row(&page, "globex");
    assert!(globex.contains("Activate") && !globex.contains("#suspend"));

    owner.become_role(AdminRole::Viewer).await;
    let page = owner.page("/tenants").await;
    for id in ["acme", "globex"] {
        let row = row(&page, id);
        assert!(!row.contains("<form") && !row.contains("<button"), "{row}");
        assert!(!row.contains("#suspend") && row.contains(">Open</a>"));
    }
    let fields = [("state", "on"), ("from", "list")];
    let refused = owner.post("/tenants/acme/maintenance", &fields).await;
    assert_eq!(refused.status().as_u16(), 403);
}

#[laravel::test]
async fn an_action_of_a_row_leads_back_to_the_list_and_nowhere_else() {
    let owner = Owner::new().await;
    owner.tenant("acme", "suspended", &[]).await;
    let to = async |path: &str, fields: &[(&str, &str)]| {
        let response = owner.post(path, fields).await;
        assert_eq!(response.status().as_u16(), 303, "{}", response.text());
        response.header("location").expect("an address").to_owned()
    };
    let path = "/tenants/acme/maintenance";
    let back = to(path, &[("state", "on"), ("from", "list")]).await;
    assert!(
        back.ends_with("/tenants?done=maintenance-on&tenant=acme"),
        "{back}"
    );
    let page = owner.page("/tenants?done=maintenance-on&tenant=acme").await;
    assert!(page.contains("Maintenance is on for"), "{page}");
    let back = to(path, &[("state", "off"), ("from", "list")]).await;
    assert!(
        back.ends_with("/tenants?done=maintenance-off&tenant=acme"),
        "{back}"
    );
    let fields = [("to", "active"), ("from", "list")];
    let back = to("/tenants/acme/status", &fields).await;
    assert!(
        back.ends_with("/tenants?done=activated&tenant=acme"),
        "{back}"
    );
    let key = super::owner::key_in(row(&owner.page("/tenants").await, "acme"));
    let fields = [("request", key.as_str()), ("from", "list")];
    let back = to("/tenants/acme/backup", &fields).await;
    assert!(back.ends_with("/tenants?done=backup&tenant=acme"), "{back}");

    for from in ["https://evil.example/", "//evil.example", "LIST", ""] {
        let back = to(path, &[("state", "on"), ("from", from)]).await;
        assert!(back.ends_with("/tenants/acme"), "{from}: {back}");
    }
}

#[laravel::test]
async fn more_rows_make_no_more_queries() {
    let owner = Owner::new().await;
    let queries = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&queries);
    let listen = async || {
        db::manager().listen(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        });
    };
    owner.site.app.scope(listen).await;
    let measure = async || {
        owner.page("/tenants").await;
        queries.store(0, Ordering::SeqCst);
        owner.page("/tenants").await;
        queries.load(Ordering::SeqCst)
    };
    owner.tenant("shop-00", "active", &["shop-00.test"]).await;
    let one = measure().await;
    for n in 1..25 {
        let id = format!("shop-{n:02}");
        let domain = format!("{id}.test");
        owner.tenant(&id, "active", &[&domain]).await;
        owner.error(&id, 0, None).await;
        owner.maintenance(&format!("tenant:{id}"), None).await;
    }
    assert!(one > 0, "the listener hears the queries");
    assert_eq!(measure().await, one);
}
