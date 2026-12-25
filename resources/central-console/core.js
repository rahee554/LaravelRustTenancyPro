// Shared helpers: the server's API, background jobs, views, the verdict sentence, and running the
// whole suite. The other files hang their parts on `TP`.
'use strict';

const TP = (window.TP = {
    tenants: [], env: null, closed: null, lastLive: null, onLive: [], onView: [], onTheme: [], ready: [],
    controller: null, busy: '', done: 0, total: 0,
});

TP.$ = (sel, root = document) => root.querySelector(sel);
TP.esc = (v) => String(v ?? '').replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
/** Escaped text from the server, with its `names` in code type. */
TP.rich = (v) => TP.esc(v).replace(/`([^`]+)`/g, '<code>$1</code>');
TP.num = (v, digits) => {
    const n = Number(v);
    if (v == null || !Number.isFinite(n)) return '-';
    const d = digits ?? (Math.abs(n) < 10 ? 2 : Math.abs(n) < 100 ? 1 : 0);
    return n.toLocaleString('en-US', { minimumFractionDigits: d, maximumFractionDigits: d });
};
TP.plural = (n, one, many = `${one}s`) => `${TP.num(n, 0)} ${n === 1 ? one : many}`;
/** A label inside a sentence; names such as HTML keep their capitals. */
TP.lower = (label) => (/^[A-Z][a-z]/.test(label) ? label[0].toLowerCase() + label.slice(1) : label);
TP.sentence = (name) => { const s = String(name).replaceAll('_', ' '); return s.charAt(0).toUpperCase() + s.slice(1); };
TP.clamp = (v, max) => Math.min(max, Math.max(1, Math.round(Number(v)) || 1));
TP.clampN = (v) => TP.clamp(v, 2000);
TP.clampC = (v) => TP.clamp(v, 64);
/** The number in an input, moved into its own limits. */
TP.field = (sel) => { const el = TP.$(sel); return (el.value = TP.clamp(el.value, Number(el.max) || 2000)); };
TP.css = (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
TP.engineName = { sqlite: 'SQLite', mysql: 'MySQL', pgsql: 'PostgreSQL' };
TP.words = { pass: 'Passed', fail: 'Failed', not_tested: 'Could not be tested', idle: 'Not run yet', running: 'Running' };
TP.icon = (state) => `<svg aria-hidden="true"><use href="#i-${TP.esc(state)}"/></svg>`;
TP.state = (state, text) => `<span class="state ${TP.esc(state)}">${TP.icon(state)}${TP.esc(text ?? TP.words[state] ?? state)}</span>`;
TP.setHtml = (el, html) => { if (el.dataset.html !== html) { el.innerHTML = html; el.dataset.html = html; } };
TP.checks = (checks) => `<ul class="checks">${[...checks].sort((a, b) => Number(a.pass ?? 2) - Number(b.pass ?? 2)).map((c) => {
    const state = c.pass === true ? 'pass' : c.pass === false ? 'fail' : 'not_tested';
    return `<li class="${state}">${TP.icon(state)}<b>${TP.esc(TP.sentence(c.name))}</b><span>${TP.rich(c.detail)}</span></li>`;
}).join('')}</ul>`;
/** A table from column heads (`>` in front: a number column) and rows of ready HTML. */
TP.table = (heads, rows) => {
    const side = heads.map((h) => (h.startsWith('>') ? ' class="n"' : ''));
    return `<div class="scroll"><table class="data"><thead><tr>${heads.map((h, i) => `<th${side[i]}>${TP.esc(h.replace(/^>/, ''))}</th>`).join('')}</tr></thead>`
        + `<tbody>${rows.map((cells) => `<tr>${cells.map((c, i) => `<td${side[i]}>${c}</td>`).join('')}</tr>`).join('')}</tbody></table></div>`;
};
TP.pause = (ms, signal) => new Promise((resolve, reject) => {
    const timer = setTimeout(resolve, ms);
    signal?.addEventListener('abort', () => { clearTimeout(timer); reject(signal.reason); }, { once: true });
});

// The address of this page's API and the token of the session are attributes of `body`. A change
// sends the token as a form field; the browser adds the `Origin` that the console compares.
const { tests, csrf } = document.body.dataset;
TP.tests = tests;
/** The console no longer knows this page: the sign-in ended, or the test page was switched off. */
class SignedOut extends Error {
    constructor() { super('The sign-in has ended. Sign in again in another tab; this page then goes on'); this.name = 'SignedOut'; }
}
TP.request = async (method, path, params = {}, signal) => {
    const query = new URLSearchParams(params).toString();
    const body = method === 'POST' ? new URLSearchParams({ csrf }) : undefined;
    const response = await fetch(`${tests}/api/${path}${query ? `?${query}` : ''}`, { method, body, headers: { Accept: 'application/json' }, cache: 'no-store', signal });
    const text = await response.text();
    const json = (response.headers.get('content-type') ?? '').includes('json');
    if (!json && response.status === 404) throw new SignedOut();
    if (!json && response.status === 403) throw new Error('The console refused this. Reload the page: it belongs to an earlier sign-in');
    if (response.status === 503) throw new Error('The server gave up waiting (HTTP 503)');
    try {
        const body = JSON.parse(text);
        if (!response.ok && !body.busy) throw new Error(body.message ?? `HTTP ${response.status}`);
        return body;
    } catch (error) {
        if (error instanceof SyntaxError) throw new Error(`The server answered HTTP ${response.status} without JSON: ${text.slice(0, 120)}`);
        throw error;
    }
};
TP.get = (path, params, signal) => TP.request('GET', path, params, signal);
TP.post = (path, params, signal) => TP.request('POST', path, params, signal);

/** Runs a background job to its end and returns its row. Waits for a free place when the server is
 *  full, reports progress, and stops the job when the signal does. */
TP.job = async (path, params, { signal, onProgress, every = 250 } = {}) => {
    let job = null;
    for (let wait = 200; !job; wait = Math.min(2000, wait * 1.5)) {
        const reply = await TP.post(path, params, signal);
        if (reply.job) job = reply.job;
        else await TP.pause(wait + Math.random() * 200, signal);
    }
    try {
        for (;;) {
            await TP.pause(every, signal);
            let reply;
            try {
                reply = await TP.get('job', { id: job }, signal);
            } catch (error) {
                // The run goes on without this page and the server keeps its result, so ask again.
                if (error.name !== 'SignedOut') throw error;
                onProgress?.({ waiting: true });
                await TP.pause(5000, signal);
                continue;
            }
            if (reply.done) return reply.row;
            if (reply.progress && onProgress) onProgress(reply.progress);
        }
    } catch (error) {
        if (error.name === 'AbortError') TP.post('stop', { id: job }).catch(() => {});
        throw error;
    }
};

// The console's policy allows no `style` attribute in markup, so markup names a size or a colour in
// a data attribute and this sets it. Added markup is handled before the next paint.
const paint = (root) => {
    const marked = '[data-height], [data-color]';
    const found = [...root.querySelectorAll(marked)];
    if (root.matches(marked)) found.push(root);
    for (const el of found) {
        if (el.dataset.height) el.style.height = `${Number(el.dataset.height) || 0}%`;
        if (el.dataset.color) el.style.background = el.dataset.color;
    }
};
new MutationObserver((changes) => {
    for (const change of changes) for (const node of change.addedNodes) if (node instanceof Element) paint(node);
}).observe(document.body, { childList: true, subtree: true });

const VIEWS = ['results', 'load', 'compare', 'traffic', 'operations', 'events'];
TP.showView = () => {
    // The link that skips the header leads into the page, not to a view.
    if (location.hash === '#content') return;
    const name = VIEWS.includes(location.hash.slice(1)) ? location.hash.slice(1) : 'results';
    document.body.dataset.view = name;
    for (const v of VIEWS) TP.$(`#view-${v}`).hidden = v !== name;
    for (const a of document.querySelectorAll('.top nav a')) {
        a.hash === `#${name}` ? a.setAttribute('aria-current', 'page') : a.removeAttribute('aria-current');
    }
    TP.onView.forEach((fn) => fn(name));
};

