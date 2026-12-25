//! The server directory behind the `tenancy:server-*` commands: every database server TenancyPro
//! knows of, derived on each call from the application (its default server and the admin
//! connection's server) and the tenants' stored placements. Nothing is stored or cached here.
//!
//! Adapted from references/laravel-rust-tenancy (MIT License, Copyright (c) 2026 Jonathan
//! MacGregor), src/commands.rs: `ListDatabaseServers` (one row per server), `report_servers` (a
//! check per server, a failure flag for the exit code, a refusal for an unknown name) and
//! `RemoveDatabaseServer` (at most 20 tenant ids shown, with the count). The reference keeps a
//! stored registry of servers with their admin credentials. TenancyPro runs every database and
//! account statement on one admin connection (security review H1), so its directory is read from
//! what already exists and holds no credential.

use std::collections::BTreeMap;

use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::database::endpoint::{join_host_port, split_endpoint};
use crate::tenant::TenantId;

mod registered;

pub use registered::RegisteredServer;

/// How many tenant ids a line names before it gives only the count (as the reference does).
const SHOWN: usize = 20;

/// Printed in place of a backend error's text: that text comes from the driver and is not
/// guaranteed free of a credential, and no command may print one.
pub(super) const WITHHELD: &str = "the backend reported an error (text withheld)";

/// A tenant and the server its database lives on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantPlacement {
    /// The tenant.
    pub tenant: TenantId,
    /// Its database server, `host[:port]`. Never a URL or a credential.
    pub server: String,
}

/// What the `tenancy:server-*` commands need from the application. `MysqlTenantAdmin` implements
/// it; register it with `Registrar::instance_as::<dyn ServerDirectory>`. No method returns a
/// credential.
pub trait ServerDirectory: Send + Sync {
    /// The server, `host[:port]`, of tenants whose row names none.
    fn default_server(&self) -> String;

    /// The server the admin connection runs database and account statements on, as
    /// `host[:port]`, or why it cannot be told.
    fn admin_server(&self) -> BackendResult<String>;

    /// Every tenant with its database server.
    fn placements(&self) -> BoxFuture<'_, BackendResult<Vec<TenantPlacement>>>;

    /// One round trip on the admin connection. Writes nothing.
    fn ping_admin(&self) -> BoxFuture<'_, BackendResult<()>>;

    /// The registered servers. None unless the application keeps a registry.
    fn registered(&self) -> BoxFuture<'_, BackendResult<Vec<RegisteredServer>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Whether the registered server `name` is trusted and shows its trusted identity now; the
    /// error is safe to print.
    fn check_registered<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("this directory cannot check a registered server".to_owned()) })
    }
}

/// `raw` in one spelling: the host lower-cased, the default port left out. `None` when it is not a
/// valid `host[:port]`. This is the rule of the admin guard's `ServerEndpoint` (host compared
/// case-insensitively, port defaulting to 3306), so two equal keys are one server to the H1 check.
pub(super) fn server_key(raw: &str) -> Option<String> {
    let (host, port) = split_endpoint(raw).ok()?;
    join_host_port(&host.to_ascii_lowercase(), port).ok()
}

/// One known server and what it is to TenancyPro.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KnownServer {
    /// `host[:port]` as [`server_key`] spells it.
    pub(super) address: String,
    /// Tenants without a host of their own are placed here.
    pub(super) is_default: bool,
    /// The admin connection runs database and account statements here.
    pub(super) is_admin: bool,
    /// The tenants on it, sorted.
    pub(super) tenants: Vec<TenantId>,
    /// Its registry entry, if it has one.
    pub(super) registered: Option<RegisteredServer>,
}

impl KnownServer {
    fn new(address: &str) -> Self {
        Self {
            address: address.to_owned(),
            is_default: false,
            is_admin: false,
            tenants: Vec::new(),
            registered: None,
        }
    }

