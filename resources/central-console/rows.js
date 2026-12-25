// Work on one table: reading, listing, inserting, changing and deleting rows, many at the same
// time, on one tenant or on all of them. The server does the work and checks that the rows add up.
'use strict';

(() => {
    const { $, esc, num } = TP;
    const WORK = [
        ['read', 'Read one row'], ['list', 'List the 20 newest rows of a customer'], ['insert', 'Insert a row'], ['update', 'Change a row'],
        ['one-row', 'Change the same row, all at once'], ['mixed', 'A mix: 45 reads, 25 lists, 10 inserts, 15 changes, 5 deletes'], ['delete', 'Delete a row'],
    ];
    const SHORT = { read: 'Read', list: 'List', insert: 'Insert', update: 'Change', 'one-row': 'Change the same row', mixed: 'Mixed', delete: 'Delete' };

    function notes(r, seconds) {
        const out = [];
        if (r.none_left) out.push('stopped: no rows left to delete');
        else if (r.capped) out.push(`stopped at ${num(r.count + r.gave_up + r.errors, 0)} operations`);
        else if (seconds) out.push(`ran ${seconds} seconds`);
        if (r.first_error) out.push(`first error: ${r.first_error}`);
        return `<span class="wrap">${esc(TP.sentence(out.join('; ')))}</span>`;
    }
    // Rows and the one row's counter, as the database counts them afterwards.
    const adds = (r) => (r.rows_wrong.length || r.counter_wrong.length
        ? TP.state('fail', `Wrong for ${[...new Set([...r.rows_wrong, ...r.counter_wrong])].join(', ')}`) : TP.state('pass', 'Adds up'));

    function result(r) {
        if (!r.rows?.length) return TP.outcome(r.dropped && r.status === 'pass' ? { status: 'pass', reason: 'The table is removed' } : r);
        const line = (x) => [`<b>${SHORT[x.op]}</b>`, `${TP.engineName[x.engine]}${x.tenants > 1 ? ` <span class="soft">(${num(x.tenants, 0)} tenants)</span>` : ''}`, num(x.count, 0), num(x.ops_per_sec), num(x.latency_ms?.p50), num(x.latency_ms?.p95), num(x.latency_ms?.p99), num(x.latency_ms?.max), num(x.gave_up, 0), num(x.errors, 0), num(x.wrong_tenant, 0), adds(x), notes(x, r.seconds)];
        const waits = r.connections && r.c > r.connections ? ` Each tenant has at most ${TP.plural(r.connections, 'connection')} (<code>TENANCY_PRO_POOL_MAX_CONNECTIONS</code>), so with ${num(r.c, 0)} at the same time the others wait for one, and that waiting is part of the time.` : '';
        return `${TP.outcome({ ...r, reason: r.status === 'pass' ? 'Every change is accounted for, and no row of another tenant was read' : '' })}
            ${TP.table(['Operation', 'Database', '>Done', '>Per second', '>Median ms', '>p95 ms', '>p99 ms', '>Slowest ms', '>Gave up', '>Errors', '>Wrong tenant', 'Rows and changes', 'Notes'], r.rows.map(line))}
            <p class="soft small">Started with ${num(r.start_rows, 0)} rows in each table. "Gave up" is an operation the database refused because another one held the lock too long: SQLite lets one writer in at a time and waits 5 seconds. Nothing was changed by it.${waits} ${r.dropped ? 'The tables are removed.' : 'The tables are kept for the next run.'}</p>`;
    }

    const run = (works, label) => TP.runJob({
        label, path: 'rows', status: '#rows-status', result: '#rows-result', show: result,
        params: { tenant: $('#rows-tenant').value, rows: $('#rows-fill').value, c: $('#rows-c').value, seconds: $('#rows-seconds').value, ops: works.join(','), keep: $('#rows-keep').checked ? 1 : 0 },
        progress: (p) => (p.now === 'fill' ? (p.wanted ? `Adding rows: ${num(p.rows, 0)} of ${num(p.wanted, 0)}.` : 'Preparing the tables.') : p.now ? `${SHORT[p.now]}, ${p.step} of ${p.steps}.` : 'Starting.'),
    });

    TP.ready.push(() => {
        const engines = Object.entries(TP.engineName).filter(([e]) => TP.tenants.some((t) => t.engine === e));
        $('#rows-tenant').innerHTML = engines.map(([e, name]) => { const own = TP.tenants.filter((t) => t.engine === e); return `<optgroup label="${name}">${own.map((t) => `<option value="${esc(t.id)}">${esc(t.id)}</option>`).join('')}</optgroup>`; }).join('') + '<option value="all">All tenants together</option>';
        $('#rows-ops').insertAdjacentHTML('beforeend', WORK.map(([key, label]) => `<label class="inline"><input type="checkbox" value="${key}" checked>${label}</label>`).join(''));
        if (!TP.env.demo) for (const o of $('#rows-fill').options) o.disabled = Number(o.value) > 1000;
        $('#rows-run').onclick = () => {
            const works = [...document.querySelectorAll('#rows-ops input:checked')].map((i) => i.value);
            if (!works.length) { $('#rows-status').textContent = 'Choose at least one operation.'; return; }
            run(works, 'Working on the table');
        };
        $('#rows-drop').onclick = () => run([], 'Removing the table');
    });
})();
