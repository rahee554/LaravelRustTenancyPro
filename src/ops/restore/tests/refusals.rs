//! Deny by default: each way a dump could make the scanner read a different statement stream than
//! the `mysql` client runs, or run something `mysqldump` never writes, is refused.

use super::*;

/// Scans with `--allow-routines`, the more permissive mode: what it refuses, the default refuses
/// too, and the routine-block checks below are reached instead of the blanket routine refusal.
fn refused(text: &str) -> &'static str {
    match scan_text_with(text, true) {
        Err(BackupError::UnreadableDump(why)) => why,
        other => panic!("{text:?} must be refused as unreadable, got {other:?}"),
    }
}

fn all_refused(texts: &[&str]) {
    for text in texts {
        refused(text);
    }
}

#[test]
fn a_delimiter_longer_than_the_scan_buffer_is_refused() {
    let long = format!(
        "DELIMITER {}\nUSE other;{}\n",
        "x".repeat(100),
        "x".repeat(100)
    );
    assert!(refused(&long).contains("longer than the scan buffer"));
    // Short odd delimiters are refused too: only ';;' around a routine is understood.
    all_refused(&[
        "DELIMITER $$\nUSE other$$\n",
        "DELIMITER //\n",
        "DELIMITER\n",
        "delimiter ;;; \n",
    ]);
}

/// It would overwrite "a restore is not finished" with a mark, in the middle of the load.
#[test]
fn a_dump_that_holds_the_mark_is_refused() {
    for text in [
        "DROP TABLE IF EXISTS `tenancy_identity`;",
        "CREATE TABLE Tenancy_Identity (id int);",
        "INSERT INTO `tenant_a`.`tenancy_identity` VALUES (1,'b');",
        "/*!40000 ALTER TABLE `tenancy_identity` DISABLE KEYS */;",
        "/*!99999 CREATE TABLE `tenancy_identity` (id int) */;",
        "LOCK TABLES `t` WRITE, `TENANCY_IDENTITY` WRITE;",
    ] {
        assert!(refused(text).contains("--ignore-table"), "{text}");
    }
    let named = "-- Table structure for table `tenancy_identity`\n\
                 INSERT INTO `t` VALUES ('tenancy_identity');\n";
    assert!(scan_text(named).is_ok(), "only as a name, not as data");
}

#[test]
fn a_delimiter_outside_a_routine_is_refused() {
    all_refused(&[
        "DELIMITER ;\n",                             // leaving a block that was never entered
        "DELIMITER ;;\nDELIMITER ;;\nDELIMITER ;\n", // entering twice
        "DELIMITER ;;\nCREATE PROCEDURE p() BEGIN SELECT 1; END ;;\n", // never closed
        "/*!50003 DELIMITER ;; */\n",
    ]);
}

#[test]
fn only_routines_may_appear_inside_a_delimiter_block() {
    all_refused(&[
        "DELIMITER ;;\nUSE other ;;\nDELIMITER ;\n",
        "DELIMITER ;;\nINSERT INTO t VALUES (1) ;;\nDELIMITER ;\n",
        "DELIMITER ;;\nCREATE PROCEDURE p() BEGIN SELECT 1; END ;;\nGRANT ALL ON *.* TO x ;;\nDELIMITER ;\n",
    ]);
}

#[test]
fn sql_mode_changes_that_touch_quoting_are_refused() {
    all_refused(&[
        "SET sql_mode = 'NO_BACKSLASH_ESCAPES';",
        "SET sql_mode = 'no_backslash_escapes';",
        "SET sql_mode = 'ANSI_QUOTES';",
        "SET sql_mode = 'ANSI';",
        "SET sql_mode = 'ORACLE';",
        "SET sql_mode = 'ONLY_FULL_GROUP_BY,ANSI_QUOTES';",
        "SET SQL_MODE='A'/*! */;",
        "SET sql_mode = @x;",
        "SET sql_mode = CONCAT('ANSI', '_QUOTES');",
        "SET @@sql_mode = 'ANSI_QUOTES';",
        "SET SESSION sql_mode = 'ANSI_QUOTES';",
        "SET GLOBAL sql_mode = 'ANSI_QUOTES';",
        "SET @saved_sql_mode = 'ANSI_QUOTES';",
        "SET @OLD_SQL_MODE = @other;",
        "/*!50003 SET sql_mode = 'NO_BACKSLASH_ESCAPES' */;",
        "SET sql_mode = 'ONLY_FULL_GROUP_BY', sql_mode = 'ANSI_QUOTES';",
        "SET @@session.sql_mode = 'ANSI_QUOTES';",
        "SET @@GLOBAL.GTID_PURGED = '+';",
        "SET autocommit = 0;",
    ]);
}

