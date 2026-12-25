//! Tenant disks on real local storage (feature `laravel`). Tenant A's files are not reachable from
//! tenant B's disk by a traversal, an absolute path, a reserved name or, where the host allows
//! symlinks, a link inside B's own root.

use std::future::Future;
use std::path::PathBuf;

use laravel::config::filesystems::Filesystems;
use laravel::storage::StorageManager;
use laravel_rust_tenancy_pro::storage::{
    StoragePathError, StorageSettings, TenantDisk, TenantStorageError, tenant_disk,
};

use super::support::{ACME, GLOBEX, VALUE_ACME, active_context};

/// Local disks spawn blocking tasks, which need an application scope.
async fn in_app<F: Future<Output = ()>>(body: fn() -> F) {
    let app = laravel::Application::configure()
        .try_create()
        .expect("application");
    app.scope(async || body().await).await;
}

fn base(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("af-iso-disk-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn disks(base: &std::path::Path) -> (TenantDisk, TenantDisk) {
    let manager = StorageManager::new(&Filesystems::default(), base);
    let settings = StorageSettings::local();
    let acme = tenant_disk(&manager, &active_context(ACME), &settings).unwrap();
    let globex = tenant_disk(&manager, &active_context(GLOBEX), &settings).unwrap();
    (acme, globex)
}

#[laravel::test]
async fn traversal_from_globex_never_reaches_acme_files() {
    in_app(traversal_body).await;
}

async fn traversal_body() {
    let root = base("traversal");
    let (acme, globex) = disks(&root).await;
    acme.put("secret.txt", VALUE_ACME).await.unwrap();
    assert_eq!(
        &acme.get("secret.txt").await.unwrap()[..],
        VALUE_ACME.as_bytes(),
        "positive"
    );

    for escape in [
        "../acme/secret.txt",
        "..\\acme\\secret.txt",
        "acme/../../acme/secret.txt",
    ] {
        assert!(globex.get(escape).await.is_err(), "leak: read via {escape}");
        assert!(
            globex.put(escape, "pwned").await.is_err(),
            "leak: write via {escape}"
        );
    }
    assert_eq!(
        &acme.get("secret.txt").await.unwrap()[..],
        VALUE_ACME.as_bytes(),
        "leak: acme's file was overwritten by globex"
    );
    assert!(
        globex.get("secret.txt").await.is_err(),
        "leak: globex sees acme's file by name"
    );
}

#[laravel::test]
async fn absolute_and_reserved_names_are_refused_before_io() {
    in_app(absolute_body).await;
}

async fn absolute_body() {
    let root = base("absolute-positive");
    let (_acme, globex) = disks(&root).await;
    globex.put("own.txt", "g").await.unwrap();
    assert_eq!(
        &globex.get("own.txt").await.unwrap()[..],
        b"g",
        "positive control"
    );
    let root = base("absolute");
    let (acme, globex) = disks(&root).await;
    acme.put("secret.txt", VALUE_ACME).await.unwrap();
    let abs = root
        .join("storage/tenants/acme/files/secret.txt")
        .display()
        .to_string();
    assert!(
        matches!(
            globex.get(&abs).await,
            Err(TenantStorageError::Path(StoragePathError::Absolute))
        ),
        "leak: an absolute path read acme's file"
    );
    assert!(
        matches!(
            globex.put("CON.txt", "x").await,
            Err(TenantStorageError::Path(StoragePathError::Reserved))
        ),
        "a Windows device name is refused"
    );
}

/// Links a directory. Needs symlink privilege (Windows Developer Mode or elevation).
#[cfg(unix)]
fn link_dir(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn link_dir(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

#[cfg_attr(
    windows,
    ignore = "needs the symlink privilege (Developer Mode or admin); runs on hosts that allow symlinks"
)]
#[laravel::test]
async fn symlink_inside_globex_root_cannot_reach_acme_files() {
    in_app(symlink_body).await;
}

async fn symlink_body() {
    let root = base("symlink");
    let (acme, globex) = disks(&root).await;
    acme.put("secret.txt", VALUE_ACME).await.unwrap();
    let acme_root = root.join("storage/tenants/acme/files");
    let globex_root = root.join("storage/tenants/globex/files");
    std::fs::create_dir_all(&globex_root).expect("globex has a folder");
    link_dir(&acme_root, &globex_root.join("link")).expect("create the link (needs privilege)");

    let read = globex.get("link/secret.txt").await;
    assert!(
        !matches!(&read, Ok(bytes) if bytes[..] == *VALUE_ACME.as_bytes()),
        "leak: a symlink in globex's root read acme's file"
    );
}
