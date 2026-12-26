//! The frame of the pages (ADR-0013 section 15).

use super::html::Html;
use super::nav;
use super::params;
use super::role::AdminRole;
use super::routes::PREFIX;

// Copies of the brand kit's icons: the kit itself is not part of the published crate.
const MARK_LIGHT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/resources/admin-console/mark-light.svg"
));
const MARK_DARK: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/resources/admin-console/mark-dark.svg"
));

/// The brand mark for both colour sets; the stylesheet shows one.
pub(crate) fn mark() -> Html {
    Html::default()
        .raw("<span class=\"mark light\" aria-hidden=\"true\">")
        .raw(MARK_LIGHT)
        .raw("</span><span class=\"mark dark\" aria-hidden=\"true\">")
        .raw(MARK_DARK)
        .raw("</span>")
}

/// A whole document. `assets` is the path below which `app.css` and `app.js` `icon.svg` may be fetched by
/// whoever sees this page.
pub(crate) fn document(title: &str, assets: Option<&str>, body: Html) -> String {
    let mut page = Html::default()
        .raw("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">")
        .raw("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">")
        .raw("<meta name=\"color-scheme\" content=\"light dark\"><title>")
        .text(title)
        .raw("</title>");
    if let Some(base) = assets {
        // The script is not deferred: it sets the chosen colours before the first paint.
        page = page
            .raw("<script src=\"")
            .text(base)
            .raw("/app.js\"></script><link rel=\"stylesheet\" href=\"")
            .text(base)
            .raw("/app.css\"><link rel=\"icon\" href=\"")
            .text(base)
            .raw("/icon.svg\">");
    }
    page.raw("</head><body>")
        .part(body)
        .raw("</body></html>")
        .into_string()
}

/// Who is looking at a signed-in page.
#[derive(Debug)]
pub(crate) struct Viewer<'a> {
    pub(crate) host: &'a str,
    pub(crate) operator: &'a str,
    pub(crate) role: AdminRole,
    pub(crate) csrf: &'a str,
}

/// The header of every signed-in page, the test page included: the brand, the sections, and who is
/// signed in. On a narrow screen the browser itself opens the rest from the button (`popover`),
/// without a script. `section` as in [`nav::sections`].
#[cfg(feature = "central-console")]
pub(crate) fn bar(viewer: &Viewer<'_>, section: &str) -> Html {
    header(viewer, section, Html::default())
}

fn header(viewer: &Viewer<'_>, section: &str, end: Html) -> Html {
    Html::default()
        .raw("<header class=\"console-bar\"><a class=\"brand\" href=\"")
        .raw(PREFIX)
        .raw("/tenants\">")
        .part(mark())
        .raw("<strong>Tenancy admin</strong></a><span class=\"host\">")
        .text(viewer.host)
        .raw("</span><button class=\"open-menu\" type=\"button\" popovertarget=\"menu\">Menu")
        .raw("</button><div class=\"console-menu\" id=\"menu\" popover>")
        .part(nav::sections(viewer.role, section))
        .raw("<div class=\"who\"><span>")
        .text(viewer.operator)
        .raw(" <span class=\"second\">")
        .raw(viewer.role.as_str())
        .raw("</span></span>")
        .part(nav::sessions(viewer.role, section))
        .raw("<form method=\"post\" action=\"")
        .raw(PREFIX)
        .raw("/sign-out\"><input type=\"hidden\" name=\"csrf\" value=\"")
        .text(viewer.csrf)
        .raw("\"><button type=\"submit\">Sign out</button></form></div></div>")
        .part(end)
        .raw("</header>")
}

/// Light or dark. The script shows it, because nothing else can change the colours. The test page
/// has its own.
fn theme_button() -> Html {
    Html::default()
        .raw("<button id=\"theme\" class=\"theme\" type=\"button\" hidden ")
        .raw("aria-label=\"Switch between light and dark\"><svg viewBox=\"0 0 20 20\" ")
        .raw("aria-hidden=\"true\"><circle cx=\"10\" cy=\"10\" r=\"7\"/>")
        .raw("<path d=\"M10 3a7 7 0 0 1 0 14z\" fill=\"currentColor\"/></svg></button>")
}

/// What stands below the header of a signed-in page.
pub(crate) struct Page<'a> {
    /// Of the browser's tab.
    pub(crate) title: &'a str,
    pub(crate) heading: &'a str,
    /// The tabs of a tenant, or nothing.
    pub(crate) tabs: Html,
    pub(crate) content: Html,
}

