//! BACKUP-001 round 8: forms `mysqldump` does not write, outside and inside a routine block.

use super::*;

fn why(text: &str) -> &'static str {
    match scan_text_with(text, true) {
        Err(BackupError::UnreadableDump(why)) => why,
        other => panic!("{text:?} must be refused as unreadable, got {other:?}"),
    }
}

fn block(body: &str) -> String {
    format!("DELIMITER ;;\nCREATE PROCEDURE p() {body} ;;\nDELIMITER ;\n")
}

#[test]
fn outside_a_block_only_the_comments_and_strings_of_mysqldump_are_read() {
    for text in [
        "/* c */ USE a;\n",
        "USE a /* c */;\n",
        "# c\nUSE a;\n",
        "USE a; -- c\n",
        " -- c\nUSE a;\n",
        "USE a -- c\n;\n",
        "USE\n-- c\na;\n",
        "/*! USE a\n-- c\n*/;\n",
        "INSERT INTO t VALUES ('a\nb');\n",
        "INSERT INTO t VALUES ('a\\\nb');\n",
    ] {
        assert!(
            why(text).contains("where mysqldump writes none"),
            "{text:?}"
        );
    }
    for body in [
        "/* c */ SELECT 1",
        "SELECT 1 # c\n",
        "SELECT 1 -- c\n",
        "SELECT 'a\nb'",
    ] {
        let got = scan_text_with(&block(body), true);
        assert!(got.is_ok(), "{body:?}: {got:?}");
    }
}

#[test]
fn comment_marks_the_client_reads_differently_are_refused_everywhere() {
    for (body, reason) in [
        ("SELECT 1 --- 2", "does not start a comment"),
        ("SELECT 1--2", "does not start a comment"),
        ("SELECT 1 --#", "does not start a comment"),
        ("SELECT `a\nb`", "line end in a quoted name"),
        ("SELECT 1 --/**/2", "does not start a comment"),
        ("SELECT 1 /*! ;; */", "ends inside a version comment"),
        ("SELECT 1 /* /*! */", "comment inside a comment"),
        ("SELECT 1 /*/*/", "comment inside a comment"),
        ("SELECT 1 /* a /* b */", "comment inside a comment"),
        ("SELECT /*! 1 */*2", "opens a comment"),
        ("SELECT /*!050000 1 */", "the first not 0"),
        ("SELECT /*!00000 1 */", "the first not 0"),
    ] {
        assert!(why(&block(body)).contains(reason), "{body}");
        assert!(
            why(&format!("{body};\n")).contains(reason)
                || body.contains("/* ")
                || body.contains("/*/"),
            "{body}"
        );
    }
    assert!(why("--x\nUSE a;\n").contains("does not start a comment"));
}

#[test]
fn a_line_longer_than_the_client_reads_at_once_is_refused() {
    let line = |n: usize| format!("INSERT INTO t VALUES ('{}');\n", "x".repeat(n));
    assert!(scan_text(&line(1_000_000)).is_ok());
    assert!(why(&line(1_100_000)).contains("longer than the client reads"));
}

