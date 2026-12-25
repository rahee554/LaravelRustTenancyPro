//! What a dangerous action is about to do, worked out in one place for the page that shows it, the
//! POST that starts it and the job that does it. Each plan has a `seen`: a short hash of what the
//! operator was shown. A POST or a job that works out another one does nothing.

pub(crate) mod central;
pub(crate) mod deletion;
pub(crate) mod purge;
pub(crate) mod restore;

use super::secrets::hash_token;
use crate::tenant::TenantStatus;

/// Characters of a `seen`.
const LENGTH: usize = 32;

/// Not a secret and no proof of anything: it only tells one state from another.
pub(crate) fn seen<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut all = String::new();
    for part in parts {
        all.push_str(part);
        // So that `ab`, `c` is not `a`, `bc`.
        all.push('\0');
    }
    hash_token(&all).expose().chars().take(LENGTH).collect()
}

/// Whether a stored status says that visitors are turned away. One that cannot be read does not.
fn is_stopped(status: &str) -> bool {
    status
        .parse::<TenantStatus>()
        .is_ok_and(|status| !status.is_servable())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_state_is_seen_as_another() {
        assert_eq!(seen(["ab", "c"]), seen(["ab", "c"]));
        assert_ne!(seen(["ab", "c"]), seen(["a", "bc"]));
        assert_ne!(seen(["a"]), seen(["a", ""]));
        assert_eq!(seen(["a"]).len(), LENGTH);
    }

    #[test]
    fn only_a_known_status_that_serves_nobody_is_stopped() {
        assert!(is_stopped("suspended") && is_stopped("inactive"));
        assert!(!is_stopped("active") && !is_stopped("something else"));
    }
}
