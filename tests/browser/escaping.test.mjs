// What the server sends ends up as text in the page, never as markup. The page's own scripts run
// here on a stub of the browser: every text of the server is a hostile one, and each piece of HTML
// the scripts write is looked at. Needs nothing but Node: `node --test tests/browser/escaping.test.mjs`.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import vm from 'node:vm';

const BAD = `X"'><img src=x onerror=alert(1)>`;
const root = new URL('../../', import.meta.url);
const read = (path) => readFileSync(new URL(path, root), 'utf8');
// The scripts of each page, in the order the page loads them.
const scripts = (list) => {
    const text = read('src/central_console/call.rs').match(new RegExp(`${list}: &\\[&str\\] = &\\[([^\\]]*)\\]`))[1];
    return [...text.matchAll(/"([^"]+)"/g)].map(([, name]) => name);
};

/** The answers of the server. `n` gives its numbers: right ones, or hostile texts in their place. */
function server(n) {
    const latency = { min: n(1), p50: n(2), p95: n(3), p99: n(4), max: n(5) };
    const histogram = [{ count: n(3), from_ms: n(1), to_ms: n(2) }, { count: n(1), from_ms: n(2), to_ms: n(4) }];
    const checks = [{ name: BAD, pass: false, detail: BAD }, { name: 'homepage_served', pass: true, detail: BAD }, { name: BAD, pass: null, detail: BAD }];
    const kind = { count: n(2), ops_per_sec: n(9), latency_ms: latency };
    const side = { ops_per_sec: n(5), latency_ms: latency, central_queries: n(3) };
    const base = { status: n(1) === 1 ? 'fail' : BAD, reason: BAD, failures: [BAD], note: BAD };
    const speed = { measured: true, ops_per_sec: n(3), stopped_early: true, done: n(1), requested: n(2), latency_ms: latency, errors: n(1), wrong_tenant: n(0) };
    const fact = { answer: BAD, detail: BAD };
    const facts = { opens_other_tenant: fact, own_login: fact, encrypted_connection: fact, sees_central_tables: fact };
    const rows = {
        run: { ...base, tenant: BAD, n: n(1), c: n(2), done: n(3), requested: n(4), stopped_early: true, ops_per_sec: n(5), failed_ops: n(1), errors: n(1), mismatches: n(1), first_error: BAD, checks, latency_ms: latency, histogram, reads: kind, writes: kind, render: { rows_avg: n(1), bytes_avg: n(2), server_ms: latency }, compare: { with_cache: side, without_cache: side, speedup_p50: n(4) } },
        rows: { ...base, seconds: n(3), c: n(16), connections: 1, start_rows: n(1000), rows: [{ op: 'read', engine: 'sqlite', tenants: n(2) === 2 ? 2 : [BAD, 2], count: n(1), ops_per_sec: n(1), latency_ms: latency, gave_up: n(0), errors: n(1), wrong_tenant: n(0), rows_wrong: [BAD], counter_wrong: [BAD], first_error: BAD }] },
        heavy: { ...base, latency_ms: latency, histogram, done: n(1), requested: n(2), stopped_early: true, requests_per_sec: n(1), leaks: n(0), pool_refusals: n(0), errors: n(0), tenants: [{ tenant: BAD, engine: 'sqlite', served: n(1), leaks: n(0), refused: n(0), errors: n(0) }] },
        engines: { ...base, verdict: [BAD], missing: [{ engine: 'mysql', reason: BAD }], engines: [{ engine: 'pgsql', driver: BAD, version: BAD, facts, speed: { read: speed, write: speed, mixed: { errors: n(1) } }, durability: [{ name: BAD, value: BAD }] }, { engine: 'sqlite', version: BAD, facts, speed: { read: speed, write: speed, mixed: speed }, speed_skipped: BAD }] },
        stores: { ...base, verdict: BAD, stores: [{ kind: BAD, skipped: BAD }, { kind: BAD, passed: false, isolated: false, ops_per_sec: n(1), latency_ms: latency, errors: n(1), first_error: BAD, note: BAD }] },
        workers: { ...base, connections: [{ kind: BAD, skipped: BAD }, { kind: BAD, pass: true, ran: n(1), seconds: n(1), checks }], left_out: [{ engine: 'mysql', tenants: n(2), reason: BAD }] },
        operate: { ...base, said: BAD },
    };
    const refused = { refused: BAD, command: BAD };
    const maintenance = { since: 1, message: BAD, retry_after: n(60) };
    const status = { tenant: BAD, connection: BAD, in_flight: n(1), pool_open: true, pool_leases: n(1), pool_max_connections: n(2) };
    const summary = { status: 'fail', failures: [BAD], reason: BAD, note: BAD, n: n(1), c: n(1), done: n(1), ops_per_sec: n(1), p95: n(1), failed_ops: n(1) };
    // Two tenants to look at: one with everything there is to say, and one of which little is known.
    const [tenant, detail, all] = n(1) === 1
        ? [{ status: 'active', maintenance, last_backup: { made_at: 1 }, delete_after: 5 }, { pending_migrations: [BAD], backups: [{ file: BAD, made_at: 1, bytes: n(5) }], acts: { suspend: refused, activate: refused, 'maintenance-on': refused, 'schedule-deletion': refused } }, maintenance]
        : [{ status: BAD }, { pending_problem: BAD, backups_problem: BAD, backups: [], acts: { 'maintenance-off': refused } }, null];
    const acts = Object.fromEntries(['backup', 'migrate', 'suspend', 'activate', 'restore', 'maintenance-on', 'maintenance-off', 'schedule-deletion', 'cancel-deletion'].map((name) => [name, {}]));
    const reads = {
        tenants: { tenants: [{ id: BAD, host: BAD, engine: 'sqlite', database: BAD, status: BAD }], demo: { servers: [{ engine: 'sqlite', outcome: BAD }, { engine: 'mysql', outcome: BAD }] }, redis: { configured: false }, probe_tables: true },
        'fail-closed': { unscoped_query_refused: true, detail: BAD },
        live: { grid: { [BAD]: { identity: { summary }, signed: { summary: { ...summary, status: BAD } }, mail: { summary: { ...summary, status: 'not_tested' } } } }, tenants: [status], events: [{ at_ms: n(1), pass: false, tenant: BAD, check: BAD, ms: n(1), detail: BAD }, { at_ms: n(1), pass: null, tenant: BAD, check: BAD, ms: n(1), detail: BAD }], pool: { open_pools: n(1), max_active_pools: n(1), reserved_connections: n(1), max_total_connections: n(1) }, registry: { entries: n(1), negative_entries: n(1) } },
        flow: { now_ms: 1, last_seq: 1, dropped: n(0), totals: { [BAD]: { total: n(1), slow: n(1), error: n(1), refused: n(1) } }, in_flight: { [BAD]: n(1) }, records: [{ tenant: BAD, ms: n(5), at_ms: 1, stages: [n(1), n(1), null, null], outcome: BAD }] },
        operations: { demo: true, allowed: true, problems: [BAD], all, central: maintenance, tenants: [{ id: BAD, engine: 'sqlite', ...tenant }] },
        'operations/tenant': { id: BAD, bytes: n(5), purge_command: BAD, ...detail, acts: { ...acts, ...detail.acts } },
        identity: { tenant: BAD, host: BAD, database: BAD, database_says: BAD, database_matches_record: true, engine: BAD, connection: BAD, status: BAD },
    };
    let last = '', asked = 0;
    return (path) => {
        if (path === 'job') return ++asked % 2 ? { done: false, progress: { done: n(1), requested: n(2), now: BAD, round: n(1), rounds: n(2), mode: BAD, step: n(1), steps: n(2) } } : { done: true, row: rows[last] };
        if (path === 'render') return { bytes: n(1), body: JSON.stringify({ rows: [{ id: n(1), tenant: BAD, payload: BAD }] }) };
        if (path in rows) { last = path; return { job: 1 }; }
        return reads[path] ?? {};
    };
}

