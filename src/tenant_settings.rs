// Adapted from laravel-rust-tenancy (MIT, Copyright (c) 2026 Jonathan MacGregor), references/laravel-rust-tenancy/src/settings.rs
//! Per-tenant settings: named string values each tenant keeps for itself, such as its display name
//! or the address its emails come from.
//!
//! The store is framework-independent. A [`SettingsBackend`] holds the values; this module checks
//! names and values and makes sure every operation runs for one tenant. With the `laravel`
//! feature, `CentralSettingsStore` keeps them as one JSON object in the tenant's own row of the
//! central `tenants` table (its `settings` column).
//!
//! **Every operation takes a [`TenantScope`]**, which only a resolved, servable tenant can produce,
//! on the store and on the backend alike. There is no central variant and no bare tenant-id
//! variant, so central code can't read or write a tenant's settings by name without entering that
//! tenant first. A missing tenant is an error
//! ([`ScopeError::Missing`](crate::scope::ScopeError::Missing)), never a fallback to the central
//! database.
//!
//! Values are stored as strings. The caller serialises anything richer. A credential, such as a
//! tenant's own mail password, goes through [`set_secret`](TenantSettings::set_secret): it is
//! encrypted at rest and read back as a [`Secret`](crate::Secret). [`set`](TenantSettings::set)
//! stores plain text.
//!
//! ```no_run
//! use laravel_rust_tenancy_pro::scope::TenantScope;
//! use laravel_rust_tenancy_pro::tenant_settings::TenantSettings;
//!
//! # async fn example<B: laravel_rust_tenancy_pro::tenant_settings::SettingsBackend>(
//! #     backend: &B, scope: &TenantScope,
//! # ) -> Result<(), laravel_rust_tenancy_pro::tenant_settings::SettingsError> {
//! let settings = TenantSettings::new(backend);
//! settings.set(scope, "invoice.footer", "Thanks for your business").await?;
//! let footer = settings.get(scope, "invoice.footer").await?;
//! # let _ = footer;
//! # Ok(()) }
//! ```

use std::fmt;
use std::future::Future;
use std::str::FromStr;

use crate::backend::BackendError;
use crate::scope::TenantScope;

mod error;
mod secrets;
#[cfg(feature = "laravel")]
mod store;
mod validate;
pub use error::SettingsError;
pub use secrets::{SECRET_PREFIX, SettingsCipher};
#[cfg(feature = "laravel")]
pub use store::CentralSettingsStore;
use validate::{check_address, check_header_text, check_name, check_value_length};

/// The setting [`TenantSettings::app_name`] reads.
pub const APP_NAME: &str = "app.name";
/// The setting [`TenantSettings::mail_from`] reads the address from.
pub const MAIL_FROM_ADDRESS: &str = "mail.from.address";
/// The setting [`TenantSettings::mail_from`] reads the display name from.
pub const MAIL_FROM_NAME: &str = "mail.from.name";

/// The longest a setting's name may be, in bytes.
pub const MAX_NAME_LENGTH: usize = 191;
/// The longest a setting's value may be, in bytes.
pub const MAX_VALUE_LENGTH: usize = 60_000;
/// The longest a header-bound value (app name, sender name) may be, in bytes.
pub const MAX_HEADER_TEXT_LENGTH: usize = 320;

/// The storage behind the store. Every method takes the [`TenantScope`] itself, not a bare tenant
/// id, so a backend can only be asked about a tenant that was resolved and is servable, and never
/// about the central database.
///
/// Through [`TenantSettings`], keys arrive checked: the name is 1 to [`MAX_NAME_LENGTH`] bytes
/// with no control characters, and the value is at most [`MAX_VALUE_LENGTH`] bytes.
pub trait SettingsBackend: Send + Sync {
    /// The stored value of `name` for the scope's tenant, or `None`.
    fn get(
        &self,
        scope: &TenantScope,
        name: &str,
    ) -> impl Future<Output = Result<Option<String>, BackendError>> + Send;

    /// Stores `value` as `name` for the scope's tenant, replacing any earlier one.
    fn put(
        &self,
        scope: &TenantScope,
        name: &str,
        value: &str,
    ) -> impl Future<Output = Result<(), BackendError>> + Send;

