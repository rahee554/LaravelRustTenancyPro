//! A SQLite central database in a temporary folder, and an application on top of it with two
//! tenants, `acme` and `globex`, that both have a user 1. The tenants' MySQL connections are only
//! registered: no test opens one. The session driver is one store for all tenants, so only the
//! guards keep the tenants apart.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use laravel::Application;
use laravel::auth::{Auth, UserProvider};
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::cookie::EncryptCookies;
use laravel::db;
use laravel::hash::PasswordHash;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::routing::Router;
use laravel::session::{Session, StartSession};
use laravel::testing::MakesConsoleRequests;

use crate::backend::{BackendError, BoxFuture};
use crate::config::TenancyConfig;
use crate::domain::CentralDomains;
use crate::handoff::{self, HandoffAuthorization};
use crate::impersonation::{AuthorizationRequest, IssueRequest, Purpose, approved};
use crate::middleware::test_support::TestUser;
use crate::middleware::{TenantConnection, TenantContext};
use crate::queue::TenantLoader;
use crate::routes::central_only;
use crate::tenant::{Tenant, TenantId, TenantStatus};
use crate::tenant_auth::{
    CentralConnection, CentralSignIn, GUARD, SignInPolicy, SignIns, TenancySignInProvider,
    TenantMember, TenantMembersOnly, TenantSignIn, current,
};
use crate::{TenancyServiceProvider, pool};

pub(super) const CENTRAL_HOST: &str = "admin.example.com";
const CENTRAL: &str = "central";

/// A folder for one test's central database, removed when the test ends.
pub(super) struct Scratch(PathBuf);

impl Scratch {
    pub(super) fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let (process, n) = (std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(format!("tp_tenant_auth_{process}_{n}"));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create the scratch directory");
        Self(path)
    }

    /// The application, booted, with the central tables.
    pub(super) async fn app(&self) -> Application {
        let file = self.0.join("central.sqlite");
        let tenancy =
            TenantConnection::from_config(&TenancyConfig::default()).expect("valid limits");
        let app = Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            // The `memory` session driver of a test application is refused in strict mode.
            .with_env("TENANCY_PRO_STRICT_MODE", "false")
            .with_config(move |config, _| {
                let options = SqliteOptions::new().filename(&file).create_if_missing(true);
                let central = ConnectionConfig::sqlite(options);
                config.database.connections.insert(CENTRAL.into(), central);
                config.database.default = CENTRAL.into();
            })
            .with_providers(move |providers| {
                providers.add(TenancyServiceProvider::new().with_http(TenantFromHost, tenancy));
                providers.add(TenancySignInProvider::new());
            })
            .with_services(|app| {
                app.instance(Users);
                app.instance_as::<dyn TenantLoader>(Arc::new(Registry));
            })
            .with_auth(|auth, _| {
                auth.session::<Users>();
            })
            .with_routing(|routing, _| {
                routing.web(tenant_routes);
                routing.routes(central_routes);
            })
            .create();
        app.boot().await.expect("boots");
        app.command("migrate --database=central")
            .await
            .assert_successful();
        app
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn central() -> db::Connection {
    db::connection(CENTRAL).expect("the central connection is registered by name")
}

fn on_a_tenant() -> bool {
    db::manager()
        .default_connection_name()
        .starts_with("tenant:")
}

/// Users 1 to 9 exist in every tenant, with no password, so the same id has the same session
/// fingerprint everywhere.
fn user(id: u64) -> Option<TestUser> {
    assert!(on_a_tenant(), "a user is only looked up inside a tenant");
    (1..10)
        .contains(&id)
        .then_some(TestUser { id, password: None })
}

struct Users;

impl UserProvider for Users {
    type User = TestUser;

    async fn find(&self, id: &u64) -> laravel::Result<Option<TestUser>> {
        Ok(user(*id))
    }

    async fn find_for_login(&self, _login: &str) -> laravel::Result<Option<TestUser>> {
        Ok(None)
    }

    async fn update_password(&self, _: &TestUser, _: &PasswordHash) -> laravel::Result<()> {
        Ok(())
    }

    async fn update_remember_token(&self, _: &TestUser, _: &str) -> laravel::Result<()> {
        Ok(())
    }
}

/// User 5 is only a member of `acme`; everybody else is a member of both.
impl TenantMember for TestUser {
    async fn belongs_to(&self, tenant: &TenantId) -> laravel::Result<bool> {
        Ok(self.id != 5 || tenant.as_str() == "acme")
    }
}

/// `acme.example.com` is the tenant `acme`; the central host has none.
#[derive(Clone)]
struct TenantFromHost;

impl Middleware for TenantFromHost {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let host = request.host();
        if let Some(id) = host
            .strip_suffix(".example.com")
            .filter(|id| *id != "admin")
        {
            let context = TenantContext::new(Arc::new(pool::tests::tenant(id)));
            request.extensions_mut().insert(context);
        }
        Ok(next.run(request).await)
    }
}

/// `acme` and `globex` are active, `closed` is suspended, and there is no other tenant.
struct Registry;

impl TenantLoader for Registry {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move {
            let mut tenant = pool::tests::tenant(id.as_str());
            Ok(match id.as_str() {
                "acme" | "globex" => Some(tenant),
                "closed" => {
                    tenant.status = TenantStatus::Suspended;
                    Some(tenant)
                }
                _ => None,
            })
        })
    }
}

