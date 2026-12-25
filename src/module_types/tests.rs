//! What a type gives, what an exception changes, and that nothing is ever turned off.

use super::*;
use crate::module_rules::Start;
use crate::modules::ModuleSpec;

/// `sales` and `pharmacy` need `stock`; `log` is for every tenant.
fn catalog() -> ModuleCatalog {
    let spec = |key: &str| ModuleSpec::new(key).expect("a key");
    let types = TenantTypes::new([
        ("shop", TenantType::new(["sales"]).label("Shop")),
        ("pharmacy", TenantType::new(["sales", "pharmacy"])),
        ("workshop", TenantType::new(["repairs"])),
    ]);
    ModuleCatalog::new([
        spec("stock"),
        spec("sales").requires("stock").expect("a key"),
        spec("pharmacy").requires("stock").expect("a key"),
        spec("repairs"),
        spec("log"),
    ])
    .and_then(|catalog| catalog.with_types(types?))
    .expect("a catalog")
}

fn rules() -> Rules {
    Rules::new([("log".to_owned(), Start::Always)])
}

fn keys(list: &[&str]) -> Vec<String> {
    list.iter().map(|key| (*key).to_owned()).collect()
}

fn profile(type_key: Option<&str>, off: &[&str]) -> TenantProfile {
    TenantProfile {
        type_key: type_key.map(str::to_owned),
        off: off.iter().map(|key| (*key).to_owned()).collect(),
    }
}

fn view(profile: &TenantProfile, stored: &[&str]) -> TypeView {
    compare(&catalog(), &rules(), profile, &keys(stored)).expect("a view")
}

fn change(profile: &TenantProfile, stored: &[&str], order: &TypeOrder) -> TypeChange {
    decide_type(&catalog(), &rules(), profile, &keys(stored), order).expect("a change")
}

fn order(type_key: &str) -> TypeOrder {
    TypeOrder {
        type_key: type_key.to_owned(),
        ..TypeOrder::default()
    }
}

fn sorted(mut list: Vec<String>) -> Vec<String> {
    list.sort();
    list
}

#[test]
fn a_new_tenant_gets_its_type_the_rules_and_what_these_need() {
    let done = change(&TenantProfile::default(), &[], &order("shop"));
    assert_eq!(sorted(done.added), ["log", "sales", "stock"]);
    assert!(done.turned_off.is_empty() && done.lifted.is_empty());
}

#[test]
fn another_type_only_adds() {
    let done = change(
        &profile(Some("shop"), &[]),
        &["log", "sales", "stock"],
        &order("workshop"),
    );
    assert_eq!(done.added, ["repairs"]);
    assert!(done.turned_off.is_empty());
    let after = view(
        &profile(Some("workshop"), &[]),
        &["log", "sales", "stock", "repairs"],
    );
    assert_eq!(sorted(after.extra), ["sales", "stock"]);
    assert!(after.missing.is_empty());
}

#[test]
fn an_exception_wins_over_the_type_also_for_what_needs_it() {
    let seen = view(&profile(Some("pharmacy"), &["stock"]), &["log"]);
    assert!(seen.missing.is_empty(), "{seen:?}");
    let mut left = seen.left_off;
    left.sort();
    let pair = |key: &str| (key.to_owned(), "stock".to_owned());
    assert_eq!(left, [pair("pharmacy"), pair("sales"), pair("stock")]);
    // The same through a change of type.
    let done = change(&profile(None, &["stock"]), &[], &order("pharmacy"));
    assert_eq!(done.added, ["log"]);
}

#[test]
fn a_rule_for_every_tenant_wins_over_an_exception() {
    let seen = view(&profile(Some("shop"), &["log"]), &["sales", "stock"]);
    assert_eq!(seen.missing, ["log"]);
    assert!(seen.left_off.is_empty());
}

#[test]
fn a_tenant_without_a_type_lacks_only_what_every_tenant_has() {
    let seen = view(&profile(None, &[]), &["repairs"]);
    assert_eq!(seen.missing, ["log"]);
    assert!(seen.extra.is_empty(), "{seen:?}");
}

#[test]
fn chosen_modules_are_exact_and_the_rest_of_the_type_is_an_exception() {
    let chosen = |modules: &[&str]| TypeOrder {
        modules: Some(keys(modules)),
        ..order("pharmacy")
    };
    let done = change(
        &TenantProfile::default(),
        &[],
        &chosen(&["repairs", "sales"]),
    );
    assert_eq!(sorted(done.added), ["log", "repairs", "sales", "stock"]);
    assert_eq!(done.turned_off, ["pharmacy"]);
    let again = change(&profile(None, &["pharmacy"]), &[], &chosen(&["pharmacy"]));
    assert_eq!(again.lifted, ["pharmacy"]);
    assert_eq!(again.turned_off, ["sales"]);
}

#[test]
fn a_plan_that_is_no_longer_true_changes_nothing() {
    let shown = |modules: &[&str]| TypeOrder {
        expected: Some(keys(modules)),
        ..order("workshop")
    };
    let decide = |order: &TypeOrder| {
        decide_type(
            &catalog(),
            &rules(),
            &profile(None, &[]),
            &keys(&["log"]),
            order,
        )
    };
    assert_eq!(
        decide(&shown(&["repairs"])).expect("allowed").added,
        ["repairs"]
    );
    for wrong in [&[][..], &["repairs", "sales"]] {
        assert_eq!(
            decide(&shown(wrong)),
            Err(Refusal::PlanChanged),
            "{wrong:?}"
        );
    }
}

#[test]
fn a_lost_module_and_an_unknown_type_are_refused() {
    let decide = |stored: &[&str], order: &TypeOrder| {
        decide_type(
            &catalog(),
            &rules(),
            &TenantProfile::default(),
            &keys(stored),
            order,
        )
    };
    let lost = ModuleError::UnknownModule("old".to_owned());
    assert_eq!(decide(&["old"], &order("shop")), Err(lost.into()));
    for key in ["", "Shop", "nope", "shop' OR 1=1", "<b>"] {
        let refused = decide(&[], &order(key));
        assert_eq!(refused, Err(Refusal::UnknownType(key.to_owned())));
    }
    assert_eq!(view(&profile(Some("shop"), &[]), &["old"]).gone, ["old"]);
}

#[test]
fn a_type_names_modules_of_the_catalog_and_has_one_key() {
    let types = TenantTypes::new([("shop", TenantType::new(["nope"]))]).expect("types");
    let refused = catalog().with_types(types).expect_err("an unknown module");
    assert_eq!(refused, ModuleError::UnknownModule("nope".to_owned()));
    let twice = [("a", TenantType::default()), ("a", TenantType::default())];
    assert!(TenantTypes::new(twice).is_err());
    assert!(TenantTypes::new([("Not A Key", TenantType::default())]).is_err());
}

#[test]
fn the_reason_of_a_module_is_the_nearest_one() {
    let catalog = catalog();
    let on = TenantModules::from_selection(&catalog, ["sales", "repairs", "log"]).expect("modules");
    let reason = |module: &str| why(&catalog, &rules(), Some("shop"), &on, module);
    assert_eq!(reason("core"), Why::Core);
    assert_eq!(reason("log"), Why::EveryTenant);
    assert_eq!(reason("sales"), Why::Type);
    assert_eq!(reason("stock"), Why::NeededBy("sales".to_owned()));
    assert_eq!(reason("repairs"), Why::Own);
}
