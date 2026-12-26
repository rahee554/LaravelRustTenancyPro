//! `tenant:drop` and what stays of a tenant.

use laravel::testing::MakesConsoleRequests;

use super::Shop;

/// `tenant:drop` alone deletes nothing; with `--now` it makes a backup first.
#[laravel::test]
async fn a_drop_waits_or_backs_up() {
    let shop = Shop::new("drop");
    let app = shop.application();
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.command("tenant:create acme --domain=acme.test")
        .await
        .assert_successful();
    app.command("tenant:drop acme --confirm=acme")
        .await
        .assert_failed()
        .assert_error_output_contains("tenant:schedule-drop acme --confirm=acme");
    assert!(shop.file("acme").is_file());

    // The backup is not possible, so nothing is dropped.
    let backups = shop.folder("acme").join("backups");
    std::fs::write(&backups, "in the way").expect("a file");
    app.command("tenant:drop acme --confirm=acme --now")
        .await
        .assert_failed()
        .assert_error_output_contains("was not dropped")
        .assert_error_output_contains("--now --no-backup");
    assert!(shop.file("acme").is_file());
    std::fs::remove_file(&backups).expect("removed");

    app.command("tenant:drop acme --confirm=acme --now")
        .await
        .assert_successful()
        .assert_output_contains("Dropped tenant: acme (backup ");
    assert!(!shop.file("acme").exists());
    assert_eq!(shop.backups("acme").len(), 1);

    app.command("tenant:create beta --domain=beta.test")
        .await
        .assert_successful();
    app.command("tenant:drop beta --confirm=beta --now --no-backup")
        .await
        .assert_successful()
        .assert_output_contains("no backup was made");
    assert!(!shop.file("beta").exists());
    assert!(shop.backups("beta").is_empty());
}

/// A restore that has passed its last check would put its file back after the drop, for a tenant
/// that is gone: no drop runs beside a backup or restore.
#[laravel::test]
async fn a_drop_waits_for_a_running_backup_or_restore() {
    let shop = Shop::new("locked");
    let app = shop.application();
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.command("tenant:create acme --domain=acme.test")
        .await
        .assert_successful();
    app.command("tenant:schedule-drop acme --confirm=acme")
        .await
        .assert_successful();
    shop.central("UPDATE tenant_deletions SET purge_after = 1");
    let running = shop.work_on("acme");
    for command in [
        "tenant:drop acme --confirm=acme --now",
        "tenant:drop acme --confirm=acme --now --no-backup",
    ] {
        app.command(command)
            .await
            .assert_failed()
            .assert_error_output_contains("another backup or restore of tenant `acme` is running");
    }
    for command in [
        "tenant:purge-due --execute",
        "tenant:purge-due --execute --no-backup",
    ] {
        app.command(command)
            .await
            .assert_failed()
            .assert_output_contains("another backup or restore of tenant `acme` is running");
    }
    assert!(shop.file("acme").is_file());
    app.command("tenant:show acme").await.assert_successful();
    drop(running);
    app.command("tenant:drop acme --confirm=acme --now --no-backup")
        .await
        .assert_successful();
    assert!(!shop.file("acme").exists());
}

/// The central tables are on a connection that is not the application's default one. A drop that was
/// cut off there is undone by the next use of the tenant.
#[laravel::test]
async fn a_drop_that_was_cut_off_is_undone_on_the_named_central_connection() {
    let shop = Shop::new("named");
    let app = shop.application_with("other");
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.command("tenant:create acme --domain=acme.test")
        .await
        .assert_successful();
    let file = shop.file("acme");
    let aside = file.with_extension("sqlite.dropping");
    std::fs::rename(&file, &aside).expect("moved aside");
    app.command("tenant:backup acme").await.assert_successful();
    assert!(file.is_file() && !aside.exists());
    // One without a tenant is removed by a purge, also by one that makes no backup.
    std::fs::write(&aside, "of an earlier tenant").expect("a file");
    app.command("tenant:drop acme --confirm=acme --now --no-backup")
        .await
        .assert_successful();
    std::fs::write(&aside, "left by a crash").expect("a file");
    app.command("tenant:purge-due --execute --no-backup")
        .await
        .assert_successful();
    assert!(!aside.exists());
}

/// A create that found somebody else's file is given up without that file.
#[laravel::test]
async fn giving_up_a_create_keeps_a_file_it_did_not_make() {
    let shop = Shop::new("foreign");
    let app = shop.application();
    app.command("migrate --database=central")
        .await
        .assert_successful();
    let file = shop.file("acme");
    std::fs::create_dir_all(file.parent().expect("a folder")).expect("a folder");
    std::fs::write(&file, "somebody else's data").expect("a file");
    shop.central(
        "INSERT INTO tenants (id, database, status, database_mode, db_engine, provisioning) \
         VALUES ('acme', 'tenant_acme', 'inactive', 'dedicated', 'sqlite', 1);
         INSERT INTO tenant_deletions (tenant_id, purge_after) VALUES ('acme', 1)",
    );
    // Neither the purge nor a drop with a backup takes a file that may be somebody else's.
    app.command("tenant:purge-due --execute --no-backup")
        .await
        .assert_failed();
    app.command("tenant:drop acme --confirm=acme --now")
        .await
        .assert_failed();
    app.command("tenant:show acme").await.assert_successful();
    app.command("tenant:drop acme --confirm=acme --now --no-backup")
        .await
        .assert_successful();
    app.command("tenant:show acme").await.assert_failed();
    let kept = std::fs::read_to_string(&file).expect("the file is still there");
    assert_eq!(kept, "somebody else's data");
    // The next tenant with this id is not due.
    app.command("tenant:purge-due")
        .await
        .assert_successful()
        .assert_output_contains("Nothing is due.");
}