    /// Removes `name` for the scope's tenant. Returns whether it had a value.
    fn forget(
        &self,
        scope: &TenantScope,
        name: &str,
    ) -> impl Future<Output = Result<bool, BackendError>> + Send;

    /// Removes every setting of the scope's tenant, for a tenant being deleted. Returns how many
    /// went.
    fn forget_all(
        &self,
        scope: &TenantScope,
    ) -> impl Future<Output = Result<u64, BackendError>> + Send;
}

/// The sender of a tenant's emails: an address and an optional display name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailFrom {
    /// The address the mail is sent from.
    pub address: String,
    /// The name shown with the address, if any.
    pub name: Option<String>,
}

/// The per-tenant settings store. Borrows a backend; holds no tenant state of its own.
#[derive(Debug)]
pub struct TenantSettings<'a, B: SettingsBackend> {
    backend: &'a B,
}

impl<'a, B: SettingsBackend> TenantSettings<'a, B> {
    /// A store over `backend`.
    pub fn new(backend: &'a B) -> Self {
        Self { backend }
    }

    /// The scope's setting `name`, or `None` when it has none.
    ///
    /// # Errors
    ///
    /// [`SettingsError::InvalidSetting`] for a bad name, [`SettingsError::Encrypted`] for a
    /// secret (its stored text is never returned), or the backend's error.
    pub async fn get(
        &self,
        scope: &TenantScope,
        name: &str,
    ) -> Result<Option<String>, SettingsError> {
        check_name(name)?;
        match self.backend.get(scope, name).await? {
            Some(value) if value.starts_with(SECRET_PREFIX) => Err(SettingsError::Encrypted {
                name: name.to_owned(),
            }),
            value => Ok(value),
        }
    }

    /// The scope's setting `name`, or `default` when it has none.
    ///
    /// # Errors
    ///
    /// As [`get`](Self::get).
    pub async fn get_or(
        &self,
        scope: &TenantScope,
        name: &str,
        default: &str,
    ) -> Result<String, SettingsError> {
        Ok(self
            .get(scope, name)
            .await?
            .unwrap_or_else(|| default.to_owned()))
    }

    /// Sets the scope's setting `name` to `value`.
    ///
    /// # Errors
    ///
    /// [`SettingsError::InvalidSetting`] for a bad name, or a value longer than
    /// [`MAX_VALUE_LENGTH`] bytes or starting with [`SECRET_PREFIX`], and the backend's error.
    pub async fn set(
        &self,
        scope: &TenantScope,
        name: &str,
        value: &str,
    ) -> Result<(), SettingsError> {
        check_name(name)?;
        check_value_length(name, value)?;
        if value.starts_with(SECRET_PREFIX) {
            return Err(validate::invalid(
                name,
                "a plain value can't start with `enc:v1:`, which marks a secret",
            ));
        }
        Ok(self.backend.put(scope, name, value).await?)
    }

    /// The scope's setting `name` parsed as `T` (via [`FromStr`]), or `None` when it has none.
    ///
    /// # Errors
    ///
    /// [`SettingsError::Decode`] when the stored text doesn't parse (the value is not reported),
    /// and as [`get`](Self::get).
    pub async fn get_as<T: FromStr>(
        &self,
        scope: &TenantScope,
        name: &str,
    ) -> Result<Option<T>, SettingsError> {
        match self.get(scope, name).await? {
            Some(raw) => raw
                .parse::<T>()
                .map(Some)
                .map_err(|_| SettingsError::Decode {
                    name: name.to_owned(),
                }),
            None => Ok(None),
        }
    }

    /// The scope's setting `name` parsed as `T`, or `default` when it has none.
    ///
    /// # Errors
    ///
    /// As [`get_as`](Self::get_as).
    pub async fn get_as_or<T: FromStr>(
        &self,
        scope: &TenantScope,
        name: &str,
        default: T,
    ) -> Result<T, SettingsError> {
        Ok(self.get_as(scope, name).await?.unwrap_or(default))
    }

