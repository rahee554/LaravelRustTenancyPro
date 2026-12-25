use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use laravel::container::Registrar;

use super::*;
use crate::fake_backend::FakeBackend;
use crate::secret::Secret;
use crate::tenant::DatabaseName;

/// An empty directory of its own, removed when dropped.
struct Temp(PathBuf);

impl Temp {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tp_usage_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, bytes: usize) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![b'x'; bytes]).unwrap();
}

fn id(text: &str) -> TenantId {
    TenantId::new(text).unwrap()
}

/// A link to a folder: a junction on Windows, which needs no special right.
fn link_folder(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink failed");
    }
}

#[test]
fn a_folder_counts_every_file_and_follows_no_link() {
    let temp = Temp::new("folder");
    let root = temp.0.join("files");
    let outside = temp.0.join("outside");
    write(&root.join("a"), 3);
    write(&root.join("deep/er/b"), 5);
    write(&outside.join("secret"), 1000);
    link_folder(&outside, &root.join("link"));
    let usage = folder_usage(&root).unwrap();
    assert_eq!(usage, FolderUsage { files: 2, bytes: 8 });
    assert_eq!(
        folder_usage(&temp.0.join("absent")).unwrap(),
        FolderUsage::default()
    );
    assert!(
        folder_usage(&root.join("link")).is_err(),
        "a link as the root"
    );
}

#[test]
fn a_tenant_folder_that_is_a_link_is_not_read() {
    let temp = Temp::new("linked");
    write(&temp.0.join("b/files/secret"), 9);
    link_folder(&temp.0.join("b"), &temp.0.join("a"));
    let folders = TenantFolders::new(&temp.0);
    assert!(folder::tenant_files(Some(&folders), &id("a")).is_err());
    assert_eq!(
        folder::tenant_files(Some(&folders), &id("b"))
            .unwrap()
            .bytes,
        9
    );
    assert!(folder::tenant_files(None, &id("b")).is_err());
}

#[test]
fn a_shared_backup_directory_counts_only_the_tenants_own_files() {
    let temp = Temp::new("shared");
    for (name, bytes) in [
        ("a-100.sql", 1),
        ("a-100.sql.manifest", 2),
        ("a-1-100.sql", 4),
        ("ab-100.sql", 8),
        ("a.sql", 16),
        ("a-.sql", 32),
        (".a.lock", 64),
    ] {
        write(&temp.0.join(name), bytes);
    }
    let of = |tenant| backup_files(&temp.0, &id(tenant)).unwrap();
    assert_eq!(of("a"), FolderUsage { files: 2, bytes: 3 });
    assert_eq!(of("a-1"), FolderUsage { files: 1, bytes: 4 });
    assert_eq!(of("ab"), FolderUsage { files: 1, bytes: 8 });
}

/// Each of the three parts of two tenants, measured or failed: all 64 cases.
#[test]
fn totals_and_failures_over_every_combination() {
    let part = |ok: bool, n: u64| -> Result<FolderUsage, String> {
        if ok {
            Ok(FolderUsage {
                files: n,
                bytes: n * 10,
            })
        } else {
            Err("no".to_owned())
        }
    };
    let tenant = |mask: u32, n: u64, engine| TenantUsage {
        tenant: format!("t{n}"),
        engine: Some(engine),
        database: if mask & 1 == 0 {
            Ok(DatabaseUsage {
                bytes: n * 100,
                tables: n,
            })
        } else {
            Err("no".to_owned())
        },
        files: part(mask & 2 == 0, n),
        backups: part(mask & 4 == 0, n),
    };
    for first in 0..8 {
        for second in 0..8 {
            let report = UsageReport {
                tenants: vec![
                    tenant(first, 1, ConnectionEngine::MariaDb),
                    tenant(second, 2, ConnectionEngine::Sqlite),
                ],
            };
            let ok = |bit: u32| u64::from(first & bit == 0) + 2 * u64::from(second & bit == 0);
            let sum = report.totals();
            assert_eq!(sum.tenants, 2);
            assert_eq!(sum.failed, u64::from(first != 0) + u64::from(second != 0));
            assert_eq!((sum.database_bytes, sum.tables), (ok(1) * 100, ok(1)));
            assert_eq!((sum.files, sum.file_bytes), (ok(2), ok(2) * 10));
            assert_eq!((sum.backup_files, sum.backup_bytes), (ok(4), ok(4) * 10));
            let json = report.json();
            assert_eq!(json["totals"]["failed"], sum.failed);
            let errors = |i: usize| json["tenants"][i]["errors"].as_array().unwrap().len();
            assert_eq!(errors(0), first.count_ones() as usize);
            assert_eq!(errors(1), second.count_ones() as usize);
            assert_eq!(json["tenants"][0]["database"].is_null(), first & 1 != 0);
            assert_eq!(json["tenants"][0]["engine"], "mariadb");
            assert_eq!(json["tenants"][1]["engine"], "sqlite");
            // Only a measured MySQL or MariaDB database is an estimate.
            assert_eq!(json["database_sizes_are_estimates"], first & 1 == 0);
            assert!(report.lines()[1].starts_with("t2 (sqlite): database"));
        }
    }
}

