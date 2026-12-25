//! Tenant A cannot reach tenant B's files. Uses real local disks under a temporary base path.
#![cfg(feature = "laravel")]

use std::convert::Infallible;
use std::path::PathBuf;

use laravel::config::filesystems::Filesystems;
use laravel::storage::StorageManager;
use laravel_rust_tenancy_pro::queue::{JobPolicy, run_in_tenant};
use laravel_rust_tenancy_pro::storage::{
    StoragePathError, StorageSettings, TenantStorageError, tenant_disk,
};
use laravel_rust_tenancy_pro::{
    DatabaseName, Secret, Tenant, TenantContext, TenantDatabase, TenantId, TenantStatus,
};

/// Local disks spawn blocking tasks, which the framework allows only inside an application scope
/// (`laravel-rust-0.3.0/src/foundation/mod.rs:179`).
async fn in_app<F: std::future::Future<Output = ()>>(body: fn() -> F) {
    let app = laravel::Application::configure()
        .try_create()
        .expect("application");
    app.scope(async || body().await).await;
}

fn base(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("af-mt-storage-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn db() -> TenantDatabase {
    TenantDatabase {
        host: "localhost".into(),
        name: DatabaseName::new("t").unwrap(),
        username: "u".into(),
        password: Secret::new("p"),
        engine: None,
    }
}

/// A context only comes from the resolution path. `run_in_tenant` is the public one: the loader
/// closure plays the registry. `TenantContext::new` and `restore_tenant` are crate-private.
async fn context(id: &str, db: &TenantDatabase) -> TenantContext {
    let tenant = Tenant {
        id: TenantId::new(id).unwrap(),
        status: TenantStatus::Active,
        database: db.clone(),
    };
    run_in_tenant(
        Some(id),
        JobPolicy::default(),
        |_| async { Ok::<_, Infallible>(Some(tenant)) },
        |ctx| async move { ctx },
    )
    .await
    .unwrap()
}

fn is_path_error(e: &TenantStorageError, want: StoragePathError) -> bool {
    matches!(e, TenantStorageError::Path(p) if *p == want)
}

#[laravel::test]
async fn tenant_a_cannot_read_tenant_b_by_crafted_path() {
    in_app(cross_tenant_body).await;
}

async fn cross_tenant_body() {
    let base = base("cross");
    let manager = StorageManager::new(&Filesystems::default(), &base);
    let db = db();
    let settings = StorageSettings::local();
    let a = tenant_disk(&manager, &context("tenant-a", &db).await, &settings).unwrap();
    let b = tenant_disk(&manager, &context("tenant-b", &db).await, &settings).unwrap();

    b.put("secret.txt", "tenant b data").await.unwrap();
    assert_eq!(&b.get("secret.txt").await.unwrap()[..], b"tenant b data");
    assert!(
        base.join("storage/tenants/tenant-b/files/secret.txt")
            .is_file()
    );

    let abs = base.join("storage/tenants/tenant-b/files/secret.txt");
    let crafted = [
        "../../tenant-b/files/secret.txt".to_string(),
        "..\\..\\tenant-b\\files\\secret.txt".to_string(),
        "a/../../../tenant-b/files/secret.txt".to_string(),
        "./secret.txt".to_string(),
        "/storage/tenants/tenant-b/files/secret.txt".to_string(),
        abs.to_string_lossy().into_owned(),
        "C:/tenant-b/secret.txt".to_string(),
        "secret.txt\0".to_string(),
    ];
    for path in &crafted {
        assert!(a.get(path).await.is_err(), "read {path:?} must fail");
        // The path check itself must refuse: `Ok(false)` would mean the disk was asked.
        assert!(
            matches!(a.exists(path).await, Err(TenantStorageError::Path(_))),
            "exists must refuse {path:?}"
        );
        assert!(a.delete(path).await.is_err(), "delete {path:?} must fail");
        assert!(a.copy(path, "stolen.txt").await.is_err());
    }
    // A literal percent-encoded name is not traversal; it is just a missing file in A's namespace.
    assert!(a.get("%2e%2e/tenant-b/secret.txt").await.is_err());
    assert!(is_path_error(
        &a.get("../../tenant-b/files/secret.txt").await.unwrap_err(),
        StoragePathError::Traversal
    ));
    assert!(is_path_error(
        &a.get("/etc/passwd").await.unwrap_err(),
        StoragePathError::Absolute
    ));
    assert!(is_path_error(
        &a.get("x\0").await.unwrap_err(),
        StoragePathError::ControlCharacter
    ));

    // A's own namespace does not contain B's file, and B's file is untouched.
    assert!(!a.exists("secret.txt").await.unwrap());
    assert!(
        !base
            .join("storage/tenants/tenant-a/files/stolen.txt")
            .exists()
    );
    assert_eq!(&b.get("secret.txt").await.unwrap()[..], b"tenant b data");
    let _ = std::fs::remove_dir_all(&base);
}

#[laravel::test]
async fn tenant_disk_does_not_use_the_default_disk() {
    in_app(default_disk_body).await;
}

async fn default_disk_body() {
    let base = base("default");
    let manager = StorageManager::new(&Filesystems::default(), &base);
    let db = db();
    let disk = tenant_disk(
        &manager,
        &context("acme", &db).await,
        &StorageSettings::local(),
    )
    .unwrap();
    disk.put("f.txt", "x").await.unwrap();
    // The framework default disk root (`storage/app/private`) was never written to.
    assert!(!base.join("storage/app").exists());
    assert!(base.join("storage/tenants/acme/files/f.txt").is_file());
    let _ = std::fs::remove_dir_all(&base);
}

/// The tenant's own SQLite file and backups are in its folder, beside the disk root. No path on the
/// disk names them: not by `..`, not absolute, and a folder of the same name on the disk is another
/// folder.
#[laravel::test]
async fn no_disk_path_reaches_the_tenants_database_or_backups() {
    in_app(own_database_body).await;
}

async fn own_database_body() {
    let base = base("own-database");
    let folder = base.join("storage/tenants/acme");
    let targets = ["database/acme.sqlite", "backups/acme-1.sqlite"];
    for target in targets {
        std::fs::create_dir_all(folder.join(target).parent().unwrap()).unwrap();
        std::fs::write(folder.join(target), "private").unwrap();
    }
    let manager = StorageManager::new(&Filesystems::default(), &base);
    let settings = StorageSettings::local();
    let disk = tenant_disk(&manager, &context("acme", &db()).await, &settings).unwrap();
    disk.put("mine.txt", "x").await.unwrap();
    for target in targets {
        let real = folder.join(target);
        for path in [
            format!("../{target}"),
            format!("..\\{}", target.replace('/', "\\")),
            format!("a/../../{target}"),
            format!("./../{target}"),
            format!("../files/../{target}"),
            format!("../ACME/{target}"),
            real.to_string_lossy().into_owned(),
            real.to_string_lossy().replace('\\', "/"),
        ] {
            let refused = |r: Result<(), TenantStorageError>| {
                assert!(matches!(r, Err(TenantStorageError::Path(_))), "{path:?}");
            };
            refused(disk.get(&path).await.map(drop));
            refused(disk.put(&path, "overwritten").await);
            refused(disk.exists(&path).await.map(drop));
            refused(disk.delete(&path).await);
            refused(disk.copy(&path, "stolen").await);
            refused(disk.copy("mine.txt", &path).await);
            refused(disk.move_to("mine.txt", &path).await);
            refused(disk.delete_directory(&path).await);
        }
        // The bare name is a path on the disk, so it is a different, missing file.
        assert!(!disk.exists(target).await.unwrap());
        disk.put(target, "on the disk").await.unwrap();
        assert_eq!(std::fs::read(&real).unwrap(), b"private");
        assert!(folder.join("files").join(target).is_file());
    }
    let _ = std::fs::remove_dir_all(&base);
}

/// A link inside the disk root that points at the tenant folder does not open its database either.
#[cfg(unix)]
#[laravel::test]
async fn a_link_on_the_disk_does_not_reach_the_database() {
    in_app(link_body).await;
}

#[cfg(unix)]
async fn link_body() {
    let base = base("own-link");
    let folder = base.join("storage/tenants/acme");
    std::fs::create_dir_all(folder.join("database")).unwrap();
    std::fs::create_dir_all(folder.join("files")).unwrap();
    std::fs::write(folder.join("database/acme.sqlite"), "private").unwrap();
    std::os::unix::fs::symlink("../database", folder.join("files/link")).unwrap();
    let manager = StorageManager::new(&Filesystems::default(), &base);
    let settings = StorageSettings::local();
    let disk = tenant_disk(&manager, &context("acme", &db()).await, &settings).unwrap();
    assert!(disk.get("link/acme.sqlite").await.is_err());
    let _ = std::fs::remove_dir_all(&base);
}

/// The files of a tenant are where its backup reads them, whatever folder the process started in:
/// the framework puts a disk's relative root below the application's base path
/// (`laravel-rust-http-0.5.0/src/storage.rs:145`), and so does `TenantFolders::of_application`.
#[laravel::test]
async fn the_disk_writes_where_backups_read_wherever_the_process_started() {
    in_app(place_body).await;
}

async fn place_body() {
    let base = base("place");
    assert!(!std::env::current_dir().unwrap().starts_with(&base));
    let manager = StorageManager::new(&Filesystems::default(), &base);
    let ctx = context("place-acme", &db()).await;
    let disk = tenant_disk(&manager, &ctx, &StorageSettings::local()).unwrap();
    disk.put("a.txt", "mine").await.unwrap();
    let folders = laravel_rust_tenancy_pro::TenantFolders::of_application(&base);
    let file = folders.files(&ctx.tenant().id).join("a.txt");
    assert_eq!(std::fs::read(file).unwrap(), b"mine");
    assert!(!std::path::Path::new("storage/tenants/place-acme").exists());
    let _ = std::fs::remove_dir_all(&base);
}