#[test]
fn a_routine_cannot_replace_or_undo_server_objects() {
    for body in [
        "CREATE OR REPLACE DATABASE other",
        "CREATE OR REPLACE USER x",
        "CREATE OR REPLACE ROLE x",
        "CREATE OR REPLACE SERVER x FOREIGN DATA WRAPPER mysql OPTIONS (HOST 'h')",
        "DROP UNDO TABLESPACE u",
        "CREATE FUNCTION f RETURNS STRING SONAME 'x.so'",
        "SET PERSIST_ONLY max_connections = 1",
        "RESET MASTER",
        "RESTART",
        "CLONE LOCAL DATA DIRECTORY = '/x'",
        "BINLOG 'x'",
        "CHANGE MASTER TO MASTER_HOST = 'h'",
        "CHANGE REPLICATION SOURCE TO SOURCE_HOST = 'h'",
        "START REPLICA",
        "STOP SLAVE",
        "ALTER INSTANCE RELOAD TLS",
        "IMPORT TABLE FROM '/x.sdi'",
        "SET DEFAULT ROLE r TO u",
        "CREATE TABLE f (a int) ENGINE=FEDERATED CONNECTION='mysql://u@h/d/t'",
        "CREATE TABLE f (a int) ENGINE = 'federated'",
        "CREATE TABLE f (a int) ENGINE='f\\ederated'",
        "STOP ALL SLAVES",
        "USE other",
    ] {
        let text = block(&format!("BEGIN {body}; END"));
        assert!(scan_text_with(&text, true).is_err(), "{body}");
    }
    for body in [
        "SELECT a FROM t USE INDEX (k)",
        "CREATE TEMPORARY TABLE x (a int) ENGINE=MEMORY",
        "REPLACE INTO t VALUES (1)",
        "SELECT REPLACE(a, 'x', 'y') FROM t",
    ] {
        let got = scan_text_with(&block(&format!("BEGIN {body}; END")), true);
        assert!(got.is_ok(), "{body}: {got:?}");
    }
}

#[test]
fn load_file_is_refused_in_backticks_too() {
    for name in ["load_file", "`load_file`", "`LOAD_FILE `"] {
        let text = format!("CREATE VIEW v AS SELECT {name}('/etc/passwd');\n");
        assert!(scan_text(&text).is_err(), "{name}");
    }
}

/// `new.s` after `NEXT VALUE FOR` is a sequence in a database called `new`.
#[test]
fn a_sequence_after_next_value_for_is_a_database_name() {
    let text =
        "CREATE TRIGGER g BEFORE INSERT ON t FOR EACH ROW SET NEW.a = NEXT VALUE FOR new.s;\n";
    let scan = scan_text_with(text, true).unwrap();
    assert!(scan.references.iter().any(|n| n == "new"), "{scan:?}");
}

/// Round 9: a MariaDB client compares `delimiter` without accents and drops the newline after it, and
/// MySQL 8.0 joins such a letter to the word before a comment.
#[test]
fn bytes_above_0x7f_count_only_in_strings_names_and_comments() {
    let bytes =
        |dump: &[u8], routines| match scan_dump_with(&mut std::io::Cursor::new(dump), routines) {
            Err(BackupError::UnreadableDump(why)) => why,
            other => panic!("{dump:?} must be refused as unreadable, got {other:?}"),
        };
    for dump in [
        &b"CREATE OR REPLACE VIEW /*!99999\nd\xE9limiter */ -\n- tenant_a.\nother.v AS SELECT 1;\n"
            [..],
        b"CREATE VIEW v AS SELECT * FROM /*!99999\nd\xE9limiter */ -\n- tenant_a.\nother.t;\n",
        "USE tenant_a\u{e9};\n".as_bytes(),
        "DELIMITER ;;\nCREATE PROCEDURE p() SELECT 1; SET sql_mod/**/\u{e9} = 'ANSI_QUOTES' ;;\n"
            .as_bytes(),
    ] {
        assert!(bytes(dump, true).contains("above 0x7F"), "{dump:?}");
    }
    for letter in [b"\xE9", b"\xC8"] {
        let mut dump = b"DELIMITER ;;\nCREATE PROCEDURE p() SELECT _binary'\nd".to_vec();
        dump.extend_from_slice(letter);
        dump.extend_from_slice(b"limiter',1-\n- '\n;DROP DATABASE other; -- ' ;;\nDELIMITER ;\n");
        assert!(bytes(&dump, true).contains("joins to the next line"));
    }
    assert!(scan_text("CREATE TABLE `t` (`a` varchar(9) DEFAULT user());\n").is_ok());
    let view = "CREATE VIEW `v\u{e9}` AS SELECT '\u{e9}' AS `a` FROM `t` USE INDEX (`k`);\n";
    assert!(scan_text(view).is_ok());
}
