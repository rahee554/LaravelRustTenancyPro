//! Secret settings: values that are encrypted at rest and read back as a [`Secret`].
//!
//! A secret is stored as [`SECRET_PREFIX`] followed by the cipher's payload. The encrypted text
//! starts with the tenant id and the setting's name, so a stored value copied to another tenant or
//! another setting is refused. The framework's encrypter takes no associated data, so the two
//! travel inside the authenticated plaintext. Putting an older value of the same tenant and
//! setting back is not detected.
//!
//! Nothing here caches a decrypted value. Every [`get_secret`](TenantSettings::get_secret) reads
//! the store and decrypts again. The memory of a [`Secret`] is not zeroed when it is dropped.

use super::validate::{check_name, check_value_length};
use super::{SettingsBackend, SettingsError, TenantSettings};
use crate::scope::TenantScope;
use crate::secret::Secret;

/// How a stored secret starts. [`set`](TenantSettings::set) refuses a plain value that starts
/// with it.
pub const SECRET_PREFIX: &str = "enc:v1:";

/// Keeps a setting's encrypted text apart from anything else the application encrypts with the
/// same key.
const LABEL: &str = "tenancy-pro.setting:";

/// Authenticated encryption for secret settings.
///
/// With the `laravel` feature the framework's `laravel::crypt::Encrypter` is one: it encrypts with
/// the current `APP_KEY` and decrypts with it or with a key of `APP_PREVIOUS_KEYS`.
///
/// An implementation must detect a changed payload and a wrong key. Returning changed text instead
/// of `None` breaks the binding of a secret to its tenant.
pub trait SettingsCipher: Send + Sync {
    /// Encrypts `plain`. `None` when it cannot.
    fn seal_text(&self, plain: &str) -> Option<String>;

    /// Decrypts a payload from [`seal_text`](Self::seal_text). `None` for a wrong key or a damaged
    /// payload.
    fn open_text(&self, payload: &str) -> Option<String>;
}

#[cfg(feature = "laravel")]
impl SettingsCipher for laravel::crypt::Encrypter {
    fn seal_text(&self, plain: &str) -> Option<String> {
        self.encrypt_string(plain).ok()
    }

    fn open_text(&self, payload: &str) -> Option<String> {
        self.decrypt_string(payload).ok()
    }
}

/// The start of the encrypted text. The lengths make it unambiguous: no other tenant and name
/// produce a text that starts the same way.
fn binding(scope: &TenantScope, name: &str) -> String {
    let id = scope.tenant_id().as_str();
    format!("{LABEL}{}:{id}{}:{name}", id.len(), name.len())
}

fn refused(name: &str, reason: &'static str) -> SettingsError {
    SettingsError::Secret {
        name: name.to_owned(),
        reason,
    }
}

/// The secret in `stored`, when it was encrypted for this tenant and name.
fn open<C: SettingsCipher + ?Sized>(
    scope: &TenantScope,
    name: &str,
    stored: &str,
    cipher: &C,
) -> Result<Secret, SettingsError> {
    let payload = stored
        .strip_prefix(SECRET_PREFIX)
        .ok_or_else(|| refused(name, "the stored value is not encrypted"))?;
    let text = cipher
        .open_text(payload)
        .ok_or_else(|| refused(name, "wrong key or damaged value"))?;
    text.strip_prefix(&binding(scope, name))
        .map(Secret::new)
        .ok_or_else(|| {
            refused(
                name,
                "the value was encrypted for another tenant or setting",
            )
        })
}

impl<B: SettingsBackend> TenantSettings<'_, B> {
    /// Stores `value` as `name`, encrypted for the scope's tenant.
    ///
    /// # Errors
    ///
    /// [`SettingsError::InvalidSetting`] for a bad name, or when the encrypted value is longer
    /// than [`MAX_VALUE_LENGTH`](super::MAX_VALUE_LENGTH) bytes (encrypting makes a value about
    /// 1.8 times longer), [`SettingsError::Secret`] when it cannot be encrypted, and the
    /// backend's error.
    pub async fn set_secret<C: SettingsCipher + ?Sized>(
        &self,
        scope: &TenantScope,
        name: &str,
        value: &Secret,
        cipher: &C,
    ) -> Result<(), SettingsError> {
        check_name(name)?;
        let text = binding(scope, name) + value.expose();
        let payload = cipher
            .seal_text(&text)
            .ok_or_else(|| refused(name, "the value could not be encrypted"))?;
        let stored = format!("{SECRET_PREFIX}{payload}");
        check_value_length(name, &stored)?;
        Ok(self.backend.put(scope, name, &stored).await?)
    }

    /// The scope's secret `name`, or `None` when it has no setting of that name.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Secret`] when the stored value is plain, was encrypted with a key the
    /// cipher does not have, was damaged, or belongs to another tenant or setting. None of these
    /// reads as `None` or as an empty secret. Also a bad name and the backend's error.
    pub async fn get_secret<C: SettingsCipher + ?Sized>(
        &self,
        scope: &TenantScope,
        name: &str,
        cipher: &C,
    ) -> Result<Option<Secret>, SettingsError> {
        check_name(name)?;
        match self.backend.get(scope, name).await? {
            Some(stored) => open(scope, name, &stored, cipher).map(Some),
            None => Ok(None),
        }
    }

    /// Encrypts the stored value of `name` with the cipher's current key: a plain value becomes a
    /// secret, and a secret under an earlier key is encrypted again. Returns whether there was a
    /// value.
    ///
    /// Use it to encrypt values stored before, and after a key change. It reads, then writes: a
    /// [`set`](Self::set) between the two is overwritten.
    ///
    /// # Errors
    ///
    /// As [`get_secret`](Self::get_secret) for a secret that cannot be decrypted (it is left as it
    /// is), and as [`set_secret`](Self::set_secret).
    pub async fn encrypt_stored<C: SettingsCipher + ?Sized>(
        &self,
        scope: &TenantScope,
        name: &str,
        cipher: &C,
    ) -> Result<bool, SettingsError> {
        check_name(name)?;
        let Some(stored) = self.backend.get(scope, name).await? else {
            return Ok(false);
        };
        let value = if stored.starts_with(SECRET_PREFIX) {
            open(scope, name, &stored, cipher)?
        } else {
            Secret::new(stored)
        };
        self.set_secret(scope, name, &value, cipher).await?;
        Ok(true)
    }
}

#[cfg(all(test, feature = "laravel"))]
mod tests;
