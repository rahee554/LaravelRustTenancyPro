//! Every way to name a tenant (domain, path, header, query, origin), in process against the
//! application's own registry: from a trusted proxy, from an untrusted caller (refused), with two
//! headers (refused) and with an unknown host. Then one live request with a forged header.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Instant;

use super::ops::{Ctx, Outcome};
use crate::backend::TenancyBackend;
use crate::central_console::stats::Checks;
use crate::middleware::{ResolveRequestError, resolve_request};
use crate::queue::TenantLoader;
use crate::resolver::{ORIGIN_HEADER, RequestParts, ResolverKind, build_trusted};

const HEADER: &str = "X-Tenant";
const PROXY: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
const STRANGER: IpAddr = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9));

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Expect {
    Own,
    Refused,
    Unknown,
}

fn parts(
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    query: &str,
    peer: IpAddr,
) -> RequestParts {
    let owned = |(k, v): &(&str, &str)| ((*k).to_owned(), (*v).to_owned());
    RequestParts {
        host: Some(host.to_owned()),
        path: path.to_owned(),
        headers: headers.iter().map(owned).collect(),
        peer: Some(peer),
        query: (!query.is_empty()).then(|| query.to_owned()),
    }
}

type Case = (&'static str, ResolverKind, RequestParts, Expect);

fn cases(ctx: &Ctx) -> Vec<Case> {
    use Expect::{Own, Refused, Unknown};
    use ResolverKind::{Domain, Header, Origin, Path, Query};
    let (id, host) = (ctx.tenant.id.as_str(), ctx.tenant.host.as_str());
    let origin = format!("http://{host}");
    let (origin, query) = ([(ORIGIN_HEADER, origin.as_str())], format!("tenant={id}"));
    let (one, two) = ([(HEADER, id)], [(HEADER, id), (HEADER, "another")]);
    let central = "central.invalid";
    vec![
        ("domain", Domain, parts(host, "/", &[], "", STRANGER), Own),
        (
            "unknown_domain",
            Domain,
            parts("nobody.invalid", "/", &[], "", STRANGER),
            Unknown,
        ),
        (
            "address_as_domain_refused",
            Domain,
            parts("127.0.0.1", "/", &[], "", STRANGER),
            Refused,
        ),
        (
            "path",
            Path,
            parts(central, &format!("/{id}/orders"), &[], "", STRANGER),
            Own,
        ),
        (
            "header_from_proxy",
            Header,
            parts(central, "/", &one, "", PROXY),
            Own,
        ),
        (
            "header_from_stranger_refused",
            Header,
            parts(central, "/", &one, "", STRANGER),
            Refused,
        ),
        (
            "two_headers_refused",
            Header,
            parts(central, "/", &two, "", PROXY),
            Refused,
        ),
        (
            "query_from_proxy",
            Query,
            parts(central, "/", &[], &query, PROXY),
            Own,
        ),
        (
            "query_from_stranger_refused",
            Query,
            parts(central, "/", &[], &query, STRANGER),
            Refused,
        ),
        (
            "origin_from_proxy",
            Origin,
            parts(central, "/", &origin, "", PROXY),
            Own,
        ),
        (
            "origin_from_stranger_refused",
            Origin,
            parts(central, "/", &origin, "", STRANGER),
            Refused,
        ),
    ]
}

pub(super) async fn op(ctx: &Ctx) -> Outcome {
    let (Ok(backend), Ok(loader)) = (
        laravel::resolve::<dyn TenancyBackend>().await,
        laravel::resolve::<dyn TenantLoader>().await,
    ) else {
        return Outcome::skipped("the application registered no tenancy backend or tenant loader");
    };
    let mut checks = Checks::default();
    let started = Instant::now();
    for (name, kind, request, expect) in cases(ctx) {
        let resolver = build_trusted(kind, HEADER, &[PROXY]);
        let began = Instant::now();
        let outcome = resolve_request(resolver.as_ref(), &*backend, &*loader, &request).await;
        let us = began.elapsed().as_micros();
        let got = match &outcome {
            Ok(context) if context.tenant().id.as_str() == ctx.tenant.id => Ok(Expect::Own),
            Ok(_) => Err("ANOTHER TENANT".to_owned()),
            Err(ResolveRequestError::Refused) => Ok(Expect::Refused),
            Err(ResolveRequestError::Unknown) => Ok(Expect::Unknown),
            Err(other) => Err(format!("{other:?}")),
        };
        checks.add(
            name,
            got == Ok(expect),
            format!("{got:?} in {us} us, expected {expect:?}"),
        );
    }
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let path = ctx.probe("identity");
    let forged = [("x-tenant", ctx.peer.id.as_str())];
    let live = ctx.target.get(&ctx.tenant.host, &path, &forged).await;
    checks.add(
        "live_request_ignores_forged_header",
        live.status == 200 && live.text_of("tenant") == ctx.tenant.id,
        format!(
            "X-Tenant: {} answered for {}",
            ctx.peer.id,
            live.text_of("tenant")
        ),
    );
    Outcome::of(ms + live.ms, checks)
}
