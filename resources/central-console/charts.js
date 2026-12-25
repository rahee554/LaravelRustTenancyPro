// The small chart forms the console uses. Text stays in ink colours; the mark carries the data.
'use strict';

(() => {
    const nice = (max) => { const p = 10 ** Math.floor(Math.log10(Math.max(1, max))); return [1, 2, 5, 10].map((m) => m * p).find((v) => v >= max) ?? max; };

    /** One series over the last minute, with a crosshair and a value under the pointer. */
    TP.lineChart = (box, points, describe) => {
        const w = box.clientWidth, h = 170, left = 44, bottom = 22, now = Date.now();
        if (!w) return;
        const top = nice(Math.max(1, ...points.map((p) => p.y)));
        const x = (p) => left + (w - left - 8) * (1 - Math.min(1, (now - p.at) / 60_000)), y = (v) => 10 + (h - bottom - 10) * (1 - v / top);
        const path = points.map((p, i) => `${i ? 'L' : 'M'}${x(p).toFixed(1)} ${y(p.y).toFixed(1)}`).join('');
        const text = (tx, ty, value, anchor) => `<text x="${tx}" y="${ty}" text-anchor="${anchor}" fill="var(--soft)" font-size="13">${value}</text>`;
        const grid = [...new Set([0, Math.round(top / 2), top])].map((v) => `<line x1="${left}" x2="${w - 8}" y1="${y(v)}" y2="${y(v)}" stroke="var(--${v ? 'line' : 'edge'})"/>${text(left - 8, y(v) + 4, TP.num(v, 0), 'end')}`).join('');
        box.querySelector('svg')?.remove();
        const area = points.length ? `<path d="${path}L${x(points.at(-1)).toFixed(1)} ${y(0)}L${x(points[0]).toFixed(1)} ${y(0)}Z" fill="var(--engine-sqlite)" opacity="0.1"/>` : '';
        box.insertAdjacentHTML('afterbegin', `<svg viewBox="0 0 ${w} ${h}" role="img" aria-label="Requests in flight over the last minute, most ${TP.num(Math.max(0, ...points.map((p) => p.y)), 0)}">${grid}${area}<path d="${path}" fill="none" stroke="var(--engine-sqlite)" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/>${text(left, h - 4, '60 s ago', 'start')}${text(w - 8, h - 4, 'now', 'end')}<line class="cross" y1="10" y2="${y(0)}" stroke="var(--soft)" hidden/></svg>`);
        box.chart = { points, x, describe };
        if (!box.wired) wire(box); else if (box.pointer != null) point(box);
    };

    function point(box) {
        const { points, x, describe } = box.chart, tip = box.querySelector('.tip'), cross = box.querySelector('.cross');
        const near = points.reduce((best, p) => (!best || Math.abs(x(p) - box.pointer) < Math.abs(x(best) - box.pointer) ? p : best), null);
        if (!near) return;
        const px = x(near), half = tip.offsetWidth / 2;
        tip.hidden = false; tip.textContent = describe(near);
        tip.style.left = `${Math.min(box.clientWidth - half, Math.max(half, px))}px`;
        cross.removeAttribute('hidden'); cross.setAttribute('x1', px); cross.setAttribute('x2', px);
    }
    function wire(box) {
        box.wired = true;
        box.insertAdjacentHTML('beforeend', '<div class="tip" hidden></div>');
        box.addEventListener('pointermove', (e) => { box.pointer = e.clientX - box.getBoundingClientRect().left; point(box); });
        box.addEventListener('pointerleave', () => { box.pointer = null; box.querySelector('.tip').hidden = true; box.querySelector('.cross')?.setAttribute('hidden', ''); });
    }

    /** One column per step, with its value on top. */
    TP.columnChart = (box, steps, axis) => {
        const top = Math.max(1e-9, ...steps.map((s) => s.y));
        box.innerHTML = `<div class="columns">${steps.map((s) => `<div>${TP.num(s.y)}<i${s.y ? '' : ' class="zero"'} data-height="${(82 * s.y) / top}"></i></div>`).join('')}</div>`
            + `<div class="columns-axis">${steps.map((s) => `<span>${TP.esc(s.x)}</span>`).join('')}</div><p class="soft small">${TP.esc(axis)}</p>`;
    };

    /** How many operations took how long, from the server's buckets. */
    TP.histogram = (bars) => {
        const top = Math.max(1, ...bars.map((b) => b.count));
        return `<div class="columns">${bars.map((b) => `<div title="${TP.num(b.count, 0)} took ${TP.num(b.from_ms)} to ${TP.num(b.to_ms)} ms"><i${b.count ? '' : ' class="zero"'} data-height="${(94 * b.count) / top}"></i></div>`).join('')}</div>`
            + `<div class="range"><span>${TP.num(bars[0].from_ms)} ms</span><span>${TP.num(bars.at(-1).to_ms)} ms</span></div>`;
    };
})();
