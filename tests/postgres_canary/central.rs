//! Security verification D3: a tenant role keeps `PUBLIC`'s `CONNECT` and `TEMPORARY` on every
//! database whose owner did not revoke them, the central database included. ADR-0010 tells
//! operators to revoke them there (or refuse tenant roles in `pg_hba.conf`). The canary does not
//! change the database the URL names; it makes `tp_pg_central`, closes it the way ADR-0010 says,
//! and proves tenant A is then refused it. Whether A may connect to the URL's own database is
//! reported, not asserted (by default it may).

use laravel_rust_tenancy_pro::postgres::ProvisionedRole;

use super::support::{
    ADMIN, DB_CENTRAL, ROLE_A, Server, check, close, connection, holds, refused, report, run,
    tenant_connection,
};

/// `42501` when the server checks the `CONNECT` privilege, `28000` when `pg_hba.conf` rejects
/// the login before that.
const CENTRAL_REFUSED: &[&str] = &["42501", "28000"];

pub async fn central_refused(
    server: &Server,
    a: &ProvisionedRole,
    secrets: &[&str],
) -> Result<(), String> {
    let admin = connection(ADMIN)?;
    let url_db_open =
        format!("has_database_privilege('{ROLE_A}', current_database()::text, 'CONNECT')");
    let open = holds(&admin, &url_db_open).await?;
    report(&format!(
        "tenant role A {} CONNECT on the URL's own database (PUBLIC's default unless revoked)",
        if open { "holds" } else { "does not hold" }
    ));

    run(
        &admin,
        &format!("CREATE DATABASE \"{DB_CENTRAL}\" TEMPLATE template0"),
    )
    .await?;
    run(
        &admin,
        &format!("REVOKE CONNECT, TEMPORARY ON DATABASE \"{DB_CENTRAL}\" FROM PUBLIC"),
    )
    .await?;
    for privilege in ["CONNECT", "TEMPORARY", "CREATE"] {
        let held = format!("has_database_privilege('{ROLE_A}', '{DB_CENTRAL}', '{privilege}')");
        check(!holds(&admin, &held).await?, &format!("granted: {held}"))?;
    }
    let conn = tenant_connection(server, a, DB_CENTRAL, "tp_pg_a_on_central")?;
    let code = refused(&conn, "SELECT 1", CENTRAL_REFUSED, secrets).await;
    close(conn, "tp_pg_a_on_central").await;
    let code = code?;
    let by = if code == "42501" {
        "the CONNECT privilege check"
    } else {
        "pg_hba.conf"
    };
    report(&format!(
        "tenant role A on the closed central test database: refused, SQLSTATE {code} ({by})"
    ));
    run(
        &admin,
        &format!("DROP DATABASE IF EXISTS \"{DB_CENTRAL}\" WITH (FORCE)"),
    )
    .await
}
