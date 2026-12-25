use super::*;

const PRIMARY: &str = "shop.acme.test";

fn acme() -> TenantId {
    TenantId::new("acme").expect("valid id")
}

fn domain(text: &str) -> Domain {
    Domain::parse(text).expect("valid domain")
}

fn set(all: &[&str], primary: Option<&str>) -> DomainSet {
    DomainSet {
        all: all.iter().map(|d| (*d).to_owned()).collect(),
        primary: primary.map(str::to_owned),
    }
}

fn rules() -> DomainRules {
    let central = CentralDomains::parse(["admin.example.test"]).expect("valid");
    DomainRules::new(central, vec![domain("example.test")])
}

fn redirect(set: &DomainSet, method: &str, host: &str, path: &str) -> Option<String> {
    let request = RedirectRequest {
        method,
        host,
        https: true,
        path_and_query: path,
    };
    rules().redirect_location(&acme(), set, &AppUrl::default(), &request)
}

/// Every method, host and primary combination: only `GET`/`HEAD` on a secondary stored domain
/// with a usable primary redirects, and always to that primary.
#[test]
fn only_get_and_head_on_a_secondary_domain_redirect() {
    let methods = [
        "GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "TRACE", "CONNECT", "get", "",
    ];
    let secondary = ["www.acme.test", "WWW.ACME.TEST", "www.acme.test."];
    let others = [
        PRIMARY,
        "SHOP.acme.test",
        "globex.test",
        "evil.test",
        "admin.example.test",
        "example.test",
        "",
        "a@b",
        "www.acme.test/evil",
    ];
    let primaries = [
        (None, false),
        (Some(PRIMARY), true),
        (Some("admin.example.test"), false),
        (Some("globex.example.test"), false),
        (Some("unlisted.test"), false),
        (Some("bad host"), false),
    ];
    for (primary, usable) in primaries {
        let mut all = vec!["www.acme.test", PRIMARY];
        // A central or reserved row is unusable even when it is stored.
        all.extend(["admin.example.test", "globex.example.test"]);
        let stored = set(&all, primary);
        for method in methods {
            for host in secondary.iter().chain(&others) {
                let expected =
                    usable && matches!(method, "GET" | "HEAD") && secondary.contains(host);
                let got = redirect(&stored, method, host, "/a?b=1");
                assert_eq!(
                    got,
                    expected.then(|| format!("https://{PRIMARY}/a?b=1")),
                    "{primary:?} {method} {host}"
                );
            }
        }
    }
}

#[test]
fn hostile_paths_never_change_the_target_host() {
    let stored = set(&["www.acme.test", PRIMARY], Some(PRIMARY));
    let kept = [
        "/",
        "//evil.test",
        "//evil.test/x",
        "///evil.test",
        "/\\evil.test",
        "/\\/evil.test",
        "/%2F%2Fevil.test",
        "/%2fevil.test",
        "/%5Cevil.test",
        "/@evil.test",
        "/:@evil.test",
        "/.evil.test",
        "/?next=//evil.test",
        "/a?u=https://evil.test/&x=%0d%0a",
        "/%00",
    ];
    for path in kept {
        let location = redirect(&stored, "GET", "www.acme.test", path).expect(path);
        assert_eq!(location, format!("https://{PRIMARY}{path}"));
        let rest = location.strip_prefix("https://").expect("absolute");
        let authority = rest.split(['/', '\\', '?', '#']).next();
        assert_eq!(authority, Some(PRIMARY), "{path}");
        // The target is the primary, so following it does not redirect again.
        assert_eq!(redirect(&stored, "GET", PRIMARY, path), None);
    }
    for path in [
        "",
        "*",
        "evil.test",
        ".evil.test",
        "@evil.test",
        ":1@evil.test",
        "\\evil.test",
        "https://evil.test/",
        "/a b",
        "/a\r\nSet-Cookie: x",
        "/a\u{7f}",
        "/a\0",
    ] {
        assert_eq!(
            redirect(&stored, "GET", "www.acme.test", path),
            None,
            "{path:?}"
        );
    }
}

#[test]
fn the_scheme_and_port_come_from_the_request_scheme_and_app_url() {
    let stored = set(&["www.acme.test", PRIMARY], Some(PRIMARY));
    let cases = [
        (
            "http://localhost:8000",
            false,
            "http://shop.acme.test:8000/",
        ),
        ("http://localhost:8000", true, "https://shop.acme.test/"),
        ("http://localhost:80", false, "http://shop.acme.test/"),
        ("https://central.test", false, "https://shop.acme.test/"),
        (
            "https://central.test:8443/x",
            false,
            "https://shop.acme.test:8443/",
        ),
        ("not a url", false, "http://shop.acme.test/"),
    ];
    for (app_url, https, expected) in cases {
        let request = RedirectRequest {
            method: "GET",
            host: "www.acme.test",
            https,
            path_and_query: "/",
        };
        let got = rules().redirect_location(&acme(), &stored, &AppUrl::parse(app_url), &request);
        assert_eq!(got.as_deref(), Some(expected), "{app_url} {https}");
    }
}

#[test]
fn central_base_and_other_tenants_subdomains_are_refused() {
    let cases = [
        ("admin.example.test", Err(UrlError::CentralDomain)),
        ("example.test", Err(UrlError::CentralDomain)),
        ("acme.example.test", Ok(())),
        ("globex.example.test", Err(UrlError::Reserved)),
        ("www.example.test", Err(UrlError::Reserved)),
        ("x.acme.example.test", Err(UrlError::Reserved)),
        ("evil-example.test", Ok(())),
        ("acme.test", Ok(())),
    ];
    for (text, expected) in cases {
        assert_eq!(rules().check(&acme(), &domain(text)), expected, "{text}");
    }
    let none = DomainRules::default();
    assert_eq!(none.check(&acme(), &domain("globex.example.test")), Ok(()));
}

#[test]
fn the_url_host_is_never_a_guess() {
    let host = |all: &[&str], primary| rules().url_host(&acme(), &set(all, primary));
    assert_eq!(
        host(&["a.test", "b.test"], Some("b.test")),
        Ok(domain("b.test"))
    );
    assert_eq!(host(&["a.test"], None), Ok(domain("a.test")));
    assert_eq!(host(&[], None), Ok(domain("acme.example.test")));
    assert_eq!(host(&["a.test", "b.test"], None), Err(UrlError::NoPrimary));
    assert_eq!(
        host(&["a.test"], Some("b.test")),
        Err(UrlError::UnusableDomain)
    );
    assert_eq!(
        host(&["admin.example.test"], None),
        Err(UrlError::UnusableDomain)
    );
    assert_eq!(
        DomainRules::default().url_host(&acme(), &DomainSet::default()),
        Err(UrlError::NoDomain)
    );
}
