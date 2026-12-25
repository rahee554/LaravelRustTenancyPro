//! The demo in a real application of its own folder, used by a signed-in owner: what it makes, what
//! it leaves alone, and what the operations refuse.

use std::path::PathBuf;

use laravel::Application;
use laravel::testing::MakesHttpRequests;
use serde_json::Value;

use super::session::{ended, probes_need_the_pass, says_no_secret};
use super::site::{Folder, HOST, Site, TOKEN, Visitor, variables};
use super::walk::walk;
use crate::admin_console::test_page_addresses;
use crate::central_console::access::ProbeAccess;
use crate::central_console::guard::PASS_HEADER;
use crate::central_console::{PREFIX, TenancyConsoleProvider};
use crate::secret::Secret;

/// The variables of an application that asks for two tenants.
pub(super) const TWO: (&str, &str) = ("TENANCY_TEST_TENANTS", "2");

/// An application with the one provider line.
pub(super) fn application(folder: &Folder, vars: &[(&str, &str)]) -> Application {
    Application::configure()
        .replace_env(variables(&folder.0, vars))
        .with_providers(|providers| {
            providers.add(TenancyConsoleProvider::demo());
        })
        .create()
}

fn folder_of(folder: &Folder, id: &str) -> PathBuf {
    folder.0.join("storage/tenants").join(id)
}

/// The demo of `folder`, and its owner signed in with the link of `tenancy:demo-link`.
async fn started(folder: Folder) -> (Site, Visitor) {
    let app = application(&folder, &[("APP_ENV", "testing"), TWO]);
    app.boot().await.expect("boots");
    let site = Site::of_demo(app, folder, TOKEN);
    let owner = site.open_link("tenancy:demo-link").await;
    (site, owner)
}

/// Runs a background job of the page to its end.
async fn job(site: &Site, owner: &Visitor, path: &str) -> Value {
    let id = owner.start(site, path).await;
    ended(site, owner, id).await
}

/// A tenant's own answer, asked as the server asks it.
async fn identity(site: &Site, id: &str) -> laravel::testing::TestResponse {
    let access = ProbeAccess::new(&Secret::new(TOKEN), "/api");
    site.app
        .get(format!("http://{id}.local{}/identity", access.api))
        .header(PASS_HEADER, access.pass().expose())
        .header("accept", "application/json")
        .await
}

#[laravel::test]
async fn with_the_console_off_the_demo_makes_nothing() {
    let folder = Folder::new("demo-off");
    let app = application(&folder, &[("TENANCY_PRO_CONSOLE", "false"), TWO]);
    app.boot().await.expect("boots");
    assert!(!folder.0.join("storage").exists());
    assert!(
        app.routes()
            .iter()
            .all(|route| !route.uri.contains("tenancy"))
    );
}

pub(super) async fn names(site: &Site, owner: &Visitor) -> Vec<String> {
    let listed = owner.read(site, "tenants").await;
    assert!(listed["max_jobs"].as_u64().is_some_and(|jobs| jobs > 0));
    let tenants = listed["tenants"].as_array().expect("a list");
    let ids = tenants.iter().filter_map(|tenant| tenant["id"].as_str());
    ids.map(str::to_owned).collect()
}

#[laravel::test]
async fn the_demo_makes_its_tenants_and_each_opens_only_its_own_database() {
    let (site, owner) = started(Folder::new("demo-on")).await;
    let ids = names(&site, &owner).await;
    assert_eq!(ids, ["tenant1", "tenant2"]);
    for id in ids {
        assert!(folder_of(&site.folder, &id).join("database").is_dir());
        let reply = identity(&site, &id).await;
        reply.assert_status(200);
        let who: Value = serde_json::from_str(&reply.text()).expect("JSON");
        assert_eq!(
            (&who["tenant"], &who["database_says"]),
            (&Value::from(&*id), &Value::from(&*id))
        );
        assert_eq!(who["database_matches_record"], true, "{who}");
    }
    // The console's own pages list the demo's tenants, not the application's.
    let tenants = owner.get(&site, "/tenants").await;
    assert!(tenants.text().contains("tenant2"), "{}", tenants.text());
    // The addresses of before are nobody's any more.
    for old in [
        "/tenancy-test",
        "/_tenancy-pro",
        "/_tenancy-pro/api/ping",
        "/_tenancy-admin/tenants",
    ] {
        let reply = site
            .app
            .get(format!("{HOST}{old}"))
            .header("x-tenancy-console", "1")
            .await;
        reply.assert_status(404);
    }
}

