//! The request path (`resolve_request`, feature `laravel`). A request resolves to its own tenant
//! through the domain, path or header strategy. A foreign record, a lookup failure or an unknown
//! host never resolves to another tenant, and never falls back to the central database.

use std::net::IpAddr;

use laravel_rust_tenancy_pro::backend::{BackendError, BackendResult, BoxFuture, TenancyBackend};
use laravel_rust_tenancy_pro::domain::Domain;
use laravel_rust_tenancy_pro::middleware::{ResolveRequestError, TenantContext, resolve_request};
use laravel_rust_tenancy_pro::plan::Target;
use laravel_rust_tenancy_pro::queue::TenantLoader;
use laravel_rust_tenancy_pro::resolver::{
    RequestParts, ResolverKind, TenantResolver, build, build_trusted,
};
use laravel_rust_tenancy_pro::{Tenant, TenantId, TenantStatus};

use super::support::{ACME, DB_PASSWORD_GLOBEX, GLOBEX, block_on, tenant};

/// The central domain table: host to owning tenant id.
struct Registry {
    domains: Vec<(&'static str, &'static str)>,
}

fn registry() -> Registry {
    Registry {
        domains: vec![
            ("acme.example.com", ACME),
            ("globex.example.com", GLOBEX),
            // Mapped to a tenant that has no record in the loader.
            ("ghost.example.com", "ghost"),
        ],
    }
}

impl TenancyBackend for Registry {
    fn tenant_for_domain<'a>(
        &'a self,
        domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async move {
            Ok(self
                .domains
                .iter()
                .find(|(host, _)| *host == domain.as_str())
                .map(|(_, id)| (*id).to_owned()))
        })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn expected_migrations<'a>(
        &'a self,
        _target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn recorded_migrations<'a>(
        &'a self,
        _target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn pending_seeders<'a>(
        &'a self,
        _target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn apply_migrations<'a>(
        &'a self,
        _target: &'a Target,
        _pending: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { Err(BackendError::new("read-only test registry")) })
    }
}

/// How the loader behaves for this test.
enum Mode {
    /// Returns the record for the id asked, or none.
    Honest,
    /// Returns this record whatever id was asked: a loader that lies.
    Lying(Tenant),
    /// The lookup fails.
    Failing,
}

struct Loader {
    records: Vec<Tenant>,
    mode: Mode,
}

impl TenantLoader for Loader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move {
            match &self.mode {
                Mode::Honest => Ok(self.records.iter().find(|t| &t.id == id).cloned()),
                Mode::Lying(other) => Ok(Some(other.clone())),
                Mode::Failing => Err(BackendError::new("central registry unreachable")),
            }
        })
    }
}

fn honest() -> Loader {
    Loader {
        records: vec![
            tenant(ACME, TenantStatus::Active),
            tenant(GLOBEX, TenantStatus::Active),
        ],
        mode: Mode::Honest,
    }
}

fn host(h: &str) -> RequestParts {
    RequestParts {
        host: Some(h.to_owned()),
        path: "/".into(),
        headers: Vec::new(),
        peer: None,
        query: None,
    }
}

fn path(p: &str) -> RequestParts {
    RequestParts {
        host: None,
        path: p.to_owned(),
        headers: Vec::new(),
        peer: None,
        query: None,
    }
}

fn resolve(
    resolver: &dyn TenantResolver,
    loader: &Loader,
    parts: &RequestParts,
) -> Result<TenantContext, ResolveRequestError> {
    block_on(resolve_request(resolver, &registry(), loader, parts))
}

#[test]
fn domain_request_resolves_to_its_own_tenant_only() {
    let resolver = build(ResolverKind::Domain, "x-tenant");
    let loader = honest();
    let acme = resolve(resolver.as_ref(), &loader, &host("acme.example.com")).expect("positive");
    assert_eq!(acme.tenant().id.as_str(), ACME);
    assert!(
        !format!("{acme:?}").contains(DB_PASSWORD_GLOBEX),
        "leak: globex password in acme"
    );

    let globex = resolve(
        resolver.as_ref(),
        &loader,
        &host("GLOBEX.example.com.:8443"),
    )
    .unwrap();
    assert_eq!(
        globex.tenant().id.as_str(),
        GLOBEX,
        "positive: spelling variant"
    );
}

