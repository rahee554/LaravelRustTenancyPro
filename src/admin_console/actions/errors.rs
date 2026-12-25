//! Mark an error as solved, or open it again.

use laravel::http::{Request, Response, StatusCode};

use crate::admin_console::audit_log;
use crate::admin_console::audited::{self, Act};
use crate::admin_console::auth::csrf;
use crate::errorlog::store;

use super::Post;

#[laravel::input]
struct SolveForm {
    solved: Option<String>,
}

pub(super) async fn submit(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let form = csrf::form::<SolveForm>(request).await;
    let solved = match form.and_then(|form| form.solved).as_deref() {
        Some("1") => true,
        Some("0") => false,
        _ => {
            let words = "The form was not complete.";
            return Ok(post.refuse(StatusCode::UNPROCESSABLE_ENTITY, words));
        }
    };
    let found = match post.id().parse::<i64>() {
        Ok(id) => store::find(post.conn, id).await?,
        Err(_) => None,
    };
    let Some(entry) = found else {
        return Ok(post.refuse(StatusCode::NOT_FOUND, "There is no such error."));
    };
    let act = Act {
        actor: &post.session.operator,
        action: if solved {
            "error.solve"
        } else {
            "error.reopen"
        },
        target: post.id(),
        detail: "",
    };
    let work = async {
        let by = solved.then_some((post.session.operator.as_str(), post.arrival.now));
        store::solve(post.conn, entry.id, by)
            .await
            .map_err(|error| {
                audit_log::log_failure("error log", &error);
                "The change could not be stored.".to_owned()
            })
    };
    Ok(
        match audited::run(post.conn, post.arrival, act, work).await? {
            Ok(()) => post.go(&format!("/errors/{}", entry.id)),
            Err(why) => post.refuse(StatusCode::INTERNAL_SERVER_ERROR, &why),
        },
    )
}
