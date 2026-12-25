// The load view's requests: many at once over all tenants, one test on every tenant with more in flight at each step, and the HTML page
// against the JSON page (the same steps, then one load of each in this browser).
'use strict';

(() => {
    const { $, esc, num } = TP;
    TP.ramp = [];

    // Aggregate one all-tenant run: summed req/s, median p50, worst-tenant p95/p99, summed errors.
    TP.aggregate = (rows) => {
        const done = rows.filter((r) => r && r.latency_ms);
        const med = (xs) => { const s = xs.filter((x) => typeof x === 'number').sort((a, b) => a - b); return s.length ? s[Math.floor(s.length / 2)] : undefined; };
        const worst = (k) => Math.max(0, ...done.map((r) => r.latency_ms[k] ?? 0));
        return {
            rps: rows.reduce((s, r) => s + (Number(r.ops_per_sec) || 0), 0),
            p50: med(done.map((r) => r.latency_ms.p50)), p95: worst('p95'), p99: worst('p99'),
            errors: rows.reduce((s, r) => s + (Number(r.failed_ops) || (r.status === 'fail' && !r.failed_ops ? 1 : 0)), 0),
            pass: rows.filter((r) => r.status === 'pass').length, fail: rows.filter((r) => r.status === 'fail').length,
            serverP50: med(rows.map((r) => r.render?.server_ms?.p50)), bytes: med(rows.map((r) => r.render?.bytes_avg)),
            leaks: rows.filter((r) => (r.failures ?? []).some((f) => /no_foreign_tenant_data|LEAK/.test(f))).length,
        };
    };

    const steps = () => [...document.querySelectorAll('.ramp-step:checked')].map((x) => Number(x.value));
    // Where every tenant could not be tested, nothing passed.
    const verdict = (s) => !s.fail && !s.pass ? TP.state('not_tested') : TP.state(s.fail ? 'fail' : 'pass', s.fail ? `${s.fail} of ${s.fail + s.pass} tenants failed` : `${TP.plural(s.pass, 'tenant')} passed`);
    const add = (table, html) => { $(table).hidden = false; $(`${table} tbody`).insertAdjacentHTML('beforeend', html); };
    const clear = (...tables) => tables.forEach((t) => { $(`${t} tbody`).innerHTML = ''; $(t).hidden = true; });

    async function runStep(key, c, n) {
        const rows = await TP.runColumn(TP.column(key), Math.max(n, c), c, TP.controller.signal);
        return { key, c, ...TP.aggregate(rows), rows };
    }

    async function ramp() {
        const key = $('#ramp-feature').value, label = TP.column(key).label;
        const n = TP.clampN($('#ramp-n').value), chosen = steps();
        if (!chosen.length) { $('#ramp-status').textContent = 'Choose at least one step.'; return; }
        TP.setBusy(`Raising the load on ${TP.lower(label)}`, chosen.length * TP.tenants.length);
        TP.ramp = [];
        clear('#ramp-table');
        for (const c of chosen) {
            $('#ramp-status').textContent = `Running ${c} at a time on each of ${TP.plural(TP.tenants.length, 'tenant')}.`;
            const s = await runStep(key, c, n);
            if (TP.controller.signal.aborted) break;
            TP.ramp.push(s);
            add('#ramp-table', `<tr><td>${esc(label)}</td><td class="n">${s.c}</td><td class="n">${num(s.rps, 0)}</td><td class="n">${num(s.p50)}</td><td class="n">${num(s.p95)}</td><td class="n">${num(s.p99)}</td><td class="n">${num(s.errors, 0)}</td><td>${verdict(s)}</td></tr>`);
            $('#ramp-charts').hidden = false;
            TP.columnChart($('#ramp-rps'), TP.ramp.map((r) => ({ x: r.c, y: r.rps })), 'In flight per tenant');
            TP.columnChart($('#ramp-p95'), TP.ramp.map((r) => ({ x: r.c, y: r.p95 })), 'In flight per tenant');
        }
        $('#ramp-status').textContent = `${TP.controller.signal.aborted ? 'Stopped after' : 'Finished'} ${TP.plural(TP.ramp.length, 'step')}.`;
        TP.setBusy('');
    }

    // The rows of a tenant's page, built again from their text: no attribute but the class of a cell
    // and no other element of that page gets into this one.
    function rowsOf(html) {
        const from = new DOMParser().parseFromString(html, 'text/html').querySelector('table');
        if (!from) throw new Error('The answer holds no table');
        const table = document.createElement('table');
        for (const { cells } of from.rows) {
            const row = table.insertRow();
            for (const { className, textContent } of cells) Object.assign(row.insertCell(), { className, textContent });
        }
        return table;
    }

    // One browser load: fetch through the central proxy, then put the rows on the page.
    async function browserLoad(mode, tenant, rows) {
        const t0 = performance.now();
        const reply = await TP.post('render', { mode, tenant: tenant.id, rows }, TP.controller.signal);
        if (reply.skipped) throw new Error(reply.skipped);
        const t1 = performance.now(), box = $('#render-preview');
        let owners;
        if (mode === 'ssr') {
            box.replaceChildren(rowsOf(reply.body));
            owners = [...box.querySelectorAll('td.t')].map((td) => td.textContent);
        } else {
            const data = JSON.parse(reply.body), table = document.createElement('table');
            table.innerHTML = data.rows.map((r) => `<tr><td>${esc(r.id)}</td><td>${esc(r.tenant)}</td><td>${esc(r.payload)}</td></tr>`).join('');
            box.replaceChildren(table);
            owners = data.rows.map((r) => r.tenant);
        }
        box.getBoundingClientRect();
        await new Promise(requestAnimationFrame);
        const t2 = performance.now();
        box.replaceChildren();
        return { fetch: t1 - t0, render: t2 - t1, ready: t2 - t0, rows: owners.length, bytes: reply.bytes, own: owners.length > 0 && owners.every((o) => o === tenant.id) };
    }

    async function compare() {
        const rows = Math.min(500, TP.clampN($('#render-rows').value)), n = TP.clampN($('#ramp-n').value), chosen = steps();
        if (!chosen.length) { $('#render-status').textContent = 'Choose at least one step above.'; return; }
        const name = { ssr: 'HTML', csr: 'JSON' };
        TP.setBusy('Comparing the HTML and JSON pages', 2 * chosen.length * TP.tenants.length);
        clear('#render-table', '#render-browser');
        for (const c of chosen) for (const mode of ['ssr', 'csr']) {
            if (TP.controller.signal.aborted) break;
            $('#render-status').textContent = `${name[mode]} page, ${c} at a time on each of ${TP.plural(TP.tenants.length, 'tenant')}.`;
            const s = await runStep(mode, c, n);
            if (TP.controller.signal.aborted) break;
            add('#render-table', `<tr><td>${name[mode]}</td><td class="n">${s.c}</td><td class="n">${num(s.rps, 0)}</td><td class="n">${num(s.p50)}</td><td class="n">${num(s.p95)}</td><td class="n">${num(s.p99)}</td><td class="n">${num(s.serverP50)}</td><td class="n">${num(s.bytes, 0)}</td><td class="n">${num(s.errors, 0)}</td><td>${TP.state(s.leaks ? 'fail' : 'pass', s.leaks ? `Found on ${TP.plural(s.leaks, 'tenant')}` : 'None found')}</td></tr>`);
        }
        const picks = Object.keys(TP.engineName).map((e) => TP.tenants.find((t) => t.engine === e)).filter(Boolean);
        for (const tenant of picks) for (const mode of ['ssr', 'csr']) {
            if (TP.controller.signal.aborted) break;
            const first = `<tr><td>${name[mode]}</td><td>${esc(tenant.id)}</td>`;
            try {
                const b = await browserLoad(mode, tenant, rows);
                add('#render-browser', `${first}<td class="n">${num(b.fetch)}</td><td class="n">${num(b.render)}</td><td class="n">${num(b.ready)}</td><td class="n">${num(b.rows, 0)}</td><td class="n">${num(b.bytes, 0)}</td><td>${TP.state(b.own ? 'pass' : 'fail', b.own ? 'Yes' : 'No')}</td></tr>`);
            } catch (error) {
                if (error.name !== 'AbortError') add('#render-browser', `${first}<td colspan="6" class="wrap">${TP.state('fail', error.message ?? error)}</td></tr>`);
            }
        }
        $('#render-status').textContent = TP.controller.signal.aborted ? 'Stopped.' : 'Finished. The step runs use 100 rows a page.';
        TP.setBusy('');
        TP.renderMatrix();
    }

    function heavyResult(r) {
        if (!r.latency_ms) return TP.outcome(r);
        const l = r.latency_ms;
        const facts = [['Requests answered', r.stopped_early ? `${num(r.done, 0)} of ${num(r.requested, 0)}` : num(r.done, 0)], ['Per second', num(r.requests_per_sec, 0)], ['From the wrong tenant', num(r.leaks, 0)], ['Turned away by the limits', num(r.pool_refusals, 0)], ['Errors', num(r.errors, 0)], ['Median', `${num(l.p50)} ms`], ['95 of 100 within', `${num(l.p95)} ms`], ['99 of 100 within', `${num(l.p99)} ms`]];
        const bars = r.histogram ?? [];
        return `${TP.outcome(r)}<dl class="numbers">${facts.map(([k, v]) => `<div><dt>${k}</dt><dd>${v}</dd></div>`).join('')}</dl>`
            + (bars.length ? `<figure class="hist"><figcaption>How many requests took how long</figcaption>${TP.histogram(bars)}</figure>` : '')
            + `<details><summary>Each tenant</summary>${TP.table(['Tenant', 'Database', '>Served', '>Wrong tenant', '>Turned away', '>Errors'], r.tenants.map((t) => [esc(t.tenant), TP.engineName[t.engine], num(t.served, 0), num(t.leaks, 0), num(t.refused, 0), num(t.errors, 0)]))}</details>`;
    }
    const heavy = () => TP.runJob({
        label: 'Sending many requests', path: 'heavy', params: { n: $('#heavy-n').value, c: $('#heavy-c').value, seconds: $('#heavy-seconds').value },
        status: '#heavy-status', result: '#heavy-result', show: heavyResult,
        progress: (p) => (p.done ? `${num(p.done, 0)} of ${num(p.requested, 0)} answered.` : 'Sending.'),
    });

    TP.ready.push(() => {
        $('#heavy-run').onclick = heavy;
        $('#ramp-run').onclick = ramp;
        $('#render-run').onclick = compare;
    });
})();
