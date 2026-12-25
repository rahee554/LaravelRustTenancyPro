//! A restore that ends without its last step, as in a crash, and two servers at the same tenant.

use std::time::Duration;

use laravel::db::Connection;
use laravel::task;
use laravel_rust_tenancy_pro::TenantStatus;
use laravel_rust_tenancy_pro::ops::backup::{BackupError, BackupLocation, BackupSettings};
use laravel_rust_tenancy_pro::ops::restore::{PreRestoreBackup, RestoreRequest};
use laravel_rust_tenancy_pro::ops::tenant_backup::{PutBackReport, TenantBackups};

use crate::backup_common::{Admin, dir};
use crate::crafted;
use crate::support::{number, run};
use crate::world::{KEPT, NEW, OLD, World};

const NEWER: &str = "newer";
const RUNS: &str = "application_name LIKE 'tenancy-pro-%'";

/// The locks of all runs on the server. The first number is the package's own.
const LOCK: &str = "pg_locks WHERE locktype = 'advisory' AND classid = 1415606863 AND objid = 1";

/// Until `sql` counts `wanted`, for a minute at most.
async fn wait_for(conn: &Connection, sql: &str, wanted: i64) -> Result<(), String> {
    for _ in 0..300 {
        if number(conn, sql).await? == wanted {
            return Ok(());
        }
        task::sleep(Duration::from_millis(200)).await;
    }
    Err(format!("never {wanted}: {sql}"))
}

/// Until the archive of a restore is asleep on the server.
async fn asleep(w: &World) -> Result<(), String> {
    let sql = format!(
        "SELECT count(*) FROM pg_stat_activity WHERE {RUNS} AND state = 'active' \
         AND query LIKE '%pg_sleep%'"
    );
    wait_for(&w.admin()?, &sql, 1).await
}

/// Leaves a restore of `a` where a crash of the application would, in the middle of the load.
async fn cut_off(w: &World) -> Result<(), String> {
    let file = crafted::archive(w, "a", "SELECT pg_sleep(100);")?;
    task::select! {
        ended = w.restore("a", &file, true) => return Err(format!("it ended: {ended:?}")),
        ready = asleep(w) => ready?,
    }
    let admin = w.admin()?;
    // The server sees the lost connection a moment later.
    wait_for(&admin, &format!("SELECT count(*) FROM {LOCK}"), 0).await?;
    assert_eq!(number(&w.owner_on("a")?, KEPT).await?, 1);
    Ok(())
}

/// `tenant:restore <id> --put-back`.
pub async fn put_back(w: &World, id: &'static str, at: u64) -> Result<PutBackReport, BackupError> {
    let database = format!("tp_bk_{id}");
    let admin = Admin::with(&[(id, &database, TenantStatus::Suspended)]);
    let request = RestoreRequest::new(id, "")
        .confirmed(id)
        .backup(Some(PreRestoreBackup {
            routines: false,
            unix_secs: at,
        }));
    w.run(
        id,
        w.database(id),
        BackupSettings::new("unused"),
        async |b| b.put_back(&admin, &request).await,
    )
    .await
}

/// The next restore puts the earlier data back by itself. It then fails, so what is there is that.
pub async fn with_nothing_in_its_place(w: &World) -> Result<(), String> {
    w.write("a", NEW).await?;
    cut_off(w).await?;
    let file = crafted::archive(w, "a", "SET ROLE tp_bk_owner;")?;
    let err = w.restore("a", &file, true).await.unwrap_err();
    assert!(matches!(err, BackupError::NotRestored { .. }), "{err}");
    assert_eq!(w.read("a").await?, NEW);
    assert_eq!(number(&w.owner_on("a")?, KEPT).await?, 0);
    let none = put_back(w, "a", 599).await.unwrap_err().to_string();
    assert!(none.contains("nothing to put back"), "{none}");
    Ok(())
}

