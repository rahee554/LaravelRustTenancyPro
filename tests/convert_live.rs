//! `tenant:convert`, `tenant:copy` and `tenant:discard-old` on live servers (ADR-0012): every pair of
//! MySQL, MariaDB, PostgreSQL and SQLite, a process that dies at every step, web requests that write
//! during a move, the way back, and the removal of the old database.
//!
//! Needs throw-away servers, given as `TENANCY_PRO_TEST_MYSQL_URL` (MySQL 8),
//! `TENANCY_PRO_TEST_MARIADB_URL` and `TENANCY_PG_URL`, each `scheme://user:password@host:port/x`,
//! never on a default port:
//!
//! `cargo test --all-features --test convert_live -- --ignored --test-threads=1`
//!
//! It makes and drops only databases and logins whose names start with `tp_mv_`.

#![cfg(all(feature = "mysql", feature = "postgres", feature = "sqlite"))]

#[path = "convert_live/app.rs"]
mod app;
#[path = "convert_live/data.rs"]
mod data;

use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use app::{databases, live_app, main_engine, prepare, reset, run, with_mysql};
use data::{BIG, fill, id, inside, next_ids_go_on, read};
use laravel::db;
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests};
use laravel_rust_tenancy_pro::Domain;
use laravel_rust_tenancy_pro::identity;
use laravel_rust_tenancy_pro::moves::{
    self, Control, MoveError, MoveOptions, MoveProgress, MoveState, TransferProgress,
};
use laravel_rust_tenancy_pro::pool::ConnectionEngine;

/// Every engine there is a server for.
fn engines() -> Vec<ConnectionEngine> {
    let all = [
        ConnectionEngine::MySql,
        ConnectionEngine::MariaDb,
        ConnectionEngine::Postgres,
        ConnectionEngine::Sqlite,
    ];
    let there = |engine: &ConnectionEngine| *engine != ConnectionEngine::MySql || with_mysql();
    all.into_iter().filter(there).collect()
}

fn quick() -> MoveOptions {
    MoveOptions {
        drain: Duration::from_secs(1),
        dead_after: Some(0),
        ..MoveOptions::default()
    }
}

async fn activate(tenant: &str) {
    let central = db::connection("central").unwrap();
    run(
        &central,
        format!("UPDATE tenants SET status = 'active' WHERE id = '{tenant}'"),
    )
    .await;
}

/// An empty tenant on MySQL, made by `tenant:create`; every other one is a copy of it.
async fn base(app: &laravel::Application) {
    app.command("tenant:create base --domain=base.test --database=tp_mv_base")
        .await
        .assert_successful();
    app.scope(async || activate("base").await).await;
}

/// A new tenant on `engine`, empty.
async fn empty(tenant: &str, engine: ConnectionEngine) {
    let domain = Domain::parse(&format!("{tenant}.test")).unwrap();
    let made = moves::copy(
        &id("base"),
        &id(tenant),
        &domain,
        Some(engine),
        &quick(),
        &Control::default(),
    )
    .await
    .unwrap_or_else(|error| panic!("{tenant} on {engine}: {error}"));
    assert_eq!(made.state, MoveState::Done);
    assert_eq!(made.new.0, engine.as_str());
    activate(tenant).await;
}

/// What the tenant's record names.
async fn record(tenant: &str) -> (String, String) {
    let central = db::connection("central").unwrap();
    let rows: Vec<(Option<String>, String)> = db::query!(
        central,
        "SELECT db_engine, `database` FROM tenants WHERE id = {tenant}"
    )
    .select_as()
    .await
    .unwrap();
    let (engine, name) = rows.into_iter().next().unwrap();
    (engine.unwrap_or_else(|| main_engine().to_string()), name)
}

async fn in_maintenance(tenant: &str) -> bool {
    let central = db::connection("central").unwrap();
    let scope = format!("tenant:{tenant}");
    let rows: Vec<(String,)> = db::query!(
        central,
        "SELECT scope FROM tenancy_maintenance WHERE scope = {scope}"
    )
    .select_as()
    .await
    .unwrap();
    !rows.is_empty()
}

#[test]
#[ignore = "needs live MySQL, MariaDB and PostgreSQL servers"]
fn every_pair_of_engines_there_and_back() {
    laravel_run(async {
        let app = live_app();
        app.scope(async || prepare().await).await;
        base(&app).await;
        for from in engines() {
            for to in engines().into_iter().filter(|to| *to != from) {
                let tenant = format!("p-{from}-{to}");
                app.scope(async || pair(&tenant, from, to).await).await;
                println!("{from} -> {to}: ok");
            }
        }
        app.scope(async || reset().await).await;
    });
}

