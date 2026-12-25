# ADR-0005: Per-tenant database user (database-enforced isolation)

Status: accepted (owner decision, final); implemented in `src/mysql/` (task ISO-DBUSER-001), opt in. Evidence below.

Written for: engineers and operators who want database-enforced isolation between tenant databases. Related: ADR-0004 (isolation scope, section 7 on stored credentials), ADR-0006 (database mode), ADR-0008 (create order).

## Context
All dedicated tenants can log in with one shared server account. A bug that picks the wrong database name then reads another tenant's data. A MySQL account limited to one schema turns that bug into an access-denied error raised by the server, independent of the application code.

## Owner decisions (final)
- **Opt in.** Off by default; an explicit setting turns it on.
- **Host.** The account host is `localhost` by default and configurable. It is never `%` unless the operator configures `%`.
- **Provisioning account.** Accounts are made with the central admin account, a privileged credential: it is a `Secret`, never in `Debug`, `Display`, logs or output, and never stored in tenant rows.

## Decision
1. **Opt in.** `DbUserSettings { enabled: false, .. }` is the default (`src/mysql/settings.rs`, `DbUserSettings`); `MysqlSettings::with_db_users` turns it on. Off means tenants use the server defaults (`ServerDefaults`) or the user the operator supplied to `tenant:create`.
2. **When.** Dedicated mode only, and only if the operator did not pass their own user (`src/mysql/admin/plan.rs`, `wants_user`). It happens in the `finish_create` step (ADR-0008), after the database exists and is migrated. Migrations of the new tenant run with the server default account, which needs DDL rights on the tenant schema.
3. **Name.** Deterministic: `u_<database>` when it fits in 32 characters (MySQL's limit), else `u_<13 characters>_<16 hex of an FNV-1a hash>` (`src/mysql/account.rs`, `tenant_user_name`). Built by an allow-list type (`DbUser`, `[A-Za-z0-9_]{1,32}`). The database part already passed `validate_identifier` (`src/identifiers.rs`, through `DatabaseName`). Both may therefore sit between quotes in SQL.
4. **Host.** `DbHost` (`[A-Za-z0-9._:%-]{1,255}`), default `localhost` (`src/mysql/account.rs`, `impl Default for DbHost`). An application on another host, or one reaching a container through a published Docker port (the server then sees the bridge gateway address), must configure its host or a pattern such as `10.0.%`; `%` is accepted only when configured.
5. **Password.** `CREATE USER ... IDENTIFIED BY RANDOM PASSWORD` (MySQL 8.0.18+). The server generates the password with its CSPRNG and returns it in the statement's result (column `generated password`); it is read into a `Secret` at once. It is never in SQL text, because the framework prints failing SQL in error messages. A password shorter than 20 characters (MySQL's default `generated_random_password_length`) is refused. MariaDB lacks the syntax, so the statement fails and nothing is created (fail closed). The alternative, generating in Rust, needs a CSPRNG crate and puts the password into SQL; rejected.
6. **Grants.** `GRANT ALL PRIVILEGES ON \`<db>\`.* TO user`, no `GRANT OPTION`, no global privileges (`src/mysql/sql.rs`, `grant_own_database`). In a `GRANT` schema name `_` and `%` are wildcards; a validated name has no `%`, and each `_` is written `\_`, otherwise `tenant_1` would also cover `tenantx1`. The account may also get `MAX_USER_CONNECTIONS` (`DbUserSettings::max_user_connections`).
7. **Storage.** The user, password and account host are saved in `tenants.db_username`, `tenants.db_password` and `tenants.db_user_host` in the same statement that clears the provisioning marker. The password is stored readable, the accepted risk of ADR-0004 section 7; restrict the central database and its backups. The loader builds `TenantDatabase` from these columns, and the middleware's `ConnectionSettings::connection_config` passes them to the driver, so the tenant's pool logs in as that user. The admin account's credentials are never written to a tenant row.
8. **Failure (fail closed).** `src/mysql/user.rs`, `create_limited_user`:
   - an account of the generated name already existing on any host is refused before anything is made (it may be an orphan holding grants from an earlier tenant, and its password is unknown);
   - a failed `CREATE USER` makes nothing;
   - after `CREATE USER` succeeds, a missing or short password, or a failed `GRANT`, drops the new account again;
   - if recording the credentials fails, the account is dropped again (`src/mysql/admin/finish.rs`, `finish_create`). When it is not known whether they were recorded (the reply was lost and the row cannot be read), the account is kept and named in the error;
   - if a drop fails, the error names the account left behind.
   Any of these fails the create, and `ops::admin::create_tenant` rolls back the database and the row (ADR-0008). A retry after a rollback starts clean. The create is not idempotent in the sense of adopting an existing account; this is deliberate.
