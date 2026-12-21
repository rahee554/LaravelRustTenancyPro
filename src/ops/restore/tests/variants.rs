//! Dump shapes real `mysqldump` versions write are read; the ways to make the scanner and the
//! `mysql` client disagree, or to leave the tenant's database from inside a body, are refused.

use super::*;

/// Refused even with `--allow-routines`, the more permissive mode, so routine bodies reach the
/// deny list instead of the blanket routine refusal.
fn refused(text: &str) {
    let got = scan_text_with(text, true);
    assert!(
        matches!(got, Err(BackupError::UnreadableDump(_))),
        "{text:?} must be refused as unreadable, got {got:?}"
    );
}

fn scan(text: &str) -> DumpScan {
    scan_text(text).unwrap_or_else(|e| panic!("{text:?} must be accepted: {e}"))
}

#[test]
fn control_bytes_the_client_and_server_read_differently_are_refused() {
    for text in [
        "--\x0B\nUSE tenant_a;\n",
        "--\x0Bx\nDROP DATABASE other;\n",
        "--\x0C DROP DATABASE other;\n",
        "--\x01 x\nUSE b;\n",
        "USE a;\x0B USE b;\n",
        "USE\x0Ba;\n",
        "USE a;\x0C\n",
        "USE a;\x7F\n",
    ] {
        refused(text);
    }
    // Inside a comment or a string a control byte is just text.
    scan("-- a\x0B b\nUSE a;\n");
    scan("/* a\x0B */ USE a;\n");
    scan("INSERT INTO t VALUES ('a\x0Bb');\n");
}

#[test]
fn only_ascii_safe_client_charsets_are_accepted() {
    for text in [
        "SET NAMES gbk;",
        "SET NAMES sjis;",
        "SET NAMES cp932;",
        "SET NAMES big5;",
        "SET NAMES utf8mb4 COLLATE gbk_chinese_ci;",
        "SET NAMES 'gbk';",
        "SET NAMES;",
        "SET NAMES DEFAULT;",
        "SET character_set_client = gbk;",
        "SET character_set_client = 'sjis';",
        "SET character_set_results = cp932;",
        "SET collation_connection = gbk_bin;",
        "SET @x = 'gbk';",
        "SET @saved_cs_client = @@character_set_database;",
        "SET @saved_cs_client = 'gbk';",
        "SET character_set_client = @saved_cs_results;",
        "SET character_set_client = @x;",
        "/*!40101 SET NAMES gbk */;",
    ] {
        refused(text);
    }
}

fn refused_bytes(bytes: &[u8]) {
    let got = scan_dump_with(&mut std::io::Cursor::new(bytes.to_vec()), true);
    assert!(
        matches!(got, Err(BackupError::UnreadableDump(_))),
        "{bytes:?} must be refused as unreadable, got {got:?}"
    );
}

/// C1 regression: the `mysql` client starts a `--` comment for every byte its charset calls
/// whitespace (vertical tab, form feed, and 0xA0 in `latin1`). Read as `- -`, a quote after such a
/// byte would open a string in the scanner that hides the next lines from it while the server runs
/// them. Every such byte after `--` refuses the dump.
#[test]
fn a_quote_after_an_odd_dash_dash_cannot_hide_a_statement() {
    let cases: [&[u8]; 6] = [
        b"--\x0B '\nDROP DATABASE other;\n-- '\n",
        b"--\x0C '\nDROP DATABASE other;\n-- '\n",
        b"--\xA0 '\nDROP DATABASE other;\n-- '\n",
        b"--\xC2\xA0'\nUSE other;\n-- '\n",
        b"--\x85\"\nUSE other;\n-- \"\n",
        b"INSERT INTO t VALUES (1)--\x0B ';\nDROP DATABASE other;\n';\n",
    ];
    for bytes in cases {
        refused_bytes(bytes);
    }
    // The comment shapes `mysqldump` writes are still comments.
    for comment in ["--\n", "-- x\n", "--\tx\n", "--\r\n", "-- é\n"] {
        assert_eq!(
            scan(&format!("{comment}USE a;\n")).names,
            ["a"],
            "{comment:?}"
        );
    }
}

