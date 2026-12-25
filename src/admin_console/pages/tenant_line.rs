//! One row of the tenants list: where the site is, what needs attention, and what can be done.

use super::actions::{Look, form, hidden};
use super::parts::{self, Frame};
use super::site_link::SiteLinks;
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::jobs;
use crate::admin_console::params;
use crate::admin_console::registry::{Attention, TenantRow};
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::store::facts::Facts;
use crate::backups::list;
use crate::tenant::TenantId;

pub(super) const HEADERS: [&str; 7] = [
    "Tenant",
    "Domain",
    "Status",
    "Size",
    "Pending migrations",
    "Last backup",
    "Actions",
];
/// Domains shown in a row; a link to the tenant names how many more there are.
const DOMAINS: usize = 2;
/// Letters of a maintenance message shown in a row. The tenant's page has all of it.
const MESSAGE: usize = 60;

/// What the page has read for all its rows.
pub(super) struct Known<'a> {
    pub(super) links: &'a SiteLinks,
    pub(super) attention: &'a Attention,
    pub(super) domains: &'a [String],
    pub(super) facts: Option<&'a Facts>,
    pub(super) size: Html,
}

/// `end` stands for `/errors` and the like.
fn page_link(id: &str, end: &'static str, words: &str) -> Html {
    Html::default()
        .raw("<a href=\"")
        .raw(PREFIX)
        .raw("/tenants/")
        .text(&params::encode(id))
        .raw(end)
        .raw("\">")
        .text(words)
        .raw("</a>")
}

pub(super) async fn line(
    frame: &Frame<'_>,
    tenant: &TenantRow,
    known: Known<'_>,
) -> laravel::Result<Html> {
    let id = &tenant.id;
    let now = frame.arrival.now;
    let mut who = parts::tenant_link(id);
    if let Some(name) = &tenant.name {
        who = who.raw("<br>").part(parts::quiet(name));
    }
    let (mut domain, left) = known.links.some(id, known.domains, DOMAINS);
    if left > 0 {
        let more = page_link(id, "", &format!("+{left} more"));
        domain = domain.raw("<br>").part(more);
    }

    let errors = known.attention.errors(id);
    let problem = known.facts.and_then(|facts| facts.problem.as_deref());
    let maintenance = known.attention.maintenance(id);
    let mut status = parts::status(&tenant.status);
    if let Some(message) = maintenance {
        status = status.raw("<br><span class=\"status paused\">Maintenance</span>");
        if let Some(message) = message {
            status = status.raw("<br>").part(parts::quiet(&shortened(message)));
        }
    }
    if errors > 0 {
        let words = if errors == 1 {
            "1 error".to_owned()
        } else {
            format!("{errors} errors")
        };
        status = status
            .raw("<br><span class=\"problem\">")
            .part(page_link(id, "/errors", &words))
            .raw("</span>");
    }
    if let Some(problem) = problem {
        status = status
            .raw("<br><span class=\"problem\">")
            .text(problem)
            .raw("</span>");
    }

    let last = parts::checked(known.facts, now);
    let mut size = known.size;
    if known.facts.is_some_and(|facts| facts.engine != "unknown") {
        size = size
            .raw("<br><span class=\"second\">")
            .part(last.engine)
            .raw("</span>");
    }
    let cells = [
        who,
        domain,
        status,
        size,
        last.pending,
        parts::text(&last_backup(id, now).await),
        actions(frame, tenant, maintenance.is_some())?,
    ];
    Ok(if errors > 0 || problem.is_some() {
        parts::marked_row(cells)
    } else {
        parts::row(cells)
    })
}

/// The buttons this role may use, then the way to the tenant's page. They post what the buttons of
/// that page post, and `from` brings the person back here.
fn actions(frame: &Frame<'_>, tenant: &TenantRow, paused: bool) -> laravel::Result<Html> {
    let id = &tenant.id;
    let mut html = Html::default()
        .raw("<div class=\"row-actions\" role=\"group\" aria-label=\"Actions for ")
        .text(id)
        .raw("\">");
    if frame.role >= AdminRole::Operator {
        let from = || hidden("from", "list");
        let (state, words) = if paused {
            ("off", "End maintenance")
        } else {
            ("on", "Start maintenance")
        };
        let path = format!("/tenants/{id}/maintenance");
        let fields = from().part(hidden("state", state));
        html = html.part(form(frame, &path, fields, words, Look::Plain));
        let path = format!("/tenants/{id}/backup");
        let fields = from().part(hidden("request", &jobs::request_key()?));
        html = html.part(form(frame, &path, fields, "Back up", Look::Plain));
        html = if tenant.status == "active" {
            // It needs a reason, so this leads to its form.
            html.part(page_link(id, "#suspend", "Suspend"))
        } else {
            let path = format!("/tenants/{id}/status");
            let fields = from().part(hidden("to", "active"));
            html.part(form(frame, &path, fields, "Activate", Look::Plain))
        };
    }
    Ok(html.part(page_link(id, "", "Open")).raw("</div>"))
}

fn shortened(message: &str) -> String {
    let mut short: String = message.chars().take(MESSAGE).collect();
    if short.len() < message.len() {
        short.truncate(short.trim_end().len());
        short.push('\u{2026}');
    }
    short
}

async fn last_backup(id: &str, now: i64) -> String {
    let Ok(id) = TenantId::new(id) else {
        return "Not known".to_owned();
    };
    match list::list(&id).await {
        Ok(files) => files
            .iter()
            // One of the files alone does not bring the tenant's data back.
            .find(|file| file.scope.has_database())
            .map_or_else(|| "None".to_owned(), |file| format::age(now, file.taken_at)),
        Err(_) => "Not known".to_owned(),
    }
}

/// What the action that led here did. The query holds one of our words and an id, never a sentence.
pub(super) fn done(query: &str) -> Html {
    let id = params::get(query, "tenant").filter(|id| TenantId::new(id.as_str()).is_ok());
    let (Some(done), Some(id)) = (params::get(query, "done"), id) else {
        return Html::default();
    };
    let words = match done.as_str() {
        "maintenance-on" => "Maintenance is on for ",
        "maintenance-kept" => "Maintenance was already on for ",
        "maintenance-off" => "Maintenance ended for ",
        "activated" => "Visitors are served again by ",
        "backup" => "The backup has started for ",
        _ => return Html::default(),
    };
    let mut html = Html::default()
        .raw("<p class=\"notice\" role=\"status\">")
        .raw(words)
        .part(parts::tenant_link(&id))
        .raw(".");
    if done == "maintenance-kept" {
        html = html.raw(" Its message was not changed.");
    }
    if done == "backup" {
        html = html
            .raw(" <a href=\"")
            .raw(PREFIX)
            .raw("/jobs\">See the job</a>");
    }
    html.raw("</p>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_message_is_cut_and_a_short_one_is_not() {
        assert_eq!(shortened("Back at noon."), "Back at noon.");
        let long = shortened(&"\u{e4}".repeat(MESSAGE + 1));
        assert_eq!(long.chars().count(), MESSAGE + 1);
        assert!(long.ends_with('\u{2026}'));
    }

    #[test]
    fn only_our_own_words_and_a_real_id_make_a_notice() {
        let shown = done("done=maintenance-on&tenant=acme").into_string();
        assert!(shown.contains("Maintenance is on for") && shown.contains(">acme</a>"));
        for query in [
            "",
            "done=maintenance-on",
            "done=Pay+here&tenant=acme",
            "done=activated&tenant=%3Cscript%3E",
            "done=activated&tenant=//evil.example",
        ] {
            assert!(done(query).into_string().is_empty(), "{query}");
        }
    }
}
