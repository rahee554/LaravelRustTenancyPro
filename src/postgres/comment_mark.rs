//! The package's marks in PostgreSQL comments: a base text and, on what the package's admin made,
//! `:` and the number that proves which create made it (ADR-0015).

/// The mark of the create whose proof is `proof`.
pub(crate) fn with_proof(base: &str, proof: i32) -> String {
    format!("{base}:{proof}")
}

/// Whether `comment` is exactly `base`, `:` and a number.
pub(crate) fn has_proof(comment: &str, base: &str) -> bool {
    comment
        .strip_prefix(base)
        .and_then(|rest| rest.strip_prefix(':'))
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_base_and_a_number_carry_a_proof() {
        assert!(has_proof(&with_proof("m:acme", 7), "m:acme"));
        for other in ["m:acme", "m:acme:", "m:acme:7x", "m:acme2:7", "m:acme:7:8"] {
            assert!(!has_proof(other, "m:acme"), "{other}");
        }
    }
}
