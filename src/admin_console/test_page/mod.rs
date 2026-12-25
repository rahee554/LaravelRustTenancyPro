//! The test page inside the console (ADR-0011, feature `central-console`): its part of the route
//! table, its documents, and the audit row before anything it starts.
//!
//! A request gets here only after every check of the console, with the role of an owner. What the
//! tests do is in `crate::central_console`; this module is the only one that asks it.

mod demo_link;
mod frame;
mod routes;

use laravel::db::Connection;
use laravel::http::{Request, Response, StatusCode};

use super::audit_log;
use super::audited::{self, Act};
use super::front::Arrival;
use super::layout::Viewer;
use super::respond;
use super::role::AdminRole;
use super::store::sessions::Session;
use crate::central_console::{self, Call, Change, Read};

pub(crate) use demo_link::register as register_demo_link;
pub(super) use routes::ROUTES;

/// The answer to a test page request that the console admitted.
pub(super) async fn answer(
    arrival: &Arrival,
    conn: &Connection,
    session: &Session,
    role: AdminRole,
    call: Call,
    request: &Request,
) -> laravel::Result<Response> {
    let https = arrival.https;
    let response = match call {
        Call::TenantPage => return Ok(document(arrival, session, role, true)),
        Call::Asset => {
            let name = arrival.param.as_deref().unwrap_or_default();
            // The route matched, so there is such a file.
            let (body, kind) = central_console::asset(name).unwrap_or(("", "text/plain"));
            return Ok(respond::with_body(
                StatusCode::OK,
                kind,
                body.to_owned(),
                https,
            ));
        }
        Call::Read(what) => read(what, session, request).await,
        Call::Change(what) => change(arrival, conn, session, what, request).await?,
    };
    Ok(respond::secured(response, https))
}

/// The page with every test, or with `tenant` the page of one.
pub(super) fn document(
    arrival: &Arrival,
    session: &Session,
    role: AdminRole,
    tenant: bool,
) -> Response {
    let viewer = Viewer {
        host: &arrival.host,
        operator: &session.operator,
        role,
        csrf: session.csrf.expose(),
    };
    let page = frame::document(&viewer, tenant);
    respond::html(StatusCode::OK, page, arrival.https)
}

async fn read(what: Read, session: &Session, request: &Request) -> Response {
    central_console::read(what, request, &session.operator)
        .await
        .unwrap_or_else(|error| {
            audit_log::log_failure("test page", &error);
            central_console::failed()
        })
}

/// Writes `started`, does it, writes how that went. For a run `done` means that it was started:
/// its result is on the page. A start that finds no free place starts nothing, so it leaves no row.
async fn change(
    arrival: &Arrival,
    conn: &Connection,
    session: &Session,
    what: Change,
    request: &Request,
) -> laravel::Result<Response> {
    if let Some(busy) = central_console::refused_as_busy(what).await? {
        return Ok(busy);
    }
    let subject = ["tenant", "scope"]
        .into_iter()
        .find_map(|name| central_console::parameter(request, name))
        .unwrap_or_default();
    let target = format!("{} {subject}", what.name());
    let act = Act {
        actor: &session.operator,
        action: what.action(),
        target: target.trim_end(),
        detail: &arrival.query,
    };
    let mut refused = None;
    let work = async {
        match central_console::change(what, request, &session.operator).await {
            Ok(response) if response.status().is_success() => Ok(response),
            Ok(response) => {
                let status = response.status().as_u16();
                refused = Some(response);
                Err(format!("refused with HTTP {status}"))
            }
            Err(error) => {
                audit_log::log_failure("test page", &error);
                Err("it could not be started".to_owned())
            }
        }
    };
    let done = audited::run(conn, arrival, act, work).await?;
    Ok(match done {
        Ok(response) => response,
        Err(_) => refused.unwrap_or_else(central_console::failed),
    })
}

/// Every method and address of the test page, its own first, for the tests that walk them.
#[cfg(test)]
pub(crate) fn addresses() -> Vec<(laravel::http::Method, String)> {
    let own = std::iter::once((laravel::http::Method::GET, "/tests".to_owned()));
    let others = ROUTES.iter().map(|entry| {
        let path = entry.pattern.replace("{file}", "core.js");
        (entry.method.clone(), path)
    });
    own.chain(others)
        .map(|(method, path)| (method, format!("{}{path}", super::routes::PREFIX)))
        .collect()
}
