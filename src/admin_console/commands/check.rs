//! `tenancy:admin-check`: looks at tenant databases and stores what the console's lists show.

use laravel::console::{Console, clap};

use crate::admin_console::{checker, registry};

/// Check tenant databases for the admin console's lists.
#[derive(clap::Parser)]
#[command(name = "tenancy:admin-check")]
pub(crate) struct AdminCheck {
    /// One tenant; all of them when left out.
    tenant: Option<String>,
}

#[laravel::console::command]
impl AdminCheck {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let conn = crate::admin_console::central()?;
        let ids = match self.tenant {
            Some(id) => {
                let found = registry::find(&conn, &id).await?;
                vec![
                    found
                        .ok_or_else(|| laravel::Error::msg("there is no such tenant"))?
                        .id,
                ]
            }
            None => {
                let mut ids = Vec::new();
                let mut page = 1;
                loop {
                    let (rows, total) = registry::page(&conn, None, page).await?;
                    ids.extend(rows.into_iter().map(|row| row.id));
                    if page * registry::PER_PAGE >= total {
                        break ids;
                    }
                    page += 1;
                }
            }
        };
        // One after another, so a check never opens many databases at once. Each is limited.
        for id in ids {
            let facts = checker::check(&conn, &id, crate::admin_console::now()).await?;
            console.line(format!(
                "{id}  {}",
                facts.problem.as_deref().unwrap_or("checked")
            ));
        }
        Ok(())
    }
}
