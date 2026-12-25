//! Console command `tenant:mark`: marks the databases of tenants that were made before the mark
//! ([`crate::identity`]) existed.
//!
//! It shows what it would do and writes nothing, unless `--apply` is given. Look at that list first:
//! the mark says that the database the central record names today is the tenant's. A database with
//! another tenant's mark is never changed. Each tenant is done on its own; one that fails does not
//! stop the rest, and the exit status is 1.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use crate::backend::TenancyBackend;
use crate::identity::{IdentityError, MarkAction, MarkState};
use crate::tenant::TenantId;

/// Mark tenant databases as their tenant's. Only shows what it would do without `--apply`.
#[derive(clap::Parser)]
#[command(name = "tenant:mark")]
struct TenantMark {
    /// The tenant id. Leave it out and give `--all` for every tenant.
    #[arg(required_unless_present = "all", conflicts_with = "all")]
    tenant: Option<String>,
    /// Every tenant.
    #[arg(long)]
    all: bool,
    /// Write the marks.
    #[arg(long)]
    apply: bool,
}

/// What happened to one tenant, and whether it counts as a failure.
async fn one(backend: &dyn TenancyBackend, id: &str, apply: bool) -> (String, bool) {
    let Ok(tenant) = TenantId::new(id) else {
        return ("refused: the stored id is not a tenant id".to_owned(), true);
    };
    let before = match backend.database_mark(&tenant, MarkAction::Read).await {
        Ok(MarkState::Missing) if !apply => return ("would be marked".to_owned(), false),
        Ok(MarkState::Missing) => backend.database_mark(&tenant, MarkAction::Write).await,
        Ok(MarkState::Own) => return ("has its mark already".to_owned(), false),
        other => other,
    };
    match before {
        Ok(MarkState::Own) => ("marked".to_owned(), false),
        Ok(MarkState::Missing) => (
            "failed: the mark is not there after writing it".to_owned(),
            true,
        ),
        Ok(MarkState::Other(Some(owner))) => (
            format!(
                "refused: its database is marked as the tenant `{owner}`'s; correct the central \
                 record of the one that is wrong"
            ),
            true,
        ),
        Ok(MarkState::Other(None)) => (
            "refused: the mark in its database is not a tenant id".to_owned(),
            true,
        ),
        Ok(MarkState::Unfinished) => (format!("refused: {}", IdentityError::Unfinished), true),
        Ok(MarkState::NoDatabase) => (
            "failed: there is no database file that can be read".to_owned(),
            true,
        ),
        Ok(MarkState::Unsupported) => (
            "skipped: it has no database of its own, or the backend handles no marks".to_owned(),
            false,
        ),
        Err(error) => (format!("failed: {error}"), true),
    }
}

#[laravel::console::command]
impl TenantMark {
    async fn handle(
        self,
        backend: Inject<dyn TenancyBackend>,
        console: &mut Console,
    ) -> laravel::Result<u8> {
        let ids = match self.tenant {
            Some(id) => vec![id],
            None => backend
                .tenant_ids()
                .await
                .map_err(|error| laravel::Error::msg(error.to_string()))?,
        };
        let (mut failed, mut waiting) = (0_usize, 0_usize);
        for id in &ids {
            let (line, bad) = one(&*backend, id, self.apply).await;
            failed += usize::from(bad);
            waiting += usize::from(line == "would be marked");
            console.line(format!("{}: {line}", id.escape_debug()));
        }
        console.line(format!("{} tenants, {failed} refused or failed", ids.len()));
        if waiting > 0 {
            console.line(format!(
                "Nothing was written. {waiting} databases have no mark; when each is the right \
                 one, run this again with --apply."
            ));
        }
        Ok(u8::from(failed > 0))
    }
}

/// Registers `tenant:mark`.
pub(super) fn register(app: &mut Registrar) {
    app.commands().add::<TenantMark>();
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
