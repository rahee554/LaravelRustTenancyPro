// Starts the page: theme, buttons, repeating the quick checks, the events list and the live poll.
'use strict';

(() => {
    const { $, esc, num } = TP;
    const QUICK = ['identity', 'isolation', 'cache:memory', 'homepage'];
    let timer = null, until = 0;
    TP.watching = () => Boolean(timer);

    function setTheme(name) {
        document.documentElement.dataset.theme = name;
        try { localStorage.setItem('tp-theme', name); } catch { /* private window */ }
        TP.onTheme.forEach((fn) => fn(name));
    }

    function stopWatch() {
        clearTimeout(timer);
        timer = null;
        $('.repeat').removeAttribute('data-on');
        $('#watch').setAttribute('aria-pressed', 'false');
        $('#watch').textContent = 'Start repeating';
        $('#watch-label').textContent = 'Repeat the quick checks';
        $('#stop').disabled = !TP.busy;
    }
    async function cycle() {
        if (Date.now() > until) return stopWatch();
        if (!TP.busy) await TP.run(TP.columns.filter((c) => QUICK.includes(c.key)), TP.tenants, true);
        if (timer) timer = setTimeout(cycle, Number($('#watch-every').value));
    }
    function toggleWatch() {
        if (timer) return stopWatch();
        until = Date.now() + Number($('#watch-limit').value);
        $('.repeat').setAttribute('data-on', '');
        $('#watch').setAttribute('aria-pressed', 'true');
        $('#watch').textContent = 'Stop repeating';
        $('#watch-label').textContent = `Repeating until ${new Date(until).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`;
        timer = setTimeout(cycle, 10);
        $('#stop').disabled = false;
    }

    function renderEvents(events) {
        if (document.body.dataset.view !== 'events') return;
        const only = $('#events-failed').checked;
        const state = (e) => (e.pass === true ? 'pass' : e.pass === false ? 'fail' : 'not_tested');
        const rows = events.filter((e) => !only || e.pass === false).map((e) => `<tr><td class="n">${num(e.at_ms / 1000, 1)}</td><td>${TP.state(state(e))}</td><td>${esc(e.tenant)}</td><td>${esc(e.check)}</td><td class="n">${num(e.ms)}</td><td class="wrap">${esc(e.detail)}</td></tr>`);
        TP.setHtml($('#events tbody'), rows.join('') || `<tr><td colspan="6" class="none">${only ? 'No failures in the last 120 checks.' : 'No checks yet. Run a test to fill this list.'}</td></tr>`);
    }

    async function poll() {
        let wait = 500;
        if (!document.hidden) {
            try {
                const live = await TP.get('live');
                TP.lastLive = live;
                TP.renderBoard(live);
                TP.renderVerdict();
                renderEvents(live.events);
                TP.onLive.forEach((fn) => fn(live));
            } catch (error) {
                const out = error.name === 'SignedOut';
                TP.say('fail', out ? 'You are signed out' : 'The test server is not answering', `${error.message ?? error}.${out ? '' : ' This page keeps trying.'}`);
                if (out) wait = 5000;
            }
        }
        setTimeout(poll, wait);
    }

    async function runEverything() {
        await TP.run(TP.columns);
        if (!TP.controller.signal.aborted) await TP.runWorkers();
    }

    async function boot() {
        $('#theme').onclick = () => setTheme(document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark');
        $('#start').onclick = runEverything;
        $('#stop').onclick = () => { TP.controller?.abort(); stopWatch(); };
        $('#reset').onclick = async () => { TP.results = {}; TP.workers = null; TP.renderWorkers(); TP.renderMatrix(); await TP.post('reset'); TP.select(null, null); };
        $('#watch').onclick = toggleWatch;
        $('#events-failed').onchange = () => renderEvents(TP.lastLive?.events ?? []);
        $('#failures').onclick = (e) => { const b = e.target.closest('button'); if (b) { location.hash = '#results'; TP.select(b.dataset.tenant, b.dataset.key, true); } };
        window.addEventListener('hashchange', TP.showView);
        try {
            [TP.env, TP.closed] = await Promise.all([TP.get('tenants'), TP.get('fail-closed')]);
        } catch (error) {
            TP.say('fail', 'The test server is not answering', `${error.message ?? error}. Start the application, then reload this page.`);
            return;
        }
        TP.tenants = TP.env.tenants;
        TP.buildBoard();
        TP.select(null, null);
        TP.ready.forEach((fn) => fn());
        TP.setBusy('');
        TP.showView();
        poll();
    }
    boot();
})();
