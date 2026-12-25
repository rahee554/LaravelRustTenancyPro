//! Types of tenant in the console: creating with one, the plan of another one, exceptions, and the
//! rules of the module file.

use super::super::modules::app_typed;
use super::owner::{Owner, key_in};
use super::*;

/// An owner of an application whose modules have types; no tenants yet.
async fn typed() -> Owner {
    let scratch = Scratch::new();
    let secret = totp::new_secret().expect("a secret");
    let setup = scratch.migrated().await;
    setup
        .scope(async || add_operator("alice", AdminRole::Owner, &secret).await)
        .await;
    drop(setup);
    let world = World::new(&scratch.0, &[]).without_admin();
    let app = app_typed(&scratch, &ON, &world);
    app.boot().await.expect("boots");
    let site = Site {
        app,
        secret,
        scratch,
    };
    let cookie = site.sign_in().await;
    let token = site.token(&cookie).await;
    Owner {
        site,
        world,
        cookie,
        token,
    }
}

/// Creates `acme` through the form of the type `shop` as it stands, and waits for the end.
async fn with_shop() -> Owner {
    let owner = typed().await;
    let form = owner.page("/tenants/new?type=shop").await;
    let key = key_in(&form);
    let fields = [
        ("request", key.as_str()),
        ("id", "acme"),
        ("domain", "acme.example"),
        ("tenant_type", "shop"),
        ("choose_modules", "1"),
        ("modules[]", "stock"),
        ("modules[]", "sales"),
    ];
    let started = owner.post("/tenants/new", &fields).await;
    let (status, to) = owner.ended(&started).await;
    assert_eq!(status, 303, "{to}");
    owner
}

/// The pairs (tenant, second column) of a table.
async fn pairs(owner: &Owner, table: &'static str, column: &'static str) -> Vec<(String, String)> {
    owner
        .site
        .app
        .scope(async || {
            central()
                .table(table)
                .select(["tenant_id", column])
                .order_by(col(column).asc())
                .get::<(String, String)>()
                .await
                .expect("reads")
        })
        .await
}

fn acme(second: &str) -> (String, String) {
    ("acme".to_owned(), second.to_owned())
}

#[laravel::test]
async fn a_tenant_is_made_with_the_modules_of_its_type() {
    let owner = typed().await;
    let choose = owner.page("/tenants/new").await;
    assert!(
        choose.contains("/tenants/new?type=workshop\">Work &amp; repair</a>: Extra"),
        "{choose}"
    );
    assert!(
        !choose.contains("name=\"id\""),
        "the form comes after the type: {choose}"
    );
    let form = owner.page("/tenants/new?type=shop").await;
    for module in ["stock", "sales"] {
        assert!(
            form.contains(&format!("value=\"{module}\" checked")),
            "{module}: {form}"
        );
    }
    assert!(form.contains("value=\"extra\">"), "{form}");
    // Without a type the rules decide.
    let own = owner.page("/tenants/new?own=1").await;
    assert!(own.contains("Type: none"), "{own}");
    drop(owner);

    let owner = with_shop().await;
    assert_eq!(
        pairs(&owner, "tenant_types", "type_key").await,
        [acme("shop")]
    );
    let modules = pairs(&owner, "tenant_modules", "module_key").await;
    assert_eq!(modules, [acme("sales"), acme("stock")]);
    assert_eq!(owner.site.count("tenant_module_exceptions").await, 0);
    let page = owner.page("/tenants/acme/modules").await;
    assert!(page.contains("of the type Shop"), "{page}");
    let list = owner.page("/modules").await;
    assert!(
        list.contains("Types of tenant") && list.contains("Work &amp; repair"),
        "{list}"
    );
}

#[laravel::test]
async fn an_unknown_type_makes_no_tenant() {
    let owner = typed().await;
    let key = key_in(&owner.page("/tenants/new?own=1").await);
    for hostile in ["nope", "<script>x</script>", "shop' OR 1=1 --", "SHOP"] {
        let fields = [
            ("request", key.as_str()),
            ("id", "acme"),
            ("domain", "acme.example"),
            ("tenant_type", hostile),
        ];
        let refused = owner.post("/tenants/new", &fields).await;
        assert_eq!(refused.status().as_u16(), 422, "{hostile}");
        assert!(!refused.text().contains(hostile), "{hostile}");
    }
    assert_eq!(owner.site.count("tenants").await, 0);
    assert_eq!(owner.site.count("tenancy_admin_jobs").await, 0);
    // An address with a wrong type asks again.
    let page = owner.page("/tenants/new?type=%3Cscript%3E").await;
    assert!(page.contains("What kind of tenant"), "{page}");
}

const TYPE: &str = "/tenants/acme/modules/type";

