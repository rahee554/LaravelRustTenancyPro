# Security review: identifiers, secrets and fail-closed paths

Task SEC-001 (spec section 21). Scope: tenant identification, database identifiers, credentials,
and the paths that must fail closed. Provisioning (`CREATE DATABASE`, grants) was not in this crate on 2026-12-20
(no DDL outside `identifiers.rs` tests), so this review treated it as a contract. It is now in the crate for MySQL and MariaDB (`src/mysql/admin/`), and PostgreSQL roles are in `src/postgres/`. Those parts are not re-reviewed here. The framework version checked is laravel-rust 0.5.0. Later areas (queues, cache, sessions, storage, backup and restore) are covered by ADR-0004 and their own tests, not by this file.

This file records what the implementing agent found. The independent security-reviewer pass is
still to be done by the coordinator. It is not claimed here.

## Severity scale

- **High**: cross-tenant data access, central-database exposure, or SQL injection is possible.
- **Medium**: a weakness that needs a second mistake to be exploitable, or a missing control the
  spec requires.
- **Low**: log hygiene, defence in depth, or a hardening gap with no direct exploit.
- **Info**: checked and found sound. Listed so the evidence is on record.

## Findings

| ID | Severity | Status | Evidence |
|---|---|---|---|
| F-01 | High | Partially mitigated (central name open, decision D-SEC-1) | regression tests |
| F-02 | Medium | Open, decision D-SEC-1 | contract only, no DDL code yet |
| F-03 | Low | Fails closed, decision D-SEC-2 | regression tests |
| F-04 | Low | Fixed | regression tests |
| F-05 | Info | Sound | regression tests |
| F-06 | Low | Accepted, decision D-SEC-3 | none (no code change) |
| F-07 | Low | Accepted, decision D-SEC-4 | `tenant_debug_output_hides_the_password` |
| F-08 | Info | Sound | regression tests |
| F-09 | Info | Sound | regression tests |

### F-01 (High): database identifiers spliced into SQL (PHP weakness 1)

PHP passes the `tenants.database` column into connection config and DDL without validation. A
bad row can point a tenant at the central database or another schema, or inject SQL into
`CREATE DATABASE`.

Before this task, `DatabaseName::new` already enforced `[A-Za-z0-9_]{1,64}`, and `DatabaseName`
is the only type `TenantDatabase.name` accepts. No `From<String>`, no `Deserialize`, and no field
is public, so a registry loader cannot build a `Tenant` from an unvalidated row. No DDL path
takes a database name today. The only place a name leaves the crate is
`MySqlOptions::database` in `src/middleware/settings.rs`, and it goes there as a `DatabaseName`.

Change: `src/identifiers.rs` is now the single validator. `validate_identifier` applies the rule
and `quoted_identifier` validates and adds backticks for DDL. `DatabaseName::new` delegates to
`validate_identifier`, so the type and the function cannot drift apart. `IdentifierError` never
repeats the rejected text.

Change (fix pass, after the critic-security review): `validate_identifier` also refuses the MySQL
system schemas `mysql`, `sys`, `information_schema` and `performance_schema`
(`identifiers::RESERVED_SCHEMAS`), compared ASCII case-insensitively, with
`IdentifierError::Reserved`. A tenant row can no longer name a system schema.

What stays open: the central database's name. The validator does not know it, and neither
`TenancyConfig` (`src/config.rs`) nor `ConnectionSettings::connection_config`
(`src/middleware/settings.rs`) has it. It lives in the application's default framework connection,
and this pass did not add a path to it. So a tenant row whose database equals the central
database's name is still accepted. This is why F-01 is only partially mitigated. The remaining
control is part of decision D-SEC-1.

Note: the `TENANCY_PRO_DB_PREFIX` setting was removed later (no code applied it to a name).

Regression tests (`src/identifiers.rs`). Each rejected class is checked against the function,
`quoted_identifier`, and `DatabaseName::new`:
- `rejects_system_schema_mysql`, `rejects_system_schema_sys`,
  `rejects_system_schema_information_schema`, `rejects_system_schema_performance_schema` (each in
  lower, upper and mixed case)
