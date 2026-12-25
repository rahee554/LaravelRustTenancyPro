//! The seal of a server record: HMAC-SHA256 under a key that is not in the database.

use std::fmt::Write as _;

use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::Sha256;

use crate::secret::Secret;
use crate::servers::{ServerError, ServerRecord};

/// The variable that holds the key of the record seals, at least 32 characters.
pub(super) const REGISTRY_KEY_ENV: &str = "TENANCY_PRO_REGISTRY_KEY";

pub(super) fn seal_with(key: &Secret, record: &ServerRecord) -> Result<String, ServerError> {
    if key.expose().len() < 32 {
        return Err(ServerError::NoKey);
    }
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key.expose().as_bytes()).map_err(|_| ServerError::NoKey)?;
    for part in [
        "tenancy-pro server record 1",
        &record.name,
        record.engine.name(),
        &record.address,
        &record.username,
        &record.password_env,
        &record.ca_file,
        // `None` and every text stay different.
        if record.fingerprint.is_some() {
            "trusted"
        } else {
            "untrusted"
        },
        record.fingerprint.as_deref().unwrap_or_default(),
    ] {
        mac.update(&(part.len() as u64).to_le_bytes());
        mac.update(part.as_bytes());
    }
    let mut out = String::with_capacity(64);
    for byte in mac.finalize().into_bytes().iter() {
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}
