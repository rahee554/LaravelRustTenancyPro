//! Back up, migrate and check as jobs, and cancel.

use laravel::http::{Request, Response, StatusCode};

use crate::admin_console::audited::{self, Act};
use crate::admin_console::auth::csrf;
use crate::admin_console::jobs::{self, JobKind, NewRun, Options, Started};
use crate::admin_console::registry;
use crate::admin_console::store::jobs as store;
use crate::ops::backup::BackupScope;

use super::Post;

/// Most tenants "Check all" takes in one job.
const CHECK_ALL_PAGES: u64 = 20;

#[laravel::input]
struct JobForm {
    request: Option<String>,
    backup: Option<String>,
    tenant: Option<String>,
    /// `list` on a form of the tenants list.
    from: Option<String>,
    scope: Option<String>,
}

async fn form(request: &mut Request) -> Option<(JobForm, String)> {
    let mut form = csrf::form::<JobForm>(request).await?;
    let key = form.request.take().filter(|k| jobs::is_request_key(k))?;
    Some((form, key))
}

pub(super) async fn backup(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let Some((form, key)) = form(request).await else {
        return Ok(incomplete(post));
    };
    // Nothing said is the database, as in `tenant:backup`.
    let scope = match form.scope.as_deref() {
        None => Some(BackupScope::default()),
        Some(text) => BackupScope::parse(text),
    };
    let Some(scope) = scope else {
        return Ok(incomplete(post));
    };
    // The page of all backups has a field for the tenant; a tenant's own page names it in the path.
    let id = match post.arrival.param.as_deref() {
        Some(id) => id,
        None => form.tenant.as_deref().unwrap_or_default().trim(),
    };
    let options = Options::default().with("scope", scope.name());
    let Some(tenant) = registry::find(post.conn, id).await? else {
        return Ok(unknown(post));
    };
    let targets = std::slice::from_ref(&tenant.id);
    let started = run(post, JobKind::Backup, targets, options, &key).await?;
    Ok(match started {
        Started::New(job) | Started::Same(job) => {
            let page = format!("/jobs/{job}");
            post.done(form.from.as_deref(), &tenant.id, "backup", &page)
        }
        busy => shown(post, &busy),
    })
}

pub(super) async fn migrate(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let Some((form, key)) = form(request).await else {
        return Ok(incomplete(post));
    };
    let backup = if form.backup.as_deref() == Some("1") {
        "1"
    } else {
        "0"
    };
    let options = Options::default().with("backup", backup);
    one(post, JobKind::Migrate, post.id(), options, &key).await
}

/// Checks the tenant the form names, or every tenant.
pub(super) async fn inspect(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let Some((form, key)) = form(request).await else {
        return Ok(incomplete(post));
    };
    if let Some(id) = form.tenant {
        return one(post, JobKind::Inspect, &id, Options::default(), &key).await;
    }
    let mut targets = Vec::new();
    for page in 1..=CHECK_ALL_PAGES {
        let (rows, total) = registry::page(post.conn, None, page).await?;
        targets.extend(rows.into_iter().map(|tenant| tenant.id));
        if targets.len() as u64 >= total {
            break;
        }
    }
    if targets.is_empty() {
        return Ok(post.refuse(StatusCode::UNPROCESSABLE_ENTITY, "There are no tenants."));
    }
    start(post, JobKind::Inspect, &targets, Options::default(), &key).await
}

async fn one(
    post: &Post<'_>,
    kind: JobKind,
    id: &str,
    options: Options,
    key: &str,
) -> laravel::Result<Response> {
    let Some(tenant) = registry::find(post.conn, id).await? else {
        return Ok(unknown(post));
    };
    start(post, kind, &[tenant.id], options, key).await
}

pub(super) async fn start(
    post: &Post<'_>,
    kind: JobKind,
    targets: &[String],
    options: Options,
    key: &str,
) -> laravel::Result<Response> {
    let started = run(post, kind, targets, options, key).await?;
    Ok(shown(post, &started))
}

async fn run(
    post: &Post<'_>,
    kind: JobKind,
    targets: &[String],
    options: Options,
    key: &str,
) -> laravel::Result<Started> {
    let new = NewRun {
        kind,
        targets,
        options,
        stop_on_failure: false,
        request_key: key,
    };
    jobs::start(post.conn, post.arrival, &post.session.operator, new).await
}

/// The job's page.
fn shown(post: &Post<'_>, started: &Started) -> Response {
    match started {
        Started::New(id) | Started::Same(id) => post.go(&format!("/jobs/{id}")),
        // Nothing was started: the other job's page says so.
        Started::Busy(id) => post.go(&format!("/jobs/{id}?busy=1")),
    }
}

fn unknown(post: &Post<'_>) -> Response {
    let words = "There is no tenant with this id.";
    post.refuse(StatusCode::NOT_FOUND, words)
}

pub(super) fn incomplete(post: &Post<'_>) -> Response {
    let words = "The form was not complete.";
    post.refuse(StatusCode::UNPROCESSABLE_ENTITY, words)
}

pub(super) async fn cancel(post: &Post<'_>) -> laravel::Result<Response> {
    let id = post.id();
    if store::find(post.conn, id).await?.is_none() {
        return Ok(post.refuse(StatusCode::NOT_FOUND, "There is no such job."));
    }
    let act = Act {
        actor: &post.session.operator,
        action: "job.cancel",
        target: id,
        detail: "",
    };
    let work = async {
        store::cancel(post.conn, id, post.arrival.now)
            .await
            .map(drop)
            .map_err(|error| {
                crate::admin_console::audit_log::log_failure("cancel", &error);
                "The cancel could not be stored.".to_owned()
            })
    };
    Ok(
        match audited::run(post.conn, post.arrival, act, work).await? {
            Ok(()) => post.go(&format!("/jobs/{id}")),
            Err(why) => post.refuse(StatusCode::INTERNAL_SERVER_ERROR, &why),
        },
    )
}