async fn pair(tenant: &str, from: ConnectionEngine, to: ConnectionEngine) {
    empty(tenant, from).await;
    fill(tenant, BIG).await;
    let (before, old) = (read(tenant).await, record(tenant).await);
    assert!(
        before.contains(&format!("big {BIG} rows, 0 wrong")),
        "the reader works"
    );
    let plan = moves::check_convert(&id(tenant), to, &quick(), &Control::default()).await;
    let plan = plan.unwrap_or_else(|error| panic!("{tenant}: {error}"));
    assert!(
        plan.tables.contains(&("big".to_owned(), 100_000)),
        "{:?}",
        plan.tables
    );
    assert_eq!(record(tenant).await, old, "a dry run changes nothing");

    let done = moves::convert(&id(tenant), to, &quick(), &Control::default()).await;
    let done = done.unwrap_or_else(|error| panic!("{tenant}: {error}"));
    assert_eq!(done.state, MoveState::Done);
    let new = record(tenant).await;
    assert_eq!(new.0, to.as_str());
    let there = databases().await;
    for (engine, name) in [&old, &new] {
        assert!(
            there.contains(&format!("{engine}:{name}")),
            "{engine} {name}: {there:?}"
        );
    }
    assert!(!in_maintenance(tenant).await);
    let after = read(tenant).await;
    for (was, is) in before.iter().zip(&after) {
        assert_eq!(was, is, "{tenant}");
    }
    assert_eq!(before.len(), after.len());
    next_ids_go_on(tenant).await;
    inside(tenant, async |conn| {
        let marked = identity::check_mark(&conn, &id(tenant)).await;
        marked.unwrap_or_else(|error| panic!("{tenant}: {error}"));
    })
    .await;

    // The way back, which says what it loses.
    inside(tenant, async |conn| {
        run(&conn, "INSERT INTO sessions VALUES ('s2', 'new')".into()).await;
    })
    .await;
    let loss = moves::check_back(&id(tenant), &quick()).await.unwrap();
    assert_eq!(loss.differences, [("sessions".to_owned(), 2, 1)]);
    let back = moves::back(&id(tenant), &quick(), &Control::default())
        .await
        .unwrap();
    assert_eq!(back.state, MoveState::Returned);
    assert_eq!(record(tenant).await, old);
    assert_eq!(read(tenant).await, before);
    // In PostgreSQL the rows of `fill`, which bring their ids, never moved the source's own sequence.
    if from != ConnectionEngine::Postgres {
        next_ids_go_on(tenant).await;
    }

    let gone = moves::discard_old(&id(tenant), &quick(), &Control::default()).await;
    assert_eq!(
        gone.unwrap_or_else(|e| panic!("{tenant}: {e}")).state,
        MoveState::Discarded
    );
    let there = databases().await;
    assert!(there.contains(&format!("{}:{}", old.0, old.1)));
    assert!(!there.contains(&format!("{}:{}", new.0, new.1)));
}

/// `#[test]` functions that build their own application run on the framework's runtime.
fn laravel_run(work: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(work);
}

/// Where the child process dies: at the start of a step, or in the middle of the long table.
const DEATHS: [&str; 16] = [
    "checking the tenant",
    "maintenance on",
    "waiting for running",
    "creating the new database",
    "creating the tables",
    "copying every row",
    "ROWS",
    "marking the new database",
    "making the tenant's login",
    "verifying the new database",
    "VERIFYING",
    "verifying it through",
    "verifying that the old",
    "switching the tenant's record",
    "opening the tenant",
    "maintenance off",
];