/// The tenant is migrated and used again before anybody looks. Its new rows have no copy.
pub async fn with_newer_rows_in_its_place(w: &World) -> Result<(), String> {
    w.write("a", NEW).await?;
    cut_off(w).await?;
    let end = format!("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE {RUNS}");
    run(&w.admin()?, &end).await?;
    let owner = w.owner_on("a")?;
    for sql in [
        "CREATE TABLE notes (id serial PRIMARY KEY, body citext NOT NULL)",
        "CREATE TABLE children (note int REFERENCES notes (id) ON DELETE CASCADE)",
    ] {
        run(&owner, sql).await?;
    }
    w.write("a", NEWER).await?;

    let file = crafted::archive(w, "a", "SELECT 1;")?;
    let restored = w.restore("a", &file, true).await.unwrap_err();
    let saved = w.backup("a", 600).await.unwrap_err();
    for err in [restored, saved] {
        assert!(matches!(err, BackupError::Refused(_)), "{err}");
        let text = err.to_string();
        assert!(text.contains("tenancy_pro_before_restore"), "{text}");
        assert!(text.contains("--put-back --confirm=a"), "{text}");
    }
    assert_eq!(w.read("a").await?, NEWER, "the new rows survive");
    assert_eq!(number(&owner, KEPT).await?, 1, "and so do the old ones");

    // The choice: the old rows, after a backup of the new ones.
    let report = put_back(w, "a", 601).await.map_err(|e| e.to_string())?;
    assert_eq!(w.read("a").await?, NEW);
    assert_eq!(number(&owner, KEPT).await?, 0);
    let file = report.replaced.expect("a backup of what was replaced");
    let file = file.file_name().unwrap().to_str().unwrap();
    w.restore("a", file, false)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(w.read("a").await?, NEWER);
    Ok(())
}

/// The server ends the connection with the lock while the backup loads, and the tenant is used again.
/// The restore notices, but it may neither finish nor undo itself: both would be wrong by now.
pub async fn a_lost_lock_changes_nothing_more(w: &World) -> Result<(), String> {
    w.write("a", NEW).await?;
    let file = crafted::archive(w, "a", "SELECT pg_sleep(15);")?;
    let owner = w.owner_on("a")?;
    let meanwhile = async {
        asleep(w).await?;
        let admin = w.admin()?;
        run(
            &admin,
            &format!("SELECT pg_terminate_backend(pid) FROM {LOCK}"),
        )
        .await?;
        wait_for(&admin, &format!("SELECT count(*) FROM {LOCK}"), 0).await?;
        run(&owner, "CREATE TABLE later AS SELECT 1 AS id").await
    };
    let (ended, wrote) = task::join!(w.restore("a", &file, true), meanwhile);
    wrote?;
    let err = ended.err().ok_or("restored without the lock")?;
    assert!(matches!(err, BackupError::KeptAside { .. }), "{err}");
    let text = err.to_string();
    assert!(text.contains("backup lock was lost"), "{text}");
    assert!(text.contains("--put-back"), "{text}");
    let later = "SELECT count(*) FROM later";
    assert_eq!(
        number(&owner, later).await?,
        1,
        "written without the lock: kept"
    );
    assert_eq!(number(&owner, KEPT).await?, 1);

    let report = put_back(w, "a", 602).await.map_err(|e| e.to_string())?;
    assert!(report.replaced.is_some(), "`later` is in the backup");
    assert_eq!(w.read("a").await?, NEW);
    assert_eq!(number(&owner, KEPT).await?, 0);
    Ok(())
}

/// Two application servers have folders of their own, so the lock file of one means nothing to the
/// other.
pub async fn two_servers_do_not_restore_at_once(w: &World) -> Result<(), String> {
    w.write("a", NEW).await?;
    let file = crafted::archive(w, "a", "SELECT pg_sleep(30);")?;
    let folder = dir("pg-live-second");
    std::fs::copy(w.dir.join(&file), folder.join(&file)).map_err(|e| e.to_string())?;
    let second = BackupLocation::Directory(folder.clone());
    let admin = Admin::with(&[("a", "tp_bk_a", TenantStatus::Suspended)]);
    let request = RestoreRequest::new("a", &file)
        .confirmed("a")
        .forced(true)
        .backup(None);
    let on_second = async {
        asleep(w).await?;
        let settings = BackupSettings::new("unused");
        let errors = w
            .run("a", w.database("a"), settings, async |backups| {
                let backups = TenantBackups {
                    location: &second,
                    ..backups
                };
                let restored = backups.restore(&admin, &request).await.map(drop);
                let saved = backups.backup("a", 700).await.map(drop);
                [restored, saved]
            })
            .await;
        Ok::<_, String>(errors)
    };
    let (first, others) = task::join!(w.restore("a", &file, true), on_second);
    for outcome in others? {
        let busy = matches!(&outcome, Err(BackupError::Busy(id)) if id == "a");
        assert!(busy, "{outcome:?}");
    }
    first.map_err(|e| format!("the first one: {e}"))?;
    assert_eq!(w.read("a").await?, OLD, "what the first one loaded");
    let _ = std::fs::remove_dir_all(&folder);
    Ok(())
}
