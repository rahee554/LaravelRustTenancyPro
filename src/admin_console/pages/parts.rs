//! Pieces the pages share.

use laravel::http::{Response, StatusCode};

use crate::admin_console::format;
use crate::admin_console::front::Arrival;
use crate::admin_console::html::{Html, MARKED_ROW};
use crate::admin_console::layout::{self, Page, Viewer};
use crate::admin_console::nav;
use crate::admin_console::params;
use crate::admin_console::respond;
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::store::facts::Facts;
use crate::admin_console::store::sessions::Session;

/// What every signed-in page needs.
pub(crate) struct Frame<'a> {
    pub(crate) arrival: &'a Arrival,
    pub(crate) session: &'a Session,
    pub(crate) role: AdminRole,
}

impl Frame<'_> {
    /// The whole answer for `content`, in one white panel, under `title`.
    ///
    /// A page below `/tenants/{id}` has the tenant's id as its heading and the tenant's tabs; its
    /// `title` then stands in the browser's tab only.
    pub(crate) fn answer(
        &self,
        status: StatusCode,
        section: &str,
        title: &str,
        content: Html,
    ) -> Response {
        let panel = Html::default()
            .raw("<div class=\"sheet\">")
            .part(content)
            .raw("</div>");
        self.panels(status, section, title, panel)
    }

    /// [`answer`](Self::answer) for `content` that brings its own panels (class `sheet`).
    pub(crate) fn panels(
        &self,
        status: StatusCode,
        section: &str,
        title: &str,
        content: Html,
    ) -> Response {
        let pattern = self.arrival.route.pattern;
        let viewer = Viewer {
            host: &self.arrival.host,
            operator: &self.session.operator,
            role: self.role,
            csrf: self.session.csrf.expose(),
        };
        // An unknown tenant has no pages to go to.
        let tenant = nav::tenant(pattern, self.arrival.param.as_deref())
            .filter(|_| status != StatusCode::NOT_FOUND);
        let of_tenant = tenant.map(|id| format!("{title} - {id}"));
        let page = Page {
            title: of_tenant.as_deref().unwrap_or(title),
            heading: tenant.unwrap_or(title),
            tabs: tenant.map_or_else(Html::default, |id| nav::tabs(self.role, id, pattern)),
            content,
        };
        // `jobs` on that section's own page, `jobs/` below it.
        let below = pattern.strip_prefix('/') != Some(section);
        let section = format!("{section}{}", if below { "/" } else { "" });
        let body = layout::signed(&viewer, &section, page);
        respond::html(status, body, self.arrival.https)
    }
}

/// A table, on a phone a list of its rows. `label` names it for screen readers; `rows` are made
/// with [`row`].
pub(crate) fn table(label: &'static str, headers: &[&'static str], rows: Html) -> Html {
    let mut html = Html::default()
        .raw("<div class=\"scroll\" role=\"region\" tabindex=\"0\" aria-label=\"")
        .raw(label)
        .raw("\"><table class=\"data\" role=\"table\"><thead role=\"rowgroup\"><tr role=\"row\">");
    for header in headers {
        html = html
            .raw("<th scope=\"col\" role=\"columnheader\">")
            .raw(header)
            .raw("</th>");
    }
    html.raw("</tr></thead><tbody role=\"rowgroup\">")
        .part(rows.label_cells(headers))
        .raw("</tbody></table></div>")
}

/// A table row of these cells.
pub(crate) fn row(cells: impl IntoIterator<Item = Html>) -> Html {
    filled("<tr>", cells)
}

/// [`row`] with a tint and a mark. The cells must also say in words what needs attention.
pub(crate) fn marked_row(cells: impl IntoIterator<Item = Html>) -> Html {
    filled(MARKED_ROW, cells)
}

fn filled(open: &'static str, cells: impl IntoIterator<Item = Html>) -> Html {
    let mut html = Html::default().raw(open);
    for cell in cells {
        html = html.raw("<td>").part(cell).raw("</td>");
    }
    html.raw("</tr>")
}

pub(crate) fn text(value: &str) -> Html {
    Html::default().text(value)
}

/// Words in the quieter colour.
pub(crate) fn quiet(value: &str) -> Html {
    Html::default()
        .raw("<span class=\"second\">")
        .text(value)
        .raw("</span>")
}

/// A moment, kept on one line however narrow the column.
pub(crate) fn moment(value: &str) -> Html {
    Html::default()
        .raw("<span class=\"moment\">")
        .text(value)
        .raw("</span>")
}

