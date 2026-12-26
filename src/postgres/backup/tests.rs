use std::time::Duration;

use laravel::config::database::SslMode;

use super::*;
use crate::middleware::ConnectionSettings;
use crate::tenant::DatabaseName;

const PASSWORD: &str = "p:w\\d 'quoted'";

fn db() -> TenantDatabase {
    TenantDatabase {
        host: "db.internal:6000".to_owned(),
        name: DatabaseName::new("tenant_a").unwrap(),
        username: "tr_tenant_a".to_owned(),
        password: Secret::new(PASSWORD),
        engine: None,
    }
}

fn pg() -> PgBackup {
    let second = Duration::from_secs(1);
    PgBackup::new(PostgresConnectionSettings::new(ConnectionSettings {
        acquire_timeout: second.into(),
        idle_timeout: second.into(),
    }))
}

#[test]
fn the_tools_get_the_tenants_target_and_no_password() {
    let (pg, settings) = (pg(), BackupSettings::new("/b"));
    let pass = PassFile::create(&db()).unwrap();
    let dump = pg.dump_command(&settings, &db(), &pass, "run-1").unwrap();
    let load = pg
        .restore_command(&settings, &db(), &pass, "run-1")
        .unwrap();
    assert_eq!(dump.program, "pg_dump");
    assert_eq!(load.program, "pg_restore");
    for wanted in [
        "--format=custom",
        "--schema=\"public\"",
        "--exclude-table=\"public\".\"tenancy_identity\"",
    ] {
        assert!(dump.args.iter().any(|a| a == wanted), "{wanted}");
    }
    for wanted in ["--single-transaction", "--exit-on-error", "--schema=public"] {
        assert!(load.args.iter().any(|a| a == wanted), "{wanted}");
    }
    for command in [&dump, &load] {
        for wanted in [
            "--no-owner",
            "--no-privileges",
            "--no-password",
            "--host=db.internal",
            "--port=6000",
            "--username=tr_tenant_a",
            "--dbname=dbname='tenant_a' sslmode='require' application_name='run-1' \
             connect_timeout='15'",
        ] {
            assert!(command.args.iter().any(|a| a == wanted), "{wanted}");
        }
        assert!(
            !command
                .args
                .iter()
                .any(|a| a == "--create" || a == "--clean")
        );
        assert_eq!(command.client_password, None);
        let names: Vec<_> = command.env.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["PGPASSFILE"]);
        assert!(!command.args.join(" ").contains(PASSWORD));
        assert!(
            !command
                .env
                .iter()
                .any(|(_, v)| v.expose().contains(PASSWORD))
        );
    }
}

#[test]
fn a_value_that_could_change_the_target_is_refused() {
    let pass = PassFile::create(&db()).unwrap();
    let settings = BackupSettings::new("/b");
    for (host, user) in [
        ("-h", "u"),
        ("a b", "u"),
        ("db'x", "u"),
        ("db", ""),
        ("db", "u v"),
        ("db", "u\nv"),
    ] {
        let mut db = db();
        db.host = host.to_owned();
        db.username = user.to_owned();
        assert!(
            pg().dump_command(&settings, &db, &pass, "x").is_err(),
            "{host:?} {user:?}"
        );
        assert!(PassFile::create(&db).is_err(), "{host:?} {user:?}");
    }
    assert!(pg().with_schema("a\"b").is_err());
    assert!(pg().with_schema("pg_catalog").is_err());
    // The next restore would drop the tenant's data as its own leftover.
    for kept in ["tenancy_pro_before_restore", "Tenancy_Pro_Before_Restore"] {
        assert!(pg().with_schema(kept).is_err(), "{kept}");
    }
}

/// The archive runs as the tenant's login, so the lock and the moves are the owner's when it is
/// another one.
#[test]
fn the_owner_acts_when_it_is_another_login() {
    let acting = |pg: PgBackup| pg.acting_target(&db()).db.username;
    assert_eq!(acting(pg()), "tr_tenant_a");
    let owner = |name: &str| pg().with_owner(name, Secret::new("x"));
    assert_eq!(acting(owner("owner")), "owner");
    assert_eq!(acting(owner("tr_tenant_a")), "tr_tenant_a");
    let list = pg().list_command(&BackupSettings::new("/b"));
    assert_eq!(list.program, "pg_restore");
    assert_eq!(list.args, ["--list"]);
    assert!(list.env.is_empty(), "it connects to nothing");
}

