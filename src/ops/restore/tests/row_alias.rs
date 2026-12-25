//! `NEW.col` and `OLD.col` in a trigger are row references; the same words where a table, routine
//! or sequence name belongs are a database called `new` or `old`, and must be reported.

use super::*;

/// `body` as the body of a trigger, scanned with `--allow-routines`.
fn trigger(body: &str) -> DumpScan {
    let text = format!(
        "DELIMITER ;;\nCREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW {body} ;;\nDELIMITER ;\n"
    );
    scan_text_with(&text, true).unwrap_or_else(|e| panic!("{body}: {e:?}"))
}

/// The dump names `db` in a statement, so a restore into `tenant_a` is refused, forced or not.
fn foreign(scan: &DumpScan, db: &str, text: &str) {
    assert!(scan.references.iter().any(|n| n == db), "{text}: {scan:?}");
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

fn all_foreign(bodies: &[(&str, &str)]) {
    for (body, db) in bodies {
        foreign(&trigger(body), db, body);
    }
}

#[test]
fn new_and_old_in_a_table_position_are_databases() {
    let review =
        "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW INSERT INTO new.audit VALUES (1);";
    foreign(&scan_text_with(review, true).unwrap(), "new", review);
    all_foreign(&[
        ("INSERT INTO new.audit VALUES (1)", "new"),
        ("INSERT INTO b SELECT a FROM old.t", "old"),
        ("UPDATE new.t SET a = 1", "new"),
        ("DELETE FROM old.t", "old"),
        ("INSERT INTO b SELECT 1 FROM a JOIN new.t ON 1", "new"),
        ("INSERT INTO b SELECT 1 FROM a STRAIGHT_JOIN new.t", "new"),
        ("DROP TEMPORARY TABLE new.t", "new"),
        ("DROP TEMPORARY TABLE IF EXISTS a, new.t", "new"),
        ("CREATE TEMPORARY TABLE z LIKE new.t", "new"),
        ("CREATE TEMPORARY TABLE z (LIKE new.t)", "new"),
        ("INSERT INTO b TABLE old.t", "old"),
        // `INTO`, `FROM` and `TABLE` are optional, and modifiers may stand between.
        ("INSERT new.t VALUES (1)", "new"),
        ("INSERT IGNORE new.t VALUES (1)", "new"),
        ("REPLACE new.t VALUES (1)", "new"),
        ("UPDATE LOW_PRIORITY IGNORE new.t SET a = 1", "new"),
        ("DELETE new.t FROM a", "new"),
        ("TRUNCATE new.t", "new"),
        (
            "BEGIN SET NEW.a = 1; INSERT INTO NEW . audit VALUES (NEW.a); END",
            "NEW",
        ),
    ]);
}

#[test]
fn later_entries_of_a_table_list_are_databases() {
    all_foreign(&[
        ("INSERT INTO b SELECT 1 FROM a, new.t", "new"),
        ("INSERT INTO b SELECT 1 FROM a AS c, d e, new.t", "new"),
        ("INSERT INTO b SELECT 1 FROM (a, new.t)", "new"),
        ("INSERT INTO b SELECT 1 FROM ((new.t, a))", "new"),
        (
            "INSERT INTO b SELECT 1 FROM (SELECT 1 AS c) d, new.t",
            "new",
        ),
        (
            "INSERT INTO b SELECT 1 FROM a JOIN c ON a.x = NEW.y, new.t",
            "new",
        ),
        (
            "INSERT INTO b SELECT 1 FROM a JOIN c ON (a.x = NEW.y) JOIN (new.t) ON 1",
            "new",
        ),
        (
            "INSERT INTO b SELECT 1 FROM a JOIN c ON VALUES(x) = 1, new.t",
            "new",
        ),
        ("INSERT INTO b SELECT 1 FROM a PARTITION (p0), new.t", "new"),
        (
            "INSERT INTO b SELECT 1 FROM a IGNORE INDEX FOR ORDER BY (i), new.t",
            "new",
        ),
        ("INSERT INTO b SELECT 1 FROM tenant_a.where, new.t", "new"),
        (
            "INSERT INTO b SELECT 1 FROM { oj (new.t, a) LEFT JOIN c ON 1 }",
            "new",
        ),
        ("UPDATE a, old.t SET a.x = 1", "old"),
        ("UPDATE IGNORE (a, old.t) SET a.x = 1", "old"),
        ("DELETE a, old.t FROM a", "old"),
        ("DELETE FROM a USING a, old.t", "old"),
        ("DELETE FROM a USING (old.t JOIN a)", "old"),
        // A keyword glued to a number is still a keyword for the server.
        ("INSERT INTO b SELECT 1.5from a, new.t", "new"),
        ("INSERT INTO b SELECT 1.from a, new.t", "new"),
        ("INSERT INTO b SELECT 1e0from a, new.t", "new"),
    ]);
}

#[test]
fn routines_sequences_and_three_part_names_are_databases() {
    all_foreign(&[
        ("CALL new.p()", "new"),
        ("SET NEW.a = new.f(1)", "new"),
        ("SET NEW.a = old.f (NEW.b)", "old"),
        ("SET NEW.a = new.t.c", "new"),
        ("SET NEW.a = NEXT VALUE FOR new.s", "new"),
        ("SET NEW.a = NEXTVAL(new.s)", "new"),
    ]);
}

#[test]
fn only_a_trigger_body_has_row_references() {
    for (text, db) in [
        // `trigger` as a name, not the object kind.
        (
            "CREATE VIEW `v` AS SELECT 1 AS trigger, new.a FROM t;",
            "new",
        ),
        ("CREATE VIEW trigger AS SELECT old.a FROM t;", "old"),
        (
            "CREATE TABLE t (trigger int, b int REFERENCES new.p (id));",
            "new",
        ),
        (
            "CREATE PROCEDURE trigger() INSERT INTO new.t VALUES (1);",
            "new",
        ),
        ("CREATE PROCEDURE trigger() SET x = new.a;", "new"),
        (
            "CREATE EVENT trigger ON SCHEDULE EVERY 1 DAY DO DELETE FROM old.t;",
            "old",
        ),
        // The part before `FOR EACH ROW` names the trigger and its table.
        (
            "CREATE TRIGGER new.t BEFORE INSERT ON x FOR EACH ROW SET NEW.a = 1;",
            "new",
        ),
        (
            "CREATE TRIGGER t BEFORE INSERT ON old.x FOR EACH ROW SET NEW.a = 1;",
            "old",
        ),
    ] {
        foreign(&scan_text_with(text, true).unwrap(), db, text);
    }
}

/// The server skips the text of `/*!99999 ... */`, the scanner reads it: words in such a comment
/// must not make a table position look like an expression.
#[test]
fn a_version_comment_inside_the_body_ends_the_exemption() {
    all_foreign(&[
        (
            "INSERT INTO b SELECT 1 FROM /*!99999 a WHERE x = */ new.t",
            "new",
        ),
        ("UPDATE a /*!99999 SET x = 1 */, new.t SET y = 1", "new"),
        ("SET NEW.a = new.f /*!99999 + */ (1)", "new"),
    ]);
    let split = "/*!50003 CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW INSERT INTO b SELECT 1 FROM */ \
        /*!99999 a WHERE x = */ /*!50003 new.t */;";
    foreign(&scan_text_with(split, true).unwrap(), "new", split);
}

#[test]
fn row_references_in_expressions_are_not_databases() {
    for body in [
        "SET NEW.a = 1",
        "SET NEW.a = OLD.a, NEW.b = OLD.b + 1, new.`c` = -old.c",
        "SET NEW.slug = LOWER(REPLACE(TRIM(NEW.name), ' ', '-')), NEW.x = IF(NEW.a, NEW.b, OLD.c)",
        "SET NEW.name = TRIM(BOTH ' ' FROM NEW.name), NEW.y = EXTRACT(YEAR FROM NEW.d)",
        "INSERT INTO audit (a, b) VALUES (NEW.a, OLD.b), (1.5, NEW.c)",
        "INSERT INTO audit SET a = NEW.a, b = OLD.b",
        "INSERT INTO audit SELECT NEW.a, OLD.b FROM t WHERE id = NEW.id AND x IN (OLD.x, NEW.x)",
        "INSERT INTO c VALUES (NEW.a, 1) ON DUPLICATE KEY UPDATE n = n + NEW.n, m = GREATEST(OLD.m, NEW.m)",
        "UPDATE t JOIN u ON uid = NEW.u AND (ux = OLD.x) SET a = NEW.a, b = OLD.b WHERE id = OLD.id",
        "DELETE FROM t WHERE id = OLD.id",
        "BEGIN DECLARE v INT DEFAULT NEW.a; \
           IF NEW.a <> OLD.a OR NOT NEW.b THEN UPDATE t SET n = NEW.a WHERE id = OLD.id; \
           ELSEIF OLD.c IS NULL THEN SET NEW.c = (SELECT MAX(c) FROM t WHERE k = NEW.k); END IF; \
           CASE NEW.s WHEN OLD.s THEN SET NEW.z = 1; ELSE CALL p(NEW.a, OLD.a); END CASE; \
           DELETE FROM a WHERE x BETWEEN OLD.x AND NEW.x; SET NEW.w = CONCAT('a', NEW.v); END",
    ] {
        assert_eq!(trigger(body).references, Vec::<String>::new(), "{body}");
        // The way mysqldump writes it: the whole body in one version comment.
        let dumped = format!(
            "DELIMITER ;;\n/*!50003 CREATE*/ /*!50017 DEFINER=`root`@`localhost`*/ /*!50003 TRIGGER `t` \
             BEFORE UPDATE ON `x` FOR EACH ROW {body} */;;\nDELIMITER ;\n"
        );
        let scan = scan_text_with(&dumped, true).unwrap();
        assert_eq!(scan.references, Vec::<String>::new(), "{dumped}");
    }
}
