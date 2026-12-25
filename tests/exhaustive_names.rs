//! Names that must never become a tenant or a database, in every letter case, and every short text
//! as a tenant id and as a database name.

use laravel_rust_tenancy_pro::identifiers::{RESERVED_SCHEMAS, validate_identifier};
use laravel_rust_tenancy_pro::resolver::{
    DEFAULT_RESERVED_NAMES, PathResolver, RequestParts, ReservedNames, ResolveError, TenantResolver,
};
use laravel_rust_tenancy_pro::{DatabaseName, TenantId};

/// Calls `check` with `name` in every mix of upper and lower case.
fn in_every_case(name: &str, mut check: impl FnMut(&str)) {
    let letters: Vec<usize> = name
        .bytes()
        .enumerate()
        .filter(|(_, b)| b.is_ascii_alphabetic())
        .map(|(at, _)| at)
        .collect();
    for mask in 0..1usize << letters.len() {
        let mut bytes = name.as_bytes().to_vec();
        for (bit, at) in letters.iter().enumerate() {
            if mask & (1 << bit) != 0 {
                bytes[*at] = bytes[*at].to_ascii_uppercase();
            }
        }
        check(std::str::from_utf8(&bytes).expect("ASCII"));
    }
}

fn from_path(segment: &str) -> Result<(), ResolveError> {
    let request = RequestParts {
        path: format!("/{segment}/orders"),
        ..RequestParts::default()
    };
    PathResolver.resolve(&request).map(|_| ())
}

#[test]
fn a_reserved_name_is_reserved_in_every_letter_case() {
    let reserved = ReservedNames::default();
    for name in DEFAULT_RESERVED_NAMES {
        in_every_case(name, |written| {
            assert!(reserved.contains(written), "{written}");
            assert_eq!(from_path(written), Err(ResolveError::Reserved), "{written}");
        });
        // Only the whole name: a tenant may be called `admin1`.
        for near in [format!("{name}x"), format!("x{name}")] {
            assert!(!reserved.contains(&near), "{near}");
            assert_eq!(from_path(&near), Ok(()), "{near}");
        }
    }
}

#[test]
fn a_windows_device_name_is_never_a_tenant_id() {
    let mut names: Vec<String> = ["con", "prn", "aux", "nul"].map(str::to_owned).into();
    for port in ["com", "lpt"] {
        names.extend((0..=9).map(|n| format!("{port}{n}")));
    }
    for name in &names {
        in_every_case(name, |written| {
            assert!(TenantId::new(written).is_err(), "{written}");
        });
        assert!(TenantId::new(format!("{name}x")).is_ok(), "{name}x");
    }
}

/// About 260,000 spellings.
#[test]
fn a_system_schema_is_never_a_database_name() {
    for schema in RESERVED_SCHEMAS {
        in_every_case(schema, |written| {
            assert!(validate_identifier(written).is_err(), "{written}");
        });
        assert!(validate_identifier(&format!("{schema}1")).is_ok());
    }
}

/// Every text of one or two ASCII characters, and every other single `char` up to U+07FF.
#[test]
fn every_short_text_is_an_id_or_a_database_name_only_by_the_rule() {
    let check = |text: &str| {
        let word = |c: char| c.is_ascii_digit() || c == '_';
        let id = !text.starts_with(['_', '-'])
            && text
                .chars()
                .all(|c| word(c) || c == '-' || c.is_ascii_lowercase());
        assert_eq!(TenantId::new(text).is_ok(), id, "{text:?}");
        let name = text.chars().all(|c| word(c) || c.is_ascii_alphabetic());
        assert_eq!(DatabaseName::new(text).is_ok(), name, "{text:?}");
    };
    for a in 0..=127u8 {
        check(&char::from(a).to_string());
        for b in 0..=127u8 {
            check(&format!("{}{}", char::from(a), char::from(b)));
        }
    }
    for c in '\u{80}'..='\u{7ff}' {
        check(&c.to_string());
    }
    // The length: up to 64 bytes.
    for length in 0..=130 {
        let text = "a".repeat(length);
        let fits = (1..=64).contains(&length);
        assert_eq!(TenantId::new(text.as_str()).is_ok(), fits, "{length}");
        assert_eq!(DatabaseName::new(text.as_str()).is_ok(), fits, "{length}");
    }
}