#[test]
fn a_quoted_token_followed_by_a_dot_is_refused() {
    all_refused(&[
        "INSERT INTO t VALUES ('a'.x);",
        "CREATE VIEW v AS SELECT 1 FROM \"other\".t;",
        "CREATE VIEW v AS SELECT 1 FROM 'other' . t;",
        "CREATE VIEW v AS SELECT 1 FROM 'other'/*! */.t;",
    ]);
}

#[test]
fn backslash_and_client_commands_are_refused() {
    all_refused(&[
        "\\r other\n",
        "\\R other\n",
        "\\T /tmp/out\n",
        "\\P cat\n",
        "\\u other\n",
        "\\! id\n",
        "\\. file.sql\n",
        "\\G\n",
        "USE a; \\r other\n",
        "CREATE TABLE t (a int) \\r other;",
        "/*!50003 \\r other */;",
        "connect other\n",
        "CONNECT other localhost;",
        "source other.sql\n",
        "system id\n",
        "tee out.txt\n",
        "prompt x\n",
        "charset utf8\n",
        "status\n",
        "help\n",
        "quit\n",
    ]);
}

#[test]
fn statements_that_mysqldump_does_not_write_are_refused() {
    all_refused(&[
        "GRANT ALL ON *.* TO 'x'@'%';",
        "CREATE USER 'x'@'%';",
        "CALL other.p();",
        "SELECT 1;",
        "DO SLEEP(1);",
        "RENAME TABLE t TO other.t;",
        "DROP DATABASE IF EXISTS `tenant_a`;",
        "ALTER DATABASE tenant_a CHARACTER SET utf8;",
        "ALTER TABLE t ADD COLUMN c int;",
        "CREATE INDEX i ON t (a);",
        "TRUNCATE TABLE t;",
        "DELETE FROM t;",
        "UPDATE t SET a = 1;",
        "LOAD DATA INFILE '/etc/passwd' INTO TABLE t;",
        "PREPARE s FROM 'USE other'; EXECUTE s;",
        "DROP TABLE IF EXISTS t, other.x;",
        "LOCK TABLES t WRITE, other.x READ, y;",
        "UNLOCK TABLES x;",
        "INSERT INTO t SELECT * FROM other.x;",
        "INSERT INTO t SET a = 1;",
        "INSERT INTO t VALUES (1) ON DUPLICATE KEY UPDATE a = 2;",
        "INSERT INTO t VALUES ((SELECT secret FROM x));",
        "INSERT INTO t VALUES (@a);",
        "INSERT INTO t VALUES (`col`);",
        "INSERT INTO t VALUES (LOAD_FILE('/etc/passwd'));",
        "CREATE TABLE t AS SELECT * FROM x INTO OUTFILE '/tmp/o';",
        "CREATE DATABASE;",
        "USE;",
        "USE 'other';",
        "USE \"other\";",
        "USE a b;",
        "USE a.b;",
        "(1);",
        "CREATE DATABASE other2 x; GRANT ALL ON *.* TO y;",
    ]);
}

#[test]
fn a_second_statement_the_classifier_cannot_account_for_is_refused() {
    all_refused(&[
        "INSERT INTO t VALUES (1); GRANT ALL ON *.* TO x;",
        "SET NAMES utf8; CALL p();",
        "USE `tenant_a`; SELECT 1; USE other;",
        "CREATE TABLE t (a int); DROP USER x;",
    ]);
    // A second statement it can account for is still read, and its name still checked.
    assert_eq!(names("CREATE TABLE t (a int); USE other;"), ["other"]);
}

#[test]
fn truncated_or_unterminated_input_is_refused() {
    all_refused(&[
        "INSERT INTO t VALUES ('abc",
        "INSERT INTO t VALUES (1)",
        "USE `tenant_a",
        "/* never closed",
        "/*!40101 SET NAMES utf8",
        "USE a;\0",
    ]);
}

