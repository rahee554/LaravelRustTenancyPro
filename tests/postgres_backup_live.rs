//! Live PostgreSQL backup and restore: real `pg_dump` and `pg_restore` on throw-away databases.
//!
//! Needs a superuser URL in `TENANCY_PG_URL` (a scratch server, never one with real data) and the
//! client tools, from the search path or `TENANCY_PRO_PG_DUMP` and `TENANCY_PRO_PG_RESTORE`:
//!
//! ```text
//! TENANCY_PG_URL=postgres://user:password@127.0.0.1:5433/postgres \
//!   cargo test --features postgres --test postgres_backup_live -- --ignored
//! ```
//!
//! Tenants `a` and `b` have the crate's own role (data access only, ADR-0010), and a non-superuser
//! owner login migrates them. Tenant `c` logs in as the owner of its database. Everything made is
//! dropped by its exact name before and after: databases `tp_bk_a`, `tp_bk_b`, `tp_bk_c`, roles
//! `tr_tp_bk_a`, `tr_tp_bk_b`, `tp_bk_c_login`, `tp_bk_owner`.
#![cfg(feature = "postgres")]

mod backup_common;
#[path = "postgres_backup/crafted.rs"]
mod crafted;
#[path = "postgres_backup/cut_off.rs"]
mod cut_off;
#[path = "postgres_backup/logins.rs"]
mod logins;
#[allow(dead_code)]
#[path = "postgres_canary/support.rs"]
mod support;
#[path = "postgres_backup/world.rs"]
mod world;

use std::time::Duration;

use laravel_rust_tenancy_pro::ops::backup::BackupError;
use support::{live_app, number, run, skip, text, url};
use world::{KEPT, NEW, OLD, World};

/// A backup of `a` brings its old rows back, `b` keeps its new ones, and the tenant's role has the
/// rights it had before, no more.
async fn round_trip_with_an_owner(w: &World) -> Result<(), String> {
    w.write("a", OLD).await?;
    w.write("b", OLD).await?;
    let file = w.backup("a", 100).await.map_err(|e| e.to_string())?;
    w.write("a", NEW).await?;
    w.write("b", NEW).await?;
    let owner = w.owner_on("a")?;
    run(&owner, "CREATE TABLE made_later (id int)").await?;
    w.restore("a", &file, false)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(w.read("a").await?, OLD);
    assert_eq!(w.read("b").await?, NEW, "the other tenant is untouched");
    let tables = "SELECT string_agg(c.relname, ',' ORDER BY c.relname) FROM pg_class c \
                  WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r' \
                  AND c.relowner = 'tp_bk_owner'::regrole";
    assert_eq!(
        text(&owner, tables).await?,
        "children,notes,tenancy_identity",
        "owned by the owner again, and marked"
    );
    assert_eq!(number(&owner, KEPT).await?, 0);
    let member = "SELECT count(*) FROM pg_auth_members m WHERE m.member = 'tp_bk_owner'::regrole \
                  AND m.roleid = 'tr_tp_bk_a'::regrole AND m.set_option";
    assert_eq!(
        number(&owner, member).await?,
        0,
        "no lasting membership in the role"
    );

    let tenant = w.tenant("a")?;
    run(&tenant, "INSERT INTO notes (body) VALUES ('after')").await?;
    run(&tenant, "DELETE FROM notes WHERE body = 'after'").await?;
    for refused in [
        "CREATE TABLE public.mine (id int)",
        "DROP TABLE public.notes",
        "TRUNCATE public.notes",
    ] {
        assert!(run(&tenant, refused).await.is_err(), "{refused}");
    }
    // Migrations go on: the owner alters a restored table, and new ones are open to the tenant.
    run(&owner, "ALTER TABLE notes ADD COLUMN extra citext").await?;
    run(&owner, "ALTER TABLE notes DROP COLUMN extra").await?;
    run(&owner, "CREATE TABLE next_table (id int)").await?;
    run(&tenant, "INSERT INTO next_table VALUES (1)").await?;
    run(&owner, "DROP TABLE next_table").await
}

/// Tenant `c` owns its database: no second login takes part.
async fn round_trip_as_the_database_owner(w: &World) -> Result<(), String> {
    w.write("c", OLD).await?;
    let file = w.backup("c", 100).await.map_err(|e| e.to_string())?;
    w.write("c", NEW).await?;
    w.restore("c", &file, false)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(w.read("c").await?, OLD);
    assert_eq!(number(&w.tenant("c")?, KEPT).await?, 0);
    Ok(())
}

