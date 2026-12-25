//! Where the tenant probes are, and what a request for one must carry.
//!
//! The probes answer on the tenants' own hosts, so the Admin Console's sign-in cannot cover them.
//! They are for this server alone: it calls them during a run that a signed-in owner started.
//! Their addresses hold a part, and their requests a pass, that are both derived from
//! `TENANCY_PRO_ADMIN_TOKEN`. Without the address there is only the application's own answer for
//! an unknown page; with the address and without the pass, a 404.

use std::sync::Arc;

use super::options::PREFIX;
use crate::admin_console::keyed;
use crate::secret::Secret;

/// The probes' addresses and their pass.
#[derive(Clone)]
pub(super) struct ProbeAccess {
    segment: Arc<str>,
    /// Below the application's `api` prefix, without a slash at the end.
    pub(super) api: String,
    /// The same for the two probes in the `web` group.
    pub(super) web: String,
    pass: Secret,
}

impl ProbeAccess {
    pub(super) fn new(token: &Secret, api_prefix: &str) -> Self {
        let hash = keyed(token, &["test-page", "address"]);
        let segment: String = hash.expose().chars().take(32).collect();
        Self {
            api: format!("{}{PREFIX}/{segment}", api_prefix.trim_end_matches('/')),
            web: format!("{PREFIX}/{segment}"),
            segment: Arc::from(segment),
            pass: keyed(token, &["test-page", "pass"]),
        }
    }

    pub(super) const fn pass(&self) -> &Secret {
        &self.pass
    }

    /// `text` with the secret part of the addresses and the pass replaced, for anything that is
    /// shown.
    pub(super) fn masked(&self, text: &str) -> String {
        text.replace(&*self.segment, "probe")
            .replace(self.pass.expose(), "pass")
    }

    /// Whether `path` is the address of a probe, so that a request for it may carry the pass. Only
    /// plain characters count: no dot or encoded character can lead somewhere else.
    pub(super) fn covers(&self, path: &str) -> bool {
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
        [&self.web, &self.api].into_iter().any(|base| {
            path.strip_prefix(base.as_str())
                .and_then(|rest| rest.strip_prefix('/'))
                .is_some_and(|name| !name.is_empty() && name.bytes().all(plain))
        })
    }
}

impl std::fmt::Debug for ProbeAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProbeAccess")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_and_the_pass_follow_the_token_and_are_not_shown() {
        let one = ProbeAccess::new(&Secret::new("one"), "/api/");
        let same = ProbeAccess::new(&Secret::new("one"), "/api");
        let two = ProbeAccess::new(&Secret::new("two"), "/api");
        assert_eq!((&one.api, one.pass()), (&same.api, same.pass()));
        assert_ne!(one.web, two.web);
        assert_ne!(one.pass(), two.pass());
        assert_eq!(one.api, format!("/api{}", one.web));
        assert!(!one.pass().expose().starts_with(&*one.segment));
        let shown = one.masked(&format!("{}/identity", one.api));
        assert_eq!(shown, format!("/api{PREFIX}/probe/identity"));
        assert!(!format!("{one:?}").contains(&*one.segment));
        let shown = one.masked(&format!("sent {}", one.pass().expose()));
        assert_eq!(shown, "sent pass");
    }

    #[test]
    fn only_a_probes_own_address_may_carry_the_pass() {
        let access = ProbeAccess::new(&Secret::new("one"), "/api");
        let (api, web) = (&access.api, &access.web);
        for path in [
            format!("{api}/identity"),
            format!("{api}/cache-load?peer=../x"),
            format!("{web}/signed-target?a=1#b"),
        ] {
            assert!(access.covers(&path), "{path}");
        }
        for path in [
            "/".to_owned(),
            String::new(),
            api.clone(),
            format!("{api}/"),
            format!("{api}x/identity"),
            format!("{api}/../../else"),
            format!("{api}/%2e%2e/else"),
            format!("{api}/a/b"),
            format!("{api}\\else"),
            format!("@evil.test{api}/identity"),
            format!("/x{web}/session"),
            format!("/?{web}/session"),
        ] {
            assert!(!access.covers(&path), "{path}");
        }
    }
}
