//! Module errors and key validation.

use std::fmt;

/// Why a module catalog or a module selection was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ModuleError {
    /// The key does not match `[a-z0-9][a-z0-9_-]{0,63}`.
    InvalidKey(String),
    /// Two specs use the same key.
    DuplicateKey(String),
    /// A module requires a module that is not in the catalog.
    UnknownDependency {
        /// The module that declares the dependency.
        module: String,
        /// The missing dependency.
        requires: String,
    },
    /// The dependencies form a loop. The list is the cycle, in order.
    Cycle(Vec<String>),
    /// A tenant asked for a module the catalog does not know.
    UnknownModule(String),
    /// A module is being disabled while another enabled module still needs it.
    StillRequired {
        /// The module that was asked to be disabled.
        module: String,
        /// The enabled module that still depends on it.
        by: String,
    },
}

/// The two variants that carry an unchecked key escape it, so it cannot forge log lines.
impl fmt::Display for ModuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKey(key) => write!(
                f,
                "invalid module key `{}`: use [a-z0-9][a-z0-9_-]{{0,63}}",
                key.escape_debug()
            ),
            Self::DuplicateKey(key) => write!(f, "module `{key}` is defined more than once"),
            Self::UnknownDependency { module, requires } => {
                write!(
                    f,
                    "module `{module}` requires `{requires}`, which is not in the catalog"
                )
            }
            Self::Cycle(cycle) => write!(f, "module dependency cycle: {}", cycle.join(" -> ")),
            Self::UnknownModule(key) => write!(f, "unknown module `{}`", key.escape_debug()),
            Self::StillRequired { module, by } => {
                write!(
                    f,
                    "cannot disable `{module}`: enabled module `{by}` requires it"
                )
            }
        }
    }
}

impl std::error::Error for ModuleError {}

/// Checks a module key against the documented format.
pub fn validate_key(key: &str) -> Result<(), ModuleError> {
    let valid = !key.is_empty()
        && key.len() <= 64
        && key.as_bytes()[0].is_ascii_alphanumeric()
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if valid {
        Ok(())
    } else {
        Err(ModuleError::InvalidKey(key.to_owned()))
    }
}
