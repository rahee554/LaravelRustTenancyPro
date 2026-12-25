//! The file: what it refuses and says. The migrations of every tenant are in `tests/every_set.rs`.

mod every_set;
mod mistakes;

use std::sync::Arc;

use super::lines::MigrationLine;
use super::*;
use crate::module_rules::Start;

/// The file of the example, which `docs/MODULES.md` shows too.
const ERP: &str = include_str!("../../tests/fixtures/erp/modules.json");

const NAMES: [&str; 3] = [
    "2026_01_01_000001_create_a",
    "2026_01_01_000002_create_b",
    "2026_01_01_000003_add_c",
];

fn load(json: &str, names: &[&str]) -> Result<Vec<MigrationLine>, String> {
    let file = check::check(read::read(json).map_err(|e| e.to_string())?);
    let file = file.map_err(|e| e.to_string())?;
    resolve::lines(&file.migrations, names).map_err(|e| e.to_string())
}

/// `modules` inside a whole file.
fn file(modules: &str) -> String {
    format!(r#"{{ "version": 1, "modules": {{ {modules} }} }}"#)
}

/// The modules, with three migrations, that are right.
const GOOD: &str = r#""a": { "migrations": ["create_a"] },
    "b": { "migrations": ["create_b", { "name": "add_c", "with": ["a"] }] }"#;

#[test]
fn a_right_file_gives_each_migration_its_module() {
    let lines = load(&file(GOOD), &NAMES).expect("a right file");
    let line = |name: &str, module: &str, with: &[&str]| MigrationLine {
        name: name.to_owned(),
        module: module.to_owned(),
        with: with.iter().map(|w| (*w).to_owned()).collect(),
    };
    let expected = [
        line(NAMES[0], "a", &[]),
        line(NAMES[1], "b", &[]),
        line(NAMES[2], "b", &["a"]),
    ];
    assert_eq!(lines, expected);
    // A byte order mark, as some editors write.
    assert!(load(&format!("\u{feff}{}", file(GOOD)), &NAMES).is_ok());
}

#[test]
fn hostile_text_is_shown_escaped_and_never_accepted() {
    for name in [
        "../a",
        "a\u{1b}[31m",
        "a\u{202e}b",
        "a\0",
        "é",
        "' OR 1=1 --",
    ] {
        let quoted = serde_json::to_string(name).expect("a string");
        for modules in [
            format!("{quoted}: {{}}"),
            format!(r#""x": {{ "needs": [{quoted}] }}"#),
            format!(r#""x": {{ "rule": {quoted} }}"#),
            format!(r#""x": {{ "migrations": [{quoted}] }}"#),
        ] {
            let error = load(&file(&modules), &[]).expect_err(&modules);
            let raw = |c: char| c.is_control() || c == '\u{202e}';
            assert!(!error.contains(raw), "{error:?}");
        }
    }
    // Deeper than the reader follows: an error, no crash.
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    assert!(load(&deep, &[]).is_err());
}

#[test]
fn a_short_name_must_be_the_only_one() {
    let names = ["2026_01_01_000001_add_note", "2026_01_01_000002_add_note"];
    let short = r#""a": { "migrations": ["add_note"] }"#;
    let error = load(&file(short), &names).expect_err("two fit");
    assert!(error.contains(names[0]) && error.contains(names[1]) && error.contains("whole name"));
    let whole = format!(
        r#""a": {{ "migrations": ["{}", "{}"] }}"#,
        names[0], names[1]
    );
    assert_eq!(load(&file(&whole), &names).expect("whole names").len(), 2);
}

#[test]
fn a_need_that_came_later_is_only_a_note() {
    let json = file(
        r#""a": { "needs": ["b"], "migrations": ["create_a"] },
           "b": { "migrations": ["create_b", "add_c"] }"#,
    );
    let checked = check::check(read::read(&json).expect("read")).expect("right");
    let lines = resolve::lines(&checked.migrations, &NAMES).expect("right");
    let notes = notes(&checked.catalog, &lines);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("module `a` needs `b`"), "{notes:?}");
}

#[test]
fn seeders_are_named_once_and_all_of_them() {
    use crate::seeding::{ModuleSeeders, SeedFuture, SeedTarget};
    let seeder = || Arc::new(|_: SeedTarget| -> SeedFuture { Box::pin(async { Ok(()) }) });
    let named = |list: &[(&str, &[&str])]| -> Vec<(String, Vec<String>)> {
        let own = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
        list.iter()
            .map(|(m, names)| ((*m).to_owned(), own(names)))
            .collect()
    };
    let both = ModuleSeeders::new()
        .register("One", seeder())
        .register("Two", seeder());
    let done = resolve::seeders(&named(&[("a", &["One", "Two"]), ("b", &[])]), &both);
    let done = done.unwrap_or_else(|e| panic!("{e}"));
    assert!(done.has("a") && !done.has("b") && !done.has("One"));
    for (list, word) in [
        (
            named(&[("a", &["One"])]),
            "no module names the seeder `Two`",
        ),
        (
            named(&[("a", &["One", "Two", "Six"])]),
            "names the seeder `Six`",
        ),
        (
            named(&[("a", &["One", "Two"]), ("b", &["One"])]),
            "`One` is named twice",
        ),
    ] {
        let error = resolve::seeders(&list, &both)
            .err()
            .expect("refused")
            .to_string();
        assert!(error.contains(word), "{error}");
    }
}

#[test]
fn the_example_is_right_and_says_what_the_document_says() {
    let file = check::check(read::read(ERP).expect("read")).expect("right");
    let catalog = file.catalog;
    assert_eq!(catalog.label("inventory"), "Stock");
    assert_eq!(catalog.label("core"), "core");
    let rules = catalog.own_rules().expect("a file states the rules");
    assert_eq!(rules.start("activity"), Start::Always);
    assert_eq!(rules.start("loyalty"), Start::Default);
    assert_eq!(rules.start("sales"), Start::OnRequest);
    assert_eq!(catalog.types().iter().count(), 3);
    assert_eq!(catalog.types().label("shop"), "Shop");
}

/// The guide shows the file that these tests run.
#[test]
fn the_guide_shows_this_very_file() {
    let guide = include_str!("../../docs/MODULES.md").replace("\r\n", "\n");
    let shown = guide
        .split_once("<!-- modules.json -->\n```json\n")
        .and_then(|(_, rest)| rest.split_once("```"))
        .expect("the example in docs/MODULES.md")
        .0;
    assert_eq!(shown, ERP.replace("\r\n", "\n"));
}