/// Runs only as the child of `a_process_that_dies_at_any_step_loses_nothing`.
#[test]
#[ignore = "started by another test"]
fn child_that_dies() {
    let Ok(order) = std::env::var("TP_MV_CHILD") else {
        return;
    };
    let mut order = order.splitn(3, '|');
    let (tenant, to, at) = (
        order.next().unwrap(),
        order.next().unwrap(),
        order.next().unwrap(),
    );
    let to: ConnectionEngine = to.parse().unwrap();
    laravel_run(async {
        let app = live_app();
        app.scope(async || {
            let tell = |progress: MoveProgress| {
                let now = match &progress {
                    MoveProgress::Step(step) => step.starts_with(at),
                    MoveProgress::Rows(TransferProgress::Copying { rows, .. }) => {
                        at == "ROWS" && *rows > 50_000
                    }
                    MoveProgress::Rows(TransferProgress::Verifying { rows, .. }) => {
                        at == "VERIFYING" && *rows > 50_000
                    }
                    _ => false,
                };
                if now {
                    std::process::abort();
                }
            };
            let control = Control {
                tell: &tell,
                ..Control::default()
            };
            let done = moves::convert(&id(tenant), to, &quick(), &control).await;
            panic!("the child did not die at {at:?}: {done:?}");
        })
        .await;
    });
}

#[test]
#[ignore = "needs live MySQL, MariaDB and PostgreSQL servers"]
fn a_process_that_dies_at_any_step_loses_nothing() {
    laravel_run(async {
        let app = live_app();
        app.scope(async || prepare().await).await;
        base(&app).await;
        for (from, to) in [
            (ConnectionEngine::Sqlite, main_engine()),
            (main_engine(), ConnectionEngine::Postgres),
            (ConnectionEngine::Postgres, ConnectionEngine::Sqlite),
        ] {
            let tenant = format!("d-{from}-{to}");
            app.scope(async || dies(&tenant, from, to).await).await;
        }
        app.scope(async || reset().await).await;
    });
}

async fn dies(tenant: &str, from: ConnectionEngine, to: ConnectionEngine) {
    empty(tenant, from).await;
    fill(tenant, BIG).await;
    let (before, old, there) = (read(tenant).await, record(tenant).await, databases().await);
    for (number, at) in DEATHS.into_iter().enumerate() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "child_that_dies",
                "--test-threads=1",
            ])
            .env("TP_MV_CHILD", format!("{tenant}|{to}|{at}"))
            .env("TP_MV_FILES", app::files())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&status.stdout).into_owned()
            + &String::from_utf8_lossy(&status.stderr);
        assert!(!status.status.success());
        assert!(!said.contains("did not die"), "{at}: {said}");
        assert!(!said.contains("panicked"), "{at}: {said}");

        let switched = matches!(at, "opening the tenant" | "maintenance off");
        let now = record(tenant).await;
        assert_eq!(now != old, switched, "{at}: {now:?}");
        assert!(
            databases().await.contains(&format!("{}:{}", old.0, old.1)),
            "{at}"
        );
        let state = moves::status(&id(tenant)).await.unwrap().map(|m| m.state);
        println!("{tenant}: died at {at:?}, state {state:?}");

        // Another run may not take it over while the first could still be alive.
        let nothing_began = at == "checking the tenant";
        if !nothing_began {
            let careful = MoveOptions {
                dead_after: None,
                ..quick()
            };
            let refused = moves::convert(&id(tenant), to, &careful, &Control::default()).await;
            assert!(
                matches!(refused, Err(MoveError::Refused(_))),
                "{at}: {refused:?}"
            );
        }
        if nothing_began || switched || number % 2 == 0 {
            let done = moves::convert(&id(tenant), to, &quick(), &Control::default()).await;
            let done = done.unwrap_or_else(|error| panic!("{at}: {error}"));
            assert_eq!(done.state, MoveState::Done, "{at}");
            assert_ne!(record(tenant).await, old);
            assert_eq!(read(tenant).await, before, "{at}");
            assert!(!in_maintenance(tenant).await, "{at}");
            moves::back(&id(tenant), &quick(), &Control::default())
                .await
                .unwrap();
            discard(tenant).await;
        } else {
            let undone = moves::abort(&id(tenant), &quick(), &Control::default()).await;
            assert_eq!(undone.unwrap().state, MoveState::Aborted, "{at}");
        }
        assert!(!in_maintenance(tenant).await, "{at}");
        assert_eq!(record(tenant).await, old, "{at}");
        assert_eq!(databases().await, there, "{at}: something was left");
    }
    assert_eq!(read(tenant).await, before);
}

