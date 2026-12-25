//! The first look at a request for a tenant probe, before any route group's middleware.
//!
//! The probes are in the application's `web` and `api` groups, whose middleware resolves a tenant
//! and starts a session before the route's own guard runs. Without this step a caller without the
//! pass could tell such an address by the session cookie on its 404.

use std::sync::Arc;

use laravel::http::{Middleware, Next, Request, Response};

use super::access::ProbeAccess;
use super::guard::may_enter;
use crate::middleware::not_found;
use crate::secret::Secret;

/// Global middleware: refuses a request for a probe that is remote, forwarded, sent by another
/// site or without the pass. Every other request goes on.
#[derive(Clone, Debug)]
pub(super) struct ProbeDoor {
    prefixes: [Arc<str>; 2],
    pass: Secret,
}

impl ProbeDoor {
    pub(super) fn new(access: &ProbeAccess) -> Self {
        Self {
            prefixes: [
                Arc::from(access.web.as_str()),
                Arc::from(access.api.as_str()),
            ],
            pass: access.pass().clone(),
        }
    }

    /// Whether the path is one of the probes' addresses.
    fn is_probe(&self, path: &str) -> bool {
        self.prefixes.iter().any(|prefix| {
            path.strip_prefix(&**prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }
}

impl Middleware for ProbeDoor {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        if self.is_probe(request.path()) && !may_enter(&request, &self.pass) {
            return Ok(not_found());
        }
        Ok(next.run(request).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_probes_own_addresses_are_looked_at() {
        let access = ProbeAccess::new(&Secret::new("made up"), "/api/");
        let door = ProbeDoor::new(&access);
        for path in [
            access.web.clone(),
            format!("{}/session", access.web),
            format!("{}/identity", access.api),
        ] {
            assert!(door.is_probe(&path), "{path}");
        }
        let console = crate::central_console::PREFIX;
        for path in [
            format!("{}x", access.web),
            format!("{console}/tests"),
            format!("/api{console}/probe/identity"),
            "/api/users".to_owned(),
            "/".to_owned(),
        ] {
            assert!(!door.is_probe(&path), "{path}");
        }
    }
}
