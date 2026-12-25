//! Whether the application answers a path itself. The package's homepage only fills a gap: a route,
//! a fallback or a `public/index.html` of the application always wins.
//!
//! Framework facts (laravel-rust 0.5.0): `RouteTable` lists every route and fallback with its URI
//! and domain (`laravel-rust-http-0.5.0/src/routing/table.rs:183-199`); it is a framework part of
//! the request's context (`src/routing/url.rs:60`); a fallback's URI ends in `{fallback}`
//! (`src/routing/router.rs`, `Router::fallback`). Providers cannot register routes.

use laravel::context::Context;
use laravel::routing::RouteTable;
use laravel_core::context::Internals as _;

use super::ASSET_PREFIX;

/// Whether the application claims `path` on `host`. Unknown counts as claimed.
pub(crate) fn app_claims(path: &str, host: &str) -> bool {
    let Some(context) = Context::current() else {
        return true;
    };
    let Some(table) = context.try_part::<RouteTable>() else {
        return true;
    };
    let routed = table
        .iter()
        .any(|route| on_host(route.domain.as_deref(), host) && could_answer(&route.uri, path));
    routed || path == "/" && laravel::config().app.public_path("index.html").is_file()
}

/// Whether the application has a route that could answer `path` on `host`. Unlike in
/// [`app_claims`] its fallback, which answers whatever no route does, does not count.
pub(crate) fn app_has_route(path: &str, host: &str) -> bool {
    let Some(context) = Context::current() else {
        return true;
    };
    let Some(table) = context.try_part::<RouteTable>() else {
        return true;
    };
    table.iter().any(|route| {
        !route.uri.ends_with("{fallback}")
            && on_host(route.domain.as_deref(), host)
            && could_answer(&route.uri, path)
    })
}

/// Whether the application ships a public file at the address of this decoded asset path.
pub(super) fn public_file(asset: &str) -> bool {
    let file = format!("{}{asset}", ASSET_PREFIX.trim_start_matches('/'));
    laravel::config().app.public_path(&file).is_file()
}

/// A domain with a parameter may be any host.
fn on_host(domain: Option<&str>, host: &str) -> bool {
    domain.is_none_or(|domain| domain.contains('{') || domain.eq_ignore_ascii_case(host))
}

/// Whether a route's URI could match `path`. Errs towards yes.
fn could_answer(uri: &str, path: &str) -> bool {
    let pattern: Vec<&str> = uri.split('/').filter(|part| !part.is_empty()).collect();
    let path: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    fits(&pattern, &path)
}

fn fits(pattern: &[&str], path: &[&str]) -> bool {
    let Some((first, rest)) = pattern.split_first() else {
        return path.is_empty();
    };
    let Some(open) = first.find('{') else {
        return path.first() == Some(first) && fits(rest, &path[1..]);
    };
    let (text, holder) = first.split_at(open);
    let here = path.first().is_some_and(|part| part.starts_with(text));
    if holder.starts_with("{*") || holder == "{fallback}" {
        return text.is_empty() || here;
    }
    if holder.ends_with("?}") && fits(rest, path) {
        return true;
    }
    here && fits(rest, &path[1..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_that_could_answer_the_root_or_an_asset_count() {
        for uri in ["/", "/{page?}", "/{*path}", "/{fallback}"] {
            assert!(could_answer(uri, "/"), "{uri}");
        }
        for uri in ["/up", "/{page}", "/admin/{fallback}", "/storage/{*path}"] {
            assert!(!could_answer(uri, "/"), "{uri}");
        }
        let asset = "/site/assets/brand/logo.png";
        for uri in ["/site/assets/{*path}", "/site/{*rest}", "/{fallback}"] {
            assert!(could_answer(uri, asset), "{uri}");
        }
        assert!(!could_answer("/", asset));
        assert!(!could_answer("/site/{name}", asset));
    }

    #[test]
    fn a_route_of_another_literal_domain_claims_nothing() {
        assert!(on_host(None, "a.test"));
        assert!(on_host(Some("A.test"), "a.test"));
        assert!(on_host(Some("{tenant}.test"), "a.test"));
        assert!(!on_host(Some("admin.test"), "a.test"));
    }
}
