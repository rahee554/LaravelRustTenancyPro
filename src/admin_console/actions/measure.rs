//! Starts "Measure sizes" for one tenant or for all.

use laravel::http::{Request, Response, StatusCode};

use crate::admin_console::auth::csrf;
use crate::admin_console::jobs::{self, JobKind, NewRun, Options, Started};
use crate::admin_console::{registry, sizes};

use super::Post;

#[laravel::input]
struct MeasureForm {
    request: Option<String>,
}

/// Every tenant.
pub(super) async fn all(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    start(post, request, sizes::ALL.to_owned()).await
}

/// The tenant the path names.
pub(super) async fn one(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let Some(tenant) = registry::find(post.conn, post.id()).await? else {
        return Ok(post.refuse(StatusCode::NOT_FOUND, "There is no tenant with this id."));
    };
    start(post, request, tenant.id).await
}

async fn start(
    post: &Post<'_>,
    request: &mut Request,
    target: String,
) -> laravel::Result<Response> {
    let key = csrf::form::<MeasureForm>(request)
        .await
        .and_then(|form| form.request)
        .filter(|key| jobs::is_request_key(key));
    let Some(key) = key else {
        let words = "The form was not complete.";
        return Ok(post.refuse(StatusCode::UNPROCESSABLE_ENTITY, words));
    };
    let targets = [target];
    let new = NewRun {
        kind: JobKind::Measure,
        targets: &targets,
        options: Options::default(),
        stop_on_failure: false,
        request_key: &key,
    };
    let started = jobs::start(post.conn, post.arrival, &post.session.operator, new).await?;
    Ok(match started {
        Started::New(id) | Started::Same(id) => post.go(&format!("/jobs/{id}")),
        Started::Busy(id) => post.go(&format!("/jobs/{id}?busy=1")),
    })
}
