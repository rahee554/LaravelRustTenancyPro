//! The section "Tests": the test page (ADR-0011) when it is on and the browser is on this machine,
//! else one sentence that says how to get it. Owners always have the link; every other address of
//! the test page stays unknown until the page is on.

use laravel::http::{Response, StatusCode};

use super::parts::{self, Frame};

pub(crate) fn page(frame: &Frame<'_>) -> Response {
    #[cfg(feature = "central-console")]
    if frame.arrival.tests {
        return crate::admin_console::test_page::document(
            frame.arrival,
            frame.session,
            frame.role,
            false,
        );
    }
    let content = parts::paragraph(why_not());
    frame.answer(StatusCode::OK, "tests", "Tests", content)
}

#[cfg(feature = "central-console")]
fn why_not() -> &'static str {
    crate::central_console::why_not_shown(&laravel::config())
}

#[cfg(not(feature = "central-console"))]
const fn why_not() -> &'static str {
    "The test page is not in this build: turn on the crate feature `central-console`, add \
     `TenancyConsoleProvider` after your other providers, and set `TENANCY_PRO_CONSOLE=true` and \
     `TENANCY_PRO_STRICT_MODE=false` where `APP_ENV` is `local` or `testing`."
}
