//! Storage path rules, the layer under every tenant disk. Traversal, absolute paths, drive names,
//! control bytes, trailing dots, and Windows device names are refused before any I/O.

use laravel_rust_tenancy_pro::storage::{MAX_PATH_LEN, StoragePathError, validate_relative_path};

#[test]
fn ordinary_tenant_paths_are_accepted() {
    for ok in [
        "docs/2026/invoice-1.pdf",
        "logo.png",
        "console.txt",
        "com10.txt",
        "nested/deep/file",
    ] {
        assert_eq!(validate_relative_path(ok), Ok(ok), "positive: {ok}");
    }
}

#[test]
fn traversal_and_absolute_paths_are_refused() {
    assert!(
        validate_relative_path("acme/secret.txt").is_ok(),
        "positive control"
    );
    let cases = [
        ("../globex/secret.txt", StoragePathError::Traversal),
        ("acme/../../globex/secret.txt", StoragePathError::Traversal),
        ("..", StoragePathError::Traversal),
        ("./secret.txt", StoragePathError::Traversal),
        ("acme//secret.txt", StoragePathError::Traversal),
        ("secret.txt.", StoragePathError::Traversal),
        ("secret.txt ", StoragePathError::Traversal),
        ("/globex/secret.txt", StoragePathError::Absolute),
        ("C:/globex/secret.txt", StoragePathError::Absolute),
        ("C:globex", StoragePathError::Absolute),
        ("..\\globex\\secret.txt", StoragePathError::Absolute),
        ("acme\\secret.txt", StoragePathError::Absolute),
        ("secret.txt:stream", StoragePathError::Absolute),
    ];
    for (path, want) in cases {
        assert_eq!(validate_relative_path(path), Err(want), "path {path:?}");
    }
}

#[test]
fn windows_reserved_names_are_refused_on_every_platform() {
    assert!(
        validate_relative_path("docs/report.pdf").is_ok(),
        "positive control"
    );
    for reserved in [
        "CON.txt",
        "nul",
        "aux/x",
        "LPT9.log",
        "COM1",
        "conin$",
        "docs/prn.pdf",
        "a<b.txt",
        "a|b",
        "a?b",
        "a*b",
        "a\"b",
    ] {
        assert_eq!(
            validate_relative_path(reserved),
            Err(StoragePathError::Reserved),
            "name {reserved:?}"
        );
    }
}

#[test]
fn control_bytes_empty_and_oversized_paths_are_refused() {
    assert!(validate_relative_path("ok.txt").is_ok(), "positive control");
    assert_eq!(
        validate_relative_path("a\0b"),
        Err(StoragePathError::ControlCharacter)
    );
    assert_eq!(
        validate_relative_path("a\nb"),
        Err(StoragePathError::ControlCharacter)
    );
    assert_eq!(validate_relative_path(""), Err(StoragePathError::Empty));
    let long = "a".repeat(MAX_PATH_LEN + 1);
    assert_eq!(
        validate_relative_path(&long),
        Err(StoragePathError::TooLong)
    );
}
