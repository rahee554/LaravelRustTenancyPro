# Test coverage

Status: **coverage percentages are not measured yet.** `cargo llvm-cov` 0.9.2 is installed, but its instrumented build fails on this Windows host: `rustc` exits with code 101 while compiling the `laravel-rust` 0.3.0 dependency. The percentages will be recorded once the run works (on Linux CI, or with a fix for this host).

Until then, this file lists which public modules have test code, found by searching the source. It is a file-level inventory, not a line-coverage figure. A module with no tests is a gap.

## Inventory (public modules in `src/lib.rs`)

Counts are files containing `#[test]`, `#[cfg(test)]` or framework test attributes, and integration test files under `tests/` that name the module.

| Module | Unit test files | Integration test files | Gap |
|---|---|---|---|
| backend | 0 | 0 | No tests of its own |
| provider | 0 | 0 | Covered only indirectly by `tests/provider_boot.rs` |
| domain | 2 | 0 | |
| assignments | 2 | 0 | |
| modules | 1 | 0 | |
| visibility | 1 | 0 | |
| laravel | 1 | 3 | |
| plan | 1 | 0 | |
| seeding | 2 | 0 | |
| ops | 2 | 0 | |
| commands | 1 | 1 | |
| config | 1 | 1 | |
| migrations | 1 | 0 | |
| identifiers | 1 | 0 | |
| logging | 2 | 0 | |
| scope | 1 | 0 | |
| secret | 1 | 0 | |
| tenant | 1 | 0 | |
| registry | 1 | 0 | |
| resolver | 2 | 1 | |
| pool | 4 | 1 | |
| middleware | 5 | 0 | |
| routes | 3 | 0 | |
| queue | 3 | 0 | |
| storage | 2 | 1 | |
| cache | 6 | 0 | |
| mail | 2 | 0 | |
| broadcasting | 2 | 0 | |
| session | 4 | 1 | |

## Gaps to close

1. `backend` has no tests, and `provider` is covered only by the boot test.
2. Integration tests are light outside `pool`, `session` and `storage`. Queue, mail, broadcasting and middleware have unit tests only.
3. Live MySQL and Redis checks are `#[ignore]`d (3 tests in the MySQL run). They run only where those servers are available.
4. Coverage percentages are missing until the instrumented build runs.
