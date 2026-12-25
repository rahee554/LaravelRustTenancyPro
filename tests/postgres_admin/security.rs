//! The steps of `postgres_admin_live.rs` for an open admin schema, for a create that stopped
//! between `CREATE DATABASE` and the end of its sealing, and for a stale row of another
//! installation.

use laravel_rust_tenancy_pro::ops::admin::TenantAdmin;

use crate::app::{ADMIN, CENTRAL, SETUP};
use crate::scenarios::{
    as_role, create, database, databases, drop_named, roles, rows, stored, wanted,
};
use crate::support::{Server, check, connection, run, text};

/// A schema `public` of the admin's database that every role may create in refuses a create.
pub async fn open_admin_schema_is_refused(admin: &dyn TenantAdmin) -> Result<(), String> {
    let setup = connection(SETUP)?;
    run(&setup, "GRANT CREATE ON SCHEMA public TO PUBLIC").await?;
    let made = create(admin, "a").await;
    run(&setup, "REVOKE CREATE ON SCHEMA public FROM PUBLIC").await?;
    check(made.is_err(), "created although the admin schema is open")?;
    let left = databases("a").await? + roles("a").await? + rows("a").await?;
    check(left == 0, "the failed create left something behind")
}

/// The connection limit the create of `name` would give its database.
async fn proof(name: &str) -> Result<i64, String> {
    let sql = format!(
        "SELECT (1000000000 + (('x' || substr(encode(sha256(convert_to(\
         'laravel-rust-tenancy-pro:database:' || db_password, 'UTF8')), 'hex'), 1, 8))\
         ::bit(32)::bigint % 1000000000))::text FROM tenants WHERE id = '{name}'"
    );
    let found = text(&connection(CENTRAL)?, &sql).await?;
    found.parse().map_err(|_| "no proof for the row".to_owned())
}

/// Reserves `seal`, then makes its database on `as_connection` the way an interrupted create
/// leaves it, with `off` added to the limit.
async fn interrupted(admin: &dyn TenantAdmin, as_connection: &str, off: i64) -> Result<(), String> {
    admin
        .reserve(&wanted("seal")?)
        .await
        .map_err(|e| e.to_string())?;
    let limit = proof("seal").await? + off;
    let sql = format!(
        "CREATE DATABASE {} TEMPLATE template0 ALLOW_CONNECTIONS false CONNECTION LIMIT {limit}",
        database("seal")
    );
    run(&connection(as_connection)?, &sql).await
}

/// Refused and untouched, then finished by the same command once the database is removed.
async fn refused_then_removed(admin: &dyn TenantAdmin) -> Result<(), String> {
    check(
        create(admin, "seal").await.is_err(),
        "adopted a database without a sound proof",
    )?;
    check(databases("seal").await? == 1, "the database is gone")?;
    let drop = format!("DROP DATABASE {}", database("seal"));
    run(&connection(SETUP)?, &drop).await?;
    create(admin, "seal").await?;
    drop_named(admin, "seal").await
}

pub async fn half_sealed(admin: &dyn TenantAdmin, limited: bool) -> Result<(), String> {
    // Stopped right after CREATE DATABASE: the limit is the proof.
    interrupted(admin, ADMIN, 0).await?;
    create(admin, "seal").await?;
    drop_named(admin, "seal").await?;
    // Stopped after the mark, before the database was opened.
    let new = wanted("seal")?;
    admin.reserve(&new).await.map_err(|e| e.to_string())?;
    admin
        .create_database(&new)
        .await
        .map_err(|e| e.to_string())?;
    let close = format!(
        "ALTER DATABASE {} WITH ALLOW_CONNECTIONS false",
        database("seal")
    );
    run(&connection(SETUP)?, &close).await?;
    create(admin, "seal").await?;
    drop_named(admin, "seal").await?;
    // Another limit is no proof.
    interrupted(admin, ADMIN, 1).await?;
    refused_then_removed(admin).await?;
    // Nor is the right limit on a database that another role owns.
    if limited {
        interrupted(admin, SETUP, 0).await?;
        refused_then_removed(admin).await?;
    }
    Ok(())
}

/// The password the row of `name` holds now.
pub async fn password_of(name: &str) -> Result<String, String> {
    let sql = format!("SELECT db_password::text FROM tenants WHERE id = '{name}'");
    text(&connection(CENTRAL)?, &sql).await
}

/// Puts the row of `name` back into an unfinished create with `placeholder`.
pub async fn unfinish(name: &str, placeholder: &str) -> Result<(), String> {
    set_row(name, true, placeholder).await
}

/// The error is fixed: the statement holds a password.
async fn set_row(name: &str, provisioning: bool, password: &str) -> Result<(), String> {
    let sql = format!(
        "UPDATE tenants SET provisioning = {provisioning}, db_password = '{}' WHERE id = '{name}'",
        password.replace('\'', "''")
    );
    run(&connection(CENTRAL)?, &sql)
        .await
        .map_err(|_| "rewriting the tenant row failed".to_owned())
}

/// The finished tenant plays another installation's: this row is turned into a stale create of the
/// same name, with its own placeholder. Neither a rerun nor a drop may touch database or role.
pub async fn another_installation(server: &Server, admin: &dyn TenantAdmin) -> Result<(), String> {
    create(admin, "other").await?;
    let login = stored("other").await?;
    let password = password_of("other").await?;
    unfinish("other", "a-placeholder-of-this-installation").await?;
    let new = wanted("other")?;
    check(
        create(admin, "other").await.is_err(),
        "a rerun took over another installation's database",
    )?;
    check(
        admin.drop_database(&new.database).await.is_err(),
        "a rollback dropped another installation's database",
    )?;
    check(
        drop_named(admin, "other").await.is_err(),
        "a drop removed another installation's database",
    )?;
    check(
        databases("other").await? == 1 && roles("other").await? == 1,
        "the other installation lost its database or role",
    )?;
    as_role(server, &login, &database("other"), "SELECT 1", false).await?;
    set_row("other", false, &password).await?;
    drop_named(admin, "other").await
}
