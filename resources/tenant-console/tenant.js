// One tenant's page: which tenant its address opens, the isolation checks, a load inside the server
// and a burst of requests from this browser. `core.js` talks to the server.
'use strict';

(() => {
    const $ = (id) => document.getElementById(id);
    const { esc, num, state: mark, sentence: words, checks: list } = TP;
    const bounded = (id, max) => ($(id).value = Math.min(max, Math.max(1, Math.round(Number($(id).value)) || 1)));
    const say = (id, pass, text) => { $(id).textContent = text; $(id).className = `answer ${pass ? 'pass' : 'fail'}`; };
    // The address names the tenant. The server takes only an id that its registry has.
    const asked = new URLSearchParams(location.search).get('tenant') ?? '';
    let me = null, runs = 0;

    /** Asks the tenant's own address which tenant it is. A read: it starts and writes nothing. */
    async function ask() {
        const t0 = performance.now();
        const body = await TP.get('identity', { tenant: asked });
        if (body.skipped) throw new Error(`It can't be tested here: ${body.skipped}`);
        if (body.error !== undefined) throw new Error(`The tenant answered HTTP ${body.status_code}. ${body.error}`);
        return { body, ms: performance.now() - t0 };
    }
    /** Runs one test of the console for this tenant and returns its row. */
    async function test(feature, params) {
        const row = await TP.job('run', { feature, tenant: me.tenant, ...params });
        if (row.status === 'not_tested') throw new Error(`It can't be tested here: ${row.reason}`);
        return row;
    }
    const rank = (sorted, q) => sorted[Math.max(0, Math.ceil(q * sorted.length) - 1)] ?? 0;
    // One button at a time, so a load run never skews the numbers of another.
    async function busy(run) {
        const buttons = document.querySelectorAll('section button');
        buttons.forEach((b) => (b.disabled = true));
        try { await run(); } finally { buttons.forEach((b) => (b.disabled = !me)); }
    }

    async function identity() {
        try {
            const { body, ms } = await ask();
            me = body;
            const own = body.database_matches_record && (body.database_says ?? body.tenant) === body.tenant;
            $('tenant').textContent = body.tenant;
            $('lead').textContent = own ? `Its own address opened ${body.tenant}'s own database${body.database_says ? `, and that database agrees it belongs to ${body.tenant}` : ''}.`
                : `The database behind this address is ${body.database} and says it belongs to ${body.database_says ?? 'nobody'}. That is an isolation failure.`;
            $('lead').classList.toggle('error', !own);
            $('host').textContent = body.host;
            $('db').textContent = `${body.database} (${TP.engineName[body.engine] ?? body.engine})`;
            $('connection').textContent = body.connection;
            $('status').textContent = words(body.status);
            $('rtt').textContent = `${num(ms)} ms`;
            document.title = `${body.tenant} - TenancyPro test`;
        } catch (e) {
            $('tenant').textContent = 'No tenant';
            $('lead').textContent = `${e.message}. There is no tenant to test here, so nothing below can run.`;
            document.querySelectorAll('section button').forEach((b) => (b.disabled = true));
        }
    }

    async function isolation() {
        try {
            const row = await test('isolation', { n: 1, c: 1 });
            const checks = row.checks ?? [], failed = checks.filter((c) => c.pass === false).length, made = checks.filter((c) => c.pass !== null).length;
            const pass = row.status === 'pass';
            say('isolation-verdict', pass, pass ? `${row.tenant} is isolated. All ${made} checks passed.` : checks.length ? `${failed} of ${made} checks failed for ${row.tenant}.` : `The checks did not run. ${(row.failures ?? []).join(' ')}`);
            $('isolation-rows').innerHTML = list(checks);
        } catch (e) { say('isolation-verdict', false, `The checks did not run. ${e.message}.`); }
    }

    const columns = (items) => { const top = Math.max(1e-9, ...items.map((i) => i.y)); return `<div class="columns">${items.map((i) => `<div title="${esc(i.title ?? '')}">${i.label ?? ''}<i${i.y ? '' : ' class="zero"'} data-height="${(82 * i.y) / top}"></i></div>`).join('')}</div>`; };
    async function stress() {
        $('stress-error').textContent = '';
        try {
            const r = await test('stress', { n: bounded('n', 2000), c: bounded('c', 64) });
            const l = r.latency_ms, ok = r.status === 'pass';
            if (!l) { say('stress-verdict', false, `No operation finished. ${(r.failures ?? []).join(' ')}`); return; }
            $('stress-note').textContent = r.note ? `${words(r.note)}.` : '';
            say('stress-verdict', ok, ok ? `All ${num(r.done, 0)} operations stayed in ${r.tenant}, at ${num(r.ops_per_sec, 0)} a second.` : `${num(r.errors, 0)} errors and ${num(r.mismatches, 0)} answers from the wrong tenant.`);
            if (r.first_error) $('stress-error').textContent = `First error: ${r.first_error}`;
            const steps = [['Fastest', l.min], ['Median', l.p50], ['p95', l.p95], ['p99', l.p99], ['Slowest', l.max]];
            $('bars').innerHTML = columns(steps.map(([title, y]) => ({ y, title, label: num(y) }))) + `<div class="columns-axis">${steps.map(([t]) => `<span>${t}</span>`).join('')}</div>`;
            $('hist').innerHTML = columns(r.histogram.map((b) => ({ y: b.count, title: `${b.count} operations took ${b.from_ms} to ${b.to_ms} ms` })));
            $('hist-range').innerHTML = r.histogram.length ? `<span>${num(r.histogram[0].from_ms)} ms</span><span>${num(r.histogram.at(-1).to_ms)} ms</span>` : '';
            $('stress-charts').hidden = $('stress-history').hidden = false;
            $('stress-rows').insertAdjacentHTML('afterbegin', `<tr><td class="n">${++runs}</td><td class="n">${num(r.done, 0)}</td><td class="n">${num(r.c, 0)}</td><td>${mark(ok ? 'pass' : 'fail')}</td><td class="n">${num(r.errors, 0)}</td><td class="n">${num(r.mismatches, 0)}</td><td class="n">${num(r.reads.ops_per_sec)}</td><td class="n">${num(r.writes.ops_per_sec)}</td><td class="n">${num(l.p50)}</td><td class="n">${num(l.p95)}</td><td class="n">${num(l.p99)}</td></tr>`);
        } catch (e) { say('stress-verdict', false, `The load did not run. ${e.message}.`); }
    }

    async function burst() {
        const total = bounded('burst-n', 2000), parallel = bounded('burst-c', 64), times = [];
        let errors = 0, wrong = 0, next = 0;
        const t0 = performance.now();
        await Promise.all(Array.from({ length: parallel }, async () => {
            while (next < total) {
                next++;
                try { const { body, ms } = await ask(); times.push(ms); if (body.tenant !== me.tenant || !body.database_matches_record) wrong++; } catch { errors++; }
            }
        }));
        const secs = (performance.now() - t0) / 1000;
        times.sort((a, b) => a - b);
        say('burst-verdict', !errors && !wrong, errors || wrong ? `${errors} errors and ${wrong} answers from the wrong tenant.` : `All ${num(total, 0)} answers came from ${me.tenant}.`);
        $('burst-result').textContent = `${num(total / secs, 0)} requests a second. Half were faster than ${num(rank(times, 0.5))} ms, 95% faster than ${num(rank(times, 0.95))} ms. Browsers send about six at a time to one host, so more than that wait in line.`;
    }

    $('console').href = TP.tests;
    $('theme').onclick = () => {
        const next = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
        document.documentElement.dataset.theme = next;
        try { localStorage.setItem('tp-theme', next); } catch { /* private window */ }
    };
    $('run-isolation').onclick = () => busy(isolation);
    $('run-stress').onclick = () => busy(stress);
    $('run-burst').onclick = () => busy(burst);
    identity();
})();
