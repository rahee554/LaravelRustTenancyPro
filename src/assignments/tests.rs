use super::*;
use crate::modules::{CORE, ModuleSpec};

fn spec(key: &str, requires: &[&str]) -> ModuleSpec {
    let mut s = ModuleSpec::new(key).unwrap();
    for r in requires {
        s = s.requires(*r).unwrap();
    }
    s
}

fn erp() -> ModuleCatalog {
    ModuleCatalog::new([
        spec("inventory", &[]),
        spec("sales", &["inventory"]),
        spec("pos", &["sales"]),
        spec("serials", &["inventory"]),
        spec("clothing-sizes", &["inventory"]),
        spec("accounting", &[]),
    ])
    .unwrap()
}
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

fn block_on<F: Future>(fut: F) -> F::Output {
    let mut fut = pin!(fut);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = fut.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

#[derive(Default)]
struct MemStore {
    rows: Mutex<Vec<(String, String, Option<String>)>>,
    fail: bool,
}

#[derive(Debug)]
struct Boom;
impl fmt::Display for Boom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("boom")
    }
}
impl std::error::Error for Boom {}

impl ModuleStore for MemStore {
    type Error = Boom;
    async fn load(&self, tenant: &TenantScope) -> Result<Vec<String>, Boom> {
        if self.fail {
            return Err(Boom);
        }
        let rows = self.rows.lock().unwrap();
        Ok(rows
            .iter()
            .filter(|r| r.0 == tenant.tenant_id().as_str())
            .map(|r| r.1.clone())
            .collect())
    }
    async fn insert(
        &self,
        tenant: &TenantScope,
        modules: &[String],
        by: Option<&str>,
    ) -> Result<(), Boom> {
        if self.fail {
            return Err(Boom);
        }
        let mut rows = self.rows.lock().unwrap();
        for m in modules {
            if !rows
                .iter()
                .any(|r| r.0 == tenant.tenant_id().as_str() && &r.1 == m)
            {
                rows.push((
                    tenant.tenant_id().as_str().into(),
                    m.clone(),
                    by.map(Into::into),
                ));
            }
        }
        Ok(())
    }
    async fn remove(&self, tenant: &TenantScope, module: &str) -> Result<(), Boom> {
        if self.fail {
            return Err(Boom);
        }
        self.rows
            .lock()
            .unwrap()
            .retain(|r| !(r.0 == tenant.tenant_id().as_str() && r.1 == module));
        Ok(())
    }
}

fn tid(id: &str) -> TenantScope {
    crate::scope::scope_for_tests(id)
}

fn keys(rows: &MemStore, tenant: &str) -> Vec<String> {
    let mut k: Vec<String> = rows
        .rows
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.0 == tenant)
        .map(|r| r.1.clone())
        .collect();
    k.sort();
    k
}

#[test]
fn load_builds_set_with_core_and_dependencies() {
    let store = MemStore::default();
    store
        .rows
        .lock()
        .unwrap()
        .push(("t1".into(), "pos".into(), None));
    let svc = ModuleAssignments::new(erp(), store);
    let m = block_on(svc.load(&tid("t1"))).unwrap();
    assert!(m.allows("core") && m.allows("inventory") && m.allows("sales") && m.allows("pos"));
    assert!(!m.allows("serials"));
    let other = block_on(svc.load(&tid("t2"))).unwrap();
    assert_eq!(other, TenantModules::core_only(), "no rows means core only");
}

#[test]
fn load_rejects_stored_key_missing_from_catalog() {
    let store = MemStore::default();
    store
        .rows
        .lock()
        .unwrap()
        .push(("t1".into(), "payroll".into(), None));
    let svc = ModuleAssignments::new(erp(), store);
    let err = block_on(svc.load(&tid("t1"))).unwrap_err();
    assert!(matches!(
        err,
        AssignmentError::Module(ModuleError::UnknownModule(ref k)) if k == "payroll"
    ));
}

#[test]
fn enable_persists_closure_without_core_and_records_actor() {
    let svc = ModuleAssignments::new(erp(), MemStore::default());
    let added = block_on(svc.enable(&tid("t1"), "pos", Some("admin-1"))).unwrap();
    assert_eq!(added, vec!["inventory", "sales", "pos"]);
    assert_eq!(keys(&svc.store, "t1"), vec!["inventory", "pos", "sales"]);
    assert!(
        svc.store
            .rows
            .lock()
            .unwrap()
            .iter()
            .all(|r| r.2.as_deref() == Some("admin-1"))
    );
    assert!(
        block_on(svc.enable(&tid("t1"), "pos", None))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn enable_unknown_module_writes_nothing() {
    let svc = ModuleAssignments::new(erp(), MemStore::default());
    let err = block_on(svc.enable(&tid("t1"), "payroll", None)).unwrap_err();
    assert!(matches!(
        err,
        AssignmentError::Module(ModuleError::UnknownModule(_))
    ));
    assert!(keys(&svc.store, "t1").is_empty());
}

#[test]
fn disable_follows_catalog_rules_and_is_per_tenant() {
    let svc = ModuleAssignments::new(erp(), MemStore::default());
    block_on(svc.enable(&tid("t1"), "pos", None)).unwrap();
    block_on(svc.enable(&tid("t2"), "sales", None)).unwrap();

    let err = block_on(svc.disable(&tid("t1"), "sales")).unwrap_err();
    assert!(matches!(
        err,
        AssignmentError::Module(ModuleError::StillRequired { .. })
    ));
    assert_eq!(keys(&svc.store, "t1"), vec!["inventory", "pos", "sales"]);

    assert!(block_on(svc.disable(&tid("t1"), "pos")).unwrap());
    assert!(block_on(svc.disable(&tid("t1"), "sales")).unwrap());
    assert_eq!(keys(&svc.store, "t1"), vec!["inventory"]);
    assert_eq!(keys(&svc.store, "t2"), vec!["inventory", "sales"]);
    assert!(!block_on(svc.disable(&tid("t1"), CORE)).unwrap());
    assert!(
        !block_on(svc.disable(&tid("t1"), "pos")).unwrap(),
        "already off"
    );
}

#[test]
fn store_failure_is_reported_as_store_error() {
    let svc = ModuleAssignments::new(
        erp(),
        MemStore {
            fail: true,
            ..MemStore::default()
        },
    );
    let err = block_on(svc.enable(&tid("t1"), "pos", None)).unwrap_err();
    assert!(matches!(err, AssignmentError::Store(_)));
}
