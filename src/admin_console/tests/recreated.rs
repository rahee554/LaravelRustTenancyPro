//! A tenant that is dropped and created again with the same id takes nothing over.

use laravel::cache;
use laravel::context::{Context, add_hidden};
use laravel::db::{Values, col};
use laravel::time::ToSpan as _;
use laravel_core::context::Internals as _;

use super::sqlite_tenants::{application_with, port};
use super::{Scratch, central};
use crate::cache::{RepositoryBackend, TenantCache};
use crate::maintenance::{MaintenanceCache, MaintenanceScope, MaintenanceState};
use crate::ops::admin::{AdminError, TenantAdmin, create_tenant, drop_tenant};
use crate::queue::TENANT_MARKER;
use crate::secret::Secret;
use crate::tenant::TenantId;

const CACHE: [(&str, &str); 2] = [
    ("CACHE_STORE", "tenant"),
    ("TENANCY_PRO_CACHE_BACKEND", "memory"),
];

/// Every central table that names a tenant without a foreign key, but for the history.
const TABLES: [&str; 6] = [
    "tenancy_error_log",
    "tenancy_admin_facts",
    "tenancy_admin_suspensions",
    "tenancy_admin_deletions",
    "tenancy_admin_sizes",
    "tenancy_admin_size_latest",
];

fn id(id: &str) -> TenantId {
    TenantId::new(id).expect("an id")
}

async fn create(admin: &dyn TenantAdmin, id: &str) -> Result<TenantId, AdminError> {
    let (domain, database) = (format!("{id}.example"), format!("tenant_{id}"));
    create_tenant(admin, id, &domain, &database, None, None, Secret::new("")).await
}

async fn inside<F: Future>(tenant: &str, work: F) -> F::Output {
    let context = Context::current().expect("in an application").fresh();
    context
        .scope(async {
            add_hidden(TENANT_MARKER, tenant);
            work.await
        })
        .await
}

/// Writes one row about `tenant` into `table`, whatever its columns are.
async fn note(table: &str, tenant: &str) {
    let ask = format!("SELECT name, type FROM pragma_table_info('{table}')");
    let columns = central().query(laravel::db::AssertSqlSafe(ask));
    let columns: Vec<(String, String)> = columns.select_as().await.expect("the columns");
    assert!(!columns.is_empty(), "{table} exists");
    let mut row = Values::new();
    for (name, kind) in &columns {
        row = match name.as_str() {
            "id" if kind.to_uppercase().contains("INT") => row,
            "tenant_id" => row.set("tenant_id", tenant),
            _ if kind.to_uppercase().contains("INT") => row.set(name.clone(), 1_i64),
            _ => row.set(name.clone(), format!("{tenant}-{name}")),
        };
    }
    central().table(table).insert(row).await.expect(table);
}

async fn rows(table: &str, tenant: &str) -> u64 {
    let own = central().table(table).filter(col("tenant_id").eq(tenant));
    own.count().await.expect(table)
}

async fn sign_in(selector: &str, tenant: &str, used: bool) {
    let row = Values::new()
        .set("selector", selector)
        .set("tenant_id", tenant)
        .set("consumed_at", used.then_some(1_i64));
    let table = central().table("tenancy_sign_ins");
    table.insert(row).await.expect("a sign-in");
}

/// `(selector, ended_by)` of what is recorded for `tenant`.
async fn sign_ins(tenant: &str) -> Vec<(String, Option<String>)> {
    let own = central()
        .table("tenancy_sign_ins")
        .filter(col("tenant_id").eq(tenant));
    own.select(["selector", "ended_by"])
        .get()
        .await
        .expect("reads")
}

