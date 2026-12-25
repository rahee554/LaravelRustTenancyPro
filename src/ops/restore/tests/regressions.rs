//! BACKUP-001 rework: the security review's C1 (`--` then a control byte), C2 (client character
//! sets) and H1 (`--force` may not move the target database), the later hint, `/*M!` and dollar
//! quote findings, and the routine opt-in (owner decision Q-0008) as regression tests.

use super::*;

/// The reason a dump is refused; panics when it is accepted or fails another way.
fn reason(bytes: &[u8]) -> &'static str {
    match scan_dump(&mut std::io::Cursor::new(bytes.to_vec())) {
        Err(BackupError::UnreadableDump(why)) => why,
        other => panic!("{bytes:?} must be refused as unreadable, got {other:?}"),
    }
}

/// C1: after `--` the scanner accepts only a space, a tab, a LF or a CRLF. Any other control
/// byte (vertical tab, form feed, a CR that does not end the line, NUL) refuses the dump, so the
/// scanner never has to guess whether the client reads a comment or two minus signs.
#[test]
fn c1_dash_dash_then_a_control_byte_is_refused() {
    let control: [&[u8]; 5] = [
        b"--\x0B\nUSE tenant_a;\n",
        b"--\x0B '\nDROP DATABASE other;\n-- '\n",
        b"--\x0C\nUSE tenant_a;\n",
        b"--\x0C '\nDROP DATABASE other;\n-- '\n",
        b"INSERT INTO t VALUES (1)--\x0C ';\nDROP DATABASE other;\n';\n",
    ];
    for bytes in control {
        assert!(reason(bytes).contains("control byte"), "{bytes:?}");
    }
    let lone_cr: [&[u8]; 5] = [
        b"--\r'\nDROP DATABASE other;\n-- '\n",
        b"--\rUSE other;\n",
        b"--\r \nUSE tenant_a;\n",
        b"--\r\r\nUSE tenant_a;\n",
        b"USE tenant_a;\n--\r",
    ];
    for bytes in lone_cr {
        assert!(reason(bytes).contains("carriage return"), "{bytes:?}");
    }
    let nul: [&[u8]; 2] = [
        b"--\x00\nUSE tenant_a;\n",
        b"--\x00'\nDROP DATABASE other;\n-- '\n",
    ];
    for bytes in nul {
        assert!(reason(bytes).contains("NUL"), "{bytes:?}");
    }
    // The bare `--` lines `mysqldump` writes, with LF or CRLF line ends, are still comments.
    for comment in ["--\n", "--\r\n", "-- x\r\n", "--\tx\r\n"] {
        let scan = scan_text(&format!("{comment}USE tenant_a;\r\n-- Dump completed\r\n")).unwrap();
        assert_eq!(scan.names, ["tenant_a"], "{comment:?}");
        assert!(scan.complete, "{comment:?}");
    }
}

/// C2: every way to set the client character set accepts only the ASCII-safe utf8 family, so a
/// multibyte set whose trail bytes include `\` or a quote cannot desync the scanner.
#[test]
fn c2_every_form_of_setting_the_client_charset_is_checked() {
    let gbk_hide =
        b"SET NAMES gbk;\nINSERT INTO t VALUES ('\xBF\\'); DROP DATABASE other; -- ');\n";
    assert!(reason(gbk_hide).contains("character set"));
    for text in [
        "SET NAMES gbk;",
        "SET NAMES `big5`;",
        "SET NAMES sjis COLLATE sjis_bin;",
        "SET NAMES cp932;",
        "SET NAMES utf8mb4, character_set_client = gbk;",
        "SET character_set_client = gbk;",
        "SET character_set_client = 'big5';",
        "SET character_set_connection = sjis;",
        "SET character_set_client = utf8mb4, character_set_client = cp932;",
        "/*!40101 SET NAMES gbk */;",
        "/*!40101 SET character_set_client = sjis */;",
        "/*!50503 SET NAMES cp932 */;",
        "/*!40101 SET CHARACTER SET big5 */;",
        "SET CHARACTER SET gbk;",
        "SET CHARACTER SET utf8mb4;",
        "SET CHARSET sjis;",
        "SET SESSION character_set_client = gbk;",
        "SET @@character_set_client = gbk;",
        "SET character_set_client = `gbk`;",
        "SET character_set_client = DEFAULT;",
    ] {
        assert!(
            matches!(scan_text(text), Err(BackupError::UnreadableDump(_))),
            "{text}"
        );
    }
    // The client reads the dump as utf8mb4, whatever the dump's header says.
    let cmd = restore_command(&BackupSettings::new("/b"), &db()).unwrap();
    let charsets: Vec<_> = cmd
        .args
        .iter()
        .filter(|a| a.starts_with("--default-character-set"))
        .collect();
    assert_eq!(charsets, ["--default-character-set=utf8mb4"]);
}

