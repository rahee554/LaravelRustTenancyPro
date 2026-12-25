//! The probes inside a tenant's scope. Each runs one feature of the crate as a request of that
//! tenant and answers `{tenant, engine, connection, checks}`. The console calls them over HTTP with
//! the tenant's own `Host`, so the resolver, the registry, the pool lease and the scoped connection
//! are part of every measured request.
//!
//! Probes that need a table say `skipped` with the reason when the application did not allow the
//! console to create one (see `fixtures`).

mod cache;
mod database;
mod homepage;
mod identity;
mod impersonate;
mod isolation;
mod kept;
mod mail;
mod peer;
mod queue;
mod render;
pub(super) mod rows;
mod seed;
mod session;
mod settings;
mod signed;
mod storage;
mod stress;

use laravel::db;
use laravel::http::{Json, Request};
use laravel::routing::Router;
use serde_json::{Value, json};

use super::access::ProbeAccess;
use super::directory::ConsoleEngine;
use super::guard::ProbeGuard;
use super::state::{scoped_connection_name, state, tenant_of};
use super::stats::Checks;
use crate::middleware::TenantContext;
use crate::scope::TenantScope;

pub(super) use database::{
    expected_database as expected_database_name, open_database as open_database_name,
};
pub(super) use homepage::title_of;
pub(super) use impersonate::GUARD as TOKEN_GUARD;
pub(super) use impersonate::TOKEN_HEADER;

/// The probes in the `api` group.
pub(super) fn api_routes(route: &mut Router, access: &ProbeAccess) {
    let guard = ProbeGuard::new(access.pass().clone());
    // The group adds its own prefix, so this is the address without it.
    route.prefix(&access.web).middleware(guard).group(|route| {
        route.get("/identity", identity::show);
        route.post("/isolation", isolation::show);
        route.post("/stress", stress::show);
        route.post("/cache", cache::show);
        route.post("/cache-load", cache::load);
        route.post("/storage", storage::show);
        route.post("/mail", mail::show);
        route.post("/queue", queue::show);
        route.post("/seed", seed::show);
        route.post("/settings", settings::show);
        route.post("/signed", signed::show);
        route.post("/impersonate", impersonate::show);
        route.get("/homepage", homepage::show);
        route.get("/ssr", render::ssr);
        route.get("/csr", render::csr);
        route.post("/peer-access", peer::show);
        route.post("/database", database::show);
        route.post("/rows-fill", rows::fill);
        route.post("/rows-work", rows::work);
        route.post("/rows-drop", rows::drop);
        route.post("/kept", kept::put_value);
        route.get("/kept", kept::show);
        route.get("/size", kept::size);
    });
}

/// The session probe and the signed link's target, in the `web` group.
pub(super) fn web_routes(route: &mut Router, access: &ProbeAccess) {
    let guard = ProbeGuard::new(access.pass().clone());
    route.prefix(&access.web).middleware(guard).group(|route| {
        // A read that changes the session, as any page view does. It stays `GET`: a `POST` in the
        // `web` group needs a CSRF token, which is not what this probe is about.
        route.get("/session", session::show);
        route.get("/signed-target", signed::target);
    });
}

/// The request's tenant, its id, its scope and its engine.
pub(super) struct Probe<'a> {
    pub context: &'a TenantContext,
    pub id: String,
    pub scope: TenantScope,
    pub engine: Option<ConsoleEngine>,
}

impl<'a> Probe<'a> {
    pub(super) fn of(request: &'a Request) -> laravel::Result<Self> {
        let context = tenant_of(request)?;
        let scope = TenantScope::of(context).map_err(|e| laravel::Error::msg(e.to_string()))?;
        let engine = db::default_connection()
            .ok()
            .map(|c| ConsoleEngine::of(c.driver()));
        Ok(Self {
            context,
            id: context.tenant().id.as_str().to_owned(),
            scope,
            engine,
        })
    }

    /// Like [`of`](Self::of), with the probe tables in place. The inner `Err` is the answer to
    /// give when they are not.
    pub(super) async fn with_tables(
        request: &'a Request,
    ) -> laravel::Result<Result<Self, Json<Value>>> {
        let probe = Self::of(request)?;
        let prepared = state().await?.prepare(&probe.context.tenant().id).await;
        Ok(match prepared {
            Ok(()) => Ok(probe),
            Err(reason) => Err(probe.skipped(&reason)),
        })
    }

    /// The answer of a probe that did not run.
    pub(super) fn skipped(&self, reason: &str) -> Json<Value> {
        Json(json!({ "tenant": self.id, "engine": self.engine, "skipped": reason }))
    }

    pub(super) fn answer(&self, checks: Checks, extra: Value) -> Json<Value> {
        Json(json!({
            "tenant": self.id,
            "engine": self.engine,
            "connection": scoped_connection_name(),
            "pass": checks.all_pass(),
            "checks": checks.0,
            "extra": extra,
        }))
    }
}
