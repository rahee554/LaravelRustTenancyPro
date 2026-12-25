use super::super::cell::Cell;
use super::super::digest::{Field, TableDigest, add_mod_2_256};
use super::super::family::{Canon, Column, ValueProblem as P};
use super::super::quote::{batch_rows, insert_sql, quote, select_sql};
use super::support::*;

const HOSTILE: &str = "a\"b`c.d; DROP TABLE x --'\\ order";

#[test]
fn quoting_doubles_the_quote_character() {
    for engine in [MY, MARIA] {
        assert_eq!(
            quote(engine, HOSTILE),
            Ok("`a\"b``c.d; DROP TABLE x --'\\ order`".to_owned())
        );
    }
    for engine in [PG, LITE] {
        assert_eq!(
            quote(engine, HOSTILE),
            Ok("\"a\"\"b`c.d; DROP TABLE x --'\\ order\"".to_owned())
        );
    }
    for engine in ENGINES {
        for bad in ["", "a\0b", &"x".repeat(65)] {
            assert_eq!(quote(engine, bad), Err(P::InvalidName));
        }
        assert_eq!(quote(engine, &"x".repeat(64)).is_ok(), engine != PG);
        assert!(quote(engine, &"x".repeat(63)).is_ok());
    }
}

/// Every name of up to 4 characters over the quote characters and a few others: what is between
/// the outer quotes reads back as the name and never ends the quoting early.
#[test]
fn every_short_name_stays_inside_its_quotes() {
    fn walk(name: &mut String, left: usize) {
        for engine in ENGINES {
            let Ok(quoted) = quote(engine, name) else {
                assert!(name.is_empty());
                continue;
            };
            let mark = quoted.chars().next().expect("a quote");
            let inner = &quoted[1..quoted.len() - 1];
            let doubled = format!("{mark}{mark}");
            assert!(!inner.replace(&doubled, "").contains(mark));
            assert_eq!(&inner.replace(&doubled, &mark.to_string()), name);
        }
        if left == 0 {
            return;
        }
        for c in "`\"'.; a".chars() {
            name.push(c);
            walk(name, left - 1);
            name.pop();
        }
    }
    walk(&mut String::new(), 4);
}

fn columns() -> Vec<Column> {
    let mut total = column("total", BIG);
    total.generated = true;
    vec![
        column("order", BIG),
        total,
        column("a.b\"`", DEC),
        column("select", TEXT),
    ]
}

#[test]
fn select_for_each_engine() {
    let mysql = "SELECT `order` AS c0, CAST(`a.b\"``` AS CHAR) AS c1, `select` AS c2 FROM `from`";
    for engine in [MY, MARIA] {
        assert_eq!(
            select_sql(engine, "from", &columns(), false),
            Ok(mysql.to_owned())
        );
        assert_eq!(
            select_sql(engine, "from", &columns(), true),
            Ok(format!("{mysql} LOCK IN SHARE MODE"))
        );
    }
    assert_eq!(
        select_sql(PG, "from", &columns(), true),
        Ok(
            "SELECT \"order\" AS c0, \"a.b\"\"`\"::text AS c1, \"select\"::text AS c2 FROM \"from\""
                .to_owned()
        )
    );
    assert_eq!(
        select_sql(LITE, "t\"x", &[column("a\"b", DEC)], true),
        Ok(
            "SELECT typeof(\"a\"\"b\") AS t0, CASE typeof(\"a\"\"b\") WHEN 'text' THEN \
            CAST(\"a\"\"b\" AS BLOB) ELSE \"a\"\"b\" END AS c0 FROM \"t\"\"x\""
                .to_owned()
        )
    );
}

#[test]
fn insert_for_each_engine() {
    let question = "VALUES (?, ?, ?), (?, ?, ?)";
    for engine in [MY, MARIA] {
        assert_eq!(
            insert_sql(engine, "from", &columns(), 2, true),
            Ok(format!(
                "INSERT INTO `from` (`order`, `a.b\"```, `select`) {question}"
            ))
        );
    }
    assert_eq!(
        insert_sql(LITE, "from", &columns(), 2, true),
        Ok(format!(
            "INSERT INTO \"from\" (\"order\", \"a.b\"\"`\", \"select\") {question}"
        ))
    );
    assert_eq!(
        insert_sql(PG, "from", &columns(), 2, true),
        Ok(
            "INSERT INTO \"from\" (\"order\", \"a.b\"\"`\", \"select\") OVERRIDING SYSTEM VALUE \
             VALUES ($1, $2, $3), ($4, $5, $6)"
                .to_owned()
        )
    );
    for engine in ENGINES {
        assert!(insert_sql(engine, "t", &columns(), 0, false).is_err());
        assert!(insert_sql(engine, "t", &columns(), 501, false).is_err());
        assert!(insert_sql(engine, "t\0", &columns(), 1, false).is_err());
        assert!(insert_sql(engine, "t", &[], 1, false).is_err());
        assert!(select_sql(engine, "t", &[], false).is_err());
    }
}