    fn roles(&self) -> &'static str {
        match (self.is_default, self.is_admin) {
            (true, true) => "default, admin",
            (true, false) => "default",
            (false, true) => "admin",
            (false, false) if self.tenants.is_empty() => "registered",
            (false, false) => "tenants only",
        }
    }

    /// A trusted registered server: `tenant:create` and `tenant:drop` work there.
    fn is_trusted(&self) -> bool {
        self.registered.as_ref().is_some_and(|r| r.trusted)
    }
}

/// Every known server, sorted by address, and what could not be placed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Directory {
    pub(super) servers: Vec<KnownServer>,
    /// Why the admin connection's server is unknown, when it is.
    pub(super) admin_unknown: Option<String>,
    /// Tenants whose stored server is not a valid `host[:port]`, sorted.
    pub(super) invalid: Vec<TenantId>,
}

/// Reads the directory through the port.
pub(super) async fn gather(port: &dyn ServerDirectory) -> BackendResult<Directory> {
    let placements = port.placements().await?;
    let registered = port.registered().await?;
    let mut dir = build(&port.default_server(), port.admin_server(), placements)?;
    dir.attach(registered);
    Ok(dir)
}

fn slot<'m>(map: &'m mut BTreeMap<String, KnownServer>, key: &str) -> &'m mut KnownServer {
    map.entry(key.to_owned())
        .or_insert_with(|| KnownServer::new(key))
}

/// The directory from the port's three answers. An invalid default server is an error; an
/// unknown admin server and invalid tenant servers are reported, never guessed.
pub(super) fn build(
    default: &str,
    admin: BackendResult<String>,
    placements: Vec<TenantPlacement>,
) -> BackendResult<Directory> {
    let default = server_key(default).ok_or_else(|| {
        BackendError::new("the default database server is not a valid host or host:port")
    })?;
    let mut map = BTreeMap::new();
    slot(&mut map, &default).is_default = true;
    let admin_unknown = match admin.map(|raw| server_key(&raw)) {
        Ok(Some(key)) => {
            slot(&mut map, &key).is_admin = true;
            None
        }
        Ok(None) => {
            Some("the admin connection's server is not a valid host or host:port".to_owned())
        }
        Err(_) => Some(WITHHELD.to_owned()),
    };
    let mut invalid = Vec::new();
    for placement in placements {
        match server_key(&placement.server) {
            Some(key) => slot(&mut map, &key).tenants.push(placement.tenant),
            None => invalid.push(placement.tenant),
        }
    }
    let mut servers: Vec<KnownServer> = map.into_values().collect();
    for server in &mut servers {
        server.tenants.sort();
        server.tenants.dedup();
    }
    invalid.sort();
    invalid.dedup();
    Ok(Directory {
        servers,
        admin_unknown,
        invalid,
    })
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// At most [`SHOWN`] ids, then the count of the rest; `none` for none.
fn ids(tenants: &[TenantId]) -> String {
    if tenants.is_empty() {
        return "none".to_owned();
    }
    let shown: Vec<&str> = tenants.iter().take(SHOWN).map(TenantId::as_str).collect();
    match tenants.len().saturating_sub(SHOWN) {
        0 => shown.join(", "),
        rest => format!("{} (and {rest} more)", shown.join(", ")),
    }
}

/// `tenancy:server-list`: one tab-separated line per server (address, roles, tenant count), then
/// what could not be placed.
pub(super) fn list_lines(dir: &Directory) -> Vec<String> {
    let mut lines: Vec<String> = dir
        .servers
        .iter()
        .map(|s| {
            let mut line = format!(
                "{}\t{}\t{} tenant(s)",
                s.address,
                s.roles(),
                s.tenants.len()
            );
            if let Some(r) = &s.registered {
                let trust = if r.trusted { "trusted" } else { "not trusted" };
                line.push_str(&format!("\t{} ({}, {trust})", r.name, r.engine));
            }
            line
        })
        .collect();
    if let Some(why) = &dir.admin_unknown {
        lines.push(format!("Admin server: unknown ({why})"));
    }
    if !dir.invalid.is_empty() {
        lines.push(format!(
            "Tenants with an invalid stored server: {}",
            ids(&dir.invalid)
        ));
    }
    lines
}

const H1_NOTE: &str = "Note: this is not the admin connection's server, so `tenant:create` and \
    `tenant:drop` refuse dedicated tenants here (security review H1)";

/// `tenancy:server-show`: one server, or why it cannot be shown.
pub(super) fn show_lines(dir: &Directory, server: &str) -> Result<Vec<String>, String> {
    let named = dir
        .servers
        .iter()
        .find(|s| s.registered.as_ref().is_some_and(|r| r.name == server));
    let key = match named {
        Some(s) => s.address.clone(),
        None => server_key(server)
            .ok_or_else(|| "the server is not a valid host or host:port".to_owned())?,
    };
    let s = dir
        .servers
        .iter()
        .find(|s| s.address == key)
        .ok_or_else(|| format!("no known server `{key}`; see `tenancy:server-list`"))?;
    let mut lines = vec![
        format!("Server: {}", s.address),
        format!("Default server: {}", yes_no(s.is_default)),
        format!("Admin server: {}", yes_no(s.is_admin)),
        format!("Tenants: {}", s.tenants.len()),
        format!("Tenant ids: {}", ids(&s.tenants)),
    ];
    if let Some(r) = &s.registered {
        lines.push(format!("Registered as: {} ({})", r.name, r.engine));
        lines.push(format!("Trusted: {}", yes_no(r.trusted)));
    }
    if !s.is_admin && !s.is_trusted() && !s.tenants.is_empty() {
        lines.push(H1_NOTE.to_owned());
    }
    Ok(lines)
}

/// What `tenancy:server-status` prints, and whether any check failed (the exit code).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Status {
    pub(super) lines: Vec<String>,
    pub(super) failed: bool,
}

