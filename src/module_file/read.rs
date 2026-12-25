//! The JSON text as it is written, before any check against the rest. Unknown and repeated names
//! are refused here, with the line they stand on.

use std::fmt;
use std::marker::PhantomData;

use serde::de::{self, Deserialize, Deserializer, IgnoredAny, MapAccess, Visitor};

use super::ModuleFileError;

/// The version of the format this crate reads.
const VERSION: u64 = 1;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileText {
    #[serde(rename = "version")]
    _version: IgnoredAny,
    pub(super) modules: Entries<ModuleText>,
    #[serde(default)]
    pub(super) tenant_types: Entries<TypeText>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ModuleText {
    pub(super) label: Option<String>,
    #[serde(default)]
    pub(super) needs: Vec<String>,
    pub(super) rule: Option<String>,
    #[serde(default)]
    pub(super) migrations: Vec<MigrationText>,
    #[serde(default)]
    pub(super) seeders: Vec<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TypeText {
    pub(super) label: Option<String>,
    pub(super) modules: Vec<String>,
}

/// A migration: its name, or an object with the other modules it needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MigrationText {
    pub(super) name: String,
    pub(super) with: Vec<String>,
}

/// The entries of an object in the order they are written. `serde_json` would keep the last of two
/// equal keys without a word.
pub(super) struct Entries<T>(pub(super) Vec<(String, T)>);

impl<T> Default for Entries<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Entries<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Read<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for Read<T> {
            type Value = Entries<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object with one entry for each name")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries: Vec<(String, T)> = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    let shown = key.escape_debug().to_string();
                    if entries.iter().any(|(other, _)| *other == key) {
                        return Err(de::Error::custom(format!(
                            "`{shown}` stands here twice; make it one entry"
                        )));
                    }
                    let value = map
                        .next_value()
                        .map_err(|error| de::Error::custom(format!("in `{shown}`: {error}")))?;
                    entries.push((key, value));
                }
                Ok(Entries(entries))
            }
        }

        deserializer.deserialize_map(Read(PhantomData))
    }
}

impl<'de> Deserialize<'de> for MigrationText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Object {
            name: String,
            with: Vec<String>,
        }

        struct Read;

        impl<'de> Visitor<'de> for Read {
            type Value = MigrationText;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(
                    "a migration name, or { \"name\": \"..\", \"with\": [\"other_module\"] }",
                )
            }

            fn visit_str<E: de::Error>(self, name: &str) -> Result<Self::Value, E> {
                Ok(MigrationText {
                    name: name.to_owned(),
                    with: Vec::new(),
                })
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let object = Object::deserialize(de::value::MapAccessDeserializer::new(map))?;
                if object.with.is_empty() {
                    return Err(de::Error::custom(format!(
                        "migration `{0}` has an empty `with`; write only \"{0}\"",
                        object.name.escape_debug()
                    )));
                }
                Ok(MigrationText {
                    name: object.name,
                    with: object.with,
                })
            }
        }

        deserializer.deserialize_any(Read)
    }
}

/// The version first: a newer file may hold fields this crate does not know, and "unknown field"
/// would hide the reason.
#[derive(serde::Deserialize)]
struct VersionOnly {
    version: Option<serde_json::Value>,
}

pub(super) fn read(json: &str) -> Result<FileText, ModuleFileError> {
    // Editors on Windows may put a byte order mark first.
    let json = json.strip_prefix('\u{feff}').unwrap_or(json);
    let wrong = |error: serde_json::Error| ModuleFileError::new(error.to_string());
    let version = serde_json::from_str::<VersionOnly>(json)
        .map_err(wrong)?
        .version;
    match version {
        None => {
            return Err(ModuleFileError::new(format!(
                "`version` is missing; write \"version\": {VERSION}"
            )));
        }
        Some(version) if version.as_u64() != Some(VERSION) => {
            return Err(ModuleFileError::new(format!(
                "`version` is {version}, and this crate reads version {VERSION}; write \
                 \"version\": {VERSION}, or update the crate"
            )));
        }
        Some(_) => {}
    }
    serde_json::from_str(json).map_err(wrong)
}
