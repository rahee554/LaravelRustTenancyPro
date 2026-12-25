//! The two documents of the test page in the console's frame: the console's header on top, then
//! the page's own markup, styles and scripts. The page keeps its look, so the console's
//! stylesheet is not loaded; `frame.css` styles the header.
//!
//! The address of the page's API and the CSRF token are attributes of `body`. The scripts read
//! them there, so no file holds an address and nothing is inline.

use crate::admin_console::html::Html;
use crate::admin_console::layout::{self, Viewer};
use crate::admin_console::routes::PREFIX;
use crate::central_console::{PAGE, PAGE_SCRIPTS, TENANT_PAGE, TENANT_PAGE_SCRIPTS};

/// The page with every test, or with `tenant` the page of the tenant its address names.
pub(super) fn document(viewer: &Viewer<'_>, tenant: bool) -> String {
    let (title, style, body, scripts) = if tenant {
        (
            "TenancyPro test",
            "tenant.css",
            TENANT_PAGE,
            TENANT_PAGE_SCRIPTS,
        )
    } else {
        ("TenancyPro test console", "console.css", PAGE, PAGE_SCRIPTS)
    };
    let mut page = Html::default()
        .raw("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">")
        .raw("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>")
        .raw(title)
        .raw("</title>")
        // Not deferred: it sets the colours before the first paint.
        .part(script("theme.js"));
    for file in ["base.css", style, "frame.css"] {
        page = page
            .raw("<link rel=\"stylesheet\" href=\"")
            .part(asset(file))
            .raw("\">");
    }
    page = page
        .raw("<link rel=\"icon\" href=\"")
        .part(asset("mark-light.svg"))
        .raw("\"></head><body data-view=\"results\" data-tests=\"")
        .raw(PREFIX)
        .raw("/tests\" data-csrf=\"")
        .text(viewer.csrf)
        .raw("\"><a class=\"skip\" href=\"#content\">Skip to content</a>")
        .part(layout::bar(viewer, "tests"))
        .raw(body);
    for file in scripts {
        page = page.part(script(file));
    }
    page.raw("</body></html>").into_string()
}

fn asset(file: &'static str) -> Html {
    Html::default().raw(PREFIX).raw("/tests/assets/").raw(file)
}

fn script(file: &'static str) -> Html {
    Html::default()
        .raw("<script src=\"")
        .part(asset(file))
        .raw("\"></script>")
}