async fn refusals(w: &World) -> Result<(), String> {
    // `b`'s backup under `a`'s name is still `b`'s.
    let file = w.backup("b", 200).await.map_err(|e| e.to_string())?;
    let err = w.restore("a", &file, false).await.unwrap_err();
    assert!(matches!(err, BackupError::OtherTenant { .. }), "{err}");
    // An archive that was cut short, without a manifest to say so.
    let whole = std::fs::read(w.dir.join(&file)).unwrap();
    std::fs::write(w.dir.join("cut.dump"), &whole[..whole.len() - 200]).unwrap();
    w.write("a", NEW).await?;
    let err = w.restore("a", "cut.dump", true).await.unwrap_err();
    assert!(matches!(err, BackupError::NotRestored { .. }), "{err}");
    assert_eq!(w.read("a").await?, NEW);
    // A superuser would reach every tenant.
    let err = w.restore_as_superuser("a", &file).await.unwrap_err();
    assert!(err.to_string().contains("superuser"), "{err}");
    assert!(!err.to_string().contains(&w.server.password), "no password");
    // A wrong password is refused by the server, and not repeated.
    let err = w
        .backup_with_password("a", "wrong-pw-1234")
        .await
        .unwrap_err();
    assert!(!err.to_string().contains("wrong-pw-1234"), "{err}");
    assert_eq!(w.read("a").await?, NEW);
    Ok(())
}

async fn stored_code(w: &World) -> Result<(), String> {
    let owner = w.owner_on("b")?;
    run(
        &owner,
        "CREATE FUNCTION touch() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END'",
    )
    .await?;
    run(
        &owner,
        "CREATE TRIGGER touched BEFORE UPDATE ON notes FOR EACH ROW EXECUTE FUNCTION touch()",
    )
    .await?;
    w.write("b", OLD).await?;
    let file = w.backup("b", 300).await.map_err(|e| e.to_string())?;
    w.write("b", NEW).await?;
    let err = w.restore("b", &file, false).await.unwrap_err();
    assert!(err.to_string().contains("--allow-routines"), "{err}");
    assert_eq!(w.read("b").await?, NEW);
    w.restore_with_routines("b", &file, false)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(w.read("b").await?, OLD);
    Ok(())
}

/// The load is killed at its time limit while the archive sleeps on the server.
async fn a_load_that_is_killed(w: &World) -> Result<(), String> {
    w.write("a", NEW).await?;
    let file = crafted::archive(w, "a", "SELECT pg_sleep(120);")?;
    let err = w
        .restore_within("a", &file, Duration::from_secs(8))
        .await
        .unwrap_err();
    assert!(matches!(err, BackupError::NotRestored { .. }), "{err}");
    assert!(err.to_string().contains("8 seconds"), "{err}");
    assert_eq!(w.read("a").await?, NEW);
    let left = "SELECT count(*) FROM pg_stat_activity WHERE application_name LIKE 'tenancy-pro-%'";
    assert_eq!(number(&w.admin()?, left).await?, 0, "no session is left");
    Ok(())
}

async fn scenario(w: &World) -> Result<(), String> {
    w.prepare().await?;
    round_trip_with_an_owner(w).await?;
    round_trip_as_the_database_owner(w).await?;
    refusals(w).await?;
    crafted::none_reaches_another_tenant(w).await?;
    a_load_that_is_killed(w).await?;
    logins::a_shared_login_restores_nothing(w).await?;
    logins::nothing_is_left_for_the_owner_to_run(w).await?;
    cut_off::with_nothing_in_its_place(w).await?;
    cut_off::with_newer_rows_in_its_place(w).await?;
    cut_off::a_lost_lock_changes_nothing_more(w).await?;
    cut_off::two_servers_do_not_restore_at_once(w).await?;
    stored_code(w).await
}

#[laravel::test(app = live_app)]
#[ignore = "needs live PostgreSQL and its client tools: set TENANCY_PG_URL"]
async fn a_tenants_backup_goes_back_and_nothing_else_does() {
    let Some(url) = url() else {
        return skip("postgres_backup_live");
    };
    let w = World::new(&url);
    w.reset().await;
    let result = scenario(&w).await;
    w.reset().await;
    let _ = std::fs::remove_dir_all(&w.dir);
    if let Err(why) = result {
        panic!("{}", why.replace(&w.server.password, "[redacted]"));
    }
}
