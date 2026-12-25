//! Boot refusals and the console's migrations.

use laravel::db::Migrations;

use super::{Scratch, TOKEN, admin, central};
use crate::{ModuleCatalog, ModuleMigrations, ModuleSpec, TenantModules};

const TABLES: [&str; 8] = [
    "tenancy_admin_operators",
    "tenancy_admin_factors",
    "tenancy_admin_sign_ins",
    "tenancy_admin_sessions",
    "tenancy_admin_audit",
    "tenancy_admin_jobs",
    "tenancy_admin_job_items",
    "tenancy_admin_facts",
];

#[laravel::test]
async fn an_unsafe_console_fails_boot_naming_the_setting() {
    let scratch = Scratch::new();
    let on = ("TENANCY_PRO_ADMIN", "true");
    let token = ("TENANCY_PRO_ADMIN_TOKEN", TOKEN);
    let host = ("TENANCY_PRO_ADMIN_HOST", "admin.example.com");
    let cases: [(&[(&str, &str)], &str); 5] = [
        (&[on, token], "TENANCY_PRO_ADMIN_HOST"),
        (&[on, host], "TENANCY_PRO_ADMIN_TOKEN is required"),
        (
            &[on, host, ("TENANCY_PRO_ADMIN_TOKEN", "not-a-real-token")],
            "64 lowercase hexadecimal",
        ),
        (
            &[on, host, ("TENANCY_PRO_ADMIN_ALLOW_IPS", "office")],
            "TENANCY_PRO_ADMIN_ALLOW_IPS",
        ),
        (
            &[on, host, ("TENANCY_PRO_ADMIN_IDLE", "0")],
            "TENANCY_PRO_ADMIN_IDLE",
        ),
    ];
    for (env, setting) in cases {
        let refused = scratch.app(env).boot().await;
        let error = format!("{:?}", refused.expect_err("boot fails"));
        assert!(error.contains(setting), "{setting}: {error}");
        assert!(!error.contains("not-a-real-token") && !error.contains(TOKEN));
    }
}

#[laravel::test]
async fn safe_settings_boot_and_so_does_the_console_off() {
    let scratch = Scratch::new();
    let on = [
        ("TENANCY_PRO_ADMIN", "true"),
        ("TENANCY_PRO_ADMIN_HOST", "localhost"),
        ("TENANCY_PRO_ADMIN_TOKEN", TOKEN),
    ];
    scratch
        .app(&on)
        .boot()
        .await
        .expect("boots with the console on");
    let off = [("TENANCY_PRO_ADMIN_ALLOW_IPS", "nonsense")];
    scratch
        .app(&off)
        .boot()
        .await
        .expect("boots with the console off");
}

#[laravel::test]
async fn the_provider_keeps_the_mount_for_the_middleware() {
    let scratch = Scratch::new();
    let off = admin();
    scratch
        .app_with(&[], off.clone())
        .boot()
        .await
        .expect("boots");
    assert!(off.mount().is_none());

    let on = admin();
    let env = [
        ("TENANCY_PRO_ADMIN", "true"),
        ("TENANCY_PRO_ADMIN_HOST", "LocalHost"),
        ("TENANCY_PRO_ADMIN_TOKEN", TOKEN),
    ];
    let app = scratch.app_with(&env, on.clone());
    assert!(on.mount().is_none(), "nothing before boot");
    app.boot().await.expect("boots");
    let mount = on.mount().expect("mounted");
    assert_eq!((mount.host.as_str(), mount.loopback), ("localhost", true));
}

#[laravel::test]
async fn the_tables_migrate_with_the_console_off() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        for table in TABLES {
            let rows = central().table(table).count().await;
            assert_eq!(rows.expect(table), 0, "{table}");
        }
    })
    .await;
}

/// The package's central set, standing for an application's own module migrations.
fn module_set() -> Migrations {
    crate::migrations::central_migrations()
}

/// What the real providers register goes into the application's own (central) set. The set a
/// tenant with a module gets, built inside the same application, holds none of it.
#[laravel::test]
async fn the_console_migrations_are_central_and_never_a_tenants() {
    let scratch = Scratch::new();
    let app = scratch.app(&[]);
    app.boot().await.expect("boots");
    let (registered, tenant) = app
        .scope(async || {
            let registered = laravel::resolve::<Migrations>()
                .await
                .expect("the framework binds the registered set");
            let catalog =
                ModuleCatalog::new([ModuleSpec::new("inventory").expect("spec")]).expect("catalog");
            let registry = ModuleMigrations::new()
                .register(crate::CORE, Migrations::default)
                .register("inventory", module_set);
            let modules = TenantModules::from_selection(&catalog, ["inventory"]).expect("modules");
            let tenant = registry.for_tenant(&catalog, &modules).expect("a set");
            (format!("{:?}", *registered), format!("{tenant:?}"))
        })
        .await;
    for table in TABLES {
        let migration = format!("create_{table}_table");
        assert!(registered.contains(&migration), "{migration}: {registered}");
        assert!(!tenant.contains(&migration), "{migration}: {tenant}");
    }
    assert!(tenant.contains("create_tenants_table"), "{tenant}");
}
