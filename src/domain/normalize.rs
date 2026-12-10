use idna::uts46::{AsciiDenyList, DnsLength, Hyphens, Uts46};

use super::MAX_DOMAIN_LEN;
use super::error::DomainError;

/// Maximum length of one DNS label.
const MAX_LABEL_LEN: usize = 63;

/// Upper bound on the raw input: host, one trailing dot and `:65535`. Longer input is rejected
/// before any further work is done.
pub(super) const MAX_INPUT_LEN: usize = MAX_DOMAIN_LEN + 1 + 6;

pub(super) fn normalize(input: &str) -> Result<String, DomainError> {
    if input.is_empty() {
        return Err(DomainError::Empty);
    }
    // Limits count characters, not UTF-8 bytes, so long IDNs are not refused before conversion.
    // Every code point that IDNA does not ignore produces at least one output character, so a
    // longer input can never become a valid host. The byte bound (a char is at most 4 bytes)
    // keeps the count cheap on huge input.
    if input.len() > 4 * MAX_INPUT_LEN || input.chars().count() > MAX_INPUT_LEN {
        return Err(DomainError::TooLong);
    }

    // Reject structural characters before anything else, so the error names the real problem
    // (for example userinfo) and nothing after them is ever interpreted.
    for c in input.chars() {
        match c {
            '@' => return Err(DomainError::UserInfo),
            '/' | '\\' => return Err(DomainError::Path),
            '*' => return Err(DomainError::Wildcard),
            '[' | ']' => return Err(DomainError::IpAddress),
            'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '-' | ':' => {}
            c if c.is_ascii() || c.is_control() || c.is_whitespace() => {
                return Err(DomainError::InvalidCharacter(c));
            }
            // Other non-ASCII characters are left to IDNA processing.
            _ => {}
        }
    }

    let host = strip_port(input)?;
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty() {
        return Err(DomainError::InvalidLabel);
    }
    if host.chars().count() > MAX_DOMAIN_LEN {
        return Err(DomainError::TooLong);
    }

    let lowered = host.to_ascii_lowercase();
    // STD3 rules deny every ASCII character except letters, digits, `-` and `.`, including
    // characters that Unicode compatibility mapping produces (fullwidth `／`, `＠`, `：`, ...).
    // Lengths and hyphens are checked below so they get specific errors.
    let ascii = Uts46::new()
        .to_ascii(
            lowered.as_bytes(),
            AsciiDenyList::STD3,
            Hyphens::Allow,
            DnsLength::Ignore,
        )
        .map_err(|_| DomainError::Idna)?
        .into_owned();

    validate_hostname(&ascii)?;
    Ok(ascii)
}

/// Removes a `:port` suffix after checking it. More than one `:` is rejected.
fn strip_port(input: &str) -> Result<&str, DomainError> {
    let Some((host, port)) = input.split_once(':') else {
        return Ok(input);
    };
    if port.contains(':') {
        return Err(DomainError::InvalidPort);
    }
    let valid = !port.is_empty()
        && port.len() <= 5
        && port.bytes().all(|b| b.is_ascii_digit())
        && matches!(port.parse::<u16>(), Ok(p) if p != 0);
    if valid {
        Ok(host)
    } else {
        Err(DomainError::InvalidPort)
    }
}

/// Final check on the IDNA output. It must be a DNS hostname made of `[a-z0-9-]` labels.
fn validate_hostname(ascii: &str) -> Result<(), DomainError> {
    if ascii.len() > MAX_DOMAIN_LEN {
        return Err(DomainError::TooLong);
    }
    if let Some(c) = ascii
        .chars()
        .find(|c| !(c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-' || *c == '.'))
    {
        return Err(DomainError::InvalidCharacter(c));
    }
    for label in ascii.split('.') {
        if label.is_empty()
            || label.len() > MAX_LABEL_LEN
            || label.starts_with('-')
            || label.ends_with('-')
        {
            return Err(DomainError::InvalidLabel);
        }
    }
    if ends_in_number(ascii) {
        return Err(DomainError::IpAddress);
    }
    Ok(())
}

/// The WHATWG URL "ends in a number" check: the last label is all digits, or `0x` followed by
/// hex digits. Such hosts are IPv4 addresses (`127.0.0.1`, `0x7f.1`), not hostnames.
fn ends_in_number(ascii: &str) -> bool {
    let last = ascii.rsplit('.').next().unwrap_or(ascii);
    if !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    last.strip_prefix("0x")
        .is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
}
