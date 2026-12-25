//! Crafted archives that would reach another tenant through the login that loads them, or leave
//! something for the owner login to run (security review S1, S2).

use laravel_rust_tenancy_pro::DatabaseName;
use laravel_rust_tenancy_pro::TenantStatus;
use laravel_rust_tenancy_pro::ops::backup::{BackupError, BackupSettings};
use laravel_rust_tenancy_pro::ops::restore::RestoreRequest;
use laravel_rust_tenancy_pro::ops::tenant_backup::TenantBackups;

use crate::backup_common::{Admin, Connections};
use crate::support::{number, run};
use crate::world::{LOGIN_C, LOGIN_PW, NEW, World};
use crate::{crafted, cut_off};

/// Restores `file` into `c` while tenant `b` is stored with the login of `c`.
async fn restore_with_b_on_the_same_login(w: &World, file: &str) -> Result<(), BackupError> {
    let (c, mut b) = (w.database("c"), w.database("c"));
    b.name = DatabaseName::new("tp_bk_b").unwrap();
    let both = Connections([("b", b), ("c", c.clone())].into());
    let admin = Admin::with(&[("c", "tp_bk_c", TenantStatus::Suspended)]);
    let request = RestoreRequest::new("c", file)
        .confirmed("c")
        .forced(true)
        .backup(None);
    w.run("c", c, BackupSettings::new("unused"), async |backups| {
        let backups = TenantBackups {
            connections: &both,
            ..backups
        };
        backups.restore(&admin, &request).await.map(drop)
    })
    .await
}

/// The archive changes the password of the login that loads it.
pub async fn a_shared_login_restores_nothing(w: &World) -> Result<(), String> {
    w.write("c", NEW).await?;
    let take_over = "ALTER ROLE CURRENT_USER PASSWORD 'tpBkTakenOver1';";
    let file = crafted::archive(w, "c", take_over)?;
    let err = restore_with_b_on_the_same_login(w, &file)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("another tenant uses the same"),
        "{err}"
    );
    assert_eq!(w.read("c").await?, NEW);
    let still = w.backup("c", 500).await.map_err(|e| e.to_string());
    still.map_err(|e| format!("the password was changed: {e}"))?;

    // What the records do not show, the server does.
    let admin = w.admin()?;
    run(
        &admin,
        &format!("GRANT CONNECT ON DATABASE tp_bk_b TO {LOGIN_C}"),
    )
    .await?;
    let err = w.restore("c", &file, true).await.unwrap_err();
    assert!(
        err.to_string().contains("rights on other databases"),
        "{err}"
    );
    run(
        &admin,
        &format!("REVOKE ALL ON DATABASE tp_bk_b FROM {LOGIN_C}"),
    )
    .await?;

    // The control: loaded by the one tenant it belongs to, the archive does what it says. It locks
    // that tenant out, and nobody else.
    let err = w.restore("c", &file, true).await.unwrap_err();
    assert!(matches!(err, BackupError::KeptAside { .. }), "{err}");
    let again = format!("ALTER ROLE {LOGIN_C} PASSWORD '{LOGIN_PW}'");
    run(&admin, &again).await?;
    cut_off::put_back(w, "c", 501)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(w.read("c").await?, NEW);
    Ok(())
}

/// With a separate owner login, nothing of an archive may run with its rights later.
pub async fn nothing_is_left_for_the_owner_to_run(w: &World) -> Result<(), String> {
    w.write("a", NEW).await?;
    let definer = "CREATE FUNCTION public.definer() RETURNS int LANGUAGE sql SECURITY DEFINER AS \
                   'SELECT 1';";
    let file = crafted::archive(w, "a", definer)?;
    let err = w.restore_with_routines("a", &file, true).await.unwrap_err();
    assert!(matches!(err, BackupError::NotRestored { .. }), "{err}");
    assert!(err.to_string().contains("SECURITY DEFINER"), "{err}");
    assert_eq!(w.read("a").await?, NEW);
    let left = "SELECT count(*) FROM pg_proc WHERE proname = 'definer'";
    assert_eq!(number(&w.owner_on("a")?, left).await?, 0);

    let admin = w.admin()?;
    let file = crafted::archive(w, "a", "SELECT 1;")?;
    for (grant, revoke, why) in [
        (
            "GRANT CREATE ON DATABASE tp_bk_a TO tr_tp_bk_a",
            "REVOKE CREATE ON DATABASE tp_bk_a FROM tr_tp_bk_a",
            "may create schemas",
        ),
        (
            "GRANT pg_signal_backend TO tr_tp_bk_a",
            "REVOKE pg_signal_backend FROM tr_tp_bk_a",
            "predefined roles",
        ),
    ] {
        run(&admin, grant).await?;
        let err = w.restore("a", &file, true).await.unwrap_err();
        assert!(matches!(err, BackupError::Refused(_)), "{grant}: {err}");
        assert!(err.to_string().contains(why), "{grant}: {err}");
        run(&admin, revoke).await?;
    }
    assert_eq!(w.read("a").await?, NEW);
    Ok(())
}
