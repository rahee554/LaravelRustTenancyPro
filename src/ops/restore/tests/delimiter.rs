//! BACKUP-001 round 7: the scanner may see a `DELIMITER` line, a line end and a statement end only
//! where the `mysql` client does (`client/mysql.cc`: `read_and_execute`, `find_command`, `add_line`),
//! and no text the client sends along may change how the rest of the dump is read.

use super::*;

fn why(text: &str) -> &'static str {
    match scan_text_with(text, true) {
        Err(BackupError::UnreadableDump(why)) => why,
        other => panic!("{text:?} must be refused as unreadable, got {other:?}"),
    }
}

/// Accepted without the opt-in too.
fn scan(text: &str) {
    let got = scan_text(text);
    assert!(got.is_ok(), "{text:?}: {got:?}");
}

const PROC: &str = "CREATE PROCEDURE p() BEGIN SELECT 1; END";

#[test]
fn delimiter_counts_only_alone_on_its_own_line() {
    let ok = format!("DELIMITER ;;\n{PROC} ;;\nDELIMITER ;\n");
    for text in [
        ok.clone(),
        ok.to_lowercase(),
        format!("-- a comment\n\nUSE a;\n{ok}USE a;\n{ok}"),
        ok.trim_end().to_owned(),
    ] {
        let got = scan_text_with(&text, true);
        assert!(got.is_ok(), "{text:?}: {got:?}");
    }
    // `mysqldump` on Windows writes CRLF, which only the client there reads as a line end.
    let crlf = scan_text_with(&ok.replace('\n', "\r\n"), true);
    assert_eq!(crlf.is_ok(), cfg!(windows), "{crlf:?}");
    for enter in [
        "USE a; DELIMITER ;;\n",
        " DELIMITER ;;\n",
        "\tDELIMITER ;;\n",
        "DELIMITERS ;;\n",
        "/*! */ DELIMITER ;;\n",
        "-- c\nDELIMITER ;;\n",
        "/*! CREATE VIEW v AS SELECT 1 */\nDELIMITER ;;\n",
        "/*! CREATE VIEW v AS SELECT 1 */ DELIMITER ;;\n",
        "/*!50003 */\nDELIMITER ;;\n",
    ] {
        let text = format!("{enter}{PROC} ;;\nDELIMITER ;\n");
        assert!(why(&text).contains("alone at the start"), "{enter:?}");
    }
    for enter in [
        "delimiter;;\n",
        "DELIMITER  ;;\n",
        "DELIMITER\t;;\n",
        "DELIMITER ;; \n",
        "DELIMITER ;; -- c\n",
        "DELIMITER ';;'\n",
    ] {
        let text = format!("{enter}{PROC} ;;\nDELIMITER ;\n");
        assert!(why(&text).contains("other than ';;'"), "{enter:?}");
    }
    assert!(why("DELIMITER").contains("alone at the start"));
}

/// The block is closed again in every case, so only the closing line itself can be the reason.
#[test]
fn a_block_is_left_only_by_its_own_line() {
    for leave in [
        " ;; DELIMITER ;\n",
        " ;;DELIMITER ;\n",
        " ;;\n DELIMITER ;\n",
        " ;;\n/* c */\nDELIMITER ;\n",
    ] {
        let text = format!("DELIMITER ;;\n{PROC}{leave}DELIMITER ;\nUSE a;\n");
        assert!(why(&text).contains("alone at the start"), "{leave:?}");
    }
    let glued = format!("DELIMITER ;;\n{PROC} ;;\ndelimiter;\n");
    assert!(why(&glued).contains("other than ';;'"));
    let twice = format!("DELIMITER ;;\n{PROC} ;;\nDELIMITER ;\nDELIMITER ;\n");
    assert!(why(&twice).contains("other than ';;'"));
}

/// The client drops the newline of such a line: the server would read `delimiter_ab.t`.
#[test]
fn a_line_the_client_joins_to_the_next_is_refused() {
    for text in [
        "CREATE VIEW v AS SELECT 1 FROM\ndelimiter_a\nb.t;\n",
        "CREATE VIEW v AS SELECT 1 FROM\nDELIMITER\nb.t;\n",
        "DELIMITER ;;\nCREATE PROCEDURE p() SELECT '\ndelimiter',1-\n- 2 ;;\nDELIMITER ;\n",
        "DELIMITER ;;\nCREATE PROCEDURE p() SELECT '\ndelimiter' -- c\n,1 ;;\nDELIMITER ;\n",
    ] {
        assert!(why(text).contains("joins to the next line"), "{text:?}");
    }
    // In the middle of a line, or ending inside a string or comment, the newline is kept.
    scan("CREATE VIEW v AS SELECT delimiter\nFROM t;\n");
    for body in ["SELECT '\ndelimiter\n'", "/* a\ndelimiter\n*/ SELECT 1"] {
        let text = format!("DELIMITER ;;\nCREATE PROCEDURE p() {body} ;;\nDELIMITER ;\n");
        assert!(scan_text_with(&text, true).is_ok(), "{body:?}");
    }
    let split = "DELIMITER ;;\nCREATE FUNCTION f(s text, delimiter varchar(9)) RETURNS int RETURN 1 ;;\nDELIMITER ;\n";
    assert!(scan_text_with(split, true).is_ok());
}

