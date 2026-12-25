//! `tenancy:admin-totp`: the only way to enrol, replace or remove a one-time code.

use laravel::console::{Console, clap};

use crate::admin_console::audit_log;
use crate::admin_console::auth::totp;
use crate::admin_console::directory::role_of;
use crate::admin_console::store::factors;

/// Enrol an operator's one-time code in an authenticator app.
#[derive(clap::Parser)]
#[command(name = "tenancy:admin-totp")]
pub(crate) struct AdminTotp {
    /// The operator's name.
    name: String,
    /// Remove the code instead.
    #[arg(long)]
    remove: bool,
}

#[laravel::console::command]
impl AdminTotp {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let conn = crate::admin_console::central()?;
        let name = self.name;
        if self.remove {
            conn.transaction(async |_| {
                if !factors::remove(&conn, &name).await? {
                    return Err(laravel::Error::msg("this operator has no one-time code"));
                }
                audit_log::command(&conn, "factor.remove", &name).await
            })
            .await?;
            console.info("Removed. Their sessions and links are ended.");
            return Ok(());
        }
        if role_of(&name).await?.is_none() {
            return Err(laravel::Error::msg("no enabled operator has this name"));
        }
        let secret = totp::new_secret()?;
        console.line("Add this to your authenticator app. Do not keep a copy elsewhere.");
        console.line(totp::address(&secret, &name)?.expose());
        console.line(format!("Key: {}", secret.expose()));
        let code: String = console.ask("Code from the authenticator app").await?;
        let now = crate::admin_console::now();
        let Some(step) = totp::matched_step(&secret, &name, code.trim(), now)? else {
            return Err(laravel::Error::msg(
                "that code is not right; nothing was saved",
            ));
        };
        conn.transaction(async |_| {
            factors::save(&conn, &name, &secret, step, now).await?;
            audit_log::command(&conn, "factor.save", &name).await
        })
        .await?;
        console.info("Saved. Their sessions and links are ended.");
        Ok(())
    }
}
