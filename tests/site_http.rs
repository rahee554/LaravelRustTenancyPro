//! SITE-001-F1: end-to-end 404 uniformity. A real `laravel::Application` with `InitializeTenancy`
//! (domain resolver), `TenantConnection` and the site routes. An unknown host, a suspended tenant,
//! a tenant without a site profile, a central host and missing or traversing asset paths must get
//! the IDENTICAL response: status, every header and the body. Requires the `laravel` feature.
#![cfg(feature = "laravel")]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use laravel::Application;
use laravel::testing::{MakesHttpRequests, TestResponse};
use laravel::time::ExactDuration;
use laravel_rust_tenancy_pro::backend::{BackendResult, BoxFuture};
use laravel_rust_tenancy_pro::middleware::{
    InitializeTenancy, NOT_FOUND_BODY, NOT_FOUND_CONTENT_TYPE, NOT_FOUND_HEADERS,
};
use laravel_rust_tenancy_pro::plan::Target;
use laravel_rust_tenancy_pro::queue::TenantLoader;
use laravel_rust_tenancy_pro::scope::TenantScope;
use laravel_rust_tenancy_pro::site::{
    FileSiteSource, MemorySiteSource, SiteProfile, SiteRoutes, SiteSource, site_routes,
};
use laravel_rust_tenancy_pro::storage::StorageSettings;
use laravel_rust_tenancy_pro::{
    BackendError, CentralDomains, ConnectionSettings, DatabaseName, Domain, PoolBudget, PoolLimits,
    ResolverKind, Secret, TenancyBackend, Tenant, TenantConnection, TenantDatabase, TenantId,
    TenantStatus, build,
};

const TENANT_HEADER: &str = "X-Tenant-Id";
const CENTRAL: &str = "admin.example.com";

/// Domain lookups only; the migration methods are never called by request resolution.
struct Domains(HashMap<String, String>);

impl TenancyBackend for Domains {
    fn tenant_for_domain<'a>(
        &'a self,
        domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async move { Ok(self.0.get(domain.as_str()).cloned()) })
    }
    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(self.0.values().cloned().collect()) })
    }
    fn expected_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
    fn recorded_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
    fn pending_seeders<'a>(&'a self, _: &'a Target) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
    fn apply_migrations<'a>(
        &'a self,
        _: &'a Target,
        _: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
}

/// The tenant registry: loads records by id.
struct Registry(HashMap<String, Tenant>);

impl TenantLoader for Registry {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move { Ok(self.0.get(id.as_str()).cloned()) })
    }
}

fn tenant(id: &str, status: TenantStatus) -> Tenant {
    Tenant {
        id: TenantId::new(id).unwrap(),
        status,
        database: TenantDatabase {
            host: "127.0.0.1".into(),
            name: DatabaseName::new(format!("tenant_{id}")).unwrap(),
            username: "app".into(),
            password: Secret::new("site-http-password"),
            engine: None,
        },
    }
}

/// `acme` is active with a profile and a logo file, `plain` is active without a profile, `frozen`
/// is suspended but has a profile (so only its status can refuse it).
fn storage_base() -> PathBuf {
    let base = std::env::temp_dir().join(format!("af-mt-site-http-{}", std::process::id()));
    let logo = base.join("acme/files/brand");
    std::fs::create_dir_all(&logo).unwrap();
    std::fs::write(logo.join("logo.png"), b"\x89PNG-acme").unwrap();
    std::fs::create_dir_all(base.join("plain")).unwrap();
    // `broken` has a profile file that does not parse (a repeated singleton key).
    let site = base.join("broken").join("site");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(
        site.join("profile.txt"),
        "title: A\ntitle: B\nprimary: #fff\nbackground: #fff\n",
    )
    .unwrap();
    base
}

/// `broken` is read through the real `FileSiteSource`; everyone else from memory.
struct SplitSource {
    memory: MemorySiteSource,
    file: FileSiteSource,
}

impl SiteSource for SplitSource {
    fn profile(&self, scope: &TenantScope) -> Option<SiteProfile> {
        if scope.tenant_id().as_str() == "broken" {
            self.file.profile(scope)
        } else {
            self.memory.profile(scope)
        }
    }
}

