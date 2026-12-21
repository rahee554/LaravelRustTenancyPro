use super::*;

fn id(raw: &str) -> TenantId {
    TenantId::new(raw).unwrap()
}

fn at(tenant: &str, server: &str) -> TenantPlacement {
    TenantPlacement {
        tenant: id(tenant),
        server: server.to_owned(),
    }
}

/// Default and admin on `db.internal`, one tenant there, two on `db-2:3307`.
fn sample() -> Directory {
    build(
        "DB.internal:3306",
        Ok("db.internal".to_owned()),
        vec![
            at("acme", "db.internal"),
            at("zeta", "db-2:3307"),
            at("beta", "DB-2:3307"),
        ],
    )
    .unwrap()
}

#[test]
fn one_spelling_per_server() {
    assert_eq!(server_key("DB.Internal").as_deref(), Some("db.internal"));
    assert_eq!(
        server_key("db.internal:3306").as_deref(),
        Some("db.internal")
    );
    assert_eq!(server_key("db:3307").as_deref(), Some("db:3307"));
    assert_eq!(server_key("[::1]:3307").as_deref(), Some("[::1]:3307"));
    assert_eq!(server_key("::1").as_deref(), Some("[::1]"));
    for invalid in ["", "db:0", "db:x", "-db", "a b", "user:pw@db"] {
        assert_eq!(server_key(invalid), None, "{invalid}");
    }
}

#[test]
fn servers_are_merged_sorted_and_carry_their_roles() {
    let dir = sample();
    let addresses: Vec<&str> = dir.servers.iter().map(|s| s.address.as_str()).collect();
    assert_eq!(addresses, ["db-2:3307", "db.internal"]);
    let main = &dir.servers[1];
    assert!(main.is_default && main.is_admin);
    assert_eq!(main.tenants, [id("acme")]);
    let second = &dir.servers[0];
    assert!(!second.is_default && !second.is_admin);
    assert_eq!(
        second.tenants,
        [id("beta"), id("zeta")],
        "sorted, case merged"
    );
    assert_eq!(dir.admin_unknown, None);
    assert!(dir.invalid.is_empty());
}

#[test]
fn an_invalid_default_is_an_error_and_the_rest_is_reported_not_guessed() {
    assert!(build("bad host", Ok("db".into()), vec![]).is_err());
    let dir = build(
        "db",
        Err(BackendError::new("socket connection")),
        vec![at("acme", "db:0")],
    )
    .unwrap();
    assert_eq!(dir.admin_unknown.as_deref(), Some(WITHHELD));
    assert_eq!(dir.invalid, [id("acme")]);
    assert!(dir.servers.iter().all(|s| !s.is_admin));
    let dir = build("db", Ok("not valid:x".into()), vec![]).unwrap();
    assert!(dir.admin_unknown.unwrap().contains("not a valid host"));
}

#[test]
fn list_prints_one_tab_separated_line_per_server() {
    assert_eq!(
        list_lines(&sample()),
        [
            "db-2:3307\ttenants only\t2 tenant(s)",
            "db.internal\tdefault, admin\t1 tenant(s)",
        ]
    );
    let dir = build(
        "db",
        Err(BackendError::new("why")),
        vec![at("acme", "db:0")],
    )
    .unwrap();
    assert_eq!(
        list_lines(&dir),
        [
            "db\tdefault\t0 tenant(s)",
            "Admin server: unknown (the backend reported an error (text withheld))",
            "Tenants with an invalid stored server: acme",
        ]
    );
}

#[test]
fn show_prints_one_server_and_refuses_an_unknown_one() {
    assert_eq!(
        show_lines(&sample(), "DB.internal:3306").unwrap(),
        [
            "Server: db.internal",
            "Default server: yes",
            "Admin server: yes",
            "Tenants: 1",
            "Tenant ids: acme",
        ]
    );
    let lines = show_lines(&sample(), "db-2:3307").unwrap();
    assert_eq!(lines[1], "Default server: no");
    assert_eq!(lines[4], "Tenant ids: beta, zeta");
    assert!(lines[5].contains("H1"), "{lines:?}");
    let err = show_lines(&sample(), "db-3").unwrap_err();
    assert!(err.contains("no known server `db-3`"), "{err}");
    assert!(show_lines(&sample(), "a b").is_err());
}

#[test]
fn long_tenant_lists_name_twenty_and_count_the_rest() {
    let many: Vec<TenantPlacement> = (0..25).map(|n| at(&format!("t{n:02}"), "db")).collect();
    let dir = build("db", Ok("db".into()), many).unwrap();
    let lines = show_lines(&dir, "db").unwrap();
    let line = &lines[4];
    assert!(line.starts_with("Tenant ids: t00, t01"), "{line}");
    assert!(line.ends_with("t19 (and 5 more)"), "{line}");
}

#[test]
fn status_passes_when_everything_is_on_the_admin_server() {
    let dir = build("db", Ok("db".into()), vec![at("acme", "db")]).unwrap();
    let status = status_report(&dir, &Ok(()));
    assert!(!status.failed);
    assert_eq!(
        status.lines,
        [
            "OK: the admin connection's server is `db`",
            "OK: the admin connection answers",
        ]
    );
}

#[test]
fn status_warns_about_h1_and_fails_on_unknown_or_unreachable_admin() {
    let status = status_report(&sample(), &Ok(()));
    assert!(!status.failed, "H1 placements warn, they do not fail");
    assert!(
        status.lines[2].starts_with("WARN: `db-2:3307`"),
        "{status:?}"
    );
    assert!(status.lines[2].ends_with("beta, zeta"), "{status:?}");

    let dir = build("db", Ok("admin-db".into()), vec![]).unwrap();
    let status = status_report(&dir, &Ok(()));
    assert!(
        status.lines[2].contains("default server `db`"),
        "{status:?}"
    );

    let status = status_report(&sample(), &Err(BackendError::new("no answer")));
    assert!(status.failed);
    assert_eq!(
        status.lines[1],
        format!("FAIL: the admin connection: {WITHHELD}")
    );

    let dir = build(
        "db",
        Err(BackendError::new("socket")),
        vec![at("x", "db:0")],
    )
    .unwrap();
    let status = status_report(&dir, &Ok(()));
    assert!(status.failed);
    assert_eq!(
        status.lines[0],
        format!("FAIL: the admin connection's server cannot be determined: {WITHHELD}")
    );
    assert_eq!(
        status.lines.last().unwrap(),
        "FAIL: tenant(s) with an invalid stored server: x"
    );
}