#[test]
fn comments_and_strings_cannot_hide_or_fake_statements() {
    // Hidden statements are seen, fake ones are not.
    assert_eq!(
        names("INSERT INTO t VALUES ('/*'); USE other;\n-- */"),
        ["other"]
    );
    assert_eq!(
        names("INSERT INTO t VALUES ('a\\'; USE inner;'); USE other;"),
        ["other"]
    );
    assert_eq!(names("-- USE other;\nUSE a;"), ["a"]);
    all_refused(&["/*!50003 /* nested */ USE other */;"]);
}

/// A trigger that fires on a restored INSERT runs in the restore session; if it could write
/// `@saved_sql_mode`, the `SET sql_mode = @saved_sql_mode` that mysqldump writes later would switch
/// quoting and let a string hide `DROP DATABASE other`.
#[test]
fn a_user_variable_in_a_trigger_or_routine_body_is_refused() {
    let chain = "/*!50003 SET @saved_sql_mode = @@sql_mode */ ;\n\
        DELIMITER ;;\n\
        /*!50003 CREATE*/ /*!50017 DEFINER=`root`@`localhost`*/ /*!50003 TRIGGER `t_bi` BEFORE INSERT ON `t` FOR EACH ROW BEGIN SET @saved_sql_mode = 'NO_BACKSLASH_ESCAPES'; END */;;\n\
        DELIMITER ;\n\
        INSERT INTO `t` VALUES (1);\n\
        /*!50003 SET sql_mode = @saved_sql_mode */ ;\n\
        INSERT INTO `t` VALUES ('\\'); DROP DATABASE other; -- ');\n";
    assert!(refused(chain).contains("variable"), "{}", refused(chain));
    for text in [
        "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW SET @x = 1;",
        "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW SET @`saved_sql_mode` = 'ANSI';",
        "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW SET NEW.a = (@x := 1);",
        "DELIMITER ;;\nCREATE PROCEDURE p() BEGIN SELECT 'ANSI' INTO @old_sql_mode; END ;;\nDELIMITER ;\n",
        "DELIMITER ;;\nCREATE FUNCTION f() RETURNS int BEGIN SET @x = 1; RETURN 1; END ;;\nDELIMITER ;\n",
        "CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO SET @@session.sql_mode = 'ANSI_QUOTES';",
        // The definer's `@` is allowed only before the object kind, and only once.
        "CREATE DEFINER='a'@'b'@x PROCEDURE p() SELECT 1;",
        "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW SET definer = 'a'@x;",
        "CREATE @x TABLE t (a int);",
    ] {
        assert!(refused(text).contains("variable"), "{text}");
    }
    refused("CREATE TABLE t SELECT @saved_sql_mode := 'ANSI_QUOTES' AS m;");
}

#[test]
fn set_from_a_user_variable_mysqldump_did_not_save_is_refused() {
    all_refused(&[
        "SET sql_mode = @x;",
        "SET sql_mode=@x;",
        "SET sql_mode = @`x`;",
        "SET sql_mode = @x := 'ANSI_QUOTES';",
        "SET time_zone = @x;",
        "SET sql_mode = @saved_cs_client;",
    ]);
}

#[test]
fn ordinary_inserts_and_definers_still_pass() {
    let text = "INSERT INTO `t` VALUES (1,'a@b.example','SET @x = 1'),(2,NULL,'@@sql_mode');\n\
        CREATE TABLE `u` (`e` varchar(9) DEFAULT '@x') COMMENT 'a@b';\n\
        CREATE ALGORITHM=UNDEFINED DEFINER=`root`@`localhost` SQL SECURITY DEFINER VIEW `v` AS SELECT 1 AS `a`;\n\
        DELIMITER ;;\n\
        /*!50003 CREATE*/ /*!50017 DEFINER=`root`@`localhost`*/ /*!50003 TRIGGER `t_bi` BEFORE INSERT ON `t` FOR EACH ROW SET NEW.e = 'x@y' */;;\n\
        DELIMITER ;\n";
    let allowed = scan_text_with(text, true);
    assert!(allowed.is_ok(), "{allowed:?}");
    // The trigger needs the opt-in.
    assert!(matches!(
        scan_text(text),
        Err(BackupError::UnreadableDump(head::ROUTINE))
    ));
}
