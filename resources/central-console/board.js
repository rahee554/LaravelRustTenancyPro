// The board: one row per tenant, one square per test. Squares are painted from what the server
// recorded (so results of other tabs show too) and from the runs of this tab.
'use strict';

(() => {
    const { esc } = TP;
    const squares = new Map();
    let grid = {}, at = [0, 0];

    TP.cell = (tenant, key) => {
        const local = TP.results[key]?.[tenant], saved = grid[tenant]?.[key];
        if (TP.running.has(`${tenant}|${key}`)) return { state: 'running', row: local, summary: saved?.summary };
        const state = (local?.unreachable ? local.status : saved?.summary?.status ?? local?.status) ?? 'idle';
        return { state: TP.words[state] ? state : 'fail', row: local, summary: saved?.summary };
    };

    /** Squares by state, and tenants: one passed when a square of it passed and none failed, and was
     *  left out when no square of it could be tested. */
    TP.counts = () => {
        const c = { pass: 0, fail: 0, not_tested: 0, idle: 0, running: 0, failed: [], passedTenants: 0, leftOut: 0 };
        for (const t of TP.tenants) {
            const own = { pass: 0, fail: 0, not_tested: 0, idle: 0, running: 0 };
            for (const { key } of TP.columns) {
                const { state } = TP.cell(t.id, key);
                own[state]++;
                if (state === 'fail') c.failed.push({ tenant: t.id, key });
            }
            for (const state of Object.keys(own)) c[state] += own[state];
            if (own.pass && !own.fail) c.passedTenants++;
            if (own.not_tested === TP.columns.length) c.leftOut++;
        }
        return c;
    };

    TP.paintCell = (tenant, key) => {
        const button = squares.get(`${tenant}|${key}`);
        if (!button) return;
        const { state } = TP.cell(tenant, key);
        if (button.dataset.state === state) return;
        button.dataset.state = state;
        button.className = `win ${state}${button.classList.contains('on') ? ' on' : ''}`;
        button.innerHTML = TP.icon(state);
        button.setAttribute('aria-label', `${tenant}, ${TP.column(key).label}: ${TP.words[state]}`);
        button.title = `${tenant}, ${TP.column(key).label}: ${TP.words[state]}`;
        const count = TP.columns.filter((c) => TP.cell(tenant, c.key).state === 'pass').length;
        TP.$(`#board [data-count="${CSS.escape(tenant)}"]`).textContent = count ? `${count} of ${TP.columns.length}` : '';
    };

    TP.renderBoard = (live) => {
        grid = live.grid ?? {};
        for (const t of TP.tenants) for (const { key } of TP.columns) TP.paintCell(t.id, key);
    };

    const NOTES = { sqlite: 'one file per tenant', mysql: 'one database and user per tenant', pgsql: 'one database and role per tenant' };

    /** What the demo said about making this engine's tenants. */
    TP.madeBy = (engine) => TP.env.demo?.servers.find((s) => s.engine === engine)?.outcome;

    TP.buildBoard = () => {
        const first = new Set(TP.groups.slice(1).map(([, columns]) => columns[0].key));
        const gap = (key) => (first.has(key) ? ' class="gap"' : '');
        const head = `<thead><tr class="group"><td></td>${TP.groups.map(([name, cs], i) => `<th scope="colgroup" colspan="${cs.length}"${i ? ' class="gap"' : ''}><span>${esc(name)}</span></th>`).join('')}<td></td></tr>`
            + `<tr><th class="sr-cell"><span class="sr">Tenant</span></th>${TP.columns.map((c) => `<th scope="col" class="name${first.has(c.key) ? ' gap' : ''}"><button type="button" data-key="${esc(c.key)}">${esc(c.label)}</button></th>`).join('')}<th><span class="sr">Passed</span></th></tr></thead>`;
        const body = Object.keys(TP.engineName).map((engine) => {
            const tenants = TP.tenants.filter((t) => t.engine === engine);
            const outcome = TP.madeBy(engine);
            // Without the demo an application has one engine; the others are not missing.
            if (!tenants.length && !outcome) return '';
            const title = `<tr class="engine"><th colspan="${TP.columns.length + 2}"><b>${TP.engineName[engine]}</b>, ${tenants.length ? NOTES[engine] : `no tenants: ${esc(outcome)}`}</th></tr>`;
            return `<tbody>${title}${tenants.map((t) => `<tr><th scope="row"><button type="button" title="${esc(t.id)}" data-tenant="${esc(t.id)}">${esc(t.id)}</button></th>`
                + TP.columns.map((c) => `<td${gap(c.key)}><button type="button" tabindex="-1" data-tenant="${esc(t.id)}" data-key="${esc(c.key)}"></button></td>`).join('')
                + `<td class="count" data-count="${esc(t.id)}"></td></tr>`).join('')}</tbody>`;
        }).join('');
        const board = TP.$('#board');
        board.insertAdjacentHTML('beforeend', head + body);
        board.querySelectorAll('td button').forEach((b) => squares.set(`${b.dataset.tenant}|${b.dataset.key}`, b));
        focusable(0, 0);
        TP.renderBoard({});
        board.addEventListener('click', (e) => {
            const b = e.target.closest('button');
            if (!b) return;
            if (b.dataset.tenant && b.dataset.key) focusable(TP.tenants.findIndex((t) => t.id === b.dataset.tenant), TP.columns.findIndex((c) => c.key === b.dataset.key));
            TP.select(b.dataset.tenant ?? null, b.dataset.key ?? null, true);
        });
        board.addEventListener('keydown', move);
    };

    const square = (r, c) => squares.get(`${TP.tenants[r]?.id}|${TP.columns[c]?.key}`);
    // One square takes part in the Tab order; the arrow keys move from there.
    function focusable(r, c) {
        square(...at)?.setAttribute('tabindex', '-1');
        at = [r, c];
        square(r, c)?.setAttribute('tabindex', '0');
    }
    function move(event) {
        const step = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] }[event.key];
        if (!step || !event.target.closest('td')) return;
        const next = [at[0] + step[0], at[1] + step[1]];
        if (!square(...next)) return;
        event.preventDefault();
        focusable(...next);
        square(...next).focus();
    }

    TP.markSelected = (tenant, key) => {
        TP.$('#board').querySelectorAll('button').forEach((b) => {
            const on = (tenant || key) && (b.dataset.tenant ?? null) === tenant && (b.dataset.key ?? null) === key;
            b.classList.toggle('on', Boolean(on));
        });
    };
})();
