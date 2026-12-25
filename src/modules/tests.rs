use super::*;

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

#[test]
fn core_is_added_automatically() {
    let catalog = ModuleCatalog::new([spec("inventory", &[])]).unwrap();
    assert!(catalog.contains(CORE));
}

#[test]
fn rejects_bad_keys() {
    assert!(ModuleSpec::new("").is_err());
    assert!(ModuleSpec::new("Sales").is_err());
    assert!(ModuleSpec::new("-sales").is_err());
    assert!(ModuleSpec::new("sales.orders").is_err());
    assert!(ModuleSpec::new("a".repeat(65)).is_err());
    assert!(ModuleSpec::new("sales_v2-x").is_ok());
}

#[test]
fn rejects_duplicates_and_unknown_dependencies() {
    let dup = ModuleCatalog::new([spec("sales", &[]), spec("sales", &[])]);
    assert_eq!(dup.unwrap_err(), ModuleError::DuplicateKey("sales".into()));

    let missing = ModuleCatalog::new([spec("sales", &["inventory"])]);
    assert_eq!(
        missing.unwrap_err(),
        ModuleError::UnknownDependency {
            module: "sales".into(),
            requires: "inventory".into()
        }
    );
}

#[test]
fn rejects_cycles_with_the_loop_in_the_message() {
    let err =
        ModuleCatalog::new([spec("a", &["b"]), spec("b", &["c"]), spec("c", &["a"])]).unwrap_err();
    match err {
        ModuleError::Cycle(cycle) => {
            assert_eq!(cycle.first(), cycle.last());
            assert!(cycle.len() >= 3);
        }
        other => panic!("expected cycle, got {other:?}"),
    }
}

#[test]
fn resolve_pulls_dependencies_in_order() {
    let catalog = erp();
    let order = catalog.resolve(["pos"]).unwrap();
    assert_eq!(order, vec!["core", "inventory", "sales", "pos"]);
}

#[test]
fn clothing_store_never_sees_electronics_modules() {
    let catalog = erp();
    let clothing = TenantModules::from_selection(&catalog, ["clothing-sizes", "pos"]).unwrap();
    assert!(clothing.allows("clothing-sizes"));
    assert!(clothing.allows("pos"));
    assert!(
        !clothing.allows("serials"),
        "electronics-only module must stay hidden"
    );
    assert!(!clothing.allows("accounting"));
}

#[test]
fn electronics_store_gets_serials_not_sizes() {
    let catalog = erp();
    let electronics = TenantModules::from_selection(&catalog, ["serials"]).unwrap();
    assert!(electronics.allows("serials"));
    assert!(!electronics.allows("clothing-sizes"));
    assert!(!electronics.allows("pos"));
}

#[test]
fn unknown_module_is_rejected_not_ignored() {
    let catalog = erp();
    let err = TenantModules::from_selection(&catalog, ["payroll"]).unwrap_err();
    assert_eq!(err, ModuleError::UnknownModule("payroll".into()));
}

#[test]
fn enable_adds_closure_and_reports_only_new_keys() {
    let catalog = erp();
    let mut tenant = TenantModules::core_only();
    let added = tenant.enable(&catalog, "pos").unwrap();
    assert_eq!(added, vec!["inventory", "sales", "pos"]);
    let again = tenant.enable(&catalog, "pos").unwrap();
    assert!(again.is_empty(), "already enabled: nothing new to migrate");
}

#[test]
fn cannot_disable_module_still_needed() {
    let catalog = erp();
    let mut tenant = TenantModules::from_selection(&catalog, ["pos"]).unwrap();
    let err = tenant.disable(&catalog, "sales").unwrap_err();
    assert_eq!(
        err,
        ModuleError::StillRequired {
            module: "sales".into(),
            by: "pos".into()
        }
    );
    assert!(
        tenant.allows("sales"),
        "failed disable must not change the set"
    );
}

#[test]
fn disable_leaf_module_and_core_is_protected() {
    let catalog = erp();
    let mut tenant = TenantModules::from_selection(&catalog, ["pos"]).unwrap();
    assert!(tenant.disable(&catalog, "pos").unwrap());
    assert!(!tenant.allows("pos"));
    assert!(!tenant.disable(&catalog, CORE).unwrap());
    assert!(tenant.allows(CORE));
}

#[test]
fn migration_order_is_stable_for_the_same_set() {
    let catalog = erp();
    let a = TenantModules::from_selection(&catalog, ["pos", "serials"]).unwrap();
    let b = TenantModules::from_selection(&catalog, ["serials", "pos"]).unwrap();
    assert_eq!(
        a.in_migration_order(&catalog).unwrap(),
        b.in_migration_order(&catalog).unwrap()
    );
}

#[test]
fn the_default_set_has_core_and_refused_keys_are_escaped_in_messages() {
    assert_eq!(TenantModules::default(), TenantModules::core_only());
    let invalid = ModuleSpec::new("a\nERROR forged").unwrap_err();
    let unknown = TenantModules::from_selection(&erp(), ["a\nERROR forged"]).unwrap_err();
    for err in [invalid, unknown] {
        assert!(!err.to_string().contains('\n'), "{err}");
    }
}
