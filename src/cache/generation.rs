//! Fresh generation tokens for tenant cache namespaces.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Stands in for a stored generation that is present but cannot be read as a string. It is not
/// 32 hex digits, so [`is_valid`] rejects it and the generation is replaced.
#[cfg(any(test, feature = "laravel"))]
pub(super) const INVALID: &str = "!undecodable";

/// True for exactly 32 lowercase hex characters, the shape [`fresh`] produces.
pub(super) fn is_valid(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A generation token that has never been used before, as 32 lowercase hex digits (no `:`).
///
/// It mixes the wall-clock nanoseconds, a process-wide sequence number and two `RandomState`
/// hashers. std seeds `RandomState` from the OS once per thread and bumps its key on each `new()`,
/// so the hashers do not each draw fresh OS entropy. Uniqueness rests on the nanosecond clock, the
/// sequence number and the per-thread seed. It matters here, not secrecy: a token only has to
/// differ from every earlier one, so cleared entries can never become readable again.
pub(super) fn fresh() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let half = |salt: u64| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(nanos);
        hasher.write_u64(seq);
        hasher.write_u64(salt);
        hasher.finish()
    };
    format!("{:016x}{:016x}", half(1), half(2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ten_thousand_tokens_are_distinct_well_formed_hex() {
        let mut seen = HashSet::new();
        for _ in 0..10_000 {
            let token = fresh();
            assert_eq!(token.len(), 32);
            assert!(!token.contains(':'));
            assert!(token.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
            assert!(is_valid(&token));
            assert!(seen.insert(token), "duplicate token");
        }
    }

    #[test]
    fn malformed_tokens_are_not_valid() {
        assert!(!is_valid(""));
        assert!(!is_valid(&"A".repeat(32)));
        assert!(!is_valid(&"a".repeat(31)));
        assert!(!is_valid(&"a".repeat(33)));
        assert!(!is_valid(&format!("{}:", "a".repeat(31))));
    }
}
