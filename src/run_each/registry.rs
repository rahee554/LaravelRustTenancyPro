//! The commands `tenant:run` may start: only those the application registers here.
//!
//! The entries are typed handlers, not names of console commands. laravel-rust 0.5.0 can start a
//! console command from another one (the console crate's `Invoke`), but it runs it in a new
//! application context (`laravel-rust-0.5.0/src/foundation/console.rs:103-112`), and entering that
//! context replaces the default connection set by `db::using_connection`
//! (`laravel-rust-core-0.5.0/src/context/mod.rs:554-560`). The started command would not be in the
//! tenant.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{TaskFailure, TenantRun};
use crate::backend::BoxFuture;

/// A command that runs for one tenant.
pub trait TenantCommand: Send + Sync + 'static {
    /// Runs for the tenant of `run`, whose connection is the default connection. `args` are the
    /// words after `--`; refuse the ones you do not know.
    fn handle<'a>(
        &'a self,
        run: TenantRun,
        args: &'a [String],
    ) -> BoxFuture<'a, Result<(), TaskFailure>>;
}

/// Why a command could not be registered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TenantCommandError {
    /// The name is empty, too long or has a character other than a-z, 0-9, `:`, `-` and `_`.
    InvalidName,
    /// The name is registered already.
    Duplicate(String),
}

impl std::fmt::Display for TenantCommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidName => f.write_str("invalid tenant command name"),
            Self::Duplicate(name) => write!(f, "tenant command `{name}` is registered twice"),
        }
    }
}

impl std::error::Error for TenantCommandError {}

/// The commands the application allows `tenant:run` to start. Fill it in a service provider and
/// register it with `app.instance(commands)`.
#[derive(Clone, Default)]
pub struct TenantCommands(BTreeMap<String, Arc<dyn TenantCommand>>);

impl std::fmt::Debug for TenantCommands {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.0.keys()).finish()
    }
}

impl TenantCommands {
    /// An empty list: `tenant:run` refuses every name.
    pub fn new() -> Self {
        Self::default()
    }

    /// Allows `name`.
    ///
    /// # Errors
    ///
    /// [`TenantCommandError`] for an unusable or repeated name.
    pub fn register(
        &mut self,
        name: &str,
        command: impl TenantCommand,
    ) -> Result<&mut Self, TenantCommandError> {
        let usable = !name.is_empty()
            && name.len() <= 100
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b":-_".contains(&b));
        if !usable {
            return Err(TenantCommandError::InvalidName);
        }
        if self.0.contains_key(name) {
            return Err(TenantCommandError::Duplicate(name.to_owned()));
        }
        self.0.insert(name.to_owned(), Arc::new(command));
        Ok(self)
    }

    /// The command registered as `name`.
    pub fn get(&self, name: &str) -> Option<&Arc<dyn TenantCommand>> {
        self.0.get(name)
    }

    /// The registered names, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nothing;

    impl TenantCommand for Nothing {
        fn handle<'a>(
            &'a self,
            _run: TenantRun,
            _args: &'a [String],
        ) -> BoxFuture<'a, Result<(), TaskFailure>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[test]
    fn a_command_name_is_registered_once_and_must_be_plain() {
        let mut commands = TenantCommands::new();
        commands.register("search:reindex", Nothing).unwrap();
        let twice = commands.register("search:reindex", Nothing).unwrap_err();
        assert_eq!(
            twice,
            TenantCommandError::Duplicate("search:reindex".into())
        );
        for bad in ["", "Bad", "a b", "a\nb"] {
            let error = commands.register(bad, Nothing).unwrap_err();
            assert_eq!(error, TenantCommandError::InvalidName, "{bad:?}");
        }
        assert_eq!(commands.names().collect::<Vec<_>>(), ["search:reindex"]);
    }
}