#[test]
fn the_password_file_is_escaped_private_and_removed() {
    let pass = PassFile::create(&db()).unwrap();
    let path = std::path::PathBuf::from(pass.path_text().unwrap());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "db.internal:6000:tenant_a:tr_tenant_a:p\\:w\\\\d 'quoted'\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &std::path::Path| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
    }
    drop(pass);
    assert!(!path.parent().unwrap().exists());
    let mut broken = db();
    broken.password = Secret::new("a\nb:c");
    let err = PassFile::create(&broken).unwrap_err().to_string();
    assert!(!err.contains("b:c"), "{err}");
}

#[test]
fn debug_shows_no_owner_password() {
    let pg = PgBackup {
        connection: pg().connection.with_ssl_mode(SslMode::Prefer),
        ..pg().with_owner("owner", Secret::new("owner-pw"))
    };
    let shown = format!("{pg:?}");
    assert!(
        shown.contains("owner") && !shown.contains("owner-pw"),
        "{shown}"
    );
}

fn swap(login: &str, owner: bool) -> Swap {
    Swap::new("app", login, owner, "7-ab").unwrap()
}

/// Where the first statement with `text` is.
fn at(statements: &[String], text: &str) -> usize {
    let found = statements.iter().position(|sql| sql.contains(text));
    found.unwrap_or_else(|| panic!("no {text:?} in {statements:#?}"))
}

const KEPT: &str = "\"tenancy_pro_before_restore\"";

#[test]
fn the_earlier_data_is_moved_and_dropped_only_at_the_end() {
    let swap = swap("app.login", false);
    assert_eq!(swap.name(), "tenancy-pro-7-ab");
    let begin = swap.begin();
    assert_eq!(begin[0], format!("CREATE SCHEMA {KEPT}"));
    assert_eq!(
        begin[1],
        format!("COMMENT ON SCHEMA {KEPT} IS 'tenancy-pro-7-ab'")
    );
    assert!(begin[2].contains("nspname = 'app'"));
    assert!(begin[2].contains("SET SCHEMA %I', kind, name, 'tenancy_pro_before_restore'"));
    assert_eq!(begin.len(), 3, "no role to grant to");
    assert!(begin.iter().all(|sql| !sql.contains("DROP")));
    let finish = swap.finish(true, Vec::new()).unwrap();
    assert_eq!(finish[3], format!("DROP SCHEMA {KEPT} CASCADE"));
    assert_eq!(finish.len(), 4, "no role, and stored code is accepted");
    // Before anything goes: the tools of a run that lost its lock are ended, and what one of them
    // still loaded next to this backup is seen.
    let others = "LIKE 'tenancy-pro-%' AND application_name <> 'tenancy-pro-7-ab'";
    assert!(finish[1].contains(others) && finish[1].contains("pg_terminate_backend"));
    assert!(finish[2].contains("nspname = 'app'"));
    assert!(finish[2].contains("HAVING count(DISTINCT c.xmin::text) > 1"));
    let undo = swap.undo();
    assert!(undo[1].contains("nspname = 'app'") && undo[1].contains("'DROP %s %s CASCADE'"));
    // The functions of a range type go with it; dropped by themselves, they fail the undo.
    assert!(undo[1].contains("m.refclassid = 'pg_catalog.pg_type'::regclass"));
    assert!(undo[2].contains("nspname = 'tenancy_pro_before_restore'"));
    assert!(undo[2].contains("kind, name, 'app'"));
    // Not CASCADE: it fails, and the whole undo with it, when anything was not moved back.
    assert_eq!(undo[3], format!("DROP SCHEMA {KEPT}"));
}

#[test]
fn a_run_ends_or_undoes_only_what_carries_its_own_mark() {
    for owner in [false, true] {
        let swap = swap("tr_a", owner);
        let mark = "IS DISTINCT FROM 'tenancy-pro-7-ab'";
        let (finish, undo) = (swap.finish(false, Vec::new()).unwrap(), swap.undo());
        assert_eq!(at(&finish, mark), 0);
        assert!(at(&undo, mark) < at(&undo, "DROP"));
        // Without a mark: one that drops nothing, and one for which a backup was made.
        let back = swap.put_back();
        assert!(back.iter().all(|sql| !sql.contains("'DROP %s")));
        assert!(at(&back, "the schema is not empty") < at(&back, "SET SCHEMA"));
        assert!(at(&swap.replace(), "'DROP %s") < at(&swap.replace(), "SET SCHEMA"));
    }
    let swap = swap("tr_a", false);
    assert!(swap.end_sessions(false)[0].contains("application_name = 'tenancy-pro-7-ab'"));
    assert!(swap.end_sessions(true)[0].contains("LIKE 'tenancy-pro-%'"));
}

