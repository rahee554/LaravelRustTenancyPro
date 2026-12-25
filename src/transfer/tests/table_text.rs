//! B4 rows about text, JSON, binary and the columns themselves.

use super::super::cell::Cell;
use super::super::encode::{ColumnPair, ZeroDates};
use super::super::family::{Canon, Column, Family, Route, ValueProblem as P};
use super::super::row::{Refused, convert_row};
use super::support::*;

#[test]
fn json() {
    let pair_pg = pair(MY, JSON, PG, JSON);
    let (value, bind) =
        run(&pair_pg, &text("{ \"b\": 1.50, \"a\": [1e2], \"b\": 2.0 }")).expect("valid JSON");
    assert_eq!(value, text("{\"a\":[1e2],\"b\":2}"));
    assert_eq!(bind, text("{\"a\":[1e2],\"b\":2.0}"));
    for bad in ["", "{", "[1,]", "01", "NaN", "'a'", "\"\\ud800\""] {
        assert_eq!(run(&pair_pg, &text(bad)), Err(P::InvalidJson));
    }
    let mysql = pair(PG, JSON, MY, JSON);
    for good in [
        "18446744073709551615",
        "-9223372036854775808",
        "0.1",
        "1e300",
    ] {
        assert!(run(&mysql, &text(good)).is_ok());
    }
    for bad in [
        "0.123456789012345678",
        "[1e400]",
        "{\"n\":100000000000000000001}",
    ] {
        assert_eq!(run(&mysql, &text(bad)), Err(P::JsonNumber));
        assert!(run(&pair(PG, JSON, MARIA, JSON), &text(bad)).is_ok());
    }
    let nul = text("{\"a\\u0000\":1}");
    assert_eq!(run(&pair(MY, JSON, PG, JSON), &nul), Err(P::NulCharacter));
    assert!(run(&pair(MY, JSON, LITE, TEXT), &nul).is_ok());
}

#[test]
fn binary() {
    let pair_pg = pair(MY, BIN, PG, BIN);
    for bytes in [vec![], vec![0, 255, 0]] {
        assert_eq!(
            run(&pair_pg, &Cell::Bytes(bytes.clone())),
            Ok((Cell::Bytes(bytes.clone()), Cell::Bytes(bytes)))
        );
    }
    assert_eq!(run(&pair_pg, &text("a")), Err(P::WrongType));
    assert_eq!(
        run(&pair(MY, TEXT, PG, TEXT), &Cell::Bytes(vec![1])),
        Err(P::WrongType)
    );
    let route = Route { from: MY, to: PG };
    for (source, target) in [(BIN, TEXT), (TEXT, BIN), (BIN, UUID)] {
        assert_eq!(
            Canon::of_pair(route, source, target),
            Err(P::UnsupportedColumns)
        );
    }
    let fixed = pair(
        PG,
        BIN,
        MY,
        Family::Binary {
            max: Some(2),
            fixed: true,
        },
    );
    assert!(run(&fixed, &Cell::Bytes(vec![1, 2])).is_ok());
    assert_eq!(run(&fixed, &Cell::Bytes(vec![1])), Err(P::Length));
}

#[test]
fn nul_in_text() {
    assert_eq!(
        run(&pair(MY, TEXT, PG, TEXT), &text("a\0b")),
        Err(P::NulCharacter)
    );
    for to in [MY, MARIA, LITE] {
        assert_eq!(
            run(&pair(MY, TEXT, to, TEXT), &text("a\0b")).map(|r| r.1),
            Ok(text("a\0b"))
        );
    }
}

#[test]
fn text_encodings() {
    assert_eq!(
        Cell::from_sqlite("text", Cell::Bytes("é€".as_bytes().to_vec())),
        Ok(text("é€"))
    );
    assert_eq!(
        Cell::from_sqlite("text", Cell::Bytes(vec![0xff])),
        Err(P::NotUtf8)
    );
    assert_eq!(Cell::from_sqlite("null", Cell::Null), Ok(Cell::Null));
    assert_eq!(Cell::from_sqlite("integer", text("1")), Err(P::WrongType));
}

#[test]
fn fixed_length_text() {
    let to_pg = pair(MY, Family::Char { chars: 3 }, PG, Family::Char { chars: 3 });
    assert_eq!(run(&to_pg, &text("a  ")), Ok((text("a"), text("a"))));
    assert_eq!(to_pg.read_back(&text("a ")), Ok(text("a")));
    assert_eq!(run(&to_pg, &text("abcd")), Err(P::Length));
    assert_eq!(run(&to_pg, &text(" a\t ")).map(|r| r.0), Ok(text(" a\t")));
    assert_eq!(
        run(&pair(PG, TEXT, MY, chars(2)), &text("éé")).map(|r| r.0),
        Ok(text("éé"))
    );
    assert_eq!(
        run(&pair(PG, TEXT, MY, chars(2)), &text("abc")),
        Err(P::Length)
    );
}

