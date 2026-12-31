import { policyResult } from '/web/binResults.js';
// Policies: how long each kind of recording stays before the policy moves it
// to the Recycle Bin (protected ones always stay); the bin can empty itself after some days.

// Per car (Encoding per vehicle) is its sub-tab (Policies | Per car, web/subTabs.js): #/policies/<tab>,
// each the page module it always was, taken down with the page.
import { makeFormReadOnly } from '/web/readOnlyForm.js';
import { pickSubTab, subTabsHtml } from '/web/subTabs.js';
import { emptyLine, firstRunText, ranText, BIN_WAITS, nextRunWords } from '/web/cleanupNotes.js';
import { fillServerClock } from '/web/serverClock.js';
import perCar from './vehicles.js';
import { $, esc, icon, api, current, vehiclePicker, bytes, plural, whenFull, toast, confirmDialog, empty, clockPref } from '../core.js';

const CATS = [['Recent', 'Drives (RecentClips)', 'var(--au-teal)'], ['Sentry', 'Sentry events', 'var(--au-magenta)'], ['Saved', 'Saved clips', 'var(--au-green)'], ['Other', 'Other', 'var(--au-violet)']];

const retention = {
  title: 'Policies',
  kicker: 'Retention',
  icon: 'shield',
  vehicle: true,
  topics: ['inventory'],
  async mount(ctx) {
    const { body, actions } = ctx;
    const admin = (await api('/api/auth/me')).role === 'admin';
    const v = current();
    actions.innerHTML = vehiclePicker();
    if (!v) {
      body.innerHTML = empty('No vehicle yet', 'Add one in Settings first.', `<a class="btn primary" href="#/settings/vehicles/new">${icon('plus')} Add a vehicle</a>`);
      return {};
    }
    let dead = false;
    const url = `/api/vehicles/${encodeURIComponent(v.id)}/policy`;

    function note({ policy, preview }) {
      const el = $('#pol-note', body);
      if (!el) return;
      // (a rule that is off moves nothing by itself: no warning)
      const next = nextRunWords(policy, 'With these settings the next run moves');
      el.className = `note${preview.recordings ? (next.off ? '' : ' warn') : ' ok'}`;
      el.innerHTML = `${preview.recordings ? `${esc(next.text)} ${plural(preview.recordings, 'recording')} (${bytes(preview.bytes)}) to the Recycle Bin.` : preview.known === false ? `The footage could not be read yet, so what would move is not known.${preview.reason ? ` ${esc(preview.reason)}` : ''}` : 'With these settings nothing would move right now.'}${policy.lastTryAt && policy.lastResult?.error ? `<br>The last try, ${esc(whenFull(policy.lastTryAt))}, did not run: ${esc(policy.lastResult.error)}` : policy.lastRunAt ? `<br>Last run ${esc(whenFull(policy.lastRunAt))}: ${policy.lastResult?.error ? esc(policy.lastResult.error) : `${policy.lastResult?.moved ?? 0} moved, ${policy.lastResult?.skipped ?? 0} skipped`}.${policy.lastResult?.binWaits ? BIN_WAITS : ''}` : policy.lastResult?.error ? `<br>The last try did not run: ${esc(policy.lastResult.error)}` : firstRunText(policy) ? `<br>${esc(firstRunText(policy))}` : ''}`;
    }
    function draw({ policy, preview }) {
      body.innerHTML = `<form id="pol" class="stack" novalidate>
        <section class="panel"><div class="panel-head"><h2>Retention for ${esc(v.name)}</h2>
          <label class="check"><input type="checkbox" name="enabled"${policy.enabled ? ' checked' : ''}> Run every day</label></div>
          <p class="lead">Recordings older than the days below move to the Recycle Bin once a day. Protected recordings always stay; nothing is deleted for good unless you set the Recycle Bin to empty itself. Leave a field empty to keep that kind forever.</p>
          <div class="keep-grid" style="margin-top:18px">${CATS.map(([c, label, color]) => `<label class="keep"><span class="row"><span class="cat-dot" style="background:${color};box-shadow:0 0 10px ${color}"></span><b>${esc(label)}</b></span>
            <span class="field">Keep for (days)<input class="input" type="number" inputmode="numeric" min="1" max="3650" name="keep-${c}" value="${policy.keepDays[c] ?? ''}" placeholder="forever"></span></label>`).join('')}</div>
          <div class="form" style="margin-top:16px"><label class="field">Run at (server time)<input class="input" type="time" name="runAt" value="${esc(policy.runAt)}" required><span class="muted small" data-server-clock hidden></span></label>
            <label class="field">Empty the Recycle Bin after (days)<input class="input" type="number" inputmode="numeric" min="1" max="365" name="binDays" value="${policy.binDays ?? ''}" placeholder="never: you empty it"></label>
            <label class="field">Keep the footage under (GB)<input class="input" type="number" inputmode="decimal" min="1" step="any" name="maxGB" value="${policy.maxGB ?? ''}" placeholder="no limit"></label></div>
          <p class="note" id="pol-note" style="margin-top:16px"></p>
          <div class="actions"><button class="btn" type="button" id="run">${icon('play')} Run now</button><button class="btn primary" type="submit">${icon('check')} Save</button></div>
        </section></form>`;
      if (!admin) makeFormReadOnly($('#pol', body));
      note({ policy, preview });
      fillServerClock(body, { h24: () => clockPref.h24 });
    }
    const read = () => {
      const fd = new FormData($('#pol', body));
      return { enabled: fd.get('enabled') === 'on', runAt: String(fd.get('runAt') || ''), keepDays: Object.fromEntries(CATS.map(([c]) => [c, fd.get(`keep-${c}`) ? Number(fd.get(`keep-${c}`)) : null])), binDays: fd.get('binDays') ? Number(fd.get('binDays')) : null, maxGB: fd.get('maxGB') ? Number(fd.get('maxGB')) : null };
    };
    // only what was changed here is sent: a change made on another device meanwhile is never undone
    let was = {};
    const changes = () => {
      const now = read();
      const out = Object.fromEntries(['enabled', 'runAt', 'binDays', 'maxGB'].filter((k) => now[k] !== was[k]).map((k) => [k, now[k]]));
      const kept = Object.entries(now.keepDays).filter(([c, n]) => n !== was.keepDays[c]);
      if (kept.length) out.keepDays = Object.fromEntries(kept);
      return out;
    };
    // the form as the policy is now; what was changed here and is not saved (mine) stays in it
    const fill = (policy, mine) => {
      const f = $('#pol', body).elements;
      const put = (p) => {
        if ('enabled' in p) f.enabled.checked = Boolean(p.enabled);
        for (const k of ['runAt', 'binDays', 'maxGB']) if (k in p) f[k].value = p[k] ?? '';
        for (const [c, n] of Object.entries(p.keepDays || {})) if (f[`keep-${c}`]) f[`keep-${c}`].value = n ?? '';
      };
      put(policy);
      was = read();
      put(mine);
    };
    let asked = 0;
    const load = async (full = true) => {
      const mine = ++asked;
      const out = await api(url);
      if (dead || mine !== asked) return; // (saved or read again meanwhile)
      if (full || !$('#pol', body)) { draw(out); was = read(); } else { fill(out.policy, changes()); note(out); }
    };
    const save = async (wanted) => {
      const active = () => !dead && ctx.alive() && current()?.id === v.id;
      const out = await api(url, { method: 'PUT', body: wanted, active });
      if (dead) return;
      asked++;
      was = { ...was, ...wanted, keepDays: { ...was.keepDays, ...wanted.keepDays } };
      fill(out.policy, changes());
      note(out);
      return out.policy;
    };
    body.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (!admin) return;
      try {
        await save(changes());
        toast('Policy saved.');
      } catch (err) { toast(err.message, 'bad'); }
    });
    body.addEventListener('click', async (e) => {
      if (!admin || !e.target.closest('#run')) return;
      try {
        // (counted for the form as it is; nothing is saved before the yes)
        const { id, name } = v;
        const active = () => !dead && ctx.alive() && current()?.id === id;
        if (!active()) return;
        const wanted = changes();
        const unchanged = () => active() && JSON.stringify(changes()) === JSON.stringify(wanted);
        const would = await api(`${url}/preview`, { body: wanted, previewWhile: unchanged });
        if (!unchanged() || (await api('/api/auth/me', { previewWhile: unchanged })).role !== 'admin' || !unchanged()) return;
        // (a run with nothing to move still empties the Recycle Bin of old items, when set to)
        const n = would.preview.recordings;
        const bin = Number(would.policy.binDays) || 0;
        if (would.preview.known === false) { toast('The footage could not be read yet, so nothing can be moved.', 'bad'); return; }
        if (!n && !bin) { toast('Nothing to move right now.'); return; }
        if (!(await confirmDialog({ title: 'Run the policy now?', active: unchanged, body: `<p>${esc(name || id)}</p>${n ? `<p>${plural(n, 'recording')} (${bytes(would.preview.bytes)}) move to the Recycle Bin. You can restore them from there.</p>` : ''}${emptyLine(bin)}<p>What you changed on the page is saved too.</p>`, ok: 'Run now', danger: bin > 0 }))) return;
        if (!unchanged()) return;
        const saved = await save(wanted);
        if (!active() || !saved) return;
        // The limits the user saw, with the revision just saved.
        would.policy.revision = saved.revision;
        const out = await api(`${url}/run`, { body: { expect: would.policy }, active });
        toast(out.lastResult ? policyResult(out.lastResult, bytes) : ranText(out.moved?.length ?? out.moved, bin, out.binWaits, out), out.binFailed || out.lastResult?.failedDeletes || out.lastResult?.error ? 'bad' : 'ok');
        await load(false);
      } catch (err) { toast(err.message, 'bad'); }
    });
    await load();
    return {
      refresh() { load(false).catch(() => {}); },
      destroy() { dead = true; }
    };
  }
};
export const POLICY_TABS = [['retention', 'Policies', retention], ['per-car', 'Per car', perCar]];

export default {
  title: 'Policies',
  kicker: 'Retention',
  icon: 'shield',
  vehicle: true,
  topics: ['inventory'],
  async mount(ctx) {
    const tab = pickSubTab('sentry-policies-tab', POLICY_TABS.map(([k]) => k), ctx.params[0]);
    const [, , mod] = POLICY_TABS.find(([k]) => k === tab);
    if (tab !== 'retention') { document.title = 'Per car · Policies · Sentry Manager'; ctx.sub(''); }
    ctx.body.innerHTML = `${subTabsHtml(POLICY_TABS, tab, { href: (k) => `#/policies/${k}`, label: 'Policies sections', cls: 'seg' })}<div data-subbody></div>`;
    const ctl = await mod.mount({ ...ctx, body: ctx.body.querySelector('[data-subbody]'), params: ctx.params.slice(1) });
    return { destroy() { ctl?.destroy?.(); }, refresh: ctl?.refresh ? (t) => ctl.refresh(t) : undefined };
  }
};
