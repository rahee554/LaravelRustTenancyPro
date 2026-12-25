//! How far a create is. When it is done, this address leads to the tenant's page.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::parts::{self, Frame};
use super::{job as job_page, new_tenant};
use crate::admin_console::html::Html;
use crate::admin_console::jobs::{JobKind, Options};
use crate::admin_console::new_tenant::Typed;
use crate::admin_console::new_tenant::checks::Errors;
use crate::admin_console::registry;
use crate::admin_console::respond;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::store::jobs as store;
use crate::admin_console::tenant_port::tenant_port;
use crate::ops::admin::give_up_command;

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let found = job_page::read(frame, conn).await?;
    let Some((job, items)) =
        found.filter(|(job, _)| JobKind::parse(&job.kind) == Some(JobKind::Create))
    else {
        return Ok(unknown(frame));
    };
    let Some(item) = items.first() else {
        return Ok(unknown(frame));
    };
    if job.status == store::DONE {
        let to = format!("{PREFIX}/tenants/{}", item.target);
        return Ok(respond::redirect(&to, frame.arrival.https));
    }
    if store::is_open(&job.status) {
        let step = if item.message.is_empty() {
            "Waiting to start."
        } else {
            &item.message
        };
        let here = format!("{PREFIX}/tenants/new/{}", job.id);
        let content = Html::default()
            .raw("<p role=\"status\">")
            .text(step)
            .raw("</p>")
            .part(parts::paragraph(
                "This page follows the work and opens the tenant when it is ready. You may leave \
                 it: the work goes on.",
            ))
            .part(job_page::follow(&job, &items, &here));
        let title = format!("Creating {}", item.target);
        return Ok(frame.answer(StatusCode::OK, "tenants", &title, content));
    }
    let message = if job.status == store::INTERRUPTED {
        "The server stopped or lost contact before this was finished. The work may still be going on, \
         so wait a minute before you go on."
    } else {
        &item.message
    };
    let typed = Typed::of(&item.target, &Options::decode(job.options.clone()));
    let content = Html::default()
        .raw("<p class=\"message\" role=\"alert\">")
        .text(message)
        .raw("</p>")
        .part(go_on(conn, &typed).await?)
        .part(new_tenant::content(frame, &typed, &Errors::default()).await?);
    let title = format!("{} was not created", item.target);
    Ok(frame.answer(StatusCode::OK, "tenants", &title, content))
}

fn unknown(frame: &Frame<'_>) -> Response {
    let content = parts::paragraph("There is no such job.");
    frame.answer(StatusCode::NOT_FOUND, "tenants", "Not found", content)
}

/// What to do now. The state left behind is that of a failed `tenant:create`.
async fn go_on(conn: &Connection, typed: &Typed) -> laravel::Result<Html> {
    let Typed { id, domain, .. } = typed;
    let begun = registry::find(conn, id).await?.is_some();
    let mut html = parts::paragraph(if begun {
        "This id is registered. If its creation did not finish, send the form below again with the \
         same id and domain: it continues where it stopped."
    } else {
        "Correct what was wrong and send the form below again. It starts from the beginning."
    });
    let commands = tenant_port().await?.is_some_and(|port| port.has_commands());
    if begun && !commands {
        html = html.part(parts::paragraph(
            "To give up an unfinished tenant, open its page: the form is there.",
        ));
    }
    if commands {
        // The values passed their checks before the job was stored: no space, no backtick.
        let mut command = format!("tenant:create {id} --domain={domain}");
        if let Some(server) = typed.server() {
            command.push_str(&format!(" --server={server}"));
        }
        html = html.part(parts::paragraph(&format!(
            "`{command}` on the server does the same and prints the reason of a failure."
        )));
        if begun {
            html = html.part(parts::paragraph(&format!(
                "To give up an unfinished tenant, run `{}` on the server.",
                give_up_command(id)
            )));
        }
    }
    Ok(html)
}
