//! The archive runs as the tenant's login, so that login must reach nothing but the tenant.

use super::*;

#[test]
fn a_login_that_can_reach_more_than_its_database_restores_nothing() {
    let login = PgLogin::default;
    let tenant = |change: fn(&mut PgLogin)| {
        let mut changed = login();
        change(&mut changed);
        changed
    };
    for (name, owner, tenant, own) in [
        ("super", false, tenant(|l| l.superuser = true), login()),
        ("powers", false, tenant(|l| l.powers = true), login()),
        ("others", false, tenant(|l| l.other_databases = 1), login()),
        ("granted", false, tenant(|l| l.other_grants = 1), login()),
        ("granted-too", true, tenant(|l| l.other_grants = 1), login()),
        ("owning", true, tenant(|l| l.owns_database = true), login()),
        ("creating", true, tenant(|l| l.creates = true), login()),
        ("owner", true, login(), tenant(|l| l.superuser = true)),
    ] {
        let case = case(
            name,
            owner,
            Server {
                tenant,
                owner: own,
                ..holding()
            },
        );
        case.archive();
        let err = case.restore("a-1.dump", true).unwrap_err();
        assert!(matches!(err, BackupError::Refused(_)), "{name}: {err}");
        assert!(
            case.steps().is_empty() && case.tools().is_empty(),
            "{name}: nothing ran"
        );
    }
    // Without a separate owner the tenant's login owns its database: that is its own.
    let own = Server {
        tenant: PgLogin {
            owns_database: true,
            creates: true,
            ..login()
        },
        ..holding()
    };
    let case = case("its-own", false, own);
    case.archive();
    case.restore("a-1.dump", true).unwrap();
}

/// `ALTER ROLE CURRENT_USER PASSWORD` in an archive would take over every tenant of the login.
#[test]
fn a_login_that_another_tenant_uses_too_restores_nothing() {
    let mut case = case("shared", false, holding());
    case.app.shared = true;
    case.archive();
    let err = case.restore("a-1.dump", true).unwrap_err().to_string();
    assert!(err.contains("another tenant uses the same"), "{err}");
    assert!(case.steps().is_empty() && case.tools().is_empty());
    case.backup("a", 2).expect("a backup runs nothing foreign");
}

#[test]
fn one_login_is_known_by_its_server_and_name() {
    use crate::postgres::backup::same_login;
    let login = |host: &str, username: &str| TenantDatabase {
        host: host.to_owned(),
        name: DatabaseName::new("tenant_x").unwrap(),
        username: username.to_owned(),
        password: Secret::new("pw"),
        engine: None,
    };
    let a = login("db.internal", "u");
    assert!(same_login(&a, &login("DB.internal:5432", "u")));
    assert!(!same_login(&a, &login("db.internal", "v")));
    assert!(!same_login(&a, &login("db.internal:5433", "u")));
    assert!(!same_login(&a, &login("db2.internal", "u")));
    assert!(same_login(&a, &login("", "u")), "unreadable: refuse");
}
