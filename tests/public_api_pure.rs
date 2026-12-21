//! Public-API tests for the pure (framework-free) modules: identifiers, modules, visibility, routes.

use laravel_rust_tenancy_pro::identifiers::{quoted_identifier, validate_identifier};
use laravel_rust_tenancy_pro::visibility::is_visible;
use laravel_rust_tenancy_pro::{
    CORE, CentralDomains, HostKind, ModuleCatalog, ModuleError, ModuleSpec, TenantModules,
};

fn catalog() -> ModuleCatalog {
    ModuleCatalog::new([
        ModuleSpec::new("sales")
            .unwrap()
            .requires("inventory")
            .unwrap(),
        ModuleSpec::new("inventory").unwrap(),
    ])
    .unwrap()
}

#[test]
fn identifiers_accept_safe_names_and_refuse_quotes() {
    assert_eq!(validate_identifier("tenant_acme"), Ok("tenant_acme"));
    assert!(validate_identifier("a\"b").is_err());
    assert!(quoted_identifier("tenant_acme").is_ok());
    assert!(quoted_identifier("bad`name").is_err());
}

#[test]
fn modules_resolve_in_dependency_order_with_core_first() {
    let order = catalog().resolve(["sales"]).unwrap();
    assert_eq!(order, vec![CORE, "inventory", "sales"]);
}

#[test]
fn modules_refuse_disabling_a_required_module() {
    let cat = catalog();
    let mut tenant = TenantModules::from_selection(&cat, ["sales"]).unwrap();
    assert!(matches!(
        tenant.disable(&cat, "inventory"),
        Err(ModuleError::StillRequired { .. })
    ));
    assert!(tenant.disable(&cat, "sales").unwrap());
    assert!(tenant.disable(&cat, "inventory").unwrap());
}

#[test]
fn visibility_hides_modules_the_tenant_lacks_and_fails_closed() {
    let cat = catalog();
    let tenant = TenantModules::from_selection(&cat, ["inventory"]).unwrap();
    assert!(is_visible(Some(&tenant), "inventory"));
    assert!(!is_visible(Some(&tenant), "sales"));
    assert!(!is_visible(None, "sales"));
}

#[test]
fn routes_classify_hosts_exactly() {
    let central = CentralDomains::parse(["admin.example.com"]).unwrap();
    assert_eq!(
        HostKind::of(&central, "Admin.Example.com:8080"),
        HostKind::Central
    );
    assert_eq!(HostKind::of(&central, "acme.example.com"), HostKind::Other);
}
