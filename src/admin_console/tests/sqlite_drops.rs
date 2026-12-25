//! A drop of a SQLite tenant that is cut off anywhere, or whose commit fails, ends with the
//! tenant's data in its place or with nothing of the tenant left. Never in between.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use laravel::db::{Values, col};

use super::sqlite_tenants::{application, place, port, wanted};
use super::{Scratch, central};
use crate::backend::TenancyBackend;
use crate::ops::admin::{DueDrop, NewTenant, TenantAdmin};
use crate::sqlite::SqliteDirectory;
use crate::sqlite::admin::SqliteTenantAdmin;
use crate::sqlite::dropping::{moves, recover};

/// The database and what SQLite keeps beside it.
const PARTS: [(&str, &[u8]); 4] = [
    ("", b"data"),
    ("-wal", b"newer data"),
    ("-shm", b"index"),
    ("-journal", b"journal"),
];

fn beside(file: &Path, suffix: &str) -> PathBuf {
    let mut path = file.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

/// Every name in the folder of `file`.
fn folder(file: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(file.parent().expect("a folder")).expect("reads");
    let mut names: Vec<String> = entries
        .map(|entry| entry.expect("an entry").file_name())
        .map(|name| name.into_string().expect("a name"))
        .collect();
    names.sort();
    names
}

fn assert_data(file: &Path, when: &str) {
    for (suffix, bytes) in PARTS {
        let found = std::fs::read(beside(file, suffix));
        assert_eq!(found.ok().as_deref(), Some(bytes), "{when}{suffix}");
    }
    assert_eq!(folder(file).len(), PARTS.len(), "{when}");
}

/// A finished tenant that is not active, with something in each of its files.
async fn tenant(admin: &dyn TenantAdmin, new: &NewTenant, file: &Path) {
    admin.reserve(new).await.expect("reserves");
    admin.create_database(new).await.expect("creates");
    admin.finish_create(&new.id).await.expect("finishes");
    for (suffix, bytes) in PARTS {
        std::fs::write(beside(file, suffix), bytes).expect("writes");
    }
}

/// What a run did before it was cut off: the first `out` files moved aside, and then, by a run
/// that put them back, the first `back` of its own steps.
fn cut_off(file: &Path, out: usize, back: usize) {
    let moves = moves(file);
    for (from, to) in &moves[..out] {
        let _ = std::fs::rename(from, to);
    }
    for (to, from) in moves.iter().rev().take(back) {
        let _ = std::fs::rename(from, to);
    }
}

#[laravel::test]
async fn cut_off_before_the_commit_the_data_comes_back_or_the_drop_is_finished() {
    let (_scratch, world, app) = application().await;
    let new = wanted("acme");
    let file = place(&world, &new);
    let directory = SqliteDirectory::new(&world.base).expect("a directory");
    app.scope(async || {
        let port = port().await;
        let admin = port.admin();
        let steps = moves(&file).len();
        for out in 0..=steps {
            for back in 0..=steps {
                let when = format!("out {out}, back {back}");
                tenant(admin, &new, &file).await;
                cut_off(&file, out, back);
                let done = recover(&directory, &new.id, &new.database).await;
                assert_eq!(done, Ok(()), "{when}");
                assert_data(&file, &when);

                cut_off(&file, out, back);
                let done = admin.drop_tenant(&new.id, &new.database).await;
                assert_eq!(done, Ok(true), "{when}");
                assert_eq!(folder(&file), [""; 0], "{when}");
                assert_eq!(admin.find(&new.id).await, Ok(None), "{when}");
            }
        }
    })
    .await;
}

#[laravel::test]
async fn cut_off_after_the_commit_nothing_comes_back_not_even_for_a_new_tenant() {
    let (_scratch, world, app) = application().await;
    let new = wanted("acme");
    let file = place(&world, &new);
    let directory = SqliteDirectory::new(&world.base).expect("a directory");
    app.scope(async || {
        let port = port().await;
        let admin = port.admin();
        let steps = moves(&file);
        for removed in 0..=steps.len() {
            for (suffix, bytes) in PARTS {
                std::fs::write(beside(&file, suffix), bytes).expect("writes");
            }
            cut_off(&file, steps.len(), 0);
            for (_, aside) in &steps[..removed] {
                let _ = std::fs::remove_file(aside);
            }
            let done = recover(&directory, &new.id, &new.database).await;
            assert_eq!(done, Ok(()), "{removed}");
            assert!(!file.exists(), "{removed}");

            admin.reserve(&new).await.expect("reserves");
            assert_eq!(folder(&file), [""; 0], "{removed}");
            admin.create_database(&new).await.expect("creates");
            let done = recover(&directory, &new.id, &new.database).await;
            assert_eq!(done, Ok(()), "{removed}");
            assert_eq!(std::fs::read(&file).expect("reads"), b"", "{removed}");
            let owned = admin.owns_database(&new.id, &new.database).await;
            assert_eq!(owned, Ok(true), "{removed}");
            let dropped = admin.drop_tenant(&new.id, &new.database).await;
            assert_eq!(dropped, Ok(true), "{removed}");
        }
    })
    .await;
}

/// A constraint that is checked at the commit makes only that fail.
#[laravel::test]
async fn a_commit_that_fails_leaves_the_tenant_with_its_data() {
    let (_scratch, world, app) = application().await;
    let new = wanted("acme");
    let file = place(&world, &new);
    app.scope(async || {
        let port = port().await;
        let admin = port.admin();
        tenant(admin, &new, &file).await;
        let conn = central();
        conn.query(
            "CREATE TABLE holds (tenant_id TEXT NOT NULL \
             REFERENCES tenants (id) DEFERRABLE INITIALLY DEFERRED)",
        )
        .unprepared()
        .await
        .expect("creates");
        let hold = Values::new().set("tenant_id", "acme");
        conn.table("holds").insert(hold).await.expect("inserts");

        let failed = admin.drop_tenant(&new.id, &new.database).await;
        let words = failed.expect_err("the commit fails").to_string();
        assert!(words.contains("dropping the tenant"), "{words}");
        assert_data(&file, "after the failed commit");
        let kept = admin.find(&new.id).await.expect("reads").expect("the row");
        assert_eq!(kept.domains.len(), 1);

        conn.table("holds").delete().await.expect("deletes");
        let done = admin.drop_tenant(&new.id, &new.database).await;
        assert_eq!(done, Ok(true));
        assert_eq!(folder(&file), [""; 0]);
    })
    .await;
}

#[laravel::test]
async fn a_file_that_cannot_be_moved_keeps_the_tenant() {
    let (_scratch, world, app) = application().await;
    let new = wanted("acme");
    let file = place(&world, &new);
    app.scope(async || {
        let port = port().await;
        let admin = port.admin();
        tenant(admin, &new, &file).await;
        // The log of the database cannot take this name.
        let blocked = beside(&file, ".dropping-wal");
        std::fs::create_dir(&blocked).expect("a folder");
        std::fs::write(blocked.join("in the way"), b"").expect("writes");
        let failed = admin.drop_tenant(&new.id, &new.database).await;
        failed.expect_err("a file stays");
        std::fs::remove_dir_all(&blocked).expect("removes");
        assert_data(&file, "after the failed move");
        assert!(admin.find(&new.id).await.expect("reads").is_some());
    })
    .await;
}

/// A restore that was killed left the copy it was checking.
#[laravel::test]
async fn a_drop_removes_the_copy_of_a_killed_restore() {
    let (_scratch, world, app) = application().await;
    let new = wanted("acme");
    let file = place(&world, &new);
    app.scope(async || {
        let port = port().await;
        let admin = port.admin();
        tenant(admin, &new, &file).await;
        for (suffix, bytes) in PARTS {
            let copy = beside(&file, &format!(".restoring{suffix}"));
            std::fs::write(copy, bytes).expect("writes");
        }
        let done = admin.drop_tenant(&new.id, &new.database).await;
        assert_eq!(done, Ok(true));
        assert_eq!(folder(&file), [""; 0]);
    })
    .await;
}

/// Without folders of their own, only the name says whose a file is.
#[laravel::test]
async fn the_sweep_of_a_flat_folder_keeps_what_a_row_names() {
    let (scratch, _world, app) = application().await;
    let base = scratch.0.join("flat");
    std::fs::create_dir(&base).expect("a folder");
    let directory = SqliteDirectory::flat(&base).expect("a directory");
    for name in ["gone", "kept", "live"] {
        let file = base.join(format!("{name}.sqlite"));
        for suffix in ["", "-wal"] {
            let aside = beside(&file, &format!(".dropping{suffix}"));
            std::fs::write(aside, name).expect("writes");
        }
    }
    std::fs::write(base.join("live.sqlite"), "not aside").expect("writes");
    app.scope(async || {
        let row = Values::new().set("id", "acme").set("database", "kept");
        let table = central().table("tenants");
        table.insert(row).await.expect("inserts");
        for _ in 0..2 {
            let done = crate::sqlite::sweep::sweep_in(&directory).await;
            assert_eq!(done, Ok(()));
            let left = [
                "kept.sqlite.dropping",
                "kept.sqlite.dropping-wal",
                "live.sqlite",
            ];
            assert_eq!(folder(&base.join("kept.sqlite")), left);
            let rows = central().table("tenants").count().await;
            assert_eq!(rows.expect("counts"), 1);
        }
    })
    .await;
}

/// The create was cut off before it made the file; the one there is older.
#[laravel::test]
async fn an_unfinished_tenant_is_dropped_only_with_the_file_its_create_made() {
    let (_scratch, world, app) = application().await;
    let new = wanted("acme");
    let file = place(&world, &new);
    app.scope(async || {
        let port = port().await;
        let admin = port.admin();
        std::fs::write(&file, b"an earlier tenant").expect("writes");
        admin.reserve(&new).await.expect("reserves");
        let due = Values::new()
            .set("tenant_id", "acme")
            .set("purge_after", 1_i64);
        let table = central().table("tenant_deletions");
        table.insert(due).await.expect("stores");
        for refused in [
            admin.drop_tenant(&new.id, &new.database).await.map(drop),
            admin
                .drop_due_tenant(&new.id, &new.database, 2)
                .await
                .map(drop),
        ] {
            let words = refused.expect_err("not its file").to_string();
            assert!(words.contains("give the tenant up"), "{words}");
        }
        let kept = std::fs::read(&file).expect("reads");
        assert_eq!(kept, b"an earlier tenant");
        assert_eq!(admin.provisioning(&new.id).await, Ok(true));

        // With a file of its own it is dropped, also after a drop that was cut off.
        std::fs::remove_file(&file).expect("removes");
        admin.create_database(&new).await.expect("creates");
        cut_off(&file, moves(&file).len(), 0);
        let done = admin.drop_due_tenant(&new.id, &new.database, 2).await;
        assert_eq!(done, Ok(DueDrop::Dropped));
        assert_eq!(folder(&file), [""; 0]);
    })
    .await;
}

/// Tenants in one folder without folders of their own, and that folder is the central database's.
#[laravel::test]
async fn the_central_database_is_never_dropped() {
    let scratch: Scratch;
    let (own, _world, app) = application().await;
    scratch = own;
    let directory = SqliteDirectory::flat(&scratch.0).expect("a directory");
    app.scope(async || {
        let backend = laravel::resolve::<dyn TenancyBackend>().await;
        let backend = backend.expect("a backend");
        let admin = SqliteTenantAdmin::new(Arc::new(directory), backend);
        let row = Values::new()
            .set("id", "acme")
            .set("database", "central")
            .set("status", "inactive")
            .set("database_mode", "dedicated")
            .set("db_engine", "sqlite");
        let table = central().table("tenants");
        table.insert(row).await.expect("inserts");
        let new = NewTenant {
            database: crate::tenant::DatabaseName::new("central").expect("a name"),
            ..wanted("acme")
        };
        let refused = admin.drop_tenant(&new.id, &new.database).await;
        let words = refused.expect_err("it is the central one").to_string();
        assert!(words.contains("central database"), "{words}");
        let left = central().table("tenants").filter(col("id").eq("acme"));
        assert_eq!(left.count().await.expect("counts"), 1);
    })
    .await;
    assert!(scratch.0.join("central.sqlite").is_file());
}
