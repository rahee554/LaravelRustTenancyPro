//! Console commands `tenancy:server-list`, `tenancy:server-show` and `tenancy:server-status` over
//! the database servers TenancyPro knows (SERVER-CMD-001). All three are read only. The commands
//! that change the registry are in `server_admin/registry.rs`.
//!
//! Adapted from references/laravel-rust-tenancy (MIT License, Copyright (c) 2026 Jonathan
//! MacGregor), src/commands.rs `tenants:server-list` and `tenants:server-check`: list the servers,
//! check them with a non-zero exit code when a check fails, and refuse an unknown server name.
//!
//! The application registers a [`ServerDirectory`] with
//! `Registrar::instance_as::<dyn ServerDirectory>`; `MysqlTenantAdmin` implements it. Without one
//! a command fails and prints nothing.
//!
//! The list is derived on every call from the application, the tenants' placements and the
//! registered servers ([`crate::servers`]). Unlike the reference, the registry stores no password.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

mod directory;
mod distrust;
mod registry;

pub use directory::{RegisteredServer, ServerDirectory, TenantPlacement};

use crate::backend::BackendError;
use directory::{gather, list_lines, show_lines, status_report};

fn failure(_err: BackendError) -> laravel::Error {
    laravel::Error::msg(directory::WITHHELD)
}

/// List the database servers: the default one, the admin connection's, and every server a tenant
/// is stored on. Read only.
#[derive(clap::Parser)]
#[command(name = "tenancy:server-list")]
struct ServerList {}

#[laravel::console::command]
impl ServerList {
    async fn handle(
        self,
        servers: Inject<dyn ServerDirectory>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let dir = gather(&*servers).await.map_err(failure)?;
        for line in list_lines(&dir) {
            console.line(line);
        }
        Ok(())
    }
}

/// Show one database server: its roles and the tenants on it. Read only. Never prints a
/// credential.
#[derive(clap::Parser)]
#[command(name = "tenancy:server-show")]
struct ServerShow {
    /// The server, `host[:port]`, as `tenancy:server-list` prints it.
    server: String,
}

#[laravel::console::command]
impl ServerShow {
    async fn handle(
        self,
        servers: Inject<dyn ServerDirectory>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let dir = gather(&*servers).await.map_err(failure)?;
        for line in show_lines(&dir, &self.server).map_err(laravel::Error::msg)? {
            console.line(line);
        }
        Ok(())
    }
}

/// Check the servers: the admin connection's server is known and answers, and every tenant is on
/// it. Exits 1 when a check fails. Read only.
#[derive(clap::Parser)]
#[command(name = "tenancy:server-status")]
struct ServerStatus {}

#[laravel::console::command]
impl ServerStatus {
    async fn handle(
        self,
        servers: Inject<dyn ServerDirectory>,
        console: &mut Console,
    ) -> laravel::Result<u8> {
        let dir = gather(&*servers).await.map_err(failure)?;
        let ping = servers.ping_admin().await;
        let mut status = status_report(&dir, &ping);
        for server in &dir.servers {
            if let Some(registered) = &server.registered {
                let checked = servers.check_registered(&registered.name).await;
                status.add_registered(registered, server.tenants.len(), checked);
            }
        }
        for line in status.lines {
            console.line(line);
        }
        Ok(u8::from(status.failed))
    }
}

/// Registers the three server commands.
pub fn register(app: &mut Registrar) {
    app.commands()
        .add::<ServerList>()
        .add::<ServerShow>()
        .add::<ServerStatus>();
    registry::register(app);
    distrust::register(app);
}

#[cfg(test)]
mod tests;