/// `tenant:discard-old`, run again while this process still has idle connections to the file.
async fn discard(tenant: &str) {
    for _ in 0..30 {
        match moves::discard_old(&id(tenant), &quick(), &Control::default()).await {
            Err(error) if error.to_string().contains("still open") => {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            done => {
                assert_eq!(done.unwrap().state, MoveState::Discarded);
                return;
            }
        }
    }
    panic!("{tenant}: the file stays open");
}

/// A web server with cached records keeps writing. Each write that was answered with 200 is in the
/// new database.
#[test]
#[ignore = "needs live MySQL, MariaDB and PostgreSQL servers"]
fn no_write_a_visitor_was_told_about_is_lost() {
    laravel_run(async {
        let app = live_app();
        app.scope(async || prepare().await).await;
        base(&app).await;
        for (from, to) in [
            (ConnectionEngine::Sqlite, main_engine()),
            (ConnectionEngine::MariaDb, ConnectionEngine::Postgres),
        ] {
            let tenant = format!("w-{from}-{to}");
            app.scope(async || {
                empty(&tenant, from).await;
                fill(&tenant, 5000).await;
            })
            .await;
            let url = format!("http://{tenant}.test/add");
            let answers = Mutex::new(std::collections::BTreeMap::<u16, usize>::new());
            let over = std::sync::atomic::AtomicBool::new(false);
            let visitors = async {
                let mut after = 0;
                while after < 20 {
                    if over.load(std::sync::atomic::Ordering::SeqCst) {
                        after += 1;
                    }
                    let status = app.get(&url).await.status();
                    *answers.lock().unwrap().entry(status.into()).or_default() += 1;
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
            };
            let options = MoveOptions {
                drain: Duration::from_secs(2),
                ..quick()
            };
            let work = async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let done = app
                    .scope(async || {
                        moves::convert(&id(&tenant), to, &options, &Control::default()).await
                    })
                    .await;
                tokio::time::sleep(Duration::from_secs(1)).await;
                over.store(true, std::sync::atomic::Ordering::SeqCst);
                done.unwrap_or_else(|error| panic!("{tenant}: {error}"))
            };
            let (_, _) = futures_util::future::join(visitors, work).await;
            let answers = answers.into_inner().unwrap();
            println!("{tenant}: {answers:?}");
            assert!(
                answers
                    .keys()
                    .all(|status| [200, 302, 303, 503].contains(status)),
                "{answers:?}"
            );
            assert!(answers.len() > 1, "the maintenance was seen: {answers:?}");
            let written = app
                .scope(async || {
                    inside(&tenant, async |conn| {
                        assert_eq!(
                            conn.driver() == laravel::db::Driver::Postgres,
                            to == ConnectionEngine::Postgres
                        );
                        db::query!(conn, "SELECT COUNT(*) FROM big WHERE value = 'web'")
                            .scalar::<i64>()
                            .await
                            .unwrap()
                    })
                    .await
                })
                .await;
            assert_eq!(written, i64::try_from(answers[&200]).ok(), "{answers:?}");
        }
        app.scope(async || reset().await).await;
    });
}

/// The commands, what they refuse, and what `tenant:discard-old` finds out.
#[test]
#[ignore = "needs live MySQL, MariaDB and PostgreSQL servers"]
fn the_commands_refuse_before_anything_is_made() {
    laravel_run(async {
        let app = live_app();
        app.scope(async || prepare().await).await;
        base(&app).await;
        let there = app
            .scope(async || {
                empty("c", ConnectionEngine::Sqlite).await;
                fill("c", 2000).await;
                databases().await
            })
            .await;
        let nothing_new = async |why: &str| {
            app.scope(async || {
                assert_eq!(databases().await, there, "{why}");
                assert!(!in_maintenance("c").await, "{why}");
            })
            .await;
        };
        let sql = async |sql: &'static str| {
            app.scope(async || inside("c", async |conn| run(&conn, sql.into()).await).await)
                .await;
        };

        // Text SQLite let into an integer column, a trigger, a table no migration makes, and a
        // row without its parent.
        for (bad, why, good) in [
            (
                "UPDATE pairs SET amount = 'many' WHERE code = 'b'",
                "pairs",
                "UPDATE pairs SET amount = -5 WHERE code = 'b'",
            ),
            (
                "CREATE TRIGGER surprise AFTER INSERT ON big BEGIN SELECT 1; END",
                "trigger",
                "DROP TRIGGER surprise",
            ),
        ] {
            sql(bad).await;
            let to = main_engine();
            for command in [
                format!("tenant:convert c --to={to} --dry-run"),
                format!("tenant:convert c --to={to} --confirm=c"),
            ] {
                app.command(&command)
                    .await
                    .assert_failed()
                    .assert_error_output_contains(why);
                nothing_new(why).await;
            }
            sql(good).await;
        }
        app.command("tenant:convert c --to=sqlite --confirm=c")
            .await
            .assert_failed();
        app.command("tenant:convert nobody --to=pgsql --confirm=nobody")
            .await
            .assert_failed();
        app.command("tenant:convert c --abort")
            .await
            .assert_failed();
        app.command("tenant:convert c --back").await.assert_failed();
        app.command("tenant:discard-old c --confirm=c")
            .await
            .assert_failed();
        nothing_new("refused commands").await;

        // A copy leaves the sessions, is inactive, and does not disturb its original.
        let logo = |tenant: &str| app::files().join(tenant).join("files/img/logo.svg");
        std::fs::create_dir_all(logo("c").parent().unwrap()).unwrap();
        std::fs::write(logo("c"), "<svg/>").unwrap();
        let copied = app
            .command("tenant:copy c c2 --domain=c2.test --to=pgsql --with-files")
            .await;
        copied
            .assert_successful()
            .assert_output_contains("sessions")
            .assert_output_contains("1 stored files, 6 bytes");
        assert_eq!(std::fs::read(logo("c2")).unwrap(), b"<svg/>");
        assert!(logo("c").is_file());
        let copied = app.command("tenant:copy c c2 --domain=c3.test").await;
        copied
            .assert_failed()
            .assert_error_output_contains("exists");
        app.scope(async || {
            activate("c2").await;
            let (original, copy) = (read("c").await, read("c2").await);
            let last = original.len() - 1;
            assert_eq!(original[..last], copy[..last]);
            assert_eq!(
                (original[last].as_str(), copy[last].as_str()),
                ("sessions 1", "sessions 0")
            );
        })
        .await;

        // A tenant that came to SQLite from a server is migrated and dropped like any other.
        for command in [
            "tenant:convert c2 --to=sqlite --drain=1 --confirm=c2",
            "tenant:migrate c2",
            "tenant:discard-old c2 --confirm=c2",
            "tenant:suspend c2",
            "tenant:drop c2 --confirm=c2 --now --no-backup",
        ] {
            app.command(command).await.assert_successful();
        }

        let moved = app
            .command("tenant:convert c --to=mariadb --drain=1 --confirm=c")
            .await;
        moved
            .assert_successful()
            .assert_output_contains("The old one is kept");
        app.command("tenant:convert c --status")
            .await
            .assert_successful()
            .assert_output_contains("done");
        // The tenant cannot be dropped or moved on while the old database has no other owner.
        app.command("tenant:suspend c").await.assert_successful();
        app.command("tenant:drop c --confirm=c --now --no-backup")
            .await
            .assert_failed()
            .assert_error_output_contains("discard-old");
        app.command("tenant:convert c --to=pgsql --drain=1 --confirm=c")
            .await
            .assert_failed();
        app.command("tenant:convert c --back")
            .await
            .assert_failed()
            .assert_error_output_contains("nothing was changed");

        // Something still writes to the old file.
        app.scope(async || {
            let old = moves::status(&id("c")).await.unwrap().unwrap().old.1;
            let file = std::fs::canonicalize(app::files()).unwrap();
            let file = find(&file, &format!("{old}.sqlite")).expect("the old file");
            let conn = rusqlite::Connection::open(file).unwrap();
            conn.execute("INSERT INTO sessions VALUES ('late', 'x')", [])
                .unwrap();
        })
        .await;
        app.command("tenant:discard-old c --confirm=c")
            .await
            .assert_failed()
            .assert_error_output_contains("--changed");
        // Windows removes no file that is open: this process still has idle connections to it.
        tokio::time::sleep(Duration::from_secs(12)).await;
        let gone = app
            .command("tenant:discard-old c --confirm=c --changed")
            .await;
        gone.assert_successful()
            .assert_output_contains("Backup written");
        app.scope(async || {
            let central = db::connection("central").unwrap();
            let left = db::query!(
                central,
                "SELECT COUNT(*) FROM tenant_moves WHERE tenant_id = 'c' AND old_password IS NOT NULL"
            )
            .scalar::<i64>()
            .await
            .unwrap();
            assert_eq!(left, Some(0), "a password of a removed database");
        })
        .await;
        app.command("tenant:drop c --confirm=c --now --no-backup")
            .await
            .assert_successful();
        app.scope(async || reset().await).await;
    });
}

fn find(folder: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    std::fs::read_dir(folder).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        if path.is_dir() {
            find(&path, name)
        } else {
            (entry.file_name() == name).then_some(path)
        }
    })
}
