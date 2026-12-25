//! `tenancy:admin-sessions`: lists and ends sessions.

use laravel::console::{Console, clap};

use crate::admin_console::access::seconds;
use crate::admin_console::audit_log;
use crate::admin_console::settings::AdminSettings;
use crate::admin_console::store::{sessions, sign_ins};

/// List or end the admin console's sessions.
#[derive(clap::Parser)]
#[command(name = "tenancy:admin-sessions")]
pub(crate) struct AdminSessions {
    /// End this operator's sessions and unused links.
    #[arg(long, conflicts_with = "end_all")]
    end: Option<String>,
    /// End every session and unused link.
    #[arg(long)]
    end_all: bool,
}

#[laravel::console::command]
impl AdminSessions {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let conn = crate::admin_console::central()?;
        if let Some(name) = self.end {
            let ended = conn
                .transaction(async |_| {
                    sign_ins::cancel(&conn, &name).await?;
                    let ended = sessions::end_operator(&conn, &name).await?;
                    audit_log::command(&conn, "sessions.end", &name).await?;
                    Ok(ended)
                })
                .await?;
            console.info(format!("Ended {ended}."));
        } else if self.end_all {
            let ended = conn
                .transaction(async |_| {
                    // Links first: one used in the meantime has then already made its session.
                    sign_ins::cancel_all(&conn).await?;
                    let ended = sessions::end_all(&conn).await?;
                    audit_log::command(&conn, "sessions.end", "all").await?;
                    Ok(ended)
                })
                .await?;
            console.info(format!("Ended {ended}."));
        } else {
            let now = crate::admin_console::now();
            let idle = seconds(laravel::config().section::<AdminSettings>().idle);
            for session in sessions::list(&conn, now, idle).await? {
                console.line(format!(
                    "{}  signed in {} min ago, seen {} min ago",
                    session.operator,
                    now.saturating_sub(session.created_at) / 60,
                    now.saturating_sub(session.last_seen_at) / 60
                ));
            }
        }
        Ok(())
    }
}
