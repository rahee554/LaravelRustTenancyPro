use super::*;

fn central() -> CentralDomains {
    CentralDomains::parse(["admin.example.com"]).unwrap()
}

#[test]
fn host_kind_is_exact_and_fails_closed() {
    let c = central();
    assert_eq!(
        HostKind::of(&c, "Admin.Example.com:8080"),
        HostKind::Central
    );
    assert_eq!(HostKind::of(&c, "www.admin.example.com"), HostKind::Other);
    assert_eq!(HostKind::of(&c, "not a host"), HostKind::Other);
}

#[test]
fn universal_marker_needs_a_reason() {
    assert_eq!(
        UniversalMarker::new(UniversalRule::NoData, "  "),
        Err(MarkerError::EmptyReason)
    );
    let m = UniversalMarker::new(UniversalRule::NoData, "public status page").unwrap();
    assert_eq!(m.rule(), UniversalRule::NoData);
    assert_eq!(m.reason(), "public status page");
}

#[cfg(feature = "laravel")]
#[test]
fn universal_group_refuses_a_marker_for_another_rule() {
    let mut router = laravel::routing::Router::default();
    let split = UniversalMarker::new(UniversalRule::HostSplit, "shared login").unwrap();
    let ran = std::cell::Cell::new(false);
    assert_eq!(
        universal_no_data(&mut router, &split, |_| ran.set(true)),
        Err(RouteGroupError::MarkerMismatch)
    );
    assert!(!ran.get(), "nothing is registered on refusal");
    let none = UniversalMarker::new(UniversalRule::NoData, "status page").unwrap();
    universal_no_data(&mut router, &none, |_| ran.set(true)).unwrap();
    assert!(ran.get());
}

#[cfg(feature = "laravel")]
#[test]
fn central_only_needs_a_central_domain() {
    let mut router = laravel::routing::Router::default();
    let none = CentralDomains::default();
    assert_eq!(
        central_only(&mut router, &none, |_| {}),
        Err(RouteGroupError::NoCentralDomains)
    );
    let counter = std::cell::Cell::new(0);
    central_only(&mut router, &central(), |_| counter.set(counter.get() + 1)).unwrap();
    assert_eq!(counter.get(), 1);
}
