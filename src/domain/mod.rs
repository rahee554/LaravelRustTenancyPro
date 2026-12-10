//! Host normalization for tenant identification, and the central-domain check.
//!
//! Every host that is used to identify a tenant (request `Host` header, `--domain=<host>` on the
//! command line, configured central domains, rows in the `domains` table) goes through
//! [`Domain::parse`], so that the same host always produces the same key (D-007, D-010).
//!
//! Normalization:
//! 1. ASCII letters are lowercased.
//! 2. An optional `:port` is removed. The port must be 1 to 65535, written with 1 to 5 digits.
//! 3. One trailing dot (the DNS root) is removed.
//! 4. Internationalized names are converted to ASCII (punycode) with the `idna` crate (UTS #46,
//!    STD3 rules). Unicode case is mapped there.
//! 5. The result must be a DNS hostname: labels of 1 to 63 characters from `[a-z0-9-]`, no
//!    leading or trailing hyphen, at most 253 characters in total.
//!
//! The parser fails closed. Anything else is rejected with a [`DomainError`], in particular:
//! - userinfo (`user@host`), paths (`/`, `\`), queries and fragments (`?`, `#`);
//! - whitespace and control characters, which also blocks header injection (`a.com\r\nHost: x`);
//! - wildcards: `*.example.com` is rejected with [`DomainError::Wildcard`]. Tenant and central
//!   domains are matched exactly, never by pattern;
//! - IP addresses: bracketed IPv6 literals, and names whose last label is a number (as the WHATWG
//!   URL standard treats `127.0.0.1` or `0x7f.1`). Tenants are identified by hostname only;
//! - underscores, percent-encoding and any other character outside `[A-Za-z0-9.-]` (non-ASCII
//!   characters are allowed only when IDNA maps them to a valid hostname).
//!
//! Error messages never contain the raw input, so they are safe to log.

mod central;
mod error;
mod normalize;
mod value;

#[cfg(test)]
mod tests;

pub use central::CentralDomains;
pub use error::DomainError;
pub use value::Domain;

/// Maximum length of a normalized hostname, in ASCII characters (RFC 1035 presentation form).
pub const MAX_DOMAIN_LEN: usize = 253;
