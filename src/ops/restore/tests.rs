use super::*;
use crate::secret::Secret;
use crate::tenant::DatabaseName;

mod client;
mod delimiter;
mod mysqldump;
mod refusals;
mod regressions;
mod row_alias;
mod strict;
mod variants;
mod version_comment;

fn db() -> TenantDatabase {
    TenantDatabase {
        host: "db.internal".to_owned(),
        name: DatabaseName::new("tenant_a").unwrap(),
        username: "app".to_owned(),
        password: Secret::new("s3cret-pw"),
        engine: None,
    }
}

/// The names a dump targets; the scan itself must succeed.
fn names(text: &str) -> Vec<String> {
    scan_text(text).unwrap().names
}

#[test]
fn restore_argv_targets_the_tenant_database_and_has_no_file_or_password() {
    let cmd = restore_command(&BackupSettings::new("/b"), &db()).unwrap();
    assert_eq!(cmd.program, "mysql");
    assert_eq!(
        cmd.args,
        [
            "--host=db.internal",
            "--port=3306",
            "--protocol=TCP",
            "--user=app",
            "--default-character-set=utf8mb4",
            "--binary-mode",
            "--database=tenant_a"
        ]
    );
    assert!(cmd.args.iter().all(|a| !a.contains("s3cret-pw")));
    assert!(cmd.env.is_empty(), "no password in the environment");
    assert_eq!(
        cmd.client_password.as_ref().map(Secret::expose),
        Some("s3cret-pw")
    );
}

#[test]
fn database_targets_are_read_from_use_create_and_headers() {
    for (text, want) in [
        ("USE `tenant_a`;", vec!["tenant_a"]),
        ("use tenant_b;", vec!["tenant_b"]),
        (
            "CREATE DATABASE /*!32312 IF NOT EXISTS*/ `x` /*!40100 DEFAULT CHARACTER SET utf8mb4 */;",
            vec!["x"],
        ),
        (
            "CREATE DATABASE IF NOT EXISTS `tenant_c`;",
            vec!["tenant_c"],
        ),
        (
            "-- Host: localhost    Database: tenant_e\n",
            vec!["tenant_e"],
        ),
        ("-- Current Database: `tenant_f`\n", vec!["tenant_f"]),
        ("/*! */ USE other;", vec!["other"]),
        ("USE\tother;", vec!["other"]),
        ("USE`other`;", vec!["other"]),
        ("USE `we``ird`;", vec!["we`ird"]),
        ("USE `tenant_aé`;", vec!["tenant_aé"]),
        ("-- note\nUSE other;", vec!["other"]),
        ("-- Dump completed\n", vec![]),
    ] {
        assert_eq!(names(text), want, "{text}");
    }
}

#[test]
fn name_check_requires_exact_match_unless_forced() {
    let ok = vec!["tenant_a".to_owned()];
    assert!(check_dump_names("tenant_a", &ok, false).is_ok());
    let other = vec!["tenant_a".to_owned(), "tenant_b".to_owned()];
    assert!(matches!(
        check_dump_names("tenant_a", &other, false),
        Err(BackupError::DatabaseMismatch { .. })
    ));
    assert!(
        check_dump_names("tenant_a", &[], false).is_err(),
        "no name is refused"
    );
    assert!(check_dump_names("tenant_a", &other, true).is_ok());
}

#[test]
fn every_qualified_name_is_checked_not_only_the_first() {
    for (text, want) in [
        ("DROP TABLE IF EXISTS `tenant_a`.`t`;", vec!["tenant_a"]),
        (
            "LOCK TABLES `tenant_a`.`t` WRITE, `other`.`x` WRITE;",
            vec!["tenant_a", "other"],
        ),
        (
            "CREATE TABLE t (a int, FOREIGN KEY (a) REFERENCES other.p (id));",
            vec!["other"],
        ),
        ("CREATE VIEW other.x AS SELECT 1;", vec!["other"]),
        ("INSERT INTO `a`.`t` VALUES (1);", vec!["a"]),
        ("CREATE TABLE t (a int DEFAULT 1.5);", vec![]),
        // three parts: only the first is a database
        (
            "CREATE VIEW v AS SELECT `tenant_a`.`t`.`c` FROM t;",
            vec!["tenant_a"],
        ),
        ("CREATE TABLE t (a int) COMMENT 'other.x';", vec![]),
        (
            "CREATE TABLE t /*! */ ( a int, b int REFERENCES `other` /*! */ . p(id));",
            vec!["other"],
        ),
    ] {
        assert_eq!(names(text), want, "{text}");
    }
}

