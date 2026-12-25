//! The explicit context marker a universal route group needs (ADR-0004 section 9,
//! ISOLATION.md rule 7). A universal group answers on every host, so its author must state the
//! tenancy rule and why. There is no default marker and no way to build one without both.

use std::fmt;

use super::UniversalRule;

/// Why a marker could not be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MarkerError {
    /// The reason is empty or only whitespace.
    EmptyReason,
}

impl fmt::Display for MarkerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyReason => f.write_str("a universal route group needs a stated reason"),
        }
    }
}

impl std::error::Error for MarkerError {}

/// The caller's statement that a route group is universal: the rule it follows and the reason.
/// The fields are private, so the only way to get one is [`UniversalMarker::new`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniversalMarker {
    rule: UniversalRule,
    reason: String,
}

impl UniversalMarker {
    /// States that a group is universal under `rule`. Fails closed on an empty `reason`.
    pub fn new(rule: UniversalRule, reason: impl Into<String>) -> Result<Self, MarkerError> {
        let reason = reason.into();
        if reason.trim().is_empty() {
            return Err(MarkerError::EmptyReason);
        }
        Ok(Self { rule, reason })
    }

    /// The stated rule.
    pub fn rule(&self) -> UniversalRule {
        self.rule
    }

    /// The stated reason.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}
