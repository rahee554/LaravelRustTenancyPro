//! Unit tests of the pure helpers: member paths, column shapes and stored values.

use super::*;

#[test]
fn member_path_quotes_every_name_as_one_key() {
    assert_eq!(member_path("app.name"), r#"$."app.name""#);
    assert_eq!(member_path("a b"), r#"$."a b""#);
    assert_eq!(member_path(r#"say "hi""#), r#"$."say \"hi\"""#);
    assert_eq!(member_path(r"back\slash"), r#"$."back\\slash""#);
    assert_eq!(member_path("$[0].*"), r#"$."$[0].*""#);
    assert_eq!(member_path("tab\there"), r#"$."tab\u0009here""#);
    assert_eq!(member_path("caf\u{e9}"), "$.\"caf\u{e9}\"");
}

#[test]
fn only_objects_or_null_are_accepted() {
    assert!(check_shape(None).is_ok());
    assert!(check_shape(Some("OBJECT")).is_ok());
    for shape in ["ARRAY", "STRING", "INTEGER", "NULL"] {
        assert!(check_shape(Some(shape)).is_err(), "{shape}");
    }
}

#[test]
fn only_strings_are_values() {
    assert_eq!(stored_value(None, None), Ok(None));
    assert_eq!(stored_value(Some("NULL"), Some("null".into())), Ok(None));
    assert_eq!(
        stored_value(Some("STRING"), Some("Acme".into())),
        Ok(Some("Acme".into()))
    );
    assert!(stored_value(Some("STRING"), None).is_err());
    assert!(stored_value(Some("OBJECT"), Some("{}".into())).is_err());
    assert!(stored_value(Some("INTEGER"), Some("1".into())).is_err());
    assert!(!had_value(None));
    assert!(!had_value(Some("NULL")));
    assert!(had_value(Some("STRING")));
    assert!(had_value(Some("OBJECT")));
}
