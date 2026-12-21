use super::*;
use std::path::PathBuf;

#[test]
fn plain_relative_paths_pass() {
    for ok in [
        "a.txt",
        "dir/file.txt",
        "a/b/c/d.tar.gz",
        "..hidden",
        "a..b/c",
    ] {
        assert_eq!(validate_relative_path(ok), Ok(ok), "{ok}");
    }
}

#[test]
fn traversal_absolute_drive_and_nul_are_refused() {
    let cases: &[(&str, StoragePathError)] = &[
        ("", StoragePathError::Empty),
        ("..", StoragePathError::Traversal),
        ("../x", StoragePathError::Traversal),
        ("a/../../x", StoragePathError::Traversal),
        ("a/..", StoragePathError::Traversal),
        ("./x", StoragePathError::Traversal),
        ("a//b", StoragePathError::Traversal),
        ("a/", StoragePathError::Traversal),
        ("a/... /b", StoragePathError::Traversal),
        ("file.", StoragePathError::Traversal),
        ("/etc/passwd", StoragePathError::Absolute),
        ("\\windows", StoragePathError::Absolute),
        ("..\\x", StoragePathError::Absolute),
        ("C:/x", StoragePathError::Absolute),
        ("C:x", StoragePathError::Absolute),
        ("a:stream", StoragePathError::Absolute),
        ("\\\\server\\share", StoragePathError::Absolute),
        ("a\0b", StoragePathError::ControlCharacter),
        ("a\nb", StoragePathError::ControlCharacter),
    ];
    for (path, want) in cases {
        assert_eq!(validate_relative_path(path), Err(*want), "{path:?}");
    }
    assert_eq!(
        validate_relative_path(&"a".repeat(MAX_PATH_LEN + 1)),
        Err(StoragePathError::TooLong)
    );
}

#[test]
fn error_message_does_not_repeat_the_path() {
    let msg = validate_relative_path("../secret-name")
        .unwrap_err()
        .to_string();
    assert!(!msg.contains("secret-name"));
}

#[test]
fn each_tenant_gets_its_own_local_root() {
    let settings = StorageSettings::local();
    let a = settings
        .local_root(&crate::scope::scope_for_tests("a"))
        .unwrap();
    let b = settings
        .local_root(&crate::scope::scope_for_tests("b"))
        .unwrap();
    assert_eq!(a, PathBuf::from("storage/tenants").join("a"));
    assert_ne!(a, b);
    assert!(!a.starts_with(&b) && !b.starts_with(&a));
}

fn keys(access: &str, secret: &str) -> S3Keys {
    S3Keys {
        access_key: crate::Secret::new(access),
        secret_key: crate::Secret::new(secret),
        session_token: None,
    }
}

#[test]
fn s3_settings_require_bucket_region_and_keys() {
    assert_eq!(
        StorageSettings::s3("", "eu-west-1", keys("k", "s")),
        Err(StorageSettingsError::EmptyBucket)
    );
    assert_eq!(
        StorageSettings::s3("b", "", keys("k", "s")),
        Err(StorageSettingsError::EmptyRegion)
    );
    assert_eq!(
        StorageSettings::s3("b", "r", keys("", "s")),
        Err(StorageSettingsError::EmptyCredentials)
    );
    assert_eq!(
        StorageSettings::s3("b", "r", keys("k", "")),
        Err(StorageSettingsError::EmptyCredentials)
    );
    let ok = StorageSettings::s3("b", "r", keys("k", "s")).unwrap();
    assert!(ok.local_root(&crate::scope::scope_for_tests("a")).is_none());
}

#[test]
fn s3_credentials_never_appear_in_debug() {
    let settings = StorageSettings::s3("b", "r", keys("AKIA-LEAK", "SECRET-LEAK")).unwrap();
    let text = format!("{settings:?}");
    assert!(
        !text.contains("AKIA-LEAK") && !text.contains("SECRET-LEAK"),
        "{text}"
    );
}

#[test]
fn windows_device_names_and_invalid_characters_are_refused() {
    for bad in [
        "CON",
        "con.txt",
        "a/NUL",
        "a/nul.tar.gz",
        "COM1",
        "lpt9.png",
        "COM\u{b9}",
        "AUX .txt",
        "CONIN$",
        "a/b?c",
        "a*b",
        "a<b",
        "a>b",
        "a|b",
        "a\"b",
    ] {
        assert_eq!(
            validate_relative_path(bad),
            Err(StoragePathError::Reserved),
            "{bad}"
        );
    }
    // Look-alikes that are ordinary names stay allowed.
    for ok in [
        "console.txt",
        "com10.txt",
        "COM",
        "com0x",
        "lpt",
        "a/auxiliary",
    ] {
        assert_eq!(validate_relative_path(ok), Ok(ok), "{ok}");
    }
}