- `names_that_only_contain_a_system_schema_are_allowed` (`mysql_1`, `tenant_mysql`, `sys2`)
- `rejects_single_and_double_quotes`
- `rejects_backtick`
- `rejects_semicolon`
- `rejects_whitespace_and_control_characters` (space, tab, LF, CRLF, NUL, NBSP)
- `rejects_empty`
- `rejects_65_bytes`
- `rejects_other_sql_and_path_metacharacters` (`-`, `.`, `/`, `\`, `%`, `*`, `$`, non-ASCII)
- `length_is_counted_in_bytes_not_characters`
- `accepts_the_allowed_alphabet_up_to_64_bytes`
- `quoted_identifier_wraps_in_backticks`
- `error_messages_never_repeat_the_input`

Also still in force: `tenant::tests::database_names_reject_injection`.

### F-02 (Medium): provisioning DDL and credentials (PHP weaknesses 2 and 3)

PHP shares one credential set across all tenants, and it copies root credentials into the cached
config. In this crate, `TenantDatabase` already carries per-tenant `username` and a `Secret`
password. On 2026-12-20 the provisioning code and its credentials were not in the crate, so there was nothing to test. The MySQL provisioning in `src/mysql/admin/` came later and is not covered by this review. `tenant:create` reads the tenant password from `--password-file`, and `tenant:backup` passes it to `mysqldump` through a private option file (`--defaults-file`), never in argv or the environment.

Decision D-SEC-1 (to be recorded by the coordinator). When provisioning is added:
- It takes `&DatabaseName` and never `&str`.
- It builds SQL text only through `identifiers::quoted_identifier`.
- Provisioning credentials are a separate config section, held in `Secret`, and never stored in
  tenant rows.
- Each tenant gets its own account, with grants limited to its own database.
- A regression test asserts the generated DDL for a hostile name is refused before any statement
  runs.
- Denylist: a tenant database name may never be a MySQL system schema (`mysql`, `sys`,
  `information_schema`, `performance_schema`) or the central database's name, compared
  case-insensitively. The system schemas are enforced now by `validate_identifier` (F-01). The
  central name must be checked wherever both values are known: when a tenant row is loaded into a
  `Tenant`, or at boot and in provisioning once the central connection's database name is
  available to the crate. Until then, F-01 stays partially mitigated.
- Usernames: `TenantDatabase.username` is not validated today (`src/tenant.rs`); it reaches the
  driver only as a connection option, never SQL text. Any code that puts a username into SQL
  (`CREATE USER`, `GRANT ... TO`, `ALTER USER`, `DROP USER`) must either pass it through the same
  identifier check (`validate_identifier`, or a stricter username rule) or send it as a bound or
  properly escaped account name. Never splice an unchecked username. The host part of an account
  (`'user'@'host'`) follows the same rule.

### F-03 (Low, fails closed): derived database names can exceed 64 bytes or contain `-`

A tenant id allows `-` and up to 64 bytes. An application may add a prefix. So
`prefix + id` can be up to 96 bytes and can contain `-`, and `DatabaseName` refuses both. This is
fail-closed (the tenant cannot be provisioned), not an injection.

Decision D-SEC-2 (to be recorded by the coordinator). A derived name is built only with
`DatabaseName::new(format!("{prefix}{id}"))`. If the result is refused, provisioning stops with an
error. There is no truncation, no silent `-` to `_` mapping (two ids could collide), and no
fallback name. If a mapping is wanted later, it needs its own decision and a collision test.

Case-insensitive collisions: MySQL with `lower_case_table_names=1` or `2` (the default on Windows
and macOS) treats `Tenant_A` and `tenant_a` as the same database. `DatabaseName` accepts both
spellings. D-SEC-2 therefore also requires one of these, enforced by provisioning and by the
`tenants.database` column:
- tenant database names are lower case only (derived names already are, since tenant ids are
  lower case; a configured prefix with upper-case letters must be refused or lower-cased once, at
  boot, before any name is derived), or
- uniqueness of `tenants.database` is checked case-insensitively (for example a unique index on a
  case-insensitive collation, or on `LOWER(database)`), so two tenants can never map to one
  database.

This is recorded as a requirement only; no code in this task enforces it yet.

Evidence: `rejects_65_bytes`, and `rejects_other_sql_and_path_metacharacters` (case `tenant-1`).

### F-04 (Low): `TenantError` messages repeated rejected input verbatim

`InvalidId`, `UnknownStatus` and `InvalidDatabaseName` formatted the raw value with `Display`.
Tenant ids can come from a client header, so a value containing a newline or an ANSI escape could
forge log lines.

Status: fixed in `src/tenant.rs` (the `shown` helper escapes the value and truncates it to 64
characters). Another writer made this change during this task. This agent did not write it;
it is listed here so the finding is complete.

Regression tests:
- `tenant::tests::tenant_error_display_escapes_and_truncates_hostile_input`
- `resolver` `header_error_message_cannot_inject_log_lines`
- `domain` `error_messages_never_carry_control_characters`

### F-05 (Info): secrets do not reach `Debug`, `Display` or serialized output

`Secret` prints a fixed marker for `Debug` and `Display`, and it has no `Serialize`: the manifest
has no serde dependency, and a test guards that. `Secret::expose` has one production call site,
`middleware/settings.rs`, where the value goes to `MySqlOptions::password`. The framework's
`ConnectionConfig` and `Source` `Debug` implementations redact the source. This was checked
against `laravel-rust-core-0.3.0/src/config/database.rs` (`impl fmt::Debug for ConnectionConfig`
and `impl fmt::Debug for Source`).

Regression tests:
- `secret::tests::debug_and_display_are_exact_and_hide_the_value`
- `secret::tests::different_secrets_format_identically`
- `secret::tests::secret_does_not_implement_serialize`
- `tenant::tests::tenant_debug_output_hides_the_password`
- `registry` `debug_output_hides_the_password`
- `middleware::settings` `connection_config_redacts_the_password`
- `middleware` `exhausted_budget_is_503_and_messages_hold_no_credentials`

### F-06 (Low): `Secret` is not zeroized, and its equality is not constant-time

`Secret` derives `Clone` and `PartialEq`. The value stays in freed memory until it is
overwritten, and comparing two secrets takes time that depends on the data.

Decision D-SEC-3 (to be recorded by the coordinator): accept for now. Zeroizing needs a new
dependency (`zeroize`), which this task does not allow. Equality is used only to detect changed
pool settings (`pool/budget.rs`, `slot.database != tenant.database`), never to check credentials
supplied by a client, so there is no timing oracle. Revisit if `Secret` is ever compared with
client input.

### F-07 (Low): `TenantDatabase` `Debug` shows host and username in clear

Only the password is a `Secret`. Host and username appear in `Debug` output.

Decision D-SEC-4 (to be recorded by the coordinator): accept. They are not credentials on their
own, and the spec requires only the password to be redacted. The crate never logs a `Tenant`
(`registry.rs` module docs), and responses to clients use fixed messages (F-08).

### F-08 (Info): tenant identification and connection routing fail closed

- Missing tenant context: `RoutingError::MissingTenant` returns 404, nothing is registered, and no
  connection name is produced, so there is nothing to fall back to.
- A tenant that is not servable (inactive, suspended or blocked) returns 404 before any pool is
  touched.
- A malformed host or port returns 500 with a fixed message, and no config is built.
- An exhausted pool budget, or a server, database or engine that changed under a leased pool, return 503 with a fixed
  message.
- A cached record from before a tenant moved never opens the old database again once the process has
  read the new record: it gets 503 and is dropped from the cache (`src/pool/places.rs`).
- An unknown or invalid host goes to the negative cache and never reaches the central database.
- `TENANCY_PRO_STRICT_MODE` defaults to true. With strict mode on,
  `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true` is refused at boot (`provider.rs` `boot` calls
  `TenancyConfig::problems`).

Every resolver's unknown and invalid input, trusted-proxy rule and tests are in the
[resolver table](ISOLATION.md#resolvers-and-refusals).

Note: with strict mode off and fallback on, no code path serves central data either. The
middleware has no fallback branch. If one is added, it needs its own test.

Regression tests:
- `missing_tenant_context_is_an_error_and_touches_nothing`
- `non_servable_tenant_is_refused`
- `suspended_tenant_is_refused_before_the_handler_or_any_pool`
- `request_runs_on_its_tenant_connection_and_missing_context_fails`
- `invalid_settings_is_500_with_a_fixed_message`
- `an_invalid_host_builds_no_config_and_names_no_host`
- `malformed_hosts_are_rejected_not_defaulted`
- `unknown_or_invalid_domain_fails_closed_without_writing`
- `unknown_host_is_negative_cached_with_its_own_ttl`
- `only_active_tenants_are_servable`
- `tests/provider_boot.rs::central_fallback_is_refused_in_strict_mode`

### F-09 (Info): tenant ids, hosts and connection names

Tenant ids are `[a-z0-9][a-z0-9_-]{0,63}`, so the connection name `tenant:<id>` cannot collide
between tenants or with the central connection. Hosts are normalized: userinfo, paths, wildcards,
IP literals, control characters and bad ports are rejected, and IDNs are converted with STD3
rules.

Regression tests:
- `tenant::tests::tenant_ids_are_validated`
- `domain` `rejects_userinfo`
- `domain` `rejects_injection_like_input`
- `domain` `rejects_invalid_labels`
- `domain` `rejects_invalid_ports`
- `header_resolver_reads_a_valid_id_and_refuses_an_invalid_one`
- `path_resolver_refuses_empty_or_invalid_segments`

### F-10 (Info): database root logins stored by the Admin Console

An owner can store the login that creates and drops tenant databases (`src/root_login/`). The whole login, with host and user, is one encrypted value, protected against changes, in `tenancy_root_logins`, bound to its purpose and kind of server. The key is `TENANCY_PRO_ROOT_KEY` (AES-256-GCM), or `APP_KEY` with the application's cipher; without a strong key nothing is stored.

| Threat | Result |
|---|---|
| A copy of the central database, without the key | The login cannot be read. |
| A changed value, or one moved from the other kind of server | Refused. The work stops; it never falls back to the configured connection. |
| An owner's session, or a read of any page, audit row or error text | The password is not there. |
| The database together with the key, or control of the running application | **Not protected.** The login can be decrypted. |
| Somebody who can write to the central database puts an older stored value back | **Not detected.** An old login is used until it is replaced. |

Other limits: the password stays in the memory of the process (F-06), and the connection of a replaced login stays registered until a restart. After a login was exposed, change its password on the database server.

## Decisions to record

The coordinator still needs to record these through `axonloop.py`. The implementing agent did not
record them.

- **D-SEC-1**: the provisioning contract (F-02), including the database-name denylist (system
  schemas and the central database's name, case-insensitive) and the rule that usernames are
  validated or bound before they reach SQL.
- **D-SEC-2**: derived database names are refused, never truncated or remapped (F-03), and tenant
  database names are lower case only or unique case-insensitively.
- **D-SEC-3**: no zeroize, and non-constant-time equality is accepted (F-06).
- **D-SEC-4**: host and username may appear in `Debug` (F-07).
