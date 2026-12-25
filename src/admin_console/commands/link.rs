//! `tenancy:admin-link`: prints a sign-in link.

use laravel::console::{Console, clap};

use crate::admin_console::auth::link::make_link;

/// Print a single-use sign-in link for an operator, valid for 10 minutes.
#[derive(clap::Parser)]
#[command(name = "tenancy:admin-link")]
pub(crate) struct AdminLink {
    /// The operator's name.
    name: String,
}

#[laravel::console::command]
impl AdminLink {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let link = make_link(&self.name, "cli").await?;
        console.line(link);
        console.line("Valid for 10 minutes and one sign-in. Do not share or log it.");
        Ok(())
    }
}
