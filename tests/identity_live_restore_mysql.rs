//! Live MySQL 8 or MariaDB with the real tools: the mark while a restore is cut off, goes on, or is
//! forced over with another tenant's data.
//!
//! Needs `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database` (an account that may
//! create databases), a throw-away server, `mysqldump` and `mysql` on `PATH`, and
//! `cargo test --features mysql --test identity_live_restore_mysql -- --ignored`.
//! It makes and drops the databases `tp_idres_central`, `tp_idres_acme` and `tp_idres_beta`.

#![cfg(feature = "mysql")]

#[allow(dead_code)]
#[path = "identity_live/mysql_app.rs"]
mod mysql_app;

use std::path::{Path, PathBuf};

use laravel::Application;
use mysql_app::{URL, app_with, fails, page, passes, prepare, sql, value};

const CENTRAL: &str = "tp_idres_central";

struct World {
    url: String,
    on: Application,
    base: PathBuf,
}

impl World {
    fn app(&self, identity: &'static str) -> Application {
        app_with(&self.url, CENTRAL, identity, Some(self.base.clone()))
    }

    async fn clean(&self) {
        for name in ["tp_idres_acme", "tp_idres_beta", CENTRAL] {
            sql(&self.on, format!("DROP DATABASE IF EXISTS {name}")).await;
        }
    }

    /// The rows of the mark's table, `id:tenant`.
    async fn rows(&self, tenant: &str) -> Option<String> {
        let query = format!(
            "SELECT CONCAT(id, ':', tenant_id) FROM tp_idres_{tenant}.tenancy_identity \
             ORDER BY id LIMIT 1"
        );
        value(&self.on, query).await
    }

    async fn note(&self, tenant: &str) -> Option<String> {
        value(&self.on, format!("SELECT v FROM tp_idres_{tenant}.notes")).await
    }

    fn folder(&self, tenant: &str) -> PathBuf {
        self.base.join(tenant).join("backups")
    }

    /// The dumps of `tenant`.
    fn dumps(&self, tenant: &str) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(self.folder(tenant))
            .expect("backups")
            .map(|entry| entry.expect("an entry").path())
            .filter(|path| path.extension().is_some_and(|e| e == "sql"))
            .collect();
        found.sort();
        found
    }

    /// `text` as the backup `name` of acme.
    fn put(&self, name: &str, text: &str) {
        std::fs::create_dir_all(self.folder("acme")).unwrap();
        std::fs::write(self.folder("acme").join(name), text).unwrap();
    }
}

fn restore(file: &str, more: &str) -> String {
    format!("tenant:restore acme {file} --confirm=acme {more}")
}

/// The dump, broken after its last table was made: the client stops there, as when it is killed.
fn cut(dump: &Path) -> String {
    let text = std::fs::read_to_string(dump).unwrap();
    let bad = "INSERT INTO `no_such_table` VALUES (1);\n-- Dump completed";
    assert!(text.contains("-- Dump completed"));
    text.replace("-- Dump completed", bad)
}

