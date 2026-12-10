use std::fmt;
use std::str::FromStr;

use super::error::DomainError;
use super::normalize::normalize;

/// A normalized hostname: lowercase ASCII, no port, no trailing dot, IDN in punycode.
///
/// The only way to build one is [`Domain::parse`] (or [`str::parse`]), so holding a `Domain`
/// means the host passed every check in the module documentation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Domain(String);

impl Domain {
    /// Normalizes and validates a host. See the module documentation for the rules.
    pub fn parse(input: &str) -> Result<Self, DomainError> {
        normalize(input).map(Self)
    }

    /// The normalized host.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The normalized host as an owned string.
    pub fn into_string(self) -> String {
        self.0
    }
}

impl fmt::Display for Domain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for Domain {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl FromStr for Domain {
    type Err = DomainError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}
