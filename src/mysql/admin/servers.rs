//! [`ServerDirectory`] for [`MysqlTenantAdmin`]: what the `tenancy:server-*` commands report, read
//! from the settings, the admin connection's configuration ([`super::endpoint`]) and the `tenants`
//! rows ([`super::list`]). Read only; nothing here returns or logs a credential.

use laravel::db;

use crate::backend::{BackendResult, BoxFuture};
use crate::commands::{RegisteredServer, ServerDirectory, TenantPlacement};
use crate::mysql::central::{connection, fail};
use crate::mysql::servers::registry;
use crate::mysql::settings::with_stored_login;

use super::MysqlTenantAdmin;
use super::endpoint::admin_endpoint;
use super::list;

impl ServerDirectory for MysqlTenantAdmin {
    fn default_server(&self) -> String {
        self.settings.server.host.clone()
    }

    /// The server the configured `admin_connection` writes to, by the rule the H1 guard uses. A
    /// login stored in the Admin Console is for the default server, which the console checks.
    fn admin_server(&self) -> BackendResult<String> {
        admin_endpoint(&self.settings).map(|server| server.to_string())
    }

    /// Every tenant from `list::all`, which `tenant:list` uses too: a row that cannot be read
    /// fails the call and names the tenant. A tenant stored as SQLite is on no server and left out.
    fn placements(&self) -> BoxFuture<'_, BackendResult<Vec<TenantPlacement>>> {
        Box::pin(async move {
            let conn = connection(&self.settings.central_connection)?;
            let tenants = list::all(&conn, &self.settings).await?;
            Ok(tenants
                .into_iter()
                .filter(|t| !t.host.is_empty())
                .map(|t| TenantPlacement {
                    tenant: t.id,
                    server: t.host,
                })
                .collect())
        })
    }

    fn registered(&self) -> BoxFuture<'_, BackendResult<Vec<RegisteredServer>>> {
        Box::pin(async move {
            let records = registry(&self.settings)
                .list()
                .await
                .map_err(|e| fail("listing the registered servers failed", e))?;
            Ok(records
                .into_iter()
                .map(|r| RegisteredServer {
                    engine: r.engine.name().to_owned(),
                    trusted: r.fingerprint.is_some(),
                    name: r.name,
                    address: r.address,
                })
                .collect())
        })
    }

    fn check_registered<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            registry(&self.settings)
                .check(name)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
    }

    /// `SELECT 1` on the admin connection's write side, where its statements run.
    fn ping_admin(&self) -> BoxFuture<'_, BackendResult<()>> {
        Box::pin(async move {
            let settings = with_stored_login(&self.settings).await?;
            let admin = db::connection(&settings.admin_connection)
                .map_err(|e| fail("it is not available", e))?;
            admin
                .query("SELECT 1")
                .use_write_connection()
                .select()
                .await
                .map(|_| ())
                .map_err(|e| fail("it does not answer", e))
        })
    }
}
