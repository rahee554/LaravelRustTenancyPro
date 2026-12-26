//! Console command `tenant:db-users` over [`DbUsers`].
//!
//! ```text
//! tenant:db-users [list] [<id>]
//! tenant:db-users create <id> | --all
//! tenant:db-users repair <id> [--confirm=<id> --force] | --all
//! tenant:db-users rotate <id> --confirm=<id> | --all --confirm=all
//! tenant:db-users retire <id> --confirm=<id> | --all --confirm=all   (--force outside local and testing)
//! ```
//!
//! No password is printed. A tenant whose database is on another engine than the registered accounts
//! is refused, with a message that names the engine; the other tenants of an `--all` run still go on.
//! SQLite tenants have no database accounts; MariaDB is refused by the MySQL backend.

use laravel::console::{Console, clap};
use laravel::container::{Registrar, resolve};

use crate::db_users::{Action, DbUsers};
use crate::middleware::registered_engines;
use crate::pool::ConnectionEngine;
use crate::tenant::TenantId;

const NO_ACCOUNTS: &str = "tenant:db-users needs MySQL 8.0.21 or later, or PostgreSQL: none is \
    registered (MysqlTenancy registers MySQL; for PostgreSQL register DbUsers with \
    PostgresDbAccounts)";

/// Create, repair, rotate and list each tenant's own database account.
#[derive(clap::Parser)]
#[command(name = "tenant:db-users")]
struct TenantDbUsers {
    /// `list`, `create`, `repair`, `rotate` or `retire`.
    #[arg(default_value = "list")]
    action: String,
    /// The tenant id. Leave it out to list every tenant, or with --all.
    id: Option<String>,
    /// Every tenant. One failure does not stop the rest.
    #[arg(long)]
    all: bool,
    /// For `rotate` and `retire`: the tenant id, or `all`, exactly. For a `repair` that has to
    /// drop the previous account: the tenant id.
    #[arg(long)]
    confirm: Option<String>,
    /// Lets `retire` run when `APP_ENV` is not `local` or `testing`. With `--confirm=<id>`, lets
    /// `repair` drop the previous account.
    #[arg(long)]
    force: bool,
}

/// `None` is `list`.
fn parse(action: &str) -> laravel::Result<Option<Action>> {
    Ok(match action {
        "list" => None,
        "create" => Some(Action::Create),
        "repair" => Some(Action::Repair),
        "rotate" => Some(Action::Rotate),
        "retire" => Some(Action::Retire),
        _ => {
            return Err(laravel::Error::msg(
                "unknown action: use list, create, repair, rotate or retire",
            ));
        }
    })
}

/// Whether `repair` may drop the previous account: one tenant, named twice, and `--force`, in every
/// environment. Never with `--all`.
fn may_drop_previous(
    action: Option<Action>,
    id: Option<&str>,
    all: bool,
    confirm: Option<&str>,
    force: bool,
) -> bool {
    action == Some(Action::Repair) && !all && force && id.is_some() && confirm == id
}

/// The refusals that need no database.
fn guard(
    action: Option<Action>,
    id: Option<&str>,
    all: bool,
    confirm: Option<&str>,
    force: bool,
    environment: &str,
) -> Result<(), String> {
    let Some(action) = action else {
        return match all && id.is_some() {
            true => Err("refusing: give a tenant id or --all, not both".to_owned()),
            false => Ok(()),
        };
    };
    let target = match (id, all) {
        (Some(id), false) => id,
        (None, true) => "all",
        _ => return Err("refusing: give a tenant id or --all, exactly one".to_owned()),
    };
    if matches!(action, Action::Rotate | Action::Retire) && confirm != Some(target) {
        return Err(format!("refusing: pass --confirm={target}"));
    }
    if action == Action::Retire && !force && !matches!(environment, "local" | "testing") {
        return Err(format!(
            "refusing: retire drops an account and APP_ENV is `{environment}`; pass --force once \
             every server has reloaded the tenant"
        ));
    }
    Ok(())
}

#[laravel::console::command]
impl TenantDbUsers {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let action = parse(&self.action)?;
        let drop_previous = may_drop_previous(
            action,
            self.id.as_deref(),
            self.all,
            self.confirm.as_deref(),
            self.force,
        );
        let environment = laravel::config().app.env.clone();
        guard(
            action,
            self.id.as_deref(),
            self.all,
            self.confirm.as_deref(),
            self.force,
            environment.as_str(),
        )
        .map_err(laravel::Error::msg)?;
        // With other engines beside SQLite, each tenant's own engine decides.
        let engines = registered_engines().await?;
        if engines.is_some_and(|engines| engines.kinds() == [ConnectionEngine::Sqlite]) {
            return Err(laravel::Error::msg(
                "refusing: SQLite tenants are files and have no database accounts",
            ));
        }
        let users = resolve::<DbUsers>()
            .await
            .map_err(|_| laravel::Error::msg(NO_ACCOUNTS))?;
        let ids = match self.id {
            Some(id) => vec![id],
            None => users.ids().await.map_err(failure)?,
        };
        let mut failed = 0_usize;
        for id in &ids {
            let line = match action {
                None => users.state(id).await.map(|(account, state)| {
                    format!("{id}\t{}\t{state}", account.as_deref().unwrap_or("-"))
                }),
                Some(action) => {
                    if let Ok(id) = TenantId::new(id.as_str()) {
                        crate::moves::guard::refuse_while_moving(&id)
                            .await
                            .map_err(failure)?;
                    }
                    let done = match drop_previous {
                        true => users.repair_dropping_previous(id).await,
                        false => users.run(id, action).await,
                    };
                    done.map(|report| format!("{id}: {}", report.message))
                }
            };
            match line {
                Ok(line) => console.line(line),
                Err(e) => {
                    failed += 1;
                    console.line(format!("{id}: error: {e}"));
                }
            }
        }
        if failed > 0 {
            return Err(laravel::Error::msg(format!(
                "{failed} of {} tenant(s) failed",
                ids.len()
            )));
        }
        Ok(())
    }
}

fn failure(error: crate::backend::BackendError) -> laravel::Error {
    laravel::Error::msg(error.to_string())
}

/// Registers `tenant:db-users`.
pub fn register(app: &mut Registrar) {
    app.commands().add::<TenantDbUsers>();
}

#[cfg(test)]
mod tests;
