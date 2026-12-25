//! A local demonstration for looking at the pages: made-up tenants on SQLite with three modules,
//! and the test page, served on `http://localhost:8123` (another port with `DEMO_PORT`). Ignored by default; it runs until it is
//! stopped.
//!
//! `cargo test --features central-console,sqlite --lib admin_console::tests::demo -- --ignored --nocapture`
//!
//! Every action on a tenant's page runs on these tenants: maintenance, suspend and activate,
//! back up, migrate (`northfield-dental` and `sample-shop-004` have migrations left), modules,
//! default data and check. Tests start from `/tenancy-pro/tests`. `DEMO_TENANTS` sets how many
//! sample shops there are besides the named tenants (default 30).

mod app;
mod history;
mod modules;
mod tenants;

use std::time::Duration;

use futures_util::future::{Either, select};
use laravel::Application;
use laravel::testing::MakesConsoleRequests;

use super::{Scratch, TOKEN, central};
use crate::admin_console::auth::totp;
use crate::admin_console::role::AdminRole;
use crate::admin_console::store::{factors, operators};
use crate::admin_console::{now, sign_in_link};
use crate::secret::Secret;

const ON: [(&str, &str); 10] = [
    ("APP_ENV", "local"),
    ("CACHE_STORE", "memory"),
    ("QUEUE_CONNECTION", "sync"),
    ("SESSION_DRIVER", "database"),
    ("TENANCY_PRO_STRICT_MODE", "false"),
    ("TENANCY_PRO_CONSOLE", "true"),
    ("TENANCY_PRO_ADMIN", "true"),
    ("TENANCY_PRO_ADMIN_DANGEROUS", "true"),
    ("TENANCY_PRO_ADMIN_TOKEN", TOKEN),
    ("TENANCY_PRO_ADMIN_HOST", "localhost"),
];

async fn operator(secret: &Secret) {
    let conn = central();
    let key = Secret::new(TOKEN);
    operators::save(&conn, &key, "demo-owner", AdminRole::Owner, now())
        .await
        .expect("saves the operator");
    factors::save(&conn, "demo-owner", secret, 0, now())
        .await
        .expect("saves the factor");
}

#[laravel::test]
#[ignore = "serves until stopped; for looking at the pages"]
async fn demo() {
    let port: u16 = std::env::var("DEMO_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(8123);
    let url = format!("http://localhost:{port}");
    let mut on = ON.to_vec();
    on.push(("APP_URL", url.as_str()));
    let scratch = Scratch::new();
    drop(scratch.migrated().await);
    let base = scratch.0.join("tenants");
    std::fs::create_dir_all(&base).expect("the tenant folder");
    let secret = totp::new_secret().expect("a secret");
    let extra: u32 = std::env::var("DEMO_TENANTS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(30);

    let setup = app::application(&scratch, &base, &on);
    setup.boot().await.expect("boots");
    setup
        .command("migrate --database=central")
        .await
        .assert_successful();
    setup
        .scope(async || {
            operator(&secret).await;
            let with_files = tenants::seed(&base, extra).await;
            history::seed(&base, &with_files).await;
            tenants::homepages().await;
        })
        .await;
    setup
        .command("tenancy:admin-check")
        .await
        .assert_successful();

    let app: Application = app::application(&scratch, &base, &on);
    app.boot().await.expect("boots");
    let link = app
        .scope(async || sign_in_link("demo-owner").await)
        .await
        .expect("a link");
    println!("\nOpen this link (10 minutes, one sign-in):\n  {link}");
    println!("Server token:\n  {TOKEN}");
    println!(
        "Add this key to an authenticator app:\n  {}",
        secret.expose()
    );
    let codes = async {
        loop {
            let code = totp::code_at(&secret, "demo-owner", now());
            println!("Code now: {code}");
            laravel::task::sleep(Duration::from_secs(30)).await;
        }
    };
    // Whichever ends first: the codes never do, so this returns only when the server cannot run.
    let server = app.serve(format!("127.0.0.1:{port}"));
    let Either::Left((served, _)) = select(Box::pin(server), Box::pin(codes)).await;
    served.expect("serves");
}
