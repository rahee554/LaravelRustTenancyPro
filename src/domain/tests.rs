use super::normalize::MAX_INPUT_LEN;
use super::*;

fn ok(input: &str) -> String {
    match Domain::parse(input) {
        Ok(d) => d.into_string(),
        Err(e) => panic!("expected {input:?} to parse, got {e:?}"),
    }
}

fn err(input: &str) -> DomainError {
    match Domain::parse(input) {
        Ok(d) => panic!("expected {input:?} to be rejected, got {d:?}"),
        Err(e) => e,
    }
}

#[test]
fn lowercases_uppercase_input() {
    assert_eq!(ok("Tenant.Example.COM"), "tenant.example.com");
    assert_eq!(ok("LOCALHOST"), "localhost");
}

#[test]
fn strips_trailing_dot() {
    assert_eq!(ok("tenant.example.com."), "tenant.example.com");
    assert_eq!(err("tenant.example.com.."), DomainError::InvalidLabel);
    assert_eq!(err("."), DomainError::InvalidLabel);
}

#[test]
fn strips_port() {
    assert_eq!(ok("tenant.example.com:8080"), "tenant.example.com");
    assert_eq!(ok("tenant.example.com:1"), "tenant.example.com");
    assert_eq!(ok("tenant.example.com:65535"), "tenant.example.com");
    assert_eq!(ok("Tenant.Example.com.:443"), "tenant.example.com");
}

#[test]
fn rejects_invalid_ports() {
    assert_eq!(err("a.com:"), DomainError::InvalidPort);
    assert_eq!(err("a.com:0"), DomainError::InvalidPort);
    assert_eq!(err("a.com:65536"), DomainError::InvalidPort);
    assert_eq!(err("a.com:123456"), DomainError::InvalidPort);
    assert_eq!(err("a.com:8o"), DomainError::InvalidPort);
    assert_eq!(err("a.com:-1"), DomainError::InvalidPort);
    assert_eq!(err("a.com:80:80"), DomainError::InvalidPort);
    // The trailing dot belongs before the port; after it, the port is not numeric.
    assert_eq!(err("a.com:80."), DomainError::InvalidPort);
    // `+` is never valid in a host, so the character scan rejects it before the port check.
    assert_eq!(err("a.com:+80"), DomainError::InvalidCharacter('+'));
    // The port is valid, but the host before it is empty.
    assert_eq!(err(":80"), DomainError::InvalidLabel);
}

#[test]
fn converts_idn_to_ascii() {
    assert_eq!(ok("bücher.de"), "xn--bcher-kva.de");
    assert_eq!(ok("BÜCHER.de"), "xn--bcher-kva.de");
    assert_eq!(ok("münchen.example.com:8443"), "xn--mnchen-3ya.example.com");
    // Already-ASCII punycode is accepted unchanged, so both forms map to the same key.
    assert_eq!(ok("xn--bcher-kva.de"), "xn--bcher-kva.de");
    assert_eq!(ok("XN--BCHER-KVA.DE"), "xn--bcher-kva.de");
}

#[test]
fn rejects_empty_input() {
    assert_eq!(err(""), DomainError::Empty);
}

#[test]
fn enforces_length_limits() {
    let label = "a".repeat(63);
    let max = format!("{label}.{label}.{label}.{}", "b".repeat(61));
    assert_eq!(max.len(), MAX_DOMAIN_LEN);
    assert_eq!(ok(&max), max);
    assert_eq!(ok(&format!("{max}.:443")), max);

    let too_long = format!("{label}.{label}.{label}.{}", "b".repeat(62));
    assert_eq!(too_long.len(), MAX_DOMAIN_LEN + 1);
    assert_eq!(err(&too_long), DomainError::TooLong);
    assert_eq!(err(&"a".repeat(10_000)), DomainError::TooLong);

    assert_eq!(
        err(&format!("{}.com", "a".repeat(64))),
        DomainError::InvalidLabel
    );
}

