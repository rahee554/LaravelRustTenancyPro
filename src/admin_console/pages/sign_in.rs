//! The sign-in page: the key, the code, the server's token and one button. It names no product version and no operator.

use laravel::http::{Response, StatusCode};

use crate::admin_console::front::Arrival;
use crate::admin_console::html::Html;
use crate::admin_console::layout;
use crate::admin_console::respond;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::settings::AdminSettings;

/// The page as first shown.
pub(crate) fn page(arrival: &Arrival, selector: &str) -> Response {
    render(arrival, selector, StatusCode::OK, None)
}

/// The page after a wrong key or code. One message for both, so neither is confirmed.
pub(crate) fn wrong(arrival: &Arrival, selector: &str) -> Response {
    let message =
        "The key or the code is not right. Open your sign-in link again to fill in the key.";
    render(
        arrival,
        selector,
        StatusCode::UNPROCESSABLE_ENTITY,
        Some(message),
    )
}

fn render(
    arrival: &Arrival,
    selector: &str,
    status: StatusCode,
    message: Option<&str>,
) -> Response {
    let code = laravel::config().section::<AdminSettings>().second_factor;
    let action = format!("{PREFIX}/sign-in/{selector}");
    let mut body = Html::default()
        .raw("<main class=\"alone\"><div class=\"sheet\">")
        .part(layout::mark())
        .raw("<h1>Sign in</h1>");
    if let Some(message) = message {
        body = body
            .raw("<p class=\"message\" role=\"alert\">")
            .text(message)
            .raw("</p>");
    }
    body = body
        .raw("<form method=\"post\" action=\"")
        .text(&action)
        .raw("\"><label for=\"key\">Sign-in key</label>")
        .raw("<input id=\"key\" name=\"key\" type=\"password\" autocomplete=\"off\" required>");
    if code {
        body = body
            .raw("<label for=\"code\">6-digit code</label>")
            .raw("<input id=\"code\" name=\"code\" inputmode=\"numeric\" ")
            .raw("autocomplete=\"one-time-code\" pattern=\"[0-9]{6}\" maxlength=\"6\" required>");
    }
    // The token is not for a password manager: it would offer it to any page of this origin.
    body = body
        .raw("<label for=\"token\">Server token</label>")
        .raw("<input id=\"token\" name=\"token\" type=\"password\" autocomplete=\"off\" required>")
        .raw("<button type=\"submit\" class=\"primary\">Sign in</button></form></div></main>");
    let page = layout::document("Sign in", Some(&action), body);
    respond::html(status, page, arrival.https)
}
