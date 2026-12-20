//! Tenant A cannot reach tenant B's files. Uses real local disks under a temporary base path.
#![cfg(feature = "laravel")]

use std::convert::Infallible;
use std::path::PathBuf;

use laravel::config::filesystems::Filesystems;
use laravel::storage::StorageManager;
use laravel_rust_tenancy_pro::queue::{JobPolicy, TenantStamp, restore_tenant};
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
    }
}

/// A context only comes from the resolution path. `restore_tenant` is the public one: the loader
/// closure plays the registry. `TenantContext::new` is crate-private.
async fn context(id: &str, db: &TenantDatabase) -> TenantContext {
    let tenant = Tenant {
        id: TenantId::new(id).unwrap(),
        status: TenantStatus::Active,
        database: db.clone(),
    };
    let stamp = TenantStamp::from_payload(Some(id)).unwrap();
    restore_tenant(&stamp, JobPolicy::default(), |_| async {
        Ok::<_, Infallible>(Some(tenant))
    })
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
    assert!(base.join("storage/tenants/tenant-b/secret.txt").is_file());

    let abs = base.join("storage/tenants/tenant-b/secret.txt");
    let crafted = [
        "../tenant-b/secret.txt".to_string(),
        "..\\tenant-b\\secret.txt".to_string(),
        "a/../../tenant-b/secret.txt".to_string(),
        "./secret.txt".to_string(),
        "/storage/tenants/tenant-b/secret.txt".to_string(),
        abs.to_string_lossy().into_owned(),
        "C:/tenant-b/secret.txt".to_string(),
        "secret.txt\0".to_string(),
    ];
    for path in &crafted {
        assert!(a.get(path).await.is_err(), "read {path:?} must fail");
        assert!(a.exists(path).await.is_err() || !a.exists(path).await.unwrap());
        assert!(a.delete(path).await.is_err(), "delete {path:?} must fail");
        assert!(a.copy(path, "stolen.txt").await.is_err());
    }
    // A literal percent-encoded name is not traversal; it is just a missing file in A's namespace.
    assert!(a.get("%2e%2e/tenant-b/secret.txt").await.is_err());
    assert!(is_path_error(
        &a.get("../tenant-b/secret.txt").await.unwrap_err(),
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
    assert!(!base.join("storage/tenants/tenant-a/stolen.txt").exists());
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
    assert!(base.join("storage/tenants/acme/f.txt").is_file());
    let _ = std::fs::remove_dir_all(&base);
}