#[test]
fn with_an_owner_the_tenants_role_gets_no_way_to_the_earlier_data() {
    let swap = swap("tr_a", true);
    let begin = swap.begin();
    assert_eq!(
        begin[3],
        "GRANT USAGE, CREATE ON SCHEMA \"app\" TO \"tr_a\""
    );
    assert_eq!(begin.iter().filter(|sql| sql.contains("GRANT")).count(), 1);
    let undo = swap.undo();
    assert_eq!(undo.last().unwrap(), "REVOKE \"tr_a\" FROM CURRENT_USER");
    at(&undo, "REVOKE CREATE ON SCHEMA \"app\" FROM \"tr_a\"");
    for bad in ["tr\"a", "pg_monitor", "", "a b"] {
        assert!(Swap::new("app", bad, true, "1").is_err(), "{bad:?}");
    }
}

/// What the owner takes over is checked in the transaction that does it, in the whole database.
#[test]
fn what_the_owner_takes_over_is_checked_and_its_rights_are_set_anew() {
    let swap = swap("tr_a", true);
    let strict = swap.finish(false, Vec::new()).unwrap();
    let order = [
        "GRANT \"tr_a\" TO CURRENT_USER",
        "pg_terminate_backend",
        "c.xmin",
        "REVOKE CREATE ON SCHEMA \"app\" FROM \"tr_a\"",
        "REASSIGN OWNED BY \"tr_a\" TO CURRENT_USER",
        "REVOKE \"tr_a\" FROM CURRENT_USER",
        "p.prosecdef",
        "AND true AND",
        "pg_catalog.pg_trigger",
        "pg_catalog.pg_rewrite",
        "REVOKE ALL ON ALL TABLES IN SCHEMA \"app\" FROM PUBLIC, \"tr_a\" CASCADE",
        "REVOKE ALL ON ALL SEQUENCES IN SCHEMA \"app\" FROM PUBLIC, \"tr_a\" CASCADE",
        "REVOKE ALL ON SCHEMA \"app\" FROM \"tr_a\"",
        "GRANT USAGE ON SCHEMA",
        "GRANT SELECT, INSERT, UPDATE, DELETE",
    ]
    .map(|text| at(&strict, text));
    assert!(order.is_sorted(), "{order:?}");
    assert!(
        !strict
            .iter()
            .any(|sql| sql.starts_with("GRANT") && sql.contains("CREATE"))
    );
    let after = &strict[at(&strict, "REASSIGN")..];
    for check in after.iter().filter(|sql| sql.contains("RAISE EXCEPTION")) {
        assert!(!check.contains("nspname = 'app'"), "every schema: {check}");
    }
    // The mark is written into a table of its own making, by its new owner, before the grants.
    let tenant = crate::TenantId::new("acme").unwrap();
    let mark = crate::identity::restoring::take_over("app", &tenant);
    let marked = swap.finish(false, mark).unwrap();
    let order = [
        "DROP SCHEMA \"tenancy_pro_before_restore\" CASCADE",
        "REASSIGN OWNED BY",
        "DROP TABLE IF EXISTS \"app\".\"tenancy_identity\"",
        "CREATE TABLE \"app\".\"tenancy_identity\"",
        "INSERT INTO \"app\".\"tenancy_identity\" (id, tenant_id) VALUES (1, 'acme')",
        "REVOKE ALL ON ALL TABLES",
        "GRANT SELECT, INSERT, UPDATE, DELETE",
    ]
    .map(|text| at(&marked, text));
    assert!(order.is_sorted(), "{order:?}");
    let with_code = swap.finish(true, Vec::new()).unwrap();
    at(&with_code, "p.prosecdef"); // never accepted
    assert!(with_code.iter().all(|sql| !sql.contains("pg_trigger")));
}
