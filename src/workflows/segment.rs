//! Whose a run, a token or a unique key is.

use laravel::context::{Context, get_hidden};
use laravel::db;

use crate::queue::TENANT_MARKER;
use crate::tenant::TenantId;

/// The owner of a run, or of the code that asks for one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Segment {
    Central,
    Tenant(TenantId),
}

impl Segment {
    /// The segment of the running code.
    pub(super) fn of_caller() -> laravel::Result<Self> {
        if Context::current().is_none() {
            return Err(laravel::Error::msg(
                "workflows: called outside the application",
            ));
        }
        let marker = get_hidden::<String>(TENANT_MARKER);
        Self::decide(marker.as_deref(), &db::manager().default_connection_name())
            .map_err(laravel::Error::msg)
    }

    /// Code is central only with no tenant marker and no tenant connection. Anything that does
    /// not agree is refused, never treated as central.
    pub(super) fn decide(marker: Option<&str>, connection: &str) -> Result<Self, &'static str> {
        let scope = connection.strip_prefix("seed:").unwrap_or(connection);
        let connected = scope.strip_prefix("tenant:");
        let Some(marker) = marker else {
            return match connected {
                None => Ok(Self::Central),
                Some(_) => Err("workflows: a tenant connection without a tenant marker"),
            };
        };
        let id = TenantId::new(marker).map_err(|_| "workflows: invalid tenant marker")?;
        if connected.is_some_and(|other| other != id.as_str()) {
            return Err("workflows: the tenant marker and connection name different tenants");
        }
        Ok(Self::Tenant(id))
    }

    /// The owner of a run, from the context values saved in its row. A row that cannot be read
    /// belongs to nobody. A purged run has no values left and reads as central.
    pub(super) fn of_run(context: &str) -> Result<Self, &'static str> {
        const UNREADABLE: &str = "workflows: the run's tenant cannot be read";
        let values: serde_json::Value = serde_json::from_str(context).map_err(|_| UNREADABLE)?;
        match values
            .get("hidden")
            .and_then(|hidden| hidden.get(TENANT_MARKER))
        {
            None => Ok(Self::Central),
            Some(marker) => marker
                .as_str()
                .and_then(|id| TenantId::new(id).ok())
                .map(Self::Tenant)
                .ok_or(UNREADABLE),
        }
    }

    /// Whether code of this segment may see a run with these context values.
    pub(super) fn sees(&self, context: &str) -> bool {
        match self {
            Self::Central => true,
            Self::Tenant(_) => Self::of_run(context).as_ref() == Ok(self),
        }
    }

    fn prefix(&self) -> String {
        match self {
            Self::Central => "central:".to_owned(),
            // A tenant id has no `:`, so no name of one tenant can spell another's.
            Self::Tenant(id) => format!("tenant:{}:", id.as_str()),
        }
    }

    /// A token or unique key as the framework store keeps it.
    pub(super) fn apply(&self, name: &str) -> String {
        format!("{}{name}", self.prefix())
    }

    /// The name the application gave.
    pub(super) fn strip(&self, stored: &str) -> String {
        stored
            .strip_prefix(&self.prefix())
            .unwrap_or(stored)
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tenant(id: &str) -> Segment {
        Segment::Tenant(TenantId::new(id).expect("valid id"))
    }

    #[test]
    fn every_marker_and_connection_is_decided() {
        let markers = [None, Some("a"), Some("b"), Some("Not Valid")];
        let connections = ["central", "tenant:a", "tenant:b", "seed:tenant:a"];
        for marker in markers {
            for connection in connections {
                let expected = match (marker, connection) {
                    (None, "central") => Some(Segment::Central),
                    (Some("a"), "central" | "tenant:a" | "seed:tenant:a") => Some(tenant("a")),
                    (Some("b"), "central" | "tenant:b") => Some(tenant("b")),
                    _ => None,
                };
                let found = Segment::decide(marker, connection).ok();
                assert_eq!(found, expected, "{marker:?} on {connection}");
            }
        }
    }

    #[test]
    fn every_caller_sees_only_what_it_may() {
        let run = |id: &str| format!(r#"{{"hidden":{{"{TENANT_MARKER}":{id}}}}}"#);
        let contexts = [
            run("\"a\""),
            run("\"b\""),
            run("7"),
            "{}".to_owned(),
            "not json".to_owned(),
        ];
        let callers = [Segment::Central, tenant("a"), tenant("b")];
        let seen: Vec<Vec<bool>> = callers
            .iter()
            .map(|caller| {
                contexts
                    .iter()
                    .map(|context| caller.sees(context))
                    .collect()
            })
            .collect();
        assert_eq!(seen[0], [true; 5]);
        assert_eq!(seen[1], [true, false, false, false, false]);
        assert_eq!(seen[2], [false, true, false, false, false]);
    }

    #[test]
    fn names_of_two_segments_never_meet() {
        let segments = [Segment::Central, tenant("a"), tenant("a-b")];
        let names = ["x", "tenant:a:x", "central:x", "b:x"];
        let mut stored = Vec::new();
        for segment in &segments {
            for name in names {
                let kept = segment.apply(name);
                assert_eq!(segment.strip(&kept), name);
                stored.push(kept);
            }
        }
        let count = stored.len();
        stored.sort();
        stored.dedup();
        assert_eq!(stored.len(), count);
    }
}