#[laravel::test]
async fn a_folder_the_demo_did_not_make_is_left_alone_and_its_tenant_left_out() {
    let folder = Folder::new("demo-foreign");
    let file = folder_of(&folder, "tenant1").join("invoices.txt");
    std::fs::create_dir_all(file.parent().expect("a parent")).expect("a folder");
    std::fs::write(&file, "mine").expect("a file");
    let (site, owner) = started(folder).await;
    let listed = owner.read(&site, "tenants").await;
    assert_eq!(
        listed["tenants"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );
    assert_eq!(listed["tenants"][0]["id"], "tenant2");
    let said = listed["demo"]["servers"][0]["outcome"]
        .as_str()
        .expect("an outcome");
    assert!(
        said.contains("tenant1") && said.contains("left alone"),
        "{said}"
    );
    let left = std::fs::read_dir(folder_of(&site.folder, "tenant1"));
    assert_eq!(left.expect("still there").count(), 1);
}

#[laravel::test]
async fn a_backup_is_made_and_restored_only_with_the_id_typed() {
    let (site, owner) = started(Folder::new("demo-restore")).await;
    let made = job(&site, &owner, "operate?action=backup&tenant=tenant1").await;
    assert_eq!(made["status"], "pass", "{made}");
    let facts = owner.read(&site, "operations/tenant?tenant=tenant1").await;
    assert_eq!(facts["made_by_demo"], true, "{facts}");
    let file = facts["backups"][0]["file"]
        .as_str()
        .expect("a backup")
        .to_owned();
    says_no_secret(&site, "the tenant's facts", &facts.to_string());

    let restore = |tenant: &str, confirm: &str| {
        format!("operate?action=restore&tenant={tenant}&file={file}&confirm={confirm}")
    };
    let refused = job(&site, &owner, &restore("tenant1", "tenant2")).await;
    assert_eq!(refused["status"], "fail", "{refused}");
    let restored = job(&site, &owner, &restore("tenant1", "tenant1")).await;
    assert_eq!(restored["status"], "pass", "{restored}");
    // Another tenant's file name leads nowhere.
    let other = job(&site, &owner, &restore("tenant2", "tenant2")).await;
    assert_eq!(other["status"], "fail", "{other}");
    says_no_secret(&site, "a refused restore", &other.to_string());
}

#[laravel::test]
async fn a_tenant_the_demo_did_not_make_is_never_restored_or_deleted() {
    let (site, owner) = started(Folder::new("demo-unmarked")).await;
    // The right name and a registry row, but not the demo's mark any more.
    let mark = folder_of(&site.folder, "tenant1").join(".tenancy-pro-demo");
    std::fs::remove_file(mark).expect("the mark");
    for act in ["restore", "schedule-deletion"] {
        let path = format!("operate?action={act}&tenant=tenant1&file=x.sqlite&confirm=tenant1");
        let row = job(&site, &owner, &path).await;
        assert_eq!(row["status"], "fail");
        assert!(
            row.to_string().contains("only tenants the demo made"),
            "{act}: {row}"
        );
    }
}

/// The test page's own pass gets a request no further than anybody's, and a test says that the
/// tenant is in maintenance instead of passing.
#[laravel::test]
async fn maintenance_answers_503_for_one_tenant_and_ends_again() {
    let (site, owner) = started(Folder::new("demo-maintenance")).await;
    let on = "operate?action=maintenance-on&tenant=tenant1&message=Back+at+10%3A30";
    assert_eq!(job(&site, &owner, on).await["status"], "pass");
    let closed = identity(&site, "tenant1").await;
    closed.assert_status(503);
    assert!(closed.text().contains("Back at 10:30"), "{}", closed.text());
    let ran = job(&site, &owner, "run?feature=identity&tenant=tenant1&n=1&c=1").await;
    assert_eq!(ran["status"], "not_tested", "{ran}");
    assert!(ran.to_string().contains("in maintenance"), "{ran}");
    identity(&site, "tenant2").await.assert_status(200);
    let off = "operate?action=maintenance-off&tenant=tenant1";
    assert_eq!(job(&site, &owner, off).await["status"], "pass");
    identity(&site, "tenant1").await.assert_status(200);
}

/// On a tenant's domain there is no test page, whoever asks, and a probe needs the server's pass.
#[laravel::test]
async fn on_a_tenants_domain_every_address_is_an_unknown_page() {
    let (site, owner) = started(Folder::new("demo-domain")).await;
    let tenant = "http://tenant1.local";
    walk(&site, tenant, None, "tenant, no session", |r| r).await;
    walk(&site, tenant, Some(&owner), "tenant, owner's cookie", |r| r).await;
    assert_eq!(site.runs().await, 0);
    assert_eq!(site.audited().await, Vec::new());
    probes_need_the_pass(&site, tenant).await;
}

/// Starts that would run the server's own program again, or load it for long.
const HEAVY: [&str; 5] = ["heavy", "rows", "stores", "engines", "workers"];

/// What the page can be asked for, with a real tenant, and the audit log afterwards.
#[laravel::test]
async fn no_answer_holds_a_secret_or_a_folder_of_the_server() {
    let (site, owner) = started(Folder::new("demo-secrets")).await;
    let row = job(
        &site,
        &owner,
        "run?feature=isolation&tenant=tenant1&n=1&c=1",
    )
    .await;
    says_no_secret(&site, "a run", &row.to_string());
    for (method, uri) in test_page_addresses() {
        let path = uri.strip_prefix(PREFIX).expect("below the prefix");
        if HEAVY.iter().any(|name| path.ends_with(name)) {
            continue;
        }
        let path = format!("{path}?tenant=tenant1&action=backup&scope=tenant1");
        let reply = owner.request(&site, method.as_str(), &path).await;
        says_no_secret(&site, &uri, &reply.text());
        for (name, value) in reply.headers() {
            let value = String::from_utf8_lossy(value.as_bytes());
            says_no_secret(&site, name.as_str(), &value);
        }
        // A start: its row too.
        let started: Option<Value> = serde_json::from_str(&reply.text()).ok();
        if let Some(id) = started.and_then(|v| v["job"].as_u64()) {
            let row = ended(&site, &owner, id).await;
            says_no_secret(&site, &uri, &row.to_string());
        }
    }
    let log = owner.get(&site, "/audit").await;
    log.assert_status(200);
    assert!(log.text().contains("tests.start"));
    says_no_secret(&site, "the audit page", &log.text());
}