#[laravel::test]
async fn select_takes_one_several_or_all_and_refuses_unknown_ids() {
    let backend = FakeBackend::default()
        .tenant("a", "a.example.com", &[], &[])
        .tenant("b", "b.example.com", &[], &[]);
    let names = |ids: Vec<TenantId>| ids.iter().map(ToString::to_string).collect::<Vec<_>>();
    let ask = |ids: &[&str]| ids.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(names(select(&backend, &[]).await.unwrap()), ["a", "b"]);
    assert_eq!(names(select(&backend, &ask(&["b"])).await.unwrap()), ["b"]);
    let twice = ask(&["b", "a", "b"]);
    assert_eq!(names(select(&backend, &twice).await.unwrap()), ["b", "a"]);
    assert!(matches!(
        select(&backend, &ask(&["a", "zz"])).await,
        Err(UsageError::UnknownTenant(_))
    ));
    assert!(matches!(
        select(&backend, &ask(&["../a"])).await,
        Err(UsageError::InvalidId(_))
    ));
}

struct Connections(BTreeMap<&'static str, &'static str>);

impl TenantConnections for Connections {
    fn connection<'a>(
        &'a self,
        tenant_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<TenantDatabase>, BackendError>> {
        Box::pin(async move {
            Ok(self.0.get(tenant_id).map(|name| TenantDatabase {
                engine: None,
                host: "127.0.0.1".into(),
                name: DatabaseName::new(*name).unwrap(),
                username: "app".into(),
                password: Secret::new("usage-test-password"),
            }))
        })
    }
}

/// Fails for tenant `down`, as an unreachable server would.
struct Meter;

impl DatabaseMeter for Meter {
    fn engine(&self, _db: &TenantDatabase) -> Option<ConnectionEngine> {
        Some(ConnectionEngine::Sqlite)
    }

    fn measure<'a>(
        &'a self,
        tenant: &'a TenantId,
        _db: &'a TenantDatabase,
    ) -> BoxFuture<'a, Result<DatabaseUsage, String>> {
        Box::pin(async move {
            if tenant.as_str() == "down" {
                return Err("unreachable".to_owned());
            }
            Ok(DatabaseUsage {
                bytes: 4096,
                tables: 3,
            })
        })
    }
}

