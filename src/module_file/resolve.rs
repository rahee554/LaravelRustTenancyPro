//! The names of the file against what the application registered.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::ModuleFileError;
use super::lines::MigrationLine;
use super::read::MigrationText;
use crate::seeding::{ModuleSeeders, SeedFuture, SeedTarget, SeederFn};

type Outcome<T> = Result<T, ModuleFileError>;

/// `create_users_table` of `2026_10_27_143000_create_users_table`; the whole name without a date.
fn short(name: &str) -> &str {
    const DATE: &[u8] = b"dddd_dd_dd_dddddd_";
    let bytes = name.as_bytes();
    let dated = bytes.len() > DATE.len()
        && DATE.iter().zip(bytes).all(|(want, byte)| match want {
            b'd' => byte.is_ascii_digit(),
            other => other == byte,
        });
    if dated { &name[DATE.len()..] } else { name }
}

/// The registered migration that `written` stands for.
fn find<'a>(module: &str, written: &str, registered: &[&'a str]) -> Outcome<&'a str> {
    if let Some(exact) = registered.iter().find(|name| **name == written) {
        return Ok(exact);
    }
    let found: Vec<&str> = registered
        .iter()
        .copied()
        .filter(|name| short(name) == written)
        .collect();
    match found.as_slice() {
        [one] => Ok(one),
        [] => Err(ModuleFileError::new(format!(
            "module `{module}` names the migration `{}`, which the application does not have; write \
             the name of a file in its folder of tenant migrations, without `.rs`",
            written.escape_debug()
        ))),
        several => Err(ModuleFileError::new(format!(
            "module `{module}`: the migration `{written}` can be any of {}; write the whole name",
            several.join(", ")
        ))),
    }
}

/// Every registered migration with its module, in the order they run.
pub(super) fn lines(
    modules: &[(String, Vec<MigrationText>)],
    registered: &[&str],
) -> Outcome<Vec<MigrationLine>> {
    let mut lines: BTreeMap<&str, MigrationLine> = BTreeMap::new();
    for (module, migrations) in modules {
        let mut before: Option<&str> = None;
        for text in migrations {
            let name = find(module, &text.name, registered)?;
            if let Some(other) = lines.get(name) {
                return Err(ModuleFileError::new(format!(
                    "the migration `{name}` is named twice, in `{}` and in `{module}`; keep it in \
                     one module (`with` adds a condition)",
                    other.module
                )));
            }
            // The framework runs by name. A list in another order would promise what does not happen.
            if let Some(before) = before
                && before > name
            {
                return Err(ModuleFileError::new(format!(
                    "module `{module}` lists `{before}` before `{name}`, but migrations run in the \
                     order of their names; swap them, or date the file later if it has not run yet"
                )));
            }
            before = Some(name);
            let line = MigrationLine {
                name: name.to_owned(),
                module: module.clone(),
                with: text.with.clone(),
            };
            lines.insert(name, line);
        }
    }
    if let Some(left) = registered.iter().find(|name| !lines.contains_key(*name)) {
        return Err(ModuleFileError::new(format!(
            "no module names the migration `{left}`; add \"{}\" to the `migrations` of its module",
            short(left)
        )));
    }
    let lines: Vec<MigrationLine> = lines.into_values().collect();
    after_what_it_needs(&lines)?;
    Ok(lines)
}

/// A migration with `with` builds on the tables of those modules, so it must run after they begin.
fn after_what_it_needs(lines: &[MigrationLine]) -> Outcome<()> {
    for line in lines {
        for module in &line.with {
            let first = lines.iter().find(|other| other.module == *module);
            if let Some(first) = first.filter(|first| first.name > line.name) {
                return Err(ModuleFileError::new(format!(
                    "the migration `{}` is `with` the module `{module}`, but runs before that \
                     module's first migration `{}`, because migrations run in the order of their \
                     names; date the file later",
                    line.name, first.name
                )));
            }
        }
    }
    Ok(())
}

/// One seeder for each module that names some: its named seeders, one after the other.
pub(super) fn seeders(
    modules: &[(String, Vec<String>)],
    registered: &ModuleSeeders,
) -> Outcome<ModuleSeeders> {
    let mut used: BTreeSet<&str> = BTreeSet::new();
    let mut by_module = ModuleSeeders::new();
    for (module, names) in modules {
        let mut own: Vec<SeederFn> = Vec::new();
        for name in names {
            let Some(seeder) = registered.get(name) else {
                return Err(ModuleFileError::new(format!(
                    "module `{module}` names the seeder `{}`, which the application does not \
                     register; register it under this name",
                    name.escape_debug()
                )));
            };
            if !used.insert(name) {
                return Err(ModuleFileError::new(format!(
                    "the seeder `{name}` is named twice; keep it in one module"
                )));
            }
            own.push(seeder.clone());
        }
        if !own.is_empty() {
            by_module = by_module.register(module.as_str(), in_turn(own.into()));
        }
    }
    if let Some(left) = registered.names().find(|name| !used.contains(name)) {
        return Err(ModuleFileError::new(format!(
            "no module names the seeder `{left}`; add it to the `seeders` of its module"
        )));
    }
    Ok(by_module)
}

fn in_turn(seeders: Arc<[SeederFn]>) -> SeederFn {
    Arc::new(move |target: SeedTarget| -> SeedFuture {
        let seeders = seeders.clone();
        Box::pin(async move {
            for seeder in seeders.iter() {
                seeder(target.clone()).await?;
            }
            Ok(())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_date_in_front_is_left_out() {
        assert_eq!(short("2026_10_27_143000_create_users"), "create_users");
        for whole in [
            "create_users",
            "2026_10_27_143000_",
            "2026-10-27-143000-x",
            "é",
        ] {
            assert_eq!(short(whole), whole);
        }
    }
}