/// A signed-in page.
pub(crate) fn signed(viewer: &Viewer<'_>, section: &str, page: Page<'_>) -> String {
    let body = Html::default()
        .raw("<a class=\"skip\" href=\"#content\">Skip to content</a>")
        .part(header(viewer, section, theme_button()))
        .raw("<main id=\"content\"><h1>")
        .text(page.heading)
        .raw("</h1>")
        .part(page.tabs)
        .part(page.content)
        .raw("</main>");
    let assets = format!("{PREFIX}/assets");
    document(page.title, Some(&assets), body)
}

/// A page without frame or assets, for answers to people who may not load them.
pub(crate) fn notice(title: &str, message: &str) -> String {
    let body = Html::default()
        .raw("<main><h1>")
        .text(title)
        .raw("</h1><p>")
        .text(message)
        .raw("</p></main>");
    document(title, None, body)
}

/// Why nothing was done, for somebody signed in, with a way back. It has no sections and no
/// sign-out: the action may have ended the session or given it a new CSRF token.
pub(crate) fn refusal(message: &str, back: &str) -> String {
    let body = Html::default()
        .raw("<main class=\"alone\"><div class=\"sheet\"><h1>Nothing was done</h1><p>")
        .text(message)
        .raw("</p><p><a href=\"")
        .text(back)
        .raw("\">Back</a></p></div></main>");
    let assets = format!("{PREFIX}/assets");
    document("Nothing was done", Some(&assets), body)
}

/// Where a refused action leads back to: the tenant it was for, the jobs, or the list.
pub(crate) fn back(pattern: &str, param: Option<&str>) -> String {
    match param {
        Some(id) if pattern == "/tenants/{id}/restore" => {
            format!("{PREFIX}/tenants/{}/backups", params::encode(id))
        }
        Some(id) if pattern.starts_with("/tenants/{id}/deletion") => {
            format!("{PREFIX}/tenants/{}/deletion", params::encode(id))
        }
        None if matches!(pattern, "/deletions/purge" | "/migrations/central") => {
            format!("{PREFIX}{pattern}")
        }
        None if pattern.starts_with("/databases/logins") => {
            format!("{PREFIX}/databases/logins")
        }
        Some(id) if pattern.starts_with("/tenants/{id}") => {
            format!("{PREFIX}/tenants/{}", params::encode(id))
        }
        None if pattern == "/backups" => format!("{PREFIX}/backups"),
        _ if pattern.starts_with("/jobs/") => format!("{PREFIX}/jobs"),
        _ => format!("{PREFIX}/tenants"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_leads_back_to_what_it_was_about() {
        let tenant = back("/tenants/{id}/status", Some("acme"));
        assert_eq!(tenant, format!("{PREFIX}/tenants/acme"));
        let deletion = back("/tenants/{id}/deletion/cancel", Some("acme"));
        assert_eq!(deletion, format!("{PREFIX}/tenants/acme/deletion"));
        let backups = back("/tenants/{id}/restore", Some("acme"));
        assert_eq!(backups, format!("{PREFIX}/tenants/acme/backups"));
        let purge = format!("{PREFIX}/deletions/purge");
        assert_eq!(back("/deletions/purge", None), purge);
        let jobs = format!("{PREFIX}/jobs");
        assert_eq!(back("/jobs/{job}/cancel", Some("x")), jobs);
        assert_eq!(back("/inspect", None), format!("{PREFIX}/tenants"));
    }

    #[test]
    fn a_refusal_is_escaped_and_carries_nothing_of_the_session() {
        let page = refusal("<script>a()</script>", "/x\"><script>b()</script>");
        assert!(!page.contains("<script>"), "{page}");
        assert!(!page.contains("csrf") && !page.contains("<form"), "{page}");
    }
}