    /// Sets the scope's setting `name` to `value` rendered with [`Display`](fmt::Display).
    ///
    /// # Errors
    ///
    /// As [`set`](Self::set), checked on the rendered text.
    pub async fn set_as<T: fmt::Display>(
        &self,
        scope: &TenantScope,
        name: &str,
        value: &T,
    ) -> Result<(), SettingsError> {
        self.set(scope, name, &value.to_string()).await
    }

    /// Removes the scope's setting `name`. Returns whether it had one.
    ///
    /// # Errors
    ///
    /// [`SettingsError::InvalidSetting`] for a bad name, and the backend's error.
    pub async fn forget(&self, scope: &TenantScope, name: &str) -> Result<bool, SettingsError> {
        check_name(name)?;
        Ok(self.backend.forget(scope, name).await?)
    }

    /// Removes every setting of the scope's tenant. Returns how many went.
    ///
    /// # Errors
    ///
    /// The backend's error.
    pub async fn forget_all(&self, scope: &TenantScope) -> Result<u64, SettingsError> {
        Ok(self.backend.forget_all(scope).await?)
    }

    /// The scope's application name: its [`APP_NAME`] setting, or `default` when it has none.
    ///
    /// # Errors
    ///
    /// [`SettingsError::InvalidSetting`] when the stored name isn't valid header text.
    pub async fn app_name(
        &self,
        scope: &TenantScope,
        default: &str,
    ) -> Result<String, SettingsError> {
        match self.get(scope, APP_NAME).await? {
            Some(name) => {
                check_header_text(APP_NAME, &name)?;
                Ok(name)
            }
            None => Ok(default.to_owned()),
        }
    }

    /// Sets the scope's application name.
    ///
    /// # Errors
    ///
    /// [`SettingsError::InvalidSetting`] for an empty, over-long or control-character name.
    pub async fn set_app_name(&self, scope: &TenantScope, name: &str) -> Result<(), SettingsError> {
        check_header_text(APP_NAME, name)?;
        self.set(scope, APP_NAME, name).await
    }

    /// The sender of the scope's emails. With an address setting, that address with its name
    /// setting (or the app name when there is none). Without one, `default` unchanged.
    ///
    /// # Errors
    ///
    /// [`SettingsError::InvalidSetting`] when a stored value isn't a valid address or header text.
    pub async fn mail_from(
        &self,
        scope: &TenantScope,
        default: &MailFrom,
    ) -> Result<MailFrom, SettingsError> {
        let Some(address) = self.get(scope, MAIL_FROM_ADDRESS).await? else {
            return Ok(default.clone());
        };
        check_address(&address)?;
        let name = match self.get(scope, MAIL_FROM_NAME).await? {
            Some(name) => {
                check_header_text(MAIL_FROM_NAME, &name)?;
                Some(name)
            }
            // No sender name setting: use the tenant's app name, if it has one, else the default's.
            None => match self.get(scope, APP_NAME).await? {
                Some(app) => {
                    check_header_text(APP_NAME, &app)?;
                    Some(app)
                }
                None => default.name.clone(),
            },
        };
        Ok(MailFrom { address, name })
    }

    /// Sets the scope's sender address, and its display name. Without a name, the stored name is
    /// removed, so [`mail_from`](Self::mail_from) falls back to the app name.
    ///
    /// The mail provider still decides what it sends from: most only send from verified domains.
    ///
    /// # Errors
    ///
    /// [`SettingsError::InvalidSetting`] for an address that isn't one, or a name that isn't valid
    /// header text, and the backend's error.
    pub async fn set_mail_from(
        &self,
        scope: &TenantScope,
        address: &str,
        name: Option<&str>,
    ) -> Result<(), SettingsError> {
        check_address(address)?;
        if let Some(name) = name {
            check_header_text(MAIL_FROM_NAME, name)?;
        }
        self.set(scope, MAIL_FROM_ADDRESS, address).await?;
        match name {
            Some(name) => self.set(scope, MAIL_FROM_NAME, name).await,
            None => self.forget(scope, MAIL_FROM_NAME).await.map(|_| ()),
        }
    }
}

#[cfg(test)]
mod tests;