/// Everything up to `;;` reaches the server at once with multi-statements on.
#[test]
fn a_routine_text_cannot_change_how_the_server_reads_the_dump() {
    let block = |body: &str| format!("DELIMITER ;;\nCREATE PROCEDURE p() {body} ;;\nDELIMITER ;\n");
    for body in [
        "SELECT 1; SET sql_mode = 'ANSI_QUOTES'",
        "SELECT 1; SET SESSION `sql_mode` = 'NO_BACKSLASH_ESCAPES'",
        "SELECT 1; SET `sql_mode ` = ''",
        "SELECT 1; SET SQL_MODE = ''",
        "SELECT 1; SET `sql_mod\u{e9}` = 'ANSI_QUOTES'",
        "SELECT 1; SET a = 1, `sql_mod\u{e9}` = 'ANSI_QUOTES'",
        "SELECT 1; SET NAMES gbk",
        "SELECT 1; SET a = 1, NAMES gbk",
        "SELECT 1; SET CHARACTER SET gbk",
        "SELECT 1; SET CHAR SET gbk",
        "SELECT 1; SET CHARSET gbk",
        "SELECT 1; SET character_set_client = gbk",
        "SELECT 1; SET collation_connection = gbk_bin",
        "SELECT 1; SET /*!50003 NAMES */ gbk",
    ] {
        assert!(why(&block(body)).contains("sets sql_mode"), "{body}");
    }
    for body in [
        "BEGIN DECLARE a varchar(9) CHARACTER SET utf8mb4; SET a = 'sql_mode'; SELECT a; END",
        "BEGIN UPDATE t SET a = 1, b = 2; SELECT names FROM t; END",
    ] {
        let got = scan_text_with(&block(body), true);
        assert!(got.is_ok(), "{body}: {got:?}");
    }
}

/// `mysqldump` writes the `SET` statements of an event inside its block, checked as anywhere else.
#[test]
fn an_event_block_may_hold_the_set_statements_of_mysqldump() {
    let event = |set: &str| {
        format!(
            "DELIMITER ;;\n/*!50003 SET @saved_cs_client = @@character_set_client */ ;;\n{set} ;;\n\
             /*!50106 CREATE*/ /*!50106 EVENT `e` ON SCHEDULE EVERY 1 DAY DO DELETE FROM t */ ;;\n\
             /*!50003 SET character_set_client = @saved_cs_client */ ;;\nDELIMITER ;\n"
        )
    };
    let ok = event("/*!50003 SET sql_mode = 'STRICT_TRANS_TABLES' */");
    let got = scan_text_with(&ok, true);
    assert!(got.is_ok(), "{got:?}");
    assert!(why(&event("SET sql_mode = 'ANSI_QUOTES'")).contains("quotes"));
    assert!(why(&event("SET sql_notes = 0; SET sql_mode = 'ANSI'")).contains("SET statement"));
    assert!(why(&event("SET NAMES gbk")).contains("character set"));
}

#[test]
fn a_table_cannot_reach_outside_its_database() {
    for tail in [
        "(a int) AS SELECT 1 AS a",
        "SELECT 1 AS a",
        "(a int) ENGINE=FEDERATED",
        "(a int) ENGINE = 'connect'",
        "(a int) ENGINE `spider`",
        "(a int) ENGINE=InnoDB CONNECTION='mysql://u@h/other/t'",
        "(a int) DATA DIRECTORY='/tmp'",
        "(a int) INDEX DIRECTORY = '/tmp'",
        "(a int) PARTITION BY HASH (a) (PARTITION p ENGINE = MRG_MyISAM)",
    ] {
        let text = format!("CREATE TABLE `t` {tail};\n");
        assert!(why(&text).contains("CREATE TABLE with"), "{tail}");
        assert!(scan_text(&text).is_err(), "{tail}: also by default");
    }
    scan(
        "CREATE TABLE `t` (`select` int, `connection` int COMMENT 'data directory') ENGINE=MyISAM;",
    );
    scan(
        "CREATE TABLE `t` (`a` int) ENGINE=InnoDB\n/*!50100 PARTITION BY RANGE (`a`)\n\
         (PARTITION p0 VALUES LESS THAN (5) ENGINE = InnoDB) */;",
    );
}