// The verdict: what a person wants to know before anything else.
let said = '';
TP.say = (state, title, detail) => {
    TP.$('#verdict').dataset.state = state;
    if (said !== title) { TP.$('#verdict-title').textContent = title; said = title; }
    TP.$('#verdict-detail').textContent = detail;
};
TP.renderVerdict = () => {
    const c = TP.counts();
    const all = c.pass + c.fail + c.not_tested + c.idle;
    const ran = c.pass + c.fail;
    let state = 'idle', title = 'Nothing has been tested yet', detail = `${TP.plural(TP.tenants.length, 'tenant')} and ${TP.plural(TP.columns.length, 'test')} are ready. A full run takes a few minutes.`;
    if (!TP.tenants.length) {
        title = 'There are no tenants to test'; detail = 'Create a tenant with its domain first, then reload this page.';
    } else if (TP.closed && !TP.closed.unscoped_query_refused) {
        state = 'fail'; title = 'A query outside a tenant was not refused';
        detail = `The central connection must fail closed. ${TP.closed.detail}`;
    } else if (TP.busy) {
        state = 'running'; title = TP.busy;
        detail = TP.total ? `${TP.num(TP.done, 0)} of ${TP.num(TP.total, 0)} done${c.fail ? `, ${TP.num(c.fail, 0)} failed so far` : ''}.` : 'This can take a minute.';
    } else if (c.fail) {
        state = 'fail'; title = `${TP.plural(c.fail, 'test')} failed`;
        detail = `${TP.num(c.pass, 0)} passed. Select a failure to see what went wrong.`;
    } else if (ran && c.idle) {
        state = 'part'; title = 'Everything that ran has passed';
        detail = `${TP.num(ran, 0)} of ${TP.num(all, 0)} squares are done.`;
    } else if (ran && c.passedTenants === TP.tenants.length) {
        state = 'pass'; title = TP.tenants.length === 1 ? 'The tenant passed' : `All ${TP.num(TP.tenants.length, 0)} tenants passed`;
        detail = `${TP.plural(c.pass, 'square')} passed, none failed.`;
    } else if (ran) {
        state = 'part'; title = `${TP.num(c.passedTenants, 0)} of ${TP.num(TP.tenants.length, 0)} tenants passed`;
        detail = `${TP.plural(c.leftOut, 'tenant was', 'tenants were')} not tested. ${TP.plural(c.pass, 'square')} passed, none failed.`;
    } else if (!c.idle) {
        state = 'part'; title = TP.tenants.length === 1 ? 'The tenant could not be tested' : 'No tenant could be tested';
        detail = '';
    }
    if (!TP.busy && c.not_tested) detail = `${detail} ${TP.plural(c.not_tested, 'square')} could not be tested; select one to see why.`.trim();
    TP.say(state, title, detail);
    const failed = TP.busy ? [] : c.failed;
    TP.setHtml(TP.$('#failures'), failed.slice(0, 8).map((f) => `<li><button type="button" data-tenant="${TP.esc(f.tenant)}" data-key="${TP.esc(f.key)}">${TP.esc(f.tenant)}, ${TP.esc(TP.column(f.key).label)}</button></li>`).join('')
        + (failed.length > 8 ? `<li class="soft">and ${failed.length - 8} more on the board</li>` : ''));
    TP.$('#progress').hidden = !TP.busy || !TP.total;
    TP.$('#progress i').style.width = `${TP.total ? (100 * TP.done) / TP.total : 0}%`;
};

