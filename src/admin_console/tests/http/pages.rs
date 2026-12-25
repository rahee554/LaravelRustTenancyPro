//! The read pages: empty, hostile, unreachable, unknown, many and secret-free.

use laravel::Application;
use laravel::testing::MakesConsoleRequests;

use super::{BASE, ON, Site};
use crate::admin_console::tests::world::{SHOP, World};

/// A signed-in owner on a site with the made-up application.
async fn signed_in() -> (Site, World, String) {
    let mut site = Site::new().await;
    let world = World::new(&site.scratch.0, &["behind-bakery"]);
    let app: Application = site.scratch.app_with_world(&ON, &world);
    app.boot().await.expect("boots");
    site.app = app;
    let cookie = site.sign_in().await;
    (site, world, cookie)
}

async fn page(site: &Site, path: &str, cookie: &str) -> String {
    let response = site.get(&format!("{BASE}{path}"), Some(cookie)).await;
    assert_eq!(
        response.status().as_u16(),
        200,
        "{path}: {}",
        response.text()
    );
    response.text()
}

#[laravel::test]
async fn every_page_reads_well_with_no_tenants() {
    let (site, _, cookie) = signed_in().await;
    for path in ["/tenants", "/migrations", "/backups", "/audit", "/sessions"] {
        let text = page(&site, path, &cookie).await;
        assert!(text.contains("aria-current=\"page\""), "{path}");
    }
    let tenants = page(&site, "/tenants", &cookie).await;
    assert!(tenants.contains("No tenants yet"));
    let missing = site
        .get(&format!("{BASE}/tenants/nobody"), Some(&cookie))
        .await;
    assert_eq!(missing.status().as_u16(), 404);
}

#[laravel::test]
async fn hostile_names_are_escaped_and_no_default_or_path_is_shown() {
    let (site, world, cookie) = signed_in().await;
    let tables: [&'static str; 2] = [
        "CREATE TABLE \"<script>evil()</script>\" (id INTEGER PRIMARY KEY)",
        "CREATE TABLE keys (value TEXT DEFAULT 'column-default-value')",
    ];
    site.app
        .scope(async || {
            world
                .tenant(
                    "acme",
                    "<script>alert(1)</script>",
                    "active",
                    &["acme.example"],
                    Some(&tables),
                )
                .await;
        })
        .await;
    let base = world.base.display().to_string();
    for path in ["/tenants", "/tenants/acme", "/tenants/acme/database"] {
        let text = page(&site, path, &cookie).await;
        assert!(!text.contains("<script>alert") && !text.contains("<script>evil"));
        assert!(text.contains("&lt;script&gt;"), "{path}: {text}");
        assert!(!text.contains("column-default-value"), "{path}");
        assert!(!text.contains(&base), "{path}");
    }
}

#[laravel::test]
async fn a_dead_or_unknown_database_leaves_the_page_usable() {
    let (site, world, cookie) = signed_in().await;
    site.app
        .scope(async || {
            world.tenant("gone", "Gone", "active", &[], None).await;
            world
                .tenant("legacy-one", "Old", "inactive", &[], None)
                .await;
            // It has a readable SQLite file, but its record names another engine.
            world
                .tenant("moved-shop", "Moved", "active", &[], Some(&SHOP))
                .await;
            world
                .tenant("behind-bakery", "Bakery", "active", &[], Some(&SHOP))
                .await;
        })
        .await;
    // The first page opens no tenant database, so a dead one cannot spoil it.
    let first = page(&site, "/tenants/gone", &cookie).await;
    assert!(first.contains("Gone") && first.contains("Never"), "{first}");
    let gone = page(&site, "/tenants/gone/database", &cookie).await;
    assert!(gone.contains("The database did not answer"), "{gone}");
    assert!(gone.contains("Backups"));
    let old = page(&site, "/tenants/legacy-one/database", &cookie).await;
    assert!(
        old.contains("The engine of this database is not known"),
        "{old}"
    );
    let moved = page(&site, "/tenants/moved-shop/database", &cookie).await;
    assert!(
        moved.contains("The engine of this database is not known") && !moved.contains("SQLite"),
        "{moved}"
    );
    let bakery = page(&site, "/tenants/behind-bakery/database", &cookie).await;
    assert!(
        bakery.contains("customers") && bakery.contains("Pending (2)"),
        "{bakery}"
    );

    site.app
        .command("tenancy:admin-check")
        .await
        .assert_successful();
    let list = page(&site, "/tenants", &cookie).await;
    assert!(list.contains("SQLite") && list.contains("The database did not answer"));
    // The tenant's first page shows what that check found.
    let first = page(&site, "/tenants/gone", &cookie).await;
    assert!(first.contains("The database did not answer"), "{first}");
}

#[laravel::test]
async fn many_tenants_are_paged_and_searched() {
    let (site, world, cookie) = signed_in().await;
    site.app
        .scope(async || {
            for n in 0..120 {
                let id = format!("shop-{n:03}");
                let domain = format!("{id}.example");
                world.tenant(&id, &id, "active", &[&domain], None).await;
            }
        })
        .await;
    let first = page(&site, "/tenants", &cookie).await;
    assert!(first.contains("Page 1 of 3") && first.contains("shop-049"));
    assert!(!first.contains("shop-050"));
    let last = page(&site, "/tenants?page=3", &cookie).await;
    assert!(last.contains("shop-119") && !last.contains("shop-049"));
    let found = page(&site, "/tenants?q=shop-077.example", &cookie).await;
    assert!(found.contains("shop-077") && !found.contains("shop-078"));
    let none = page(&site, "/tenants?q=%25", &cookie).await;
    assert!(none.contains("No tenant matches"), "{none}");
}

#[laravel::test]
async fn one_tenants_backups_never_show_anothers() {
    let (site, world, cookie) = signed_in().await;
    site.app
        .scope(async || {
            world.tenant("acme", "Acme", "active", &[], None).await;
            world
                .tenant("acme-2", "Acme two", "active", &[], None)
                .await;
        })
        .await;
    let folder = world.base.join("acme-2").join("backups");
    std::fs::create_dir_all(&folder).expect("a folder");
    std::fs::write(folder.join("acme-2-1700000000.sqlite"), b"copy").expect("a file");
    let acme = page(&site, "/tenants/acme/backups", &cookie).await;
    assert!(acme.contains("There is no backup of this tenant"), "{acme}");
    assert!(
        !world.base.join("acme").exists(),
        "reading creates no folder"
    );
    let other = page(&site, "/tenants/acme-2/backups", &cookie).await;
    assert!(other.contains("acme-2-1700000000.sqlite") && other.contains("Missing"));
}
