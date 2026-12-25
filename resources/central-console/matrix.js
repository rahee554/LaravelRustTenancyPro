// Comparisons built from the runs of this tab (lookup cache on and off, memory and Redis, the three
// database engines, homepage with and without a profile, HTML and JSON).
'use strict';

(() => {
    const { $, esc, num } = TP;
    const engineOf = (id) => TP.tenants.find((t) => t.id === id)?.engine;
    const rowsOf = (key, keep = () => true) => Object.entries(TP.results[key] ?? {}).filter(([id, r]) => keep(id, r)).map(([, r]) => r);
    const hasCheck = (r, name) => (r.checks ?? []).some((c) => c.name === name);

    function variant(label, rows, note = '') {
        if (!rows.length) return { label, empty: true, note };
        return { label, n: rows.length, ...TP.aggregate(rows), note };
    }

    function registryVariants() {
        const rows = rowsOf('registry').filter((r) => r.compare);
        if (!rows.length) return [{ label: 'With the cache', empty: true }, { label: 'Without it', empty: true }];
        const pick = (side) => rows.map((r) => ({ ops_per_sec: r.compare[side].ops_per_sec, latency_ms: r.compare[side].latency_ms, status: r.status, failed_ops: 0 }));
        const speed = rows.map((r) => r.compare.speedup_p50).sort((a, b) => a - b)[Math.floor(rows.length / 2)];
        const q = (side) => rows.reduce((s, r) => s + (r.compare[side].central_queries ?? 0), 0);
        return [
            variant('With the cache', pick('with_cache'), `${num(speed, 0)} times faster, ${TP.plural(q('with_cache'), 'central query', 'central queries')}`),
            variant('Without it', pick('without_cache'), TP.plural(q('without_cache'), 'central query', 'central queries')),
        ];
    }

    const groups = () => [
        ['Tenant lookup', registryVariants()],
        ['Cache store', [variant('Memory', rowsOf('cache:memory', (_, r) => r.status !== 'not_tested')), variant('Redis', rowsOf('cache:redis', (_, r) => r.status !== 'not_tested'), TP.env.redis?.configured ? '' : 'Redis is not set up')]],
        ...['identity', 'isolation', 'stress', 'ssr', 'csr'].map((k) => [TP.column(k).label, Object.entries(TP.engineName)
            .filter(([e]) => TP.tenants.some((t) => t.engine === e)).map(([e, name]) => variant(name, rowsOf(k, (id) => engineOf(id) === e)))]),
        ['Homepage', [
            variant('Tenant with a homepage', rowsOf('homepage', (_, r) => hasCheck(r, 'homepage_served'))),
            variant('Tenant without one', rowsOf('homepage', (_, r) => hasCheck(r, 'no_homepage_404')), 'answers like an unknown host'),
        ]],
        ['Page format', [variant('HTML', rowsOf('ssr')), variant('JSON', rowsOf('csr'))]],
    ];

    TP.renderMatrix = () => {
        const shown = groups().filter(([, vs]) => vs.some((v) => !v.empty));
        $('#matrix-note').textContent = shown.length ? 'Built from the tests run in this tab.' : 'Run every test, or one test for all tenants, and its variants are set side by side here.';
        $('#matrix-table').hidden = !shown.length;
        const head = '<thead><tr><th>Test</th><th>Variant</th><th class="n">Tenants</th><th>Result</th><th class="n">Runs/s, all tenants</th><th class="n">Median ms</th><th class="n">p95 ms, slowest</th><th>Note</th></tr></thead>';
        const body = shown.map(([title, vs]) => `<tbody>${vs.map((v, i) => {
            const first = i === 0 ? `<td rowspan="${vs.length}"><b>${esc(title)}</b></td>` : '';
            if (v.empty) return `<tr>${first}<td>${esc(v.label)}</td><td colspan="6" class="none">Not run yet${v.note ? `, ${esc(v.note)}` : ''}</td></tr>`;
            return `<tr>${first}<td>${esc(v.label)}</td><td class="n">${v.n}</td><td>${TP.state(v.fail ? 'fail' : 'pass', v.fail ? `${v.fail} failed` : 'Passed')}</td>`
                + `<td class="n">${num(v.rps, 0)}</td><td class="n">${num(v.p50)}</td><td class="n">${num(v.p95)}</td><td class="wrap">${esc(v.note)}</td></tr>`;
        }).join('')}</tbody>`).join('');
        TP.setHtml($('#matrix-table'), head + body);
    };

    TP.ready.push(TP.renderMatrix);
})();