#[test]
fn rejects_idn_that_grows_past_the_limits() {
    // A label with N ASCII characters and one `ü` becomes `xn--` + N + `-` + at least one
    // more character, so punycode grows by at least 6 characters per label.
    let label = format!("{}ü", "a".repeat(45)); // 47 bytes in, at least 51 out
    let host = [label.as_str(); 5].join(".");
    assert!(host.len() <= MAX_DOMAIN_LEN);
    assert_eq!(err(&host), DomainError::TooLong);

    let long_label = format!("{}ü.com", "a".repeat(60)); // label: 62 bytes in, 66+ out
    assert_eq!(err(&long_label), DomainError::InvalidLabel);
}

#[test]
fn length_limits_count_characters_not_utf8_bytes() {
    // 7 labels of 20 `ü` (2 bytes each): 286 bytes of UTF-8, but a short punycode result.
    let label = "ü".repeat(20);
    let host = [label.as_str(); 7].join(".");
    assert!(host.len() > MAX_INPUT_LEN);
    let ascii = ok(&host);
    assert!(ascii.len() <= MAX_DOMAIN_LEN, "{ascii}");
    assert!(ascii.starts_with("xn--"));
    // Far too long input is still refused up front.
    assert_eq!(err(&"ü".repeat(10_000)), DomainError::TooLong);
}

#[test]
fn rejects_userinfo() {
    assert_eq!(err("user@tenant.example.com"), DomainError::UserInfo);
    assert_eq!(err("user:pass@tenant.example.com"), DomainError::UserInfo);
    assert_eq!(err("tenant.example.com@evil.com"), DomainError::UserInfo);
}

#[test]
fn rejects_paths() {
    assert_eq!(err("tenant.example.com/"), DomainError::Path);
    assert_eq!(err("a.com/../x"), DomainError::Path);
    assert_eq!(err("a.com\\x"), DomainError::Path);
    assert_eq!(err("https://a.com"), DomainError::Path);
}

#[test]
fn rejects_wildcards_explicitly() {
    assert_eq!(err("*.example.com"), DomainError::Wildcard);
    assert_eq!(err("*"), DomainError::Wildcard);
    assert_eq!(err("tenant.*.com"), DomainError::Wildcard);
}

#[test]
fn rejects_injection_like_input() {
    assert_eq!(
        err("a.com\r\nHost: evil"),
        DomainError::InvalidCharacter('\r')
    );
    assert_eq!(err("a.com\nevil"), DomainError::InvalidCharacter('\n'));
    assert_eq!(err("a.com?x=y"), DomainError::InvalidCharacter('?'));
    assert_eq!(err("a.com#frag"), DomainError::InvalidCharacter('#'));
    assert_eq!(err("a b.com"), DomainError::InvalidCharacter(' '));
    assert_eq!(err(" a.com"), DomainError::InvalidCharacter(' '));
    assert_eq!(err("a.com\t"), DomainError::InvalidCharacter('\t'));
    assert_eq!(err("a.com\0"), DomainError::InvalidCharacter('\0'));
    assert_eq!(err("a%2ecom"), DomainError::InvalidCharacter('%'));
    assert_eq!(err("a_b.com"), DomainError::InvalidCharacter('_'));
    assert_eq!(err("a.com;b.com"), DomainError::InvalidCharacter(';'));
    assert_eq!(err("a.com,b.com"), DomainError::InvalidCharacter(','));
    assert_eq!(
        err("a.com\u{3000}"),
        DomainError::InvalidCharacter('\u{3000}')
    );
    assert_eq!(err("a.com\u{85}"), DomainError::InvalidCharacter('\u{85}'));
    // Fullwidth forms that Unicode maps to `/`, `@`, `:` are caught by IDNA (STD3 rules).
    assert_eq!(err("a.com\u{FF0F}x"), DomainError::Idna);
    assert_eq!(err("user\u{FF20}a.com"), DomainError::Idna);
    assert_eq!(err("a.com\u{FF1A}80"), DomainError::Idna);
    // U+202E (bidi override) is a format character, not control or whitespace, so it passes the
    // character scan and is refused by IDNA (disallowed in UTS #46).
    assert_eq!(err("a\u{202E}b.com"), DomainError::Idna);
    // Punycode that does not decode to a valid label is refused by IDNA.
    assert_eq!(err("xn--a.com"), DomainError::Idna);
    // IDNA drops zero-width characters, so two different raw strings share one
    // key ("ex\u{200B}ample.com" and "example.com"). This is intended.
    assert_eq!(ok("ex\u{200B}ample.com"), "example.com");
}

