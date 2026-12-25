//! `tenancy:admin-operator`: creates, changes, disables, enables, lists and reseals operators.
//! All of it needs `TENANCY_PRO_ADMIN_TOKEN`.

use laravel::console::{Console, clap};

use crate::admin_console::audit_log;
use crate::admin_console::directory::seal_key;
use crate::admin_console::role::AdminRole;
use crate::admin_console::store::operators;

/// Create or change an operator of the admin console.
#[derive(clap::Parser)]
#[command(name = "tenancy:admin-operator")]
pub(crate) struct AdminOperator {
    /// The operator's name: lowercase letters, digits, `.`, `_` and `-`.
    name: Option<String>,
    /// viewer, operator or owner.
    #[arg(long, conflicts_with_all = ["disable", "enable", "list", "reseal"])]
    role: Option<String>,
    /// Disable the operator and end their sessions.
    #[arg(long, conflicts_with_all = ["enable", "list"])]
    disable: bool,
    /// Enable a disabled operator again.
    #[arg(long, conflicts_with = "list")]
    enable: bool,
    /// List the operators.
    #[arg(long)]
    list: bool,
    /// Show every operator and, when confirmed, seal the rows with the current token.
    #[arg(long, conflicts_with_all = ["name", "disable", "enable", "list"])]
    reseal: bool,
}

#[laravel::console::command]
impl AdminOperator {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let conn = crate::admin_console::central()?;
        let key = seal_key()?;
        if self.list || self.reseal {
            let all = operators::list(&conn, &key).await?;
            for operator in &all {
                console.line(describe(operator));
            }
            if !self.reseal {
                return Ok(());
            }
            let answer: String = console
                .ask("Type seal if every name and role above is right")
                .await?;
            if answer.trim() != "seal" {
                return Err(laravel::Error::msg("nothing was sealed"));
            }
            conn.transaction(async |_| {
                operators::reseal(&conn, &key, &all).await?;
                audit_log::command(&conn, "operator.reseal", "all").await
            })
            .await?;
            console.info("Sealed.");
            return Ok(());
        }
        let name = self
            .name
            .ok_or_else(|| laravel::Error::msg("give the operator's name, or --list"))?;
        let unknown = || laravel::Error::msg("there is no operator with this name");
        if self.disable {
            conn.transaction(async |_| {
                if !operators::disable(&conn, &key, &name, crate::admin_console::now()).await? {
                    return Err(unknown());
                }
                audit_log::command(&conn, "operator.disable", &name).await
            })
            .await?;
            console.info("Disabled. Their sessions and links are ended.");
        } else if self.enable {
            conn.transaction(async |_| {
                if !operators::enable(&conn, &key, &name).await? {
                    return Err(laravel::Error::msg("no disabled operator has this name"));
                }
                audit_log::command(&conn, "operator.enable", &name).await
            })
            .await?;
            console.info("Enabled.");
        } else {
            let role = self
                .role
                .as_deref()
                .and_then(AdminRole::parse)
                .ok_or_else(|| laravel::Error::msg("--role is viewer, operator or owner"))?;
            conn.transaction(async |_| {
                operators::save(&conn, &key, &name, role, crate::admin_console::now()).await?;
                audit_log::command(&conn, "operator.save", &name).await
            })
            .await?;
            console.info("Saved.");
        }
        Ok(())
    }
}

/// One line of the list.
fn describe(operator: &operators::Operator) -> String {
    let state = if operator.disabled_at.is_some() {
        "disabled"
    } else {
        "enabled"
    };
    let seal = if operator.sealed {
        ""
    } else {
        "  NOT SEALED: counts as no operator"
    };
    format!(
        "{}  {}  {state}{seal}",
        operator.name,
        operator.role.as_str()
    )
}
