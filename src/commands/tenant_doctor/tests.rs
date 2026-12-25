use std::sync::Arc;

use laravel::container::Registrar;

use super::report::Level;
use super::*;
use crate::backend::{BackendError, BoxFuture, TenancyBackend};
use crate::fake_backend::FakeBackend;
use crate::middleware::test_support::{every_configuration, every_stored, tenant_on};
use crate::ops::admin::{TenantAdmin, TenantSummary};
use crate::ops::backup::TenantConnections;
use crate::pool::ConnectionEngine;
use crate::tenant::{DatabaseName, TenantDatabase, TenantId, TenantStatus};

/// Lists `a`, with the status and domain given. Without a domain the list cannot be read.
struct Admin(TenantStatus, &'static str);

impl TenantAdmin for Admin {
    fn central_database(&self) -> &str {
        "central_db"
    }
    fn list(&self) -> BoxFuture<'_, Result<Vec<TenantSummary>, BackendError>> {
        Box::pin(async move {
            if self.1.is_empty() {
                return Err(BackendError::new("injected: one record is invalid"));
            }
            Ok(vec![TenantSummary {
                id: TenantId::new("a").expect("valid id"),
                status: self.0,
                domains: vec![self.1.to_owned()],
                host: "db.internal".to_owned(),
                database: DatabaseName::new("tenant_a").expect("valid name"),
            }])
        })
    }
    fn find<'a>(
        &'a self,
        _id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<TenantSummary>, BackendError>> {
        Box::pin(async { Ok(None) })
    }
    fn drop_tenant<'a>(
        &'a self,
        _id: &'a TenantId,
        _database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
}

fn store(recorded: &[&str]) -> Arc<FakeBackend> {
    Arc::new(FakeBackend::default().tenant(
        "a",
        "a.example.com",
        &["create_sessions_table", "inv_1"],
        recorded,
    ))
}

/// The tenant findings of the whole tenant check, with `store` and optionally an admin.
async fn tenant_findings(
    store: Arc<FakeBackend>,
    admin: Option<Admin>,
    only: Option<&'static str>,
) -> Report {
    let admin = admin.map(Arc::new);
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            app.instance_as::<dyn TenancyBackend>(store.clone());
            if let Some(admin) = &admin {
                app.instance_as::<dyn TenantAdmin>(admin.clone());
            }
        })
        .create();
    app.scope(async || {
        let wiring = Wiring::resolve().await;
        let mut report = Report::default();
        tenants::check(&mut report, &wiring, only).await;
        report
    })
    .await
}

fn worst(report: &Report) -> Level {
    for level in [Level::Fail, Level::Warn] {
        if report.findings.iter().any(|f| f.level == level) {
            return level;
        }
    }
    Level::Ok
}

#[laravel::test]
async fn pending_migrations_break_an_active_tenant_only() {
    for (status, level) in [
        (TenantStatus::Active, Level::Fail),
        (TenantStatus::Inactive, Level::Warn),
        (TenantStatus::Suspended, Level::Warn),
        (TenantStatus::Blocked, Level::Warn),
    ] {
        let store = store(&["create_sessions_table"]);
        let admin = Admin(status, "a.example.com");
        let report = tenant_findings(store.clone(), Some(admin), Some("a")).await;
        assert_eq!(worst(&report), level, "{status:?}");
        assert_eq!(store.writes(), 0);
        assert_eq!(store.total_rows(), 1);
    }
}

#[laravel::test]
async fn a_wrong_domain_an_unknown_id_and_a_failing_backend_are_reported_safely() {
    let all = ["create_sessions_table", "inv_1"];
    let admin = Admin(TenantStatus::Active, "other.example.com");
    let report = tenant_findings(store(&all), Some(admin), Some("a")).await;
    assert!(report.failed());
    assert!(report.json().contains("does not resolve"));

    let report = tenant_findings(store(&all), None, Some("nobody")).await;
    assert!(report.failed());
    let report = tenant_findings(store(&all), None, None).await;
    assert_eq!(worst(&report), Level::Ok);

    let broken = Arc::new(
        FakeBackend::default()
            .tenant("a", "a.example.com", &["c"], &[])
            .fail_recorded(),
    );
    let report = tenant_findings(broken, None, None).await;
    assert!(report.failed());
    assert!(
        !report.json().contains("injected"),
        "driver text is withheld"
    );
}

/// The connections of tenants `a` and `b`: `a` names the engine given, `b`'s record is unreadable.
struct Connections(Option<ConnectionEngine>);

impl TenantConnections for Connections {
    fn connection<'a>(
        &'a self,
        id: &'a str,
    ) -> BoxFuture<'a, Result<Option<TenantDatabase>, BackendError>> {
        Box::pin(async move {
            match id {
                "a" => Ok(Some(tenant_on(id, self.0).database)),
                _ => Err(BackendError::new("injected: the engine is unknown")),
            }
        })
    }
}

