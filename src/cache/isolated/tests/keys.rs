//! No two places share a key. Shown by reading each key back to the place it was made for, over
//! every short id and name of the characters that could confuse it, and over random long ones.

use std::collections::HashMap;

use proptest::prelude::*;

use super::*;

const PREFIX: &str = "app_";

/// What a key says about itself.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Place {
    Generation(Space),
    Value(Space, String, Named),
    Lock(Space, Named),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Named {
    Plain(String),
    Digest(String),
}

/// Reads a key without knowing how it was made.
fn read(key: &str) -> Option<Place> {
    let rest = key.strip_prefix(PREFIX)?;
    let (space, rest) = match rest.strip_prefix("tnt:") {
        Some(rest) => {
            let (id, rest) = rest.split_once(':')?;
            (space(id), rest)
        }
        None => (Space::Central, rest.strip_prefix("ctl:")?),
    };
    let (kind, rest) = rest.split_at(1);
    match kind {
        "g" => rest.is_empty().then_some(Place::Generation(space)),
        "v" | "x" => {
            let (generation, name) = (rest.get(..32)?, rest.get(32..)?.strip_prefix(':')?);
            let name = match kind {
                "v" => Named::Plain(name.to_owned()),
                _ => Named::Digest(name.to_owned()),
            };
            Some(Place::Value(space, generation.to_owned(), name))
        }
        "l" => Some(Place::Lock(
            space,
            Named::Plain(rest.strip_prefix(':')?.to_owned()),
        )),
        "m" => Some(Place::Lock(
            space,
            Named::Digest(rest.strip_prefix(':')?.to_owned()),
        )),
        _ => None,
    }
}

/// Every word of 1 to `longest` characters of `alphabet`, and the empty one when `empty`.
fn words(alphabet: &str, longest: usize, empty: bool) -> Vec<String> {
    let (mut all, mut last) = (Vec::new(), vec![String::new()]);
    if empty {
        all.push(String::new());
    }
    for _ in 0..longest {
        last = last
            .iter()
            .flat_map(|word| alphabet.chars().map(move |c| format!("{word}{c}")))
            .collect();
        all.extend(last.iter().cloned());
    }
    all
}

#[test]
fn every_short_id_and_name_has_a_key_of_its_own() {
    let keys = Keys(PREFIX.to_owned());
    let mut spaces: Vec<Space> = words("ag-_", 3, false)
        .iter()
        .filter_map(|id| TenantId::new(id).ok())
        .map(Space::Tenant)
        .collect();
    assert!(spaces.len() > 20, "{}", spaces.len());
    spaces.push(Space::Central);
    let names = words("agvl:_A\u{e9} ", 3, true);
    let generations = ["a".repeat(32), "b".repeat(32)];
    let mut seen: HashMap<String, (usize, u8, usize)> = HashMap::new();
    let mut once = |key: String, place: (usize, u8, usize)| {
        assert!(key.len() <= 255, "{key}");
        if let Some(other) = seen.insert(key.clone(), place) {
            panic!("{key} is both {other:?} and {place:?}");
        }
    };
    for (s, space) in spaces.iter().enumerate() {
        once(keys.generation(space), (s, 0, 0));
        for (n, name) in names.iter().enumerate() {
            once(keys.value(space, &generations[0], name), (s, 1, n));
            once(keys.value(space, &generations[1], name), (s, 2, n));
            once(keys.lock(space, name), (s, 3, n));
        }
    }
    assert_eq!(seen.len(), spaces.len() * (1 + 3 * names.len()));
}

#[test]
fn a_name_that_imitates_another_tenants_key_stays_a_name() {
    let keys = Keys(PREFIX.to_owned());
    let (a, b) = (space("a"), space("b"));
    let generation = "0".repeat(32);
    let theirs = keys.value(&b, &generation, "k");
    let bare = theirs.strip_prefix(PREFIX).unwrap();
    for name in [bare, theirs.as_str(), "b:k", ":b:k", "k\0", "../tnt:b", "K"] {
        let mine = keys.value(&a, &generation, name);
        assert!(mine.starts_with("app_tnt:a:"), "{mine}");
        assert_ne!(mine, theirs);
    }
}

/// MySQL compares keys without case, accents and trailing spaces, and drops what is over 255.
#[test]
fn names_that_a_database_may_confuse_are_written_as_a_digest() {
    let keys = Keys(PREFIX.to_owned());
    let long = "n".repeat(300);
    let longer = "n".repeat(301);
    let confusable = ["User", "user ", "us\u{e9}r", "user\0", "", &long, &longer];
    let mut found = std::collections::HashSet::new();
    for name in confusable.into_iter().filter(|name| !name.is_empty()) {
        let key = keys.lock(&space("a"), name);
        let Some(Place::Lock(_, Named::Digest(digest))) = read(&key) else {
            panic!("{name:?} was written as it is: {key}");
        };
        assert!(digest.len() == 64 && found.insert(digest), "{name:?}");
    }
}

#[test]
fn a_lock_name_and_its_owner_do_not_run_together() {
    let keys = Keys(PREFIX.to_owned());
    assert_ne!(keys.owner("ab", "c"), keys.owner("a", "bc"));
    assert_ne!(keys.owner("a", "b"), keys.owner("b", "a"));
}

#[test]
fn a_label_reads_back_and_nothing_else_is_one() {
    for space in [space("a"), space("ctl"), space("tnt"), Space::Central] {
        assert_eq!(Space::from_label(&space.label()), Some(space));
    }
    for label in ["", "tnt:", "tnt:A", "tnt:a:b", "ctl:", "a", "TNT:a"] {
        assert_eq!(Space::from_label(label), None, "{label}");
    }
}

fn any_space() -> impl Strategy<Value = Space> {
    prop_oneof![
        1 => Just(Space::Central),
        9 => "[a-z0-9]([a-z0-9_-]{0,62}[a-z0-9])?"
            .prop_filter_map("a tenant id", |id| TenantId::new(&id).ok())
            .prop_map(Space::Tenant),
    ]
}

proptest! {
    #[test]
    fn a_key_reads_back_to_the_place_it_was_made_for(
        space in any_space(),
        generation in "[0-9a-f]{32}",
        name in prop_oneof!["[a-z:g_-]{0,300}", ".{0,40}"],
    ) {
        let keys = Keys(PREFIX.to_owned());
        let fits = |named: &Named| match named {
            Named::Plain(read) => *read == name,
            Named::Digest(digest) => digest.len() == 64,
        };
        let key = keys.value(&space, &generation, &name);
        prop_assert!(key.len() <= 255);
        match read(&key) {
            Some(Place::Value(s, g, named)) => prop_assert!(s == space && g == generation && fits(&named)),
            other => prop_assert!(false, "{key}: {other:?}"),
        }
        match read(&keys.lock(&space, &name)) {
            Some(Place::Lock(s, named)) => prop_assert!(s == space && fits(&named)),
            other => prop_assert!(false, "{other:?}"),
        }
        prop_assert_eq!(read(&keys.generation(&space)), Some(Place::Generation(space)));
    }
}