#[test]
fn unknown_forged_and_unmapped_hosts_are_refused_not_served() {
    let d = build(ResolverKind::Domain, "x-tenant");
    assert_eq!(
        resolve(d.as_ref(), &honest(), &host("acme.example.com"))
            .unwrap()
            .tenant()
            .id
            .as_str(),
        ACME,
        "positive control"
    );
    let resolver = build(ResolverKind::Domain, "x-tenant");
    let loader = honest();
    assert_eq!(
        resolve(resolver.as_ref(), &loader, &host("evil.example")).unwrap_err(),
        ResolveRequestError::Unknown,
        "an unowned host is unknown"
    );
    assert_eq!(
        resolve(
            resolver.as_ref(),
            &loader,
            &host("acme.example.com@globex.example.com")
        )
        .unwrap_err(),
        ResolveRequestError::Refused,
        "a userinfo-forged host is refused"
    );
    // The registry maps this host to `ghost`, which the loader does not hold. No fallback.
    assert_eq!(
        resolve(resolver.as_ref(), &loader, &host("ghost.example.com")).unwrap_err(),
        ResolveRequestError::Unknown,
        "leak: an unloadable tenant fell back to another"
    );
}

#[test]
fn loader_returning_a_foreign_record_is_refused() {
    let d = build(ResolverKind::Domain, "x-tenant");
    assert!(
        resolve(d.as_ref(), &honest(), &host("acme.example.com")).is_ok(),
        "positive control"
    );
    let resolver = build(ResolverKind::Domain, "x-tenant");
    let lying = Loader {
        records: Vec::new(),
        mode: Mode::Lying(tenant(GLOBEX, TenantStatus::Active)),
    };
    assert_eq!(
        resolve(resolver.as_ref(), &lying, &host("acme.example.com")).unwrap_err(),
        ResolveRequestError::Unknown,
        "bypass: acme's request was served globex's record"
    );
    let path_resolver = build(ResolverKind::Path, "x-tenant");
    assert_eq!(
        resolve(path_resolver.as_ref(), &lying, &path("/acme/orders")).unwrap_err(),
        ResolveRequestError::Unknown,
        "bypass: acme's path was served globex's record"
    );
}

#[test]
fn failed_lookup_is_refused_and_never_the_central_database() {
    let d = build(ResolverKind::Domain, "x-tenant");
    assert!(
        resolve(d.as_ref(), &honest(), &host("acme.example.com")).is_ok(),
        "positive control"
    );
    let resolver = build(ResolverKind::Domain, "x-tenant");
    let failing = Loader {
        records: Vec::new(),
        mode: Mode::Failing,
    };
    assert_eq!(
        resolve(resolver.as_ref(), &failing, &host("acme.example.com")).unwrap_err(),
        ResolveRequestError::Lookup,
        "a failed lookup must not become a context"
    );
}

#[test]
fn path_request_resolves_to_the_named_tenant_only() {
    let resolver = build(ResolverKind::Path, "x-tenant");
    let loader = honest();
    let acme = resolve(resolver.as_ref(), &loader, &path("/acme/orders")).expect("positive");
    assert_eq!(acme.tenant().id.as_str(), ACME);
    assert_eq!(
        resolve(resolver.as_ref(), &loader, &path("/nobody/orders")).unwrap_err(),
        ResolveRequestError::Unknown
    );
    for bad in ["/", "/%2e%2e/globex", "/Acme/orders"] {
        assert_eq!(
            resolve(resolver.as_ref(), &loader, &path(bad)).unwrap_err(),
            ResolveRequestError::Refused,
            "path {bad}"
        );
    }
}

#[test]
fn forged_header_is_refused_and_a_trusted_proxy_header_resolves() {
    let resolver = build_trusted(
        ResolverKind::Header,
        "x-tenant",
        &["10.0.0.1".parse::<IpAddr>().unwrap()],
    );
    let loader = honest();
    let with = |peer: &str| RequestParts {
        host: None,
        path: "/".into(),
        headers: vec![("X-Tenant".to_owned(), GLOBEX.to_owned())],
        peer: Some(peer.parse().unwrap()),
        query: None,
    };
    assert_eq!(
        resolve(resolver.as_ref(), &loader, &with("203.0.113.9")).unwrap_err(),
        ResolveRequestError::Refused,
        "leak: a client-sent header chose globex"
    );
    let proxied = resolve(resolver.as_ref(), &loader, &with("10.0.0.1")).expect("positive");
    assert_eq!(
        proxied.tenant().id.as_str(),
        GLOBEX,
        "positive: trusted proxy names globex"
    );
}
