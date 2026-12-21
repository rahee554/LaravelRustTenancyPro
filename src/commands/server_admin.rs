//! Console commands `tenancy:server-list`, `tenancy:server-show` and `tenancy:server-status` over
//! the database servers TenancyPro knows (SERVER-CMD-001). All three are read only.
//!
//! Adapted from references/laravel-rust-tenancy (MIT License, Copyright (c) 2026 Jonathan
//! MacGregor), src/commands.rs `tenants:server-list` and `tenants:server-check`: list the servers,
//! check them with a non-zero exit code when a check fails, and refuse an unknown server name.
//!
//! The application registers a [`ServerDirectory`] with
//! `Registrar::instance_as::<dyn ServerDirectory>`; `MysqlTenantAdmin` implements it. Without one
//! a command fails and prints nothing.
//!
//! Not ported: the reference's `tenants:server-add`, `-trust` and `-remove`. They manage a stored
//! registry of servers with their admin passwords; here every database and account statement runs
//! on the one admin connection, and a tenant on any other server is refused (security review H1).
//! The servers listed are derived on every call, so there is nothing to add, remove or reload.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

mod directory;

pub use directory::{ServerDirectory, TenantPlacement};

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
        let status = status_report(&dir, &ping);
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
}

#[cfg(test)]
mod tests;