/** A page: its scripts in a stub of the browser. `written` is each piece of HTML and where it went. */
function page(files, folder, answer) {
    const written = [], known = new Map();
    const nothing = new Proxy(() => {}, { get: () => () => {}, set: () => true });
    const element = (name) => {
        const parts = new Map();
        const it = {
            dataset: {}, style: {}, options: [], value: '5', max: '2000', clientWidth: 600, clientHeight: 300, elements: { confirm: { focus() {} } },
            classList: { toggle() {}, contains: () => false, add() {}, remove() {} }, className: '', textContent: '',
            set innerHTML(html) { written.push([name, String(html)]); },
            insertAdjacentHTML(_, html) { written.push([name, String(html)]); },
            querySelector: (sel) => (sel === 'svg' || sel === '[data-off]' ? null : parts.get(sel) ?? parts.set(sel, element(`${name} ${sel}`)).get(sel)),
            querySelectorAll: () => [], contains: () => false, matches: () => false, closest: () => null,
            getContext: () => nothing, getBoundingClientRect: () => ({ left: 0 }),
        };
        for (const quiet of ['addEventListener', 'setAttribute', 'removeAttribute', 'toggleAttribute', 'remove', 'focus', 'scrollIntoView', 'replaceChildren']) it[quiet] = () => {};
        return it;
    };
    const $ = (sel) => known.get(sel) ?? known.set(sel, element(sel)).get(sel);
    const picked = { '.ramp-step:checked': [{ value: '4' }], '#rows-ops input:checked': [{ value: 'read' }] };
    // A table that takes rows, and the cells it was given.
    const made = [];
    const table = () => Object.assign(element('table'), { insertRow: () => ({ insertCell: () => { const cell = {}; made.push(cell); return cell; } }) });
    const foreign = { rows: [{ cells: [{ className: 't', textContent: BAD, onclick: BAD, innerHTML: BAD }] }] };
    const soon = (fn, ms) => { const timer = setTimeout(fn, Math.min(ms ?? 0, 2)); timer.unref(); return timer; };
    const body = element('body');
    body.dataset = { tests: '/tests', csrf: 'token' };
    const context = vm.createContext({
        document: {
            body, documentElement: element('html'), hidden: false, activeElement: element('active'), addEventListener() {}, createElement: table,
            querySelector: $, querySelectorAll: (sel) => picked[sel] ?? [], getElementById: (id) => $(`#${id}`),
        },
        location: { hash: '', search: `?tenant=${encodeURIComponent(BAD)}` },
        fetch: async (url) => {
            const reply = answer(url.replace('/tests/api/', '').replace(/\?.*/, ''));
            return { ok: true, status: 200, headers: new Headers({ 'content-type': 'application/json' }), text: async () => JSON.stringify(reply) };
        },
        DOMParser: class { parseFromString() { return { querySelector: () => foreign }; } },
        getComputedStyle: () => ({ getPropertyValue: () => BAD }),
        matchMedia: () => ({ matches: false }), localStorage: { getItem: () => null, setItem() {} },
        MutationObserver: class { observe() {} }, Element: class {}, CSS: { escape: (v) => v }, addEventListener() {},
        setTimeout: soon, clearTimeout, setInterval: (fn) => { const t = setInterval(fn, 5); t.unref(); return t; }, clearInterval,
        requestAnimationFrame: (fn) => soon(() => fn(performance.now()), 2), cancelAnimationFrame: clearTimeout,
        performance, AbortController, URLSearchParams, URL, FormData: class { *[Symbol.iterator]() {} },
    });
    context.window = context;
    for (const file of files) vm.runInContext(read(`resources/${file === 'tenant.js' ? 'tenant-console' : folder}/${file}`), context, { filename: file });
    return { context, $, written, made };
}

