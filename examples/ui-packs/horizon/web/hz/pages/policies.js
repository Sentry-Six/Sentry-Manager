// Policies: each vehicle's service schedule. Recordings older than the days you
// set move to the Recycle Bin once a day; protected ones are always skipped.
// Per car (Encoding per vehicle) is its sub-tab (Policies | Per car, web/subTabs.js): #/policies/<tab>,
// each the page module it always was, taken down with the page.
import { pickSubTab, subTabsHtml } from '/web/subTabs.js';
import { emptyLine, ranText } from '/web/cleanupNotes.js';
import perCar from './vehicles.js';
import { h, ico, api, app, car, size, count, stamp, toast, ask, act, pill, panelHead, blank, liveDraw } from '../core.js';

const CATS = [['Recent', 'cyan'], ['Sentry', 'org'], ['Saved', 'grn'], ['Other', '']];

const retention = {
  async mount(el, { status }) {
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
          return `<form class="panel hud form pol${v.id === cur?.id ? ' cyan' : ''}" data-v="${h(v.id)}">
            ${panelHead(`${ico('policy')}${h(v.name)}`, p.enabled ? pill('runs daily', 'grn') : pill('off', ''))}
            <label class="chk"><input type="checkbox" name="enabled"${p.enabled ? ' checked' : ''}> Run this policy every day</label>
            <div class="keep">${CATS.map(([c, tone]) => `<label class="fld keep-i k-${tone || 'none'}"><span>${c}</span><span class="keep-in"><input class="in num" type="number" inputmode="numeric" min="1" max="3650" name="keep-${c}" value="${h(p.keepDays?.[c] ?? '')}" placeholder="forever" aria-label="Keep ${c} recordings for this many days"><span class="small faint">days</span></span></label>`).join('')}</div>
            <label class="fld" style="max-width:220px">Run at (server time)<input class="in num" type="time" name="runAt" value="${h(p.runAt || '03:30')}"></label>
            <label class="fld" style="max-width:320px">Empty the Recycle Bin after (days)<input class="in num" type="number" inputmode="numeric" min="1" max="365" name="binDays" value="${h(p.binDays ?? '')}" placeholder="never: you empty it"></label>
            <label class="fld" style="max-width:320px">Keep the footage under (GB)<input class="in num" type="number" inputmode="decimal" min="1" step="any" name="maxGB" value="${h(p.maxGB ?? '')}" placeholder="no limit"></label>
            <div class="note ${pv.recordings ? 'org' : ''}">${pv.recordings ? `With the saved settings the next run moves <b>${count(pv.recordings, 'recording')}</b> (<b>${size(pv.bytes)}</b>) to the Recycle Bin.` : 'With the saved settings nothing would move right now.'}
              ${p.lastRunAt ? `<br><span class="small">Last run ${h(stamp(p.lastRunAt))}: ${p.lastResult?.error ? h(p.lastResult.error) : h(`${p.lastResult?.moved ?? 0} moved, ${p.lastResult?.skipped ?? 0} skipped`)}.</span>` : ''}</div>
            <div class="row"><button class="btn go" type="submit">Save policy</button><button class="btn" type="button" data-run>${ico('play')}Run now…</button></div>
          </form>`;
        }).join('')}</div>`;
      status(`${all.filter(([, d]) => d.policy?.enabled).length} of ${count(all.length, 'vehicle')} on a schedule`);
      el.querySelectorAll('form.pol').forEach((form) => {
        const id = form.dataset.v;
        const read = () => {
          const fd = new FormData(form);
          return { enabled: fd.get('enabled') === 'on', runAt: fd.get('runAt') || '03:30', keepDays: Object.fromEntries(CATS.map(([c]) => [c, fd.get(`keep-${c}`) ? Number(fd.get(`keep-${c}`)) : null])), binDays: fd.get('binDays') ? Number(fd.get('binDays')) : null, maxGB: fd.get('maxGB') ? Number(fd.get('maxGB')) : null };
        };
        form.onsubmit = (e) => {
          e.preventDefault();
          act(form.querySelector('[type=submit]'), async () => {
            await api(`/api/vehicles/${encodeURIComponent(id)}/policy`, { method: 'PUT', body: read() });
            toast('Policy saved.');
            await draw();
          });
        };
        form.querySelector('[data-run]').onclick = (e) => act(e.currentTarget, async () => {
          await api(`/api/vehicles/${encodeURIComponent(id)}/policy`, { method: 'PUT', body: read() });
          const d = await api(`/api/vehicles/${encodeURIComponent(id)}/policy`);
          // (a run with nothing to move still empties the Recycle Bin of old items, when set to)
          const n = d.preview?.recordings || 0;
          const bin = Number(d.policy?.binDays) || 0;
          if (!n && !bin) { toast('Nothing to move right now.'); await draw(); return; }
          if (!(await ask({ title: 'Run the policy now?', body: `${n ? `<p>${count(n, 'recording')} (<b>${size(d.preview.bytes)}</b>) move to the Recycle Bin. You can restore them from there.</p>` : ''}${emptyLine(bin)}`, yes: 'Run now', danger: bin > 0 }))) return;
          const out = await api(`/api/vehicles/${encodeURIComponent(id)}/policy/run`, { body: {} });
          toast(ranText(out.moved?.length, bin));
          await draw();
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
