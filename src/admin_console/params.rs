//! The query string of a read page: search words and page numbers. Read only, never trusted.

use std::fmt::Write as _;

/// Longest value read.
const LIMIT: usize = 100;

/// The first value of `name`, decoded and trimmed; `None` when absent or empty.
pub(crate) fn get(query: &str, name: &str) -> Option<String> {
    let raw = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)?
        .1;
    let decoded = decode(raw);
    let value: String = decoded.trim().chars().take(LIMIT).collect();
    (!value.is_empty()).then_some(value)
}

/// The page number, from 1.
pub(crate) fn page(query: &str) -> u64 {
    get(query, "page")
        .and_then(|value| value.parse().ok())
        .filter(|page| (1..=1_000_000).contains(page))
        .unwrap_or(1)
}

/// `value` with `+` and `%XX` decoded. Text that is not UTF-8 is replaced.
pub(crate) fn decode(value: &str) -> String {
    let mut bytes = value.bytes();
    let mut out = Vec::with_capacity(value.len());
    while let Some(byte) = bytes.next() {
        match byte {
            b'+' => out.push(b' '),
            b'%' => {
                let digit = |b: Option<u8>| b.and_then(|b| char::from(b).to_digit(16));
                match (digit(bytes.next()), digit(bytes.next())) {
                    (Some(high), Some(low)) => {
                        out.push(u8::try_from(high * 16 + low).unwrap_or(b'?'));
                    }
                    _ => out.push(b'?'),
                }
            }
            other => out.push(other),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `value` as a query value in a link.
pub(crate) fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_decoded_bounded_and_encoded_back() {
        assert_eq!(get("q=ac+me%26co&page=2", "q").as_deref(), Some("ac me&co"));
        assert_eq!(get("q=", "q"), None);
        assert_eq!(get("other=1", "q"), None);
        assert_eq!(get("q=%zz", "q").as_deref(), Some("?"));
        assert_eq!(page("page=3"), 3);
        assert_eq!(page("page=0"), 1);
        assert_eq!(page("page=x"), 1);
        assert_eq!(encode("a b&c"), "a%20b%26c");
        assert_eq!(
            get(&format!("q={}", "a".repeat(500)), "q").map(|v| v.len()),
            Some(100)
        );
    }
}
