//! What the Admin Console may ask of the test page (ADR-0011, "Part of the Admin Console").
//!
//! The page has no route of its own. The console's route table names one [`Call`] per address,
//! and [`answer`] runs only after the console's gate let the request through. Reads and changes
//! are different types, so an entry for `GET` cannot name something that starts a run.

use laravel::http::{IntoResponse, Json, Request, Response};
use serde_json::{Value, json};

use super::central::{self, engines, flow, heavy, jobs, live, render, rows, run, stores, tenants};
use super::central::{identity, workers};
use super::state::{query, state};
use super::{assets, guard, operations};

/// One thing the console asks for, next to the page itself (`admin_console::pages::tests`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Call {
    /// The document of one tenant.
    TenantPage,
    /// A stylesheet or script of either document.
    Asset,
    Read(Read),
    Change(Change),
}

/// A `GET`. None of these starts, writes or stops anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Read {
    Ping,
    Tenants,
    Live,
    Flow,
    FailClosed,
    Job,
    Operations,
    OneTenant,
    Identity,
}

/// A `POST`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Run,
    Heavy,
    Rows,
    Stores,
    Engines,
    Workers,
    Operate,
    Render,
    Stop,
    Reset,
}

impl Call {
    /// Whether the open page asks for this by itself, again and again. Such a request must not keep
    /// a session alive.
    pub(crate) const fn is_background(self) -> bool {
        matches!(self, Self::Asset | Self::Read(_))
    }
}

impl Change {
    /// The last part of the address, and the audit row's target.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Heavy => "heavy",
            Self::Rows => "rows",
            Self::Stores => "stores",
            Self::Engines => "engines",
            Self::Workers => "workers",
            Self::Operate => "operate",
            Self::Render => "render",
            Self::Stop => "stop",
            Self::Reset => "reset",
        }
    }

    /// Whether this starts a background run, which needs a free place.
    const fn starts_a_run(self) -> bool {
        !matches!(self, Self::Render | Self::Stop | Self::Reset)
    }

    /// The audit row's action.
    pub(crate) const fn action(self) -> &'static str {
        match self {
            Self::Render => "tests.render",
            Self::Stop => "tests.stop",
            Self::Reset => "tests.reset",
            _ => "tests.start",
        }
    }
}

/// Whether the caller is a program or page on this machine, sent by no other site and through no
/// proxy. The page's own rule (ADR-0011 decision 4), on top of everything the console asks.
pub(crate) fn is_local(request: &Request) -> bool {
    guard::is_local(request)
}

/// Whether the test page has a file of this name.
pub(crate) fn is_asset(name: &str) -> bool {
    assets::find(name).is_some()
}

/// The file of this name with its content type.
pub(crate) fn asset(name: &str) -> Option<(&'static str, &'static str)> {
    assets::find(name)
}

/// The markup inside the `body` of the page with every test.
pub(crate) const PAGE: &str = include_str!("../../resources/central-console/index.html");
/// The markup inside the `body` of the page of one tenant.
pub(crate) const TENANT_PAGE: &str = include_str!("../../resources/tenant-console/index.html");
/// The scripts of [`PAGE`], in order.
pub(crate) const PAGE_SCRIPTS: &[&str] = &[
    "core.js",
    "tests.js",
    "board.js",
    "inspector.js",
    "charts.js",
    "flow.js",
    "load.js",
    "rows.js",
    "matrix.js",
    "compare.js",
    "operations.js",
    "boot.js",
];
/// The scripts of [`TENANT_PAGE`], in order.
pub(crate) const TENANT_PAGE_SCRIPTS: &[&str] = &["core.js", "tenant.js"];

/// The first value of `name` in the query string, for the audit row.
pub(crate) fn parameter<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    query(request, name)
}

/// The answer to a read by `owner`, the signed-in operator.
pub(crate) async fn read(what: Read, request: &Request, owner: &str) -> laravel::Result<Response> {
    Ok(match what {
        Read::Ping => central::ping().await.into_response(),
        Read::Tenants => tenants::show().await?.into_response(),
        Read::Live => live::show().await?.into_response(),
        Read::Flow => flow::show(request).await?.into_response(),
        Read::FailClosed => central::fail_closed().await.into_response(),
        Read::Job => jobs::show(request, owner).await?.into_response(),
        Read::Operations => operations::list(request).await?.into_response(),
        Read::OneTenant => operations::tenant(request).await?,
        Read::Identity => identity::show(request).await?,
    })
}

/// `429` when every place is taken, so a page that tries again leaves no audit row each time.
/// Two starts at once may both pass; [`jobs::spawn`] then refuses one.
pub(crate) async fn refused_as_busy(what: Change) -> laravel::Result<Option<Response>> {
    if !what.starts_a_run() {
        return Ok(None);
    }
    Ok(state().await?.jobs.busy())
}

/// Does what a `POST` of `owner` asks for. The console has checked the caller and written its audit
/// row.
pub(crate) async fn change(
    what: Change,
    request: &Request,
    owner: &str,
) -> laravel::Result<Response> {
    match what {
        Change::Run => run::start(request, owner).await,
        Change::Heavy => heavy::start(request, owner).await,
        Change::Rows => rows::start(request, owner).await,
        Change::Stores => stores::start(request, owner).await,
        Change::Engines => engines::start(request, owner).await,
        Change::Workers => workers::start(request, owner).await,
        Change::Operate => operations::start(request, owner).await,
        Change::Render => Ok(render::proxy(request).await?.into_response()),
        Change::Stop => Ok(jobs::stop(request, owner).await?.into_response()),
        Change::Reset => Ok(live::reset().await?.into_response()),
    }
}

/// A refusal in words. It never repeats what the request said.
pub(super) fn not_found(words: &'static str) -> Response {
    Json(json!({ "message": words }))
        .into_response()
        .with_status(404)
}

/// The answer when a handler failed. The reason is in the server's log only.
pub(crate) fn failed() -> Response {
    let body: Value = json!({ "message": "the server could not do this; its log says why" });
    Json(body).into_response().with_status(500)
}
