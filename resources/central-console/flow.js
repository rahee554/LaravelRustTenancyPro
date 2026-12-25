// The traffic view. Every tenant request in the server's ring buffer (/api/flow) becomes a
// dot on its tenant's lane and crosses the stages it really reached. Time inside a stage follows
// the measured time; the whole trip is stretched (log of the server time) so fast requests stay
// visible. It runs only while the view is open and the tab is visible.
'use strict';

(() => {
    const { $, esc, num } = TP;
    const STAGES = ['Find the tenant', 'Get a connection', 'Run the handler', 'Answer'];
    const MAX_DOTS = 2500, DELAY = 600, POLL_MS = 150, NONE = '(no tenant)', LABEL = 104;
    const S = (TP.flowStats = { since: 0, offset: null, dots: [], fps: 0, records: 0, skipped: 0, dropped: 0, paused: false, primed: false, totals: {}, totalsAt: 0, inFlight: {}, rates: {}, perLane: [] });
    const latencies = new Map(), history = [];
    let canvas, ctx, W = 0, H = 0, lanes = [], laneOf = new Map(), heat = [], ink = {}, frames = 0, fpsAt = 0, last = 0, raf = 0, pollTimer = 0, open = false;

    const colours = () => {
        ink = Object.fromEntries(['ink', 'soft', 'line', 'surface', 'fail', 'run', 'heat', 'plate', 'text'].map((k) => [k, TP.css(`--${k}`)]));
        lanes.forEach((l) => (l.color = TP.css(`--engine-${l.engine}`)));
    };

    function layout() {
        const dpr = window.devicePixelRatio || 1;
        W = canvas.clientWidth; H = canvas.clientHeight;
        canvas.width = Math.round(W * dpr); canvas.height = Math.round(H * dpr);
        ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
        lanes = [...TP.tenants.map((t) => ({ id: t.id, engine: t.engine })), { id: NONE, engine: 'none' }];
        laneOf = new Map(lanes.map((l, i) => [l.id, i]));
        heat = lanes.map(() => [0, 0, 0, 0]);
        colours();
    }

    function admit(r, now) {
        S.records++;
        const id = r.tenant || NONE, lane = laneOf.get(id) ?? lanes.length - 1;
        const seen = latencies.get(id) ?? latencies.set(id, []).get(id);
        seen.push(r.ms); if (seen.length > 300) seen.shift();
        r.stages.forEach((ms, k) => { if (ms != null) heat[lane][k]++; });
        // Every lane keeps a fair share of the dots.
        if (S.dots.length >= MAX_DOTS || (S.perLane[lane] ?? 0) >= Math.max(30, MAX_DOTS / lanes.length)) { S.skipped++; return; }
        S.perLane[lane] = (S.perLane[lane] ?? 0) + 1;
        const reached = r.stages.filter((v) => v != null).length || 1;
        const times = r.stages.slice(0, reached).map((v) => Math.max(v ?? 0, r.ms * 0.06, 0.001));
        const total = times.reduce((a, b) => a + b, 0);
        let sum = 0;
        S.dots.push({
            lane, reached, outcome: r.outcome, jitter: (Math.random() - 0.5) * 0.5, cum: times.map((t) => (sum += t) / total),
            born: Math.max(now + Math.random() * 120, S.offset + r.at_ms - r.ms + DELAY),
            life: Math.min(3200, 520 + 230 * Math.log2(1 + r.ms)) * (reached / 4 + 0.25),
        });
    }

    function xAt(dot, f, x0, stage) {
        let i = 0;
        while (i < dot.cum.length - 1 && f > dot.cum[i]) i++;
        const start = i ? dot.cum[i - 1] : 0;
        return x0 + (i + (f - start) / (dot.cum[i] - start || 1)) * stage;
    }

    function draw(ts) {
        raf = requestAnimationFrame(draw);
        const dt = last ? ts - last : 16; last = ts; frames++;
        if (ts - fpsAt >= 500) { S.fps = (frames * 1000) / (ts - fpsAt); frames = 0; fpsAt = ts; }
        if (canvas.clientWidth !== W || canvas.clientHeight !== H) layout();
        const top = 34, laneH = (H - top) / lanes.length, stage = (W - LABEL - 12) / 4, decay = Math.exp(-dt / 1500), hottest = Math.max(30, ...heat.flat());
        ctx.clearRect(0, 0, W, H);
        ctx.textBaseline = 'middle';
        lanes.forEach((l, i) => {
            const y = top + i * laneH;
            heat[i].forEach((v, k) => {
                heat[i][k] = v * decay;
                if (v > 0.05) { ctx.fillStyle = `rgba(${ink.heat}, ${(0.28 * v) / hottest})`; ctx.fillRect(LABEL + k * stage, y + 1, stage, laneH - 2); }
            });
            ctx.fillStyle = l.color; ctx.fillRect(0, y + 1, 4, Math.max(1, laneH - 2));
            if (laneH >= 11) { ctx.fillStyle = ink.ink; ctx.font = `${Math.min(15, laneH - 1)}px ${ink.plate}`; ctx.textAlign = 'left'; ctx.fillText(l.id, 12, y + laneH / 2); }
        });
        ctx.lineWidth = 1; ctx.strokeStyle = ink.line; ctx.fillStyle = ink.soft; ctx.font = `13px ${ink.text}`; ctx.textAlign = 'left';
        for (let k = 0; k <= 4; k++) { const x = Math.round(LABEL + k * stage) + 0.5; ctx.beginPath(); ctx.moveTo(x, top - 6); ctx.lineTo(x, H); ctx.stroke(); }
        const short = stage < 118;
        STAGES.forEach((s, k) => ctx.fillText(short ? ['Find', 'Connect', 'Run', 'Answer'][k] : s, LABEL + k * stage + 6, 13));
        const now = performance.now(), r = Math.max(1.6, Math.min(4.5, laneH * 0.2));
        S.dots = S.dots.filter((d) => now < d.born + d.life + 450);
        S.perLane = new Array(lanes.length).fill(0);
        for (const d of S.dots) {
            S.perLane[d.lane]++;
            const t = (now - d.born) / d.life;
            if (t < 0) continue;
            const y = top + (d.lane + 0.5 + d.jitter * (laneH > 6 ? 1 : 0)) * laneH, bad = d.outcome === 'error' ? ink.fail : d.outcome === 'slow' ? ink.run : ink.ink;
            if (t < 1) {
                const x = xAt(d, t, LABEL, stage);
                ctx.strokeStyle = ctx.fillStyle = lanes[d.lane].color;
                ctx.globalAlpha = 0.35; ctx.lineWidth = r; ctx.beginPath(); ctx.moveTo(xAt(d, Math.max(0, t - 0.06), LABEL, stage), y); ctx.lineTo(x, y); ctx.stroke();
                ctx.globalAlpha = 1; ctx.beginPath(); ctx.arc(x, y, r, 0, 6.283); ctx.fill();
            } else if (d.outcome !== 'ok') {
                // Only an ending worth noticing leaves a mark: a ring when slow, a cross when it was
                // refused (ink) or failed (red).
                const x = LABEL + d.reached * stage - 4, k = (now - d.born - d.life) / 450, s = r + 1.5;
                ctx.globalAlpha = 1 - k; ctx.strokeStyle = bad; ctx.lineWidth = 2; ctx.beginPath();
                if (d.outcome === 'slow') ctx.arc(x, y, s + k * 6, 0, 6.283);
                else { ctx.moveTo(x - s, y - s); ctx.lineTo(x + s, y + s); ctx.moveTo(x + s, y - s); ctx.lineTo(x - s, y + s); }
                ctx.stroke(); ctx.globalAlpha = 1;
            }
        }
    }

    const percentile = (xs, q) => { if (!xs?.length) return null; const s = [...xs].sort((a, b) => a - b); return s[Math.max(0, Math.ceil(q * s.length) - 1)]; };

    function renderTable() {
        const live = new Map((TP.lastLive?.tenants ?? []).map((t) => [t.tenant, t])), hostOf = new Map(TP.tenants.map((t) => [t.id, t.host]));
        let rate = 0, total = 0;
        const rows = lanes.map((l) => {
            const t = S.totals[l.id], lv = live.get(l.id), seen = latencies.get(l.id);
            if (!t && l.id === NONE) return '';
            rate += S.rates[l.id] ?? 0; total += t?.total ?? 0;
            return `<tr><td><span class="dot" data-color="${esc(l.color)}"></span> <b>${esc(l.id)}</b></td><td>${lv ? `<code>${esc(lv.connection)}</code>` : 'None'}</td><td class="n">${lv ? (lv.pool_open ? `${num(lv.pool_leases, 0)} of ${num(lv.pool_max_connections, 0)}` : 'closed') : '-'}</td><td class="n">${num(S.inFlight[hostOf.get(l.id)] ?? 0, 0)}</td><td class="n">${num(S.rates[l.id] ?? 0, 0)}</td>`
                + `<td class="n">${num(percentile(seen, 0.5))}</td><td class="n">${num(percentile(seen, 0.99))}</td><td class="n">${num(t?.total ?? 0, 0)}</td><td class="n">${num(t?.slow ?? 0, 0)}</td><td class="n">${num(t?.error ?? 0, 0)}</td><td class="n">${num(t?.refused ?? 0, 0)}</td></tr>`;
        }).join('');
        TP.setHtml($('#flow-table tbody'), rows);
        const hidden = S.skipped + S.dropped;
        $('#flow-meta').textContent = S.paused ? 'Paused. The table keeps its last numbers.'
            : `${TP.plural(Math.round(rate), 'request')} a second now, ${num(total, 0)} since the server started, drawn at ${num(S.fps, 0)} frames a second.${hidden ? ` ${num(hidden, 0)} requests were counted but not drawn, to keep this smooth.` : ''}`;
    }

    async function poll() {
        pollTimer = 0;
        try {
            const reply = await TP.get('flow', { since: S.since });
            const now = performance.now(), dt = S.totalsAt ? (now - S.totalsAt) / 1000 : 0;
            S.offset = S.offset == null ? now - reply.now_ms : Math.max(S.offset, now - reply.now_ms - 50);
            S.since = reply.last_seq;
            for (const [id, t] of Object.entries(reply.totals ?? {})) if (dt > 0) S.rates[id] = 0.6 * (S.rates[id] ?? 0) + (0.4 * (t.total - (S.totals[id]?.total ?? t.total))) / dt;
            S.totals = reply.totals ?? {}; S.totalsAt = now; S.inFlight = reply.in_flight ?? {};
            // The first answer after a pause is old traffic: count from there instead of replaying it.
            if (S.primed) { S.dropped += reply.dropped; reply.records.forEach((r) => admit(r, now)); }
            S.primed = true;
        } catch (error) {
            $('#flow-meta').textContent = `No traffic data: ${error.message ?? error}`;
        }
        if (raf) pollTimer = setTimeout(poll, POLL_MS);
    }

    function sync() {
        const on = open && !S.paused && !document.hidden;
        if (on && !raf) { last = 0; frames = 0; fpsAt = performance.now(); S.primed = false; S.totalsAt = 0; layout(); raf = requestAnimationFrame(draw); if (!pollTimer) poll(); }
        if (!on && raf) { cancelAnimationFrame(raf); raf = 0; clearTimeout(pollTimer); pollTimer = 0; }
        if (open) renderTable();
    }

    TP.onLive.push((live) => {
        history.push({ at: Date.now(), y: live.tenants.reduce((s, t) => s + t.in_flight, 0) });
        while (history.length && Date.now() - history[0].at > 60_000) history.shift();
        if (!open) return;
        TP.lineChart($('#inflight'), history, (p) => `${TP.plural(p.y, 'request')} in flight, ${Math.round((Date.now() - p.at) / 1000)} s ago`);
        const p = live.pool, known = live.registry;
        if (!p) { $('#pool-line').textContent = 'The application registered no connection limits to show.'; return; }
        $('#pool-line').textContent = `${TP.plural(p.open_pools, 'pool')} open of at most ${num(p.max_active_pools, 0)}, holding ${num(p.reserved_connections, 0)} of ${num(p.max_total_connections, 0)} allowed connections.${known ? ` The registry cache knows ${TP.plural(known.entries, 'tenant')} and ${TP.plural(known.negative_entries, 'unknown host')}.` : ''}`;
    });
    TP.onView.push((view) => { open = view === 'traffic'; sync(); });
    TP.onTheme.push(() => { if (canvas) { colours(); if (open) renderTable(); } });

    TP.ready.push(() => {
        canvas = $('#flow-canvas'); ctx = canvas.getContext('2d');
        const key = Object.entries(TP.engineName).filter(([e]) => TP.tenants.some((t) => t.engine === e));
        $('#flow-legend').innerHTML = key.map(([e, name]) => `<li><span class="dot" data-color="var(--engine-${e})"></span>${name}</li>`).join('')
            + '<li>Ring: slower than 250 ms</li><li>Cross: refused, or red for an error</li>';
        // Someone who asked for less motion starts with the numbers only.
        S.paused = matchMedia('(prefers-reduced-motion: reduce)').matches;
        const label = () => { $('#flow-toggle').textContent = S.paused ? 'Play' : 'Pause'; $('#flow-toggle').setAttribute('aria-pressed', String(S.paused)); };
        $('#flow-toggle').onclick = () => { S.paused = !S.paused; label(); sync(); };
        document.addEventListener('visibilitychange', sync);
        label(); layout();
        setInterval(() => open && !document.hidden && !S.paused && renderTable(), 300);
    });
})();
