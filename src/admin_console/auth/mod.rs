//! Signing in and out, one-time codes and the checks on a change.

pub(crate) mod csrf;
pub(crate) mod fresh_code;
pub(crate) mod keys;
pub(crate) mod link;
pub(crate) mod redeem;
pub(crate) mod sign_out;
pub(crate) mod step_up;
pub(crate) mod totp;

/// A random text of `length` letters and digits from the operating system.
pub(crate) fn random(length: usize) -> laravel::Result<String> {
    laravel_core::str::try_random(length)
        .map_err(|_| laravel::Error::msg("no randomness from the operating system"))
}
