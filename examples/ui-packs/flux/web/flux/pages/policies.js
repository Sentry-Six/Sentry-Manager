import { policyResult } from '/web/binResults.js';
// Policies: per-vehicle retention (keep N days per category), preview and run now.
// Per car (Encoding per vehicle) is its sub-tab (Policies | Per car, web/subTabs.js): #/policies/<tab>,
// each the page module it always was, taken down with the page.
import { makeFormReadOnly } from '/web/readOnlyForm.js';
import { pickSubTab, subTabsHtml } from '/web/subTabs.js';
import { emptyLine, firstRunText, ranText, nextRunWords, BIN_WAITS } from '/web/cleanupNotes.js';
import { fillServerClock } from '/web/serverClock.js';
import perCar from './vehicles.js';
import { esc, api, state, current, bytes, plural, when, icon, toast, confirmDialog, busy, liveDraw, clockPref } from '../core.js';
import { empty, chip } from '../ui.js';

const CATS = ['Recent', 'Sentry', 'Saved', 'Other'];

const retention = {
  async mount(el, { seq: here }) {
    // what was typed and not saved yet, per vehicle: a redraw (another car saved, new footage) puts it back
    const typed = new Map();
    // (only what differs from the saved policy: a change made on another device meanwhile shows, and is never undone)
    const fields = (form) => [...form.querySelectorAll('[name]')].filter((i) => (i.type === 'checkbox' ? i.checked !== i.defaultChecked : i.value !== i.defaultValue)).map((i) => [i.name, i.type === 'checkbox' ? i.checked : i.value]);
    const keepTyped = (e) => { const form = e.target.closest('form.pol'); if (form) typed.set(form.dataset.v, fields(form)); };
    el.addEventListener('input', keepTyped);
    el.addEventListener('change', keepTyped);
    // a saved form's typed values are the saved ones now (unless more was typed meanwhile)
    const savedNow = (id, was) => { if (typed.get(id) === was) typed.delete(id); };
    const draw = async () => {
      if (!state.vehicles.length) {
        el.innerHTML = `<div class="phead"><div><h1>Policies</h1></div></div>${empty('Add a vehicle first.', '<a class="btn primary" href="#/settings/vehicles?add=1">Add a vehicle</a>')}`;
        return;
      }
      const all = await Promise.all(state.vehicles.map(async (v) => [v, await api(`/api/vehicles/${encodeURIComponent(v.id)}/policy`).catch((err) => ({ error: err.message }))]));
      const cur = current();
      el.innerHTML = `<div class="phead"><div><h1>Policies</h1><p class="muted small">Recordings older than the days you set move to the Recycle Bin once a day. Protected recordings are always skipped; nothing is deleted for good unless you set the Recycle Bin to empty itself. Empty means keep forever.</p></div></div>
        <div class="pol-grid">${all.map(([v, d]) => {
          if (d.error) return `<article class="card"><h2>${esc(v.name)}</h2><p class="bad-text">${esc(d.error)}</p></article>`;
          const p = d.policy;
          const pv = d.preview || {};
          const next = nextRunWords(p);
          return `<form class="card form-card pol${v.id === cur?.id ? ' current' : ''}" data-v="${esc(v.id)}">
            <header class="card-h"><h2>${esc(v.name)}</h2>${p.enabled ? chip('runs daily', 'green') : chip('off', '')}</header>
            <label class="check"><input type="checkbox" name="enabled"${p.enabled ? ' checked' : ''}> Run this policy every day</label>
            <div class="grid4">${CATS.map((c) => `<label class="field">Keep ${c} (days)<input class="input num" type="number" min="1" max="3650" name="keep-${c}" value="${p.keepDays?.[c] ?? ''}" placeholder="forever"></label>`).join('')}</div>
            <label class="field narrow">Run at (server time)<input class="input num" type="time" name="runAt" value="${esc(p.runAt || '03:30')}"></label>
            <p class="faint small wrap" data-server-clock hidden></p>
            <label class="field narrow">Empty the Recycle Bin after (days)<input class="input num" type="number" min="1" max="365" name="binDays" value="${p.binDays ?? ''}" placeholder="never: you empty it"></label>
            <label class="field narrow">Keep the footage under (GB)<input class="input num" type="number" min="1" step="any" name="maxGB" value="${p.maxGB ?? ''}" placeholder="no limit"></label>
            <div class="note ${pv.recordings && !next.off ? 'amber' : ''}">${pv.recordings ? `${esc(next.text)} <b>${plural(pv.recordings, 'recording')}</b> (<b class="num">${bytes(pv.bytes)}</b>) to the Recycle Bin.` : pv.known === false ? `The footage could not be read yet, so what would move is not known.${pv.reason ? ` ${esc(pv.reason)}` : ''}` : 'With the saved settings nothing would move right now.'}
              ${p.lastTryAt && p.lastResult?.error ? `<br><span class="small">The last try, ${esc(when(p.lastTryAt))}, did not run: ${esc(p.lastResult.error)}</span>` : p.lastRunAt ? `<br><span class="small">Last run ${esc(when(p.lastRunAt))}: ${p.lastResult?.error ? esc(p.lastResult.error) : `${p.lastResult?.moved ?? 0} moved, ${p.lastResult?.skipped ?? 0} skipped`}.${p.lastResult?.binWaits ? BIN_WAITS : ''}</span>` : p.lastResult?.error ? `<br><span class="small">The last try did not run: ${esc(p.lastResult.error)}</span>` : firstRunText(p) ? `<br><span class="small">${esc(firstRunText(p))}</span>` : ''}</div>
            <div class="row-actions"><button class="btn" type="button" data-run>${icon('play')}Run now…</button><button class="btn primary" type="submit">Save policy</button></div>
          </form>`;
        }).join('')}</div>`;
      fillServerClock(el, { h24: () => clockPref.h24 });
      el.querySelectorAll('form.pol').forEach((form) => {
        if (!state.admin) return makeFormReadOnly(form);
        const id = form.dataset.v;
        const url = `/api/vehicles/${encodeURIComponent(id)}/policy`;
        for (const [name, value] of typed.get(id) || []) {
          const i = form.querySelector(`[name="${name}"]`);
          if (i?.type === 'checkbox') i.checked = value; else if (i) i.value = value;
        }
        const read = () => {
          const fd = new FormData(form);
          return { enabled: fd.get('enabled') === 'on', runAt: fd.get('runAt') || '03:30', keepDays: Object.fromEntries(CATS.map((c) => [c, fd.get(`keep-${c}`) ? Number(fd.get(`keep-${c}`)) : null])), binDays: fd.get('binDays') ? Number(fd.get('binDays')) : null, maxGB: fd.get('maxGB') ? Number(fd.get('maxGB')) : null };
        };
        // what was changed here, as it is sent
        const changes = () => {
          const own = new Set(fields(form).map(([name]) => name));
          const now = read();
          const out = Object.fromEntries(['enabled', 'runAt', 'binDays', 'maxGB'].filter((k) => own.has(k)).map((k) => [k, now[k]]));
          const kept = Object.entries(now.keepDays).filter(([c]) => own.has(`keep-${c}`));
          if (kept.length) out.keepDays = Object.fromEntries(kept);
          return out;
        };
        form.onsubmit = (e) => {
          e.preventDefault();
          busy(form.querySelector('[type=submit]'), async () => {
            const was = typed.get(id);
            await api(url, { method: 'PUT', body: changes() });
            savedNow(id, was);
            toast('Policy saved.');
            await draw();
          });
        };
        form.querySelector('[data-run]').onclick = (e) => busy(e.currentTarget, async () => {
          // (counted for the form as it is; nothing is saved before the yes)
          const selected = current()?.id;
          const name = state.vehicles.find((v) => v.id === id)?.name || id;
          const active = () => here() && state.admin && current()?.id === selected && state.vehicles.some((v) => v.id === id);
          if (!active()) return;
          const body = changes();
          const was = typed.get(id);
          const unchanged = () => active() && form.isConnected && typed.get(id) === was;
          const d = await api(`${url}/preview`, { body, previewWhile: unchanged });
          if (!unchanged() || (await api('/api/auth/me', { previewWhile: unchanged })).role !== 'admin' || !unchanged()) return;
          // (a run with nothing to move still empties the Recycle Bin of old items, when set to)
          const n = d.preview?.recordings || 0;
          const bin = Number(d.policy?.binDays) || 0;
          if (d.preview?.known === false) { toast('The footage could not be read yet, so nothing can be moved.', 'bad'); return; }
          if (!n && !bin) { toast('Nothing to move right now.'); return; }
          if (!(await confirmDialog({ title: 'Run the policy now?', active: unchanged, body: `<p>${esc(name)}</p>${n ? `<p>${plural(n, 'recording')} (<b class="num">${bytes(d.preview.bytes)}</b>) move to the Recycle Bin. You can restore them from there.</p>` : ''}${emptyLine(bin)}<p>What you changed on the page is saved too.</p>`, ok: 'Run now', danger: bin > 0 }))) return;
          if (!unchanged()) return;
          const saved = await api(url, { method: 'PUT', body, active: unchanged });
          if (!active()) return;
          savedNow(id, was);
          try {
            // Keep the previewed limits. Saving increments the revision, even for an empty patch.
            d.policy.revision = saved.policy.revision;
            const out = await api(`${url}/run`, { body: { expect: d.policy }, active });
            toast(out.lastResult ? policyResult(out.lastResult, bytes) : ranText(out.moved?.length, bin, out.binWaits, out), out.binFailed || out.lastResult?.failedDeletes || out.lastResult?.error ? 'bad' : 'ok');
          } finally { await draw(); }
        });
      });
    };
    await draw();
    return {
      onTopics(t) {
        if ((t.includes('inventory') || t.includes('vehicles')) && !el.contains(document.activeElement)) liveDraw(el, draw);
      },
      onVehicle() { el.querySelector(`form.pol[data-v="${CSS.escape(current()?.id || '')}"]`)?.scrollIntoView({ block: 'start' }); }
    };
  }
};
export const POLICY_TABS = [['retention', 'Policies', retention], ['per-car', 'Per car', perCar]];

export default {
  async mount(el, opts) {
    const [asked, ...rest] = String(opts.sub || '').split('/');
    const tab = pickSubTab('sentry-policies-tab', POLICY_TABS.map(([k]) => k), asked);
    const [, , mod] = POLICY_TABS.find(([k]) => k === tab);
    if (tab !== 'retention') document.title = 'Per car · Policies · Flux · Sentry Manager';
    el.innerHTML = `${subTabsHtml(POLICY_TABS, tab, { href: (k) => `#/policies/${k}`, label: 'Policies sections', cls: 'tabs' })}<div data-subview></div>`;
    const m = await mod.mount(el.querySelector('[data-subview]'), { ...opts, sub: rest.join('/') });
    return { ...m, unmount() { m?.unmount?.(); } };
  }
};
