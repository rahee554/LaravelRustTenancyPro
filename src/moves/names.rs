//! Names and proofs for new databases.

use super::error::{MoveError, MoveResult};
use crate::tenant::{DatabaseName, TenantId};

/// Random letters and digits for a name.
pub(super) fn random(length: usize) -> MoveResult<String> {
    laravel_core::str::try_random(length)
        .map(|text| text.to_ascii_lowercase())
        .map_err(|_| MoveError::failed("the system gave no random data"))
}

/// A name nobody else uses: the old one without an earlier move's ending, then `_v` and random
/// text.
pub(super) fn new_name(prefix: &str, old: &str) -> MoveResult<DatabaseName> {
    let stem = match old.rsplit_once("_v") {
        Some((stem, tail)) if tail.len() == 10 && !stem.is_empty() => stem,
        _ => old,
    };
    let stem: String = stem.chars().take(36).collect();
    let start = if stem.starts_with(prefix) { "" } else { prefix };
    DatabaseName::new(format!("{start}{stem}_v{}", random(10)?).to_ascii_lowercase())
        .map_err(|_| MoveError::refused("no database name can be made from the tenant's"))
}

/// The name a copy starts from: the original's with the other tenant id in it, so a deployment's own
/// way of naming stays.
pub(super) fn copy_name(old: &str, from: &TenantId, new: &TenantId) -> String {
    let plain = |id: &TenantId| id.as_str().replace('-', "_");
    let (from, new) = (plain(from), plain(new));
    match old.rfind(&from) {
        Some(at) => format!("{}{new}", &old[..at]),
        None => format!("tenant_{new}"),
    }
}

/// Also PostgreSQL's connection limit while the database is not marked (`postgres::admin::mark`).
pub(super) fn new_proof() -> MoveResult<i32> {
    let text = random(16)?;
    let number = text.bytes().fold(0_u32, |sum, b| {
        sum.wrapping_mul(31).wrapping_add(u32::from(b))
    });
    Ok(1_000_000_000 + i32::try_from(number % 1_000_000_000).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_name_is_short_unique_and_does_not_grow() {
        let first = new_name("tenant_", "tenant_acme").unwrap();
        let again = new_name("tenant_", first.as_str()).unwrap();
        assert_ne!(first, again);
        assert_eq!(first.as_str().len(), again.as_str().len());
        assert!(first.as_str().starts_with("tenant_acme_v"));
        assert!(
            new_name("tenant_", "shop")
                .unwrap()
                .as_str()
                .starts_with("tenant_shop_v")
        );
        let long = "x".repeat(64);
        assert!(new_name("tenant_", &long).unwrap().as_str().len() <= 63);
    }

    #[test]
    fn a_copy_is_named_like_its_original() {
        let id = |text: &str| TenantId::new(text).unwrap();
        let name = |old| copy_name(old, &id("acme-uk"), &id("globex"));
        assert_eq!(name("shop_acme_uk"), "shop_globex");
        assert_eq!(name("shop_acme_uk_vabcdefghij"), "shop_globex");
        assert_eq!(name("db1"), "tenant_globex");
    }

    #[test]
    fn a_proof_fits_a_postgres_connection_limit() {
        for _ in 0..100 {
            assert!(new_proof().unwrap() >= 1_000_000_000);
        }
    }
}
