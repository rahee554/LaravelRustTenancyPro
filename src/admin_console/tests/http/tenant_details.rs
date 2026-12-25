//! The name and the domains on a tenant's page.

use laravel::db::col;

use super::owner::Owner;
use crate::admin_console::tests::central;

/// Tenants `acme` (one domain) and `globex`.
async fn owner() -> Owner {
    let owner = Owner::new().await;
    owner
        .site
        .app
        .scope(async || {
            for (id, domain) in [("acme", "acme.example"), ("globex", "globex.example")] {
                owner
                    .world
                    .tenant(id, "Old name", "active", &[domain], None)
                    .await;
            }
        })
        .await;
    owner
}

impl Owner {
    /// The domains of `acme`, sorted, and which one is primary.
    async fn domains(&self) -> Vec<(String, bool)> {
        self.site
            .app
            .scope(async || {
                central()
                    .table("domains")
                    .select(["domain", "is_primary"])
                    .filter(col("tenant_id").eq("acme"))
                    .order_by(col("domain").asc())
                    .get::<(String, Option<bool>)>()
                    .await
                    .expect("reads")
                    .into_iter()
                    .map(|(domain, primary)| (domain, primary == Some(true)))
                    .collect()
            })
            .await
    }
}

#[laravel::test]
async fn a_tenant_is_renamed_and_a_hostile_name_is_text() {
    let owner = owner().await;
    let hostile = "<script>alert(1)</script>";
    let response = owner.post("/tenants/acme/name", &[("name", hostile)]).await;
    assert_eq!(response.status().as_u16(), 303);
    let page = owner.page("/tenants/acme").await;
    assert!(!page.contains(hostile) && page.contains("&lt;script&gt;"));
    assert_eq!(owner.site.audited("tenant.rename", "started").await, 1);
    assert_eq!(owner.site.audited("tenant.rename", "done").await, 1);

    let long = "a".repeat(256);
    for name in [long.as_str(), "two\nlines"] {
        let response = owner.post("/tenants/acme/name", &[("name", name)]).await;
        assert_eq!(response.status().as_u16(), 422);
        assert!(response.text().contains("id=\"name-error\""));
    }
    // An empty name removes it.
    let empty = owner.post("/tenants/acme/name", &[("name", " ")]).await;
    assert_eq!(empty.status().as_u16(), 303);
    let gone = owner.post("/tenants/nobody/name", &[("name", "x")]).await;
    assert_eq!(gone.status().as_u16(), 404);
}

#[laravel::test]
async fn domains_are_added_made_primary_and_removed() {
    let owner = owner().await;
    let shop = [("domain", "Shop.Example")];
    let added = owner.post("/tenants/acme/domains", &shop).await;
    assert_eq!(added.status().as_u16(), 303, "{}", added.text());
    let primary = owner.post("/tenants/acme/domains/primary", &shop).await;
    assert_eq!(primary.status().as_u16(), 303, "{}", primary.text());
    let expected = [
        ("acme.example".to_owned(), false),
        ("shop.example".to_owned(), true),
    ];
    assert_eq!(owner.domains().await, expected);

    // Two are left, so one goes without a typed id; the last one does not.
    let first = [("domain", "acme.example")];
    let removed = owner.post("/tenants/acme/domains/remove", &first).await;
    assert_eq!(removed.status().as_u16(), 303, "{}", removed.text());
    for confirm in ["", "globex", "ACME"] {
        let fields = [("domain", "shop.example"), ("confirm", confirm)];
        let kept = owner.post("/tenants/acme/domains/remove", &fields).await;
        assert_eq!(kept.status().as_u16(), 422, "{confirm}");
        assert!(kept.text().contains("id=\"confirm-error\""));
    }
    assert_eq!(owner.domains().await.len(), 1);
    let fields = [("domain", "shop.example"), ("confirm", "acme")];
    let last = owner.post("/tenants/acme/domains/remove", &fields).await;
    assert_eq!(last.status().as_u16(), 303, "{}", last.text());
    assert!(owner.domains().await.is_empty());
    for (action, times) in [
        ("tenant.domain.add", 1),
        ("tenant.domain.primary", 1),
        ("tenant.domain.remove", 2),
    ] {
        assert_eq!(owner.site.audited(action, "started").await, times);
        assert_eq!(owner.site.audited(action, "done").await, times, "{action}");
    }
}

#[laravel::test]
async fn a_domain_of_the_console_or_of_another_tenant_is_refused() {
    let owner = owner().await;
    for domain in [
        "admin.test",
        "admin.example.com",
        "localhost",
        "globex.example",
        "https://acme.example",
        "",
        "\"><script>alert(1)</script>",
    ] {
        let fields = [("domain", domain)];
        let response = owner.post("/tenants/acme/domains", &fields).await;
        assert_eq!(response.status().as_u16(), 422, "{domain}");
        let text = response.text();
        assert!(text.contains("id=\"domain-error\""), "{domain}: {text}");
        assert!(!text.contains("<script>alert"), "{text}");
    }
    // Another tenant's domain is neither removed nor made primary from here.
    let others = [("domain", "globex.example"), ("confirm", "acme")];
    for path in [
        "/tenants/acme/domains/remove",
        "/tenants/acme/domains/primary",
    ] {
        let response = owner.post(path, &others).await;
        assert_eq!(response.status().as_u16(), 422, "{path}");
    }
    assert_eq!(owner.domains().await, [("acme.example".to_owned(), false)]);
    assert_eq!(owner.site.count("domains").await, 2);
}

/// Removals sent at once each see more than one domain, but the last one needs the typed id.
#[laravel::test]
async fn removals_at_once_leave_the_last_domain() {
    let owner = owner().await;
    for domain in ["shop.example", "blog.example"] {
        let fields = [("domain", domain)];
        let added = owner.post("/tenants/acme/domains", &fields).await;
        assert_eq!(added.status().as_u16(), 303, "{}", added.text());
    }
    let domains = ["acme.example", "shop.example", "blog.example"];
    let fields = domains.map(|domain| [("domain", domain)]);
    let sent = fields
        .iter()
        .map(|fields| owner.post("/tenants/acme/domains/remove", fields));
    let mut answers: Vec<u16> = futures_util::future::join_all(sent)
        .await
        .iter()
        .map(|response| response.status().as_u16())
        .collect();
    answers.sort_unstable();
    assert_eq!(answers, [303, 303, 422]);
    assert_eq!(owner.domains().await.len(), 1);
}
