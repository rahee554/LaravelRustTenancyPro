//! `tenant:usage` through the framework's console; with feature `sqlite`, on real tenant files.

use std::sync::Arc;

use laravel::testing::MakesConsoleRequests;

use super::*;
use crate::backend::{BackendError, BoxFuture, TenancyBackend};
use crate::fake_backend::FakeBackend;
use crate::ops::backup::TenantConnections;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, TenantDatabase};

/// Tenant `<id>` has the database `tenant_<id>`.
struct Connections;

impl TenantConnections for Connections {
    fn connection<'a>(
        &'a self,
        tenant_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<TenantDatabase>, BackendError>> {
        Box::pin(async move {
            Ok(Some(TenantDatabase {
                engine: None,
                host: "127.0.0.1".into(),
                name: DatabaseName::new(format!("tenant_{tenant_id}")).unwrap(),
                username: "app".into(),
                password: Secret::new("usage-test-password"),
            }))
        })
    }
}

fn app(extra: impl Fn(&mut Registrar) + Send + Sync + 'static) -> laravel::Application {
    let backend = Arc::new(
        FakeBackend::default()
            .tenant("a", "a.example.com", &[], &[])
            .tenant("b", "b.example.com", &[], &[]),
    );
    laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            register(app);
            app.instance_as::<dyn TenancyBackend>(backend.clone());
            app.instance_as::<dyn TenantConnections>(Arc::new(Connections));
            extra(app);
        })
        .create()
}

#[laravel::test]
async fn it_is_registered_and_refuses_unknown_ids_and_ids_with_all() {
    let app = app(|_| {});
    let definition = app.scope(async || laravel::console::commands()).await;
    assert!(definition.find_subcommand("tenant:usage").is_some());
    app.command("tenant:usage zz").await.assert_failed();
    app.command("tenant:usage a --all").await.assert_failed();
}

#[cfg(feature = "sqlite")]
#[laravel::test]
async fn sqlite_sizes_match_the_files_and_a_missing_one_gives_exit_1() {
    use crate::middleware::TenantEngine;
    use crate::sqlite::SqliteDirectory;
    use crate::tenant::TenantId;
    use crate::tenant_folder::TenantFolders;

    let root = std::env::temp_dir().join(format!("tp_usage_cmd_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let directory = SqliteDirectory::new(&root).unwrap();
    let a = TenantId::new("a").unwrap();
    directory.create_folder(&a).unwrap();
    let folders = TenantFolders::new(&root);
    let file = folders.database(&a).join("tenant_a.sqlite");
    let writer = rusqlite::Connection::open(&file).unwrap();
    writer
        .execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE one (x); CREATE TABLE two (x);")
        .unwrap();
    std::fs::create_dir_all(folders.files(&a)).unwrap();
    std::fs::write(folders.files(&a).join("logo"), b"12345").unwrap();

    let engine = TenantEngine::sqlite(directory);
    let app = app(move |app| {
        app.instance(engine.clone());
        app.instance(folders.clone());
    });
    // The writer is open, so the -wal file is there and must be counted.
    let size = |path: &std::path::Path| std::fs::metadata(path).unwrap().len();
    let mut wal = file.as_os_str().to_owned();
    wal.push("-wal");
    let expected = size(&file) + size(std::path::Path::new(&wal));

    let one = app.command("tenant:usage a --json").await;
    one.assert_successful();
    let json: serde_json::Value = serde_json::from_str(one.output().trim()).unwrap();
    assert_eq!(json["tenants"][0]["engine"], "sqlite");
    assert_eq!(json["tenants"][0]["database"]["bytes"], expected);
    assert_eq!(json["tenants"][0]["database"]["tables"], 2);
    assert_eq!(json["tenants"][0]["files"]["bytes"], 5);

    // `b` has no file: it fails, `a` is still reported.
    app.command("tenant:usage")
        .await
        .assert_exit_code(1)
        .assert_output_contains("a (sqlite): database")
        .assert_output_contains("b (sqlite): database failed");
    drop(writer);
    let _ = std::fs::remove_dir_all(&root);
}