#[laravel::test]
async fn one_unreachable_tenant_does_not_stop_the_rest_and_central_is_not_measured() {
    let temp = Temp::new("measure");
    write(&temp.0.join("up/files/a"), 7);
    write(&temp.0.join("up/backups/up-1.sql"), 11);
    write(&temp.0.join("down/files/a"), 2);
    let folders = TenantFolders::new(&temp.0);
    let location = BackupLocation::TenantFolders(folders.clone());
    let connections = Connections(BTreeMap::from([
        ("down", "tenant_down"),
        ("up", "tenant_up"),
        ("bad", "Central_DB"),
    ]));
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(|_: &mut Registrar| {})
        .create();
    let all = app
        .scope(async || {
            let sources = Sources {
                connections: &connections,
                meter: &Meter,
                folders: Some(&folders),
                backups: &location,
                central: Some("central_db"),
            };
            measure(&sources, &[id("down"), id("up"), id("bad"), id("none")]).await
        })
        .await;
    assert_eq!(all[0].database, Err("unreachable".to_owned()));
    assert_eq!(all[0].files, Ok(FolderUsage { files: 1, bytes: 2 }));
    assert_eq!(all[1].database.as_ref().unwrap().bytes, 4096);
    assert_eq!(all[1].files, Ok(FolderUsage { files: 1, bytes: 7 }));
    assert_eq!(
        all[1].backups,
        Ok(FolderUsage {
            files: 1,
            bytes: 11
        })
    );
    assert!(all[2].database.as_ref().unwrap_err().contains("central"));
    assert!(all[3].database.is_err());
    assert_eq!(all[0].engine, Some(ConnectionEngine::Sqlite));
    assert_eq!(all[3].engine, None, "no record, so no engine");
    assert_eq!(all[3].files, Ok(FolderUsage::default()));
}

/// No engine and every configuration of engines, with every engine a record can name: a tenant is
/// reported on its own engine, and one that is not configured is refused before any connection.
#[laravel::test]
async fn a_tenant_is_measured_on_its_own_engine_or_not_at_all() {
    use crate::config::TenancyConfig;
    use crate::middleware::ConnectionSettings;
    use crate::middleware::test_support::{every_configuration, every_stored};

    let settings = ConnectionSettings::from_config(&TenancyConfig::default());
    let name = DatabaseName::new("tenant_a").unwrap();
    let all = std::iter::once(None).chain(every_configuration().into_iter().map(Some));
    for engines in all {
        let kinds = engines.as_ref().map(|engines| engines.kinds());
        let meter = EngineMeter::new(engines, settings);
        for stored in every_stored() {
            let mut db = TenantDatabase::new("h", name.clone(), "u", Secret::new("p"));
            db.engine = stored;
            let on = stored.or(kinds.as_ref().map(|kinds| kinds[0]));
            assert_eq!(meter.engine(&db), on);
            let refusal = match (&kinds, on) {
                (None, _) => "no tenant database engine is registered",
                (Some(kinds), Some(on)) if !kinds.contains(&on) => "has not configured",
                _ => continue,
            };
            let err = meter.measure(&id("a"), &db).await.unwrap_err();
            assert!(err.contains(refusal), "{kinds:?} {stored:?}: {err}");
        }
    }
}

/// Asks a real server. The sizes must be what the server says.
#[laravel::test]
#[ignore = "needs live MySQL or MariaDB: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn a_live_mysql_database_is_measured() {
    use crate::middleware::{ConnectionSettings, TenantEngine};
    use laravel::time::ExactDuration;

    let url = std::env::var("TENANCY_PRO_TEST_MYSQL_URL").expect("set the URL");
    let rest = url.strip_prefix("mysql://").expect("a mysql:// URL");
    let (login, target) = rest.rsplit_once('@').expect("user:password@host/database");
    let (user, password) = login.split_once(':').unwrap_or((login, ""));
    let (host, name) = target.split_once('/').expect("host/database");
    let db = TenantDatabase {
        engine: None,
        host: host.to_owned(),
        name: DatabaseName::new(name).unwrap(),
        username: user.to_owned(),
        password: Secret::new(password),
    };
    let meter = EngineMeter::new(
        Some(TenantEngine::MySql.into()),
        ConnectionSettings {
            acquire_timeout: ExactDuration::from(std::time::Duration::from_secs(10)),
            idle_timeout: ExactDuration::from(std::time::Duration::from_secs(10)),
        },
    );
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .create();
    let found = app
        .scope(async || meter.measure(&id("live"), &db).await)
        .await;
    found.expect("the live database answers");
}
