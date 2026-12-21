//! [`ServerDirectory`] for [`MysqlTenantAdmin`]: what the `tenancy:server-*` commands report, read
//! from the settings, the admin connection's configuration ([`super::endpoint`]) and the `tenants`
//! rows ([`super::list`]). Read only; nothing here returns or logs a credential.

use laravel::db;

use crate::backend::{BackendResult, BoxFuture};
use crate::commands::{ServerDirectory, TenantPlacement};
use crate::mysql::central::{connection, fail};

use super::MysqlTenantAdmin;
use super::endpoint::admin_endpoint;
use super::list;

impl ServerDirectory for MysqlTenantAdmin {
    fn default_server(&self) -> String {
        self.settings.server.host.clone()
    }

    /// The server `admin_connection` writes to, by the rule the H1 guard uses.
    fn admin_server(&self) -> BackendResult<String> {
        admin_endpoint(&self.settings).map(|server| server.to_string())
    }

    /// Every tenant from `list::all`, which `tenant:list` uses too: a row that cannot be read
    /// fails the call and names the tenant.
    fn placements(&self) -> BoxFuture<'_, BackendResult<Vec<TenantPlacement>>> {
        Box::pin(async move {
            let conn = connection(&self.settings.central_connection)?;
            let tenants = list::all(&conn, &self.settings).await?;
            Ok(tenants
                .into_iter()
                .map(|t| TenantPlacement {
                    tenant: t.id,
                    server: t.host,
                })
                .collect())
        })
    }

    /// `SELECT 1` on the admin connection's write side, where its statements run.
    fn ping_admin(&self) -> BoxFuture<'_, BackendResult<()>> {
        Box::pin(async move {
            let admin = db::connection(&self.settings.admin_connection)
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
