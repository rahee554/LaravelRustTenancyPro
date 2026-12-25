// The verifier layout and the RFC 7677 test follow laravel-rust-tenancy, src/postgres_roles.rs
// (`scram_verifier`, `scram_verifier_matches_rfc_7677`). MIT License, Copyright (c) 2026 Jonathan
// MacGregor; see references/laravel-rust-tenancy/LICENSE. Changed: PBKDF2 is computed here with
// `hmac` (one 32-byte block) instead of the `pbkdf2` crate, randomness failures are errors, not
// panics, and the verifier is a redacted type.

//! SCRAM-SHA-256 verifiers (RFC 5802, RFC 7677) for per-tenant role passwords (ADR-0010).
//!
//! PostgreSQL has no `IDENTIFIED BY RANDOM PASSWORD`, so the password is generated here with the
//! operating system's secure generator. The server is sent only the verifier it stores
//! (`PASSWORD 'SCRAM-SHA-256$4096:<salt>$<StoredKey>:<ServerKey>'`), the way `psql`'s
//! `\password` does, so no SQL text, server log or error holds the password.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};

use crate::backend::{BackendError, BackendResult};
use crate::secret::Secret;

/// Letters and digits in a generated password (about 238 bits). Letters and digits only, so
/// SASLprep leaves it unchanged and the verifier computed here is the one the server computes at
/// login.
pub(super) const PASSWORD_LENGTH: usize = 40;

/// PBKDF2 iterations: PostgreSQL's default `scram_iterations`.
pub(super) const ITERATIONS: u32 = 4096;

/// Random characters in each salt.
const SALT_LENGTH: usize = 24;

/// A SCRAM-SHA-256 verifier. It is not the password, but it is kept out of `Debug` all the same.
/// It holds only `[A-Za-z0-9+/=$:-]`, so it is safe between single quotes.
pub(super) struct ScramVerifier(String);

impl ScramVerifier {
    /// The verifier text.
    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ScramVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ScramVerifier([redacted])")
    }
}

/// A new random password of [`PASSWORD_LENGTH`] letters and digits.
///
/// # Errors
///
/// [`BackendError`] when the operating system cannot provide random bytes (never a panic).
pub(super) fn new_password() -> BackendResult<Secret> {
    random(PASSWORD_LENGTH).map(Secret::new)
}

/// The verifier for `password` with a new random salt.
///
/// # Errors
///
/// [`BackendError`] when the password is not letters and digits only, or randomness fails.
pub(super) fn verifier(password: &Secret) -> BackendResult<ScramVerifier> {
    let password = password.expose();
    if password.is_empty() || !password.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(BackendError::new(
            "refusing: a generated role password is not letters and digits only",
        ));
    }
    let salt = random(SALT_LENGTH)?;
    Ok(verifier_with_salt(password, salt.as_bytes()))
}

fn random(length: usize) -> BackendResult<String> {
    laravel_core::str::try_random(length)
        .map_err(|_| BackendError::new("the operating system could not provide random bytes"))
}

/// `SCRAM-SHA-256$<iterations>:<salt>$<StoredKey>:<ServerKey>`, each part base64.
fn verifier_with_salt(password: &str, salt: &[u8]) -> ScramVerifier {
    let salted = pbkdf2_sha256(password.as_bytes(), salt, ITERATIONS);
    let client_key = hmac(&salted, &[b"Client Key"]);
    let stored_key = Sha256::digest(client_key);
    let server_key = hmac(&salted, &[b"Server Key"]);
    ScramVerifier(format!(
        "SCRAM-SHA-256${ITERATIONS}:{}${}:{}",
        STANDARD.encode(salt),
        STANDARD.encode(stored_key),
        STANDARD.encode(server_key)
    ))
}

/// PBKDF2-HMAC-SHA-256 with a 32-byte output, which is exactly one block (RFC 8018 section 5.2):
/// `U1 = HMAC(P, S || INT(1))`, `Ui = HMAC(P, Ui-1)`, result `U1 ^ ... ^ Uc`.
fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut block = hmac(password, &[salt, &1_u32.to_be_bytes()]);
    let mut out = block;
    for _ in 1..iterations {
        block = hmac(password, &[&block]);
        for (o, b) in out.iter_mut().zip(block) {
            *o ^= b;
        }
    }
    out
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts keys of any length");
    for part in parts {
        mac.update(part);
    }
    let mut out = [0; 32];
    out.copy_from_slice(&mac.finalize().into_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Published PBKDF2-HMAC-SHA-256 vectors (`password`, `salt`, 32-byte output).
    #[test]
    fn pbkdf2_matches_the_published_vectors() {
        assert_eq!(
            hex(&pbkdf2_sha256(b"password", b"salt", 1)),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
        assert_eq!(
            hex(&pbkdf2_sha256(b"password", b"salt", 4096)),
            "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"
        );
    }

    /// RFC 7677's example: password `pencil`, salt `W22ZaJ0SNY7soEsUEjb6gQ==`, 4096 iterations.
    /// The server signature in its exchange (`v=...`) is `HMAC(ServerKey, AuthMessage)`;
    /// recomputing it from the verifier's `ServerKey` checks the whole derivation.
    #[test]
    fn verifier_matches_rfc_7677() {
        let salt = STANDARD.decode("W22ZaJ0SNY7soEsUEjb6gQ==").unwrap();
        let verifier = verifier_with_salt("pencil", &salt);
        let (_, rest) = verifier.as_str().split_once('$').unwrap();
        let (head, keys) = rest.split_once('$').unwrap();
        assert_eq!(head, "4096:W22ZaJ0SNY7soEsUEjb6gQ==");
        let (_, server_key) = keys.split_once(':').unwrap();
        let auth_message = "n=user,r=rOprNGfwEbeRWgbNEkqO,\
            r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,\
            i=4096,c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0";
        let signature = hmac(
            &STANDARD.decode(server_key).unwrap(),
            &[auth_message.as_bytes()],
        );
        assert_eq!(
            STANDARD.encode(signature),
            "6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4="
        );
    }

    #[test]
    fn a_new_verifier_never_holds_the_password_and_is_quote_safe() {
        let password = new_password().unwrap();
        assert_eq!(password.expose().len(), PASSWORD_LENGTH);
        assert!(password.expose().bytes().all(|b| b.is_ascii_alphanumeric()));
        let made = verifier(&password).unwrap();
        assert!(made.as_str().starts_with("SCRAM-SHA-256$4096:"));
        assert!(!made.as_str().contains(password.expose()));
        assert!(
            made.as_str()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/=$:-".contains(&b))
        );
        assert_eq!(format!("{made:?}"), "ScramVerifier([redacted])");
        let again = verifier(&password).unwrap();
        assert_ne!(made.as_str(), again.as_str(), "a new salt each time");
        assert_ne!(new_password().unwrap(), password);
    }

    #[test]
    fn a_password_that_could_break_the_quote_is_refused() {
        for bad in ["", "a'b", "a b", "p\u{e4}ss"] {
            assert!(verifier(&Secret::new(bad)).is_err(), "{bad:?}");
        }
    }
}
