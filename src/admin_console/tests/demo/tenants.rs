//! The made-up tenants: registry rows, database files migrated by the package's backend, the
//! modules of each and default data for some.

use std::path::Path;

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::container::resolve;
use laravel::db::{self, Values, col};

use super::super::central;
use super::modules::rules;
use crate::admin_console::homepage;
use crate::backend::TenancyBackend;
use crate::commands::TenantModuleStore;
use crate::commands::tenant_seed::by_id::seed_tenant;
use crate::module_rules::Change;
use crate::ops::backup::StopFlag;
use crate::plan::Target;
use crate::site::{Saved, SectionText};
use crate::sqlite::{SqliteDirectory, TenantFile};
use crate::tenant::{DatabaseName, TenantId};
use crate::tenant_folder::TenantFolders;

/// Each tenant's database is named after it: the registry allows a name once.
fn database(id: &str) -> String {
    id.replace('-', "_")
}

/// Id, name, status and whether the tenant has a database file.
const TENANTS: [(&str, &str, &str, bool); 9] = [
    ("harbor-bakery", "Harbor Bakery", "active", true),
    ("northfield-dental", "Northfield Dental", "active", true),
    ("cedar-row-studio", "Cedar Row Studio", "active", true),
    ("maple-lane-books", "Maple Lane Books", "suspended", true),
    ("summit-physio", "Summit Physio", "inactive", true),
    ("riverside-garage", "Riverside Garage", "blocked", true),
    ("kettle-and-vine", "Kettle and Vine", "inactive", false),
    ("legacy-import", "Old import", "inactive", false),
    (
        "the-very-long-cooperative-of-independent-allotment-gardeners",
        "The Very Long and Entirely Invented Cooperative of Independent Allotment Gardeners, \
         Beekeepers and Seed Savers of the Upper Valley",
        "active",
        true,
    ),
];

/// These have bookings switched on after their migrations ran, so some are left to run.
const BEHIND: [&str; 2] = ["northfield-dental", "sample-shop-004"];
/// These have bookings from the start.
const BOOKINGS: [&str; 2] = ["harbor-bakery", "cedar-row-studio"];
/// These got their default data.
const SEEDED: [&str; 3] = ["harbor-bakery", "cedar-row-studio", "sample-shop-000"];

/// Writes all tenants and returns those that have a database file.
pub(super) async fn seed(base: &Path, extra: u32) -> Vec<String> {
    let store = resolve::<dyn TenantModuleStore>().await.expect("a store");
    let saved = store.save_rules(&rules(), "demo-owner", 0).await;
    assert!(saved.expect("saves the rules"));
    let mut tenants: Vec<(String, String, &str, bool)> = TENANTS
        .iter()
        .map(|(id, name, status, file)| ((*id).to_owned(), (*name).to_owned(), *status, *file))
        .collect();
    for n in 0..extra {
        let id = format!("sample-shop-{n:03}");
        tenants.push((id, format!("Sample Shop {n:03}"), "active", true));
    }
    let mut files = Vec::new();
    for (id, name, status, has_file) in tenants {
        registry_rows(&id, &name, status, has_file).await;
        let tenant = TenantId::new(id.as_str()).expect("an id");
        // Every third sample shop books visits too.
        let books = BOOKINGS.contains(&id.as_str())
            || id
                .strip_prefix("sample-shop-")
                .and_then(|n| n.parse::<u32>().ok())
                .is_some_and(|n| n % 3 == 0);
        let mut modules = vec!["invoicing".to_owned()];
        if books && !BEHIND.contains(&id.as_str()) {
            modules.push("bookings".to_owned());
        }
        let stored = store.insert(&tenant, &modules, "demo-owner").await;
        stored.expect("stores the modules");
        if !has_file {
            continue;
        }
        create_file(base, &tenant).await;
        migrate(&id).await;
        fill(base, &tenant).await;
        if BEHIND.contains(&id.as_str()) {
            let change = Change::On("bookings".to_owned());
            let done = store.change(&tenant, &change, "demo-owner").await;
            done.expect("switches bookings on");
        }
        if SEEDED.contains(&id.as_str()) {
            let done = seed_tenant(&id, None, &StopFlag::default()).await;
            assert!(done.is_ok(), "default data for {id}");
        }
        files.push(id);
    }
    files
}

