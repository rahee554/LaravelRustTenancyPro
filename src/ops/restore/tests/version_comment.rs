//! A server runs the text of `/*!NNNNN ... */` or skips it, depending on its version. Whatever it
//! does, a dump must not act on a database the scan did not report: see [`super::super::lanes`].

use super::*;

/// The dump names `other`, so a restore into `tenant_a` is refused, forced or not, without
/// `--allow-routines` being involved.
fn names_other(text: &str) {
    let scan = scan_text(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    assert!(
        scan.references.iter().any(|n| n == "other"),
        "{text}: {scan:?}"
    );
    assert!(
        matches!(
            check_references("tenant_a", &scan.references),
            Err(BackupError::ForeignReference { .. })
        ),
        "{text}"
    );
    assert!(
        check_dump_names("tenant_a", &scan.names, false).is_err(),
        "{text}"
    );
}

fn refused(text: &str, why: &str) {
    match scan_text(text) {
        Err(BackupError::UnreadableDump(got)) => assert!(got.contains(why), "{text}: {got}"),
        other => panic!("{text:?} must be refused as unreadable, got {other:?}"),
    }
}

#[test]
fn a_create_table_name_behind_a_version_comment_is_reported() {
    for text in [
        "CREATE TABLE /*!99999 tenant_a. */ other.t (a int);",
        "CREATE TABLE /*!99999 `tenant_a`. */ `other`.`t` (a int);",
        "CREATE TABLE IF NOT EXISTS /*!80000 tenant_a. */ other.t (a int);",
        "CREATE TABLE /*!100100 tenant_a. */ other.t (a int);",
        "CREATE TABLE t (a int REFERENCES /*!99999 tenant_a. */ other.p (id));",
    ] {
        names_other(text);
    }
}

#[test]
fn a_view_from_behind_a_version_comment_is_reported() {
    for text in [
        "CREATE VIEW v AS SELECT 1 FROM /*!99999 tenant_a. */ other.t;",
        "CREATE VIEW v AS SELECT 1 FROM a, /*!99999 tenant_a. */ other.t;",
        "CREATE VIEW v AS SELECT 1 FROM a JOIN /*!99999 tenant_a . */ `other` . `t` ON 1;",
        "CREATE VIEW /*!99999 tenant_a. */ other.v AS SELECT 1;",
        "/*!50001 CREATE ALGORITHM=UNDEFINED */ /*!50001 VIEW `v` AS SELECT 1 FROM */ \
         /*!99999 tenant_a. */ /*!50001 other.t */;",
    ] {
        names_other(text);
    }
}

/// A name can be hidden without a dot next to the comment, and so can the kind of the statement.
#[test]
fn a_statement_behind_a_version_comment_is_checked_as_a_statement() {
    let hidden =
        scan_text("CREATE DATABASE /*!99999 tenant_a DEFAULT CHARACTER SET */ other;").unwrap();
    assert_eq!(hidden.switches, ["tenant_a", "other"]);
    assert!(matches!(
        check_switches("tenant_a", &hidden.switches),
        Err(BackupError::ForeignSwitch { .. })
    ));
    refused(
        "/*!99999 CREATE TABLE t (a int, */ SET sql_mode = 'ANSI_QUOTES';",
        "SET sql_mode",
    );
    refused(
        "/*!99999 CREATE TABLE t (a int, */ CALL p();",
        "mysqldump does not write",
    );
    let trigger = "CREATE TRIGGER g BEFORE INSERT ON t FOR EACH ROW SET NEW.a = 1;";
    refused(
        &format!("/*!99999 CREATE TABLE t (a int, */ {trigger}"),
        "--allow-routines",
    );
    refused(
        "CREATE TABLE /*!99999 tenant_a */ /*!99998 . */ other.t (a int);",
        "mysqldump does not write",
    );
}

/// MariaDB skips 50700 to 99999 and still runs 100100; MySQL 5.7 reads five digits only.
#[test]
fn server_families_that_compare_versions_differently_are_all_read() {
    for text in [
        // MariaDB: the first comment is skipped, the second runs.
        "CREATE TABLE /*!80000 tenant_a. */ /*!100100 other. */ t (a int);",
        // MySQL 5.7: 50701 and 100100 run, 99999 does not.
        "CREATE TABLE t (a int /*!50701 , b int REFERENCES */ /*!99999 tenant_a. */ /*!100100 other.p */);",
    ] {
        names_other(text);
    }
}

/// A server that skips the comment ends it at the first `*/`, in a string or not.
#[test]
fn a_comment_end_inside_a_quoted_text_of_a_version_comment_is_refused() {
    for text in [
        "CREATE TABLE /*!99999 t (a int COMMENT '*/ other.t (a int) -- ' */\n);",
        "CREATE TABLE /*!99999 t (a int COMMENT \"*/ other.t (a int) -- \" */\n);",
        "CREATE TABLE /*!99999 `*/ other.t (a int) -- ` */\n (a int);",
        "CREATE TABLE /*!99999 `/*` */ tenant_a.t (a int) /*!99999 */;",
    ] {
        refused(text, "in a version comment");
    }
    for mark in ["#", "--"] {
        let text = format!("CREATE TABLE /*!99999 t (a int) {mark} */ other.t (a int)\n */;");
        refused(&text, "where mysqldump writes none");
        let text = format!(
            "DELIMITER ;;\n/*!99999 CREATE EVENT e {mark} */ other.e\n */ ;;\nDELIMITER ;\n"
        );
        let got = scan_text_with(&text, true).unwrap_err().to_string();
        assert!(got.contains("in a version comment"), "{mark}: {got}");
    }
    // Outside a version comment, or escaped, it is only text.
    for text in [
        "INSERT INTO t VALUES ('*/', '/*');",
        "CREATE TABLE t (a int COMMENT '/* x */');",
        "/*!50001 CREATE VIEW `v` AS SELECT '*', '/' AS `a` */;",
    ] {
        assert!(scan_text(text).is_ok(), "{text}");
    }
}

#[test]
fn a_version_number_servers_read_differently_is_refused() {
    for text in [
        "CREATE TABLE t (a int REFERENCES /*!500011a.b */ (id));",
        "/*!50001CREATE TABLE t (a int) */;",
        "/*!123 CREATE TABLE t (a int) */;",
        "/*!1234567 CREATE TABLE t (a int) */;",
    ] {
        refused(text, "five or six digits");
    }
    assert!(scan_text("/*! CREATE TABLE t (a int) */;").is_ok());
}

#[test]
fn too_many_different_versions_are_refused() {
    let many: String = (10_000..10_100).map(|v| format!("/*!{v} a */ ")).collect();
    refused(&format!("CREATE TABLE t (a int {many});"), "too many");
}

#[test]
fn version_comments_mysqldump_writes_are_accepted() {
    for text in [
        "CREATE DATABASE /*!32312 IF NOT EXISTS*/ `tenant_a` /*!40100 DEFAULT CHARACTER SET utf8mb4 */ /*!80016 DEFAULT ENCRYPTION='N' */;",
        "CREATE TABLE `t` (`a` int /*!80023 INVISIBLE */, `b` point /*!80003 SRID 0 */,\n KEY `k` (`a`) /*!80000 INVISIBLE */,\n \
         FULLTEXT KEY `f` (`c`) /*!50100 WITH PARSER `ngram` */,\n CONSTRAINT `c` CHECK (`a` > 1) /*!80016 NOT ENFORCED */\n) \
         /*!50100 TABLESPACE `s` */ ENGINE=InnoDB\n/*!50100 PARTITION BY RANGE (`a`)\n(PARTITION p0 VALUES LESS THAN (6) ENGINE = InnoDB) */;",
        "/*!50001 CREATE ALGORITHM=UNDEFINED */\n/*!50013 DEFINER=`root`@`localhost` SQL SECURITY DEFINER */\n\
         /*!50001 VIEW `v` AS SELECT 1 AS `a` */;",
        "/*!50001 DROP VIEW IF EXISTS `v`*/;",
    ] {
        let scan = scan_text(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert!(
            check_references("tenant_a", &scan.references).is_ok(),
            "{text}: {scan:?}"
        );
    }
}

/// `NEW.a` in a trigger is still a column, however `mysqldump` splits the statement; a name behind
/// a version comment in the body is still reported.
#[test]
fn set_new_in_a_trigger_is_still_not_a_database() {
    let split = "/*!50003 CREATE*/ /*!50017 DEFINER=`root`@`localhost`*/ \
        /*!50003 TRIGGER `t_bi` BEFORE INSERT ON `t` FOR EACH ROW SET NEW.a = 1 */;";
    let plain = "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW SET NEW.a = OLD.b + 1;";
    for text in [split, plain] {
        let scan = scan_text_with(text, true).unwrap();
        assert!(scan.references.is_empty(), "{text}: {scan:?}");
    }
    for (text, db) in [
        ("SET NEW.a = /*!99999 tenant_a. */ other.f(1);", "other"),
        ("SET NEW.a = /*!99999 1 + */ new.f(1);", "new"),
        ("SET NEW.a = new. /*!99999 f( */ 1);", "new"),
    ] {
        let text = format!("CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW {text}");
        let scan = scan_text_with(&text, true).unwrap();
        assert!(scan.references.iter().any(|n| n == db), "{text}: {scan:?}");
    }
}
