//! One failure as it may be kept. Everything is made safe here, so nothing raw reaches the queue
//! or the table.

use std::fmt::Write as _;

use sha2::{Digest, Sha256};

use super::scrub::scrub;
use crate::tenant::TenantId;

/// Where a failure happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ErrorKind {
    Request,
    Job,
    Command,
    Migration,
    Backup,
    ConsoleJob,
}

impl ErrorKind {
    pub(crate) const ALL: [Self; 6] = [
        Self::Request,
        Self::Job,
        Self::Command,
        Self::Migration,
        Self::Backup,
        Self::ConsoleJob,
    ];

    /// As stored, at most 12 characters.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Job => "job",
            Self::Command => "command",
            Self::Migration => "migration",
            Self::Backup => "backup",
            Self::ConsoleJob => "console_job",
        }
    }

    #[cfg_attr(not(feature = "admin-console"), allow(dead_code))]
    pub(crate) fn parse(stored: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == stored)
    }

    /// The words a page shows.
    #[cfg_attr(not(feature = "admin-console"), allow(dead_code))]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Request => "Request",
            Self::Job => "Queue job",
            Self::Command => "Command",
            Self::Migration => "Migration",
            Self::Backup => "Backup",
            Self::ConsoleJob => "Console job",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Event {
    pub(crate) kind: ErrorKind,
    /// Empty for central.
    pub(crate) tenant: String,
    pub(crate) error_type: String,
    pub(crate) message: String,
    pub(crate) place: String,
    pub(crate) at: i64,
}

impl Event {
    pub(crate) fn new(
        kind: ErrorKind,
        tenant: Option<&str>,
        place: &str,
        error_type: &str,
        message: &str,
        at: i64,
    ) -> Self {
        Self {
            kind,
            tenant: tenant
                .and_then(|id| TenantId::new(id).ok())
                .map(|id| id.as_str().to_owned())
                .unwrap_or_default(),
            error_type: short_type(error_type),
            message: scrub(message),
            place: safe_place(place),
            at,
        }
    }

    /// Equal errors of one tenant have one fingerprint.
    pub(crate) fn fingerprint(&self) -> String {
        let mut digest = Sha256::new();
        for part in [
            self.tenant.as_str(),
            self.kind.as_str(),
            &self.place,
            &self.error_type,
            &self.message,
        ] {
            digest.update(part.as_bytes());
            digest.update([0]);
        }
        let mut hex = String::with_capacity(64);
        for byte in digest.finalize().iter() {
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    }
}

/// The last two parts of a type's path, without its parameters.
fn short_type(name: &str) -> String {
    let head = name.split('<').next().unwrap_or_default();
    let mut parts: Vec<&str> = head.rsplit("::").take(2).collect();
    parts.reverse();
    let short = parts.join("::");
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | ':');
    if short.is_empty() || !short.chars().all(plain) {
        return "Error".to_owned();
    }
    short.chars().take(80).collect()
}

/// A route pattern, job name or command name. Anything with other characters is not kept at all.
fn safe_place(place: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || " _-:./{}*?()".contains(c);
    if place.is_empty() || !place.chars().all(plain) {
        return "(unknown)".to_owned();
    }
    place.chars().take(160).collect()
}

/// The server's clock in Unix seconds.
pub(crate) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(tenant: Option<&str>, message: &str) -> Event {
        Event::new(
            ErrorKind::Request,
            tenant,
            "GET /a/{id}",
            "x::y::Z<T>",
            message,
            1,
        )
    }

    #[test]
    fn the_same_error_of_another_tenant_is_another_entry() {
        let one = event(Some("acme"), "not found 17");
        assert_eq!(
            one.fingerprint(),
            event(Some("acme"), "not found 99").fingerprint()
        );
        assert_ne!(
            one.fingerprint(),
            event(Some("globex"), "not found 17").fingerprint()
        );
        assert_ne!(one.fingerprint(), event(None, "not found 17").fingerprint());
        assert_eq!(one.error_type, "y::Z");
    }

    #[test]
    fn places_types_and_tenants_are_made_safe() {
        let odd = Event::new(
            ErrorKind::Job,
            Some("../etc passwd"),
            "mail to carol@example.com",
            "<script>",
            "failed",
            1,
        );
        assert_eq!(
            (
                odd.tenant.as_str(),
                odd.place.as_str(),
                odd.error_type.as_str()
            ),
            ("", "(unknown)", "Error")
        );
    }
}
