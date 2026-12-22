# ADR-0005 amendment: per-tenant database users on MariaDB

Status: **Proposed (draft).** Owner decision recorded: track option A. Nothing here is implemented, and ADR-0005 stays in force unchanged until this amendment is accepted. If it is accepted, ADR-0005 decision 5 is amended for MariaDB only. The MySQL 8 path does not change.

Written for: engineers who will implement and review MariaDB support for per-tenant users, and operators who run tenant databases on MariaDB. Related: ADR-0005 (the per-tenant MySQL user), ADR-0010 (the PostgreSQL role, whose "hash in Rust, send only the verifier" design this follows), ADR-0004 section 7 (stored credentials), ADR-0008 (create order).

## Context
ADR-0005 decision 5 creates each account with `CREATE USER ... IDENTIFIED BY RANDOM PASSWORD` (`src/mysql/sql.rs`, `create_user_random_password`). The server generates the password and returns it in the statement's result, so the password never appears in SQL text. MariaDB has no `RANDOM PASSWORD` clause. MariaDB's `CREATE USER` grammar accepts only `IDENTIFIED BY 'password'`, `IDENTIFIED BY PASSWORD 'password_hash'` and `IDENTIFIED {VIA|WITH} plugin [USING ...]` [S1]. So on MariaDB the statement is a syntax error and nothing is created.

Today the crate refuses MariaDB before any write in tenant create: `reserve` (`src/mysql/admin/steps.rs`) calls `refuse_mariadb` when a per-tenant user is wanted, before the tenant row, the database or any migration. `create_limited_user` calls it again as a backstop. The probe is `is_mariadb()` (driver kind, then `SELECT VERSION()`; a failed or empty probe is an error), and the refusal is `MARIADB_REFUSAL` ("per-tenant DB users need MySQL 8.0.18+") (`src/mysql/user.rs`, owner option C). The live canary checks that this refusal rolls the tenant back (`tests/tenant_user/live.rs`, `refused_on_mariadb`).

ADR-0005 rejected generating the password in Rust for two reasons: it needed a CSPRNG crate, and it put the password into SQL. Neither applies any more:
- **CSPRNG.** `laravel_core::str::try_random` (OS generator, returns an error instead of panicking) is already a dependency of the `laravel` feature, which `mysql` turns on (`Cargo.toml`). ADR-0010 (`src/postgres/scram.rs`, `new_password`) and impersonation tokens (`src/impersonation/token.rs`) already use it.
- **Password in SQL.** MariaDB accepts a precomputed hash (`IDENTIFIED BY PASSWORD '<hash>'`), stored in `mysql.global_priv` as given [S1][S2]. Only the hash goes into the SQL text, never the password. ADR-0010 does the same with a SCRAM verifier.

## Decision (proposed)
1. **Scope.** This applies only when `is_mariadb()` is true. On MySQL the code keeps `IDENTIFIED BY RANDOM PASSWORD` exactly as ADR-0005 describes, with the same statement, the same 20-character floor and the same tests.
2. **Password.** On MariaDB the crate generates the password in Rust: 40 letters and digits from `laravel_core::str::try_random` (about 238 bits, the same length as `scram::PASSWORD_LENGTH`). If the OS has no randomness, the create fails with an error and never panics. The password goes straight into a `Secret`, is never written into SQL text, and is returned once in `ProvisionedUser.password`. Storage is unchanged (ADR-0005 decision 7; the accepted risk of ADR-0004 section 7).
3. **Hash construction.** The server receives only the `mysql_native_password` hash:
   - `hash = "*" + UPPER(HEX(SHA1(SHA1(password_bytes))))`.
   - The outer SHA-1 is applied to the **20 raw bytes** of the inner digest, not to its hex text. This matches MariaDB's `compute_two_stage_sha1_hash` (`hash_stage1 = sha1(password)`, `hash_stage2 = sha1(hash_stage1)`), which `my_make_scrambled_password` writes as `'*'` (`PVERSION41_CHAR`) followed by upper-case hex (`octet2hex`, `_dig_vec_upper`) [S3].
   - The result is always 41 characters from `[*0-9A-F]`, so it sits between single quotes without escaping.
   - SHA-1 comes from the `sha1` crate 0.11. `sha1` 0.11.0 is already in `Cargo.lock` through `laravel-rust` 0.4.0 and `laravel-rust-http` 0.4.0 and uses `digest` 0.11.3, like the `sha2` 0.11 already used for SCRAM. It would become an optional direct dependency of the `mysql` feature, and no new crate enters the lock file. Hex is formatted with `{:02X}`, so no `hex` dependency is needed.
   - Statement, in MariaDB grammar order (`auth` `[REQUIRE]` `[WITH resource_option]` `[lock_option] [password_option]`) [S1]:
     `CREATE USER '<u>'@'<h>' IDENTIFIED BY PASSWORD '<hash>' REQUIRE SSL [WITH MAX_USER_CONNECTIONS n] PASSWORD EXPIRE NEVER`
     The minimum MariaDB version that accepts `PASSWORD EXPIRE NEVER` is not yet verified against release notes; see gap task MDB-USER-VERIFY.
