//! What an operator may do (ADR-0013 section 7).

/// An operator's role. The order is the order of power: a later role may do all an earlier one may.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AdminRole {
    /// Reads tenants, structure, migrations, backups and jobs.
    Viewer,
    /// Also backs up, migrates tenants, and suspends or activates them.
    Operator,
    /// Also restores, deletes, runs central migrations and reads the audit log.
    Owner,
}

impl AdminRole {
    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::Owner => "owner",
        }
    }

    /// The role with exactly this stored name. Any other text is no role.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        [Self::Viewer, Self::Operator, Self::Owner]
            .into_iter()
            .find(|role| role.as_str() == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_anything_else_is_no_role() {
        for role in [AdminRole::Viewer, AdminRole::Operator, AdminRole::Owner] {
            assert_eq!(AdminRole::parse(role.as_str()), Some(role));
        }
        for bad in ["", "Owner", "admin", "owner "] {
            assert_eq!(AdminRole::parse(bad), None, "{bad:?}");
        }
        assert!(AdminRole::Viewer < AdminRole::Operator && AdminRole::Operator < AdminRole::Owner);
    }
}