/// `tenancy:server-status`: the admin server is known and answers (`FAIL` otherwise); the default
/// server and every server holding tenants is the admin's (`WARN` otherwise: H1 refuses there);
/// every stored server is valid (`FAIL` otherwise).
pub(super) fn status_report(dir: &Directory, ping: &BackendResult<()>) -> Status {
    let mut lines = Vec::new();
    let mut failed = false;
    let admin = dir.servers.iter().find(|s| s.is_admin);
    match admin {
        Some(a) => lines.push(format!(
            "OK: the admin connection's server is `{}`",
            a.address
        )),
        None => {
            failed = true;
            lines.push(format!(
                "FAIL: the admin connection's server cannot be determined: {}",
                dir.admin_unknown.as_deref().unwrap_or("unknown")
            ));
        }
    }
    match ping {
        Ok(()) => lines.push("OK: the admin connection answers".to_owned()),
        Err(_) => {
            failed = true;
            lines.push(format!("FAIL: the admin connection: {WITHHELD}"));
        }
    }
    let default_elsewhere = dir
        .servers
        .iter()
        .find(|s| s.is_default && !s.is_admin && !s.is_trusted());
    if let (Some(a), Some(d)) = (admin, default_elsewhere) {
        lines.push(format!(
            "WARN: the default server `{}` is not the admin connection's server `{}`: a \
             dedicated `tenant:create` without `--host` is refused (H1)",
            d.address, a.address
        ));
    }
    for s in dir
        .servers
        .iter()
        .filter(|s| !s.is_admin && !s.is_trusted() && !s.tenants.is_empty())
    {
        lines.push(format!(
            "WARN: `{}` is not the admin connection's server; `tenant:create` and `tenant:drop` \
             refuse its {} tenant(s) (H1): {}",
            s.address,
            s.tenants.len(),
            ids(&s.tenants)
        ));
    }
    if !dir.invalid.is_empty() {
        failed = true;
        lines.push(format!(
            "FAIL: tenant(s) with an invalid stored server: {}",
            ids(&dir.invalid)
        ));
    }
    Status { lines, failed }
}

#[cfg(test)]
mod tests;
