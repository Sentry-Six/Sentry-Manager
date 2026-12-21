import { describeRows, deleteVerification, readOnlyBin, restoreItem, restoreResult, emptyResult } from '/web/binResults.js';
// Recycle Bin: footage moved out of the way. Restore it, or delete it for good.

import { api, esc, enc, icon, bytes, plural, when, emptyState, confirmDialog, toast, fail, busy, chip, CATEGORY, liveDraw } from '../core.js';
import { state, vehiclePicker, vehicleById, loadVehicles } from '../state.js';
import { readBinNote, KEPT_SAFE } from '/web/cleanupNotes.js';
import { movedWhen, filesElsewhere, offTheList } from '/web/footageDays.js';

let filter = null; // a vehicle id, or null for all

export async function render(ctx) {
  const admin = (await api('/api/auth/me')).role === 'admin';
  const { view } = ctx;
  if (filter && !vehicleById(filter)) filter = null;
  let items = [];
  let note = { auto: false, text: '' };
  // whose list is on the page (a vehicle id, or null for all): Empty acts on that one only
  let shown = null;
  let asked = 0;
  // (false: a newer load is under way, its answer counts)
  const load = async () => {
    const mine = ++asked;
    const whose = filter;
    const [out, words] = await Promise.all([api(`/api/bin${whose ? `?vehicle=${enc(whose)}` : ''}`), readBinNote(whose ? [vehicleById(whose)].filter(Boolean) : state.vehicles, api)]);
    if (mine !== asked) return false;
    items = out.items;
    note = words;
    shown = whose;
    return true;
  };
  await load();
  if (!ctx.alive()) return;

  const draw = () => {
    const total = items.reduce((n, i) => n + i.bytes, 0);
    const v = shown ? vehicleById(shown) : null;
    view.innerHTML = `<div class="page">
      <div class="page-head"><div><h1>Recycle Bin</h1>${note.auto ? '' : `<p class="lede">${esc(note.text)}</p>`}</div>
        <div class="head-actions">${state.vehicles.length > 1 ? vehiclePicker({ allowAll: true, selected: shown || '', id: 'bin-vehicle' }) : ''}</div></div>
      ${note.auto ? `<div class="note note-warn">${icon('info')}<span>${esc(note.text)}</span></div>` : ''}
      ${items.length ? `<div class="card">
          <div class="row-between" style="margin-bottom:6px"><div><b>${plural(items.length, 'item')}</b> <span class="muted">· ${bytes(total)} of files</span></div>
            <button class="btn btn-danger btn-sm" type="button" id="empty">${icon('trash')} Empty Recycle Bin</button></div>
          <ul class="list">${items.map((i) => {
            const cat = CATEGORY[i.category] || CATEGORY.Other;
            const vname = state.vehicles.length > 1 ? vehicleById(i.vehicleId)?.name : '';
            return `<li class="list-item" data-item="${esc(i.id)}"><div class="grow"><b>${esc(cat.word)} · ${esc(i.startAt || i.label)}</b>
              <div class="row" style="margin-top:6px">${chip(i.reason === 'encoder-backup' ? 'Encoder original' : i.reason === 'policy' ? 'Moved by a cleanup rule' : i.reason === 'recovered' ? 'Recovered' : 'Moved by you', i.reason === 'policy' ? 'violet' : 'grey')}<span class="muted small">${esc(vname ? `${vname} · ` : '')}${bytes(i.bytes)} · ${plural(i.files.length, 'file')} · moved ${esc(esc(movedWhen(i, when)))}</span></div>
              ${i.files.some((f) => f.conflict) ? '<p class="small" style="color:var(--warn);margin-top:6px">Some files couldn’t be put back because a file with the same name is there now.</p>' : ''}</div>
              <div class="item-actions"><button class="btn btn-primary btn-sm" type="button" data-restore>${icon('restore')} Restore</button>
              <button class="btn btn-ghost btn-sm" type="button" data-delete>Delete forever</button></div></li>`;
          }).join('')}</ul></div>`
        : emptyState({ art: 'trash', title: 'The Recycle Bin is empty', text: `Footage you move out of the way${v ? ` for ${esc(v.name)}` : ''} can be restored here. Configured cleanup can permanently delete eligible items.`, action: '<a class="btn btn-soft" href="#/footage">Go to Footage</a>' })}
    </div>`;
    wire();
  };
  // (when it fails, the list and the picker go back to the vehicle still shown)
  const refresh = async () => {
    const mine = asked + 1;
    try {
      if (!(await load())) return undefined;
    } catch (err) {
      if (mine !== asked || !ctx.alive()) return undefined;
      filter = shown;
      draw();
      return fail(err);
    }
    if (ctx.alive()) draw();
    return undefined;
  };
  const wire = () => {
    describeRows(view, items);
    if (!admin) readOnlyBin(view);
    view.querySelector('#bin-vehicle')?.addEventListener('change', (e) => { filter = e.target.value || null; refresh(); });
    view.querySelectorAll('[data-item]').forEach((row) => {
      const item = items.find((i) => i.id === row.dataset.item);
      row.querySelector('[data-restore]').onclick = (e) => busy(e.currentTarget, async () => {
        try {
          const outcome = restoreResult([await restoreItem(api, item.id)]);
          toast(outcome.text, { kind: outcome.bad ? 'bad' : 'good' });
        } catch (err) { fail(err); }
        await loadVehicles().catch(() => {});
        refresh();
      });
      row.querySelector('[data-delete]').onclick = async (e) => {
        if (!(await confirmDialog({ title: 'Delete forever?', body: `<p><b>${esc(item.label)}</b> (${bytes(item.bytes)}) will be permanently deleted from the storage.</p><p class="muted">This can’t be undone.</p>`, ok: 'Delete forever', danger: true }))) return;
        await busy(e.currentTarget, async () => {
          try {
            const result = await api(`/api/bin/${enc(item.id)}/delete`, { body: { confirm: true } });
            toast(`Deleted. ${bytes(result.bytes)} of files removed.` + deleteVerification([result]), { kind: 'good' });
          } catch (err) {
            if (!filesElsewhere(err)) fail(err);
            else await offTheList(item.id, esc(item.label), api, confirmDialog).then((off) => off && toast('Removed from the list.', { kind: 'good' }), fail);
          }
        });
        await loadVehicles().catch(() => {});
        refresh();
      };
    });
    view.querySelector('#empty')?.addEventListener('click', async (e) => {
      const total = items.reduce((n, i) => n + i.bytes, 0);
      const v = shown ? vehicleById(shown) : null;
      const whose = shown;
      const ids = items.map(item => item.id);
      if (!(await confirmDialog({ title: 'Empty the Recycle Bin?', body: `<p>${plural(items.length, 'item')} (${bytes(total)})${v ? ` of ${esc(v.name)}` : ''} will be permanently deleted.</p><p class="muted">This can’t be undone.</p>`, ok: 'Empty Recycle Bin', danger: true }))) return;
      await busy(e.currentTarget, async () => {
        try {
          const out = await api('/api/bin/empty', { body: { ids, confirm: true, vehicle: whose } });
          toast(emptyResult(out, bytes), { kind: out.failed ? 'bad' : 'good' });
        } catch (err) { fail(err); }
      });
      await loadVehicles().catch(() => {});
      refresh();
    });
  };
  draw();
  // (a refresh while the vehicle picker is open closed it: wait until it is left)
  let held = false;
  const picking = () => Boolean(document.activeElement?.matches('select, input, textarea') && view.contains(document.activeElement));
  // (on the shared #view, so it goes when the page is left)
  const onOut = () => setTimeout(() => { if (held && ctx.alive() && !picking()) { held = false; refresh(); } }, 0);
  view.addEventListener('focusout', onOut);
  ctx.cleanup(() => view.removeEventListener('focusout', onOut));
  ctx.on('topics', (t) => {
    if (!t.includes('bin') || document.querySelector('dialog[open]')) return;
    if (picking()) held = true; else liveDraw(view.firstElementChild || view, () => ctx.alive() && refresh(), 'dl:bin');
  });
}
