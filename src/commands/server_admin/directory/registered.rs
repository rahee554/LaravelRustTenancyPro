//! The registry's part of the directory: the servers an operator added, merged into the derived
//! list, and their lines in `tenancy:server-status`.

use super::{Directory, KnownServer, Status, server_key};

/// A server of the registry, as the directory shows it. No credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredServer {
    /// The operator's name for it.
    pub name: String,
    /// `mysql` or `mariadb`.
    pub engine: String,
    /// `host[:port]`.
    pub address: String,
    /// It has a trusted fingerprint.
    pub trusted: bool,
}

impl Directory {
    /// Adds the registry entries, and the registered servers nothing else names.
    pub(super) fn attach(&mut self, registered: Vec<RegisteredServer>) {
        for entry in registered {
            let Some(key) = server_key(&entry.address) else {
                continue;
            };
            let at = match self.servers.binary_search_by(|s| s.address.cmp(&key)) {
                Ok(at) => at,
                Err(at) => {
                    self.servers.insert(at, KnownServer::new(&key));
                    at
                }
            };
            self.servers[at].registered = Some(entry);
        }
    }
}

impl Status {
    /// The line for one registered server. A failed check fails the command, except for a server
    /// that was never trusted and holds nothing.
    pub(in crate::commands::server_admin) fn add_registered(
        &mut self,
        server: &RegisteredServer,
        tenants: usize,
        checked: Result<(), String>,
    ) {
        let name = &server.name;
        match checked {
            Ok(()) => self.lines.push(format!(
                "OK: server `{name}` answers with its trusted identity"
            )),
            Err(why) if !server.trusted && tenants == 0 => {
                self.lines.push(format!("WARN: {why}"));
            }
            Err(why) => {
                self.failed = true;
                self.lines.push(format!("FAIL: {why}"));
            }
        }
    }
}
