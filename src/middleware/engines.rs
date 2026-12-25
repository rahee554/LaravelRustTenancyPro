//! The engines an application has configured for its tenants, and which one a tenant's database is
//! on (ADR-0012 part A).
//!
//! The engine is stored with the tenant ([`TenantDatabase::engine`], the column
//! `tenants.db_engine`). [`TenantEngines::resolve`] is the one place that turns it into a
//! [`TenantEngine`]: the HTTP layer, the queue worker (and [`run_each`](crate::run_each)) and
//! `tenant:seed` all ask it.
//!
//! | Stored | Used |
//! |---|---|
//! | nothing | the application's default engine |
//! | the name of a configured engine | that one |
//! | the name of any other engine | none: [`EngineError::NotConfigured`] |

use std::fmt;

use laravel::container::Inject;
use laravel::context::Context;

use super::engine::TenantEngine;
use crate::optional::optional;
use crate::pool::ConnectionEngine;
use crate::tenant::TenantDatabase;

/// Every engine this application serves tenants on: a default, and at most one other of each kind.
/// `Debug` prints no path and no credential.
///
/// ```ignore
/// let engines = TenantEngines::new(TenantEngine::MySql)
///     .with(TenantEngine::sqlite(directory))?
///     .with(TenantEngine::postgres(postgres_settings))?;
/// let tenancy = TenantConnection::from_config(&config)?.with_engine(engines);
/// ```
///
/// One [`TenantEngine`] converts into a `TenantEngines` with nothing but its default, so an
/// application with one engine does not need this type.
#[derive(Clone, Debug)]
pub struct TenantEngines {
    default: TenantEngine,
    others: Vec<TenantEngine>,
}

impl TenantEngines {
    /// `default` serves every tenant whose record names no engine. It is the only engine until
    /// [`with`](Self::with) adds others.
    pub fn new(default: TenantEngine) -> Self {
        Self {
            default,
            others: Vec::new(),
        }
    }

    /// Adds an engine for the tenants whose record names it.
    ///
    /// # Errors
    ///
    /// [`EngineError::Duplicate`] when an engine of the same kind is there already: the record
    /// names a kind, so it could not say which of the two is meant.
    pub fn with(mut self, other: TenantEngine) -> Result<Self, EngineError> {
        if self.get(other.kind()).is_some() {
            return Err(EngineError::Duplicate(other.kind()));
        }
        self.others.push(other);
        Ok(self)
    }

    /// The engine of the tenants whose record names none.
    pub fn default_engine(&self) -> &TenantEngine {
        &self.default
    }

    /// The configured engine of this kind.
    pub fn get(&self, kind: ConnectionEngine) -> Option<&TenantEngine> {
        self.all().find(|engine| engine.kind() == kind)
    }

    /// The kinds that are configured, the default first.
    pub fn kinds(&self) -> Vec<ConnectionEngine> {
        self.all().map(TenantEngine::kind).collect()
    }

    /// The engine `database` is on: the stored one, or the default when the record names none.
    ///
    /// # Errors
    ///
    /// [`EngineError::NotConfigured`] when the record names an engine this application has not
    /// configured. Nothing falls back to another engine.
    pub fn resolve(&self, database: &TenantDatabase) -> Result<&TenantEngine, EngineError> {
        match database.engine {
            None => Ok(&self.default),
            Some(kind) => self.get(kind).ok_or(EngineError::NotConfigured(kind)),
        }
    }

    /// The engine, when there is only one.
    pub(crate) fn only(&self) -> Option<&TenantEngine> {
        self.others.is_empty().then_some(&self.default)
    }

    fn all(&self) -> impl Iterator<Item = &TenantEngine> {
        std::iter::once(&self.default).chain(&self.others)
    }
}

impl From<TenantEngine> for TenantEngines {
    fn from(only: TenantEngine) -> Self {
        Self::new(only)
    }
}

/// Why a tenant has no usable engine. The messages name engines only, never a tenant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EngineError {
    /// The tenant's database is on an engine the application has not configured.
    NotConfigured(ConnectionEngine),
    /// Two engines of one kind were given.
    Duplicate(ConnectionEngine),
    /// The container holds a [`TenantEngines`] and a [`TenantEngine`] that is not its default.
    Conflict,
    /// The named type is registered in the container and cannot be built.
    Unavailable(&'static str),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConfigured(kind) => write!(
                f,
                "the tenant's database is on `{kind}`, which this application has not configured"
            ),
            Self::Duplicate(kind) => {
                write!(f, "two tenant database engines of the kind `{kind}`")
            }
            Self::Unavailable(name) => {
                write!(
                    f,
                    "the registered {name} cannot be built; the cause is logged"
                )
            }
            Self::Conflict => f.write_str(
                "the registered TenantEngine is not the default of the registered TenantEngines",
            ),
        }
    }
}

impl std::error::Error for EngineError {}

/// The engines in the container: a registered [`TenantEngines`], or a single [`TenantEngine`].
/// `None` when neither is registered, and outside the application.
///
/// # Errors
///
/// [`EngineError::Conflict`] when both are registered and disagree about the default;
/// [`EngineError::Unavailable`] when one is registered and cannot be built (the cause is logged).
pub(crate) async fn registered_engines() -> Result<Option<TenantEngines>, EngineError> {
    // `resolve` panics outside the application (`laravel-rust-core-0.5.0/src/container/mod.rs`,
    // `resolve`), and fails when nothing is registered; it never builds one from `Default`.
    if Context::current().is_none() {
        return Ok(None);
    }
    let several = built::<TenantEngines>("TenantEngines").await?;
    let single = built::<TenantEngine>("TenantEngine").await?;
    match (several, single) {
        (Some(several), Some(single)) if !several.default.same_as(&single) => {
            Err(EngineError::Conflict)
        }
        (Some(several), _) => Ok(Some((*several).clone())),
        (None, Some(single)) => Ok(Some(TenantEngines::new((*single).clone()))),
        (None, None) => Ok(None),
    }
}

/// The registered `T`, `None` when there is none. One that cannot be built is not one that is
/// missing: taking it for missing would leave the choice of engine to someone else.
async fn built<T: Send + Sync + 'static>(
    name: &'static str,
) -> Result<Option<Inject<T>>, EngineError> {
    optional::<T>().await.map_err(|cause| {
        tracing::error!(target: "tenancy_pro::pool", "{name} cannot be built: {cause:#}");
        EngineError::Unavailable(name)
    })
}

#[cfg(test)]
mod tests;