#[test]
fn rejects_invalid_labels() {
    assert_eq!(err("a..com"), DomainError::InvalidLabel);
    assert_eq!(err(".a.com"), DomainError::InvalidLabel);
    assert_eq!(err("-a.com"), DomainError::InvalidLabel);
    assert_eq!(err("a-.com"), DomainError::InvalidLabel);
    assert_eq!(ok("a-b.com"), "a-b.com");
}

#[test]
fn rejects_ip_addresses() {
    assert_eq!(err("127.0.0.1"), DomainError::IpAddress);
    assert_eq!(err("127.0.0.1:8080"), DomainError::IpAddress);
    assert_eq!(err("0x7f.1"), DomainError::IpAddress);
    assert_eq!(err("1.2.3.0x4"), DomainError::IpAddress);
    assert_eq!(err("[::1]"), DomainError::IpAddress);
    assert_eq!(err("[::1]:80"), DomainError::IpAddress);
    assert_eq!(err("::1"), DomainError::InvalidPort);
    // A numeric label that is not the last one is a valid hostname.
    assert_eq!(ok("123.example.com"), "123.example.com");
    assert_eq!(ok("a.0xzz"), "a.0xzz");
}

#[test]
fn domain_from_str_matches_parse() {
    let d: Domain = "Tenant.Example.com:80".parse().unwrap();
    assert_eq!(d.as_str(), "tenant.example.com");
    assert_eq!(d.to_string(), "tenant.example.com");
    assert_eq!("".parse::<Domain>(), Err(DomainError::Empty));
}

#[test]
fn error_messages_never_carry_control_characters() {
    for input in ["a.com\r\nHost: evil", "a.com\0", "a.com\u{85}", "a b.com"] {
        let message = err(input).to_string();
        assert!(
            message.chars().all(|c| c.is_ascii_graphic() || c == ' '),
            "{message:?}"
        );
        assert!(!message.contains("evil"));
    }
    assert_eq!(
        DomainError::InvalidCharacter('\r').to_string(),
        "host contains invalid character U+000D"
    );
    assert_eq!(
        DomainError::InvalidCharacter('?').to_string(),
        "host contains invalid character `?`"
    );
}

#[test]
fn domain_error_is_std_error() {
    fn assert_error<E: std::error::Error + Send + Sync + 'static>() {}
    assert_error::<DomainError>();
}

#[test]
fn central_domains_match_exactly_after_normalization() {
    let central = CentralDomains::parse(["Admin.Example.COM.", "localhost:8000"]).unwrap();
    assert_eq!(central.len(), 2);
    let check = |host: &str| central.is_central(&Domain::parse(host).unwrap());
    assert!(check("admin.example.com"));
    assert!(check("ADMIN.example.com:8443"));
    assert!(check("localhost"));
    assert!(!check("example.com"));
    assert!(!check("www.admin.example.com"));
    assert!(!check("admin.example.com.evil.com"));
    assert!(!check("evil-admin.example.com"));
}

#[test]
fn central_domains_match_idn_in_either_form() {
    let central = CentralDomains::parse(["bücher.de"]).unwrap();
    assert!(central.is_central(&Domain::parse("xn--bcher-kva.de").unwrap()));
    assert!(central.is_central(&Domain::parse("BÜCHER.de").unwrap()));
}

#[test]
fn central_domains_collapse_entries_that_normalize_alike() {
    let central = CentralDomains::parse(["a.com", "A.COM.", "a.com:443"]).unwrap();
    assert_eq!(central.len(), 1);
    assert!(central.is_central(&Domain::parse("a.com").unwrap()));
}

#[test]
fn central_domains_refuse_invalid_entries() {
    assert_eq!(
        CentralDomains::parse(["admin.example.com", "*.example.com"]),
        Err(DomainError::Wildcard)
    );
    assert_eq!(CentralDomains::parse([""]), Err(DomainError::Empty));
    assert_eq!(
        CentralDomains::parse(["127.0.0.1"]),
        Err(DomainError::IpAddress)
    );
}

#[test]
fn empty_central_domains_match_nothing() {
    let central = CentralDomains::parse(Vec::<String>::new()).unwrap();
    assert!(central.is_empty());
    assert!(!central.is_central(&Domain::parse("example.com").unwrap()));
}
