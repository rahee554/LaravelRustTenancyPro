//! Every character, every one and two byte sequence, and every short JSON-like string.

use super::super::canonical::canonical;
use super::super::cell::Cell;
use super::super::family::Canon;
use super::super::json::{Json, Numbers};
use super::support::*;

/// All 1,112,064 Unicode scalar values, as text and inside a JSON string.
#[test]
fn every_character() {
    let plain = pair(MY, TEXT, LITE, TEXT);
    let json = pair(MY, JSON, LITE, TEXT);
    for c in '\0'..=char::MAX {
        let raw = text(&c.to_string());
        assert_eq!(run(&plain, &raw), Ok((raw.clone(), raw.clone())));
        // Written as a \u escape, with a surrogate pair above the first plane.
        let mut units = [0_u16; 2];
        let escaped: String = c
            .encode_utf16(&mut units)
            .iter()
            .map(|unit| format!("\\u{unit:04x}"))
            .collect();
        let parsed = Json::parse(&format!("\"{escaped}\"")).expect("an escape");
        assert!(matches!(&parsed, Json::Text(t) if t.chars().eq([c])));
        let written = parsed.render(Numbers::ByValue).expect("a string");
        assert!(run(&json, &text(&written)).is_ok());
    }
}

/// All 256 single bytes and all 65,536 pairs, as binary and as SQLite text.
#[test]
fn every_short_byte_string() {
    let binary = pair(LITE, BIN, PG, BIN);
    let check = |bytes: &[u8]| {
        let raw = Cell::Bytes(bytes.to_vec());
        assert_eq!(run(&binary, &raw), Ok((raw.clone(), raw.clone())));
        let read = Cell::from_sqlite("text", raw).ok();
        let expected = std::str::from_utf8(bytes).ok().map(text);
        assert_eq!(read, expected);
    };
    check(&[]);
    for first in 0..=u8::MAX {
        check(&[first]);
        for second in 0..=u8::MAX {
            check(&[first, second]);
        }
    }
}

/// Every string of up to 6 characters over an alphabet of JSON's pieces: 1,948,717 strings. An
/// accepted one has a canonical form that is stable, also through the form that is bound.
#[test]
fn every_short_json_string() {
    fn walk(document: &mut String, left: usize, accepted: &mut u32) {
        if let Ok(parsed) = Json::parse(document) {
            *accepted += 1;
            let value = parsed.render(Numbers::ByValue).expect("renders");
            let bound = parsed.render(Numbers::AsSpelled).expect("renders");
            for again in [&value, &bound] {
                assert_eq!(
                    canonical(Canon::Json, &text(again)),
                    Ok(text(&value)),
                    "from {document:?}"
                );
            }
        }
        if left == 0 {
            return;
        }
        for c in "{}[]\",:.-10".chars() {
            document.push(c);
            walk(document, left - 1, accepted);
            document.pop();
        }
    }
    let mut accepted = 0;
    walk(&mut String::new(), 6, &mut accepted);
    assert!(accepted > 1_000);
}

#[test]
fn json_depth_is_bounded() {
    let nested = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    assert!(Json::parse(&nested(100)).is_ok());
    assert!(Json::parse(&nested(100_000)).is_err());
}

/// Every hex digit at every position of a UUID.
#[test]
fn every_uuid_digit_position() {
    let base = "00000000000000000000000000000000";
    for position in 0..32 {
        for digit in "0123456789abcdefABCDEF".chars() {
            let mut raw = base.to_owned();
            raw.replace_range(position..=position, &digit.to_string());
            let Ok(Cell::Text(out)) = canonical(Canon::Uuid, &text(&raw)) else {
                panic!("a UUID")
            };
            assert_eq!(out.replace('-', ""), raw.to_ascii_lowercase());
            assert_eq!(canonical(Canon::Uuid, &text(&out)), Ok(text(&out)));
        }
    }
}
