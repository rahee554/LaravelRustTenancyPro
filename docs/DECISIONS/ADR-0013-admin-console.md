# ADR-0013: Admin console (opt-in, production-capable, signed-in operators only)

Status: **proposed** (2026-12-25, ADMIN-CONSOLE-001). Slice 1 (gate, network rules, tables, stores) is in `src/admin_console/`; see "Slice 1 as built". Nothing answers a request yet.

Written for: the implementers of the console, and the reviewers who must check that it does not open production. Related: ADR-0011 (local test console), ADR-0008 (create order, scheduled deletion), ADR-0012 (database copy and conversion, designed at the same time, not yet in this folder when this was written), D-005 to D-007 (central and tenant registries), D-012 (one concern per file), `docs/ISOLATION.md`.

## Summary
The crate gets a second, separate console for real work: see tenants and their databases, run migrations, back up, restore, schedule deletion, follow long jobs. An application adds the feature `admin-console`, one provider line with its central domains, and a few settings. The crate brings pages, assets, tables and commands.

It is off by default. It answers on one central domain, to listed networks, to a named operator who opened a single-use link printed by a console command on the server, typed a one-time code and gave the server's own token (owner rules of 2026-12-25, section 16). Everyone else gets the application's own unknown-page answer, because the console hands the request back to the framework untouched. There is no password form.

## Context
The owner wants a complete, minimal, very secure admin console inside the package. ADR-0011 already ships a test console, but it is safe only because it cannot run in production: loopback, `APP_ENV` local or testing, strict mode off. An admin console must run in production with strict mode on.

### Framework facts (laravel-rust 0.5.0, read from the registry source)
| Fact | Evidence |
|---|---|
| A provider can append **global** middleware. It runs before routing, on every request, after `SecurityHeaders`, `TrustHosts`, `HandleCors`, `SpoofMethods` and the input transforms. | `laravel-rust-0.5.0/src/container/registrar.rs:404-408`; `laravel-rust-http-0.5.0/src/http/middleware/pipeline.rs:988-996,1108-1112` |
| Middleware may answer itself or pass the request on with `next.run(request)`. | `pipeline.rs:28-61` |
| A registered route leaks: a wrong method gives 405 with `Allow`, and `OPTIONS` gives 200 with `Allow`, without running the route's middleware. | `laravel-rust-http-0.5.0/src/routing/dispatch.rs:111-156` |
| An application can replace the unknown-page answer with its own fallback, so a hand-made 404 cannot be sure to look the same. | `laravel-rust-http-0.5.0/src/routing/router.rs:278-313` |
| `Forwarded` and `X-Forwarded-*` are removed unless the direct peer is a trusted proxy. With `trust_proxies(["*"])`, and by default on Laravel Cloud, **every** direct caller is trusted and can choose its reported address, scheme and host. | `laravel-rust-http-0.5.0/src/http/middleware/proxies.rs:95-131`; `pipeline.rs:1028-1036` |
| The direct peer is the `ConnectInfo<SocketAddr>` request extension. | this crate's `src/middleware/resolution.rs:8-12,110-112` |
| `TrustHosts` checks nothing in `local` and `testing`; elsewhere it trusts the `APP_URL` host and its subdomains. | `laravel-rust-http-0.5.0/src/http/middleware/hosts.rs:41-47,109-132` |
| The session is one application-wide store, and the framework's CSRF check depends on it. Cookies added with `with_cookie` get the application's `SESSION_DOMAIN`, which breaks a `__Host-` cookie. A raw header is left alone. | `laravel-rust-http-0.5.0/src/session/middleware.rs`; `laravel-rust-core-0.5.0/src/cookie/mod.rs:22-46`; `laravel-rust-http-0.5.0/src/http/response_headers.rs:189` |
| The default connection is a sentinel outside a tenant scope, so console code must name the central connection: `laravel::config().database.default` keeps the name. | this crate's `src/provider.rs:120-128`, `src/commands/tenant_status.rs:3-5` |
| `laravel::task::background` starts work that outlives the request. Shutdown waits for it, then cuts it off. It is not durable. | `laravel-rust-core-0.5.0/src/task.rs:247-290` |
| **Migrations are forward-only. There is no `down` and no rollback**, in the framework or in this crate. | `laravel-rust-0.5.0/docs/migrations.md:95`; `src/backend.rs` |
| Schema inspection exists (`schema().tables()`, `columns`, `indexes`, `foreign_keys`); table and database size does not. | `laravel-rust-database-0.5.0/src/db/schema/inspect.rs:18-103` |
| The framework has no passkey, WebAuthn or TOTP support, and a package cannot register an auth guard. | `laravel-rust-0.5.0/docs/packages.md:115` |