/// A paragraph. Words between backticks are shown as code.
pub(crate) fn paragraph(value: &str) -> Html {
    let mut html = Html::default().raw("<p>");
    for (n, piece) in value.split('`').enumerate() {
        html = if n % 2 == 1 {
            html.raw("<code>").text(piece).raw("</code>")
        } else {
            html.text(piece)
        };
    }
    html.raw("</p>")
}

pub(crate) fn heading(value: &'static str) -> Html {
    Html::default().raw("<h2>").raw(value).raw("</h2>")
}

/// A link to a tenant's page. The id is encoded, whatever the table holds.
pub(crate) fn tenant_link(id: &str) -> Html {
    Html::default()
        .raw("<a href=\"")
        .raw(PREFIX)
        .raw("/tenants/")
        .text(&params::encode(id))
        .raw("\">")
        .text(id)
        .raw("</a>")
}

/// Names and values as a grid of pairs.
pub(crate) fn facts(pairs: impl IntoIterator<Item = (&'static str, Html)>) -> Html {
    let mut html = Html::default().raw("<dl class=\"facts\">");
    for (name, value) in pairs {
        html = html
            .raw("<div><dt>")
            .raw(name)
            .raw("</dt><dd>")
            .part(value)
            .raw("</dd></div>");
    }
    html.raw("</dl>")
}

/// What the last check of a tenant's database found, as the pages show it.
pub(crate) struct Checked {
    pub(crate) engine: Html,
    pub(crate) size: Html,
    pub(crate) pending: Html,
    /// When, and what was wrong.
    pub(crate) checked: Html,
}

pub(crate) fn checked(facts: Option<&Facts>, now: i64) -> Checked {
    // A dash, not three times the same words; "Checked" says why.
    let unknown = || quiet("\u{2013}");
    let Some(facts) = facts else {
        return Checked {
            engine: unknown(),
            size: unknown(),
            pending: unknown(),
            checked: quiet("Never"),
        };
    };
    let mut checked = text(&format::age(now, facts.checked_at));
    if let Some(problem) = &facts.problem {
        checked = checked
            .raw("<br><span class=\"problem\">")
            .text(problem)
            .raw("</span>");
    }
    Checked {
        engine: match facts.engine.as_str() {
            "unknown" => unknown(),
            engine => text(engine),
        },
        size: facts
            .size_bytes
            .map_or_else(unknown, |bytes| text(&format::size(Some(bytes)))),
        pending: match facts.pending {
            Some(0) => text("None"),
            Some(count) => text(&count.to_string()),
            None => unknown(),
        },
        checked,
    }
}

/// The answer for a tenant that does not exist.
pub(crate) fn no_tenant(frame: &Frame<'_>) -> Response {
    let content = paragraph("There is no tenant with this id.");
    frame.answer(StatusCode::NOT_FOUND, "tenants", "Not found", content)
}

/// A status. Its mark has a shape and a colour of its own; the word carries the meaning.
pub(crate) fn status(value: &str) -> Html {
    let class = match value {
        "active" | "done" => "<span class=\"status good\">",
        "suspended" | "blocked" | "failed" | "interrupted" => "<span class=\"status bad\">",
        "queued" | "running" => "<span class=\"status busy\">",
        _ => "<span class=\"status\">",
    };
    Html::default().raw(class).text(value).raw("</span>")
}

/// Previous and next links for a list of `total` entries. `keep` is the search, if any.
pub(crate) fn pager(
    section: &'static str,
    keep: Option<&str>,
    page: u64,
    total: u64,
    per_page: u64,
) -> Html {
    let pages = total.div_ceil(per_page).max(1);
    if pages == 1 {
        return Html::default();
    }
    let link = |to: u64, label: &'static str| {
        let mut query = format!("?page={to}");
        if let Some(keep) = keep {
            query.push_str("&q=");
            query.push_str(&params::encode(keep));
        }
        Html::default()
            .raw("<a href=\"")
            .raw(PREFIX)
            .raw("/")
            .raw(section)
            .text(&query)
            .raw("\">")
            .raw(label)
            .raw("</a>")
    };
    let mut html = Html::default().raw("<nav class=\"pager\" aria-label=\"Pages\">");
    if page > 1 {
        html = html.part(link(page.min(pages + 1) - 1, "Previous"));
    }
    html = html
        .raw("<span>Page ")
        .text(&page.to_string())
        .raw(" of ")
        .text(&pages.to_string())
        .raw("</span>");
    if page < pages {
        html = html.part(link(page + 1, "Next"));
    }
    html.raw("</nav>")
}
