// Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/impersonation.rs

//! The token's shape, and with the `laravel` feature, issuing and verifying its secret.
//!
//! A token is `selector.verifier`: 24 letters or digits, a dot, then 48 letters or digits, about
//! 285 bits of secret. The selector finds the row; the verifier is checked against the row's
//! password hash, and is never stored.

#[cfg(feature = "laravel")]
use super::{IssueError, IssueRequest, StoredToken};
#[cfg(feature = "laravel")]
use crate::secret::Secret;

/// Characters in a token's lookup half.
pub const SELECTOR_LENGTH: usize = 24;

/// Characters in a token's secret half.
pub const VERIFIER_LENGTH: usize = 48;

/// Splits a presented token into its selector and verifier, if it has exactly the expected shape.
/// Anything else, including a stray dot or a non-alphanumeric byte, returns `None`.
#[must_use]
pub fn parse(token: &str) -> Option<(&str, &str)> {
    let (selector, verifier) = token.split_once('.')?;
    let well_formed = |part: &str, length: usize| {
        part.len() == length && part.bytes().all(|b| b.is_ascii_alphanumeric())
    };
    (well_formed(selector, SELECTOR_LENGTH) && well_formed(verifier, VERIFIER_LENGTH))
        .then_some((selector, verifier))
}

/// A newly issued token: the row to store (holding only the hash) and the secret to give the
/// caller once. The secret is the only copy of the token.
#[cfg(feature = "laravel")]
pub struct Issued {
    /// The row to store in the central table.
    pub row: StoredToken,
    /// The token, `selector.verifier`. Put it in the consume route's link; never log it.
    pub secret: Secret,
}

/// Issues a token for `request`, valid from `now` (Unix seconds). Validates the request first.
///
/// Randomness comes from the framework's `try_random`, which fails rather than panics. The
/// verifier is hashed with the framework's password hash; only that hash is stored.
///
/// # Errors
///
/// As [`IssueRequest::validate`], or [`IssueError::Random`] and [`IssueError::Hash`].
#[cfg(feature = "laravel")]
pub async fn issue(request: &IssueRequest, now: i64) -> Result<Issued, IssueError> {
    request.validate()?;
    let selector =
        laravel_core::str::try_random(SELECTOR_LENGTH).map_err(|_| IssueError::Random)?;
    let verifier =
        laravel_core::str::try_random(VERIFIER_LENGTH).map_err(|_| IssueError::Random)?;
    let hash = laravel::hash::make(&verifier)
        .await
        .map_err(|_| IssueError::Hash)?;
    let row = request.row(selector.clone(), hash.into_string(), now);
    Ok(Issued {
        row,
        secret: Secret::new(format!("{selector}.{verifier}")),
    })
}

/// Whether `verifier` matches the stored `hash`. The comparison is the framework's password
/// check, which is constant-time with respect to the secret.
#[cfg(feature = "laravel")]
pub async fn verify(verifier: &str, hash: &str) -> bool {
    laravel::hash::check(verifier, hash).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_parse_only_in_their_exact_shape() {
        let good = format!("{}.{}", "a".repeat(24), "B".repeat(48));
        assert!(parse(&good).is_some());
        for bad in [
            String::new(),
            "a".repeat(73),
            format!("{}.{}", "a".repeat(23), "B".repeat(48)),
            format!("{}.{}x", "a".repeat(24), "B".repeat(48)),
            format!("{}.{}", "a".repeat(24), "B".repeat(47) + "-"),
            format!("{}.{}.", "a".repeat(24), "B".repeat(48)),
        ] {
            assert!(parse(&bad).is_none(), "{bad}");
        }
    }
}