### Security guidance used
| Source (read 2026-12-25) | Used for |
|---|---|
| OWASP ASVS **5.0.0**, V6: https://github.com/OWASP/ASVS/blob/v5.0.0/5.0/en/0x15-V6-Authentication.md | 6.3.3 more than one factor; 6.5.1 codes used once; 6.5.2 plain fast hash only at 112 bits or more; 6.5.5 out-of-band code lives at most 10 minutes; 6.5.8 server clock |
| ASVS 5.0.0, V7: https://github.com/OWASP/ASVS/blob/v5.0.0/5.0/en/0x16-V7-Session-Management.md | 7.2.4 new token at every authentication; 7.3.1 and 7.3.2 idle and absolute limits; 7.4.2, 7.4.5 end sessions on disable and by an administrator; 7.5.3 second check for sensitive actions |
| ASVS 5.0.0, V3 and V8: `0x12-V3-Web-Frontend-Security.md`, `0x17-V8-Authorization.md` at the same tag | 3.3.3 `__Host-`; 3.4.1 to 3.4.6 headers; 3.5.4 separate applications on separate hostnames; 8.3.2 role changes at once; 8.4.2 several layers in front of admin interfaces |
| OWASP cheat sheets (living documents): [Session](https://cheatsheetseries.owasp.org/cheatsheets/Session_Management_Cheat_Sheet.html), [CSRF](https://cheatsheetseries.owasp.org/cheatsheets/Cross-Site_Request_Forgery_Prevention_Cheat_Sheet.html), [MFA](https://cheatsheetseries.owasp.org/cheatsheets/Multifactor_Authentication_Cheat_Sheet.html), [Logging](https://cheatsheetseries.owasp.org/cheatsheets/Logging_Cheat_Sheet.html) | `SameSite` is scoped to the site, not the origin, so a tenant on a sibling subdomain counts as same-site; `Origin: null` is not proof; no tokens or connection strings in logs |
| NIST SP 800-63B-4: https://pages.nist.gov/800-63-4/sp800-63b.html | A one-time code is accepted once; idle limit at most 1 hour and overall at most 24 hours at AAL2 (ours are shorter); typed codes are not phishing-resistant |
| MDN, `Origin`: https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Origin | Under `Referrer-Policy: no-referrer` a form post sends `Origin: null`, so the console uses `same-origin` |

## Decision
### 1. A feature and provider of its own
Feature `admin-console`, provider `TenancyAdminProvider`, module `src/admin_console/`, files in `resources/admin-console/`, prefix `/tenancy-pro`. The test page of ADR-0011 is one of its sections since 2026-12-25 (`src/admin_console/test_page/`, feature `central-console`). There is one gate and no "or": the page is behind every check of this console, for owners, and its own switches come on top. Nothing of this console depends on the test page. Shared behaviour lives in `src/ops/` and `src/backups.rs` only.

```rust
providers.add(TenancyServiceProvider::new().with_http(resolver, tenancy));
providers.add(TenancyAdminProvider::new());          // .with_directory(..) for your own admin users
```

### 2. No routes: one global middleware that steps aside
`AdminFront` is appended to the global middleware by the provider's `register`, only when the console is on. For a request that is not allowed it calls `next.run(request)` unchanged. The answer **is** the application's answer to an unknown page: body, headers, any method, any custom fallback. This solves the 405 and `OPTIONS` leak, and it is why the console is not mounted with `Router`.

`AdminFront` dispatches from one static table, `ROUTES: &[AdminRoute]` (method, path pattern, role, check level, handler). A handler cannot be reached except through the table, and the tests walk the same table. Consequences: `route:list` does not show the console, and the 30 second route timeout does not apply, so `AdminFront` wraps the handler in `laravel::task::timeout` (30 s) itself.

The checks run in this order. Any failure in 1 to 6 means "step aside".
1. The path is `/tenancy-pro` or below it.
2. Host: `request.host()` equals `TENANCY_PRO_ADMIN_HOST`.
3. Peer and proxy (section 4).
4. Scheme: `request.is_secure()`, except on a loopback host with a loopback peer.
5. Fetch metadata: `Sec-Fetch-Site`, when present, is `same-origin` or `none`. Only `GET /sign-in/{selector}` also accepts `cross-site` and `same-site`, and only with `Sec-Fetch-Mode: navigate`, because the operator may click the link in another program.
6. The method and path are in `ROUTES`, and there is a live session, or for the sign-in routes a live link.
7. For a change: `Origin` equals the console's own origin exactly (`https://<host>`; on a loopback host, `request.origin()`), so absent or `null` is refused, and the CSRF token matches. The body is read with `load_input` only here and for the sign-in form, only when `Content-Length` is present and at most 16 KB, and then with `request.parse::<T>()`. Failure: 403 page, audited. A caller that got here already holds a session, so there is nothing left to hide.
8. No tenant owns the host: `TenancyBackend::tenant_for_domain(host)` is `None`. Checked with each session, because a tenant domain can be added after boot. Failure: step aside and log an error.
9. Role, then the check level of section 6. Failure: 403 page, audited.

Checks 1 to 5 use no database.

### 3. Off by default, and boot refuses unsafe settings
`gate::decide(&AdminSettings, env, ..) -> Off | Mount | Refuse(reason)` is a pure function without framework types, like ADR-0011's. `Refuse` fails boot with a sentence that names the setting. It refuses when the console is on and:
- the application gave no central domain; `TENANCY_PRO_ADMIN_HOST` is not exactly one of them (a loopback host outside the list is accepted only in `local` and `testing`); it is unset and there is not exactly one;
- `TENANCY_PRO_ADMIN_TOKEN` is missing or not of the form of section 16;
- `TENANCY_PRO_ADMIN_HOST` holds a scheme, port, path or wildcard, or is an IP address other than loopback;
- `APP_ENV` is not `local` or `testing` and `TENANCY_PRO_ADMIN_ALLOW_IPS` is empty. To admit every network, write `0.0.0.0/0,::/0`; that logs a warning at each boot;
- an entry of the allow list or proxy list is not an address or network, or a proxy is also in the allow list (unless the allow list admits everyone);
- the second factor is off and the host is not loopback, an allow entry is outside loopback, or a proxy is listed;
- `APP_KEY` cannot encrypt a probe value with `laravel::crypt::encrypt_string`;
- a time limit is zero or above its maximum (section 12).

**Difference from the brief:** boot cannot see whether TLS is in front of the process. HTTPS is therefore enforced on every request (check 4), and printed links always start with `https://` unless the host is loopback. A request counts as HTTPS only when its direct peer is listed in `TENANCY_PRO_ADMIN_PROXIES` and that proxy says `X-Forwarded-Proto: https` (the application must list it in `trust_proxies` too, or the framework removes the header). The scheme in the request line is the client's own claim and is ignored, and the framework reports no TLS of its own, so without a listed proxy the console answers only plain requests from the same machine on a loopback host.

The host is one of the application's central domains (the owner's rule, section 16, which also states the risk this leaves). A loopback host with an SSH tunnel is supported and is the safest way to use the console in production on a server with no local reverse proxy that passes `Host` through (section 4): `TENANCY_PRO_ADMIN_HOST=localhost`, allow list `127.0.0.1,::1`, `localhost` in the application's `trust_hosts`, and `localhost` among its central domains (outside `local` and `testing`).

### 4. Network allow list and forged headers
The address that counts is worked out by the console, never taken from `Request::ip()`: when the application trusts every hop, `ip()` is the leftmost `X-Forwarded-For` entry, which the client writes (`laravel-rust-http-0.5.0/src/http/middleware/proxies.rs:121-126`). So:
- If the request still carries any `Forwarded`, `X-Forwarded-*` or `X-Real-IP` header, the **direct peer** must be in `TENANCY_PRO_ADMIN_PROXIES`. Otherwise step aside. A forged header from a direct caller is thus refused whatever the application trusts.
- Without a listed proxy as peer, the client is the peer. With one, all `X-Forwarded-For` lines are joined and read from the right, listed proxies are skipped and the first other address is the client. An entry that does not parse, or no address left, means step aside.
- An IPv4-mapped IPv6 entry in either list is refused at boot: write it as IPv4. A proxy prefix shorter than `/8` is refused; an allow entry shorter than `/8` is warned about at each boot.
- An unknown peer (no `ConnectInfo`, or `0.0.0.0`) is refused.
- A listed proxy must write `X-Forwarded-For` itself, appending or replacing. One that passes the header through lets the client choose its address.

Behind a CDN and a load balancer the client found this way may be the CDN's. That is refused, not admitted; the fix is to list the CDN in `TENANCY_PRO_ADMIN_PROXIES` and in the application's `trust_proxies`.

Residual risk: any reverse proxy on the same machine that passes `Host` through makes remote callers look local, unless the application trusts it: the framework removes `X-Forwarded-*` from untrusted peers before any middleware runs (`laravel-rust-0.5.0/src/foundation/kernel.rs:386`), so the console sees a loopback peer and no forwarded header. With a public host, check 4 still refuses them, because the request does not look secure. With a loopback host, a forged `Host: localhost` passes, and the sign-in link and code are then the only barrier. The guide says to use a loopback host only when no local proxy passes the `Host` header through, and never to turn the second factor off beside one.

