//! HTTP from the console to the tenant hosts: the framework's client sends each request to this
//! server's own loopback address with the tenant's `Host`. No hosts-file entry is needed, and
//! every request goes through the whole tenant middleware stack.
//!
//! The client is the page's own, not the application's: it follows no redirect and uses no proxy,
//! and no hook of the application sees its requests. The pass goes only to a probe's address.

use std::sync::Arc;
use std::time::Instant;

use laravel::http::client::Client;
use laravel::http::client::reqwest::redirect::Policy;
use laravel::time::ToSpan;
use serde_json::Value;

use crate::central_console::guard::PASS_HEADER;
use crate::central_console::state::{ConsoleState, state};

/// The client for the tenants' own hosts. One per application, so its connections are shared.
pub(crate) fn transport() -> Client {
    Client::new().configure_transport(|transport| transport.redirect(Policy::none()).no_proxy())
}

/// One answer. `status` is 0 when no answer came.
pub(crate) struct Reply {
    pub status: u16,
    pub json: Option<Value>,
    pub text: String,
    pub cookies: Vec<String>,
    pub retry_after: Option<String>,
    pub ms: f64,
    /// For [`snippet`](Self::snippet); `None` when there was nobody to ask.
    state: Option<Arc<ConsoleState>>,
}

impl Reply {
    /// The answer of a request that was not sent.
    fn unsent(why: &str) -> Self {
        Self {
            status: 0,
            json: None,
            text: why.to_owned(),
            cookies: Vec::new(),
            retry_after: None,
            ms: 0.0,
            state: None,
        }
    }

    pub(crate) fn field(&self, name: &str) -> Option<&Value> {
        self.json.as_ref().and_then(|j| j.get(name))
    }

    pub(crate) fn text_of(&self, name: &str) -> &str {
        self.field(name).and_then(Value::as_str).unwrap_or("")
    }

    /// What an unexpected answer said: the JSON message, an error page's title, or the start of
    /// the body. It is shown, so the probes' address and pass are not in it.
    pub(crate) fn snippet(&self) -> String {
        let title = || {
            let rest = self.text.split_once("<title>")?.1;
            rest.split_once("</title>").map(|(title, _)| title)
        };
        let message = Some(self.text_of("message")).filter(|m| !m.is_empty());
        let said = message.or_else(title).unwrap_or(&self.text);
        // Masked before it is cut: half a pass would not be found.
        let shown = match &self.state {
            Some(state) => state.probes.masked(said),
            None => said.to_owned(),
        };
        shown.chars().take(160).collect()
    }
}

/// This server's own port, taken from the console request that started the run.
#[derive(Clone, Copy)]
pub(crate) struct Target {
    port: u16,
}

impl Target {
    pub(crate) fn of(request: &laravel::http::Request) -> Self {
        let port = request
            .header("host")
            .and_then(|host| host.rsplit_once(':'))
            .and_then(|(_, port)| port.parse().ok());
        Self {
            port: port.unwrap_or(80),
        }
    }

    /// A server on this port, for the tests.
    #[cfg(test)]
    pub(crate) const fn at(port: u16) -> Self {
        Self { port }
    }

    pub(crate) async fn get(&self, host: &str, path: &str, headers: &[(&str, &str)]) -> Reply {
        self.send(false, host, path, headers).await
    }

    pub(crate) async fn post(&self, host: &str, path: &str, headers: &[(&str, &str)]) -> Reply {
        self.send(true, host, path, headers).await
    }

    async fn send(&self, post: bool, host: &str, path: &str, headers: &[(&str, &str)]) -> Reply {
        let Ok(state) = state().await else {
            return Reply::unsent("the test page is off");
        };
        // Without the slash the path would become part of the host.
        if !path.starts_with('/') {
            return Reply::unsent("this is not the address of a page");
        }
        let url = format!("http://127.0.0.1:{}{path}", self.port);
        let mut request = if post {
            state.http.post(url)
        } else {
            state.http.get(url)
        }
        .header("host", format!("{host}:{}", self.port))
        .header("accept", "application/json")
        .timeout(40.seconds());
        if state.probes.covers(path) {
            request = request.header(PASS_HEADER, state.probes.pass().expose());
        }
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let started = Instant::now();
        let outcome = request.await;
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        match outcome {
            Ok(response) => {
                let cookies = response
                    .headers()
                    .get_all("set-cookie")
                    .iter()
                    .filter_map(|v| v.to_str().ok()?.split(';').next().map(str::to_owned))
                    .collect();
                let retry_after = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                let text = response.text().into_owned();
                Reply {
                    status: response.status().as_u16(),
                    json: serde_json::from_str(&text).ok(),
                    text,
                    cookies,
                    retry_after,
                    ms,
                    state: Some(state),
                }
            }
            Err(error) => Reply {
                status: 0,
                json: None,
                // The client names the address it could not reach.
                text: state.probes.masked(&error.to_string()),
                cookies: Vec::new(),
                retry_after: None,
                ms,
                state: Some(state),
            },
        }
    }
}