async fn scenario(w: &World) {
    let (on, off) = (w.app("true"), w.app("false"));
    prepare(&on, CENTRAL).await;
    for id in ["acme", "beta"] {
        passes(
            &on,
            &format!("tenant:create {id} --domain={id}.example.com --database=tp_idres_{id}"),
        )
        .await;
        sql(
            &on,
            format!("CREATE TABLE tp_idres_{id}.notes (v varchar(20))"),
        )
        .await;
        sql(
            &on,
            format!("INSERT INTO tp_idres_{id}.notes VALUES ('{id}-old')"),
        )
        .await;
        passes(&on, &format!("tenant:backup {id}")).await;
    }
    let dump = w.dumps("acme").remove(0);
    let foreign = w.dumps("beta").remove(0);
    for file in [&dump, &foreign] {
        let text = std::fs::read_to_string(file).unwrap();
        assert!(
            !text.contains("tenancy_identity"),
            "no backup holds the mark"
        );
    }
    let good = dump.file_name().unwrap().to_string_lossy().into_owned();
    w.put("acme-2.sql", &cut(&dump));

    // Cut off in the middle, with and without the backup before it, and again while it is cut off.
    for more in ["", "--no-backup", ""] {
        fails(&on, &restore("acme-2.sql", more)).await;
        assert_eq!(w.rows("acme").await.as_deref(), Some("2:acme"), "{more}");
        // The file name of a backup has the second it was made in.
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    passes(&on, "tenant:activate acme").await;
    assert_eq!(page(&w.app("true"), "/database").await.0, 500, "not served");
    passes(&on, "tenant:suspend acme").await;
    for command in [
        "tenant:backup acme",
        "tenant:mark acme --apply",
        "tenant:migrate --domain=acme.example.com",
        "tenant:migrate-fresh acme --confirm=acme --force --production --no-backup",
        "tenant:doctor acme",
    ] {
        fails(&on, command).await;
    }
    fails(&off, "tenant:backup acme").await;
    assert_eq!(w.rows("acme").await.as_deref(), Some("2:acme"));

    // Another tenant's record that names this database gets no further, forced or not.
    let point = |id: &str, to: &str| {
        format!("UPDATE {CENTRAL}.tenants SET `database` = 'tp_idres_{to}' WHERE id = '{id}'")
    };
    sql(
        &on,
        format!("UPDATE {CENTRAL}.tenants SET `database` = 'x' WHERE id = 'beta'"),
    )
    .await;
    sql(&on, point("acme", "beta")).await;
    let wrong = w.app("true");
    for more in ["--no-backup", "--no-backup --force"] {
        for app in [&wrong, &off] {
            fails(app, &restore(&good, more)).await;
        }
    }
    assert_eq!(
        w.note("beta").await.as_deref(),
        Some("beta-old"),
        "beta is live"
    );
    assert_eq!(w.rows("beta").await.as_deref(), Some("1:beta"));
    sql(
        &on,
        "UPDATE tp_idres_beta.tenancy_identity SET id = 2".to_owned(),
    )
    .await;
    fails(&wrong, &restore(&good, "--no-backup --force")).await;
    assert_eq!(w.rows("beta").await.as_deref(), Some("2:beta"));
    sql(
        &on,
        "UPDATE tp_idres_beta.tenancy_identity SET id = 1".to_owned(),
    )
    .await;
    sql(&on, point("acme", "acme")).await;
    sql(&on, point("beta", "beta")).await;

    // The same tenant goes on, with a backup of what is there first.
    passes(&w.app("true"), &restore(&good, "")).await;
    assert_eq!(w.rows("acme").await.as_deref(), Some("1:acme"));
    assert_eq!(w.note("acme").await.as_deref(), Some("acme-old"));

    // Another tenant's data on purpose, cut off too: it never carries the other tenant's mark.
    let text = std::fs::read_to_string(&foreign).unwrap();
    let text = text.replace("`tp_idres_beta`", "`tp_idres_acme`");
    w.put("acme-3.sql", &text);
    w.put("acme-4.sql", &cut(&w.folder("acme").join("acme-3.sql")));
    fails(&on, &restore("acme-4.sql", "--force --no-backup")).await;
    assert_eq!(w.rows("acme").await.as_deref(), Some("2:acme"));
    passes(&on, &restore("acme-3.sql", "--force --no-backup")).await;
    assert_eq!(w.rows("acme").await.as_deref(), Some("1:acme"));
    assert_eq!(w.note("acme").await.as_deref(), Some("beta-old"));

    // A tenant whose restore never came right can still be given up.  Not with a backup of it first.
    fails(&on, &restore("acme-2.sql", "--no-backup")).await;
    fails(&on, "tenant:drop acme --confirm=acme --now").await;
    passes(&on, "tenant:drop acme --confirm=acme --now --no-backup").await;
}

#[laravel::test]
#[ignore = "needs live MySQL and its tools: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn a_restore_that_is_cut_off_is_finished_and_nothing_else_uses_the_database() {
    let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
    let base = std::env::temp_dir().join(format!("tp-idres-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    let on = app_with(&url, CENTRAL, "true", Some(base.clone()));
    let world = World { url, on, base };
    world.clean().await;
    scenario(&world).await;
    world.clean().await;
    let _ = std::fs::remove_dir_all(&world.base);
}
