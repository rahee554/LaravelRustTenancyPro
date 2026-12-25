//! Compile-refusal evidence for ISO-SCOPE-001. Each file in `tests/ui` must fail to compile, with
//! the error recorded in the matching `.stderr` file.
//!
//! The `.stderr` snapshots depend on the compiler's wording, so CI compares them on the MSRV only; a
//! newer compiler can print other words for the same refusal. After an MSRV upgrade, regenerate
//! them with `TRYBUILD=overwrite cargo test --test scope_compile` and review the diff.

#[test]
fn scope_cannot_be_skipped_forged_or_copied() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/ui/*.rs");
}