/// Staff may act as anybody but user 9. A central customer is user 2 of `acme`.
struct Policy;

impl SignInPolicy for Policy {
    async fn may_impersonate(
        &self,
        request: &Request,
        _tenant: &Tenant,
        user_id: &str,
    ) -> laravel::Result<Option<String>> {
        let staff = request.header("x-staff").filter(|_| user_id != "9");
        Ok(staff.map(|name| format!("support:{name}")))
    }

    async fn tenant_user(
        &self,
        request: &Request,
        tenant: &Tenant,
    ) -> laravel::Result<Option<String>> {
        let customer = request.header("x-customer").is_some() && tenant.id.as_str() == "acme";
        Ok(customer.then(|| "2".to_owned()))
    }

    async fn address(&self, tenant: &Tenant) -> laravel::Result<String> {
        Ok(format!("https://{}.example.com", tenant.id))
    }
}

fn domains() -> CentralDomains {
    CentralDomains::parse([CENTRAL_HOST]).unwrap()
}

/// `<user or guest> <who acts, or -> <session id>`.
async fn whoami(session: Session, auth: Auth<TestUser>) -> laravel::Result<String> {
    let user = auth.user().await?.map(|user| user.id.to_string());
    let actor = current(&session).map(|impersonation| impersonation.actor);
    Ok(format!(
        "{} {} {}",
        user.as_deref().unwrap_or("guest"),
        actor.as_deref().unwrap_or("-"),
        session.id()
    ))
}

fn tenant_routes(route: &mut Router) {
    TenantSignIn::new(&domains(), |id: String| async move {
        Ok(id.parse::<u64>().ok().and_then(user))
    })
    .with_impersonation()
    .with_handoff()
    .routes(route);
    route.get("/whoami", whoami);
    route
        .get("/members", whoami)
        .middleware(TenantMembersOnly::<TestUser>::new());
    route.post(
        "/login",
        |auth: Auth<TestUser>, request: Request| async move {
            let id = request.header("x-user").and_then(|id| id.parse().ok());
            auth.login(&user(id.unwrap_or(1)).unwrap()).await?;
            Ok::<_, laravel::Error>("signed in")
        },
    );
    route.post("/logout", |session: Session| async move {
        // Drops everything, as the framework's own sign-out does.
        session.invalidate()?;
        Ok::<_, laravel::Error>("signed out")
    });
}

fn central_routes(route: &mut Router) {
    central_only(route, &domains(), |route| {
        let session = (CentralConnection, EncryptCookies::default(), StartSession);
        route.middleware(session).group(|route| {
            CentralSignIn::new(&domains(), Policy)
                .with_impersonation()
                .with_handoff()
                .routes(route);
        });
    })
    .expect("a central domain is set");
}

/// A fresh token for `user` of `tenant`, as the central side issues it.
pub(super) async fn issue(app: &Application, tenant: &str, user: &str, purpose: Purpose) -> String {
    app.scope(async || {
        let tenant = pool::tests::tenant(tenant);
        let request = match purpose {
            Purpose::Impersonation => IssueRequest::new(approved(&tenant, user), GUARD),
            Purpose::Handoff => {
                let asked = AuthorizationRequest {
                    on_central_domain: true,
                    actor: "",
                    tenant: &tenant,
                    user_id: user,
                };
                let approval = HandoffAuthorization::signed_in_user(&asked, |_| true).unwrap();
                handoff::request(approval, GUARD)
            }
        };
        let request = request.redirect_to("/dashboard").unwrap();
        let address = format!("https://{}.example.com", tenant.id);
        let sign_ins = laravel::resolve::<SignIns>().await.unwrap();
        let link = sign_ins.issue(request, &tenant, &address).await.unwrap();
        let (page, token) = link.expose().split_once('#').expect("a token behind a #");
        let route = match purpose {
            Purpose::Impersonation => "impersonate",
            Purpose::Handoff => "handoff",
        };
        assert_eq!(page, format!("{address}/tenancy/{route}"));
        token.to_owned()
    })
    .await
}

/// `(ended_by, session_ends_at - consumed_at)` of the only sign-in in the table.
pub(super) async fn record(app: &Application) -> (Option<String>, Option<i64>) {
    app.scope(async || {
        let row = central()
            .query("SELECT ended_by, session_ends_at - consumed_at FROM tenancy_sign_ins")
            .select_one_as::<(Option<String>, Option<i64>)>()
            .await;
        row.unwrap().expect("a sign-in")
    })
    .await
}
