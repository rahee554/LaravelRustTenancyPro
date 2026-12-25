//! Hashing and comparing the console's random tokens. They carry far more than 112 random bits,
//! so a fast hash is enough (ADR-0013 section 6).

use std::fmt::Write as _;

use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest, Sha256};

use crate::secret::Secret;

/// The SHA-256 of a token as 64 hex digits, kept as a [`Secret`] so it is not logged.
pub(crate) fn hash_token(token: &str) -> Secret {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(token.as_bytes()).iter() {
        let _ = write!(hex, "{byte:02x}");
    }
    Secret::new(hex)
}

/// HMAC-SHA256 of `parts` under `key`, as 64 hex digits. The parts are separated by a zero byte,
/// so no two lists of parts give the same input.
pub(crate) fn keyed(key: &Secret, parts: &[&str]) -> Secret {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.expose().as_bytes())
        .expect("HMAC accepts keys of any length");
    for part in parts {
        mac.update(part.as_bytes());
        mac.update(&[0]);
    }
    let mut hex = String::with_capacity(64);
    for byte in mac.finalize().into_bytes().iter() {
        let _ = write!(hex, "{byte:02x}");
    }
    Secret::new(hex)
}

/// Whether two tokens are the same. Both sides are hashed and every byte of the hashes is read,
/// so the time says nothing about where they differ. An empty token matches nothing.
pub(crate) fn token_matches(presented: &str, expected: &Secret) -> bool {
    let left = Sha256::digest(presented.as_bytes());
    let right = Sha256::digest(expected.expose().as_bytes());
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        difference |= a ^ b;
    }
    std::hint::black_box(difference) == 0 && !presented.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_sha256_hex_and_never_printed() {
        let hash = hash_token("abc");
        assert_eq!(
            hash.expose(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(!format!("{hash:?} {hash}").contains("ba7816"));
    }

    #[test]
    fn a_keyed_hash_depends_on_the_key_and_on_where_the_parts_end() {
        let (one, two) = (Secret::new("key-one"), Secret::new("key-two"));
        let hash = keyed(&one, &["ab", "c"]);
        assert_eq!(hash, keyed(&one, &["ab", "c"]));
        assert_ne!(hash, keyed(&two, &["ab", "c"]));
        assert_ne!(hash, keyed(&one, &["a", "bc"]));
        assert_eq!(hash.expose().len(), 64);
    }

    #[test]
    fn only_the_same_non_empty_token_matches() {
        let expected = Secret::new("token-one");
        assert!(token_matches("token-one", &expected));
        for other in ["", "token-onf", "token-one ", "TOKEN-ONE"] {
            assert!(!token_matches(other, &expected), "{other:?}");
        }
        assert!(!token_matches("", &Secret::new("")));
    }
}
