# Owner decisions (recommended answers, owner-approved)

Recorded from the Opus decision-supervisor's recommendations. The owner said the recommended option is the answer. Each row is what to record against the blocked AxonLoop task. Nothing here has been built or tested.

| Task | Answer | Rationale |
|---|---|---|
| TEST-001 | Owner starts Docker Desktop. Run real MySQL tests only against a disposable container, after Z: space is freed (CMD-001-F), in the end-of-work test window. | Intent is real MySQL on disposable containers only. Cannot run until Docker is up and Z: has space. |
| TEST-002 | Same as TEST-001: pool stress on the disposable container at 10, 100 and 1000 tenants. | Pool limits under concurrency need a live server. No invented numbers. |
| FEAT-004-F3 | Run central migrations only against the disposable MySQL container once Docker runs. Never against a shared database. | Destructive DB operations need confirmation. A throwaway container needs none. |
| ISO-TEST-001 | Run the canary suite after its eight dependencies are verified, in the end-of-work test window. | Acceptance needs real counts from `cargo test --features mysql`. A partial run proves only some resources. |
| ISO-DBUSER-001 | Opt-in (`DbUserSettings.enabled=false`), as ADR-0005 accepted. Provision through a separate operator-configured privileged `admin_connection` (CREATE USER and GRANT, Secret-wrapped). Tenant user gets no GRANT OPTION and no `*.*`. Live access-denied canary once Docker runs. | ADR-0005 is accepted as opt-in with this model. Opt-in keeps the change reversible. |
| TEST-ALL-001 | Defer measured coverage to Linux CI (llvm-cov). Local gate: each public module has a test, and gaps go in docs/TEST-COVERAGE.md. | Matches the earlier TEST-ALL-001 decision. Z: has no space for an instrumented build. |
| RESOLVER-002-F1 | Free space on Z:. Do not approve another target directory. | Owner rule: all builds go to Z:\RUST, never C:. |
| RESOLVER-002-F1-F1 | Follows RESOLVER-002-F1: free Z: and resume. | Same build-capacity blocker. One answer clears both. |
| BACKUP-001-F1 | Rework as one task. Fold F1's open items into the BACKUP-001 rework acceptance (keep M3, M4 and `--set-gtid-purged=OFF`), then close F1 as merged. | Earlier BACKUP-001 decision was to change acceptance, not split. F1 overlaps that rework. |
| CMD-001-F | Owner deletes the stale `Z:\RUST\builds\af-multitenancy` (16.6 GB, pre-rename build cache). Then the agent builds and tests the H1 fix. | Holds the H1 release gate. The directory is a rebuildable cache from before the rename. |
| MAIL-SINK-LIVE-001 | Defer the live SMTP sink test until Docker runs; run it with the other live tests. | ADR-0007 is met by the caller-supplied MailSink. Only the live check needs a container. |
| Q-0003 | Already answered by owner: allow, audited, time-limited, central admins only. Suggested audit retention 365 days, configurable. | Retention was not specified. Owner can change it. |
| Q-0005 | Already answered by owner: block 0.1.0 until H1 and H2 pass. | docs/SECURITY-REVIEW.md: FAIL for 0.1.0 until H1 and H2 are fixed. |

## What unblocks most of this

The owner deletes the stale Z: build directory and starts Docker Desktop. Those clear TEST-001, TEST-002, FEAT-004-F3, RESOLVER-002-F1, RESOLVER-002-F1-F1, CMD-001-F, MAIL-SINK-LIVE-001, and the live part of ISO-DBUSER-001.
