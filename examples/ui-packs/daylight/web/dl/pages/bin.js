import { describeRows, deleteVerification, readOnlyBin, restoreItem, restoreResult, emptyResult } from '/web/binResults.js';
// Recycle Bin: footage moved out of the way. Restore it, or delete it for good.

import { api, esc, enc, icon, bytes, plural, when, emptyState, confirmDialog, toast, fail, busy, chip, CATEGORY, liveDraw } from '../core.js';
import { state, vehiclePicker, vehicleById, loadVehicles } from '../state.js';
import { readBinNote, KEPT_SAFE } from '/web/cleanupNotes.js';
import { movedWhen, filesElsewhere, offTheList } from '/web/footageDays.js';

let filter = null; // a vehicle id, or null for all
// (counted by the server; from a server before that, over the files it lists)
const fileCount = (i) => i.fileCount ?? i.files?.length ?? 0;
const conflict = (i) => i.conflict ?? (i.files || []).some((f) => f.conflict);

export async function render(ctx) {
  const admin = (await api('/api/auth/me')).role === 'admin';
  const { view } = ctx;
  // (an alert's link names its vehicle)
  filter = ctx.query?.get('vehicle') || filter;
  if (filter && !vehicleById(filter)) filter = null;
  let items = [];
  let note = { auto: false, text: '' };
  // whose list is on the page (a vehicle id, or null for all): Empty acts on that one only
  let shown = null;
  let asked = 0;
  // a change that came while the vehicle picker or a question was open: the list is read again after it
  let held = false;
  // an answered Delete forever or Empty, or a restore of several, is under way: it reads the list again itself
  let working = false;
  const picked = new Set(); // the ids ticked, kept while the list updates by itself
  // (false: a newer load is under way, its answer counts)
  const load = async () => {
    const mine = ++asked;
    const whose = filter;
    // Brief rows omit the paths needed to explain a hold. Keep both reads in the same vehicle scope.
    const brief = `/api/bin?brief=1${whose ? `&vehicle=${enc(whose)}` : ''}`;
    const list = api(brief).then(out => out.items?.some(i => i.held && !i.files)
      ? api(brief.replace('brief=1', 'brief=0'))
      : out);
    const [out, words] = await Promise.all([list, readBinNote(whose ? [vehicleById(whose)].filter(Boolean) : state.vehicles, api)]);
    if (mine !== asked) return false;
    items = out.items;
    for (const id of [...picked]) if (!items.some((i) => i.id === id)) picked.delete(id);
    note = words;
    shown = whose;
    return true;
  };
  await load();
  if (!ctx.alive()) return;

  const draw = () => {
    const total = items.reduce((n, i) => n + i.bytes, 0);
    const v = shown ? vehicleById(shown) : null;
    const several = admin && items.length > 1;
    // (the tick box in use stays the one in use, Select all too)
    const onAll = document.activeElement?.id === 'pick-all';
    const at = document.activeElement?.matches?.('[data-pick]') ? document.activeElement.closest('[data-item]')?.dataset.item : null;
    view.innerHTML = `<div class="page">
      <div class="page-head"><div><h1>Recycle Bin</h1>${note.auto ? '' : `<p class="lede">${esc(note.text)}</p>`}</div>
        <div class="head-actions">${state.vehicles.length > 1 ? vehiclePicker({ allowAll: true, selected: shown || '', id: 'bin-vehicle' }) : ''}</div></div>
      ${note.auto ? `<div class="note note-warn">${icon('info')}<span>${esc(note.text)}</span></div>` : ''}
      ${items.length ? `<div class="card">
          <div class="row-between" style="margin-bottom:6px"><div><b>${plural(items.length, 'item')}</b> <span class="muted">· ${bytes(total)} of files</span></div>
            <button class="btn btn-danger btn-sm" type="button" id="empty">${icon('trash')} Empty Recycle Bin</button></div>
          ${several ? `<div class="row bin-picks"><label class="check"><input type="checkbox" id="pick-all"> Select all</label>
            <button class="btn btn-primary btn-sm" type="button" id="restore-picked" disabled>${icon('restore')} <span>Restore selected</span></button></div>` : ''}
          <ul class="list">${items.map((i) => {
            const cat = CATEGORY[i.category] || CATEGORY.Other;
            const vname = state.vehicles.length > 1 ? vehicleById(i.vehicleId)?.name : '';
            return `<li class="list-item" data-item="${esc(i.id)}">${several ? `<label class="bin-pick"><input type="checkbox" data-pick aria-label="Select ${esc(cat.word)}, ${esc(i.startAt || i.label)}"${picked.has(i.id) ? ' checked' : ''}></label>` : ''}<div class="grow"><b>${esc(cat.word)} · ${esc(i.startAt || i.label)}</b>
              <div class="row" style="margin-top:6px">${chip(i.reason === 'encoder-backup' ? 'Encoder original' : i.reason === 'policy' ? 'Moved by a cleanup rule' : i.reason === 'recovered' ? 'Recovered' : 'Moved by you', i.reason === 'policy' ? 'violet' : 'grey')}<span class="muted small">${esc(vname ? `${vname} · ` : '')}${bytes(i.bytes)} · ${plural(fileCount(i), 'file')} · moved ${esc(movedWhen(i, when))}</span></div>
              ${conflict(i) ? '<p class="small" style="color:var(--warn);margin-top:6px">Some files couldn’t be put back because a file with the same name is there now.</p>' : ''}</div>
              <div class="item-actions"><button class="btn btn-primary btn-sm" type="button" data-restore>${icon('restore')} Restore</button>
              <button class="btn btn-ghost btn-sm" type="button" data-delete>Delete forever</button></div></li>`;
          }).join('')}</ul></div>`
        : emptyState({ art: 'trash', title: 'The Recycle Bin is empty', text: `Footage you move out of the way${v ? ` for ${esc(v.name)}` : ''} can be restored here. Configured cleanup can permanently delete eligible items.`, action: '<a class="btn btn-soft" href="#/footage">Go to Footage</a>' })}
    </div>`;
    wire();
    drawPicked();
    if (onAll) view.querySelector('#pick-all')?.focus({ preventScroll: true });
    if (at) [...view.querySelectorAll('[data-item]')].find((row) => row.dataset.item === at)?.querySelector('[data-pick]')?.focus({ preventScroll: true });
  };
  // how many are ticked, on the two controls above the list
  const drawPicked = () => {
    const all = view.querySelector('#pick-all');
    const b = view.querySelector('#restore-picked');
    if (!all || !b) return;
    all.checked = picked.size === items.length;
    all.indeterminate = picked.size > 0 && picked.size < items.length;
    b.disabled = !picked.size;
    b.querySelector('span').textContent = picked.size ? `Restore ${picked.size.toLocaleString()} selected` : 'Restore selected';
  };
  // one after the other; the list is read once, at the end, and one message has the totals
  const restorePicked = async () => {
    const ids = items.filter((i) => picked.has(i.id)).map((i) => i.id);
    if (!ids.length || working) return;
    working = true;
    asked += 1; // (a list still on its way is not drawn over this)
    const page = view.firstElementChild;
    if (page) page.inert = true; // (nothing else is pressed meanwhile)
    const words = page?.querySelector('#restore-picked span');
    let restored = 0, conflicts = 0, missing = 0, failed = 0, error = '', refused = 0, reason = '', safe = '';
    const noStop = (text) => String(text || '').replace(/\.\s*$/, '');
    for (const [n, id] of ids.entries()) {
      if (words) words.textContent = `Restoring ${n + 1} of ${ids.length}…`;
      // (one that is refused does not stop the rest)
      try {
        const out = await api(`/api/bin/${enc(id)}/restore`, { body: {} });
        restored += Number(out.restored) || 0;
        conflicts += Number(out.conflicts) || 0;
        missing += Number(out.missing) || 0;
        const left = Math.max(0, (out.remaining || 0) - (out.conflicts || 0) - (out.missing || 0));
        const failures = Number(out.failed) || left || out.accessErrors || (out.error ? 1 : 0);
        failed += failures;
        if (failures) error ||= noStop(out.error || (out.accessErrors ? 'Folder access failed' : 'Some files remain in the Recycle Bin'));
        if (out.protected) safe = KEPT_SAFE;
      } catch (err) {
        if (err?.status === 401) return; // (the page goes to the sign-in)
        refused += 1;
        reason ||= noStop(err?.message || err);
      }
    }
    const why = [
      conflicts ? `${plural(conflicts, 'file')} couldn’t be, because a file with that name exists` : '',
      missing ? `${plural(missing, 'file')} ${missing === 1 ? 'wasn’t' : 'weren’t'} found in the Recycle Bin` : '',
      failed ? `${plural(failed, 'file')} couldn’t be moved back: ${error || 'unknown error'}` : '',
      refused ? `${plural(refused, 'item')} couldn’t be restored: ${reason}` : ''
    ].filter(Boolean).join('. ');
    toast(`${why ? `Restored ${plural(restored, 'file')}. ${why}${/[.!?]$/.test(why) ? '' : '.'}` : `Restored ${plural(ids.length, 'item')}. Everything is back in Footage.`}${safe}`, { kind: why ? 'bad' : 'good' });
    await loadVehicles().catch(() => {});
    refresh();
  };
  // (when it fails, the list and the picker go back to the vehicle still shown)
  const refresh = async () => {
    held = false;
    working = false;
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
  const catchUp = () => { if (held && !working && ctx.alive()) refresh(); };
  const wire = () => {
    describeRows(view, items);
    if (!admin) readOnlyBin(view);
    view.querySelector('#bin-vehicle')?.addEventListener('change', (e) => { filter = e.target.value || null; refresh(); });
    if (!admin) return;
    view.querySelector('#pick-all')?.addEventListener('change', (e) => {
      for (const i of items) if (e.target.checked) picked.add(i.id); else picked.delete(i.id);
      view.querySelectorAll('[data-pick]').forEach((box) => { box.checked = e.target.checked; });
      drawPicked();
    });
    view.querySelector('#restore-picked')?.addEventListener('click', restorePicked);
    view.querySelectorAll('[data-item]').forEach((row) => {
      const item = items.find((i) => i.id === row.dataset.item);
      row.querySelector('[data-pick]')?.addEventListener('change', (e) => {
        if (e.target.checked) picked.add(item.id); else picked.delete(item.id);
        drawPicked();
      });
      row.querySelector('[data-restore]').onclick = (e) => busy(e.currentTarget, async () => {
        try {
          const outcome = restoreResult([await restoreItem(api, item.id)]);
          toast(outcome.text, { kind: outcome.bad ? 'bad' : 'good' });
        } catch (err) { fail(err); }
        await loadVehicles().catch(() => {});
        refresh();
      });
      row.querySelector('[data-delete]').onclick = async (e) => {
        if (!(await confirmDialog({ title: 'Delete forever?', body: `<p><b>${esc(item.label)}</b> (${bytes(item.bytes)}) will be permanently deleted from the storage.</p><p class="muted">This can’t be undone.</p>`, ok: 'Delete forever', danger: true }))) { catchUp(); return; }
        working = true;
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
      const whose = shown;
      const ids = items.map((i) => i.id); // (what the question counts: later arrivals stay in the bin)
      const v = whose ? vehicleById(whose) : null;
      if (!(await confirmDialog({ title: 'Empty the Recycle Bin?', body: `<p>${plural(items.length, 'item')} (${bytes(total)})${v ? ` of ${esc(v.name)}` : ''} will be permanently deleted.</p><p class="muted">This can’t be undone.</p>`, ok: 'Empty Recycle Bin', danger: true }))) { catchUp(); return; }
      working = true;
      await busy(e.currentTarget, async () => {
        try {
          const out = await api('/api/bin/empty', { body: { confirm: true, vehicle: whose, ids } });
          toast(emptyResult(out, bytes), { kind: out.failed ? 'bad' : 'good' });
        } catch (err) { fail(err); }
      });
      await loadVehicles().catch(() => {});
      refresh();
    });
  };
  draw();
  // (a refresh while the vehicle picker is open closed it: wait until it is left)
  const picking = () => Boolean(document.activeElement?.matches('select, input:not([type=checkbox]), textarea') && view.contains(document.activeElement));
  const asking = () => Boolean(document.querySelector('dialog[open]'));
  // (on the shared #view, so it goes when the page is left)
  const onOut = () => setTimeout(() => { if (!picking() && !asking()) catchUp(); }, 0);
  view.addEventListener('focusout', onOut);
  // (any window that closes, such as What's new; close does not bubble)
  document.addEventListener('close', onOut, true);
  ctx.cleanup(() => { view.removeEventListener('focusout', onOut); document.removeEventListener('close', onOut, true); });
  ctx.on('topics', (t) => {
    if (!t.includes('bin')) return;
    if (working || picking() || asking()) held = true; else liveDraw(view.firstElementChild || view, () => ctx.alive() && !working && refresh(), 'dl:bin');
  });
}
