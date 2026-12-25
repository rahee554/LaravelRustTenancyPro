//! `TENANCY_PRO_ADMIN_TOKEN`, the server's own secret for the console: 32 random bytes written as
//! 64 lowercase hexadecimal digits. It is asked for at sign-in, and links and sessions are stored
//! as keyed hashes under it, so writing to the central database is not enough to make one and
//! changing the token ends them all.

use std::convert::Infallible;
use std::str::FromStr;

use super::auth::random;
use super::secrets::hash_token;
use crate::secret::Secret;

/// Digits of a token.
const DIGITS: usize = 64;
/// Fewer different digits than this is not a random value.
const DISTINCT: usize = 10;

/// The configured token. `Debug` shows nothing of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdminToken(Secret);

impl AdminToken {
    /// The value, for keyed hashing and comparison only.
    pub(crate) const fn secret(&self) -> &Secret {
        &self.0
    }
}

impl Default for AdminToken {
    fn default() -> Self {
        Self(Secret::new(""))
    }
}

impl FromStr for AdminToken {
    type Err = Infallible;

    /// Takes any text: the boot gate judges it, so that no parse error can quote the value.
    fn from_str(value: &str) -> Result<Self, Infallible> {
        Ok(Self(Secret::new(value)))
    }
}

/// Why this token is refused. The message never holds the value.
pub(crate) fn check(token: &AdminToken) -> Result<(), &'static str> {
    let digits = token.0.expose().as_bytes();
    if digits.is_empty() {
        return Err(
            "TENANCY_PRO_ADMIN_TOKEN is required: run `tenancy:admin-token` while \
                    TENANCY_PRO_ADMIN=false and put the value in the environment",
        );
    }
    let hex = |b: &u8| b.is_ascii_digit() || (b'a'..=b'f').contains(b);
    let distinct = (b'0'..=b'9')
        .chain(b'a'..=b'f')
        .filter(|digit| digits.contains(digit))
        .count();
    let repeats = |period: usize| digits.iter().skip(period).zip(digits).all(|(a, b)| a == b);
    if digits.len() != DIGITS
        || !digits.iter().all(hex)
        || distinct < DISTINCT
        || (1..=DIGITS / 2).any(repeats)
    {
        return Err(
            "TENANCY_PRO_ADMIN_TOKEN must be 64 lowercase hexadecimal digits made by \
                    `tenancy:admin-token`, not a typed, short or repeated value",
        );
    }
    Ok(())
}

/// A new random token.
pub(crate) fn generate() -> laravel::Result<Secret> {
    // The SHA-256 of 64 random letters and digits: 32 random bytes as hex.
    Ok(hash_token(&random(DIGITS)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(value: &str) -> AdminToken {
        value.parse().expect("infallible")
    }

    const GOOD: &str = "9f1c0b7a4e2d8c6035a1be74d90f2c8e6b3a517d0c9e4f28a7b6d5c30e1f4a92";

    #[test]
    fn only_a_random_looking_64_digit_value_is_accepted() {
        assert_eq!(check(&token(GOOD)), Ok(()));
        let upper = GOOD.to_ascii_uppercase();
        let short = &GOOD[..62];
        let repeated = "0123456789abcdef".repeat(4);
        let few = "0".repeat(32) + &"1".repeat(32);
        for bad in [
            "",
            "changeme",
            short,
            &upper,
            &repeated,
            &few,
            &"a".repeat(64),
        ] {
            let error = check(&token(bad)).expect_err(bad);
            assert!(bad.is_empty() || !error.contains(bad), "{error}");
        }
    }

    #[test]
    fn generated_tokens_pass_differ_and_never_print() {
        let (one, two) = (generate().unwrap(), generate().unwrap());
        assert_ne!(one, two);
        let parsed = token(one.expose());
        assert_eq!(check(&parsed), Ok(()));
        assert!(!format!("{parsed:?} {parsed:#?}").contains(one.expose()));
    }
}
