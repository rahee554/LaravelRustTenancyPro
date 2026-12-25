//! `tenancy:admin-token`: prints a new value for `TENANCY_PRO_ADMIN_TOKEN`. It writes nothing.

use laravel::console::{Console, clap};

use crate::admin_console::token::generate;

/// Print a new random server token for the admin console.
#[derive(clap::Parser)]
#[command(name = "tenancy:admin-token")]
pub(crate) struct AdminTokenCommand;

#[laravel::console::command]
impl AdminTokenCommand {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        console.line("Put this line in the server's environment. It is not saved anywhere.");
        console.line(format!("TENANCY_PRO_ADMIN_TOKEN={}", generate()?.expose()));
        console
            .line("A new value ends every session and open sign-in link. Restart every process:");
        console.line("until then the old value still works in the ones still running.");
        console.line("Then run tenancy:admin-operator --reseal to seal the operators again.");
        Ok(())
    }
}
