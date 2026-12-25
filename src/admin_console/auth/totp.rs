//! One-time codes (RFC 6238: SHA-1, 6 digits, 30 seconds, one step of skew) through `totp-rs`.
//! Secrets are kept as base32 text in a [`Secret`].

use totp_rs::{Builder, Secret as TotpSecret, Totp};

use super::random;
use crate::secret::Secret;

/// Letters and digits in a new secret: about 190 random bits.
const SECRET_LENGTH: usize = 32;
/// The name authenticator apps show.
const ISSUER: &str = "Tenancy admin";

/// A new random secret, base32.
pub(crate) fn new_secret() -> laravel::Result<Secret> {
    let bytes = random(SECRET_LENGTH)?.into_bytes().into_boxed_slice();
    Ok(Secret::new(TotpSecret::new(bytes).to_base32()))
}

fn totp(secret: &Secret, operator: &str) -> laravel::Result<Totp> {
    // The errors of `totp-rs` are dropped: nothing about a secret may reach a log.
    let unusable = || laravel::Error::msg("the one-time code secret is not usable");
    let secret = TotpSecret::try_from_base32(secret.expose()).map_err(|_| unusable())?;
    Builder::new()
        .with_secret(secret)
        .with_account_name(operator.to_owned())
        .with_issuer(Some(ISSUER.to_owned()))
        .build()
        .map_err(|_| unusable())
}

/// The `otpauth://` address an authenticator app takes. It holds the secret.
pub(crate) fn address(secret: &Secret, operator: &str) -> laravel::Result<Secret> {
    let url = totp(secret, operator)?
        .to_url()
        .map_err(|_| laravel::Error::msg("no otpauth address for this operator"))?;
    Ok(Secret::new(url))
}

/// The time step `code` belongs to, when it is right at `now`. The caller claims the step, so a
/// code works once.
pub(crate) fn matched_step(
    secret: &Secret,
    operator: &str,
    code: &str,
    now: i64,
) -> laravel::Result<Option<i64>> {
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let Ok(time) = u64::try_from(now) else {
        return Ok(None);
    };
    let step = totp(secret, operator)?.check(code, time);
    Ok(step.and_then(|step| i64::try_from(step).ok()))
}

/// The code for `now`, for tests.
#[cfg(all(test, feature = "sqlite"))]
pub(crate) fn code_at(secret: &Secret, operator: &str, now: i64) -> String {
    let totp = totp(secret, operator).expect("a usable secret");
    totp.generate(u64::try_from(now).expect("after 1970"))
        .to_string()
}