fn create() -> Application {
    // The central host is mapped to a tenant that has a profile, so request resolution would serve
    // it: only `TenantHostGuard` can refuse it.
    let domains = [
        ("acme.example.com", "acme"),
        ("plain.example.com", "plain"),
        ("frozen.example.com", "frozen"),
        ("broken.example.com", "broken"),
        (CENTRAL, "acme"),
    ];
    let backend = Domains(
        domains
            .iter()
            .map(|(d, id)| ((*d).to_owned(), (*id).to_owned()))
            .collect(),
    );
    let registry = Registry(
        [
            tenant("acme", TenantStatus::Active),
            tenant("plain", TenantStatus::Active),
            tenant("frozen", TenantStatus::Suspended),
            tenant("broken", TenantStatus::Active),
        ]
        .into_iter()
        .map(|t| (t.id.as_str().to_owned(), t))
        .collect(),
    );
    let mut source = MemorySiteSource::new();
    let profile = |title: &str| {
        SiteProfile::new(title, "#ff0000", "#ffffff")
            .unwrap()
            .with_logo("brand/logo.png")
            .unwrap()
    };
    source.insert(TenantId::new("acme").unwrap(), profile("Acme Anvils"));
    source.insert(TenantId::new("frozen").unwrap(), profile("Frozen Foods"));
    let base = storage_base();
    let settings = StorageSettings::Local { base };
    let source = SplitSource {
        memory: source,
        file: FileSiteSource::new(settings.clone()),
    };
    let site = SiteRoutes::new(Arc::new(source), settings);
    let resolver = InitializeTenancy::new(
        build(ResolverKind::Domain, ""),
        Arc::new(backend),
        Arc::new(registry),
        TENANT_HEADER,
    );
    let tenancy = TenantConnection::new(
        PoolBudget::new(PoolLimits::new(2, 20, 10).unwrap()),
        ConnectionSettings {
            acquire_timeout: ExactDuration::default(),
            idle_timeout: ExactDuration::default(),
        },
    );
    let central = CentralDomains::parse([CENTRAL]).unwrap();
    Application::configure()
        .replace_env(laravel::config::Env::default())
        // The framework rejects untrusted hosts with 400.
        .with_middleware(|middleware, _| {
            middleware.trust_hosts(["*.example.com"]);
        })
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                site_routes(route, resolver, &central, &tenancy, site);
            });
        })
        .create()
}

/// Sent on every request. The framework echoes a valid incoming `X-Request-Id` and otherwise
/// generates a random one per request (`laravel-rust-http-0.3.0/src/http/request_id.rs:27-35`), so a
/// fixed id lets the responses be compared byte for byte with no header left out.
const REQUEST_ID: &str = "site-f1-probe";

async fn get(app: &Application, host: &str, path: &str) -> TestResponse {
    app.get(path)
        .header("host", host)
        .header("x-request-id", REQUEST_ID)
        .await
}

/// The full response, for comparison: status, every header (sorted, all values) and the body.
fn snapshot(response: &TestResponse) -> (u16, Vec<(String, String)>, String) {
    let mut headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(name, value)| {
            let value = value.to_str().unwrap_or("<non-ascii>").to_owned();
            (name.as_str().to_owned(), value)
        })
        .collect();
    headers.sort();
    (response.status().as_u16(), headers, response.text())
}

#[laravel::test(app = create)]
async fn every_refusal_is_the_identical_response(app: Application) {
    let cases = [
        ("unknown host", "nobody.example.com", "/"),
        ("suspended tenant", "frozen.example.com", "/"),
        ("tenant without a profile", "plain.example.com", "/"),
        (
            "tenant with a malformed profile file",
            "broken.example.com",
            "/",
        ),
        ("central host", CENTRAL, "/"),
        (
            "unknown host asset",
            "nobody.example.com",
            "/site/assets/brand/logo.png",
        ),
        (
            "suspended tenant asset",
            "frozen.example.com",
            "/site/assets/brand/logo.png",
        ),
        (
            "missing asset",
            "acme.example.com",
            "/site/assets/brand/none.png",
        ),
        (
            "traversal",
            "acme.example.com",
            "/site/assets/..%2F..%2Fplain/x.png",
        ),
        (
            "disallowed type",
            "acme.example.com",
            "/site/assets/brand/logo.exe",
        ),
    ];
    let reference = snapshot(&get(&app, cases[0].1, cases[0].2).await);
    for (label, host, path) in cases {
        let response = get(&app, host, path).await;
        assert_eq!(snapshot(&response), reference, "{label} differs");
    }

    // The reference is the canonical not-found response plus the tenant `Vary`.
    let (status, headers, body) = reference;
    assert_eq!(status, 404);
    assert_eq!(body.as_bytes(), NOT_FOUND_BODY);
    let header = |name: &str| {
        headers
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(header("content-type"), [NOT_FOUND_CONTENT_TYPE]);
    for (name, value) in NOT_FOUND_HEADERS {
        assert_eq!(header(&name.to_ascii_lowercase()), [value], "{name}");
    }
    assert_eq!(
        header("vary"),
        [format!("Host, X-Forwarded-Host, {TENANT_HEADER}").as_str()]
    );
    assert_eq!(header("x-request-id"), [REQUEST_ID]);
}

#[laravel::test(app = create)]
async fn a_served_tenant_still_gets_its_own_page_and_asset(app: Application) {
    let page = get(&app, "acme.example.com", "/").await;
    page.assert_status(200);
    page.assert_see("Acme Anvils");
    page.assert_dont_see("Frozen Foods");
    page.assert_header("vary", &format!("Host, X-Forwarded-Host, {TENANT_HEADER}"));
    page.assert_header("cache-control", "private, no-cache");

    let logo = get(&app, "acme.example.com", "/site/assets/brand/logo.png").await;
    logo.assert_status(200);
    logo.assert_header("content-type", "image/png");
    assert_eq!(logo.text(), "\u{FFFD}PNG-acme");
}
