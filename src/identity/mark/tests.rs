use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db;

use super::*;

fn app() -> Application {
    Application::configure()
        .replace_env(laravel::config::Env::default())
        .create()
}

/// A database file of its own, removed at the end.
struct File(PathBuf);

impl File {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let name = format!("tp_mark_{}_{n}.sqlite", std::process::id());
        Self(std::env::temp_dir().join(name))
    }

    fn open(&self) -> Connection {
        let options = SqliteOptions::new()
            .filename(&self.0)
            .create_if_missing(true);
        db::manager()
            .connect(ConnectionConfig::sqlite(options))
            .expect("a connection")
    }

    fn raw(&self, sql: &str) {
        rusqlite::Connection::open(&self.0)
            .and_then(|c| c.execute_batch(sql))
            .expect("raw SQL");
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn id(text: &str) -> TenantId {
    TenantId::new(text).expect("an id")
}

#[laravel::test(app = app)]
async fn a_database_is_marked_once_and_only_for_one_tenant() {
    let file = File::new();
    let conn = file.open();
    let (a, b) = (id("a"), id("b"));
    assert_eq!(read_mark(&conn, &a).await, Ok(MarkState::Missing));
    assert_eq!(check_mark(&conn, &a).await, Err(IdentityError::Missing));
    write_mark(&conn, &a).await.expect("the first mark");
    write_mark(&conn, &a).await.expect("safe to repeat");
    check_mark(&conn, &a).await.expect("its own");
    assert_eq!(
        read_mark(&conn, &b).await,
        Ok(MarkState::Other(Some(a.clone())))
    );
    assert_eq!(check_mark(&conn, &b).await, Err(IdentityError::OtherTenant));
    assert_eq!(write_mark(&conn, &b).await, Err(IdentityError::OtherTenant));
    check_mark(&conn, &a).await.expect("still a's");
    conn.close().await;
}

/// Every state of the database against every action: a mark that is there never changes, a restore
/// that did not finish neither, and only `Read` leaves a database without one.
#[laravel::test(app = app)]
async fn each_action_over_every_state() {
    let table = "CREATE TABLE tenancy_identity (id BIGINT PRIMARY KEY, tenant_id VARCHAR(64));";
    let row =
        |n: i32, owner: &str| format!("INSERT INTO tenancy_identity VALUES ({n}, '{owner}');");
    let other = || MarkState::Other(Some(id("b")));
    let states: [(String, MarkState); 9] = [
        (String::new(), MarkState::Missing),
        (table.to_owned(), MarkState::Missing),
        (format!("{table}{}", row(3, "a")), MarkState::Missing),
        (format!("{table}{}", row(2, "a")), MarkState::Unfinished),
        (format!("{table}{}", row(2, "b")), other()),
        (format!("{table}{}", row(1, "a")), MarkState::Own),
        (format!("{table}{}", row(1, "b")), other()),
        (format!("{table}{}", row(1, "A")), MarkState::Other(None)),
        (
            format!("{table}{}", row(1, "a ''; DROP TABLE x")),
            MarkState::Other(None),
        ),
    ];
    for (sql, found) in states {
        for action in [MarkAction::Read, MarkAction::Write] {
            let file = File::new();
            file.raw(&format!("CREATE TABLE t (x); {sql}"));
            let conn = file.open();
            let expected = match (action, &found) {
                (MarkAction::Write, MarkState::Missing) => MarkState::Own,
                _ => found.clone(),
            };
            let after = act(&conn, &id("a"), action).await;
            assert_eq!(after, Ok(expected.clone()), "{action:?} on {sql}");
            assert_eq!(read_mark(&conn, &id("a")).await, Ok(expected));
            conn.close().await;
        }
    }
}

/// A table that is there but cannot be read as a mark, and a file that is no database, are not
/// "no mark": nothing is written over them.
#[laravel::test(app = app)]
async fn an_unreadable_mark_is_an_error_and_never_missing() {
    let file = File::new();
    file.raw("CREATE TABLE tenancy_identity (something TEXT)");
    let conn = file.open();
    let failed = Err(IdentityError::Unavailable);
    assert_eq!(read_mark(&conn, &id("a")).await, failed);
    assert_eq!(
        write_mark(&conn, &id("a")).await,
        Err(IdentityError::Unavailable)
    );
    conn.close().await;

    let file = File::new();
    std::fs::write(&file.0, vec![b'x'; 4096]).expect("not a database");
    let conn = file.open();
    assert_eq!(read_mark(&conn, &id("a")).await, failed);
    conn.close().await;
}

/// Two creates or `tenant:mark` runs at the same moment: one owner, and both know who.
#[laravel::test(app = app)]
async fn two_writers_at_once_agree_on_one_owner() {
    for _ in 0..20 {
        let file = File::new();
        let (one, two) = (file.open(), file.open());
        let (a, b) = (id("a"), id("b"));
        let (first, second) =
            futures_util::future::join(write_mark(&one, &a), write_mark(&two, &b)).await;
        assert!(!(first.is_ok() && second.is_ok()), "two owners");
        let own = |state| state == Ok(MarkState::Own);
        let (is_a, is_b) = (
            own(read_mark(&one, &a).await),
            own(read_mark(&one, &b).await),
        );
        assert_eq!((first.is_ok(), second.is_ok()), (is_a, is_b));
        one.close().await;
        two.close().await;
    }
}
