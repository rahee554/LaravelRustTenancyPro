//! `tenants:count`: a command that names the registry's connection itself, because with tenancy on
//! the default connection refuses every query.

use laravel::console::{Console, clap};
use laravel::container::Registrar;

/// Count the demo's tenants.
#[derive(clap::Parser)]
#[command(name = "tenants:count")]
struct CountTenants;

#[laravel::console::command]
impl CountTenants {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let central = super::registry::central()?;
        let count = central
            .query("SELECT COUNT(*) FROM tenants")
            .scalar::<i64>()
            .await?;
        console.line(format!("{} tenants", count.unwrap_or(0)));
        Ok(())
    }
}

pub(super) fn register(app: &mut Registrar) {
    app.commands().add::<CountTenants>();
}
