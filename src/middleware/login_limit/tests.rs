use std::sync::Arc;

use laravel::auth::{Auth, UserProvider};
use laravel::hash::{self, Password, PasswordHash};
use laravel::rate_limit::{self, Limit};
use laravel::testing::{MakesHttpRequests, TestResponse};
use laravel::{Application, OrAbort};

use super::*;
use crate::middleware::test_support::{TenantFromHeader, TestUser};

/// A request, for `tenant` if there is one.
fn request(tenant: Option<&str>) -> Request {
    let http = laravel::axum::http::Request::new(laravel::axum::body::Body::empty());
    let mut request = Request::from_http(http);
    if let Some(id) = tenant {
        let context = TenantContext::new(Arc::new(crate::pool::tests::tenant(id)));
        request.extensions_mut().insert(context);
    }
    request
}

#[test]
fn the_key_names_the_tenant_and_the_login_as_the_framework_normalises_it() {
    let acme = request(Some("acme"));
    let key = tenant_login_key(&acme, "  JOS\u{c9}@Example.test ").expect("a tenant");
    // A request without a peer address counts as 0.0.0.0.
    assert_eq!(key, "tenant:acme|login:jose@example.test|0.0.0.0");
    assert_eq!(
        Some(key.clone()),
        tenant_login_key(&acme, "jose@example.test")
    );
    assert_ne!(
        Some(key),
        tenant_login_key(&request(Some("globex")), "jose@example.test")
    );
    assert_eq!(tenant_login_key(&request(None), "jose@example.test"), None);
}

/// Every login exists, with the password `right`.
struct Users;

impl UserProvider for Users {
    type User = TestUser;

    async fn find(&self, id: &u64) -> laravel::Result<Option<TestUser>> {
        Ok(Some(TestUser {
            id: *id,
            password: None,
        }))
    }

    async fn find_for_login(&self, _login: &str) -> laravel::Result<Option<TestUser>> {
        Ok(Some(TestUser {
            id: 7,
            password: Some(hash::make("right").await?),
        }))
    }

    async fn update_password(&self, _: &TestUser, _: &PasswordHash) -> laravel::Result<()> {
        Ok(())
    }

    async fn update_remember_token(&self, _: &TestUser, _: &str) -> laravel::Result<()> {
        Ok(())
    }
}

/// The documented pattern, with a limit of two attempts an hour.
async fn sign_in(auth: Auth<TestUser>, request: Request) -> laravel::Result<&'static str> {
    let login = "sam@example.test";
    let password = Password::from(request.header("x-password").or_abort(400)?);
    let key = tenant_login_key(&request, login).or_abort(404)?;

    rate_limit::attempt(&key, Limit::per_hour(2)).await??;
    auth.attempt(login, &password).await?;
    rate_limit::clear(&key).await?;
    Ok("signed in")
}

fn create() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_services(|app| {
            app.instance(Users);
        })
        .with_auth(|auth, _| {
            auth.session::<Users>();
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/sign-in", sign_in).middleware(TenantFromHeader);
            });
        })
        .create()
}

async fn attempt(app: &Application, tenant: &str, password: &str) -> TestResponse {
    app.get("/sign-in")
        .header("accept", "application/json")
        .header("x-test-tenant", tenant)
        .header("x-password", password)
        .await
}

#[laravel::test(app = create)]
async fn a_sign_in_on_one_tenant_does_not_reset_the_count_of_another(app: Application) {
    attempt(&app, "acme", "wrong").await.assert_status(422);
    attempt(&app, "globex", "wrong").await.assert_status(422);

    // Acme's second attempt succeeds and clears acme's count only.
    attempt(&app, "acme", "right").await.assert_status(200);
    attempt(&app, "acme", "wrong").await.assert_status(422);
    attempt(&app, "acme", "wrong").await.assert_status(422);
    attempt(&app, "acme", "right").await.assert_status(429);

    // Globex keeps its one failed attempt: one more is allowed, not two.
    attempt(&app, "globex", "wrong").await.assert_status(422);
    attempt(&app, "globex", "right").await.assert_status(429);
}

#[laravel::test(app = create)]
async fn a_sign_in_without_a_tenant_is_refused(app: Application) {
    app.get("/sign-in")
        .header("x-password", "right")
        .await
        .assert_status(404);
}
