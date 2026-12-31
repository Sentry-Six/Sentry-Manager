import { policyResult } from '/web/binResults.js';
// Policies: each vehicle's service schedule. Recordings older than the days you
// set move to the Recycle Bin once a day; protected ones are always skipped.
// Per car (Encoding per vehicle) is its sub-tab (Policies | Per car, web/subTabs.js): #/policies/<tab>,
// each the page module it always was, taken down with the page.
import { makeFormReadOnly } from '/web/readOnlyForm.js';
import { pickSubTab, subTabsHtml } from '/web/subTabs.js';
import { emptyLine, firstRunText, ranText, nextRunWords, BIN_WAITS } from '/web/cleanupNotes.js';
import { fillServerClock } from '/web/serverClock.js';
import perCar from './vehicles.js';
import { h, ico, api, app, car, size, count, stamp, toast, ask, act, pill, panelHead, blank, liveDraw, clockPref } from '../core.js';

const CATS = [['Recent', 'cyan'], ['Sentry', 'org'], ['Saved', 'grn'], ['Other', '']];

const retention = {
  async mount(el, { status, alive: here }) {
    // what was typed and not saved yet, per vehicle: a redraw (another car saved, new footage) puts it back
    const typed = new Map();
    // (only what differs from the saved policy: a change made on another device meanwhile shows, and is never undone)
    const fields = (form) => [...form.querySelectorAll('[name]')].filter((i) => (i.type === 'checkbox' ? i.checked !== i.defaultChecked : i.value !== i.defaultValue)).map((i) => [i.name, i.type === 'checkbox' ? i.checked : i.value]);
    const keepTyped = (e) => { const form = e.target.closest('form.pol'); if (form) typed.set(form.dataset.v, fields(form)); };
    el.addEventListener('input', keepTyped);
    el.addEventListener('change', keepTyped);
    // a saved form's typed values are the saved ones now (unless more was typed meanwhile)
    const savedNow = (id, was) => { if (typed.get(id) === was) typed.delete(id); };
    async function draw() {
      if (!app.vehicles.length) {
        el.innerHTML = `<section class="ptitle hud"><div><h1 class="chrome">Policies</h1></div></section><section class="panel hud">${blank('Add a vehicle first.', `<a class="btn go" href="#/settings/vehicles?add=1">${ico('plus')}Add a vehicle</a>`)}</section>`;
        return;
      }
      const all = await Promise.all(app.vehicles.map(async (v) => [v, await api(`/api/vehicles/${encodeURIComponent(v.id)}/policy`).catch((err) => ({ error: err.message }))]));
      const cur = car();
      el.innerHTML = `<section class="ptitle hud"><div><h1 class="chrome">Policies</h1><p>A service schedule per vehicle: recordings older than the days you set move to the Recycle Bin once a day. Protected recordings are always skipped; nothing is deleted for good unless you set the Recycle Bin to empty itself. Leave a field empty to keep that kind forever.</p></div></section>
        <div class="cols">${all.map(([v, d]) => {
          if (d.error) return `<section class="panel hud">${panelHead(h(v.name))}<p class="badtx">${h(d.error)}</p></section>`;
          const p = d.policy;
          const pv = d.preview || {};
          const next = nextRunWords(p);
          return `<form class="panel hud form pol${v.id === cur?.id ? ' cyan' : ''}" data-v="${h(v.id)}">
            ${panelHead(`${ico('policy')}${h(v.name)}`, p.enabled ? pill('runs daily', 'grn') : pill('off', ''))}
            <label class="chk"><input type="checkbox" name="enabled"${p.enabled ? ' checked' : ''}> Run this policy every day</label>
            <div class="keep">${CATS.map(([c, tone]) => `<label class="fld keep-i k-${tone || 'none'}"><span>${c}</span><span class="keep-in"><input class="in num" type="number" inputmode="numeric" min="1" max="3650" name="keep-${c}" value="${h(p.keepDays?.[c] ?? '')}" placeholder="forever" aria-label="Keep ${c} recordings for this many days"><span class="small faint">days</span></span></label>`).join('')}</div>
            <label class="fld" style="max-width:220px">Run at (server time)<input class="in num" type="time" name="runAt" value="${h(p.runAt || '03:30')}"></label>
            <p class="small faint wrap-any" data-server-clock hidden></p>
            <label class="fld" style="max-width:320px">Empty the Recycle Bin after (days)<input class="in num" type="number" inputmode="numeric" min="1" max="365" name="binDays" value="${h(p.binDays ?? '')}" placeholder="never: you empty it"></label>
            <label class="fld" style="max-width:320px">Keep the footage under (GB)<input class="in num" type="number" inputmode="decimal" min="1" step="any" name="maxGB" value="${h(p.maxGB ?? '')}" placeholder="no limit"></label>
            <div class="note ${pv.recordings && !next.off ? 'org' : ''}">${pv.recordings ? `${h(next.text)} <b>${count(pv.recordings, 'recording')}</b> (<b>${size(pv.bytes)}</b>) to the Recycle Bin.` : pv.known === false ? `The footage could not be read yet, so what would move is not known.${pv.reason ? ` ${h(pv.reason)}` : ''}` : 'With the saved settings nothing would move right now.'}
              ${p.lastTryAt && p.lastResult?.error ? `<br><span class="small">The last try, ${h(stamp(p.lastTryAt))}, did not run: ${h(p.lastResult.error)}</span>` : p.lastRunAt ? `<br><span class="small">Last run ${h(stamp(p.lastRunAt))}: ${p.lastResult?.error ? h(p.lastResult.error) : h(`${p.lastResult?.moved ?? 0} moved, ${p.lastResult?.skipped ?? 0} skipped`)}.${p.lastResult?.binWaits ? BIN_WAITS : ''}</span>` : p.lastResult?.error ? `<br><span class="small">The last try did not run: ${h(p.lastResult.error)}</span>` : firstRunText(p) ? `<br><span class="small">${h(firstRunText(p))}</span>` : ''}</div>
            <div class="row"><button class="btn go" type="submit">Save policy</button><button class="btn" type="button" data-run>${ico('play')}Run now…</button></div>
          </form>`;
        }).join('')}</div>`;
      fillServerClock(el, { h24: () => clockPref.h24 });
      status(`${all.filter(([, d]) => d.policy?.enabled).length} of ${count(all.length, 'vehicle')} on a schedule`);
      el.querySelectorAll('form.pol').forEach((form) => {
        if (!app.admin) return makeFormReadOnly(form);
        const id = form.dataset.v;
        const url = `/api/vehicles/${encodeURIComponent(id)}/policy`;
        for (const [name, value] of typed.get(id) || []) {
          const i = form.querySelector(`[name="${name}"]`);
          if (i?.type === 'checkbox') i.checked = value; else if (i) i.value = value;
        }
        const read = () => {
          const fd = new FormData(form);
          return { enabled: fd.get('enabled') === 'on', runAt: fd.get('runAt') || '03:30', keepDays: Object.fromEntries(CATS.map(([c]) => [c, fd.get(`keep-${c}`) ? Number(fd.get(`keep-${c}`)) : null])), binDays: fd.get('binDays') ? Number(fd.get('binDays')) : null, maxGB: fd.get('maxGB') ? Number(fd.get('maxGB')) : null };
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
          act(form.querySelector('[type=submit]'), async () => {
            const was = typed.get(id);
            await api(url, { method: 'PUT', body: changes() });
            savedNow(id, was);
            toast('Policy saved.');
            await draw();
          });
        };
        form.querySelector('[data-run]').onclick = (e) => act(e.currentTarget, async () => {
          // (counted for the form as it is; nothing is saved before the yes)
          const selected = car()?.id;
          const name = app.vehicles.find((v) => v.id === id)?.name || id;
          const active = () => here() && app.admin && car()?.id === selected && app.vehicles.some((v) => v.id === id);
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
          if (!(await ask({ title: 'Run the policy now?', active: unchanged, body: `<p>${h(name)}</p>${n ? `<p>${count(n, 'recording')} (<b>${size(d.preview.bytes)}</b>) move to the Recycle Bin. You can restore them from there.</p>` : ''}${emptyLine(bin)}<p>What you changed on the page is saved too.</p>`, yes: 'Run now', danger: bin > 0 }))) return;
          if (!unchanged()) return;
          const saved = await api(url, { method: 'PUT', body, active: unchanged });
          if (!active()) return;
          savedNow(id, was);
          try {
            // Keep the previewed limits. Saving increments the revision, even for an empty patch.
            d.policy.revision = saved.policy.revision;
            const out = await api(`${url}/run`, { body: { expect: d.policy }, active });
            toast(out.lastResult ? policyResult(out.lastResult, size) : ranText(out.moved?.length, bin, out.binWaits, out), out.binFailed || out.lastResult?.failedDeletes || out.lastResult?.error ? 'bad' : 'ok');
          } finally { await draw(); }
        });
      });
    }
    await draw();
    return {
      onTopics(t) { if ((t.includes('inventory') || t.includes('vehicles')) && !el.contains(document.activeElement)) liveDraw(el, draw); },
      onCar() { el.querySelector(`form.pol[data-v="${CSS.escape(car()?.id || '')}"]`)?.scrollIntoView({ block: 'start' }); }
    };
  }
};
export const POLICY_TABS = [['retention', 'Policies', retention], ['per-car', 'Per car', perCar]];

export default {
  async mount(el, opts) {
    const [asked, ...rest] = String(opts.sub || '').split('/');
    const tab = pickSubTab('sentry-policies-tab', POLICY_TABS.map(([k]) => k), asked);
    const [, , mod] = POLICY_TABS.find(([k]) => k === tab);
    if (tab !== 'retention') document.title = 'Per car · Policies · Horizon · Sentry Manager';
    // (the sub-page's box is display: contents, as .page, so its panels sit in the view's grid)
    el.innerHTML = `${subTabsHtml(POLICY_TABS, tab, { href: (k) => `#/policies/${k}`, label: 'Policies sections', cls: 'segs' })}<div class="page" data-subview></div>`;
    const m = await mod.mount(el.querySelector('[data-subview]'), { ...opts, sub: rest.join('/') });
    return { ...m, unmount() { m?.unmount?.(); } };
  }
};
