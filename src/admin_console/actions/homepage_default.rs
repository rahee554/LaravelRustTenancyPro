//! An owner's choice for new tenants.

use laravel::http::{Request, Response, StatusCode};

use super::Post;
use crate::admin_console::audit_log;
use crate::admin_console::audited::{self, Act};
use crate::admin_console::auth::csrf;
use crate::admin_console::store::defaults;

#[laravel::input]
struct DefaultForm {
    homepage: Option<String>,
}

pub(super) async fn submit(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    // An unticked box sends nothing, so only the body's absence is incomplete.
    let Some(form) = csrf::form::<DefaultForm>(request).await else {
        return Ok(post.refuse(unprocessable, "The form was not complete."));
    };
    let on = form.homepage.is_some();
    let act = Act {
        actor: &post.session.operator,
        action: "homepage.default",
        target: "all",
        detail: if on { "on" } else { "off" },
    };
    let work = async {
        let (actor, now) = (&post.session.operator, post.arrival.now);
        defaults::set(post.conn, defaults::NEW_HOMEPAGE, on, actor, now)
            .await
            .map_err(|error| {
                audit_log::log_failure("homepage default", &error);
                "The central database could not be written.".to_owned()
            })
    };
    Ok(
        match audited::run(post.conn, post.arrival, act, work).await? {
            Ok(()) => post.go("/homepage-default?saved=1"),
            Err(why) => post.refuse(unprocessable, &why),
        },
    )
}
