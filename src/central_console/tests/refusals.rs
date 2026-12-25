//! Boot fails with the reason when the application's providers cannot give a test page.

use laravel::Application;
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests};

use super::site::{Folder, HOST, variables};
use crate::central_console::{ConsoleOptions, PREFIX, TenancyConsoleProvider};
use crate::{CentralDomains, TenancyAdminProvider, TenancyServiceProvider};

fn own_admin() -> TenancyAdminProvider {
    let central = CentralDomains::parse(["localhost"]).expect("a domain");
    TenancyAdminProvider::new().with_central_domains(central)
}

async fn refusal(app: Application) -> String {
    let error = app.boot().await.expect_err("boot fails");
    format!("{error:#}")
}

#[laravel::test]
async fn a_page_without_the_admin_provider_is_refused() {
    let folder = Folder::new("no-admin");
    let app = Application::configure()
        .replace_env(variables(&folder.0, &[]))
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new());
            providers.add(TenancyConsoleProvider::new(ConsoleOptions::new()));
        })
        .create();
    let reason = refusal(app).await;
    assert!(reason.contains("needs TenancyAdminProvider"), "{reason}");
}

#[laravel::test]
async fn the_demo_refuses_to_start_beside_an_applications_own_tenancy_or_console() {
    for (name, admin) in [("both", false), ("both-admin", true)] {
        let folder = Folder::new(name);
        // In both orders: the hooks run in the order the providers were added.
        for demo_first in [false, true] {
            let app = Application::configure()
                .replace_env(variables(&folder.0, &[("TENANCY_TEST_TENANTS", "2")]))
                .with_providers(move |providers| {
                    if demo_first {
                        providers.add(TenancyConsoleProvider::demo());
                    }
                    if admin {
                        providers.add(own_admin());
                    } else {
                        providers.add(TenancyServiceProvider::new());
                    }
                    if !demo_first {
                        providers.add(TenancyConsoleProvider::demo());
                    }
                })
                .create();
            let own = if admin {
                "brings its own TenancyAdminProvider"
            } else {
                "brings its own TenancyServiceProvider"
            };
            let reason = refusal(app).await;
            assert!(reason.contains(own), "{reason}");
            assert!(!folder.0.join("storage/tenants").exists());
        }
    }
}

#[laravel::test]
async fn a_switch_the_applications_configuration_changes_is_refused() {
    let folder = Folder::new("changed");
    let app = Application::configure()
        .replace_env(variables(&folder.0, &[("TENANCY_PRO_CONSOLE", "false")]))
        .with_config(|config, _| {
            config
                .get_mut::<crate::central_console::ConsoleConfig>()
                .expect("the section")
                .enabled = true;
        })
        .with_providers(|providers| {
            providers.add(own_admin());
            providers.add(TenancyConsoleProvider::new(ConsoleOptions::new()));
        })
        .create();
    let reason = refusal(app).await;
    assert!(reason.contains("in the environment only"), "{reason}");
}

/// Without the admin console there is nowhere to show the page: no address, no tenant, and the
/// commands still work.
#[laravel::test]
async fn the_demo_with_the_admin_console_off_boots_and_shows_nothing() {
    let folder = Folder::new("demo-no-admin");
    let app = Application::configure()
        .replace_env(variables(&folder.0, &[("TENANCY_PRO_ADMIN", "false")]))
        .with_providers(|providers| {
            providers.add(TenancyConsoleProvider::demo());
        })
        .create();
    app.boot().await.expect("boots");
    assert!(!folder.0.join("storage").exists());
    let page = app.get(format!("{HOST}{PREFIX}/tests")).await;
    page.assert_status(404);
    app.command("tenancy:demo-link")
        .await
        .assert_successful()
        .assert_output_contains("TENANCY_PRO_ADMIN=true");
}
