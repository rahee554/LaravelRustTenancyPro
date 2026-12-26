//! Restore, scheduled deletion, purge and the central migrations. `step_up` has checked the switch,
//! what was typed and the code. What is left here: is it still what the page showed?

use laravel::http::{Request, Response, StatusCode};

use super::Post;
use super::jobs::{incomplete, start};
use super::status::REASON_LIMIT;
use crate::admin_console::audited::{self, Act};
use crate::admin_console::auth::csrf;
use crate::admin_console::jobs::{JobKind, Options, is_request_key};
use crate::admin_console::store::audit::Outcome;
use crate::admin_console::store::deletions::{self, Reason};
use crate::admin_console::store::jobs as store;
use crate::admin_console::tenant_port::{self, tenant_port};
use crate::admin_console::{audit_log, danger, forms, params, registry};
use crate::ops::admin::AdminError;
use crate::ops::delete::{DeleteError, MAX_GRACE_DAYS, cancel_deletion, schedule_deletion};

const UNPROCESSABLE: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;
const NO_TENANT: &str = "There is no tenant with this id.";

#[laravel::input]
struct DangerForm {
    request: Option<String>,
    seen: Option<String>,
    file: Option<String>,
    days: Option<String>,
    reason: Option<String>,
}

/// The state is not the one that was confirmed: nothing is done, and the page shows the new one.
/// A redirect, because a fresh code has changed the session's CSRF token.
pub(super) async fn changed(post: &Post<'_>, page: &str) -> laravel::Result<Response> {
    let (actor, pattern) = (&post.session.operator, post.arrival.route.pattern);
    audit_log::request(
        post.conn,
        post.arrival,
        actor,
        "request.refused",
        pattern,
        Outcome::Refused,
        "state changed",
    )
    .await?;
    let join = if page.contains('?') { '&' } else { '?' };
    Ok(post.go(&format!("{page}{join}changed=1")))
}

/// The form of an action that is a job, and its key. `Err` is the answer.
async fn job_form(
    post: &Post<'_>,
    request: &mut Request,
) -> laravel::Result<Result<(DangerForm, String), Response>> {
    let Some(mut form) = csrf::form::<DangerForm>(request).await else {
        return Ok(Err(incomplete(post)));
    };
    let Some(key) = form.request.take().filter(|key| is_request_key(key)) else {
        return Ok(Err(incomplete(post)));
    };
    // A second click: the first one has changed the state, so it is not compared again.
    if let Some(job) = store::by_request(post.conn, &key).await? {
        return Ok(Err(post.go(&format!("/jobs/{job}"))));
    }
    Ok(Ok((form, key)))
}

pub(super) async fn restore(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let (form, key) = match job_form(post, request).await? {
        Ok(form) => form,
        Err(answer) => return Ok(answer),
    };
    let Some(tenant) = registry::find(post.conn, post.id()).await? else {
        return Ok(post.refuse(StatusCode::NOT_FOUND, NO_TENANT));
    };
    if tenant_port().await?.is_none() {
        return Ok(post.refuse(UNPROCESSABLE, tenant_port::NONE));
    }
    let file = form.file.unwrap_or_default();
    let Some(plan) = danger::restore::plan(tenant, &file).await? else {
        let words = "This backup is not in the tenant's list.";
        return Ok(post.refuse(UNPROCESSABLE, words));
    };
    let id = plan.tenant.id;
    if plan.blocked.is_some() || form.seen.as_ref() != Some(&plan.seen) {
        let name = params::encode(&plan.file.name);
        return changed(post, &format!("/tenants/{id}/restore?file={name}")).await;
    }
    let options = Options::default()
        .with("file", &plan.file.name)
        .with("seen", &plan.seen);
    start(post, JobKind::Restore, &[id], options, &key).await
}