const until = async (what, holds) => {
    for (let i = 0; i < 1000; i++) {
        if (holds()) return;
        await new Promise((resolve) => setTimeout(resolve, 2));
    }
    assert.fail(`did not happen: ${what}`);
};

/** Every place in `expected` was written with a hostile text in it, and none of it as markup. */
function harmless(written, expected) {
    for (const [where, html] of written) assert.doesNotMatch(html, /<img|X["']/, `raw in ${where}: ${html.slice(0, 3000)}`);
    for (const place of expected) assert.ok(written.some(([where]) => where === place), `nothing was written to ${place}`);
    const shown = written.filter(([, html]) => html.includes('X&#34;&#39;&#62;&#60;img')).map(([where]) => where);
    assert.ok(shown.length > 0, 'the hostile text is shown, as text');
    return new Set(shown);
}

const RIGHT = (v) => v, HOSTILE = () => BAD;

for (const [title, number] of [['right numbers', RIGHT], ['hostile texts for numbers', HOSTILE]]) {
    test(`the test page shows the server's texts as text, with ${title}`, async () => {
        const { context, $, written, made } = page(scripts('PAGE_SCRIPTS'), 'central-console', server(number));
        const TP = context.TP, idle = () => !TP.busy;
        const view = (name) => { context.location.hash = `#${name}`; TP.showView(); };
        await until('the first live answer', () => TP.lastLive);
        view('events');
        await until('the events', () => written.some(([where]) => where === '#events tbody'));
        view('traffic');
        await until('the traffic', () => TP.flowStats.records > 0 && written.some(([where]) => where === '#inflight'));
        view('operations');
        await until('the operations', () => written.some(([where]) => where === '#operations-all'));
        await $('#operations-table').onclick({ target: { closest: () => ({ dataset: { open: BAD } }) } });
        $('#operations-one').onclick({ target: { closest: (sel) => (sel === '.act' ? { dataset: { act: 'backup' } } : null) } });
        await until('the answer of the backup', () => written.some(([where, html]) => where === '#operations-said' && html.includes('Working')));
        view('results');
        TP.select(BAD, null); TP.select(null, 'identity');
        await TP.run(TP.columns);
        for (const { key } of TP.columns) TP.select(BAD, key);
        $('#ramp-feature').value = 'stress';
        for (const button of ['#rows-run', '#heavy-run', '#ramp-run', '#render-run', '#engines-run', '#stores-run', '#workers-run']) {
            $(button).onclick();
            await until(`the end of ${button}`, idle);
        }
        const shown = harmless(written, ['#ramp-table tbody', '#render-table tbody', '#ramp-rps', '#flow-legend', '#inflight']);
        for (const place of ['#failures', '#board', '#inspector', '#events tbody', '#flow-table tbody', '#rows-tenant', '#rows-result', '#heavy-result', '#stores-tenant', '#stores-result', '#engines-result', '#workers-result', '#render-browser tbody', '#operations-table', '#operations-one', '#operations-all', '#operations-said']) {
            assert.ok(shown.has(place), `no hostile text reached ${place}`);
        }
        // Of the tenant's HTML page only the class and the text of a cell are taken.
        assert.deepEqual(made.map((cell) => Object.keys(cell)), [['className', 'textContent']]);
    });

    test(`the page of one tenant shows its texts as text, with ${title}`, async () => {
        const { context, $, written } = page(scripts('TENANT_PAGE_SCRIPTS'), 'central-console', server(number));
        await until('the tenant', () => $('#tenant').textContent === BAD);
        await $('#run-isolation').onclick();
        await $('#run-stress').onclick();
        assert.ok(context.TP);
        assert.ok(harmless(written, ['#stress-rows', '#bars', '#hist', '#hist-range']).has('#isolation-rows'));
    });
}
