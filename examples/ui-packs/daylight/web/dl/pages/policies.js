import { policyResult } from '/web/binResults.js';
// Cleanup rules (retention policies): how long to keep each kind of footage.

// Per car (Encoding per vehicle) is its sub-tab (Cleanup rules | Per car, web/subTabs.js): #/policies/<tab>,
// each the page module it always was, taken down with the page.
import { makeFormReadOnly } from '/web/readOnlyForm.js';
import { pickSubTab, subTabsHtml } from '/web/subTabs.js';
import { emptyLine, firstRunText, ranText, BIN_WAITS, nextRunWords } from '/web/cleanupNotes.js';
import { fillServerClock } from '/web/serverClock.js';
import * as perCar from './vehicles.js';
import { api, esc, enc, icon, bytes, plural, when, emptyState, confirmDialog, toast, fail, busy, CATEGORY, clockPref } from '../core.js';
import { vehicle, setVehicle, vehiclePicker } from '../state.js';

const CATS = ['Recent', 'Sentry', 'Saved', 'Other'];
const PRESETS = [['', 'Keep forever'], ['7', '1 week'], ['14', '2 weeks'], ['30', '1 month'], ['60', '2 months'], ['90', '3 months'], ['180', '6 months'], ['365', '1 year']];

async function renderRetention(ctx) {
  const { view } = ctx;
  const admin = (await api('/api/auth/me')).role === 'admin';
  const v = vehicle();
  if (!v) {
    view.innerHTML = `<div class="page"><div class="page-head"><div><h1>Cleanup rules</h1></div></div>${emptyState({ art: 'rules', title: 'Add a vehicle first', text: 'Cleanup rules work per vehicle.', action: '<a class="btn btn-primary" href="#/settings/add-vehicle">Add my vehicle</a>' })}</div>`;
    return;
  }
  let { policy, preview } = await api(`/api/vehicles/${enc(v.id)}/policy`);
  if (!ctx.alive()) return;

  const daySelect = (c) => {
    const val = policy.keepDays[c] === null || policy.keepDays[c] === undefined ? '' : String(policy.keepDays[c]);
    const known = PRESETS.some(([k]) => k === val);
    return `<label class="field"><span>${esc((CATEGORY[c] || CATEGORY.Other).many)}</span>
      <select class="input" name="keep-${c}">${PRESETS.map(([k, t]) => `<option value="${k}"${k === val ? ' selected' : ''}>${k ? `Keep for ${t}` : t}</option>`).join('')}${known ? '' : `<option value="${esc(val)}" selected>Keep for ${esc(val)} days</option>`}<option value="custom">Another number of days…</option></select></label>`;
  };
  const draw = () => {
    // what the next run would do; with the rule off nothing comes by itself, so it is no warning
    const next = nextRunWords(policy, 'With these rules, the next run moves');
    const unread = !preview.recordings && preview.known === false;
    const tone = unread || (preview.recordings && !next.off) ? 'warn' : preview.recordings ? 'info' : 'good';
    view.innerHTML = `<div class="page">
      <div class="page-head"><div><h1>Cleanup rules</h1><p class="lede">Keep footage for as long as you like. Older recordings move to the Recycle Bin once a day; protected ones always stay, and nothing is deleted for good unless you set the Recycle Bin to empty itself.</p></div>
        <div class="head-actions">${vehiclePicker()}</div></div>
      <form class="card stack" id="pol">
        <label class="switch"><input type="checkbox" name="enabled"${policy.enabled ? ' checked' : ''}><span>Tidy up ${esc(v.name)}’s footage every day</span></label>
        <div class="form-grid">${CATS.map(daySelect).join('')}
          <label class="field"><span>At what time</span><input class="input" type="time" name="runAt" value="${esc(policy.runAt || '03:30')}"><span class="hint" data-server-clock>The server’s time</span></label>
          <label class="field"><span>Empty the Recycle Bin after</span><input class="input" type="number" inputmode="numeric" min="1" max="365" name="binDays" value="${esc(policy.binDays ?? '')}" placeholder="Never"><span class="hint">Days in the bin before it is deleted for good. Empty: only when you empty it.</span></label>
          <label class="field"><span>Keep the footage under</span><input class="input" type="number" inputmode="decimal" min="1" step="any" name="maxGB" value="${esc(policy.maxGB ?? '')}" placeholder="No limit"><span class="hint">GB. Past it, the oldest recordings move to the Recycle Bin (protected ones stay).</span></label></div>
        <div class="note note-${tone}" data-next-run>${icon(tone === 'good' ? 'checkCircle' : 'info')}<span>${preview.recordings ? `${esc(next.text)} <b>${plural(preview.recordings, 'recording')}</b> (${bytes(preview.bytes)}) to the Recycle Bin.` : preview.known === false ? `The footage couldn’t be read yet, so we don’t know what would move.${preview.reason ? ` ${esc(preview.reason)}` : ''}` : 'With these rules, nothing would be moved right now.'}
          ${policy.lastTryAt && policy.lastResult?.error ? `<br><span class="small">The last try, ${esc(when(policy.lastTryAt))}, did not run: ${esc(policy.lastResult.error)}</span>` : policy.lastRunAt ? `<br><span class="muted small">Last run ${esc(when(policy.lastRunAt))}: ${policy.lastResult?.error ? esc(policy.lastResult.error) : `${policy.lastResult?.moved ?? 0} moved, ${policy.lastResult?.skipped ?? 0} kept`}.${policy.lastResult?.binWaits ? BIN_WAITS : ''}</span>` : policy.lastResult?.error ? `<br><span class="small">The last try did not run: ${esc(policy.lastResult.error)}</span>` : firstRunText(policy) ? `<br><span class="muted small">${esc(firstRunText(policy))}</span>` : ''}</span></div>
        <div class="row"><button class="btn btn-primary" type="submit">Save rules</button><button class="btn" type="button" id="run">${icon('play')} Run now</button></div>
      </form></div>`;
    was = read();
    wire();
    fillServerClock(view, { h24: () => clockPref.h24 });
  };
  const read = () => {
    const f = new FormData(view.querySelector('#pol'));
    return {
      enabled: f.get('enabled') === 'on',
      runAt: f.get('runAt') || '03:30',
      keepDays: Object.fromEntries(CATS.map((c) => { const x = f.get(`keep-${c}`); return [c, x && x !== 'custom' ? Number(x) : null]; })),
      binDays: f.get('binDays') ? Number(f.get('binDays')) : null,
      maxGB: f.get('maxGB') ? Number(f.get('maxGB')) : null
    };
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
  const save = async (body) => {
    const id = v.id;
    const active = () => ctx.alive() && vehicle()?.id === id;
    const out = await api(`/api/vehicles/${enc(id)}/policy`, { method: 'PUT', body, active });
    policy = out.policy;
    preview = out.preview;
    // (saved now: set back before the page is drawn again, it counts as a change)
    was = { ...was, ...body, keepDays: { ...was.keepDays, ...body.keepDays } };
  };
  const wire = () => {
    view.querySelector('#vehicle-pick')?.addEventListener('change', (e) => { setVehicle(e.target.value); ctx.rerender(); });
    if (!admin) return makeFormReadOnly(view.querySelector('#pol'));
    view.querySelectorAll('select[name^="keep-"]').forEach((s) => {
      let was = s.value;
      s.addEventListener('change', async () => {
        if (s.value !== 'custom') { was = s.value; return; }
        const { promptDialog } = await import('../core.js');
        const n = await promptDialog({ title: 'Keep for how many days?', label: 'Days (1 to 3650)', type: 'number', value: '45', ok: 'Use it' });
        const days = Math.round(Number(n));
        // (only this list changes: nothing else typed in the form is lost; Cancel puts its choice back)
        if (n !== null && days >= 1 && days <= 3650) {
          was = String(days);
          if (![...s.options].some((o) => o.value === was)) s.add(new Option(`Keep for ${days} days`, was), s.options[s.options.length - 1]);
        }
        s.value = was;
      });
    });
    view.querySelector('#pol').onsubmit = (e) => {
      e.preventDefault();
      busy(e.submitter, async () => {
        try { await save(changes()); toast('Rules saved.', { kind: 'good' }); draw(); } catch (err) { fail(err); }
      });
    };
    view.querySelector('#run').onclick = (e) => busy(e.currentTarget, async () => {
      try {
        // (counted for the form as it is; nothing is saved before the yes)
        const { id, name } = v;
        const active = () => ctx.alive() && vehicle()?.id === id;
        if (!active()) return;
        const wanted = changes();
        const unchanged = () => active() && JSON.stringify(changes()) === JSON.stringify(wanted);
        const would = await api(`/api/vehicles/${enc(id)}/policy/preview`, { body: wanted, previewWhile: unchanged });
        if (!unchanged() || (await api('/api/auth/me', { previewWhile: unchanged })).role !== 'admin' || !unchanged()) return;
        // (a run with nothing to move still empties the Recycle Bin of old items, when set to)
        const bin = Number(would.policy.binDays) || 0;
        if (would.preview.known === false) return toast('The footage couldn’t be read yet, so nothing can be moved.', { kind: 'bad' });
        if (!would.preview.recordings && !bin) return toast('Nothing needs moving right now.');
        if (!(await confirmDialog({ title: 'Run the rules now?', active: unchanged, body: `<p>${esc(name || id)}</p>${would.preview.recordings ? `<p>${plural(would.preview.recordings, 'recording')} (${bytes(would.preview.bytes)}) will move to the Recycle Bin. You can restore them from there.</p>` : ''}${emptyLine(bin)}<p>What you changed on the page is saved too.</p>`, ok: 'Run now', danger: bin > 0 }))) return undefined;
        if (!unchanged()) return;
        await save(wanted);
        if (!active()) return;
        // The limits the user saw, with the revision just saved.
        would.policy.revision = policy.revision;
        const out = await api(`/api/vehicles/${enc(id)}/policy/run`, { body: { expect: would.policy }, active }).catch((err) => { fail(err); });
        if (out) toast(out.lastResult ? policyResult(out.lastResult, bytes) : ranText(out.moved?.length, bin, out.binWaits, out), { kind: out.binFailed || out.lastResult?.failedDeletes || out.lastResult?.error ? 'bad' : 'good' });
        if (!active()) return;
        ({ policy, preview } = await api(`/api/vehicles/${enc(id)}/policy`));
        if (active()) draw();
      } catch (err) { fail(err); }
      return undefined;
    });
  };
  draw();
}

export const POLICY_TABS = [['retention', 'Cleanup rules', { render: renderRetention }], ['per-car', 'Per car', perCar]];

export async function render(ctx) {
  const tab = pickSubTab('sentry-policies-tab', POLICY_TABS.map(([k]) => k), ctx.params[0]);
  const [, , mod] = POLICY_TABS.find(([k]) => k === tab);
  ctx.view.innerHTML = `<div class="page subtab-bar">${subTabsHtml(POLICY_TABS, tab, { href: (k) => `#/policies/${k}`, label: 'Cleanup rules sections', cls: 'seg' })}</div><div data-subview></div>`;
  await mod.render({ ...ctx, view: ctx.view.querySelector('[data-subview]'), params: ctx.params.slice(1) });
}