/// C2 regression: `SET NAMES` and `character_set_*` accept only the utf8 family, whatever the case
/// or quoting of the variable name. `latin1` reads 0xA0 as a space, so a word this scanner keeps
/// whole (`DO\xA0DROP\xA0DATABASE\xA0other`) would be three words to the server.
#[test]
fn charsets_off_the_allow_list_are_refused_in_any_spelling() {
    for text in [
        "SET CHARACTER_SET_CLIENT = gbk;",
        "SET Character_Set_Client = sjis;",
        "SET `character_set_client` = big5;",
        "/*!40101 SET CHARACTER_SET_RESULTS = cp932 */;",
        "SET CHARACTER_SET_CONNECTION = latin1;",
        "SET NAMES latin1;",
        "SET NAMES ascii;",
        "SET NAMES binary;",
        "SET NAMES cp1252;",
        "SET NAMES utf8mb4 COLLATE latin1_swedish_ci;",
        "SET COLLATION_CONNECTION = latin1_swedish_ci;",
        "/*!50003 SET character_set_client = latin1 */ ;",
    ] {
        refused(text);
    }
    for text in [
        "SET NAMES UTF8MB4;",
        "SET NAMES utf8mb3;",
        "SET CHARACTER_SET_CLIENT = utf8mb4;",
        "SET character_set_results = 'utf8';",
        "SET COLLATION_CONNECTION = utf8mb4_bin;",
    ] {
        scan(text);
    }
    refused_bytes(
        b"SET NAMES latin1;\nCREATE EVENT e ON SCHEDULE AT NOW() DO\xA0DROP\xA0DATABASE\xA0other;\n",
    );
}

#[test]
fn what_mysqldump_writes_for_charsets_is_accepted() {
    for text in [
        "/*!40101 SET @OLD_CHARACTER_SET_CLIENT=@@CHARACTER_SET_CLIENT */;",
        "/*!40101 SET @OLD_CHARACTER_SET_RESULTS=@@CHARACTER_SET_RESULTS */;",
        "/*!40101 SET @OLD_COLLATION_CONNECTION=@@COLLATION_CONNECTION */;",
        "/*!50503 SET NAMES utf8mb4 */;",
        "/*!40101 SET NAMES utf8 */;\r\n",
        "SET NAMES utf8mb4 COLLATE utf8mb4_0900_ai_ci;",
        "/*!40101 SET CHARACTER_SET_CLIENT=@OLD_CHARACTER_SET_CLIENT */;",
        "/*!40101 SET CHARACTER_SET_RESULTS=@OLD_CHARACTER_SET_RESULTS */;",
        "/*!40101 SET COLLATION_CONNECTION=@OLD_COLLATION_CONNECTION */;",
        "/*!50003 SET @saved_cs_client      = @@character_set_client */ ;",
        "/*!50003 SET @saved_cs_results     = @@character_set_results */ ;",
        "/*!50003 SET @saved_col_connection = @@collation_connection */ ;",
        "/*!50003 SET character_set_client  = utf8mb4 */ ;",
        "/*!50003 SET collation_connection  = utf8mb4_0900_ai_ci */ ;",
        "/*!50003 SET character_set_client  = @saved_cs_client */ ;",
        "/*!50003 SET collation_connection  = @saved_col_connection */ ;",
        "/*!50003 SET @saved_time_zone      = @@time_zone */ ;",
        "/*!50003 SET time_zone             = 'SYSTEM' */ ;",
        "/*!50003 SET time_zone             = @saved_time_zone */ ;",
        "/*!40014 SET @OLD_UNIQUE_CHECKS=@@UNIQUE_CHECKS, UNIQUE_CHECKS=0 */;",
        "/*!40014 SET UNIQUE_CHECKS=@OLD_UNIQUE_CHECKS */;",
        "/*!40101 SET @OLD_SQL_MODE=@@SQL_MODE, SQL_MODE='NO_AUTO_VALUE_ON_ZERO' */;",
    ] {
        scan(text);
    }
    // A saved variable only restores the setting it saved.
    refused("SET character_set_client = @OLD_COLLATION_CONNECTION;");
    refused("SET @OLD_UNIQUE_CHECKS = @@character_set_client;");
}

#[test]
fn bodies_cannot_reach_other_databases_users_or_grants() {
    for text in [
        "CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO DROP DATABASE other;",
        "CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO DROP SCHEMA IF EXISTS other;",
        "CREATE EVENT e ON SCHEDULE AT NOW() DO CREATE DATABASE x;",
        "CREATE EVENT e ON SCHEDULE AT NOW() DO ALTER DATABASE x CHARACTER SET gbk;",
        "CREATE EVENT e ON SCHEDULE AT NOW() DO GRANT ALL ON *.* TO x;",
        "CREATE EVENT e ON SCHEDULE AT NOW() DO CREATE USER x;",
        "CREATE EVENT e ON SCHEDULE AT NOW() DO SET PASSWORD = 'x';",
        "CREATE EVENT e ON SCHEDULE AT NOW() DO SET GLOBAL sql_mode = '';",
        "CREATE EVENT e ON SCHEDULE AT NOW() DO RENAME TABLE a TO b;",
        "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW DROP DATABASE other;",
        "DELIMITER ;;\nCREATE PROCEDURE p() BEGIN USE other; END ;;\nDELIMITER ;\n",
        "DELIMITER ;;\nCREATE PROCEDURE p() BEGIN DROP DATABASE other; END ;;\nDELIMITER ;\n",
        "DELIMITER ;;\nCREATE PROCEDURE p() BEGIN /*! GRANT ALL ON *.* TO x */; END ;;\nDELIMITER ;\n",
        "DELIMITER ;;\nCREATE PROCEDURE p() BEGIN DROP /**/ USER x; END ;;\nDELIMITER ;\n",
    ] {
        refused(text);
    }
}

