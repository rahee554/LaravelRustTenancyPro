title: The test page
description: A page for your own computer that shows whether tenants are kept apart, and the switches that keep it closed.

# The test page
> A page on your own computer that sends requests to your tenants and shows whether each one got its own data.

{{state:test-page}}

This is a tool for development. It is not an admin panel, and it cannot drop a tenant. It can back up, restore, migrate, switch maintenance on or off, activate or suspend a tenant, and schedule or cancel a deletion. Restore and scheduled deletion work only on tenants the demo made. The other actions work on your own tenants only when the application adds `.with_tenant_operations()` to the console options. It cannot be opened in production. The [Admin Console](repo:docs/GUIDE.md) is the console for production. It is off by default and needs a sign-in.

## Turn it on {#on}
The test page is one of the Admin Console's pages. There is no second console and no separate switch for it. It is at `/tenancy-pro/tests`, and the tenant page is at `/tenancy-pro/tests/tenant`.

1. Build with the `central-console` feature. It includes `admin-console`.
2. Register the console. In an application without tenants of its own, add `providers.add(TenancyConsoleProvider::demo());`. In an application with its own, add `TenancyConsoleProvider::new(ConsoleOptions::new().with_probe_tables())` after `TenancyServiceProvider` and `TenancyAdminProvider`.
3. Set in `.env`: `APP_ENV=local`, `TENANCY_PRO_CONSOLE=true`, `TENANCY_PRO_STRICT_MODE=false`, `TENANCY_PRO_ADMIN=true`, and `TENANCY_PRO_ADMIN_TOKEN` (from `tenancy:admin-token`). For the demo also set `TENANCY_PRO_ADMIN_SECOND_FACTOR=false`.
4. Run `tenancy:demo-link`. It prints the `.env` lines still missing, or else a one-use sign-in link valid for 10 minutes. Open the link in a browser on the same computer.

Then open `http://127.0.0.1:PORT/tenancy-pro/tests`. The tenant page is `/tenancy-pro/tests/tenant?tenant=ID`, for example `?tenant=tenant1`.

With `TENANCY_PRO_CONSOLE` unset or `false`, the page does nothing. With `APP_ENV` other than `local` or `testing`, or strict mode on, the application refuses to start and says why.

## Who can reach it {#closed}
The page follows the Admin Console's rules. It answers only on the console host (`TENANCY_PRO_ADMIN_HOST`), needs a signed-in owner, and needs a second factor unless `TENANCY_PRO_ADMIN_SECOND_FACTOR` is turned off.

Who may connect depends on `TENANCY_PRO_ADMIN_ALLOW_IPS`:

- Empty means loopback only (the computer itself).
- Outside `APP_ENV` `local` or `testing` the list must not be empty. The application refuses to start without it.
- With the second factor off, only loopback clients may connect, and no proxy may be listed.

[ADR-0013](repo:docs/DECISIONS/ADR-0013-admin-console.md) has the design of the console.
