// The details panel: a square (one test on one tenant), a whole test, a whole tenant, or, with
// nothing selected, how this server is set up. It also holds the settings a test runs with.
'use strict';

(() => {
    const { $, esc, num } = TP;
    let tenant = null, key = null;
    const facts = (pairs) => `<dl class="facts">${pairs.filter(([, v]) => v).map(([k, v]) => `<dt>${esc(k)}</dt><dd>${v}</dd>`).join('')}</dl>`;
    const close = '<button type="button" class="close">Close</button>';

    function runForm(column, one) {
        const amount = column.once ? '' : `<div class="controls"><label>Runs per tenant<input name="n" type="number" min="1" max="2000" value="${column.n}"></label><label>At the same time<input name="c" type="number" min="1" max="64" value="${column.c}"></label></div>`;
        return `<form data-key="${esc(column.key)}">${amount}
            <div class="controls">${one ? `<button class="run primary" name="who" value="one">Run for ${esc(one)}</button>` : ''}<button class="run${one ? '' : ' primary'}" name="who" value="all">Run for all ${TP.tenants.length} tenants</button></div></form>`;
    }

    const timing = (row, summary) => {
        const l = row?.latency_ms, done = row?.done ?? summary?.done;
        return [
            ['Runs', done == null ? num(row?.n ?? summary?.n, 0) : `${num(done, 0)}${row?.stopped_early ? ` of ${num(row.requested, 0)}` : ''}`], ['At the same time', num(row?.c ?? summary?.c, 0)], ['Failed runs', num(row?.failed_ops ?? summary?.failed_ops ?? 0, 0)],
            ['Runs per second', (row?.ops_per_sec ?? summary?.ops_per_sec) != null && num(row?.ops_per_sec ?? summary?.ops_per_sec)], ['Median', l && `${num(l.p50)} ms`], ['95th percentile', (l?.p95 ?? summary?.p95) != null && `${num(l?.p95 ?? summary?.p95)} ms`], ['99th percentile', l && `${num(l.p99)} ms`],
        ];
    };

    function squareView(t, column) {
        const { state, row, summary } = TP.cell(t.id, column.key);
        const failures = row?.failures ?? summary?.failures ?? [];
        const checks = row?.checks ?? [];
        const parts = [`<div class="bar"><div><p class="soft">${esc(t.id)}, ${TP.engineName[t.engine]}</p><h2>${esc(column.label)}</h2></div>${close}</div>`, TP.state(state), `<p>${TP.rich(column.about)}</p>`];
        if (state === 'not_tested') parts.push(`<p>${TP.rich(row?.reason ?? summary?.reason)}.</p>`);
        if (state === 'fail' && failures.length) parts.push(`<div class="problem">${failures.map((f) => `<p>${TP.rich(f)}</p>`).join('')}</div>`);
        const note = row?.note ?? summary?.note;
        if (note && state !== 'not_tested') parts.push(`<p class="note">${TP.rich(TP.sentence(note))}.</p>`);
        const numbers = timing(row, summary);
        if (row?.compare) {
            const w = row.compare.with_cache, o = row.compare.without_cache;
            numbers.push(['With the cache', `${num(w.latency_ms.p50, 3)} ms, ${TP.plural(w.central_queries, 'central query', 'central queries')}`], ['Without it', `${num(o.latency_ms.p50, 3)} ms, ${TP.plural(o.central_queries, 'central query', 'central queries')}`]);
        }
        for (const [name, kind] of [['Reads', row?.reads], ['Saves', row?.writes]]) {
            if (kind?.count) numbers.push([name, `${num(kind.count, 0)} at ${num(kind.ops_per_sec)} a second, median ${num(kind.latency_ms?.p50)} ms, p95 ${num(kind.latency_ms?.p95)} ms`]);
        }
        if (row?.render) numbers.push(['Page', `${num(row.render.rows_avg, 0)} rows, ${num(row.render.bytes_avg, 0)} bytes`], ['Time on the server', `${num(row.render.server_ms?.p50)} ms`]);
        if (state === 'pass' || state === 'fail') parts.push(facts(numbers));
        if (checks.length) parts.push(`<h3>${TP.plural(checks.length, 'check')}</h3>${TP.checks(checks)}`);
        else if (state === 'pass' || state === 'fail') parts.push('<p class="soft">This result came from another tab. Run the test here to see each check.</p>');
        return parts.join('') + runForm(column, t.id);
    }

    function testView(column) {
        const rows = TP.tenants.map((t) => {
            const { state, row, summary } = TP.cell(t.id, column.key);
            return `<tr><td><button type="button" class="linkish" data-tenant="${esc(t.id)}">${esc(t.id)}</button></td><td>${TP.state(state, { not_tested: "Can't test", idle: 'Not run' }[state])}</td><td class="n">${num(row?.ops_per_sec ?? summary?.ops_per_sec)}</td><td class="n">${num(row?.latency_ms?.p95 ?? summary?.p95)}</td></tr>`;
        }).join('');
        return `<div class="bar"><div><p class="soft">All tenants</p><h2>${esc(column.label)}</h2></div>${close}</div><p>${TP.rich(column.about)}</p>${runForm(column)}
            <div class="scroll"><table class="data"><thead><tr><th>Tenant</th><th>Result</th><th class="n">Runs/s</th><th class="n">p95 ms</th></tr></thead><tbody>${rows}</tbody></table></div>`;
    }

    function tenantView(t) {
        const url = `${TP.tests}/tenant?tenant=${encodeURIComponent(t.id)}`;
        const live = TP.lastLive?.tenants.find((x) => x.tenant === t.id);
        const rows = TP.columns.map((c) => `<tr><td><button type="button" class="linkish" data-key="${esc(c.key)}">${esc(c.label)}</button></td><td>${TP.state(TP.cell(t.id, c.key).state)}</td></tr>`).join('');
        return `<div class="bar"><div><p class="soft">Tenant</p><h2>${esc(t.id)}</h2></div>${close}</div>
            ${facts([['Host', esc(t.host)], ['Database', `${esc(t.database)}, ${TP.engineName[t.engine]}`], ['Connection', `<code>tenant:${esc(t.id)}</code>`], ['Status', esc(t.status)], ['Pool', live && (live.pool_open ? `open, ${num(live.pool_leases, 0)} of ${num(live.pool_max_connections, 0)} connections in use` : 'closed')]])}
            <div class="controls"><button type="button" class="run primary" data-run-tenant="${esc(t.id)}">Run every test for ${esc(t.id)}</button><a class="button" href="${esc(url)}">Open its page</a></div>
            <table class="data"><thead><tr><th>Test</th><th>Result</th></tr></thead><tbody>${rows}</tbody></table>`;
    }

    function setupView() {
        const { env, closed } = TP;
        const engine = (e) => TP.tenants.filter((t) => t.engine === e).length;
        const ready = (e) => (engine(e) ? TP.plural(engine(e), 'tenant') : TP.madeBy(e) ? `None: ${esc(TP.madeBy(e))}` : '');
        return `<h2>This server</h2>${facts([
            ...Object.entries(TP.engineName).map(([e, name]) => [name, ready(e)]),
            ['Redis', env.redis?.configured ? 'Set up through REDIS_URL' : 'Not set up (REDIS_URL is empty)'],
            ['Test tables', env.probe_tables ? 'Allowed in the tenant databases' : 'Not allowed, so some tests are left out'],
            ['Tenants', env.demo ? "Made by the console's demo" : "This application's own"],
            ['Outside a tenant', TP.state(closed.unscoped_query_refused ? 'pass' : 'fail', closed.unscoped_query_refused ? 'Queries are refused' : 'Queries run')],
        ])}<h3>See the details</h3><p>Select a square to see its checks. Select a test or a tenant name to see the whole column or row, and to run just that part.</p>
            <p class="soft">Every test sends real requests to each tenant's own host, through the whole package.</p>`;
    }

    function render() {
        const panel = $('#inspector'), t = TP.tenants.find((x) => x.id === tenant), column = key && TP.column(key);
        const typing = panel.contains(document.activeElement) && document.activeElement.matches('input') ? document.activeElement.name : null;
        panel.innerHTML = t && column ? squareView(t, column) : column ? testView(column) : t ? tenantView(t) : setupView();
        panel.querySelectorAll('.run').forEach((b) => (b.disabled = Boolean(TP.busy)));
        if (typing) panel.querySelector(`input[name="${typing}"]`)?.focus();
    }

    TP.select = (nextTenant, nextKey, byHand = false) => {
        tenant = nextTenant; key = nextKey;
        TP.markSelected(tenant, key);
        $('#inspector').classList.toggle('open', byHand && Boolean(tenant || key));
        $('#inspector').scrollTop = 0;
        render();
    };
    // Repaints only when the finished square is part of what the panel shows.
    TP.refreshInspector = (t, k) => { if ((tenant || key) && (!tenant || tenant === t) && (!key || key === k)) render(); };

    const panel = $('#inspector');
    panel.addEventListener('change', (e) => {
        const column = TP.column(e.target.form?.dataset.key);
        if (column) { column[e.target.name] = e.target.name === 'n' ? TP.clampN(e.target.value) : TP.clampC(e.target.value); e.target.value = column[e.target.name]; }
    });
    panel.addEventListener('submit', (e) => {
        e.preventDefault();
        const column = TP.column(e.target.dataset.key), one = e.submitter?.value === 'one';
        TP.run([column], one ? TP.tenants.filter((t) => t.id === tenant) : TP.tenants);
    });
    panel.addEventListener('click', (e) => {
        const b = e.target.closest('button');
        if (!b) return;
        if (b.classList.contains('close')) TP.select(null, null);
        else if (b.dataset.runTenant) TP.run(TP.columns, TP.tenants.filter((t) => t.id === b.dataset.runTenant));
        else if (b.classList.contains('linkish')) TP.select(b.dataset.tenant ?? tenant, b.dataset.key ?? key, true);
    });
    document.addEventListener('keydown', (e) => { if (e.key === 'Escape' && $('#inspector').classList.contains('open')) TP.select(null, null); });
})();
