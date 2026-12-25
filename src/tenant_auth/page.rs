//! What the ready routes send to a browser, and how they read a form.

use laravel::axum::body::Body;
use laravel::axum::extract::FromRequest;
use laravel::axum::{Form, http};
use laravel::http::{Redirect, Request, Response};

use crate::impersonation::Purpose;

/// The page may load its own script and post to its own host, and nothing else.
const POLICY: &str = "default-src 'none'; script-src 'self'; form-action 'self'; \
                      frame-ancestors 'none'; base-uri 'none'";

/// Moves the token from behind the `#` into the form, and out of the address bar and the history.
const SCRIPT: &str = r##"(function () {
  "use strict";
  var token = window.location.hash.slice(1);
  window.history.replaceState(null, "", window.location.pathname);
  if (/^[A-Za-z0-9]{24}\.[A-Za-z0-9]{48}$/.test(token)) {
    document.getElementById("token").value = token;
    document.getElementById("go").disabled = false;
  } else {
    document.getElementById("text").textContent =
      "This link is not complete. Ask for a new one.";
  }
})();
"##;

/// The page behind a link. It signs nobody in: the user presses the button, which posts the token.
/// So a link opened by a mail scanner stays unused, and nobody is signed in without a click.
pub(super) fn confirm(purpose: Purpose, csrf: &str) -> Response {
    let text = match purpose {
        Purpose::Impersonation => "You are about to act as a user of this site. This is recorded.",
        Purpose::Handoff => {
            "Continue to this site as the user you are signed in as. \
             Go on only if you started this yourself."
        }
    };
    // The framework makes the token from letters and digits; anything else is not written.
    let csrf: String = csrf.chars().filter(char::is_ascii_alphanumeric).collect();
    let html = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex">
<title>Sign in</title>
</head>
<body>
<main>
<h1>Sign in</h1>
<p id="text">{text}</p>
<noscript><p>This page needs JavaScript.</p></noscript>
<form method="post" autocomplete="off">
<input type="hidden" name="_token" value="{csrf}">
<input type="hidden" name="token" id="token" value="">
<button type="submit" id="go" disabled>Continue</button>
</form>
</main>
<script src="sign-in.js"></script>
</body>
</html>
"#
    );
    private(Response::new(html))
        .with_header("content-type", "text/html; charset=utf-8")
        .with_header("content-security-policy", POLICY)
}

pub(super) fn script() -> Response {
    Response::new(SCRIPT)
        .with_header("content-type", "text/javascript; charset=utf-8")
        .with_header("cache-control", "no-store")
}

/// The one answer to every refused request, so it tells nobody which part was wrong.
pub(super) fn refused(text: &'static str) -> Response {
    private(Response::new(text)).with_status(403)
}

/// Sends the browser on with a GET.
pub(super) fn go_to(address: &str) -> Response {
    private(Response::new(Redirect::to(address).status(303)))
}

/// Never cached, and its address is not sent on as `Referer`.
fn private(response: Response) -> Response {
    response
        .with_header("cache-control", "no-store")
        .with_header("referrer-policy", "no-referrer")
}

/// The fields of a posted form, decoded. Empty for any other body.
pub(super) struct Fields(Vec<(String, String)>);

impl Fields {
    pub(super) async fn of(request: &Request) -> Self {
        let body = request.content().cloned().unwrap_or_default();
        let form = http::Request::builder()
            .method("POST")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body));
        let Ok(form) = form else {
            return Self(Vec::new());
        };
        let fields = Form::<Vec<(String, String)>>::from_request(form, &()).await;
        Self(fields.map(|Form(fields)| fields).unwrap_or_default())
    }

    /// The field, or an empty text when it is missing or sent more than once.
    pub(super) fn get(&self, name: &str) -> &str {
        let mut values = self.0.iter().filter(|(key, _)| key == name);
        match (values.next(), values.next()) {
            (Some((_, value)), None) => value,
            _ => "",
        }
    }
}