#[test]
fn batches_stay_within_the_parameter_limit() {
    for columns in 1..=4096 {
        for (engine, limit) in [(MY, 65_535), (MARIA, 65_535), (PG, 65_535), (LITE, 32_766)] {
            let rows = batch_rows(engine, columns);
            assert!(rows <= 500 && rows * columns <= limit);
            assert!(rows == 500 || (rows + 1) * columns > limit);
        }
    }
}

const NAMES: [(&str, Canon); 3] = [
    ("id", Canon::Integer),
    ("name", Canon::Text),
    ("note", Canon::Text),
];

fn row(id: i64, name: &str, note: Option<&str>) -> Vec<Cell> {
    vec![Cell::Int(id), text(name), note.map_or(Cell::Null, text)]
}

fn digest(rows: &[&Vec<Cell>]) -> TableDigest {
    let mut digest = TableDigest::default();
    for row in rows {
        let fields: Vec<Field<'_>> = NAMES
            .iter()
            .zip(row.iter())
            .map(|((name, canon), value)| (*name, *canon, value))
            .collect();
        digest.add(&fields);
    }
    digest
}

fn sample() -> Vec<Vec<Cell>> {
    vec![
        row(1, "a", None),
        row(2, "b", Some("")),
        row(3, "c", Some("x")),
        row(3, "c", Some("x")),
        row(4, "", Some("y")),
        row(0, "ab", Some("c")),
    ]
}

/// All 720 orders of 6 rows.
#[test]
fn row_order_does_not_matter() {
    fn permute(rest: &mut Vec<usize>, taken: &mut Vec<usize>, check: &mut impl FnMut(&[usize])) {
        if rest.is_empty() {
            check(taken);
            return;
        }
        for at in 0..rest.len() {
            let item = rest.remove(at);
            taken.push(item);
            permute(rest, taken, check);
            taken.pop();
            rest.insert(at, item);
        }
    }
    let rows = sample();
    let expected = digest(&rows.iter().collect::<Vec<_>>());
    let mut count = 0;
    permute(&mut (0..6).collect(), &mut Vec::new(), &mut |order| {
        let shuffled: Vec<_> = order.iter().map(|i| &rows[*i]).collect();
        assert_eq!(digest(&shuffled), expected);
        count += 1;
    });
    assert_eq!(count, 720);
}

#[test]
fn duplicates_count_and_column_order_does_not() {
    let one = row(1, "a", None);
    let digests: Vec<_> = (0..300).map(|n| digest(&vec![&one; n])).collect();
    for (index, a) in digests.iter().enumerate() {
        assert_eq!(a.rows, index as u64);
        for b in &digests[index + 1..] {
            assert_ne!(a.sum, b.sum);
        }
    }
    let (id, name) = (Cell::Int(1), text("a"));
    let mut forward = TableDigest::default();
    forward.add(&[("id", Canon::Integer, &id), ("name", Canon::Text, &name)]);
    let mut backward = TableDigest::default();
    backward.add(&[("name", Canon::Text, &name), ("id", Canon::Integer, &id)]);
    assert_eq!(forward, backward);
}

/// Every cell of every row, replaced by every other value of a set chosen to sit next to each
/// other: NULL, empty, the same digits in another type, shifted boundaries. A column's canonical
/// values have one type, so no bytes are put in a text column.
#[test]
fn any_one_cell_changes_the_digest() {
    let others = [
        Cell::Null,
        text(""),
        text("0"),
        text("1"),
        text("a"),
        text("a "),
        text("ab"),
        text("x"),
        Cell::Int(0),
        Cell::Int(1),
        Cell::Int(10),
    ];
    let rows = sample();
    let expected = digest(&rows.iter().collect::<Vec<_>>());
    for at in 0..rows.len() {
        for column in 0..NAMES.len() {
            for other in &others {
                let mut changed = rows.clone();
                // An integer column holds only integers, a text column none of them.
                let integer = matches!(other, Cell::Int(_));
                if *other == changed[at][column] || integer != (column == 0) {
                    continue;
                }
                changed[at][column] = other.clone();
                assert_ne!(
                    digest(&changed.iter().collect::<Vec<_>>()).sum,
                    expected.sum
                );
            }
        }
    }
    // Text does not slide from one column into the next, and families differ.
    assert_ne!(
        digest(&[&row(1, "ab", Some("c"))]),
        digest(&[&row(1, "a", Some("bc"))])
    );
    let value = text("1");
    let mut as_text = TableDigest::default();
    as_text.add(&[("v", Canon::Text, &value)]);
    let mut as_decimal = TableDigest::default();
    as_decimal.add(&[("v", Canon::Decimal, &value)]);
    assert_ne!(as_text, as_decimal);
    assert!(!format!("{as_text:?}").contains("sum"));
}

#[test]
fn the_sum_wraps_at_2_256() {
    let mut sum = [0xff; 32];
    let mut one = [0; 32];
    one[31] = 1;
    add_mod_2_256(&mut sum, &one);
    assert_eq!(sum, [0; 32]);
    add_mod_2_256(&mut sum, &[0x80; 32]);
    add_mod_2_256(&mut sum, &[0x80; 32]);
    let mut expected = [1; 32];
    expected[31] = 0;
    assert_eq!(sum, expected);
}