#[test]
fn ordinary_routine_bodies_are_still_accepted_with_the_opt_in() {
    let trigger = "DELIMITER ;;\n\
         /*!50003 CREATE*/ /*!50017 DEFINER=`root`@`localhost`*/ /*!50003 TRIGGER `t_bi` BEFORE INSERT ON `t` FOR EACH ROW BEGIN\n\
           SET NEW.created_by = USER(); SET NEW.db = DATABASE(); END */;;\n\
         DELIMITER ;\n";
    let got = scan_text_with(trigger, true);
    assert!(got.is_ok(), "{got:?}");
    assert!(scan_text(trigger).is_err(), "not without the opt-in");
    scan("CREATE TABLE `database` (`user` int, `use` int, `grant` int);");
}

#[test]
fn real_dump_shapes_are_read() {
    let crlf = "-- MySQL dump 10.13  Distrib 8.0.36\r\n--\r\n-- Host: localhost    Database: tenant_a\r\n\
        /*!40101 SET @OLD_CHARACTER_SET_CLIENT=@@CHARACTER_SET_CLIENT */;\r\n\
        /*!50503 SET NAMES utf8mb4 */;\r\n\
        CREATE DATABASE /*!32312 IF NOT EXISTS*/ `tenant_a` /*!40100 DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci */ /*!80016 DEFAULT ENCRYPTION='N' */;\r\n\
        USE `tenant_a`;\r\n\
        DROP TABLE IF EXISTS `t`;\r\n\
        CREATE TABLE `t` (\r\n  `id` int NOT NULL,\r\n  PRIMARY KEY (`id`)\r\n) ENGINE=InnoDB;\r\n\
        LOCK TABLES `t` WRITE;\r\n/*!40000 ALTER TABLE `t` DISABLE KEYS */;\r\n\
        INSERT INTO `t` VALUES (1),(2);USE `tenant_a`;INSERT INTO `t` VALUES (3);\r\n\
        /*!40000 ALTER TABLE `t` ENABLE KEYS */;\r\nUNLOCK TABLES;\r\n\
        -- Dump completed on 2026-12-20 10:00:00\r\n";
    let scanned = scan(crlf);
    assert_eq!(scanned.names, ["tenant_a"]);
    assert_eq!(scanned.switches, ["tenant_a"]);
    assert!(scanned.complete);
    // Quoted identifiers with backticks and a name that is a keyword.
    assert_eq!(scan("USE `we``ird`;").switches, ["we`ird"]);
    assert_eq!(scan("USE `use`;").switches, ["use"]);
}

#[test]
fn only_use_and_create_database_are_switches() {
    let s = scan(
        "-- Host: x    Database: h\nDROP TABLE `q`.`t`;\nUSE a;\nCREATE DATABASE IF NOT EXISTS `b`;\n",
    );
    assert_eq!(s.names, ["h", "q", "a", "b"]);
    assert_eq!(s.switches, ["a", "b"]);
    assert!(scan("INSERT INTO `q`.`t` VALUES (1);").switches.is_empty());
}

#[test]
fn switches_to_another_database_are_refused_even_when_forced() {
    let own = vec!["tenant_a".to_owned()];
    assert!(check_switches("tenant_a", &own).is_ok());
    assert!(
        check_switches("tenant_a", &[]).is_ok(),
        "a dump without USE is fine"
    );
    for found in [
        vec!["tenant_b".to_owned()],
        vec!["tenant_a".into(), "tenant_b".into()],
    ] {
        assert!(matches!(
            check_switches("tenant_a", &found),
            Err(BackupError::ForeignSwitch { .. })
        ));
    }
    let text = check_switches("tenant_a", &["tenant_b".to_owned()])
        .unwrap_err()
        .to_string();
    assert!(
        text.contains("tenant_b") && text.contains("--force cannot"),
        "{text}"
    );
}
