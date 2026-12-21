//! Drop and re-create: `drop_tenant_role` removes only A's role and keeps B's, and a create that
//! meets a role of the generated name refuses it and leaves that role exactly as it was.

use laravel_rust_tenancy_pro::postgres::{
    PgRoleSettings, PostgresDatabaseManager, ProvisionedRole,
};

use super::secrets::{clean, safe};
use super::support::{
    ADMIN, DB_A, DB_B, DB_C, ROLE_A, ROLE_B, ROLE_C, Server, admin_on, check, close, connection,
    holds, number, refused, run, tenant_connection,
};

fn role_count(role: &str) -> String {
    format!("SELECT COUNT(*) FROM pg_roles WHERE rolname = '{role}'")
}

/// A tampered stored name is refused; the real one drops A's role only, and A can no longer log in.
async fn drop_only_a(
    server: &Server,
    manager: &PostgresDatabaseManager,
    a: &ProvisionedRole,
) -> Result<(), String> {
    let settings = PgRoleSettings::default();
    let secrets = [a.password.expose(), server.password.as_str()];
    let admin = connection(ADMIN)?;
    let admin_a = connection(&admin_on(DB_A))?;
    let tampered = manager.drop_tenant_role(DB_A, ROLE_B, Some(&admin_a), &settings);
    let refusal = tampered
        .await
        .err()
        .map(|e| e.to_string())
        .ok_or("dropping B's role through A's database was allowed")?;
    let refusal = clean("the tampered drop's refusal", refusal, &secrets)?;
    check(
        refusal.contains("the stored role is not the role generated for this database"),
        &refusal,
    )?;
    check(
        number(&admin, &role_count(ROLE_B)).await? == 1,
        "B's role kept after the refusal",
    )?;

    manager
        .drop_tenant_role(DB_A, a.role.as_str(), Some(&admin_a), &settings)
        .await
        .map_err(|e| safe("drop A's role", e.to_string(), &secrets))?;
    check(
        number(&admin, &role_count(ROLE_A)).await? == 0,
        "A's role dropped",
    )?;
    check(
        number(&admin, &role_count(ROLE_B)).await? == 1,
        "B's role kept",
    )?;

    // A's old credentials no longer log in: the server answers with an authentication error
    // (28P01 under password authentication, 28000 when the role is unknown under trust).
    let gone = tenant_connection(server, a, DB_A, "tp_pg_a_dropped")?;
    refused(&gone, "SELECT 1", &["28P01", "28000"], &secrets).await?;
    close(gone, "tp_pg_a_dropped").await;

    // Dropping A's database: close the admin pool on it first, then only A's database is gone.
    admin_a.close().await;
    manager
        .drop(DB_A)
        .await
        .map_err(|e| format!("drop {DB_A}: {e}"))?;
    let db_count = |db: &str| format!("SELECT COUNT(*) FROM pg_database WHERE datname = '{db}'");
    check(
        number(&admin, &db_count(DB_A)).await? == 0,
        "A's database dropped",
    )?;
    check(
        number(&admin, &db_count(DB_B)).await? == 1,
        "B's database kept",
    )?;
    Ok(())
}

/// Creating B's role again is refused, and B still logs in with its original password and grants.
async fn existing_b_untouched(
    server: &Server,
    manager: &PostgresDatabaseManager,
    b: &ProvisionedRole,
) -> Result<(), String> {
    let admin_b = connection(&admin_on(DB_B))?;
    let settings = PgRoleSettings::default();
    let again = manager.create_tenant_role(DB_B, &admin_b, &settings);
    let text = again.await.err().map(|e| e.to_string());
    let text = text.ok_or("an existing role was adopted")?;
    let secrets = [b.password.expose(), server.password.as_str()];
    let text = clean("the refusal of B's existing role", text, &secrets)?;
    check(text.contains("already exists"), &text)?;

    let conn_b = tenant_connection(server, b, DB_B, "tp_pg_conn_b_again")?;
    let own = "SELECT COUNT(*) FROM canary WHERE note = 'tenant-b'";
    check(number(&conn_b, own).await? == 1, "B still reads its row")?;
    close(conn_b, "tp_pg_conn_b_again").await;
    Ok(())
}

/// A role made by someone else under C's generated name: the create refuses it and changes
/// nothing about it (still `NOLOGIN`, its connection limit kept, no `CONNECT` on C's database).
async fn orphan_untouched(
    server: &Server,
    manager: &PostgresDatabaseManager,
) -> Result<(), String> {
    let admin = connection(ADMIN)?;
    manager
        .create(DB_C)
        .await
        .map_err(|e| format!("create {DB_C}: {e}"))?;
    let orphan = format!("CREATE ROLE \"{ROLE_C}\" NOLOGIN CONNECTION LIMIT 3");
    run(&admin, &orphan).await?;
    let admin_c = connection(&admin_on(DB_C))?;
    let settings = PgRoleSettings::default();
    let made = manager.create_tenant_role(DB_C, &admin_c, &settings);
    let text = made.await.err().map(|e| e.to_string());
    let text = text.ok_or("a pre-existing role was adopted")?;
    let text = clean(
        "the refusal of the orphan",
        text,
        &[server.password.as_str()],
    )?;
    check(text.contains("already exists"), &text)?;
    let kept = format!(
        "SELECT COUNT(*) FROM pg_roles WHERE rolname = '{ROLE_C}' AND NOT rolcanlogin \
         AND rolconnlimit = 3"
    );
    check(
        number(&admin, &kept).await? == 1,
        "the orphan's attributes kept",
    )?;
    let connect = format!("has_database_privilege('{ROLE_C}', '{DB_C}', 'CONNECT')");
    check(
        !holds(&admin_c, &connect).await?,
        "the orphan was granted CONNECT",
    )
}

pub async fn lifecycle(
    server: &Server,
    manager: &PostgresDatabaseManager,
    a: &ProvisionedRole,
    b: &ProvisionedRole,
) -> Result<(), String> {
    drop_only_a(server, manager, a).await?;
    existing_b_untouched(server, manager, b).await?;
    orphan_untouched(server, manager).await
}
