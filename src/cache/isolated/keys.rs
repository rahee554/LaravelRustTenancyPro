//! The keys of the tenant-aware store.
//!
//! Every key is `<prefix><space>:<kind>...`, where `<prefix>` is the application's own
//! `CACHE_PREFIX` and `<space>` is `tnt:<tenant id>` or `ctl`:
//!
//! | Key | Holds |
//! |---|---|
//! | `<space>:g` | the space's generation token |
//! | `<space>:v<generation>:<name>` | a value |
//! | `<space>:x<generation>:<sha-256 of name>` | a value whose name cannot be written as it is |
//! | `<space>:l:<name>`, `<space>:m:<sha-256 of name>` | a lock, in the same two forms |
//! | `own:<sha-256 of lock name and owner>` | the space a held lock is in |
//!
//! The parts cannot run into each other: a tenant id has no `:` (`TenantId::new`), a kind is one
//! letter, a generation is 32 characters, and the name is last. Two different places therefore
//! never have the same key; `tests/keys.rs` proves it by reading every key back.
//!
//! A name is written as it is only when it is lower-case ASCII of a few harmless characters and
//! the whole key fits a `varchar(255)`. MySQL may compare a key without case, accents or trailing
//! spaces, and may cut a long one; a digest is safe from all of that.

use sha2::{Digest, Sha256};

use crate::tenant::TenantId;

/// The length of the framework's `key` column.
const MAX_KEY: usize = 255;

/// Longest `CACHE_PREFIX` accepted: with it, the longest key with a digest still fits.
pub(super) const MAX_PREFIX: usize = 80;

const TENANT: &str = "tnt:";
const CENTRAL: &str = "ctl";

/// Whose entries these are.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Space {
    Tenant(TenantId),
    Central,
}

impl Space {
    pub(super) fn label(&self) -> String {
        match self {
            Self::Tenant(id) => format!("{TENANT}{id}"),
            Self::Central => CENTRAL.to_owned(),
        }
    }

    /// The space with this label, or `None` when it is no label.
    pub(super) fn from_label(label: &str) -> Option<Self> {
        match label.strip_prefix(TENANT) {
            Some(id) => TenantId::new(id).ok().map(Self::Tenant),
            None => (label == CENTRAL).then_some(Self::Central),
        }
    }
}

/// Builds keys under one application's prefix.
#[derive(Clone, Debug)]
pub(super) struct Keys(pub(super) String);

impl Keys {
    /// The key without the application's prefix, which the framework has put in front.
    pub(super) fn name<'a>(&self, key: &'a str) -> laravel::Result<&'a str> {
        key.strip_prefix(self.0.as_str()).ok_or_else(|| {
            laravel::Error::msg("the tenant cache store got a key without the cache prefix")
        })
    }

    /// What every key of `space` starts with, and no other key.
    pub(super) fn start(&self, space: &Space) -> String {
        format!("{}{}:", self.0, space.label())
    }

    pub(super) fn generation(&self, space: &Space) -> String {
        format!("{}{}:g", self.0, space.label())
    }

    pub(super) fn value(&self, space: &Space, generation: &str, name: &str) -> String {
        let head = format!("{}{}", self.0, space.label());
        written(format!("{head}:v{generation}:{name}"), name)
            .unwrap_or_else(|| format!("{head}:x{generation}:{}", digest(&[name])))
    }

    pub(super) fn lock(&self, space: &Space, name: &str) -> String {
        let head = format!("{}{}", self.0, space.label());
        written(format!("{head}:l:{name}"), name)
            .unwrap_or_else(|| format!("{head}:m:{}", digest(&[name])))
    }

    pub(super) fn owner(&self, name: &str, owner: &str) -> String {
        format!("{}own:{}", self.0, digest(&[name, owner]))
    }
}

/// `key` when `name` may stand in it as it is.
fn written(key: String, name: &str) -> Option<String> {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-:./|@".contains(&b);
    (key.len() <= MAX_KEY && name.bytes().all(plain)).then_some(key)
}

/// SHA-256 over the parts, each after its length, so `["ab", "c"]` and `["a", "bc"]` differ.
fn digest(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
