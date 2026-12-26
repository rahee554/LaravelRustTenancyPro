//! A new database that is not what was copied, on real SQLite files: `verify` must see each
//! difference, and `unchanged` each write to the source.

use std::path::{Path, PathBuf};

use laravel::config::database::{ConnectionConfig, SqliteOptions};

use super::super::error::TransferResult;
use super::super::run::{Choices, Copied, Watch, copy, look};
use super::super::session::{Hold, Session};
use super::super::verify::{unchanged, verify};
use super::super::{Route, TransferError};
use super::support::LITE;
use crate::ops::backup::StopFlag;

const TABLES: &str = "CREATE TABLE people (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT, \
     money NUMERIC);
     CREATE TABLE pets (id INTEGER PRIMARY KEY, owner INTEGER NOT NULL REFERENCES people (id), \
     name TEXT);
     CREATE TABLE migrations (id INTEGER PRIMARY KEY, migration TEXT, batch INTEGER);";
const ROWS: &str =
    "INSERT INTO people VALUES (1, 'Ada', 10.5), (2, NULL, 0), (9, '', -3), (49, 'gone', 0);
     DELETE FROM people WHERE id = 49;
     INSERT INTO pets VALUES (1, 1, 'Rex'), (2, 9, 'Tom');
     INSERT INTO migrations VALUES (1, 'only_here', 1);
     CREATE TABLE tenancy_identity (id BIGINT PRIMARY KEY, tenant_id VARCHAR(64));
     INSERT INTO tenancy_identity VALUES (1, 'acme');";

struct Files(PathBuf);

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(file: &Path, sql: &str) {
    rusqlite::Connection::open(file)
        .and_then(|conn| conn.execute_batch(sql))
        .expect("SQL");
}

fn config(file: &Path) -> ConnectionConfig {
    ConnectionConfig::sqlite(SqliteOptions::new().filename(file))
}

const ROUTE: Route = Route {
    from: LITE,
    to: LITE,
};

async fn snapshot(file: &Path) -> Session {
    Session::source(LITE, config(file), Hold::Snapshot, &[])
        .await
        .expect("the file opens")
}

async fn copied(old: &Path, new: &Path, watch: Watch<'_>) -> Copied {
    let choices = Choices::default();
    let mut source = snapshot(old).await;
    let found = look(&mut source, ROUTE, &choices, watch)
        .await
        .expect("nothing to refuse");
    assert_eq!(found.tables, ["people", "pets"], "the package's own tables");
    let done = copy(&mut source, &config(new), ROUTE, &choices, &found, watch)
        .await
        .expect("copied");
    source.close().await;
    done
}

fn refusal(done: TransferResult) -> String {
    match done {
        Err(TransferError::Refused(text)) => text,
        other => panic!("not refused: {other:?}"),
    }
}

#[laravel::test]
async fn every_difference_between_the_two_databases_is_seen() {
    let app = laravel::Application::configure().create();
    app.scope(async || differences().await).await;
}

async fn differences() {
    let files = Files(std::env::temp_dir().join(format!("tp_tampered_{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&files.0);
    std::fs::create_dir_all(&files.0).expect("a scratch folder");
    let (stop, tell) = (StopFlag::default(), |_| {});
    let watch = Watch {
        stop: &stop,
        tell: &tell,
    };
    let old = files.0.join("old.sqlite");
    run(&old, TABLES);
    run(&old, ROWS);

    let changes = [
        ("", ""),
        // A row less, one more, and one for another: the counts of the last are right.
        ("DELETE FROM pets WHERE id = 2", "has 1 rows in the new"),
        (
            "INSERT INTO people VALUES (3, 'Eve', 1)",
            "has 4 rows in the new",
        ),
        (
            "DELETE FROM people WHERE id = 2; INSERT INTO people VALUES (3, NULL, 0)",
            "the content of table \"people\"",
        ),
        // One value, one letter's case, NULL for empty, and two rows that swap a value.
        (
            "UPDATE people SET money = 10.25 WHERE id = 1",
            "the content of table \"people\"",
        ),
        (
            "UPDATE pets SET name = 'rex' WHERE id = 1",
            "the content of table \"pets\"",
        ),
        (
            "UPDATE people SET name = NULL WHERE id = 9",
            "the content of table \"people\"",
        ),
        (
            "UPDATE pets SET name = CASE id WHEN 1 THEN 'Tom' ELSE 'Rex' END",
            "the content of table \"pets\"",
        ),
        // The next new row would get an id that was used before.
        ("UPDATE sqlite_sequence SET seq = 9", "next id"),
    ];
    for (number, (change, expected)) in changes.into_iter().enumerate() {
        let new = files.0.join(format!("new{number}.sqlite"));
        run(&new, TABLES);
        let copy = copied(&old, &new, watch).await;
        run(&new, change);
        let mut source = snapshot(&old).await;
        let done = verify(&mut source, &config(&new), &copy, &[], watch).await;
        source.close().await;
        if change.is_empty() {
            done.expect("an untouched copy is accepted");
        } else {
            let text = refusal(done);
            assert!(text.contains(expected), "{change}: {text}");
        }
    }

    // The source, written to after the copy.
    let new = files.0.join("last.sqlite");
    run(&new, TABLES);
    let copy = copied(&old, &new, watch).await;
    let choices = Choices::default();
    let mut source = snapshot(&old).await;
    let same = unchanged(&mut source, &copy, &choices, watch).await;
    source.close().await;
    same.expect("nothing was written");
    run(&old, "UPDATE people SET name = 'ada' WHERE id = 1");
    let mut source = snapshot(&old).await;
    let changed = unchanged(&mut source, &copy, &choices, watch).await;
    source.close().await;
    let text = refusal(changed.map(|_| ()));
    assert!(text.contains("changed while it was copied"), "{text}");
}
