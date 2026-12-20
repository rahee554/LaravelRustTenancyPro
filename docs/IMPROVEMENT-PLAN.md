# Improvement plan: what we do better than laravel-rust-tenancy

Written for: maintainers choosing the next laravel-rust-tenancy-pro milestones.

Source studied: a shallow clone of `jonobuilds/laravel-rust-tenancy` at commit `f2114e7` (2026-12-08, "port-laravel-rust-0.3"), kept in `references/laravel-rust-tenancy/`. That folder is read-only reference material. It is not a workspace member and must not be built into this crate.

## Framework pin

Our `Cargo.toml` pins `laravel-rust = "0.3.0"`, which is the latest stable release on crates.io (checked 2026-12-10). The reference pins `=0.3.0` exactly. We should use a caret or exact pin only with a matching upgrade check (see task T-07 below).

## Where the reference is open or deferred, and our answer

| Topic | Reference state | Our approach |
|---|---|---|
| Row-level security | Deferred to 0.2. Open question: how to force every tenant query into a transaction that sets `app.tenant_id` | Not RLS first. Per-tenant database user with grants limited to that tenant's database (ADR-0005, to be written). The database refuses cross-tenant reads without depending on transaction discipline |
| Tenant migrations | No public `Migrator`; they wrote a hand-rolled list and filed an upstream issue (draft, not posted) | Same hand-rolled, explicit list, designed so the migrator is a separate module behind a trait. Track upstream; switch when `Migrator` is exported |
| `tenants:run` | Deferred. No public in-process command API | Ship a `TenantCommand` trait for commands that opt in. Do not run arbitrary commands per tenant in v0.1 |
| Tenant in logs | The `tenant` context value is a label only; nothing reads it | Tenant id on every log line through the framework context, plus a canary test per isolated resource (already in our roadmap) |
| Modules | No module model. Every tenant gets the same features | Module catalog, dependency closure, route visibility, module-scoped seeders. Keep and test |
| Boot safety | Boot check because `using_connection` also redirects sessions, database cache and queue | Keep the same boot check. Add a test that fails the boot when a driver falls back to the central connection |
| Live database tests | 73 test files, MySQL/Postgres in Docker | Our MySQL integration tests are blocked on Docker Desktop. Fix this first, then match their coverage for MySQL |
| Documentation | VitePress site, spec and notes at repo root | Keep our single-file docs site plus ADRs. Add the security-review history and known-limits pages |

## Concrete gaps to close before claiming "better"

1. **Enforced tenant scope in code, not convention.** Their `tenancy::current_key()` reads context. Ours should fail closed in the type system: a `TenantScope` value that is required by every tenant-owned repository method.
2. **Per-tenant database user** (ADR-0005). The reference has this for PostgreSQL and MySQL, so we must build it, but we can make it the default for MySQL and test it with a canary per table.
3. **Operations parity.** Backup, restore, scheduled deletion, credential rotation and repair, maintenance mode. Their tooling is the bar.
4. **Compatibility matrix in CI** against every supported `laravel-rust` release. They support one exact version at a time.
5. **Smaller source files.** Their `postgres_roles.rs` is 3,142 lines and `commands.rs` 2,528. Our D-012 limit is 300 lines per file.

## AxonLoop tasks to record (through `fl.py project` only, not yet added)

- T-01 ADR-0005: per-tenant database user, with owner decision on defaults.
- T-02 Tenant scope type that repositories require (fail closed by construction).
- T-03 Tenant id in every log line, with canary tests.
- T-04 MySQL integration tests, after Docker Desktop is running.
- T-05 Backup, restore and scheduled deletion commands.
- T-06 Maintenance mode and tenant-scoped impersonation with audit.
- T-07 Upgrade check: compare the pinned `laravel-rust` to crates.io on every verify run, and bump only with the changelog read and the full test set green.
- T-08 Split `src/registry.rs` and `src/modules.rs` below 300 lines (D-012).

## Not claimed

We have not yet built any of the above beyond what `docs/ROADMAP.md` lists as done. "Better" is a target, not a result. We will say so in the docs until tests show it.
