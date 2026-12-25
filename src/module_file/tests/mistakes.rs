//! Every way to write the file wrong, and what the message must say.

use super::{GOOD, NAMES, file, load};

/// Each wrong file, with the words its message must hold: the entry and what to write.
#[test]
fn every_mistake_is_named_with_its_fix() {
    let modules = |text: &str| file(&format!("{GOOD}, {text}"));
    let types = |text: &str| {
        format!(r#"{{ "version": 1, "modules": {{ {GOOD} }}, "tenant_types": {{ {text} }} }}"#)
    };
    let cases: Vec<(String, &[&str])> = vec![
        // The form of the file.
        (String::new(), &["EOF"]),
        ("[]".into(), &["module file"]),
        (
            r#"{ "modules": {} }"#.into(),
            &["`version` is missing", "\"version\": 1"],
        ),
        (
            r#"{ "version": 2, "modules": {}, "new": 1 }"#.into(),
            &["`version` is 2", "update the crate"],
        ),
        (
            r#"{ "version": "1", "modules": {} }"#.into(),
            &["`version` is \"1\""],
        ),
        (
            r#"{ "version": 1.5, "modules": {} }"#.into(),
            &["`version` is 1.5"],
        ),
        (r#"{ "version": 1 }"#.into(), &["modules"]),
        (
            r#"{ "version": 1, "modules": {}, "tenants": {} }"#.into(),
            &["unknown field `tenants`"],
        ),
        (
            r#"{ "version": 1, "version": 1, "modules": {} }"#.into(),
            &["duplicate field `version`"],
        ),
        (format!("{} x", file(GOOD)), &["trailing"]),
        // Modules.
        (
            modules(r#""x": { "need": [] }"#),
            &["in `x`", "unknown field `need`", "`needs`"],
        ),
        (modules(r#""a": {}"#), &["`a` stands here twice"]),
        (
            modules(r#""x": { "label": "X", "label": "Y" }"#),
            &["in `x`", "duplicate field `label`"],
        ),
        (modules(r#""X y": {}"#), &["module `X y`", "small letters"]),
        (modules(r#""": {}"#), &["small letters"]),
        (
            modules(r#""x": { "label": " " }"#),
            &["module `x`", "`label`"],
        ),
        (
            modules(&format!(r#""x": {{ "label": "{}" }}"#, "l".repeat(61))),
            &["`label`", "60"],
        ),
        (
            modules(r#""x": { "label": "a\nb" }"#),
            &["`label`", "one line"],
        ),
        (
            modules(r#""x": { "rule": "allways" }"#),
            &["module `x`", "`allways`", "\"always\""],
        ),
        (
            modules(r#""x": { "needs": ["nope"] }"#),
            &["module `x`", "`nope`", "a, b, core, x"],
        ),
        (
            modules(r#""x": { "needs": ["a", "a"] }"#),
            &["names `a` twice"],
        ),
        (modules(r#""x": { "needs": ["x"] }"#), &["circle", "x -> x"]),
        (
            modules(r#""x": { "needs": ["y"] }, "y": { "needs": ["x"] }"#),
            &["circle", "take one"],
        ),
        (
            modules(r#""core": { "rule": "always" }"#),
            &["`core`", "leave out"],
        ),
        (
            modules(r#""core": { "needs": ["a"] }"#),
            &["`core`", "leave out"],
        ),
        // Types.
        (
            types(r#""t": { "modules": ["nope"] }"#),
            &["tenant type `t`", "`nope`"],
        ),
        (
            types(r#""t": { "modules": ["a", "a"] }"#),
            &["tenant type `t`", "twice"],
        ),
        (
            types(r#""t": { "modules": ["core"] }"#),
            &["tenant type `t`", "`core`"],
        ),
        (types(r#""t": {}"#), &["in `t`", "missing field `modules`"]),
        (
            types(r#""t": { "modules": [], "rule": "always" }"#),
            &["unknown field `rule`"],
        ),
        (
            types(r#""T": { "modules": [] }"#),
            &["tenant type `T`", "small letters"],
        ),
        (
            types(r#""t": { "modules": [] }, "t": { "modules": [] }"#),
            &["`t` stands here twice"],
        ),
        // Migrations.
        (
            file(r#""a": { "migrations": ["create_a", "create_b"] }"#),
            &["no module names", NAMES[2], "\"add_c\""],
        ),
        (
            modules(r#""x": { "migrations": ["create_d"] }"#),
            &["module `x`", "`create_d`", "without `.rs`"],
        ),
        (
            modules(r#""x": { "migrations": ["create_a"] }"#),
            &[NAMES[0], "named twice", "`a`", "`x`"],
        ),
        (
            file(r#""a": { "migrations": ["create_b", "create_a", "add_c"] }"#),
            &[NAMES[1], "order of their names"],
        ),
        (
            file(
                r#""a": { "migrations": [{ "name": "create_a", "with": [] }, "create_b", "add_c"] }"#,
            ),
            &["empty `with`", "\"create_a\""],
        ),
        (
            file(r#""a": { "migrations": [{ "name": "create_a" }, "create_b", "add_c"] }"#),
            &["missing field `with`"],
        ),
        (
            file(
                r#""a": { "migrations": [{ "name": "create_a", "with": ["b"], "if": 1 }] }, "b": {}"#,
            ),
            &["unknown field `if`"],
        ),
        (file(r#""a": { "migrations": [1] }"#), &["a migration name"]),
        (
            modules(r#""x": { "migrations": [{ "name": "z", "with": ["x"] }] }"#),
            &["`with`", "names `x`", "leave it out"],
        ),
        (
            modules(r#""x": { "migrations": [{ "name": "z", "with": ["core"] }] }"#),
            &["`with`", "names `core`"],
        ),
        (
            modules(r#""x": { "migrations": [{ "name": "z", "with": ["nope"] }] }"#),
            &["`with`", "`nope`"],
        ),
        (
            file(
                r#""a": { "migrations": [{ "name": "create_a", "with": ["b"] }] }, "b": { "migrations": ["create_b", "add_c"] }"#,
            ),
            &[NAMES[0], "`b`", NAMES[1], "date the file later"],
        ),
    ];
    for (json, words) in cases {
        let error = load(&json, &NAMES).expect_err(&json);
        assert!(error.starts_with("module file: "), "{error}");
        for word in words {
            assert!(
                error.contains(word),
                "{word:?} is not in {error:?} for {json}"
            );
        }
    }
}