async fn registry_rows(id: &str, name: &str, status: &str, has_database: bool) {
    let conn = central();
    let mut row = Values::new()
        .set("id", id)
        .set("name", name)
        .set("status", status);
    // The old import has no database of its own.
    if has_database || id != "legacy-import" {
        row = row
            .set("database", database(id))
            .set("database_mode", "dedicated");
    }
    conn.table("tenants").insert(row).await.expect("a tenant");
    // Chrome finds every name below localhost on this computer.
    let domain = format!("{id}.localhost");
    let row = Values::new().set("domain", domain).set("tenant_id", id);
    conn.table("domains").insert(row).await.expect("a domain");
}

fn file_options(base: &Path, tenant: &TenantId) -> SqliteOptions {
    let directory = SqliteDirectory::new(base).expect("a directory");
    let database = DatabaseName::new(database(tenant.as_str())).expect("a name");
    let file = TenantFile::for_tenant(&directory, tenant, &database).expect("a path");
    SqliteOptions::new().filename(file.path())
}

async fn create_file(base: &Path, tenant: &TenantId) {
    let folder = TenantFolders::new(base.to_path_buf()).database(tenant);
    std::fs::create_dir_all(folder).expect("a folder");
    let options = file_options(base, tenant).create_if_missing(true);
    let connection = db::manager()
        .connect(ConnectionConfig::sqlite(options))
        .expect("connects");
    connection
        .query("SELECT 1")
        .statement()
        .await
        .expect("opens");
    connection.close().await;
}

/// Runs what the tenant's modules ask for, as `tenant:migrate` does.
async fn migrate(id: &str) {
    let backend = resolve::<dyn TenancyBackend>().await.expect("a backend");
    let target = Target::Tenant(id.to_owned());
    let expected = backend.expected_migrations(&target).await.expect("the set");
    let done = backend.apply_migrations(&target, &expected).await;
    done.expect("migrates");
}

/// A few customers and orders.
async fn fill(base: &Path, tenant: &TenantId) {
    let connection = db::manager()
        .connect(ConnectionConfig::sqlite(file_options(base, tenant)))
        .expect("connects");
    for statement in [
        "INSERT INTO customers (name, email) VALUES ('Sample One', 'one@example.com'), \
         ('Sample Two', 'two@example.com'), ('Sample Three', 'three@example.com')",
        "INSERT INTO orders (customer_id, total) VALUES (1, 1200), (1, 450), (2, 980), (3, 75)",
    ] {
        connection.query(statement).statement().await.expect("runs");
    }
    connection.close().await;
}

/// Heading colour and a section of their own; the others say welcome.
const HOMEPAGES: [(&str, &str, &str, &str); 2] = [
    (
        "harbor-bakery",
        "#8a3b12",
        "Opening hours",
        "Tuesday to Saturday, 7 to 15.",
    ),
    (
        "cedar-row-studio",
        "#1f5f4a",
        "Lessons",
        "Pottery for beginners on Thursday evenings.",
    ),
];

/// Saves and turns on the homepage of every active tenant, so its domain opens a page.
pub(super) async fn homepages() {
    let active = central()
        .table("tenants")
        .select(["id"])
        .filter(col("status").eq("active"))
        .get::<(String,)>()
        .await
        .expect("reads");
    let store = homepage::central();
    for (id,) in active {
        let own = HOMEPAGES.iter().find(|(tenant, ..)| *tenant == id);
        let (_, colour, heading, body) =
            own.unwrap_or(&("", "#1f3a5f", "Welcome", "This is a made-up tenant."));
        let record = store.read(&id).await.expect("reads").expect("the tenant");
        let mut draft = record.draft;
        draft.primary = (*colour).to_owned();
        draft.sections = vec![SectionText {
            heading: (*heading).to_owned(),
            body: (*body).to_owned(),
        }];
        let saved = store.save(&id, record.revision, &draft).await;
        assert!(matches!(saved.expect("saves"), Saved::Yes), "{id}");
        store.switch(&id, true).await.expect("turns it on");
    }
}
