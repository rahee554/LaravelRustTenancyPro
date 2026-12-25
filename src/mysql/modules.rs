//! [`TenantModuleStore`] for [`MysqlBackend`]: the central `tenant_modules` table, written by
//! `tenant:module:enable` and `tenant:module:disable`.

use std::collections::BTreeMap;

use crate::backend::{BackendResult, BoxFuture};
use crate::commands::TenantModuleStore;
use crate::module_rules::{Change, Diff, Refusal, Rules};
use crate::module_store::{rules, sql, types};
use crate::module_types::{TenantProfile, TypeChange, TypeOrder};
use crate::modules::ModuleCatalog;
use crate::tenant::TenantId;

use super::backend::MysqlBackend;
use super::central::{connection, fail, fetch_row};

const SELECT: &str =
    "SELECT module_key FROM tenant_modules WHERE tenant_id = ? ORDER BY module_key";
const INSERT: &str = "INSERT INTO tenant_modules (tenant_id, module_key, enabled_at, enabled_by) \
     VALUES (?, ?, NOW(), ?) ON DUPLICATE KEY UPDATE module_key = module_key";
const DELETE: &str = "DELETE FROM tenant_modules WHERE tenant_id = ? AND module_key = ?";

impl TenantModuleStore for MysqlBackend {
    fn catalog(&self) -> &ModuleCatalog {
        &self.catalog
    }

    fn stored<'a>(
        &'a self,
        tenant: &'a TenantId,
    ) -> BoxFuture<'a, BackendResult<Option<Vec<String>>>> {
        Box::pin(async move {
            let conn = connection(&self.settings.central_connection)?;
            if fetch_row(&conn, tenant.as_str()).await?.is_none() {
                return Ok(None);
            }
            let rows = conn
                .query(SELECT)
                .bind(tenant.as_str())
                .use_write_connection()
                .select()
                .await
                .map_err(|e| fail("reading the tenant's modules failed", e))?;
            rows.iter()
                .map(|r| r.try_get::<String>("module_key"))
                .collect::<laravel::Result<Vec<_>>>()
                .map(Some)
                .map_err(|e| fail("reading the tenant's modules failed", e))
        })
    }

    fn insert<'a>(
        &'a self,
        tenant: &'a TenantId,
        modules: &'a [String],
        enabled_by: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let conn = connection(&self.settings.central_connection)?;
            // Dependencies come first, so a failure part way leaves no module without them.
            for module in modules {
                conn.query(INSERT)
                    .bind(tenant.as_str())
                    .bind(module.as_str())
                    .bind(enabled_by)
                    .insert()
                    .await
                    .map_err(|e| fail("enabling the module failed", e))?;
            }
            Ok(())
        })
    }

    fn remove<'a>(
        &'a self,
        tenant: &'a TenantId,
        module: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let conn = connection(&self.settings.central_connection)?;
            conn.query(DELETE)
                .bind(tenant.as_str())
                .bind(module)
                .delete()
                .await
                .map(|_| ())
                .map_err(|e| fail("disabling the module failed", e))
        })
    }

    fn change<'a>(
        &'a self,
        tenant: &'a TenantId,
        wanted: &'a Change,
        by: &'a str,
    ) -> BoxFuture<'a, BackendResult<Option<Result<Diff, Refusal>>>> {
        Box::pin(async move {
            let name = &self.settings.central_connection;
            sql::change(name, &self.catalog, tenant, wanted, by).await
        })
    }

    fn rules(&self) -> BoxFuture<'_, BackendResult<Rules>> {
        Box::pin(rules::read(&self.catalog))
    }

    fn rules_revision(&self) -> BoxFuture<'_, BackendResult<u64>> {
        Box::pin(rules::revision())
    }

    fn save_rules<'a>(
        &'a self,
        rules: &'a Rules,
        by: &'a str,
        revision: u64,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(rules::save(&self.catalog, rules, by, revision))
    }

    fn everyone(&self) -> BoxFuture<'_, BackendResult<Option<Vec<(String, String)>>>> {
        Box::pin(async move {
            sql::everyone(&self.settings.central_connection)
                .await
                .map(Some)
        })
    }

    fn profile<'a>(&'a self, tenant: &'a TenantId) -> BoxFuture<'a, BackendResult<TenantProfile>> {
        Box::pin(types::profile(
            &self.settings.central_connection,
            tenant.as_str(),
        ))
    }

    fn profiles(&self) -> BoxFuture<'_, BackendResult<BTreeMap<String, TenantProfile>>> {
        Box::pin(types::profiles(&self.settings.central_connection))
    }

    fn set_type<'a>(
        &'a self,
        tenant: &'a TenantId,
        order: &'a TypeOrder,
        by: &'a str,
    ) -> BoxFuture<'a, BackendResult<Option<Result<TypeChange, Refusal>>>> {
        let name = &self.settings.central_connection;
        Box::pin(types::set_type(name, &self.catalog, tenant, order, by))
    }
}