/// Every configuration of engines with every engine a record can name: only a tenant that cannot be
/// served fails, and an unreadable record is a finding of its own tenant.
#[laravel::test]
async fn an_engine_that_is_not_configured_and_an_unreadable_record_fail_their_own_tenant() {
    for engines in every_configuration() {
        for stored in every_stored() {
            let kinds = engines.kinds();
            let engines = engines.clone();
            let app = laravel::Application::configure()
                .replace_env(laravel::config::Env::default())
                .with_services(move |app: &mut Registrar| {
                    let ran = ["create_sessions_table"];
                    let store = FakeBackend::default()
                        .tenant("a", "a.example.com", &ran, &ran)
                        .tenant("b", "b.example.com", &ran, &ran);
                    app.instance_as::<dyn TenancyBackend>(Arc::new(store));
                    app.instance_as::<dyn TenantAdmin>(Arc::new(Admin(TenantStatus::Active, "")));
                    app.instance_as::<dyn TenantConnections>(Arc::new(Connections(stored)));
                    app.instance(engines);
                })
                .create();
            let report = app
                .scope(async || {
                    let wiring = Wiring::resolve().await;
                    let mut report = Report::default();
                    tenants::check(&mut report, &wiring, None).await;
                    report
                })
                .await;
            let failed: Vec<&str> = report
                .findings
                .iter()
                .filter(|f| f.level == Level::Fail)
                .map(|f| f.area.as_str())
                .collect();
            let served = stored.is_none_or(|kind| kinds.contains(&kind));
            let expected: &[&str] = if served {
                &["tenant b"]
            } else {
                &["tenant a", "tenant b"]
            };
            assert_eq!(failed, expected, "{kinds:?} {stored:?}");
            let text = report.json();
            assert!(!text.contains("injected"), "driver text is withheld");
            assert!(!text.contains("belong to no tenant"), "{text}");
        }
    }
}

#[test]
fn text_and_json_say_the_same_and_only_a_failure_fails() {
    let mut report = Report::default();
    report.ok("central", "answers");
    report.warn("tools", "no \"dump\"", "install it");
    assert!(!report.failed());
    report.fail("tenant a", "broken", "repair it");
    assert!(report.failed());
    let text = report.lines().join("\n");
    assert!(text.contains("FAIL  tenant a: broken\n      fix: repair it"));
    assert!(text.ends_with("tenant:doctor: 1 failed, 1 warning(s)"));
    let json: serde_json::Value = serde_json::from_str(&report.json()).expect("JSON");
    assert_eq!(json["healthy"], false);
    assert_eq!(json["checks"][1]["message"], "no \"dump\"");
    assert_eq!(json["checks"][0]["fix"], serde_json::Value::Null);
}

#[test]
fn only_foreign_databases_are_unowned() {
    let names = ["mysql", "Central_DB", "tenant_a", "left_over"].map(str::to_owned);
    let extra = orphans::unowned(names.to_vec(), &["tenant_a".to_owned()], "central_db");
    assert_eq!(extra, ["left_over"]);
}

#[cfg(feature = "sqlite")]
#[test]
fn a_folder_with_only_a_lock_file_holds_no_data() {
    let folder = std::env::temp_dir().join(format!("tp_doctor_lock_{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("a folder");
    std::fs::write(folder.join("t.sqlite.migrate-lock"), b"").expect("a lock file");
    assert!(!orphans::holds_data(&folder));
    std::fs::write(folder.join("t.sqlite"), b"").expect("a database file");
    assert!(orphans::holds_data(&folder));
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn a_program_is_found_by_path_or_name_and_folders_are_judged() {
    let exe = std::env::current_exe().expect("the test binary");
    let (dir, name) = (exe.parent().unwrap(), exe.file_name().unwrap());
    let (dir_text, name) = (dir.as_os_str(), name.to_str().expect("UTF-8"));
    assert!(host::find_program(name, Some(dir_text), ""));
    assert!(host::find_program(exe.to_str().expect("UTF-8"), None, ""));
    assert!(!host::find_program(
        "no-such-program-tp",
        Some(dir_text),
        ".exe"
    ));
    assert!(!host::find_program(name, None, ""));

    let mut report = Report::default();
    host::folder(&mut report, "f", &dir.join("no-such-folder"), true);
    host::folder(&mut report, "f", &exe, true);
    host::folder(&mut report, "f", &dir.join("no-such-folder"), false);
    let levels: Vec<Level> = report.findings.iter().map(|f| f.level).collect();
    assert_eq!(levels, [Level::Fail, Level::Fail, Level::Warn]);
}

/// The whole command on a central SQLite file without its tables: it fails, says what to run, and
/// leaves the file as it was.
#[cfg(feature = "sqlite")]
#[laravel::test]
async fn the_command_fails_on_an_unmigrated_central_database_and_changes_nothing() {
    use laravel::config::database::{ConnectionConfig, SqliteOptions};
    use laravel::testing::MakesConsoleRequests;

    let file = std::env::temp_dir().join(format!("tp_doctor_{}.sqlite", std::process::id()));
    std::fs::write(&file, []).expect("an empty database file");
    let path = file.clone();
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_config(move |config, _| {
            let options = SqliteOptions::new().filename(&path);
            let central = ConnectionConfig::sqlite(options);
            config
                .database
                .connections
                .insert("central".into(), central);
            config.database.default = "central".into();
        })
        .with_services(register)
        .create();
    let run = app.command("tenant:doctor --json").await;
    run.assert_exit_code(1);
    run.assert_output_contains("\"healthy\":false");
    run.assert_output_contains("migrate --database=central");
    let tables = app
        .scope(async || {
            let conn = laravel::db::connection("central").expect("registered");
            let count = "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'";
            conn.query(count)
                .scalar::<i64>()
                .await
                .expect("the count runs")
        })
        .await;
    assert_eq!(tables, Some(0), "doctor created no table");
    let _ = std::fs::remove_file(&file);
}
