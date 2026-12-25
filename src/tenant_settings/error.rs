//! [`SettingsError`]: why a settings operation failed. No variant carries a setting's value.

use std::fmt;

use crate::backend::BackendError;
use crate::scope::ScopeError;

/// Why a settings operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SettingsError {
    /// The name or value is not allowed. `reason` never contains the value itself.
    InvalidSetting {
        /// The setting's name, cut to [`MAX_NAME_LENGTH`](super::MAX_NAME_LENGTH) bytes.
        name: String,
        /// Why it was refused.
        reason: &'static str,
    },
    /// No tenant scope (or an unservable tenant). Returned by the scope, never bypassed.
    Scope(ScopeError),
    /// The backend failed. Its message never carries a credential.
    Backend(BackendError),
    /// The stored value could not be parsed as the requested type. The value is never included.
    Decode {
        /// The setting's name.
        name: String,
    },
    /// The setting holds a secret. Read it with [`get_secret`](super::TenantSettings::get_secret).
    Encrypted {
        /// The setting's name.
        name: String,
    },
    /// A secret could not be written or read. The value is never included.
    Secret {
        /// The setting's name.
        name: String,
        /// Why it was refused.
        reason: &'static str,
    },
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSetting { name, reason } => {
                // Escaped: a name refused for its control characters must not forge log lines.
                let name = name.escape_debug();
                write!(f, "invalid tenant setting `{name}`: {reason}")
            }
            Self::Scope(err) => write!(f, "{err}"),
            Self::Backend(err) => write!(f, "tenant settings backend failed: {err}"),
            Self::Decode { name } => {
                write!(
                    f,
                    "tenant setting `{name}` could not be decoded as the requested type"
                )
            }
            Self::Encrypted { name } => {
                let name = name.escape_debug();
                write!(
                    f,
                    "tenant setting `{name}` is a secret; read it with get_secret"
                )
            }
            Self::Secret { name, reason } => {
                let name = name.escape_debug();
                write!(f, "tenant secret `{name}` was refused: {reason}")
            }
        }
    }
}

impl std::error::Error for SettingsError {}

impl From<ScopeError> for SettingsError {
    fn from(err: ScopeError) -> Self {
        Self::Scope(err)
    }
}

impl From<BackendError> for SettingsError {
    fn from(err: BackendError) -> Self {
        Self::Backend(err)
    }
}
