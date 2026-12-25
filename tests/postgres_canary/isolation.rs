//! The canary itself: tenant A's role reads and writes its own table, uses sequences of tables made
//! before and after the role, and the server refuses it tenant B's database, DDL, server-wide
//! powers and the password catalog. Then the catalog is read as the admin to confirm the
//! privileges the role holds are exactly the ones ADR-0010 grants.

use laravel::db::Connection;
use laravel_rust_tenancy_pro::postgres::ProvisionedRole;

use super::support::{
    DB_A, DB_B, INTRUDER, ROLE_A, ROLE_B, Server, admin_on, check, close, connection, holds,
    number, refused, run, tenant_connection, text,
};

/// Every role privilege check PostgreSQL makes ends in `insufficient_privilege`.
const DENIED: &[&str] = &["42501"];

/// A and B each log in as their own role and write their own row. Their tables are in separate
/// databases, so the row counts only show each write landed where it was meant to.
async fn own_data(conn_a: &Connection, conn_b: &Connection) -> Result<(), String> {
    let me = text(conn_a, "SELECT current_user::text").await?;
    check(me == ROLE_A, &format!("A's session user is {me}"))?;
    let db = text(conn_a, "SELECT current_database()::text").await?;
    check(db == DB_A, &format!("A's session database is {db}"))?;
    run(
        conn_a,
        "INSERT INTO canary (id, note) VALUES (1, 'tenant-a')",
    )
    .await?;
    run(
        conn_b,
        "INSERT INTO canary (id, note) VALUES (1, 'tenant-b')",
    )
    .await?;
    run(conn_a, "UPDATE canary SET note = 'tenant-a' WHERE id = 1").await?;
    let own = "SELECT COUNT(*) FROM canary WHERE note = 'tenant-a'";
    check(number(conn_a, own).await? == 1, "A reads its own row")?;
    let all = "SELECT COUNT(*) FROM canary";
    check(number(conn_a, all).await? == 1, "A's table holds one row")?;
    let other = "SELECT COUNT(*) FROM canary WHERE note = 'tenant-b'";
    check(number(conn_b, other).await? == 1, "B reads its own row")
}

/// Sequences: A inserts through the `serial` default of a table made before its role (the grant
/// on all sequences) and of one made after it (the default privileges), and may not `setval`.
async fn sequences(conn_a: &Connection, secrets: &[&str]) -> Result<(), String> {
    let admin_a = connection(&admin_on(DB_A))?;
    run(
        &admin_a,
        "CREATE TABLE seq_after (id serial PRIMARY KEY, note text NOT NULL)",
    )
    .await?;
    for table in ["seq_before", "seq_after"] {
        run(conn_a, &format!("INSERT INTO {table} (note) VALUES ('a')")).await?;
        let count = format!("SELECT COUNT(*) FROM {table} WHERE id = 1");
        check(
            number(conn_a, &count).await? == 1,
            &format!("A's row in {table}"),
        )?;
    }
    for sql in [
        "SELECT setval('seq_after_id_seq', 100)",
        "SELECT setval('seq_before_id_seq', 100)",
    ] {
        refused(conn_a, sql, DENIED, secrets).await?;
    }
    Ok(())
}

/// The server refuses A's role everything outside its own tables, with SQLSTATE 42501.
async fn refusals(
    server: &Server,
    a: &ProvisionedRole,
    b: &ProvisionedRole,
    conn_a: &Connection,
    secrets: &[&str],
) -> Result<(), String> {
    // A's credentials pointed at B's database (the bug a wrong database name would be): the
    // server refuses the login itself, before any table is reached. B's database exists, so
    // 3D000 (no such database) here would mean the setup is wrong, not that isolation holds.
    let a_on_b = tenant_connection(server, a, DB_B, "tp_pg_a_on_b")?;
    let b_on_a = tenant_connection(server, b, DB_A, "tp_pg_b_on_a")?;
    for (conn, sql) in [
        (&a_on_b, "SELECT note FROM canary"),
        (
            &a_on_b,
            "INSERT INTO canary (id, note) VALUES (2, 'from-a')",
        ),
        (&b_on_a, "SELECT note FROM canary"),
        (
            &b_on_a,
            "INSERT INTO canary (id, note) VALUES (3, 'from-b')",
        ),
    ] {
        refused(conn, sql, DENIED, secrets).await?;
    }
    close(a_on_b, "tp_pg_a_on_b").await;
    close(b_on_a, "tp_pg_b_on_a").await;

    let create_db = format!("CREATE DATABASE \"{INTRUDER}\"");
    let create_role = format!("CREATE ROLE \"{INTRUDER}\" LOGIN");
    let set_role = format!("SET ROLE \"{ROLE_B}\"");
    let alter_self = format!("ALTER ROLE \"{ROLE_A}\" CREATEDB");
    for sql in [
        "CREATE TABLE public.tp_pg_intruder (id integer)",
        "CREATE TEMPORARY TABLE tp_pg_intruder (id integer)",
        "SELECT rolname, rolpassword FROM pg_authid",
        "TRUNCATE canary",
        "DROP TABLE canary",
        create_db.as_str(),
        create_role.as_str(),
        set_role.as_str(),
        alter_self.as_str(),
    ] {
        refused(conn_a, sql, DENIED, secrets).await?;
    }
    Ok(())
}