9. **Drop.** `tenant:drop` removes the account only when the stored `db_username` equals the generated name for that database, at the stored `db_user_host` (`src/mysql/admin/remove.rs`). An operator-supplied user is never dropped. `DROP USER IF EXISTS` makes a retry safe.
10. **Privileges needed.** The `admin_connection` needs `CREATE`, `DROP`, `CREATE USER`, `GRANT OPTION` on the tenant schemas, and `SELECT` on `mysql.user`. It defaults to the central connection; use a separate privileged connection (`MysqlSettings::with_admin_connection`). Its credentials stay in the framework's connection configuration, whose `Debug` redacts the source.

## Reference package
The reference implementation (`references/laravel-rust-tenancy`) makes the same choices, which this ADR follows except where the owner decided otherwise:
- Off by default: `src/config.rs:153` ("Off by default; nothing changes until it's turned on") and `:288` (`tenant_database_users: false`).
- Server-generated password, read from the result, never in SQL: `src/tenant_users.rs:302-316` (`generated`), with the 20-character floor at `:257-260` (`MIN_GENERATED_PASSWORD`).
- Create, grant one database, drop again on failure: `src/tenant_users.rs:636-664`.
- Grant target with `_` and `%` escaped: `src/tenant_users.rs:247-255` (`grant_target`).
- 32-character user name limit: `src/tenant_users.rs:46` (`MAX_USER`).
- Host validation: `src/tenant_users.rs:118-128`.
- Differences: the reference defaults the host to `%` (`src/config.rs:290`); the owner chose `localhost`. The reference names users with a random suffix and keeps the encrypted password in a separate table (`src/tenant_users.rs:13-17`, `:25-33`); this crate derives the name from the database, so `tenant:drop` can recognise its own account, and stores the password in the tenant row (ADR-0004 section 7).

## Limits
- The account can run anything inside its own schema, including DDL. It cannot read other schemas, other accounts or global data.
- The central tables are not protected by this; the central credentials are the operator's concern.
- Existing tenants are not converted. A move to per-tenant users needs a separate command.
- There is no environment variable for the setting yet; it is set in code with `MysqlSettings::with_db_users`.

## Evidence
- Unit tests, no server:
  - `src/mysql/user/tests.rs`: the statements and their order, the `localhost` default, rollback after a failed grant, a missing password or a short password, refusal of an existing account, a failed rollback naming the account, no password in any statement, error or `Debug`.
  - `src/mysql/sql.rs`: no password in any statement, escaped grant, no `GRANT OPTION`, no `*.*`.
  - `src/mysql/account.rs`: name and host allow lists, hashed names stay distinct.
  - `src/mysql/admin/plan.rs`: opt in, operator user wins, default mode makes none.
  - `src/mysql/admin/remove.rs`: only the generated user is recognised.
  - `tests/tenant_user.rs`, through the public API: off by default, `localhost` default, injection-shaped names and hosts refused, and a canary that no password appears in `Debug` or `Display` of `ProvisionedUser`, `Tenant`, `TenantDatabase` or `MysqlSettings`.
- Live canary: `tests/tenant_user/live.rs` (`#[ignore]`, needs `TENANCY_PRO_TEST_MYSQL_URL`). Against a MySQL 8 server it:
  - creates two tenants with `tenant:create`, with per-tenant users on and the host set to `%` explicitly;
  - connects as each tenant through `ConnectionSettings::connection_config`;
  - checks that tenant A's user is refused tenant B's table (error 1142), the central `tenants` table, `CREATE DATABASE` and `mysql.user`, and that `SHOW GRANTS` lists one `ALL PRIVILEGES` grant on A's schema, without `GRANT OPTION`;
  - checks that `tenant:drop` removes the account;
  - checks that a create meeting an orphan account of the same name is refused and rolled back.