4. **TLS requirement.** A `mysql_native_password` hash is enough to log in once an attacker also captures **one** login exchange. The client's reply is `xor(hash_stage1, sha1(seed, hash_stage2))` [S3]. Someone who has the stored `hash_stage2` and a sniffed seed and reply can therefore recover `hash_stage1` and answer any later challenge. MariaDB's own documentation gives this as the plugin's weakness [S2]. So on MariaDB:
   - The account is created with `REQUIRE SSL`, so the server itself refuses non-TLS logins as that user [S1].
   - The tenant connection must ask for TLS. Today `ConnectionSettings::connection_config` (`src/middleware/settings.rs`) sets no `ssl_mode` on `MySqlOptions`, so the tenant pool uses the framework default, and that default has not been verified. Provisioning on MariaDB is refused with fixed text unless the tenant connection settings require TLS (`SslMode::Require` or stronger, mirroring ADR-0010's `SslMode::Require` default for PostgreSQL). Gap task MDB-USER-TLS.
   - The admin connection carries the hash in the `CREATE USER` text, so it should also use TLS or a local socket. The operator documentation will say so. The crate cannot enforce this for a connection it does not build.
   - MariaDB 11.4 and later turn on TLS without configuration, using a self-signed certificate generated at start-up. The MariaDB client checks it with a fingerprint exchange that works with `mysql_native_password` [S4]. The Rust driver is not known to implement that exchange, so against a self-signed certificate `Require` encrypts but does not authenticate the server. That still defeats passive sniffing, which is the threat in the first bullet. Operators who need MitM protection configure a CA and a verifying mode.
   - Open question for the owner: whether `REQUIRE SSL` blocks localhost Unix-socket logins on MariaDB. The documentation does not say [S1]. The canary must check it before the host default `localhost` (ADR-0005 decision 4) is paired with `REQUIRE SSL`.
5. **Weaker auth plugin (accepted tradeoff).** The MariaDB account uses `mysql_native_password`: unsalted double SHA-1, a hash that is password-equivalent once a handshake is observed, and "not recommended" by MariaDB for high-security installations [S2]. MySQL 8 accounts keep the server default (`caching_sha2_password`). This is accepted because:
   - the password is 40 random characters, so the hash cannot be reversed offline (no dictionary or table applies);
   - the hash is useful to an attacker only together with a captured exchange, and TLS (decision 4) prevents that;
   - the stronger plugins are not usable by default. `ed25519` is not installed unless the operator runs `INSTALL SONAME 'auth_ed25519'` [S5], and computing its stored value in Rust would need a new Ed25519 dependency. A follow-up may add `ed25519` (or `parsec`) as an opt-in auth mode when the plugin is detected (gap task MDB-USER-ED25519, deferred).
6. **`strict_password_validation` falls back to option C.** If a password validation plugin (`simple_password_check`, `cracklib_password_check`, `password_reuse_check`) is active and `strict_password_validation` is on (its default), MariaDB rejects any statement that gives a password as a hash, because "the original plain-text password is not available" to validate. The error is "The MariaDB server is running with the --strict-password-validation option so it cannot execute this statement" [S6]. The plugins are not enabled by default [S6]. So:
   - Before `CREATE USER`, the admin connection makes read-only checks: `SELECT @@GLOBAL.strict_password_validation` and a count of active password-validation plugins in `information_schema.PLUGINS`. The exact `PLUGIN_TYPE` text must be verified on a live server (MDB-USER-VERIFY). If strict mode is on and any validation plugin is active, the create is refused **before any statement that changes data**, with a fixed message. This is the option C refusal, kept for this one server configuration. A failed check is an error, never a guess.
   - If the `CREATE USER` itself still fails with that error (a plugin was loaded between the check and the create), nothing was made. The error maps to the same fixed refusal and **no `DROP USER` is sent**, because an account of that name made concurrently by someone else must be left alone. ADR-0010 decision 7 handles a failed `CREATE ROLE` the same way.
   - The crate never turns `strict_password_validation` off and never sends the plain password as a fallback.
7. **Leak avoidance.** The hash is not the password, but it is treated as one (decision 4):
   - **`Secret`.** The whole `CREATE USER` statement is built into a `Secret` (redacted in `Debug`), and a new trait method takes that `Secret`. The method would be `AccountAdmin::create_user_with_hash(&self, statement: Secret) -> BackendResult<()>`, like `RoleAdmin::create_role` in `src/postgres/role_admin.rs`. Neither the hash nor the password is ever a plain `String` in an error, a log or `Debug` output.
   - **Unprepared.** The statement runs through the text protocol, never as a prepared statement, so the driver's statement cache never holds its text. `.unprepared()` is already used on PostgreSQL (`src/postgres/role_admin.rs`). Its behaviour on the MySQL driver must be checked against the `laravel-rust` 0.4.0 source before it is used (project rule: never invent framework APIs). Gap task MDB-USER-VERIFY.
   - **Scrubbed errors.** The framework quotes failing SQL in its errors, so every error from this statement is scrubbed before it is returned, the way `scrub` does it in `src/postgres/role_admin.rs`:
     - every `*` followed by 40 hex digits (either case) becomes `[redacted]`;
     - the exact hash, and its 40-hex body without the `*`, are replaced wherever they appear;
     - the password itself is replaced too, as defence in depth, even though it is never in the statement.
   - **Fixed refusal texts.** The refusals for no TLS, strict validation and server version carry no SQL, host, hash or password.
   - **Server side.** MariaDB keeps the hash in `mysql.global_priv` [S1] and writes the statement to the binary log, where replicas replay it. The documented problem with replicas running strict validation is MDEV-10956 [S7]. With the general query log on, the server may log it too. The hash is not the password (decision 5), but operators should restrict these logs like the central database and its backups (ADR-0004 section 7).
8. **Unchanged from ADR-0005:**
   - the name and host rules (decisions 3 and 4);
   - the refusal of an existing account on any host;
   - the escaped single-schema `GRANT` with no `GRANT OPTION`;
   - the rollback after `CREATE USER` succeeds (a failed `GRANT` drops the account and names it if that drop fails);
   - storage;
   - drop by generated name only.
   `MIN_GENERATED_PASSWORD` stays the MySQL floor. The MariaDB path checks that its own generated password is exactly 40 characters long and contains only letters and digits.

## Alternatives
- **Option C, refuse MariaDB (current).** Safe but gives no database-enforced isolation on MariaDB. It is kept as the fallback for strict validation (decision 6).
- **Send the plain password (`IDENTIFIED BY '<pw>'`).** Rejected, as in ADR-0005 and ADR-0010. The password would sit in SQL text, which the framework quotes in errors, and in the binary log.
- **`ed25519` or `parsec` plugin.** Stronger, but the plugin may not be loaded [S5] and a new dependency would be needed. Deferred (decision 5).
- **Generate the password server-side in a stored procedure.** Rejected for the reason ADR-0010 gives for `DO` blocks: the text of a failing dynamic statement reaches the error and the logs.

## Tests required (before Status can become Accepted)
Unit tests, no server:
- **`src/mysql/native_hash.rs` (new; one concern per file, D-012).**
  - Known vectors from MariaDB's documentation: `PASSWORD('mariadb')` = `*54958E764CE10E50764C2EECBB71D01F08549980` [S2] and `PASSWORD('notagoodpwd')` = `*3A70EE9FC6594F88CE9E959CD51C5A1C002DC937` [S8].
  - The output is 41 characters from `[*0-9A-F]`, and the result is never the hash of the hex text of the inner digest.
  - The hash type's `Debug` is redacted.
- **`src/mysql/sql.rs`.**
  - The MariaDB `CREATE USER` text: clause order, `REQUIRE SSL`, `MAX_USER_CONNECTIONS` only when above 0, `PASSWORD EXPIRE NEVER`.
  - The statement contains the hash and never the password.
  - The MySQL statement is unchanged.
- **`src/mysql/user/tests.rs` (recorder extended with strict and plugin flags and TLS settings).**
  - On MariaDB: the check, then the existence check, then create, then grant, in that order, and the create goes through `create_user_with_hash`, not `create_user`.
  - Refusal before any data-changing statement for each of: TLS not required, strict validation with a plugin active, a failed check.
  - A strict-validation error from `CREATE USER` sends no `DROP USER` and returns the fixed refusal.
  - A failed `GRANT` after a MariaDB create drops the account.
  - A randomness failure is an error, not a panic.
  - On MySQL the behaviour is unchanged (the existing tests still pass).
  - No password and no hash appear in any error, any recorded non-create statement, or `Debug` output.
- **Scrub tests (in the new admin module).** The `scrub_removes_the_verifier_and_its_parts` pattern is applied to `*<40 hex>`: upper and lower case, the bare 40-hex body, the hash reformatted inside a longer message, and a message with no hash left unchanged.
- **`tests/tenant_user.rs` (public API).** The `ProvisionedUser`, `Tenant` and `MysqlSettings` `Debug`/`Display` canary still passes with a MariaDB-generated password.

Live canary (`tests/tenant_user/live.rs`, `#[ignore]`) against a throw-away MariaDB container (11.4 or later; record the exact version):
- Replace `refused_on_mariadb` with the positive path, and check:
  - two tenants are created;
  - each logs in through `ConnectionSettings::connection_config` over TLS;
  - tenant A is refused tenant B's table, the central `tenants` table, `CREATE DATABASE` and `mysql.user`;
  - `SHOW GRANTS` lists one `ALL PRIVILEGES` on A's schema and no `GRANT OPTION`;
  - `mysql.global_priv` shows the account as `mysql_native_password` with `REQUIRE SSL` (`ssl_type`);
  - a non-TLS login as A is refused;
  - `tenant:drop` removes the account;
  - the orphan refusal still applies.
- With `simple_password_check` loaded and strict validation on, `tenant:create` fails with the fixed refusal and leaves no database, row or account.
- Record whether a `localhost` Unix-socket login satisfies `REQUIRE SSL` (the open question in decision 4).
- The MySQL 8 canary keeps passing unchanged.

## Sources (accessed 2026-12-22)
- [S1] MariaDB, CREATE USER (grammar, `IDENTIFIED BY PASSWORD`, hash stored as given, `REQUIRE SSL`, clause order): https://mariadb.com/kb/en/create-user/ (current KB page; covers 11.4 and later and earlier).
- [S2] MariaDB, Authentication Plugin `mysql_native_password` (SHA-1 based, "not recommended" for high security, `mysql.user` copy plus a sniffed connection allows login, example `*54958E76...`): https://mariadb.com/kb/en/authentication-plugin-mysql_native_password/
- [S3] MariaDB Server source, `sql/password.c`, branch 11.4 (`compute_two_stage_sha1_hash`, `my_make_scrambled_password`, `PVERSION41_CHAR`, `octet2hex`, protocol comment): https://github.com/MariaDB/server/blob/11.4/sql/password.c
- [S4] MariaDB, Zero-Configuration SSL (from 11.4; self-signed certificate; fingerprint check with `mysql_native_password`, `ed25519`, `parsec`): https://mariadb.com/docs/server/security/encryption/data-in-transit-encryption/zero-configuration-ssl
- [S5] MariaDB, Authentication Plugin `ed25519` (not installed by default; `INSTALL SONAME 'auth_ed25519'`): https://mariadb.com/kb/en/authentication-plugin-ed25519/
- [S6] MariaDB, Password Validation (`strict_password_validation` on by default; rejects hashed passwords when a validation plugin is loaded; the error text; plugins not enabled by default): https://mariadb.com/docs/server/reference/plugins/password-validation-plugins/password-validation
- [S7] MariaDB Jira MDEV-10956 (a hashed password in the binary log is rejected on a replica with strict validation): https://jira.mariadb.org/browse/MDEV-10956
- [S8] MariaDB, `PASSWORD()` function (example `PASSWORD('notagoodpwd')`): https://mariadb.com/docs/server/reference/sql-functions/secondary-functions/encryption-hashing-and-compression-functions/password
- Crate versions from this repository's `Cargo.lock`: `sha1` 0.11.0 (`digest` 0.11.3), `laravel-rust` 0.4.0, `laravel-rust-core` 0.4.0.
