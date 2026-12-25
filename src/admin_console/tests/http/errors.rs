//! The error pages: filters, hostile values, solving and who may.

use laravel::db::{Values, col};
use laravel::testing::MakesConsoleRequests;

use super::{BASE, Site};
use crate::admin_console::tests::central;

async fn add(site: &Site, tenant: &str, message: &str) {
    site.app
        .scope(async || {
            let row = Values::new()
                .set("fingerprint", format!("{tenant}-{message}").as_str())
                .set("tenant_id", tenant)
                .set("kind", "request")
                .set("error_type", "Error")
                .set("message", message)
                .set("place", "GET /x")
                .set("first_at", crate::admin_console::now())
                .set("last_at", crate::admin_console::now())
                .set("hits", 1i64)
                .set("solved_at", None::<i64>)
                .set("solved_by", None::<&str>);
            central()
                .table("tenancy_error_log")
                .insert(row)
                .await
                .expect("a row");
        })
        .await;
}

#[laravel::test]
async fn errors_are_listed_filtered_escaped_and_solved() {
    let site = Site::new().await;
    add(&site, "acme", "<script>x()</script>").await;
    add(&site, "", "central failed").await;
    let cookie = site.sign_in().await;
    let token = site.token(&cookie).await;

    let all = site.get(&format!("{BASE}/errors"), Some(&cookie)).await;
    assert_eq!(all.status().as_u16(), 200, "{}", all.text());
    let all = all.text();
    assert!(!all.contains("<script>x()"), "{all}");
    assert!(all.contains("&lt;script&gt;") && all.contains("central failed"));

    let one = site
        .get(&format!("{BASE}/errors?tenant=%40central"), Some(&cookie))
        .await
        .text();
    assert!(one.contains("central failed") && !one.contains("&lt;script&gt;"));
    let none = site
        .get(&format!("{BASE}/errors?state=solved"), Some(&cookie))
        .await
        .text();
    assert!(none.contains("No error matches."));

    let id = site
        .app
        .scope(async || {
            central()
                .table("tenancy_error_log")
                .select(["id"])
                .filter(col("tenant_id").eq("acme"))
                .first::<(i64,)>()
                .await
                .expect("reads")
                .expect("a row")
                .0
        })
        .await;
    let url = format!("{BASE}/errors/{id}/solve");
    let done = site
        .post(&url, &[("csrf", &token), ("solved", "1")], Some(&cookie))
        .await;
    assert_eq!(done.status().as_u16(), 303, "{}", done.text());
    assert_eq!(site.audited("error.solve", "done").await, 1);
    let page = site
        .get(&format!("{BASE}/errors/{id}"), Some(&cookie))
        .await
        .text();
    assert!(
        page.contains("solved by alice") && page.contains("Open again"),
        "{page}"
    );
    let reopened = site
        .post(&url, &[("csrf", &token), ("solved", "0")], Some(&cookie))
        .await;
    assert_eq!(reopened.status().as_u16(), 303, "{}", reopened.text());
    assert_eq!(site.audited("error.reopen", "done").await, 1);
    let page = site
        .get(&format!("{BASE}/errors/{id}"), Some(&cookie))
        .await
        .text();
    assert!(
        page.contains("Mark as solved") && !page.contains("solved by"),
        "{page}"
    );
    let odd = site
        .get(&format!("{BASE}/errors?tenant=%3Cbad%3E"), Some(&cookie))
        .await
        .text();
    assert!(
        odd.contains("central failed") && !odd.contains("&lt;bad"),
        "{odd}"
    );
    let missing = site
        .get(&format!("{BASE}/errors/999999"), Some(&cookie))
        .await;
    assert_eq!(missing.status().as_u16(), 404);
}

#[laravel::test]
async fn a_tenants_page_shows_only_its_own_rows() {
    let (site, world) = Site::with_world(&[]).await;
    site.app
        .scope(async || {
            world.tenant("acme", "Acme", "active", &[], None).await;
        })
        .await;
    add(&site, "acme", "acme failed").await;
    add(&site, "globex", "globex failed").await;
    add(&site, "", "central failed").await;
    let cookie = site.sign_in().await;
    let page = site
        .get(&format!("{BASE}/tenants/acme/errors"), Some(&cookie))
        .await;
    assert_eq!(page.status().as_u16(), 200, "{}", page.text());
    let page = page.text();
    assert!(page.contains("acme failed"), "{page}");
    assert!(!page.contains("globex failed") && !page.contains("central failed"));
}

#[laravel::test]
async fn without_the_table_the_page_says_to_migrate() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    site.app
        .scope(async || {
            central()
                .query("DROP TABLE tenancy_error_log")
                .statement()
                .await
                .expect("drops");
        })
        .await;
    let page = site.get(&format!("{BASE}/errors"), Some(&cookie)).await;
    assert_eq!(page.status().as_u16(), 200, "{}", page.text());
    assert!(page.text().contains("run <code>migrate</code>"));
}

#[laravel::test]
async fn a_failed_backup_or_restore_command_names_its_tenant() {
    let (site, world) = Site::with_world(&[]).await;
    site.app
        .scope(async || {
            // No database file: its backup fails. No such backup file: its restore fails.
            world.tenant("broken", "Broken", "active", &[], None).await;
            world.tenant("acme", "Acme", "suspended", &[], None).await;
        })
        .await;
    for (command, tenant) in [
        ("tenant:backup broken", "broken"),
        ("tenant:restore acme missing.sqlite --confirm=acme", "acme"),
    ] {
        site.app.command(command).await.assert_failed();
        site.app
            .scope(async || {
                crate::errorlog::flush().await;
                let found = central()
                    .table("tenancy_error_log")
                    .filter(col("tenant_id").eq(tenant))
                    .count()
                    .await
                    .expect("counts");
                assert_eq!(found, 1, "{command}");
            })
            .await;
    }
}
