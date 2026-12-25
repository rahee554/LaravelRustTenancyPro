//! The navigation, the tabs of a tenant and the frame of every page.

use super::owner::Owner;
use super::{BASE, shape};
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::tests::world::SHOP;

const TABS: [&str; 6] = [
    "",
    "/database",
    "/modules",
    "/homepage",
    "/backups",
    "/errors",
];
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
                   connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

/// A signed-in console with the tenant `acme`, whose name and table are hostile.
async fn console() -> Owner {
    let owner = Owner::new().await;
    let mut tables = SHOP.to_vec();
    tables.push("CREATE TABLE \"<script>evil()</script>\" (id INTEGER PRIMARY KEY)");
    owner
        .site
        .app
        .scope(async || {
            let name = "<script>alert(1)</script>";
            let domains = ["acme.example"];
            owner
                .world
                .tenant("acme", name, "active", &domains, Some(&tables))
                .await;
        })
        .await;
    owner
}

/// The piece of a page between `from` and the next `to`.
fn piece<'a>(page: &'a str, from: &str, to: &str) -> &'a str {
    let (_, rest) = page.split_once(from).expect(from);
    rest.split_once(to).expect(to).0
}

fn tabs(page: &str) -> &str {
    piece(page, "aria-label=\"This tenant\">", "</nav>")
}

#[laravel::test]
async fn each_tab_answers_for_a_viewer_and_marks_itself() {
    let owner = console().await;
    owner.become_role(AdminRole::Viewer).await;
    for tab in TABS {
        let path = format!("/tenants/acme{tab}");
        let page = owner.page(&path).await;
        let links = tabs(&page);
        assert_eq!(links.matches("<a ").count(), TABS.len(), "{path}: {links}");
        assert_eq!(links.matches("aria-current").count(), 1, "{path}: {links}");
        let here = format!("href=\"{PREFIX}{path}\" aria-current=\"page\"");
        assert!(links.contains(&here), "{path}: {links}");

        let sections = piece(&page, "aria-label=\"Sections\">", "</nav>");
        let tenants = format!("href=\"{PREFIX}/tenants\" aria-current=\"true\"");
        assert!(sections.contains(&tenants), "{path}: {sections}");
        assert_eq!(sections.matches("aria-current").count(), 1, "{path}");
        assert!(!sections.contains("/audit\""), "a viewer has no audit log");

        // The only form a viewer gets is the one that signs out.
        assert_eq!(page.matches("method=\"post\"").count(), 1, "{path}: {page}");
        assert!(!page.contains("<script>"), "{path}: {page}");
    }
}

#[laravel::test]
async fn a_tab_without_a_session_or_of_nobody_is_not_there() {
    let owner = console().await;
    let unknown = owner
        .site
        .get("https://admin.test/no-such-page", None)
        .await;
    for tab in TABS {
        let url = format!("{BASE}/tenants/acme{tab}");
        let here = owner.site.get(&url, None).await;
        assert_eq!(shape(&here), shape(&unknown), "{url}");

        let nobody = owner.get(&format!("/tenants/nobody{tab}")).await;
        assert_eq!(nobody.status().as_u16(), 404, "{tab}");
        let text = nobody.text();
        assert!(
            !text.contains("aria-label=\"This tenant\""),
            "{tab}: {text}"
        );
    }
    for path in ["/tenants/acme/nothing", "/tenants/acme/database/more"] {
        assert_eq!(owner.get(path).await.status().as_u16(), 404, "{path}");
    }
}

#[laravel::test]
async fn every_section_carries_the_same_policy_and_no_inline_style_or_script() {
    let owner = console().await;
    let tab = |end: &str| format!("/tenants/acme{end}");
    let mut paths: Vec<String> = TABS.into_iter().map(tab).collect();
    let sections = "/tenants /tenants/new /modules /migrations /backups /errors /jobs /audit \
                    /sessions /homepage-default";
    paths.extend(sections.split_whitespace().map(str::to_owned));
    for path in paths {
        let response = owner.get(&path).await;
        assert_eq!(response.status().as_u16(), 200, "{path}");
        let policy = response.header("content-security-policy");
        assert_eq!(policy, Some(CSP), "{path}");
        let page = response.text();
        assert!(
            !page.contains("style=") && !page.contains("<style"),
            "{path}"
        );
        assert_eq!(page.matches("<script").count(), 1, "{path}: {page}");
        assert_eq!(page.matches("<h1>").count(), 1, "{path}: {page}");
        // The menu of a narrow screen opens without a script.
        assert!(page.contains("popovertarget=\"menu\""), "{path}");
        assert!(page.contains("id=\"menu\" popover>"), "{path}");
        // Whatever stands in a table names its column, for screens where a row is a list.
        assert!(!page.contains("<td>"), "{path}: {page}");
    }
}

#[laravel::test]
async fn the_choice_to_back_up_first_is_sent_with_migrate_and_nothing_else() {
    let owner = console().await;
    let page = owner.page("/tenants/acme").await;
    let form = |path: &str| {
        let open = format!("action=\"{PREFIX}/tenants/acme{path}\">");
        piece(&page, &open, "</form>")
    };
    let migrate = form("/migrate");
    assert!(migrate.contains("name=\"backup\" value=\"1\" checked"));
    assert!(migrate.contains("name=\"request\"") && migrate.contains("name=\"csrf\""));
    assert!(!form("/backup").contains("name=\"backup\""));
    // Suspending stands apart, below the other actions, and nothing else there looks like it.
    let actions = piece(&page, "<h2 id=\"actions\">", "</section>");
    assert!(!actions.contains("class=\"danger\""), "{actions}");
    let suspend = form("/status");
    assert!(suspend.contains("class=\"danger\">Suspend<"), "{suspend}");
    assert!(suspend.contains("name=\"reason\"") && suspend.contains("name=\"visible\""));
    let (above, _) = page.split_once("<h2 id=\"suspend\">").expect("its panel");
    assert!(above.contains("<h2 id=\"actions\">"));
}

#[laravel::test]
async fn a_refused_action_leads_back_to_its_tenant() {
    let owner = console().await;
    let form = [("to", "suspended"), ("reason", "")];
    let response = owner.post("/tenants/acme/status", &form).await;
    assert_eq!(response.status().as_u16(), 422);
    assert_eq!(response.header("content-security-policy"), Some(CSP));
    let page = response.text();
    assert!(page.contains("Give a reason to suspend"), "{page}");
    let back = format!("<a href=\"{PREFIX}/tenants/acme\">Back</a>");
    assert!(page.contains(&back), "{page}");
    assert!(!page.contains("csrf"), "{page}");
}

#[laravel::test]
async fn the_stylesheet_is_whole_and_only_for_the_signed_in() {
    let owner = Owner::new().await;
    let style = owner.page("/assets/app.css").await;
    // One rule of each of its three files: colours, header, pages.
    for rule in ["--ground:", ".console-bar", ".sheet"] {
        assert!(style.contains(rule), "{rule}");
    }
    let url = format!("{BASE}/assets/app.css");
    let without = owner.site.get(&url, None).await;
    assert_eq!(without.status().as_u16(), 404);
}
