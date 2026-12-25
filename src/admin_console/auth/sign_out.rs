//! `POST /sign-out`: ends this session.

use laravel::db::Connection;
use laravel::http::StatusCode;

use crate::admin_console::access::Answer;
use crate::admin_console::audit_log;
use crate::admin_console::front::Arrival;
use crate::admin_console::layout;
use crate::admin_console::respond;
use crate::admin_console::store::audit::Outcome;
use crate::admin_console::store::sessions::{self, Session};

pub(crate) async fn submit(
    arrival: &Arrival,
    conn: &Connection,
    session: &Session,
) -> laravel::Result<Answer> {
    let ended = conn
        .transaction(async |_| {
            if !sessions::end(conn, session).await? {
                return Ok(false);
            }
            audit_log::request(
                conn,
                arrival,
                &session.operator,
                "sign_out",
                "",
                Outcome::Done,
                "",
            )
            .await?;
            Ok(true)
        })
        .await?;
    // Already gone: answer as to a request without a session.
    if !ended {
        return Ok(Answer::StepAside);
    }
    let body = layout::notice("Signed out", "Make a new sign-in link to come back.");
    let response = respond::html(StatusCode::OK, body, arrival.https);
    Ok(Answer::Response(respond::without_session(response)))
}
