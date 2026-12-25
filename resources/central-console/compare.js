// The comparisons the server measures: databases side by side, cache stores with and without
// Redis, and the real queue workers.
'use strict';

(() => {
    const { $, esc, num } = TP;
    const modes = [['read', 'Reads'], ['write', 'Saves'], ['mixed', 'Both']];
    const questions = [
        ['opens_other_tenant', "Can a tenant's login open another tenant's database?"], ['own_login', 'Does each tenant have a login of its own?'],
        ['encrypted_connection', 'Is the connection encrypted?'], ['sees_central_tables', 'Can a tenant see the central tables?'],
    ];
    // Whether an answer is the one you want: green or red carries meaning only here.
    const good = { opens_other_tenant: 'no', own_login: 'yes', encrypted_connection: 'yes', sees_central_tables: 'no' };

    const speed = (m, digits) => {
        if (!m?.measured) return ['not measured', '-', '-', num(m?.errors ?? 0, 0)];
        const l = m.latency_ms;
        return [`${num(m.ops_per_sec, digits)}${m.stopped_early ? `<br><span class="soft small">stopped after ${num(m.done, 0)} of ${num(m.requested, 0)}</span>` : ''}`, num(l.p50), num(l.p99), num(m.errors + m.wrong_tenant, 0)];
    };
    const server = (e) => `<b>${esc(TP.sentence(e.driver ?? e.engine))}</b><br><span class="soft small">${esc(e.version ?? '')}</span>`;

    function answer(name, e) {
        const fact = e.facts?.[name];
        if (!fact) return '-';
        // SQLite has no logins at all, which is not a fault.
        const none = fact.answer === 'not tested' || (name === 'own_login' && e.engine === 'sqlite');
        const state = none ? 'not_tested' : fact.answer === good[name] ? 'pass' : 'fail';
        return `${TP.state(state, TP.sentence(fact.answer))}${fact.detail ? `<br><span class="soft small">${TP.rich(fact.detail)}</span>` : ''}`;
    }

    function enginesResult(r) {
        if (!r.engines) return TP.outcome(r);
        const missing = r.missing.map((m) => `${TP.engineName[m.engine]}: ${esc(m.reason)}.`).join(' ');
        const known = questions.filter(([key]) => r.engines.some((e) => e.facts?.[key]));
        return `${TP.outcome(r)}${r.verdict.map((t) => `<p>${esc(t)}</p>`).join('')}
            <p class="note">Speed depends on the disk and on where each server runs: a server in a container is slower than one on this computer. A save is slower the more safely it is written, so compare saves only together with the settings beside them.</p>
            <h3>Speed</h3>${TP.table(['Database', 'Work', '>Per second', '>Median ms', '>p99 ms', '>Errors', 'How safely a save is written'], r.engines.flatMap((e) => modes.map(([mode, label], i) => [i ? '' : server(e), label, ...speed(e.speed[mode], mode === 'read' ? 0 : 1), i ? '' : (e.durability ?? []).map((d) => `<code>${esc(d.name)}</code> ${esc(d.value)}`).join('<br>') || esc(e.speed_skipped ?? 'not measured')])))}
            <h3>Keeping tenants apart</h3>${TP.table(['Question', ...r.engines.map((e) => TP.engineName[e.engine])], known.map(([key, text]) => [`<span class="wrap">${text}</span>`, ...r.engines.map((e) => `<div class="fact">${answer(key, e)}</div>`)]))}
            ${missing ? `<p class="soft">Not compared. ${missing}</p>` : ''}`;
    }

    function storesResult(r) {
        if (!r.stores) return TP.outcome(r);
        const rows = r.stores.map((s) => {
            const name = `<b>${esc(TP.sentence(s.kind))}</b>`;
            if (s.skipped) return [name, TP.state('not_tested', 'Not run'), '-', '-', '-', '-', `<span class="wrap">${TP.rich(s.skipped)}</span>`];
            const l = s.latency_ms;
            return [name, TP.state(s.passed ? 'pass' : 'fail'), num(s.ops_per_sec, 0), num(l?.p50, 3), num(l?.p99, 3), num(s.errors ?? 0, 0), `${s.isolated ? 'Tenants kept apart' : 'NOT kept apart'}${s.first_error ? `. ${esc(s.first_error)}` : ''}${s.note ? `. ${esc(s.note)}` : ''}`];
        });
        return `<p><b>${esc(r.verdict)}</b></p>${TP.table(['Store', 'Result', '>Per second', '>Median ms', '>p99 ms', '>Errors', 'Notes'], rows)}
            <p class="soft small">Memory lives inside this one server process: it is fast, but a second server does not see it and a restart empties it. Redis and the database are shared by all servers.</p>`;
    }

    TP.workers = null;
    TP.renderWorkers = () => {
        const r = TP.workers, box = $('#workers-result');
        if (!r) { box.innerHTML = ''; return; }
        const list = (r.connections ?? []).map((c) => {
            const name = `<h3>${esc(TP.sentence(c.kind))} queue</h3>`;
            if (c.skipped) return `<div>${name}<p class="line">${TP.state('not_tested')}</p><p>${TP.rich(c.skipped)}.</p></div>`;
            return `<div>${name}<p class="line">${TP.state(c.pass ? 'pass' : 'fail', c.pass ? `${num(c.ran, 0)} jobs ran, ${num(c.seconds, 1)} seconds` : 'Failed')}</p>${TP.checks(c.checks)}</div>`;
        }).join('');
        const left = (r.left_out ?? []).map((l) => `<p class="soft">${TP.plural(l.tenants, `${TP.engineName[l.engine]} tenant`)} left out: ${esc(l.reason)}.</p>`).join('');
        box.innerHTML = `${list ? '' : TP.outcome(r)}<div class="pair">${list}</div>${left}`;
    };
    TP.runWorkers = async () => {
        TP.setBusy('Running the queue workers');
        try {
            TP.workers = await TP.job('workers', { jobs: TP.field('#workers-jobs'), workers: TP.field('#workers-c') }, { signal: TP.controller.signal });
        } catch (error) {
            TP.workers = error.name === 'AbortError' ? null : { status: 'fail', failures: [String(error.message ?? error)] };
        }
        TP.renderWorkers();
        TP.setBusy('');
    };

    TP.ready.push(() => {
        const options = TP.tenants.map((t) => `<option value="${esc(t.id)}">${esc(t.id)}</option>`).join('');
        $('#stores-tenant').innerHTML = options;
        $('#workers-run').onclick = TP.runWorkers;
        $('#engines-run').onclick = () => TP.runJob({
            label: 'Comparing the databases', path: 'engines', status: '#engines-status', result: '#engines-result', show: enginesResult,
            params: { n: TP.field('#engines-n'), c: TP.field('#engines-c'), rounds: TP.field('#engines-rounds') },
            progress: (p) => (p.round ? `Round ${p.round} of ${p.rounds}: ${TP.engineName[p.now]}, ${{ read: 'reads', write: 'saves', mixed: 'both' }[p.mode]}.` : 'Asking the servers.'),
        });
        $('#stores-run').onclick = () => TP.runJob({
            label: 'Comparing the cache stores', path: 'stores', status: '#stores-status', result: '#stores-result', show: storesResult,
            params: { tenant: $('#stores-tenant').value, n: TP.field('#stores-n'), c: TP.field('#stores-c') },
            progress: (p) => (p.now ? `Measuring ${p.now}.` : 'Starting.'),
        });
    });
})();