### 5. Sign-in: a link from the server, then a code
1. `tenancy:admin-link NAME` prints `https://<host>/tenancy-pro/sign-in/<selector>#<verifier>`. Selector 24 and verifier 48 random characters. The database holds a keyed hash of each (HMAC-SHA-256 under the server token; the verifier's is also bound to the operator and to when the link ends), never either value. The framework's own request log holds the path and therefore the selector; the selector alone opens nothing, and the console's own log events and audit rows never hold it. The verifier has over 250 random bits, so no slow password hash is needed. Lifetime 10 minutes. A new link for an operator cancels the earlier one.
2. The verifier is in the URL fragment, which browsers do not send, so it never reaches an access log, a `Referer` or a link preview. A `GET` never uses the link up.
3. The page has three fields: the sign-in key (filled from the fragment by a small script, then the fragment is removed with `history.replaceState`; without JavaScript the operator pastes it), the 6-digit code and the server token.
4. `POST` checks the verifier, the token (in constant time) and the code, all three every time. A wrong value adds one to `attempts`; the fifth burns the link. The page says "The key or the code is not right" for any of them, and the same for a `POST` to a link that is used or burnt and not yet expired. Its `GET` is the unknown page.
5. In one transaction: `UPDATE .. SET used_at WHERE selector = ? AND used_at IS NULL AND expires_at > ?` must change one row, the code's time step is claimed (below), the audit row is written, the session is created. If any part fails, nobody is signed in. A transaction matters because outside one the framework may send a query again (`src/impersonation/redeem.rs:10-14`).

**Second factor: TOTP** (RFC 6238, SHA-1, 6 digits, 30 seconds, skew 1, the form every authenticator app accepts) through `totp-rs` 6.0.0 (MIT, Rust 1.88; https://docs.rs/crate/totp-rs/6.0.0). `Totp::check(code, time) -> Option<u64>` returns the matched step and leaves replay to the caller, so the step is claimed with `UPDATE .. SET last_step = ? WHERE operator = ? AND last_step < ?`. The secret is stored with `laravel::crypt::encrypt_string`, together with the operator's name, which is compared on every read, so a secret copied to another row is refused. Enrolment is only by `tenancy:admin-totp`, which prints the `otpauth://` address and the text key, asks for one code, and saves only when it matches. `tenancy:admin-link` refuses an operator without a factor while the factor is required.

**Why not the others**
- **Password with TOTP: rejected.** It puts a form on the network that can be guessed at and needs reset, breach checks and hashing. The operators already have server access, and the link reuses exactly that.
- **Passkeys: deferred, not rejected.** They resist phishing, and `webauthn-rs` 0.6.3 is audited and no longer needs OpenSSL (https://docs.rs/crate/webauthn-rs/0.6.3). But they need JavaScript, a browser enrolment page and recovery, and a much larger dependency tree. The phishing risk is small here: the address comes from the operator's own server, not from a message. Add them, as a second kind of factor, when a user of the package must meet ASVS level 3 (6.3.3) or when links are delivered other than by the terminal.

**The application's own admin users.**
```rust
pub trait AdminDirectory: Send + Sync {
    /// The role of an enabled operator; None when unknown or disabled.
    fn role<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<AdminRole>, BackendError>>;
}
```
The default reads `tenancy_admin_operators`. Each row there is sealed: a keyed hash of name, role and disabled state under the server token, checked at sign-in and with every request of a session. A row that does not verify counts as no operator, so a role or a disabled state changed by hand gives nothing. All `tenancy:admin-operator` commands therefore need the token. After a change of token, `tenancy:admin-operator --reseal` prints each name, role and state, asks for the word `seal`, and seals exactly what it printed; `save` and `enable` refuse an unsealed row, `disable` works on it and leaves it unsealed. Not covered: putting an earlier sealed state of a row back. An application passes its own to `with_directory`; how it protects its roles is its own matter. The role is read again on **every** request, so a change or a disable works at once (ASVS 7.4.2, 8.3.2). `admin_console::sign_in_link(name)` is public, so an application can hand a user over from its own sign-in. The code is still asked for.

### 6. Session, CSRF and check levels
**Session.** 48 random characters in `__Host-tenancy_admin`, written with `with_header("set-cookie", "..; Path=/; Secure; HttpOnly; SameSite=Strict")` and never with `with_cookie`. The row is found by a keyed hash of the id under the server token and holds nothing else of it. Idle limit 15 minutes, absolute limit 8 hours, checked on the server with the server's clock. `last_seen_at` is written at most once a minute; background polling (`/jobs/{id}/state`) does not extend the session. The id changes at sign-in and after each fresh code. The session names an operator; it is not bound to an IP address, because the allow list is checked on every request. Nothing is shared with the application's or a tenant's session.

**CSRF.** A token per session in every form: the keyed hash of the session id, operator, absolute limit and time of the last code (192 bits), so a row written or altered by hand is not a session. It is compared by the SHA-256 of both sides so the time says nothing about the token, plus the exact `Origin` and fetch-metadata checks. Three layers, because a hostile tenant on a sibling subdomain is same-site and `SameSite=Strict` does not stop it. A `GET` never changes anything.

**Check levels.** Each level includes the one above it.

| Level | Asks for | Used by |
|---|---|---|
| Read | session and role | every page |
| Change | `Origin` and CSRF token | back up, migrate one tenant, check, cancel a job, maintenance on and off, suspend, activate, sign out; for owners: rename a tenant, add a domain or make it primary, remove a domain (the last one also needs the tenant id typed), create a tenant (also needs a code of the last 5 minutes), give up a tenant whose creation never finished (also needs the tenant id typed and a code of the last 5 minutes) |
| Confirm | the target typed exactly (tenant id, `all` or `central`), compared on the server | migrate all tenants, cancel a deletion |
| Danger | a code entered within the last 5 minutes, and `TENANCY_PRO_ADMIN_DANGEROUS=true` | restore, schedule deletion, purge, central migrations, store or remove a database root login, convert, copy, end another operator's sessions |

**Owner decision of 2026-12-25:** maintenance and suspend are one click with a message or reason beside the button, so they are level Change; the typed confirmation is gone for them and for activate. The console also creates tenants and offers actions per tenant (ADMIN-CONSOLE-010).

The fields of Confirm and Danger (`confirm`, `code`) travel in the action's own form; there is no separate confirm page. If no code was given in the last 5 minutes, the form has a code field too. Five wrong codes end the session. When the switch is off, the button is replaced by one line: "Switched off on this server (TENANCY_PRO_ADMIN_DANGEROUS)". On loopback without a second factor, "fresh" means signed in within the last 5 minutes.

**Tenant creation and domains (ADMIN-CONSOLE-010).** Owners create tenants and edit their name and domains. An earlier version of this section said there is no tenant creation; the owner decided otherwise on 2026-12-25. It is still safe, because:
- The console and `tenant:create` call the same function (`src/ops/new_tenant.rs`) with the same checks, order and undo (ADR-0008). The console adds no way to make or adopt a database.
- The form has no field for a password, user, host, port or database name. The server makes the tenant's own password, as `tenant:create` does. No password enters the form, the job, the audit log, a URL or an error text. A registered server is offered by name and engine only, when it is trusted and the application configured its engine.
- The route is level Change plus a fresh code that the handler checks last, so a wrong code or a refused value costs nothing that was typed. It is not level Danger: creating destroys nothing, and there is no target to type again.
- It runs as a job. The form's `request_key` makes a double submit or a reload one tenant, and `active_key` stops a second create of the same id.
- A failure leaves the state `tenant:create` leaves: everything undone, or a row still marked `provisioning`. The page names the step, says what is left and shows the form filled in; sending it again continues, on the server the row names. The text of the error of a create step (the driver's or the application's) is not shown, stored or logged by the console, because nothing guarantees that it holds no login. `tenant:create` on the server prints it. Other faults of the central database, such as reading the tenants or storing the name, are logged as everywhere in the console, with the logins in URLs masked.
- Two runs of one create may overlap, for example after a job lost contact. The undo of one drops the database only while the tenant's row is locked and still `provisioning`, and a run does not finish a tenant whose database another run has dropped (ADR-0008).
- The job starts only while its operator is still an owner (`JobKind::role`).
- With SQLite tenants and no registered `TenantAdmin`, where `tenant:drop` cannot run, an owner can give up a tenant that never finished: the typed id, a fresh code and the audit row first. Only the row and its domains go. The database file stays and is named, because the console cannot prove whose it is.
- A new tenant is inactive and serves nobody until it is activated.
- Domains follow the rules of `tenant:domain:*`. A removal counts and deletes while the tenant's row is locked, so the last domain goes only with the typed id. The console's host, every central domain and the `APP_URL` host are refused too, because a tenant that owns the console's host closes the console (check 8).
- The ids in `TENANCY_PRO_RESERVED_NAMES` and `new` are refused: `/tenants/new` is the form.

An application needs nothing new for this. With a registered `TenantAdmin` (`MysqlTenancy` registers one) the console uses it. Without one, when the default engine is SQLite, it uses the crate's own (`src/sqlite/admin.rs`) with the registered engine and backend. In any other application the page says that tenants cannot be changed here.

There is no SQL box, no file download of backups and no immediate drop.

**Rollback is not in the console, because it does not exist.** Forward-only migrations have no `down`. The migration page says what to do instead: restore the backup made before the run (the run form has "Back up first", ticked), or ship a new migration.

### 7. Roles
| | viewer | operator | owner |
|---|---|---|---|
| Tenants, structure, migrations, backups, jobs (read) | yes | yes | yes |
| Back up, migrate tenants, check, maintenance, suspend, activate, cancel a job | | yes | yes |
| Create a tenant, change its name and domains | | | yes |
| Restore, deletion, purge, central migrations, convert, copy | | | yes |
| Audit log, sessions, row view | | | yes |

### 8. Response headers
On every console response, including errors:
```text
Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'
Cache-Control: no-store
Referrer-Policy: same-origin
X-Content-Type-Options: nosniff
X-Frame-Options: DENY
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Resource-Policy: same-origin
Strict-Transport-Security: max-age=31536000      (HTTPS only; no includeSubDomains, the other hosts are not ours)
```
`Referrer-Policy` must not be `no-referrer`: browsers would then send `Origin: null` with forms, and check 7 would refuse every change. No inline script or style, no external file.

### 9. What the browser may see
Allowed: tenant id, status, domains, engine, database name, table names, columns, indexes, foreign keys, sizes, estimated row counts, migration names, backup file names. Never: host user names, passwords, connection strings, environment values, server paths, column defaults (they can hold secrets). `TenantSummary` already has no credential field. Errors shown or stored go through `safe_text()`: the crate's `Redactor`, one line, 500 characters.

**Row view**, only for owners and only with `TENANCY_PRO_ADMIN_ROWS=true`: the table name must be in the list that `schema().tables()` just returned; columns come from `columns(t)`; the query builder does the quoting; at most `TENANCY_PRO_ADMIN_ROW_LIMIT` rows; text cut at 200 characters, binary shown as its size; columns whose name contains `password`, `secret`, `token` or `key` show "hidden". Each view writes an audit row first.

Every tenant value in a page is hostile input: a table name can hold markup. `html.rs` is a small builder over `laravel_core::html::escape_into` where text is always escaped and raw markup needs a `&'static str`.

### 10. Tables
Nine migrations, one table each, in `src/admin_console/migrations/`, a directory of their own because `laravel::db::migrations!` takes a whole directory. The provider's `register` adds them with `app.migrations().add(..)` whenever the provider is present, **also when the console is off**, so `migrate` can run before switching it on. Without the provider no table exists. They are central migrations (D-005) and never enter a tenant's set. Times are `big_integer` Unix seconds, as in `tenant_deletions`. All types are portable across MySQL, MariaDB, PostgreSQL and SQLite. Pages use the connection named by `laravel::config().database.default`.

| Table | Columns |
|---|---|
| `tenancy_admin_operators` | `name` (64, primary, `[a-z0-9][a-z0-9._-]*`), `role` (16), `disabled_at` null, `created_at`, `seal` (64) |
| `tenancy_admin_factors` | `operator` (64, primary), `secret` (text, encrypted), `last_step`, `created_at`. Separate, so it also serves an application's own directory |
| `tenancy_admin_sign_ins` | `selector` (24, primary), `operator` (index), `verifier_hash` (255), `attempts`, `expires_at`, `used_at` null |
| `tenancy_admin_sessions` | `id_hash` (64, primary), `operator` (index), `csrf` (48), `created_at`, `last_seen_at`, `expires_at`, `code_at`, `failed_codes` |
| `tenancy_admin_audit` | `id` (64-bit), `at` (index), `actor`, `ip` (45), `action` (40), `target` (80, index), `outcome` (`started`, `done`, `failed`, `refused`), `job_id` null, `detail` (500) |
| `tenancy_admin_jobs` | `id` (26, primary), `request_key` (48, unique), `kind` (24), `actor`, `status`, `options` (text, no secrets), `stop_on_failure`, `cancel_at` null, `heartbeat_at`, `created_at`, `finished_at` null |
| `tenancy_admin_job_items` | (`job_id`, `position`) primary, `target` (80), `active_key` (80, null, **unique**), `status`, `message` (500), `started_at`, `finished_at` null |
| `tenancy_admin_facts` | `tenant_id` (primary), `engine`, `size_bytes` null, `tables` null, `pending` null, `problem` (500) null, `checked_at` |
| `tenancy_admin_suspensions` (migration 000010) | `tenant_id` (80, primary), `reason` (500), `show_visitors`, `actor`, `created_at` |

The migrations follow the order of this table. Expired sign-ins and sessions are deleted when a new link is made.

### 11. Jobs and audit
**Jobs.** Anything that opens a tenant database for work (back up, migrate, check) runs as a job, never inside the request. The `POST` writes the job, its items and the `started` audit row in one transaction, starts `laravel::task::background(run(job_id))`, and redirects to `/jobs/{id}`. Leaving the page changes nothing. If the audit row cannot be written, nothing starts.
- **Not twice.** The form carries a random `request_key`; its unique index turns a double click into a redirect to the first job. An item is stored with `active_key = target`; the unique index allows one open item per tenant across all servers (several nulls are allowed by all four engines). A tenant another job holds is stored as `skipped`; when every target is held, nothing starts and the other job's page is shown. Clearing `active_key` and the final status are one update.
- **Command-line runs** do not know these rows. The locks that already exist stay the second barrier: `OperationLock` (`src/ops/backup/lock.rs`, `BackupError::Busy`) for backup, restore and purge, and the backend's migration lock (`src/mysql/targets.rs:26`, 30 s).
- **Crash.** The runner writes `heartbeat_at` every 2 seconds, only while the job is `running`, and looks for a cancel then. A job silent for 60 seconds is marked `interrupted` by whoever next lists jobs or meets its `active_key`, and its keys are freed. A runner that finds its job no longer `running` sets its `StopFlag`. Nothing restarts by itself: migrations continue from what is pending, and a restore must be looked at by a person.
- **Cancel** sets `cancel_at`. The runner turns it into `StopFlag::stop()`, which backup, restore and purge already honour. A migration that has started is finished; no next tenant begins.
- Tenants run one after another. `stop_on_failure` (ticked by default for all tenants) marks the rest `skipped`.
- `JobKind`: `Inspect`, `Migrate`, `Backup` and `Create` exist; `MigrateCentral`, `Restore`, `Purge` come with their slices, `Copy` and `Convert` are reserved for ADR-0012. "Migrate now" offers "Back up first", ticked: without a backup nothing is migrated.
- **Maintenance, suspend and activate are not jobs.** They run in the request: the `started` audit row is written first, then the same functions as `tenant:maintenance`, `tenant:suspend` and `tenant:activate`, then `done` or `failed`. Without the first row nothing happens.
- **Reason of a suspension.** Required, one line of at most 500 characters, stored in `tenancy_admin_suspensions`, shown on the tenant page and in the audit log. Visitors read it only when the operator ticks "Show the reason to visitors": the resolution middleware asks the registered `SuspensionNotice` for a tenant it cannot serve, by host, and answers 403 with the text. Without the tick the answer stays the 404 of an unknown host.

**Place for ADR-0012.** A kind is one function `async fn(ctx: &ItemContext) -> Result<String, String>`; `ItemContext` has the target, the options, a `StopFlag` and `progress(text)`, which updates the item's `message`. ADR-0012 supplies functions of that shape in `src/ops/`, two `ROUTES` entries at level Danger, and one section on the tenant page.

**Audit.** `audit.rs` exposes `append` and `page`, no change and no delete. Recorded: link made, sign-in, failed sign-in on a live link, sign-out, session ended, 403 refusals, every change (`started`, then `done` or `failed`), every row view, operator and factor changes by command (actor `cli`). Requests refused before a session are only counted in the log, so a stranger cannot fill the table. Each row is also sent to `tracing` with target `tenancy_pro::admin_audit`, so it can be copied off the server. Whoever administers the central database can still change rows; the guide shows a grant without `UPDATE` and `DELETE`, and recommends the log copy.

### 12. Settings
| Setting | Default | Meaning |
|---|---|---|
| `TENANCY_PRO_ADMIN` | `false` | Turns the console on |
| `TENANCY_PRO_ADMIN_HOST` | the only central domain | The one central domain the console answers on |
| `TENANCY_PRO_ADMIN_TOKEN` | none, required | 64 lowercase hex digits from `tenancy:admin-token` |
| `TENANCY_PRO_ADMIN_ALLOW_IPS` | none, required outside local and testing | Addresses and networks, comma separated |
| `TENANCY_PRO_ADMIN_PROXIES` | none | Proxies that may report a client |
| `TENANCY_PRO_ADMIN_SECOND_FACTOR` | `true` | `false` only with a loopback host |
| `TENANCY_PRO_ADMIN_DANGEROUS` | `false` | Allows level Danger |
| `TENANCY_PRO_ROOT_KEY` | none: `APP_KEY` | Encrypts stored database root logins (`base64:` and 32 random bytes) |
| `TENANCY_PRO_ADMIN_ROWS` | `false` | Allows the row view |
| `TENANCY_PRO_ADMIN_ROW_LIMIT` | `50` (max 200) | Rows per view |
| `TENANCY_PRO_ADMIN_IDLE` | `900` s (max 3600) | Idle limit |
| `TENANCY_PRO_ADMIN_LIFETIME` | `28800` s (max 86400) | Absolute limit |

Fixed: link 10 minutes, fresh code 5 minutes, 5 tries, prefix. Add a setting when somebody needs one.

### 13. Commands
| Command | Does |
|---|---|
| `tenancy:admin-operator NAME --role=viewer\|operator\|owner`, `--disable`, `--enable`, `--list`, `--reseal` | Creates or changes an operator. `--disable` also ends the sessions; `--reseal` seals the rows again after a look (section 5). Needs the token |
| `tenancy:admin-totp NAME` (`--remove`) | Enrols, replaces or removes the code. Ends the sessions |
| `tenancy:admin-link NAME` | Prints a sign-in link |
| `tenancy:admin-sessions` (`--end=NAME`, `--end-all`) | Lists or ends sessions; ending also deletes the unused links |
| `tenancy:admin-token` | Prints a new random server token. Writes nothing |

They are registered with the provider, also when the console is off. Setup, in this order: `migrate`; `admin-token` while the console is off; put the value in `TENANCY_PRO_ADMIN_TOKEN`; `admin-operator`; `admin-totp`; the other settings with `TENANCY_PRO_ADMIN=true`; restart; `admin-link`.

The token is read at boot. After changing it, restart **every** process that loads the application (web servers, workers, schedulers): until then the old value keeps working in the ones still running. Then run `admin-operator --reseal`.

### 14. Routes
All paths are below the console's prefix (`routes::PREFIX`). "Link" means a live sign-in link instead of a session.

| Method and path | Role | Level |
|---|---|---|
| GET `/sign-in/{selector}`, `/sign-in/{selector}/app.css`, `/sign-in/{selector}/app.js` | link | |
| POST `/sign-in/{selector}` | link | `Origin` check |
| POST `/sign-out` | viewer | Change |
| GET `/` (to `/tenants`), `/assets/app.css`, `/assets/app.js` | viewer | Read |
| GET `/tenants`, `/tenants/{id}`, `/tenants/{id}/tables/{table}` | viewer | Read |
| GET `/tenants/{id}/tables/{table}/rows` | owner | Read, own switch |
| GET `/tenants/new` (before `/tenants/{id}`), `/tenants/new/{job}` | owner | Read |
| POST `/tenants/new` | owner | Change, and a fresh code |
| POST `/tenants/{id}/name`, `/tenants/{id}/domains`, `/tenants/{id}/domains/primary` | owner | Change |
| POST `/tenants/{id}/domains/remove` | owner | Change; the typed id for the last domain |
| POST `/tenants/{id}/abandon` (SQLite, unfinished) | owner | Change, the typed id and a fresh code |
| POST `/inspect` (one tenant or all) | operator | Change |
| POST `/tenants/{id}/backup` | operator | Change |
| POST `/tenants/{id}/maintenance` (on with a message, off) | operator | Change |
| POST `/tenants/{id}/status` (active, suspended with a reason) | operator | Change |
| POST `/tenants/{id}/migrate` | operator | Change |
| POST `/tenants/{id}/restore` | owner | Danger |
| POST `/tenants/{id}/deletion` | owner | Danger |
| POST `/tenants/{id}/deletion/cancel` | owner | Confirm |
| POST `/tenants/{id}/copy`, `/tenants/{id}/convert` (reserved, ADR-0012) | owner | Danger |
| GET `/migrations` | viewer | Read |
| POST `/migrations/tenant` | operator | Change |
| POST `/migrations/tenants` | operator | Confirm (`all`) |
| POST `/migrations/central` | owner | Danger (`central`) |
| GET `/backups`, `/deletions` | viewer | Read |
| POST `/deletions/purge` | owner | Danger (`purge`) |
| GET `/jobs`, `/jobs/{job}`, `/jobs/{job}/state` (JSON) | viewer | Read |
| POST `/jobs/{job}/cancel` | operator | Change |
| GET `/audit`, `/sessions` | owner | Read |
| POST `/sessions/end` | owner | Danger |

Every POST that starts work carries a hidden `request` key. Polling `/jobs/{job}/state`, and the reload of a job page with `?poll=1`, do not extend the session.

### 15. Screens
**Frame.** One column, 72 rem at most, 1.5 rem side padding. Header row: "Tenancy admin" and the host; then the links Tenants, Migrations, Backups, Jobs, and for owners Audit and Sessions; at the right the operator's name, role and "Sign out". The current link has `aria-current="page"` and an accent underline. A "Skip to content" link comes first. Below the header, at most one message line (`role="status"`, or `role="alert"` for a failure). On narrow screens the links wrap and tables scroll sideways in their own box.

**Look.** System font, 16 px, line height 1.5, tabular figures in number columns. Surfaces are flat: 1 px lines, no shadow, no gradient, radius 6 px. One accent for links, focus and the main button. Dangerous buttons are outlined, with the full verb ("Restore acme"), never an icon alone. Status is a word with a small dot, never colour alone. Colours come from the brand kit, and `prefers-color-scheme` selects the set:

| | light | dark |
|---|---|---|
| background, text, second text | `#FFFFFF`, `#2B1A14`, `#6B5248` | `#1A100C`, `#F5EDE8`, `#C9B6AB` |
| accent (contrast 5.2:1, 6.7:1 per the brand kit) | `#C2410C` | `#F97342` |

Focus is a 2 px accent outline with 2 px offset. Tables use `<caption>`, `<th scope>`. `prefers-reduced-motion` is respected; there is no animation to speak of. Pages work without JavaScript; `app.js` (under 150 lines) only fills the sign-in key, polls a job every 2 seconds, and disables a submitted button. Without it, a running job's page reloads every 5 seconds with a `<noscript>` refresh. Neither keeps the session alive.

- **Tenants.** A search field (id or domain) and a table, 50 a page: Tenant (link, first domain below it), Status, Engine, Size, Last backup, Pending migrations. Numbers come from `tenancy_admin_facts` with "Checked 5 min ago" and the button "Check all". The page never opens a tenant database, so one dead server cannot block it. Owners have the button "New tenant". Empty: "No tenants yet. An owner creates one here, or with `tenant:create` on the server."
- **New tenant.** Id, name, first domain; the server only when one is registered; the code only when the last one is older than 5 minutes. Errors stand beside their field and what was typed stays. Then a page with the current step, which opens the tenant when it is ready.
- **One tenant.** Title is the id with its status; one line with domains, engine, database, size. Sections in this order: Actions for operators and owners (Back up now, Migrate now with "Back up first" ticked, Check now; Maintenance with its message; Suspend with its reason, or Activate, as the state allows; only Suspend has the outlined accent button; Restore, Schedule deletion, Copy and Convert are added below by their slices), Name and domains for owners (Save name, Add domain, and for each domain Make primary and Remove), Tables (name, about how many rows, size, columns, indexes), Migrations (run, pending, orphaned), Backups, Recent activity (10 audit rows for owners, jobs for others). Structure is read live with a 5 second limit; when that fails, the section says "The database did not answer" and the rest stays usable.
- **One table.** Columns (name, type, null, auto increment), indexes, foreign keys. "Has a default" instead of the value. Link to the rows when allowed.
- **Migrations.** Two separate parts with their own headings (D-005 to D-007). **Central**: the package's central set with pending and run, and the note that the application's own central migrations run with `migrate`, because `Target::Central` covers only the package's. **Tenants**: a table of tenants with pending names and a Run button each; above it "Run for all tenants with pending migrations", with "Stop at the first failure" and "Back up first", both ticked.
- **Backups.** By tenant: file, time, size, manifest present, Restore. A line says that the files are on this server only.
- **Deletions.** "Schedule deletion" (`schedule_deletion`, 30 days by default) accepts only a tenant that is not active, so the button says "Suspend first" until then. The page lists tenant, scheduled for, Cancel. "Purge what is due" shows the dry run first (`purge_due(.., execute = false)`).
- **Jobs.** Kind, who, when, status, "12 of 40". One job: a text progress line in an `aria-live="polite"` region, a `<progress>`, and a table of items with status and message; Cancel while it runs.
- **Audit.** When, who, address, action, target, outcome, detail; filters by tenant and operator; newest first, 100 a page by id.
- **Sessions.** Operator, since, last seen, End.
- **Sign-in.** The key, code and token fields and one button. Nothing about the product, the version or the operator's name.

After a change of status or maintenance the message says that other servers follow when their cache expires (`TENANCY_PRO_CACHE_TTL`, 300 s; maintenance 30 s). The console clears its own process's cache through the registered `TenantRegistry`, when there is one.

### 16. Owner rules of 2026-12-25: central domain and server token
The owner: "The admin console will be turned on or off from env as well and also it will work on the main central domain accessible only.. And when building it will have a secret token or some high security so no one can access other then us." To be built in slice 3.

**Switch.** `TENANCY_PRO_ADMIN`, default off. Unset or `false`, and also the compiled feature with no settings at all: every console path answers exactly like an unknown page.

**Central domain only.** `TenancyAdminProvider::with_central_domains(CentralDomains)`. The rules of section 3 apply at boot. At request time any other host (a tenant's domain, a subdomain), a path below a tenant prefix, or a request that already carries a `TenantContext` gets the unknown page, and check 8 stays. The console runs before the tenancy middleware, reads no tenant header or query, and names the central connection itself.

**What a shared origin costs.** This replaces the earlier advice of a separate admin host. A script injected into the central application (or a service worker it can be made to register) runs in the console's origin. The console's CSP protects only the console's own pages, not the application's. While an operator is signed in in that browser, such a script can read console pages, take the CSRF token from them and send changes with a correct `Origin`: the CSRF checks do not stop it. A fake sign-in form on the application could ask for the token and a code. What limits it: the cookie is `HttpOnly`, so it cannot be carried away; level Danger asks for a fresh code; sessions are short; sign-out ends them. Advice for operators: keep the central application free of user-supplied markup, give it a CSP of its own, use a separate browser profile for the console, sign out after use and do not save the token in the browser's password manager.

**Cookie.** It stays `__Host-tenancy_admin` with `Path=/`. The `__Host-` prefix requires that path. Narrowing the path to `/tenancy-pro` needs `__Secure-`, which lets a sibling subdomain (where tenants live) plant the cookie; keeping the planting protection was judged more important than keeping the cookie out of the central application's request headers. That application runs in the same process and must not log cookies.

**Server token.** `TENANCY_PRO_ADMIN_TOKEN`, required whenever the console is on, also on loopback. Accepted form: exactly 64 lowercase hexadecimal digits (32 bytes), at least 10 different digits and no repeated block. `tenancy:admin-token` prints one; nothing writes it to a file. Run it while the console is off, because a console that is on without a token does not boot. It is held as a `Secret`, never printed, logged, audited or put in a page or URL, and sent only in the sign-in `POST` body. Links and sessions are stored as keyed hashes under it: a changed token (read at boot, so after a restart) ends every session and open link, and write access to the central database is not enough to make either. Operator rows are sealed with it too (section 5). It does not protect against deleting rows, or against putting an earlier state of a row back.

## Threat model
| Attacker | Path | Defence | Test |
|---|---|---|---|
| Stranger | scans paths, methods, `OPTIONS` | step aside, off by default | `walk_every_route_without_a_session` |
| Stranger | forges `X-Forwarded-For`, scheme or host at an application that trusts `*` | direct peer must be a listed proxy | `forwarded_headers_from_an_unlisted_peer` |
| Holder of a link and a code, without the token | signs in | token in the form, same answer and same count as a wrong code | `a_right_link_and_code_with_a_wrong_token_is_refused` |
| Writer of the central database | inserts a session or link | keyed hashes under the token | `rows_written_by_hand_are_refused` |
| Writer of the central database | raises a role or enables a disabled operator | sealed operator rows | `a_row_changed_by_hand_is_no_operator_until_it_is_sealed_again` |
| Client at an allowed address without TLS | claims `https://` in the request line | only a listed proxy's header counts | `a_scheme_written_in_the_request_line_is_not_https` |
| Stranger with a link's address | floods the audit table with refused posts | five rows per operator and ten minutes | none |
| Leaked token or departed operator | keeps access | change the token and restart | `a_new_token_ends_sessions_and_open_links` |
| Script injected into the central application | acts in a signed-in operator's browser | **partly defended only**: `HttpOnly`, fresh code for Danger (section 16) | none |
| Stranger | tries links or codes | 285-bit verifier, 5 tries, 10 minutes; without a live link nothing answers | `fifth_wrong_try_burns_the_link` |
| Reader of logs or backups of the central database | reuses a link, session or code secret | verifier only in the fragment, hashes only, encrypted secret | `stored_rows_hold_no_usable_secret` |
| Two people with one link, or a replayed code | race | conditional update in a transaction; claimed time step | `one_link_signs_in_once`, `a_code_works_once` |
| Hostile tenant on a sibling subdomain | same-site form or `fetch`, also with a wide CORS setting | fetch metadata, exact `Origin`, CSRF token | `every_change_without_csrf`, `same_site_is_refused` |
| Hostile tenant | plants a cookie for the parent domain | `__Host-` prefix, id made at sign-in | `cookie_header_is_exact` |
| Hostile tenant | markup in table names, errors, domains | escaping builder, CSP | `hostile_names_are_escaped` |
| Hostile tenant | takes the console host as its domain | checked with each session, and at link creation | `a_tenant_domain_closes_the_console` |
| Hostile page | frames the console | `frame-ancestors 'none'`, `DENY` | `headers_on_every_response` |
| Thief of an open session | dangerous action | code within 5 minutes, typed target, 5 tries, short limits | `danger_needs_a_fresh_code` |
| Operator beyond the role | posts directly | role from the table, per request, on the server | `every_route_enforces_its_role` |
| Disabled operator | keeps the tab open | role read per request, sessions ended | `disable_ends_access_at_once` |
| Two operators, or a double click | same tenant twice | `active_key`, `request_key`, existing locks | `a_double_submit_is_one_job` |
| Thief of an open session, or a slip | suspends a tenant or starts maintenance in one click | **accepted by the owner**: role, CSRF, `Origin`, audit row first, and both are undone in one click | `a_viewer_and_a_missing_or_made_up_key_change_nothing` |
| Operator | hostile or private text as a reason or message | one line, 500 characters, escaped; visitors read a reason only when ticked, as plain text with `nosniff` | `suspending_needs_a_reason_and_visitors_see_it_only_when_ticked` |
| Operator beyond the role, or a foreign page | creates a tenant or changes its domains | owner only, CSRF, `Origin`, audit row first | `only_an_owner_creates_or_edits`, `without_the_token_or_from_elsewhere_nothing_is_created` |
| Thief of an open session | creates tenants to use up databases | a code within 5 minutes; a try is counted before the code is looked at, so five wrong codes end the session also when they are sent at once | `a_create_needs_a_fresh_code_and_keeps_what_was_typed`, `codes_sent_at_once_get_five_tries_and_end_the_session` |
| Two runs of one create, one failing late | the undo drops the database of the finished tenant | the row is locked and `provisioning` is checked through the drop | `the_database_of_a_finished_tenant_is_never_dropped`, `a_finished_tenant_keeps_its_database_whoever_comes_first` |
| New tenant with the id of an earlier one | reads the earlier tenant's file | a create takes over only a file it made itself; an old record goes when the row is stored | `a_new_tenant_never_takes_over_the_file_of_an_earlier_one` |
| Owner's slip | takes the console's host, a central domain or another tenant's domain for a tenant | refused before anything is written, and by the unique key | `a_domain_of_the_console_or_of_another_tenant_is_refused` |
| Owner's slip, double click or reload | two tenants, or a half-made one nobody finds | `request_key`, `active_key`, the ADR-0008 undo, a `provisioning` row that the page explains | `a_double_submit_and_a_reload_create_one_tenant`, `a_create_that_stopped_half_way_goes_on_with_the_same_form` |
| Driver or application error during a create | holds a password or a connection string | the console builds its own sentence and drops the text | `a_failure_with_a_password_in_it_shows_it_nowhere` |
| Left-open job page | keeps a session alive for ever | polling does not touch the session | `watching_a_job_does_not_keep_the_session` |
| Failing audit table | unseen action | no audit row, no action | `without_an_audit_row_nothing_happens` |
| Error text | leaks a password | `safe_text()` everywhere | `errors_never_show_the_password` |

Not defended: somebody with a shell on the server or write access to the central database. They already hold everything the console protects.

## Files
```text
src/admin_console/
  mod.rs          public names
  provider.rs     TenancyAdminProvider: settings, migrations, commands, AdminFront, boot
  settings.rs     Section with the TENANCY_PRO_ADMIN_* values
  gate.rs         pure decide()
  net.rs          pure allow list and proxy rule (ipnet)
  role.rs         AdminRole
  secrets.rs      token hashing and comparison
  text.rs         redacted, bounded text
  front.rs        the global middleware, checks 1 to 9
  routes.rs       ROUTES, pattern match, AdminRole, CheckLevel
  respond.rs      headers, cookie, redirect, 403
  html.rs         escaping builder
  layout.rs       frame, messages, tables
  directory.rs    AdminDirectory and the default
  store/          operators.rs, factors.rs, sign_ins.rs, sessions.rs, audit.rs, jobs.rs, facts.rs
  auth/           link.rs, redeem.rs, totp.rs, step_up.rs, csrf.rs
  jobs/           mod.rs (start), runner.rs, heartbeat.rs, inspect.rs, migrate.rs, backup.rs, restore.rs, purge.rs
  pages/          sign_in.rs, tenants.rs, tenant.rs, table.rs, rows.rs, migrations.rs, backups.rs, deletions.rs, jobs.rs, audit.rs, sessions.rs, confirm.rs
  commands/       operator.rs, totp.rs, link.rs, sessions.rs
  migrations/     2026_12_25_000001 .. 000008
  tests/          walk.rs, csrf.rs, sign_in.rs, roles.rs, network.rs, jobs.rs
resources/admin-console/   app.css, app.js   (include_str!, answered by the table)
src/inspect.rs    engine-neutral structure and size of one database (used by facts and pages)
```
Every file stays under about 300 lines; no `unsafe`. Changes outside the module, all `pub(crate)`:
- `src/ops.rs`: `migrate_target(backend, &Target, dry_run)`, taken out of `migrate_tenant`, which finds a tenant only by host. `pending_of` becomes visible in the crate.
- `src/backups.rs`: `list(tenant)` (file name, time, size, manifest; must not create the folder, and must accept only `<id>-<digits>.<extension>`, so `acme` does not list `acme-2`), and `purge_due(execute, stop)`, taken out of `tenant:purge-due`. `backup` and `restore` are already there.

`src/inspect.rs` opens an unregistered connection with `db::manager().connect(config)` and closes it, as `src/mysql/migrate.rs` does; never the pool's `tenant:<id>`. The configuration comes from `TenantLoader` and `TenantEngine::connection_config`. **Gap:** `TenantEngine` has no PostgreSQL. Until it has, PostgreSQL applications register an `InspectConnection` port (tenant to `ConnectionConfig`); without one the page says "Structure is not available for this engine". Sizes: `information_schema.tables` (MySQL, MariaDB), `pg_database_size` and `pg_total_relation_size`, `page_count * page_size` (SQLite). Row counts are the engines' estimates, shown with "about"; SQLite counts exactly.

`Cargo.toml`: `admin-console = ["laravel", "dep:sha2", "dep:serde", "dep:serde_json", "dep:ipnet", "dep:totp-rs"]`. New direct dependencies: `ipnet` (already in `Cargo.lock`) and `totp-rs = { version = "6", default-features = false, features = ["std", "otpauth"] }`, the only new crate to trust.

## Tests
All run without a server, on SQLite, with `for_testing`, `with_env` and `with_ip`. Settings on, tables migrated.
1. **`walk_every_route_without_a_session`.** For every `ROUTES` entry and for `GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE`, `OPTIONS`: status, body and headers equal those of `/no-such-page` with the same method (the request id aside). Repeated with a custom application fallback, with the console off, on a wrong host, from a wrong address and with an expired session.
2. **`every_change_without_csrf`.** For every entry that is not `GET`, with a valid owner session: no token, another session's token, no `Origin`, `Origin: null`, a sibling origin. Each gives 403 or the unknown page, and no row or job is created.
3. **`every_route_enforces_its_role`.** For every entry and each role: allowed or 403, exactly as the table says. A test also fails when an entry other than `GET` has level Read.
4. The names in the threat table. Pure unit tests for each `decide` and `net` rule.
5. Jobs: two starts for one tenant, double submit, silent runner, cancel, stop at the first failure.
6. A live test (ignored by default, throw-away servers) of migrate, backup and restore through the pages on MySQL, MariaDB, PostgreSQL and SQLite.
7. By hand once per release: keyboard only, a screen reader, 200 % zoom, both colour sets, JavaScript off.

## Implementation plan
Each slice compiles, is tested and leaves the console safe, because nothing answers before slice 3.

| Slice | Contains | Needs |
|---|---|---|
| 1. Gate and tables | feature, settings, `gate.rs`, `net.rs`, provider, migrations, `store/` for operators, factors, sign-ins, sessions, audit | |
| 2. Shared operations | `ops::migrate_target`, `backups::list`, `backups::purge_due`, `src/inspect.rs` | |
| 3. Front and sign-in | `front.rs`, `routes.rs`, `respond.rs`, `html.rs`, `layout.rs`, `auth/`, commands, sign-in page, sign-out, an empty Tenants page, tests 1 to 3 | 1 |
| 4. Read pages | tenants, tenant, table, migrations, backups, deletions, audit, sessions, `app.css` | 2, 3 |
| 5. Jobs | store, runner, heartbeat, `Inspect`, `Migrate`, `Backup`, job pages, `app.js`, maintenance and status | 2, 3 |
| 6. Dangerous actions | `step_up.rs`, confirm page, restore, deletion, purge, central migrations, end sessions | 5 |
| 7. Row view | `rows.rs` and its switch | 4, 6 |
| 8. Guide and review | `docs/` pages, security review by somebody who did not write it, live test, accessibility pass | 6 |

Slices 1 and 2 can run at the same time, then 4 and 5. ADR-0012 can add its kinds after slice 6.

### Slice 1 as built (ADMIN-CONSOLE-002)
Where this differs from, or adds to, the text above:
- An empty allow list in `local` or `testing` admits loopback only.
- Boot also refuses a prefix shorter than `/8` in `TENANCY_PRO_ADMIN_PROXIES`, and `TENANCY_PRO_ADMIN_ROW_LIMIT` of 0 or above 200.
- A sign-in try is claimed (`attempts` counted) before the verifier is checked, so requests sent at once cannot get more than 5 guesses. A success uses one try too.
- `AdminRole` is in `role.rs`; `routes.rs` belongs to slice 3.
- `totp-rs`, `serde`, `serde_json`, `AdminDirectory` and `with_directory` come with slice 3, their first user. The feature now adds only `sha2` and `ipnet`.
- The tables use `utf8mb4_bin`, so letter case counts on MySQL and MariaDB. They still ignore trailing spaces in a comparison, so the operator, factor, link and session stores check the operator name themselves: `alice ` reaches nothing of `alice`.
- With `TENANCY_PRO_ADMIN_SECOND_FACTOR=false` the host must be loopback, every allow entry inside `127.0.0.0/8` or `::1/128`, and the proxy list empty, because the client chooses `Host`.
- Saving or removing a factor ends the operator's links and sessions; a changed role ends the sessions. Links are deleted before sessions.
- `safe_text` also replaces the user info of every `scheme://user:password@` word.
- The provider keeps the checked `Mount` from boot, for the middleware.
- Beyond URLs, `safe_text` removes only the secrets the `Redactor` is given. Slice 5 must deal with other connection string forms in error text.
- Disabling an operator also deletes their sign-in links. Changing a role does not enable a disabled operator.
- The audit log line is sent when the row is inserted, so a transaction that rolls back afterwards leaves a line without a row.

## Rules for the next slices
From the security review of slice 1. Each needs a test in the slice that writes the code.

**Request**
- The peer is the `ConnectInfo<SocketAddr>` extension, never `Request::ip()`. Pass it and **every** header of the request to `NetworkRules::admits`, which looks for forwarded headers under all their names, `X-Real-IP` included, and returns the client. Use that address in the audit log.
- Behind a proxy, require exactly one `X-Forwarded-Host` and one `X-Forwarded-Proto` value, when present: one header line with no comma. The framework takes the first of several.
- Read the server time once per request and pass it to every store call.
- Read the operator's role on every request, job polling included. Polling does not call `sessions::touch`.

**Sign-in**, in this order:
1. `sign_ins::find_live`.
2. `sign_ins::claim_try`, committed on its own, so a rollback cannot give the try back. Stop when it says false.
3. Check the verifier, then the code.
4. In one transaction: `mark_used`, the operator's role, `factors::claim_step`, the audit row, `sessions::create`. Roll back unless both claims are true and the operator still has a role.

The fifth try is a real try: a right answer signs in, a wrong one leaves the link dead.

**Step-up** (a fresh code): in one transaction `factors::claim_step`, `sessions::renew` with a new id **and a new CSRF token**, and the audit row. Roll back when `claim_step` or `renew` is false. A wrong code is counted with `sessions::failed_code` outside that transaction.

**Servers**
- Server clocks are synchronised: links, sessions and one-time codes all compare times written by one server with the clock of another.
- "No row changed" on a session that was loaded means the session is gone: answer as to a request without one, never carry on.

**Audit**
- Rows with outcome `refused` or `failed` are written outside the transaction that was rolled back, or they vanish with it.
- No `Entry` field ever holds a selector, verifier, code or session id. That includes a request path: record `/sign-in`, not the link's path.

## Alternatives rejected
- **Extend the test console.** Opposite trust model; it exists to do unsafe things locally. (The reverse, the test page behind this console's gate, was chosen on 2026-12-25: ADR-0011, "Part of the Admin Console".)
- **Routes behind a guard middleware.** Leaks through 405, `OPTIONS` and custom fallbacks.
- **The application's session and CSRF.** One store for all, reachable by application bugs, and the wrong cookie domain.
- **The queue for jobs.** Needs a running worker and a queue configuration; the console must work without them. Revisit if jobs must survive a restart.
- **A template engine or a JavaScript framework.** Twelve plain pages do not need one, and MiniJinja would be forced on every application.
- **A separate admin server on its own port.** The framework runs one server per process, and a second one needs its own TLS and deployment.
- **Binding the session to the IP address.** Breaks on network changes and adds little to an allow list that is checked every time.

## Consequences
- Applications without the feature see no change. With the provider and the console off, there are eight more central migrations and four commands.
- One more path comparison per request when on.
- A console that is asked for but unsafe stops the application from starting. This is intended, as in ADR-0011.
- Public names with semver duties: `TenancyAdminProvider`, `AdminDirectory`, `AdminRole`, `sign_in_link`, the settings and the commands.
- ADR-0011 says lifecycle commands stay on the command line. That remains true for the test console; this ADR allows them here, behind level Danger.

## Owner questions
- **Q1 (production exposure).** May a production server have the console on, and from where? Recommended: a VPN or office network in the allow list, or an SSH tunnel; not `0.0.0.0/0`. The package stays off until somebody decides.
- **Q2 (production exposure).** Dangerous actions and the row view are off until switched on. Recommended: keep these defaults.
- **Q3 (legal).** The audit log stores operator names and IP addresses, which can be personal data, and row views show tenants' data to operators. How long are audit rows kept? Recommended: the package never deletes them, and the guide tells operators to set a period under their own rules.