#[test]
fn collations() {
    // A collision on a unique index is the server's refusal at insert time; here only the warning.
    for from in ENGINES {
        for to in ENGINES {
            let expected = [MY, MARIA].contains(&from) && ![MY, MARIA].contains(&to);
            assert_eq!(Route { from, to }.lookups_become_case_sensitive(), expected);
        }
    }
    // Case is never folded.
    assert_eq!(
        run(&pair(MY, TEXT, PG, TEXT), &text("A@x")).map(|r| r.0),
        Ok(text("A@x"))
    );
}

#[test]
fn enums() {
    let to_lite = pair(MY, ENUM, LITE, TEXT);
    assert_eq!(
        run(&to_lite, &text("draft")),
        Ok((text("draft"), text("draft")))
    );
    assert_eq!(run(&to_lite, &text("")), Err(P::EmptyEnum));
    assert!(run(&pair(PG, TEXT, MY, ENUM), &text("draft")).is_ok());
}

#[test]
fn uuids() {
    let canonical = "0f8fad5b-d9cb-469f-a165-70867728950e";
    for (source, target) in [(UUID, TEXT), (TEXT, UUID), (UUID, UUID)] {
        let pair = pair(PG, source, MY, target);
        for raw in [
            canonical.to_owned(),
            canonical.to_ascii_uppercase(),
            canonical.replace('-', ""),
        ] {
            assert_eq!(
                run(&pair, &text(&raw)),
                Ok((text(canonical), text(canonical)))
            );
        }
        assert_eq!(run(&pair, &text("not-a-uuid")), Err(P::InvalidUuid));
    }
    // Without a UUID type on either side the text is kept.
    assert_eq!(
        run(&pair(MY, TEXT, PG, TEXT), &text("ABC")).map(|r| r.0),
        Ok(text("ABC"))
    );
}

#[test]
fn empty_string_and_null() {
    let mut pair = pair(MY, TEXT, PG, TEXT);
    assert_eq!(run(&pair, &text("")), Ok((text(""), text(""))));
    assert_eq!(run(&pair, &Cell::Null), Ok((Cell::Null, Cell::Null)));
    pair.target.nullable = false;
    assert_eq!(run(&pair, &Cell::Null), Err(P::NullNotAllowed));
}

#[test]
fn generated_columns_are_not_copied() {
    let mut generated = column("total", BIG);
    generated.generated = true;
    let plain = column("total", BIG);
    let route = Route { from: MY, to: PG };
    for (source, target) in [(&generated, &generated), (&generated, &plain)] {
        assert!(ColumnPair::new(route, source, target).is_err());
    }
    // The select and insert leave them out: see `sql_and_digest`.
}

#[test]
fn sqlite_loose_types() {
    let integer = pair(LITE, BIG, PG, BIG);
    assert_eq!(run(&integer, &text("1")), Err(P::WrongType));
    assert_eq!(run(&integer, &Cell::Real(1.0)), Err(P::WrongType));
    assert_eq!(
        run(&pair(LITE, TEXT, PG, TEXT), &Cell::Int(42)),
        Ok((text("42"), text("42")))
    );
    assert_eq!(
        run(&pair(LITE, TEXT, PG, TEXT), &Cell::Real(1.0)),
        Err(P::WrongType)
    );
}

#[test]
fn a_refusal_names_table_and_column_and_no_value() {
    const CANARY: &str = "canary-7f3a-secret";
    let pairs: Vec<ColumnPair> = [("id", BIG), ("email", DATE)]
        .iter()
        .map(|(name, family)| {
            let column: Column = column(name, *family);
            ColumnPair::new(Route { from: MY, to: PG }, &column, &column).expect("same types")
        })
        .collect();
    let raw = [Cell::Int(987_654_321), text(CANARY)];
    let refused: Refused =
        convert_row("users", &pairs, &raw, ZeroDates::Refuse).expect_err("the canary is no date");
    assert_eq!(refused.table, "users");
    assert_eq!(refused.column, "email");
    let shown = format!(
        "{refused} {refused:?} {raw:?} {pairs:?} {:?}",
        Cell::Bytes(CANARY.into())
    );
    assert!(!shown.contains(CANARY));
    assert!(!shown.contains("987654321"));
    assert!(!shown.contains(&format!("{:?}", CANARY.as_bytes())));
    assert!(convert_row("users", &pairs, &raw[..1], ZeroDates::Refuse).is_err());
}