pub(super) async fn schedule(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let Some(form) = csrf::form::<DangerForm>(request).await else {
        return Ok(incomplete(post));
    };
    let days = form.days.as_deref().unwrap_or_default().trim();
    let days = days.parse::<u32>().unwrap_or_default();
    if !(1..=MAX_GRACE_DAYS).contains(&days) {
        return Ok(post.refuse(UNPROCESSABLE, "Enter a number of days from 1 to 3650."));
    }
    let Ok(Some(reason)) = forms::line(form.reason, REASON_LIMIT) else {
        let words = "Give a reason: one line of at most 500 characters.";
        return Ok(post.refuse(UNPROCESSABLE, words));
    };
    let Some(tenant) = registry::find(post.conn, post.id()).await? else {
        return Ok(post.refuse(StatusCode::NOT_FOUND, NO_TENANT));
    };
    let Some(port) = tenant_port().await? else {
        return Ok(post.refuse(UNPROCESSABLE, tenant_port::NONE));
    };
    let plan = danger::deletion::plan(port.admin(), tenant).await?;
    let id = plan.tenant.id;
    let page = format!("/tenants/{id}/deletion");
    let same = form.seen.as_ref() == Some(&plan.seen);
    if plan.scheduled.is_some() || plan.blocked.is_some() || !same {
        return changed(post, &page).await;
    }
    let schedule = danger::deletion::schedule().await?;
    let now = post.arrival.now;
    let act = Act {
        actor: &post.session.operator,
        action: "tenant.deletion.schedule",
        target: &id,
        detail: &format!("after {days} days: {reason}"),
    };
    let work = async {
        let from = u64::try_from(now).unwrap_or_default();
        let at = schedule_deletion(port.admin(), &*schedule, &id, Some(&id), days, from)
            .await
            .map_err(|error| words(&error, "The deletion could not be scheduled."))?;
        let reason = Reason {
            reason: reason.clone(),
            actor: post.session.operator.clone(),
            purge_after: i64::try_from(at).unwrap_or(i64::MAX),
            created_at: now,
        };
        let stored = deletions::save(post.conn, &id, &reason).await;
        stored.map_err(|error| {
            audit_log::log_failure("deletion reason", &error);
            "The deletion is scheduled, but the reason could not be stored.".to_owned()
        })
    };
    let done = audited::run(post.conn, post.arrival, act, work).await?;
    Ok(match done {
        Ok(()) => post.go(&page),
        Err(why) => post.refuse(UNPROCESSABLE, &why),
    })
}

pub(super) async fn cancel(post: &Post<'_>) -> laravel::Result<Response> {
    let Some(tenant) = registry::find(post.conn, post.id()).await? else {
        return Ok(post.refuse(StatusCode::NOT_FOUND, NO_TENANT));
    };
    let Some(port) = tenant_port().await? else {
        return Ok(post.refuse(UNPROCESSABLE, tenant_port::NONE));
    };
    let schedule = danger::deletion::schedule().await?;
    let id = tenant.id;
    let act = Act {
        actor: &post.session.operator,
        action: "tenant.deletion.cancel",
        target: &id,
        detail: "",
    };
    let work = async {
        cancel_deletion(port.admin(), &*schedule, &id)
            .await
            .map_err(|error| words(&error, "The deletion could not be cancelled."))?;
        // The reason alone shows nowhere, so its removal may fail.
        if let Err(error) = deletions::clear(post.conn, &id).await {
            audit_log::log_failure("deletion reason", &error);
        }
        Ok(())
    };
    let done = audited::run(post.conn, post.arrival, act, work).await?;
    Ok(match done {
        Ok(()) => post.go(&format!("/tenants/{id}/deletion")),
        Err(why) => post.refuse(UNPROCESSABLE, &why),
    })
}

/// The store's own words go to the log only.
fn words(error: &DeleteError, otherwise: &str) -> String {
    match error {
        DeleteError::Admin(AdminError::Unknown(_)) => {
            "The tenant no longer exists: it has been deleted.".to_owned()
        }
        DeleteError::Admin(AdminError::Active(_)) => {
            "The tenant is active. Suspend it first.".to_owned()
        }
        other => {
            audit_log::log_failure("deletion", &laravel::Error::msg(other.to_string()));
            otherwise.to_owned()
        }
    }
}

pub(super) async fn purge(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let (form, key) = match job_form(post, request).await? {
        Ok(form) => form,
        Err(answer) => return Ok(answer),
    };
    let Some(port) = tenant_port().await? else {
        return Ok(post.refuse(UNPROCESSABLE, tenant_port::NONE));
    };
    let now = u64::try_from(post.arrival.now).unwrap_or_default();
    let plan = danger::purge::plan(post.conn, port.admin(), now).await?;
    if plan.due.is_empty() || form.seen.as_ref() != Some(&plan.seen) {
        return changed(post, "/deletions/purge").await;
    }
    let mut options = Options::default();
    let mut targets = Vec::with_capacity(plan.due.len());
    for due in plan.due {
        let database = danger::purge::short(due.tenant.database.as_deref().unwrap_or_default());
        let entry = format!("{}:{}:{database}", due.tenant.id, due.purge_after);
        options = options.with("due", &entry);
        targets.push(due.tenant.id);
    }
    start(post, JobKind::Purge, &targets, options, &key).await
}

pub(super) async fn migrate_central(
    post: &Post<'_>,
    request: &mut Request,
) -> laravel::Result<Response> {
    let (form, key) = match job_form(post, request).await? {
        Ok(form) => form,
        Err(answer) => return Ok(answer),
    };
    let Some(plan) = danger::central::plan().await else {
        return Ok(post.refuse(UNPROCESSABLE, "The migrations could not be read."));
    };
    if plan.pending.is_empty() || form.seen.as_ref() != Some(&plan.seen) {
        return changed(post, "/migrations/central").await;
    }
    let options = Options::default().with("seen", &plan.seen);
    let target = danger::central::TARGET.to_owned();
    start(post, JobKind::MigrateCentral, &[target], options, &key).await
}