#[test]
fn the_completion_line_must_be_last() {
    assert!(
        scan_text("USE a;\n-- Dump completed on 2026-12-13\n")
            .unwrap()
            .complete
    );
    assert!(scan_text("USE a;\n-- Dump completed").unwrap().complete);
    assert!(!scan_text("USE a;\n").unwrap().complete);
    assert!(!scan_text("-- Dump completed\nUSE a;\n").unwrap().complete);
    assert!(!scan_text("-- Dump completed\n-- more\n").unwrap().complete);
}

#[test]
fn long_lines_and_chunk_boundaries_are_scanned() {
    let long = format!(
        "INSERT INTO t VALUES ('{}'); USE other;",
        "x".repeat(200_000)
    );
    assert_eq!(names(&long), ["other"]);
    // 65535 bytes of comment, so the next token straddles the 64 KiB read boundary.
    let text = format!("-- {}\nUSE /*!*/\tother;\n", "x".repeat(65_531));
    let mut cursor = std::io::Cursor::new(text.into_bytes());
    assert_eq!(scan_dump(&mut cursor).unwrap().names, ["other"]);
}

/// M4: header comment names are kept apart from the names SQL statements use, so `--force` can
/// relax the first without the second.
#[test]
fn references_hold_statement_names_but_not_header_names() {
    let s = scan_text(
        "-- Host: x    Database: h\nINSERT INTO `q`.`t` VALUES (1);\nUSE a;\n-- Current Database: `h2`\n",
    )
    .unwrap();
    assert_eq!(s.names, ["h", "q", "a", "h2"], "order of first appearance");
    assert_eq!(s.references, ["q", "a"]);
    assert_eq!(s.switches, ["a"]);
    // A name in both a header and a statement is a reference.
    let both = scan_text("-- Database: a\nINSERT INTO a.t VALUES (1);\n").unwrap();
    assert_eq!(both.names, ["a"]);
    assert_eq!(both.references, ["a"]);
}

#[test]
fn foreign_qualified_names_are_refused_even_when_forced() {
    assert!(check_references("tenant_a", &[]).is_ok());
    assert!(check_references("tenant_a", &["tenant_a".to_owned()]).is_ok());
    let found = vec!["tenant_a".to_owned(), "other".to_owned()];
    let err = check_references("tenant_a", &found).unwrap_err();
    assert!(
        matches!(&err, BackupError::ForeignReference { found, .. } if found == &["\"other\""]),
        "{err:?}"
    );
    let text = err.to_string();
    assert!(
        text.contains("other") && text.contains("--force cannot"),
        "{text}"
    );
    // The forced header check passes; the qualified name is still refused.
    let scan = scan_text("-- Database: tenant_b\nINSERT INTO `other`.`t` VALUES (1);\n").unwrap();
    assert!(check_dump_names("tenant_a", &scan.names, true).is_ok());
    assert!(check_switches("tenant_a", &scan.switches).is_ok());
    assert!(check_references("tenant_a", &scan.references).is_err());
}

/// The check that stops a symlink (or `..`) from leaving the backup directory, run directly on
/// real paths, so it is exercised even where a symlink cannot be created.
#[test]
fn resolve_inside_refuses_a_file_that_resolves_outside_the_directory() {
    let root = std::env::temp_dir().join(format!("af-inside-{}", std::process::id()));
    let inside = root.join("in");
    std::fs::create_dir_all(&inside).unwrap();
    std::fs::write(inside.join("ok.sql"), "x").unwrap();
    std::fs::write(root.join("secret.sql"), "x").unwrap();
    let ok = resolve_inside(&inside.join("ok.sql"), &inside).unwrap();
    assert_eq!(ok.file_name().unwrap(), "ok.sql");
    // `..` is resolved by canonicalize, exactly as a symlink target would be.
    let escape = inside.join("..").join("secret.sql");
    assert!(matches!(
        resolve_inside(&escape, &inside),
        Err(BackupError::UnsafePath(_))
    ));
    // A file in a sub directory is not directly in the backup directory either.
    std::fs::create_dir_all(inside.join("sub")).unwrap();
    std::fs::write(inside.join("sub").join("n.sql"), "x").unwrap();
    assert!(resolve_inside(&inside.join("sub").join("n.sql"), &inside).is_err());
    assert!(resolve_inside(&inside.join("missing.sql"), &inside).is_err());
    let _ = std::fs::remove_dir_all(&root);
}