/// The catalog, read as the admin: A's role has exactly ADR-0010's attributes and grants.
async fn catalog() -> Result<(), String> {
    let admin_a = connection(&admin_on(DB_A))?;
    let attributes = format!(
        "SELECT COUNT(*) FROM pg_roles WHERE rolname = '{ROLE_A}' AND rolcanlogin \
         AND NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolinherit \
         AND NOT rolreplication AND NOT rolbypassrls"
    );
    check(number(&admin_a, &attributes).await? == 1, "role attributes")?;
    let member_of = format!(
        "SELECT COUNT(*) FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.member \
         WHERE r.rolname = '{ROLE_A}'"
    );
    check(
        number(&admin_a, &member_of).await? == 0,
        "A is a member of no role",
    )?;
    // One privilege per call: with a list, PostgreSQL answers true when any one of them is held.
    let r = ROLE_A;
    let granted = [
        format!("has_database_privilege('{r}', '{DB_A}', 'CONNECT')"),
        format!("has_schema_privilege('{r}', 'public', 'USAGE')"),
        format!("has_table_privilege('{r}', 'public.canary', 'SELECT')"),
        format!("has_table_privilege('{r}', 'public.canary', 'INSERT')"),
        format!("has_table_privilege('{r}', 'public.canary', 'UPDATE')"),
        format!("has_table_privilege('{r}', 'public.canary', 'DELETE')"),
        format!("has_sequence_privilege('{r}', 'public.seq_before_id_seq', 'USAGE')"),
        format!("has_sequence_privilege('{r}', 'public.seq_after_id_seq', 'USAGE')"),
    ];
    let withheld = [
        format!("has_database_privilege('{r}', '{DB_B}', 'CONNECT')"),
        format!("has_database_privilege('{ROLE_B}', '{DB_A}', 'CONNECT')"),
        format!("has_database_privilege('{r}', '{DB_A}', 'CREATE')"),
        format!("has_database_privilege('{r}', '{DB_A}', 'TEMPORARY')"),
        format!("has_schema_privilege('{r}', 'public', 'CREATE')"),
        format!("has_table_privilege('{r}', 'public.canary', 'TRUNCATE')"),
        format!("has_table_privilege('{r}', 'public.canary', 'REFERENCES')"),
        format!("has_table_privilege('{r}', 'public.canary', 'TRIGGER')"),
        format!("has_table_privilege('{r}', 'public.canary', 'SELECT WITH GRANT OPTION')"),
        format!("has_sequence_privilege('{r}', 'public.seq_after_id_seq', 'UPDATE')"),
    ];
    for expression in &granted {
        check(
            holds(&admin_a, expression).await?,
            &format!("missing: {expression}"),
        )?;
    }
    for expression in &withheld {
        check(
            !holds(&admin_a, expression).await?,
            &format!("granted: {expression}"),
        )?;
    }
    Ok(())
}

/// Runs the whole canary for the two provisioned roles.
pub async fn canary(
    server: &Server,
    a: &ProvisionedRole,
    b: &ProvisionedRole,
) -> Result<(), String> {
    check(a.role.as_str() == ROLE_A, "A's role is the generated name")?;
    check(b.role.as_str() == ROLE_B, "B's role is the generated name")?;
    let (pw_a, pw_b) = (a.password.expose(), b.password.expose());
    check(
        pw_a.chars().count() >= 20 && pw_b.chars().count() >= 20,
        "password length",
    )?;
    let debug = format!("{a:?}{b:?}");
    check(
        !debug.contains(pw_a) && !debug.contains(pw_b),
        "a password in Debug",
    )?;
    let secrets = [pw_a, pw_b, server.password.as_str()];

    let conn_a = tenant_connection(server, a, DB_A, "tp_pg_conn_a")?;
    let conn_b = tenant_connection(server, b, DB_B, "tp_pg_conn_b")?;
    own_data(&conn_a, &conn_b).await?;
    sequences(&conn_a, &secrets).await?;
    refusals(server, a, b, &conn_a, &secrets).await?;
    // As the owner, B's table holds only B's own row: A's refused 'from-a' insert left no trace.
    let admin_b = connection(&admin_on(DB_B))?;
    let rows_b = "SELECT COUNT(*) FROM canary";
    check(
        number(&admin_b, rows_b).await? == 1,
        "B's canary table does not hold exactly one row",
    )?;
    close(conn_a, "tp_pg_conn_a").await;
    close(conn_b, "tp_pg_conn_b").await;
    catalog().await
}
