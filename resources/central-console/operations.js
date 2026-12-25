// The operations view: every tenant's status, and maintenance, backup, restore, migration, status
// and deletion of one tenant. What the page may do is decided on the server; the page only shows
// it, with the command for everything it may not do.
'use strict';

(() => {
    const { $, esc, num, rich } = TP;
    let list = null, open = null, detail = null, working = false;

    const LABELS = {
        'maintenance-on': 'Start maintenance', 'maintenance-off': 'End maintenance', backup: 'Back up now',
        restore: 'Restore a backup', activate: 'Activate', suspend: 'Suspend', migrate: 'Run pending migrations',
        'schedule-deletion': 'Schedule deletion', 'cancel-deletion': 'Cancel deletion',
    };
    const when = (seconds) => (seconds ? new Date(seconds * 1000).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' }) : '-');
    const bytes = (n) => (n == null ? 'not known' : n < 1024 ? `${n} bytes` : n < 1048576 ? `${num(n / 1024, 0)} KB` : `${num(n / 1048576, 1)} MB`);
    const status = (t) => (t.maintenance || list.all ? 'In maintenance' : TP.sentence(t.status));
    const say = (state, text) => TP.setHtml($('#operations-said'), text ? `${TP.state(state, state === 'running' ? 'Working' : state === 'pass' ? 'Done' : undefined)} <span>${rich(text)}</span>` : '');

    function table() {
        const rows = list.tenants.map((t) => `<tr${t.id === open ? ' aria-current="true"' : ''}><td><button type="button" class="linkish" data-open="${esc(t.id)}">${esc(t.id)}</button></td><td>${TP.engineName[t.engine]}</td><td>${esc(status(t))}</td><td>${t.last_backup ? esc(when(t.last_backup.made_at)) : 'None'}</td><td>${t.delete_after ? `After ${esc(when(t.delete_after))}` : 'Not scheduled'}</td></tr>`);
        TP.setHtml($('#operations-table'), `<thead><tr><th>Tenant</th><th>Database</th><th>Status</th><th>Last backup</th><th>Deletion</th></tr></thead><tbody>${rows.join('') || '<tr><td colspan="5" class="none">There are no tenants.</td></tr>'}</tbody>`);
        $('#operations-note').textContent = list.demo
            ? 'Select a tenant to back it up, restore it or change its status. These tenants were made by the demo.'
            : list.allowed ? 'Select a tenant to back it up or change its status. Restoring and deleting are commands.'
                : 'This page may only look. Select a tenant to see the commands.';
        if (list.problems.length) say('fail', list.problems.join(' '));
    }

    const button = (act, label) => {
        const it = detail.acts[act];
        return it.refused ? '' : `<button type="button" class="act" data-act="${act}">${label ?? LABELS[act]}</button>`;
    };

    function one() {
        const box = $('#operations-one');
        box.hidden = !detail;
        if (!detail) return;
        const t = list.tenants.find((x) => x.id === detail.id);
        const pending = detail.pending_migrations;
        const refused = Object.entries(detail.acts).filter(([, a]) => a.refused);
        const active = t.status === 'active';
        const facts = [
            ['Status', esc(status(t))], ['Database', `${TP.engineName[t.engine]}, ${esc(bytes(detail.bytes))}`],
            ['Pending migrations', pending ? (pending.length ? esc(pending.join(', ')) : 'None') : `Not known: ${rich(detail.pending_problem)}`],
            ['Deletion', t.delete_after ? `May be deleted after ${esc(when(t.delete_after))}, by <code>${esc(detail.purge_command)}</code>` : 'Not scheduled'],
        ];
        if (t.maintenance) facts.splice(1, 0, ['Maintenance', `Since ${esc(when(t.maintenance.since))}${t.maintenance.message ? `: ${esc(t.maintenance.message)}` : ''}`]);
        const restore = !detail.acts.restore.refused;
        const backups = detail.backups.length
            ? TP.table(['Backup', 'Made', '>Size', ...(restore ? [''] : [])], detail.backups.map((b) => [`<code>${esc(b.file)}</code>`, esc(when(b.made_at)), esc(bytes(b.bytes)), ...(restore ? [`<button type="button" class="pick" data-file="${esc(b.file)}">Restore</button>`] : [])]))
            : `<p class="soft">${detail.backups_problem ? rich(detail.backups_problem) : 'No backups yet.'}</p>`;
        box.innerHTML = `<div class="head"><h2>${esc(t.id)}</h2><div class="controls"><button type="button" id="operations-close">Close</button></div></div>
            <dl class="facts">${facts.map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join('')}</dl>
            <div class="controls">${button('backup')}${pending?.length ? button('migrate') : ''}${active ? button('suspend') : button('activate')}${t.delete_after ? button('cancel-deletion') : ''}${t.maintenance ? button('maintenance-off') : ''}</div>
            ${t.maintenance || detail.acts['maintenance-on'].refused ? '' : `<form id="operations-maintenance"><h3>Maintenance</h3><p class="soft">Its pages answer with this message. Other tenants are not affected.</p><div class="controls"><label>Message<input name="message" maxlength="500" size="34" value="Back in a few minutes"></label><label>Try again after, seconds<input name="retry_after" type="number" min="1" max="604800" value="60"></label><button type="submit">${LABELS['maintenance-on']}</button></div></form>`}
            <h3>Backups</h3>${backups}
            ${restore ? `<form id="operations-restore" hidden><p>Restoring puts <code id="restore-file"></code> in the place of the data the tenant has now. That data is backed up first.</p><div class="controls"><label>Type ${esc(t.id)} to confirm<input name="confirm" autocomplete="off" spellcheck="false" required></label><button type="submit">Restore</button></div></form>` : ''}
            ${detail.acts['schedule-deletion'].refused || t.delete_after ? '' : `<form id="operations-delete"><h3>Deletion</h3><p class="soft">${active ? 'Suspend the tenant first. ' : ''}Marks the tenant for deletion after 30 days. This page never deletes: <code>${esc(detail.purge_command)}</code> does, after that time.</p><div class="controls"><label>Type ${esc(t.id)} to confirm<input name="confirm" autocomplete="off" spellcheck="false" required ${active ? 'disabled' : ''}></label><button type="submit" ${active ? 'disabled' : ''}>${LABELS['schedule-deletion']}</button></div></form>`}
            ${refused.length ? `<h3>Commands</h3><p class="soft">${rich([...new Set(refused.map(([, a]) => TP.sentence(a.refused)))].join('. '))}.</p>${TP.table(['To do this', 'Run'], refused.map(([name, a]) => [LABELS[name], `<code>${esc(a.command)}</code>`]))}` : ''}`;
    }

    function wide() {
        const box = $('#operations-all');
        if (!list.allowed) {
            box.innerHTML = '<h2>All tenants at once</h2><p class="soft">Commands: <code>tenant:maintenance on --all --confirm=all</code> and <code>tenant:maintenance off --all</code>.</p>';
            return;
        }
        const row = (scope, title, about, state) => `<form class="wide" data-scope="${scope}"><h3>${title}</h3><p class="soft">${about}</p>${state
            ? `<div class="controls"><span>In maintenance since ${esc(when(state.since))}${state.message ? `: ${esc(state.message)}` : ''}</span><button type="submit" data-off>End maintenance</button></div>`
            : `<div class="controls"><label>Message<input name="message" maxlength="500" size="34" value="Back in a few minutes"></label><label>Type ${scope} to confirm<input name="confirm" autocomplete="off" spellcheck="false" required></label><button type="submit">Start maintenance</button></div>`}</form>`;
        box.innerHTML = `<h2>Everything at once</h2>
            ${row('all', 'All tenants', 'Every tenant answers with the message. The other tests cannot run until it ends.', list.all)}
            ${row('central', 'The central application', 'Only pages behind the crate\'s <code>CentralMaintenance</code> middleware answer with the message. Tenants are not affected.', list.central)}`;
    }

    async function read() {
        try {
            list = await TP.get('operations');
            detail = open ? await TP.get('operations/tenant', { tenant: open }) : null;
        } catch (error) {
            say('fail', `The tenants could not be read. ${error.message ?? error}`);
            return;
        }
        table(); one(); wide(); lock();
    }
    const lock = () => document.querySelectorAll('#view-operations :is(button, input):not([data-open])').forEach((el) => {
        if (working) { el.dataset.was ??= String(el.disabled); el.disabled = true; } else if (el.dataset.was) { el.disabled = el.dataset.was === 'true'; delete el.dataset.was; }
    });

    async function act(action, params, doing) {
        if (working) return;
        working = true; lock();
        say('running', doing);
        try {
            const row = await TP.job('operate', { action, ...params });
            const said = row.said ?? row.reason ?? (row.failures ?? []).join(' ');
            working = false;
            await read();
            say(row.status, said);
        } catch (error) {
            working = false; lock();
            say('fail', String(error.message ?? error));
        }
    }

    $('#operations-refresh').onclick = read;
    $('#operations-table').onclick = async (e) => {
        const id = e.target.closest('[data-open]')?.dataset.open;
        if (!id) return;
        open = id; say('', '');
        await read();
        $('#operations-one').focus({ preventScroll: true });
        $('#operations-one').scrollIntoView({ block: 'nearest' });
    };
    const one_ = $('#operations-one');
    one_.onclick = (e) => {
        if (e.target.closest('#operations-close')) { const was = open; open = detail = null; one(); table(); $(`[data-open="${CSS.escape(was)}"]`)?.focus(); return; }
        const pick = e.target.closest('.pick');
        if (pick) {
            const form = $('#operations-restore');
            form.hidden = false; form.dataset.file = pick.dataset.file;
            $('#restore-file').textContent = pick.dataset.file;
            form.elements.confirm.focus();
            return;
        }
        const name = e.target.closest('.act')?.dataset.act;
        if (name) act(name, { tenant: detail.id }, `${LABELS[name]}: ${detail.id}.`);
    };
    one_.onsubmit = (e) => {
        e.preventDefault();
        const form = e.target, params = { tenant: detail.id, ...Object.fromEntries(new FormData(form)) };
        if (form.id === 'operations-maintenance') act('maintenance-on', params, `Starting maintenance of ${detail.id}.`);
        if (form.id === 'operations-restore') act('restore', { ...params, file: form.dataset.file }, `Restoring ${detail.id}.`);
        if (form.id === 'operations-delete') act('schedule-deletion', params, `Scheduling ${detail.id} for deletion.`);
    };
    $('#operations-all').onsubmit = (e) => {
        e.preventDefault();
        const form = e.target, scope = form.dataset.scope, off = form.querySelector('[data-off]');
        act(off ? 'maintenance-off' : 'maintenance-on', { scope, ...Object.fromEntries(new FormData(form)) }, off ? 'Ending maintenance.' : 'Starting maintenance.');
    };
    TP.onView.push((name) => { if (name === 'operations') read(); });
})();
