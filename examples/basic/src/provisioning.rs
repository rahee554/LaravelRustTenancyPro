//! Creates a tenant: registry rows, the tenant's sqlite file, and its tenant migrations.

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db;
use laravel_rust_tenancy_pro::sqlite::{SqliteDirectory, TenantFile};
use laravel_rust_tenancy_pro::{DatabaseName, TenantId};

use crate::migrations::{self, TENANT};
use crate::registry::central;

/// Creates tenant `id` with one domain and a company name, and runs the tenant migrations on its
/// file. Safe to run again: rows are only added when missing and migrations only run once.
pub async fn create_tenant(dir: &SqliteDirectory, id: &str, domain: &str, company: &str) -> laravel::Result<()> {
    let fail = |e: &dyn std::fmt::Display| laravel::Error::msg(e.to_string());
    let central = central()?;
    let id = id.to_owned();
    let domain = domain.to_owned();
    let company = company.to_owned();
    let status = "active";
    db::query!(central, "INSERT OR IGNORE INTO tenants (id, status, db_name) VALUES ({id}, {status}, {id})")
        .statement()
        .await?;
    db::query!(central, "INSERT OR IGNORE INTO domains (domain, tenant_id) VALUES ({domain}, {id})")
        .statement()
        .await?;

    // A provisioning-only connection to the tenant's file. Requests use the `tenant:<id>`
    // connection that `TenantConnection` registers itself.
    let name = DatabaseName::new(id.clone()).map_err(|e| fail(&e))?;
    let tenant = TenantId::new(id.clone()).map_err(|e| fail(&e))?;
    dir.create_folder(&tenant).map_err(|e| fail(&e))?;
    let file = TenantFile::for_tenant(dir, &tenant, &name).map_err(|e| fail(&e))?;
    let options = SqliteOptions::new().filename(file.path()).create_if_missing(true);
    let connection_name = format!("provision:{id}");
    db::manager().add_connection(connection_name.clone(), ConnectionConfig::sqlite(options));
    let tenant_db = db::connection(&connection_name)?;

    let ran = migrations::migrate(&tenant_db, TENANT).await?;
    println!("tenant `{id}`: ran {} tenant migration(s): {}", ran.len(), ran.join(", "));
    db::query!(tenant_db, "INSERT OR REPLACE INTO settings (key, value) VALUES ('company_name', {company})")
        .statement()
        .await?;
    Ok(())
}
