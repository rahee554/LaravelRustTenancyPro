//! Who is signed in, for owners. Sessions are ended with `tenancy:admin-sessions`.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::parts::{self, Frame};
use crate::admin_console::access::seconds;
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::settings::AdminSettings;
use crate::admin_console::store::sessions;

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let now = frame.arrival.now;
    let idle = seconds(laravel::config().section::<AdminSettings>().idle);
    let mut rows = Html::default();
    for session in sessions::list(conn, now, idle).await? {
        rows = rows.part(parts::row([
            parts::text(&session.operator),
            parts::moment(&format::time(session.created_at)),
            parts::text(&format::age(now, session.last_seen_at)),
        ]));
    }
    let content = parts::table("Sessions", &["Operator", "Signed in", "Last seen"], rows).part(
        parts::paragraph(
            "To end a session, run `tenancy:admin-sessions --end=NAME` on the server.",
        ),
    );
    Ok(frame.answer(StatusCode::OK, "sessions", "Sessions", content))
}
