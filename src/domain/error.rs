use std::fmt;

use super::MAX_DOMAIN_LEN;

/// Why a host was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DomainError {
    /// The input is empty.
    Empty,
    /// The host is longer than [`MAX_DOMAIN_LEN`] (before or after IDNA conversion).
    TooLong,
    /// The input contains userinfo (`user@host`).
    UserInfo,
    /// The input contains a path separator (`/` or `\`).
    Path,
    /// The input contains `*`. Wildcard domains are not supported; matching is exact.
    Wildcard,
    /// The input is an IP address (IPv4, or a bracketed or bare IPv6 literal).
    IpAddress,
    /// The port is empty, not numeric, zero, above 65535, or there is more than one `:`.
    InvalidPort,
    /// The input contains a character that is never valid in a hostname (whitespace, control
    /// characters, `?`, `#`, `%`, `_`, ...).
    InvalidCharacter(char),
    /// A label is empty, longer than 63 characters, or starts or ends with a hyphen.
    InvalidLabel,
    /// IDNA (UTS #46) processing rejected the name.
    Idna,
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("host is empty"),
            Self::TooLong => write!(f, "host is longer than {MAX_DOMAIN_LEN} characters"),
            Self::UserInfo => f.write_str("host must not contain userinfo (`@`)"),
            Self::Path => f.write_str("host must not contain a path (`/` or `\\`)"),
            Self::Wildcard => f.write_str("wildcard hosts (`*`) are not supported"),
            Self::IpAddress => f.write_str("IP addresses are not accepted as tenant hosts"),
            Self::InvalidPort => f.write_str("host has an invalid port"),
            // Only printable ASCII is echoed; anything else is shown as a code point so the
            // message cannot carry control characters into logs.
            Self::InvalidCharacter(c) if c.is_ascii_graphic() => {
                write!(f, "host contains invalid character `{c}`")
            }
            Self::InvalidCharacter(c) => {
                write!(f, "host contains invalid character U+{:04X}", u32::from(*c))
            }
            Self::InvalidLabel => f.write_str(
                "host has an invalid label (empty, longer than 63 characters, or starting or ending with `-`)",
            ),
            Self::Idna => f.write_str("host is not a valid internationalized domain name"),
        }
    }
}

impl std::error::Error for DomainError {}