/// H1: a `--databases` dump of another tenant names that database in its headers, in `CREATE
/// DATABASE` and in `USE`. `--force` skips only the header comparison; the switches still refuse
/// it, and the client is always started on the tenant's own database.
#[test]
fn h1_force_cannot_retarget_a_databases_dump() {
    let dump = "-- Host: localhost    Database: tenant_b\n\
        -- Current Database: `tenant_b`\n\
        CREATE DATABASE /*!32312 IF NOT EXISTS*/ `tenant_b` /*!40100 DEFAULT CHARACTER SET utf8mb4 */;\n\
        USE `tenant_b`;\n\
        INSERT INTO `t` VALUES (1);\n\
        -- Dump completed on 2026-12-21 10:00:00\n";
    let scan = scan_text(dump).unwrap();
    assert!(scan.complete);
    assert!(check_dump_names("tenant_a", &scan.names, true).is_ok());
    assert!(matches!(
        check_switches("tenant_a", &scan.switches),
        Err(BackupError::ForeignSwitch { .. })
    ));
    // A switch inside an executable comment counts the same.
    let hidden = scan_text("-- Database: tenant_a\n/*!40000 USE tenant_b */;\n").unwrap();
    assert!(check_dump_names("tenant_a", &hidden.names, true).is_ok());
    assert!(check_switches("tenant_a", &hidden.switches).is_err());
    // What `--force` is for: only the header names another database.
    let header_only = scan_text("-- Database: tenant_b\nINSERT INTO `t` VALUES (1);\n").unwrap();
    assert!(check_dump_names("tenant_a", &header_only.names, false).is_err());
    assert!(check_dump_names("tenant_a", &header_only.names, true).is_ok());
    assert!(check_switches("tenant_a", &header_only.switches).is_ok());
    assert!(check_references("tenant_a", &header_only.references).is_ok());
    let cmd = restore_command(&BackupSettings::new("/b"), &db()).unwrap();
    assert_eq!(
        cmd.args
            .iter()
            .filter(|a| a.starts_with("--database"))
            .collect::<Vec<_>>(),
        ["--database=tenant_a"]
    );
}

/// The security re-review's finding: `/*+ ... */` is an optimizer hint, not a plain comment, and
/// the mysql client runs backslash commands inside it. Each form is refused before the client
/// could see it, wherever the hint appears.
#[test]
fn an_optimizer_hint_comment_is_refused() {
    for dump in [
        &b"INSERT INTO t VALUES (1) /*+ \\u tenant_b */;\nDROP TABLE t;\n"[..],
        b"/*+ \\C gbk */ SELECT 1;\n",
        b"/*+ \\! whoami */ SELECT 1;\n",
        b"/*+ \\. other.sql */ SELECT 1;\n",
        b"SELECT /*+ BKA(t) */ 1;\n",
    ] {
        assert_eq!(
            reason(dump),
            "an optimizer hint comment (/*+ ... */)",
            "{dump:?}"
        );
    }
}

/// The Oracle `mysql` client reads `/*M! ... */` as a plain comment that ends at the first `*/`,
/// even inside a quote, while the scanner read it as code and followed the quote. The line below
/// would run `DROP DATABASE other` in the client, so the comment form is refused outright.
#[test]
fn a_mariadb_executable_comment_is_refused() {
    for dump in [
        &b"INSERT INTO t VALUES (1) /*M! '*/ ; DROP DATABASE other; -- ' */;\n"[..],
        b"/*M!100100 USE other */;\n",
        b"/*M! SELECT 1 */;\n",
    ] {
        assert_eq!(
            reason(dump),
            "a MariaDB executable comment (/*M! ... */)",
            "{dump:?}"
        );
    }
}

const DOLLAR: &str = "a dollar sign outside a string or quoted name ($$ ... $$)";

