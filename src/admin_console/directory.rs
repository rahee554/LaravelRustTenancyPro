//! Who is an operator, and with which role (ADR-0013 section 5).

use crate::backend::{BackendError, BoxFuture};

use super::role::AdminRole;
use super::settings::AdminSettings;
use super::store::operators;
use super::token;
use crate::secret::Secret;

/// The operators of the Admin Console.
///
/// The default reads the console's own table. An application passes its own to
/// [`TenancyAdminProvider::with_directory`](super::TenancyAdminProvider::with_directory). The role
/// is asked for on every request, so a change or a disable works at once.
pub trait AdminDirectory: Send + Sync {
    /// The role of an enabled operator; `None` when unknown or disabled.
    fn role<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<AdminRole>, BackendError>>;
}

/// The console's `tenancy_admin_operators` table.
#[derive(Debug)]
pub(crate) struct DatabaseDirectory;

impl AdminDirectory for DatabaseDirectory {
    fn role<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<AdminRole>, BackendError>> {
        Box::pin(async move {
            let conn = super::central().map_err(|error| BackendError::new(error.to_string()))?;
            let key = seal_key().map_err(|error| BackendError::new(error.to_string()))?;
            operators::role(&conn, &key, name)
                .await
                .map_err(|error| BackendError::new(error.to_string()))
        })
    }
}

/// The token operator rows are sealed with; an error while none usable is configured.
pub(crate) fn seal_key() -> laravel::Result<Secret> {
    let config = laravel::config();
    let token = &config.section::<AdminSettings>().token;
    token::check(token).map_err(laravel::Error::msg)?;
    Ok(token.secret().clone())
}

/// The role the registered directory gives this name.
pub(crate) async fn role_of(name: &str) -> laravel::Result<Option<AdminRole>> {
    let directory = laravel::resolve::<dyn AdminDirectory>().await?;
    directory
        .role(name)
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))
}
