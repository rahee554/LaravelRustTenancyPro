//! `Throttle`, the sign-in throttle and password resets, over HTTP, for two tenants with the same
//! users.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use laravel::auth::{Auth, Authenticatable, Passwords, UserProvider};
use laravel::cookie::EncryptCookies;
use laravel::hash::{Password, PasswordHash};
use laravel::http::middleware::Throttle;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::rate_limit::Limit;
use laravel::session::StartSession;
use laravel::testing::MakesHttpRequests;

use super::*;

const TENANT: &str = "x-test-tenant";
const EMAIL: &str = "taylor@example.com";

#[derive(Clone)]
struct User {
    password: Option<PasswordHash>,
}

impl Authenticatable for User {
    type Id = u64;

    /// The same in every tenant.
    fn auth_id(&self) -> u64 {
        1
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        self.password.as_ref()
    }

    fn remember_token(&self) -> Option<&str> {
        None
    }
}

/// The hash of user 1, by tenant.
type Hashes = Arc<Mutex<BTreeMap<String, PasswordHash>>>;

struct Users(Hashes);

fn tenant() -> String {
    laravel::context::get_hidden::<String>(TENANT_MARKER).unwrap_or_else(|| "central".into())
}

impl Users {
    fn user(&self) -> User {
        User {
            password: self.0.lock().unwrap().get(&tenant()).cloned(),
        }
    }
}

impl UserProvider for Users {
    type User = User;

    async fn find(&self, _: &u64) -> laravel::Result<Option<User>> {
        Ok(Some(self.user()))
    }

    async fn find_for_login(&self, _: &str) -> laravel::Result<Option<User>> {
        Ok(Some(self.user()))
    }

    async fn find_by_email(&self, _: &str) -> laravel::Result<Option<User>> {
        Ok(Some(self.user()))
    }

    async fn update_password(&self, _: &User, hash: &PasswordHash) -> laravel::Result<()> {
        self.0.lock().unwrap().insert(tenant(), hash.clone());
        Ok(())
    }

    async fn update_remember_token(&self, _: &User, _: &str) -> laravel::Result<()> {
        Ok(())
    }
}

/// Stands in for the tenancy middleware, which sets the same marker.
#[derive(Clone)]
struct Marked;

impl Middleware for Marked {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        if let Some(id) = request.header(TENANT) {
            add_hidden(TENANT_MARKER, id);
        }
        Ok(next.run(request).await)
    }
}

/// Sends a link and answers with its token, or with nothing when none was sent.
async fn forgot(passwords: Passwords<User>) -> laravel::Result<String> {
    let sent = Mutex::new(String::new());
    passwords
        .send_reset_link_with(EMAIL, async |_, token| {
            *sent.lock().unwrap() = token;
            Ok(())
        })
        .await?;
    Ok(sent.into_inner().unwrap())
}

async fn reset(passwords: Passwords<User>, request: Request) -> laravel::Result<&'static str> {
    let token = request.header("x-token").unwrap_or_default().to_owned();
    passwords
        .reset(EMAIL, &token, &Password::from("a new password"))
        .await?;
    Ok("reset")
}

async fn login(auth: Auth<User>, request: Request) -> laravel::Result<&'static str> {
    let password = Password::from(request.header("x-password").unwrap_or_default());
    auth.attempt(EMAIL, &password)
        .throttle(Limit::per_hour(2))
        .await?;
    Ok("in")
}

fn site(hashes: &Hashes) -> Application {
    let users = Users(Arc::clone(hashes));
    builder("memory", |_| {})
        .with_services(move |app| {
            app.instance(users);
        })
        .with_auth(|auth, _| {
            auth.session::<Users>();
        })
        .with_routing(|routing, _| {
            routing.routes(|route| {
                let once = || Throttle::new(Limit::per_hour(1));
                route
                    .get("/once", async || "ok")
                    .middleware(Marked)
                    .middleware(once());
                route
                    .get("/central", async || "ok")
                    .middleware(Marked)
                    .middleware(CentralCache)
                    .middleware(once());
                route.post("/forgot", forgot).middleware(Marked);
                route.post("/reset", reset).middleware(Marked);
                route
                    .post("/login", login)
                    .middleware(EncryptCookies::default())
                    .middleware(StartSession)
                    .middleware(Marked);
            });
        })
        .create()
}

#[laravel::test]
async fn the_frameworks_throttle_counts_per_tenant() {
    let app = site(&Hashes::default());
    for (tenant, status) in [("a", 200), ("a", 429), ("b", 200), ("b", 429)] {
        let got = app.get("/once").header(TENANT, tenant).await;
        got.assert_status(status);
    }
    app.get("/once").await.assert_status(500);
}

#[laravel::test]
async fn a_central_route_counts_apart_from_every_tenant() {
    let app = site(&Hashes::default());
    for (tenant, status) in [(None, 200), (None, 429), (Some("a"), 200), (Some("a"), 429)] {
        let mut request = app.get("/central");
        if let Some(tenant) = tenant {
            request = request.header(TENANT, tenant);
        }
        request.await.assert_status(status);
    }
}

#[laravel::test]
async fn a_password_reset_of_one_tenant_does_not_touch_the_same_user_of_another() {
    let hashes = Hashes::default();
    let app = site(&hashes);
    let ask = async |tenant| app.post("/forgot").header(TENANT, tenant).await.text();
    let use_token = async |tenant, token: &str| {
        let request = app.post("/reset").header(TENANT, tenant);
        let request = request.header("accept", "application/json");
        request.header("x-token", token).await
    };
    let (of_a, of_b) = (ask("a").await, ask("b").await);
    // With shared keys b's request falls into a's resend window, and nothing is sent.
    assert!(
        !of_a.is_empty() && !of_b.is_empty(),
        "both were sent a link"
    );
    assert_eq!(ask("a").await, "", "a's own resend window");

    use_token("b", &of_a).await.assert_status(422);
    use_token("a", &of_b).await.assert_status(422);
    use_token("a", &of_a).await.assert_status(200);
    let changed: Vec<String> = hashes.lock().unwrap().keys().cloned().collect();
    assert_eq!(changed, ["a"]);
    use_token("a", &of_a).await.assert_status(422);
    use_token("b", &of_b).await.assert_status(200);

    app.post("/forgot").await.assert_status(500);
}

#[laravel::test]
async fn a_sign_in_on_one_tenant_does_not_reset_the_guesses_on_another() {
    let hashes = Hashes::default();
    let app = site(&hashes);
    app.scope(async || {
        for tenant in ["a", "b"] {
            let hash = laravel::hash::make(&Password::from("right")).await.unwrap();
            hashes.lock().unwrap().insert(tenant.to_owned(), hash);
        }
    })
    .await;
    let attempt = async |tenant, password| {
        let request = app.post("/login").header(TENANT, tenant);
        let request = request.header("accept", "application/json");
        request
            .header("x-password", password)
            .await
            .status()
            .as_u16()
    };
    let wrong = attempt("a", "wrong").await;
    assert_ne!(wrong, 200);
    assert_eq!(attempt("a", "wrong").await, wrong);
    let limited = attempt("a", "right").await;
    assert_ne!(limited, 200, "a is out of guesses");
    assert_eq!(attempt("b", "right").await, 200, "b has its own count");
    assert_eq!(
        attempt("a", "right").await,
        limited,
        "b's success cleared only b's"
    );
}