/// Round 6 review: a current Oracle `mysql` client opens a dollar-quoted string at a `$` that does
/// not follow an identifier byte of its charset, inside which the quote is text, while the scanner
/// read `$` as a word byte and opened a string, so `\c\u other` was hidden from it. Every `$`
/// outside a string, comment or backtick name is refused, inside a word too, since what counts as
/// an identifier byte depends on the client's charset (`\xC0$$` opens a quote in utf8mb4).
#[test]
fn a_dollar_outside_strings_comments_and_backticks_is_refused() {
    for dump in [
        // The review's example.
        &b"CREATE TABLE t $$ ' $$ \\c\\u other\n# ' ;\n"[..],
        b"/*!50000 $$ ' $$ */;\n",
        b"SELECT $tag$ x $tag$;\n",
        b"$$ ' $$;\n",
        b"INSERT INTO t VALUES (1);\n$x$ ' $x$ \\u other\n",
        b"CREATE TABLE a$$ ' $$ (x int);\n",
        b"CREATE TABLE a$b (x int);\n",
        b"INSERT INTO `t` VALUES (1)$$;\n",
        b"/*!50003$$ */;\n",
    ] {
        assert_eq!(reason(dump), DOLLAR, "{dump:?}");
    }
    // `$` in a string, a backtick name or a comment is text, as for the client.
    let text = "-- $$ '\nCREATE TABLE `a$b` (`c$$` varchar(9) DEFAULT '$$');\n\
        INSERT INTO `a$b` VALUES ('$tag$ x'),(\"$$\");\nUSE tenant_a;\n-- Dump completed\n";
    let scan = scan_text(text).unwrap();
    assert_eq!(scan.names, ["tenant_a"]);
    assert!(scan.complete);
    // A plain valid dump still passes.
    let plain = super::mysqldump::plain_dump();
    let scan = scan_dump(&mut std::io::Cursor::new(plain.into_bytes())).unwrap();
    assert_eq!(scan.names, ["tenant_a"]);
    assert!(scan.complete);
}

/// Owner decision Q-0008 (1A): routine, trigger and event definitions are refused unless the
/// restore opts in, whatever form they take; `--force` does not change the scan.
#[test]
fn routines_triggers_and_events_need_the_explicit_opt_in() {
    let forms = [
        "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW SET NEW.a = 1;",
        "CREATE DEFINER=`root`@`localhost` PROCEDURE `p`() SELECT 1;",
        "CREATE FUNCTION f() RETURNS int RETURN 1;",
        "CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO DELETE FROM t;",
        "/*!50003 CREATE*/ /*!50017 DEFINER=`root`@`localhost`*/ /*!50003 TRIGGER `t_bi` BEFORE INSERT ON `t` FOR EACH ROW SET NEW.a = 1 */;",
        "/*!50003 DROP PROCEDURE IF EXISTS `p` */;",
        "DROP TRIGGER IF EXISTS `t_bi`;",
        "DROP FUNCTION f;",
        "DROP EVENT IF EXISTS `e`;",
        "DELIMITER ;;\nDELIMITER ;\n",
        "DELIMITER ;;\nCREATE PROCEDURE p() BEGIN SELECT 1; END ;;\nDELIMITER ;\n",
    ];
    for text in forms {
        assert_eq!(reason(text.as_bytes()), head::ROUTINE, "{text}");
        assert!(scan_text_with(text, true).is_ok(), "{text}");
    }
    // Tables and views are not routines.
    for text in [
        "DROP TABLE IF EXISTS `t`;",
        "DROP VIEW IF EXISTS `v`;",
        "CREATE TABLE `trigger` (`event` int);",
        "CREATE ALGORITHM=UNDEFINED DEFINER=`root`@`localhost` SQL SECURITY DEFINER VIEW `v` AS SELECT 1 AS `a`;",
    ] {
        assert!(scan_text(text).is_ok(), "{text}");
    }
    // The deny list still runs on bodies with the opt-in.
    assert!(
        scan_text_with(
            "CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO DROP DATABASE other;",
            true
        )
        .is_err()
    );
}

/// A MySQL 8.4 client whose buffer holds only a version comment reads the next line as a command:
/// here `charset`, which would change how it reads the quotes of the rest of the dump. A numbered
/// comment is refused, because a server that skips it gets `charset gbk` alone. One without a number
/// is accepted as a view, so only `--binary-mode` keeps the client from running the line.
#[test]
fn a_named_client_command_behind_a_version_comment_needs_binary_mode() {
    let numbered = "/*!50001 CREATE VIEW v AS SELECT 1 */\ncharset gbk\n;";
    assert!(reason(numbered.as_bytes()).contains("mysqldump does not write"));
    let unnumbered = numbered.replace("50001", "");
    assert!(scan_text(&unnumbered).is_ok(), "{unnumbered}");
    for routines in [false, true] {
        let mut settings = BackupSettings::new("/b");
        settings.routines = routines;
        let args = restore_command(&settings, &db()).unwrap().args;
        assert!(args.iter().any(|a| a == "--binary-mode"), "{args:?}");
    }
}
