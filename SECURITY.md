# Security policy

## Reporting a vulnerability

Please report security issues privately. Do not open a public issue or pull request.

Send the report to the maintainer through the repository's private security advisory feature, or by the contact channel the maintainer publishes with the release. Include:

- the affected version or commit,
- the steps to reproduce,
- the impact you expect, especially any cross-tenant data exposure.

You will get an acknowledgement, and the fix will be coordinated before public disclosure.

## What is in scope

- Tenant isolation: any path that lets one tenant read or change another tenant's data, cache, sessions, files, jobs or channels.
- Fallback to the central database when tenant context is missing.
- Credential exposure through logs, `Debug`, `Display`, errors or serialized output.
- Path traversal or unsafe identifiers reaching database or storage operations.

## Design rules that protect tenants

The full threat model is in [docs/SECURITY.md](docs/SECURITY.md) and [docs/ISOLATION.md](docs/ISOLATION.md). In short:

- A request with no tenant is refused. It never uses the central database.
- `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` is refused while strict mode is on.
- Passwords are `Secret` values and are redacted everywhere.
- Tenant identifiers are restricted to `[a-z0-9_-]` and are safe as path segments.

## Known limits

Some isolation depends on framework behaviour that is still being verified. Those limits are listed in [docs/ISOLATION.md](docs/ISOLATION.md) with their status. Treat any listed gap as open until its task is marked done in the [roadmap](docs/ROADMAP.md).