#[laravel::test]
async fn a_tenant_created_again_takes_nothing_over_from_the_earlier_one() {
    let (_scratch, _world, app) = application_with(&CACHE).await;
    app.scope(async || {
        let port = port().await;
        let admin = port.admin();
        // The first creates run without this table, as in an application without sign-in links.
        create(admin, "acme").await.expect("creates");
        create(admin, "other").await.expect("creates");
        central()
            .query(
                "CREATE TABLE tenancy_sign_ins (selector TEXT, tenant_id TEXT, \
                 consumed_at INTEGER, ended_at INTEGER, ended_by TEXT)",
            )
            .statement()
            .await
            .expect("the table");

        let shared = RepositoryBackend::new(cache::store("memory").expect("a store"));
        let maintenance = laravel::resolve::<MaintenanceCache>().await.expect("there");
        let get = || cache::get::<String>("k");
        let lock = || cache::lock("job", 1.hour()).expect("a lock");
        let state = MaintenanceState::new(Some("Old message".into()), None, 1).expect("valid");
        for tenant in ["acme", "other"] {
            inside(tenant, cache::put("k", tenant, 1.hour()))
                .await
                .expect("puts");
            assert!(inside(tenant, lock().acquire()).await.expect("locks"));
            let own = id(tenant);
            let own_cache = TenantCache::for_id(&shared, &own);
            let hour = std::time::Duration::from_secs(3600);
            own_cache
                .put("k", tenant.to_owned(), hour)
                .await
                .expect("puts");
            let scope = MaintenanceScope::Tenant(own.clone());
            maintenance.store().put(&scope, &state).await.expect("puts");
        }
        let all = MaintenanceScope::AllTenants;
        maintenance.store().put(&all, &state).await.expect("puts");
        maintenance.invalidate();

        drop_tenant(admin, "acme", Some("acme"))
            .await
            .expect("drops");
        // After the drop: what clears some of these on a drop only logs when it fails.
        for tenant in ["acme", "other"] {
            for table in TABLES {
                note(table, tenant).await;
            }
            sign_in("unused", tenant, false).await;
            sign_in("used", tenant, true).await;
        }
        // Loaded before the create, so it also has to forget it.
        let before = maintenance.snapshot().await.expect("loads");
        assert!(before.get(&MaintenanceScope::Tenant(id("acme"))).is_some());

        create(admin, "acme").await.expect("creates again");

        let old = inside("acme", get()).await.expect("reads");
        assert_eq!(old, None, "the cache");
        assert!(inside("acme", lock().acquire()).await.expect("locks"));
        let acme = id("acme");
        let old = TenantCache::for_id(&shared, &acme).get("k").await;
        assert_eq!(old.expect("reads"), None, "a TenantCache");
        let after = maintenance.snapshot().await.expect("loads");
        assert!(after.get(&MaintenanceScope::Tenant(acme)).is_none());
        for table in TABLES {
            assert_eq!(rows(table, "acme").await, 0, "{table}");
        }
        let ended = Some("tenant created again".to_owned());
        assert_eq!(sign_ins("acme").await, [("used".to_owned(), ended)]);

        // Nobody else lost anything.
        let other = id("other");
        assert_eq!(
            inside("other", get()).await.expect("reads").as_deref(),
            Some("other")
        );
        assert!(inside("other", lock().is_locked()).await.expect("reads"));
        let kept = TenantCache::for_id(&shared, &other).get("k").await;
        assert_eq!(kept.expect("reads").as_deref(), Some("other"));
        assert!(after.get(&MaintenanceScope::Tenant(other)).is_some());
        assert!(after.get(&all).is_some());
        for table in TABLES {
            assert_eq!(rows(table, "other").await, 1, "{table}");
        }
        assert_eq!(sign_ins("other").await.len(), 2);
        assert!(sign_ins("other").await.iter().all(|(_, by)| by.is_none()));
    })
    .await;
}

/// Without the cache nobody can say what the new tenant would read, so there is none.
#[laravel::test]
async fn without_the_cache_store_no_tenant_is_created() {
    // The table `cache` does not exist, so every use of the store fails.
    let env = [CACHE[0], ("TENANCY_PRO_CACHE_BACKEND", "database")];
    let (_scratch, world, app): (Scratch, _, _) = application_with(&env).await;
    app.scope(async || {
        let port = port().await;
        let admin = port.admin();
        let error = create(admin, "acme").await.expect_err("refused");
        let words = error.to_string();
        assert!(words.contains("is the cache store reachable"), "{words}");
        assert_eq!(admin.find(&id("acme")).await, Ok(None), "undone");
        let file = super::world_create::file(&world.base, &id("acme"));
        assert!(!file.exists(), "undone");
    })
    .await;
}

/// A maintenance entry that cannot be removed would close the new tenant with the old message.
#[laravel::test]
async fn without_the_central_rows_no_tenant_is_created() {
    let (_scratch, _world, app) = application_with(&[]).await;
    app.scope(async || {
        let port = port().await;
        let admin = port.admin();
        for (table, column) in [
            ("tenancy_maintenance", "scope"),
            ("tenancy_error_log", "tenant_id"),
        ] {
            let row = match column {
                "scope" => {
                    format!("INSERT INTO {table} (scope, started_at) VALUES ('tenant:acme', 1)")
                }
                _ => {
                    note(table, "acme").await;
                    "SELECT 1".to_owned()
                }
            };
            let refuse = format!(
                "CREATE TRIGGER keep_{table} BEFORE DELETE ON {table} \
                 BEGIN SELECT RAISE(ABORT, 'kept'); END"
            );
            for sql in [row, refuse] {
                let query = central().query(laravel::db::AssertSqlSafe(sql));
                query.statement().await.expect("runs");
            }
            let error = create(admin, "acme")
                .await
                .expect_err("refused")
                .to_string();
            assert!(error.contains("earlier tenant with this id"), "{error}");
            assert_eq!(admin.find(&id("acme")).await, Ok(None), "undone");
            let sql = format!("DROP TRIGGER keep_{table}");
            let query = central().query(laravel::db::AssertSqlSafe(sql));
            query.statement().await.expect("runs");
        }
        create(admin, "acme").await.expect("creates");
    })
    .await;
}