// Only one run at a time; every run button follows this switch.
TP.setBusy = (label, total = 0) => {
    TP.busy = label; TP.done = 0; TP.total = total;
    if (label) TP.controller = new AbortController();
    TP.$('#start').disabled = Boolean(label) || !TP.tenants.length;
    TP.$('#reset').disabled = Boolean(label);
    TP.$('#stop').disabled = !label && !TP.watching?.();
    document.body.toggleAttribute('data-busy', Boolean(label));
    document.querySelectorAll('.run, .needs-idle').forEach((b) => (b.disabled = Boolean(label) || !TP.tenants.length));
    TP.renderVerdict();
};

TP.run = async (columns, tenants = TP.tenants, light = false) => {
    TP.setBusy(columns.length === 1 ? `Testing ${TP.lower(columns[0].label)}` : 'Testing every tenant', columns.length * tenants.length);
    for (const column of columns) {
        if (TP.controller.signal.aborted) break;
        if (columns.length > 1) TP.busy = `Testing ${TP.lower(column.label)}`;
        await TP.runColumn(column, light ? 5 : column.n, light ? 2 : column.c, TP.controller.signal, tenants);
    }
    TP.setBusy('');
};

const WAITING = 'The sign-in has ended. The run goes on; sign in again in another tab to see its result here.';
/** One background job behind a button: its status line, its result box and the page's busy state. */
TP.runJob = async ({ label, path, params, status, progress, result, show }) => {
    const line = TP.$(status);
    TP.setBusy(label);
    line.textContent = 'Starting.';
    try {
        const row = await TP.job(path, params, { signal: TP.controller.signal, onProgress: (p) => (line.textContent = p.waiting ? WAITING : progress(p)) });
        line.textContent = '';
        TP.$(result).innerHTML = show(row);
    } catch (error) {
        line.textContent = error.name === 'AbortError' ? 'Stopped.' : `It did not run. ${error.message ?? error}`;
    }
    TP.setBusy('');
};
/** What went wrong or why it could not run, above a result. */
TP.outcome = (row) => {
    const text = row.reason ?? '';
    const failures = (row.failures ?? []).map((f) => `<p>${TP.rich(f)}</p>`).join('');
    return `<p class="line">${TP.state(row.status)}${text ? ` <span>${TP.rich(text)}.</span>` : ''}</p>${failures ? `<div class="problem">${failures}</div>` : ''}${row.note ? `<p class="soft">${TP.rich(row.note)}</p>` : ''}`;
};