#[laravel::test]
async fn another_type_shows_its_plan_and_only_adds() {
    let owner = with_shop().await;
    let page = owner.page("/tenants/acme/modules?type=workshop").await;
    assert!(page.contains("It turns on: Extra."), "{page}");
    assert!(
        page.contains("Stays on, although the new type does not have it: Sales, Stock."),
        "{page}"
    );
    assert!(page.contains("name=\"adds\" value=\"extra\""), "{page}");
    assert_eq!(
        pairs(&owner, "tenant_types", "type_key").await,
        [acme("shop")]
    );

    // What the page said is no longer true, or was never said.
    for adds in ["", "extra,sales", "stock"] {
        let stale = owner
            .post(TYPE, &[("type", "workshop"), ("adds", adds)])
            .await;
        assert_eq!(stale.status().as_u16(), 409, "{adds}");
    }
    for wrong in ["", "nope", "<b>x</b>"] {
        let refused = owner
            .post(TYPE, &[("type", wrong), ("adds", "extra")])
            .await;
        assert_eq!(refused.status().as_u16(), 422, "{wrong}");
        assert!(
            wrong.is_empty() || !refused.text().contains(wrong),
            "{wrong}"
        );
    }
    assert_eq!(
        pairs(&owner, "tenant_types", "type_key").await,
        [acme("shop")]
    );
    assert_eq!(owner.site.count("tenant_modules").await, 2);

    let done = owner
        .post(TYPE, &[("type", "workshop"), ("adds", "extra")])
        .await;
    assert_eq!(done.status().as_u16(), 303, "{}", done.text());
    assert_eq!(
        pairs(&owner, "tenant_types", "type_key").await,
        [acme("workshop")]
    );
    let modules = pairs(&owner, "tenant_modules", "module_key").await;
    assert_eq!(modules, [acme("extra"), acme("sales"), acme("stock")]);
    assert_eq!(owner.site.audited("module.type", "done").await, 1);
    let page = owner.page("/tenants/acme/modules").await;
    assert!(
        page.contains("Exception: more than its type: Sales, Stock."),
        "{page}"
    );
}

#[laravel::test]
async fn a_type_needs_the_token_and_the_role_of_a_module_change() {
    let owner = with_shop().await;
    let fields = [("type", "workshop"), ("adds", "extra")];
    let url = format!("{BASE}{TYPE}");
    let without = owner.site.post(&url, &fields, Some(&owner.cookie)).await;
    let switch = format!("{BASE}/tenants/acme/modules");
    let module = [("module", "extra"), ("on", "1")];
    let same = owner.site.post(&switch, &module, Some(&owner.cookie)).await;
    assert!(without.status().is_client_error());
    assert_eq!(without.status(), same.status());

    owner.become_role(AdminRole::Viewer).await;
    let viewer = owner.post(TYPE, &fields).await;
    assert!(viewer.status().is_client_error(), "{}", viewer.status());
    let page = owner.page("/tenants/acme/modules?type=workshop").await;
    assert!(!page.contains("Change type"), "{page}");
    assert_eq!(
        pairs(&owner, "tenant_types", "type_key").await,
        [acme("shop")]
    );
    assert_eq!(owner.site.count("tenant_modules").await, 2);
}

#[laravel::test]
async fn a_module_turned_off_stays_an_exception_until_it_is_turned_on() {
    let owner = with_shop().await;
    let switch = "/tenants/acme/modules";
    let off = owner
        .post(switch, &[("module", "sales"), ("on", "0")])
        .await;
    assert_eq!(off.status().as_u16(), 303, "{}", off.text());
    let page = owner.page(switch).await;
    assert!(
        page.contains("Exception: Sales is turned off for this tenant."),
        "{page}"
    );
    // The type is there, so nothing is offered to turn it on by mistake.
    assert!(!page.contains("Turn on what is missing"), "{page}");
    let exceptions = pairs(&owner, "tenant_module_exceptions", "module_key").await;
    assert_eq!(exceptions, [acme("sales")]);
    owner
        .post(switch, &[("module", "sales"), ("on", "1")])
        .await;
    assert_eq!(owner.site.count("tenant_module_exceptions").await, 0);
}

#[laravel::test]
async fn a_rule_changed_here_says_so_and_goes_back_to_the_file() {
    let owner = typed().await;
    let page = owner.page("/modules").await;
    assert!(
        !page.contains("changed here") && !page.contains("file&#39;s rules"),
        "{page}"
    );
    let first = "k".repeat(48);
    let fields = [
        ("request", first.as_str()),
        ("revision", "0"),
        ("rules[extra]", "default"),
        ("rules[sales]", "request"),
        ("rules[stock]", "request"),
    ];
    let saved = owner.post("/modules/rules", &fields).await;
    assert_eq!(saved.status().as_u16(), 303, "{}", saved.text());
    let page = owner.page("/modules").await;
    let words = "(changed here; the file says: ticked for new tenants)";
    assert!(page.contains(words), "{page}");
    // `extra`, `sales` and the revision; `stock` is as the file says.
    assert_eq!(owner.site.count("tenancy_admin_defaults").await, 3);

    let second = "m".repeat(48);
    let back = [
        ("request", second.as_str()),
        ("revision", "1"),
        ("rules[extra]", "request"),
        ("rules[sales]", "default"),
        ("rules[stock]", "request"),
    ];
    // The form of the button says the same.
    let (_, form) = page
        .split_once("no longer follow the module file")
        .expect("the way back");
    for (name, value) in &back[2..] {
        assert!(
            form.contains(&format!("name=\"{name}\" value=\"{value}\"")),
            "{form}"
        );
    }
    let saved = owner.post("/modules/rules", &back).await;
    assert_eq!(saved.status().as_u16(), 303, "{}", saved.text());
    assert_eq!(owner.site.count("tenancy_admin_defaults").await, 1);
    let page = owner.page("/modules").await;
    assert!(!page.contains("changed here"), "{page}");
}
