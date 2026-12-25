// The tests: one column of the board each, in the order they are run, and the code that runs one
// column on every tenant. `n` is runs per tenant (at most 2000), `c` how many at the same time (at
// most 64). A column with `once` always
// runs once. The server does the work in a background job; the page asks for the result.
'use strict';

TP.groups = [
    ['Isolation', [
        { key: 'isolation', label: 'Isolation', n: 5, c: 2, about: "Writes a marker row into the tenant's database and reads it back. No other tenant's rows and no central tables may be visible, and a fake `?tenant=` or `X-Tenant` must be ignored. MySQL and PostgreSQL must also refuse the other tenant's database." },
        { key: 'identity', label: 'Identity', n: 50, c: 8, about: 'Each host must open its own tenant, its own connection and its own database, even when the request names another tenant.' },
        { key: 'resolver', label: 'Resolvers', n: 20, c: 4, about: 'Finds the tenant by domain, path, header, query and origin. Only a trusted proxy may name a tenant; an untrusted one, a doubled header and a bare IP address are refused.' },
        { key: 'signed', label: 'Signed links', n: 20, c: 4, about: "A link signed for this tenant opens on its own host only. On another tenant's host, or with the tenant changed, it is refused." },
        { key: 'impersonation', label: 'Impersonation', n: 2, c: 1, about: 'The central side issues a one-time token. It works once on the right host, leaves an audit line without the token, and is refused when replayed or used elsewhere.' },
    ]],
    ['Database', [
        { key: 'stress', label: 'Database load', n: 500, c: 16, about: "Many reads and writes at once on the tenant's connection. Every read must return this tenant's own id." },
        { key: 'pool', label: 'Pool limits', n: 20, c: 4, about: 'With room for two pools, a third busy pool is refused, an idle one is closed to make room, and a busy one is kept.' },
        { key: 'registry', label: 'Tenant lookup', n: 500, c: 16, about: 'Looks the tenant up with the registry cache and without it, and counts the central queries each way needs.' },
        { key: 'seed', label: 'Seeding', n: 20, c: 4, about: "Module seeders run once on the tenant's connection and are skipped afterwards. Every seeded row must belong to this tenant." },
    ]],
    ['Services', [
        { key: 'cache:memory', feature: 'cache', store: 'memory', label: 'Cache, memory', n: 50, c: 8, about: 'Every tenant writes the same cache key and must read back only its own value.' },
        { key: 'cache:redis', feature: 'cache', store: 'redis', label: 'Cache, Redis', n: 50, c: 8, about: 'The same cache test on Redis. The server needs `REDIS_URL` for this one.' },
        { key: 'storage', label: 'Storage', n: 20, c: 4, about: "Files stay in the tenant's own folder. A path that climbs into another tenant's folder, or an absolute path, is refused." },
        { key: 'session', label: 'Sessions', n: 10, c: 2, about: "The session is stored in the tenant's database. Its cookie shows nothing on another tenant's host." },
        { key: 'mail', label: 'Mail', n: 50, c: 8, about: "Mail goes out with the tenant's own sender. Another tenant's sender and a bad address are refused, and a tenant without mail settings must be refused. Nothing is really sent." },
        { key: 'queue', label: 'Queue', n: 50, c: 8, about: 'A job runs in the tenant it was queued for. A missing, broken or unknown tenant stamp is refused.' },
        { key: 'settings', label: 'Settings', n: 50, c: 8, about: "Each tenant reads its own settings. Invalid names are refused and nobody sees another tenant's values." },
    ]],
    ['Pages', [
        { key: 'homepage', label: 'Homepage', n: 50, c: 8, about: 'Tenants whose number is odd have a homepage and must show their own title. The others must answer exactly like an unknown host.' },
        { key: 'ssr', label: 'HTML page', n: 50, c: 8, about: "The tenant renders a page with 100 rows from its own database. No other tenant's row may appear." },
        { key: 'csr', label: 'JSON page', n: 50, c: 8, about: 'The same 100 rows as JSON, for the browser to render.' },
    ]],
    ['Operations', [
        { key: 'maintenance', label: 'Maintenance', n: 1, c: 1, once: true, about: 'Puts this one tenant in maintenance: its pages must answer 503 with the message while another tenant still answers 200. Switched off again, the tenant answers 200.' },
        { key: 'backup', label: 'Backup and restore', n: 1, c: 1, once: true, about: 'Writes a row, makes a backup, changes the row and restores. The old value must be back, and another tenant must be unchanged. Runs only on tenants the demo made.' },
    ]],
];
TP.columns = TP.groups.flatMap(([, columns]) => columns);
TP.column = (key) => TP.columns.find((c) => c.key === key);
/** Full rows of the runs made in this tab: key, then tenant. */
TP.results = {};
/** Squares running right now, as "tenant|key". */
TP.running = new Set();

TP.runCell = async (column, tenant, n, c, signal) => {
    const cell = `${tenant}|${column.key}`;
    TP.running.add(cell);
    TP.paintCell(tenant, column.key);
    const params = { feature: column.feature ?? column.key, tenant, n, c, ...(column.store ? { store: column.store } : {}) };
    let row = null;
    try {
        row = await TP.job('run', params, { signal });
    } catch (error) {
        // A stopped run is not a failure, and neither is a sign-in that ended: the square goes back to
        // what the server last recorded.
        if (!['AbortError', 'SignedOut'].includes(error.name)) row = { tenant, n, c, status: 'fail', unreachable: true, failures: [String(error.message ?? error)] };
    }
    TP.running.delete(cell);
    if (row) (TP.results[column.key] ??= {})[tenant] = row;
    TP.done++;
    TP.paintCell(tenant, column.key);
    TP.renderVerdict();
    TP.refreshInspector(tenant, column.key);
    return row;
};

/** Runs one column on the given tenants, as many at once as the server takes; the rows that finished. */
TP.runColumn = async (column, n, c, signal, tenants = TP.tenants) => {
    const rows = [];
    let next = 0;
    const lane = async () => {
        while (next < tenants.length && !signal?.aborted) {
            const at = next++;
            rows[at] = await TP.runCell(column, tenants[at].id, n, c, signal);
        }
    };
    const lanes = Math.min(tenants.length, TP.env?.max_jobs || 4);
    await Promise.all(Array.from({ length: lanes }, lane));
    TP.renderMatrix?.();
    return rows.filter(Boolean);
};
