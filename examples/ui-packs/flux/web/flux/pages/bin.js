import { describeRows, deleteVerification, readOnlyBin, restoreItem, restoreResult, emptyResult } from '/web/binResults.js';
// Recycle Bin: restore, delete forever, empty — per vehicle or all.
import { esc, api, state, store, current, bytes, plural, isoish, icon, toast, confirmDialog, busy, loadVehicles, debounce, liveDraw } from '../core.js';
import { seg, wireSeg, empty, chip } from '../ui.js';
import { readBinNote } from '/web/cleanupNotes.js';
import { movedWhen, filesElsewhere, offTheList } from '/web/footageDays.js';

export default {
  async mount(el) {
    let scope = store.get('bin:scope', 'vehicle') === 'all' ? 'all' : 'vehicle'; // (the choice is remembered)
    let items = [];
    let text = '';
    const sel = new Set();
    el.innerHTML = `<div class="phead"><div><h1>Recycle Bin</h1><p class="muted small" id="bin-sub"></p></div>
      <div class="phead-actions"><button class="btn danger" type="button" id="bin-empty">${icon('bin')}Empty…</button></div></div>
      <p class="note green small" id="bin-note" hidden></p>
      <div class="toolbar wrap">${seg('bscope', [['vehicle', 'This vehicle'], ['all', 'Every vehicle']], scope, 'Vehicles')}
        <input class="input grow" type="search" data-filter id="bin-text" placeholder="Filter  ( / )" aria-label="Filter the Recycle Bin">
        <button class="btn" type="button" id="bin-restore-sel" disabled>${icon('refresh')}Restore selected</button>
        <button class="btn danger" type="button" id="bin-del-sel" disabled>${icon('bin')}Delete selected forever</button></div>
      <div class="card flush"><div class="tscroll"><table class="dtable stack" id="bin-table"></table></div></div>`;
    const $ = (s) => el.querySelector(s);
    // whose list is on the page ({ id: null } = every vehicle): Empty acts on that one only,
    // whatever the vehicle picker says by then. null while it loads or could not be read.
    let shown = null;
    let failed = '';
    let note = null;
    let asked = 0;
    let restoring = false; // several items are being put back: the list is read once, after the last
    // the items the filter shows: Select all and "Restore every item shown" mean these
    const rowsShown = () => items.filter((i) => !text || `${i.label} ${i.reason}`.toLowerCase().includes(text));
    async function load(live = false) {
      const mine = ++asked;
      const v = scope === 'vehicle' ? current() : null;
      const whose = { id: v?.id || null, name: v?.name || '' };
      if (shown?.id !== whose.id) {
        // another vehicle's list never stays up while this one loads
        shown = null;
        items = [];
        note = null;
        failed = '';
        sel.clear();
        draw();
      }
      try {
        // Brief rows omit the paths needed to explain a hold. Keep both reads in the same vehicle scope.
        const brief = `/api/bin?brief=1${v ? `&vehicle=${encodeURIComponent(v.id)}` : ''}`;
        const list = api(brief).then(out => out.items?.some(i => i.held && !i.files)
          ? api(brief.replace('brief=1', 'brief=0'))
          : out);
        const [out, words] = await Promise.all([list, readBinNote(v ? [v] : state.vehicles, api)]);
        if (mine !== asked) return; // a newer load is under way
        const first = !shown;
        items = out.items;
        note = words;
        shown = whose;
        failed = '';
        for (const id of [...sel]) if (!items.some((i) => i.id === id)) sel.delete(id);
        if (live && !first) liveDraw(el, draw); else draw();
      } catch (err) {
        if (mine !== asked) return;
        if (!shown) { failed = err.message; draw(); } else if (!live) toast(err.message, 'bad');
      }
    }
    /** An empty list: this vehicle's may be, while the menu counts the items of every vehicle. */
    function noneHtml() {
      if (items.length) return empty('Nothing matches.');
      const others = shown.id ? state.vehicles.reduce((n, x) => n + (x.id === shown.id ? 0 : x.binItems || 0), 0) : 0;
      if (!others) return empty('The Recycle Bin is empty.');
      return empty(esc(`Nothing here for ${shown.name}. ${plural(others, 'item')} of other vehicles.`), '<button class="btn" type="button" data-every>Show every vehicle</button>');
    }
    function draw() {
      if (!state.admin) {
        $('#bin-del-sel').hidden = true;
        $('#bin-del-sel').style.display = 'none';
        readOnlyBin(el);
      }
      $('#bin-note').hidden = !note;
      $('#bin-note').className = `note small ${note?.auto ? 'amber' : 'green'}`;
      $('#bin-note').textContent = note?.text || '';
      if (!shown) {
        $('#bin-sub').textContent = failed ? '' : 'Loading…';
        $('#bin-empty').disabled = true;
        $('#bin-restore-sel').disabled = true;
        $('#bin-del-sel').disabled = true;
        $('#bin-table').innerHTML = `<tbody><tr><td>${failed ? empty(esc(failed), '<button class="btn" type="button" data-retry>Try again</button>') : empty('Loading…')}</td></tr></tbody>`;
        return;
      }
      const rows = rowsShown();
      const picked = items.filter((i) => sel.has(i.id));
      const total = items.reduce((n, i) => n + i.bytes, 0);
      $('#bin-sub').textContent = `${plural(items.length, 'item')} · ${bytes(total)}${shown.id ? ` · ${shown.name}` : ' · every vehicle'}${picked.length ? ` · ${picked.length.toLocaleString()} selected (${bytes(picked.reduce((n, i) => n + i.bytes, 0))})` : ''}`;
      $('#bin-empty').disabled = !items.length;
      $('#bin-restore-sel').disabled = !picked.length;
      $('#bin-del-sel').disabled = !picked.length;
      $('#bin-restore-sel').innerHTML = `${icon('refresh')}${sel.size ? `Restore ${sel.size.toLocaleString()} selected` : 'Restore selected'}`;
      const name = (id) => state.vehicles.find((x) => x.id === id)?.name || id;
      $('#bin-table').innerHTML = `<thead><tr><th class="cb"><label class="cbl"><input type="checkbox" id="bin-all" aria-label="Select all"${rows.length && rows.every((i) => sel.has(i.id)) ? ' checked' : ''}></label></th><th>recording</th>${scope === 'all' ? '<th>vehicle</th>' : ''}<th class="r">size</th><th>moved</th><th>why</th><th class="r">actions</th></tr></thead><tbody>
        ${rows.map((i) => `<tr data-item="${esc(i.id)}" class="${sel.has(i.id) ? 'sel' : ''}"><td class="cb"><label class="cbl"><input type="checkbox" aria-label="Select ${esc(i.label)}"${sel.has(i.id) ? ' checked' : ''}></label></td>
          <td><b>${esc(i.label)}</b><div class="faint small">${plural(i.fileCount ?? i.files?.length ?? 0, 'file')}${i.conflict ?? (i.files || []).some((f) => f.conflict) ? ' · some files could not be restored (name taken)' : ''}</div></td>
          ${scope === 'all' ? `<td>${esc(name(i.vehicleId))}</td>` : ''}
          <td class="r num">${bytes(i.bytes)}</td><td class="num small nowrap">${esc(movedWhen(i, isoish))}</td><td>${chip(i.reason === 'encoder-backup' ? 'Encoder original' : i.reason === 'recovered' ? 'Recovered' : i.reason === 'policy' ? 'policy' : 'you', i.reason === 'policy' ? 'violet' : '')}</td>
          <td class="r nowrap"><button class="btn sm" type="button" data-restore>${icon('refresh')}Restore</button><button class="btn sm danger" type="button" data-del>Delete forever</button></td></tr>`).join('') || `<tr><td colspan="7">${noneHtml()}</td></tr>`}</tbody>`;
      describeRows(el, items);
      if (!state.admin) readOnlyBin(el);
    }
    async function restore(ids) {
      if (!state.admin || restoring || !ids.length) return;
      const results = [];
      restoring = true;
      try {
        for (const id of ids) {
          try {
            const result = await restoreItem(api, id, { single: ids.length === 1 });
            results.push(result);
            if (!result.remaining && !result.conflicts && !result.failed && !result.missing && !result.error) sel.delete(id);
          } catch (err) {
            if (err.status === 401) return;
            results.push({ error: err.message });
          }
        }
      } finally { restoring = false; }
      const outcome = restoreResult(results);
      toast(outcome.text, outcome.bad ? 'bad' : 'ok');
      await loadVehicles().catch(() => {});
      await load();
    }
    $('#bin-table').addEventListener('click', async (e) => {
      if (e.target.closest('[data-retry]')) { load(); return; }
      if (e.target.closest('[data-every]')) { el.querySelector('[data-seg="bscope"] button[data-v="all"]').click(); return; }
      if (e.target.closest('label.cbl') && !e.target.matches('input')) return;
      if (e.target.id === 'bin-all') {
        const on = e.target.checked;
        rowsShown().forEach((i) => (on ? sel.add(i.id) : sel.delete(i.id)));
        draw();
        return;
      }
      const tr = e.target.closest('tr[data-item]');
      if (!tr) return;
      const id = tr.dataset.item;
      if (!state.admin) return;
      const item = items.find((i) => i.id === id);
      if (!item) return;
      if (e.target.matches('input[type=checkbox]')) { if (e.target.checked) sel.add(id); else sel.delete(id); draw(); return; }
      if (e.target.closest('[data-restore]')) { await busy(e.target.closest('button'), () => restore([id])); return; }
      if (e.target.closest('[data-del]')) {
        if (!(await confirmDialog({ title: 'Delete forever?', body: `<p><b>${esc(item.label)}</b> (${bytes(item.bytes)}) is permanently deleted from the share. This cannot be undone.</p>`, ok: 'Delete forever', danger: true }))) return;
        await busy(null, async () => {
          try {
            const result = await api(`/api/bin/${encodeURIComponent(id)}/delete`, { body: { confirm: true } });
            toast('Deleted.' + deleteVerification([result]));
          } catch (err) {
            if (!filesElsewhere(err)) throw err;
            if (await offTheList(id, esc(item.label), api, confirmDialog)) toast('Removed from the list.');
          }
        });
        await loadVehicles().catch(() => {});
        await load();
      }
    });
    $('#bin-restore-sel').onclick = (e) => busy(e.currentTarget, () => restore([...sel]));
    $('#bin-del-sel').onclick = async () => {
      // (just these, whatever is ticked or comes in while the question is open: without a list the
      // server would empty the whole bin)
      const picked = items.filter((i) => sel.has(i.id));
      if (!state.admin || !shown || !picked.length) return;
      const { id, name } = shown;
      const ids = picked.map((i) => i.id);
      const inSight = new Set(rowsShown().map((i) => i.id));
      const unseen = ids.filter((x) => !inSight.has(x)).length;
      if (!(await confirmDialog({ title: `Delete ${plural(ids.length, 'item')} forever?`, body: `<p>${plural(ids.length, 'item')} (<b class="num">${bytes(picked.reduce((n, i) => n + i.bytes, 0))}</b>) of ${esc(id ? name : 'every vehicle')} ${ids.length === 1 ? 'is' : 'are'} permanently deleted. This cannot be undone.</p>${unseen ? `<p><b>${ids.length === 1 ? 'It is' : `${unseen.toLocaleString()} of these ${unseen === 1 ? 'is' : 'are'}`} not shown now, because of the filter.</b></p>` : ''}`, ok: 'Delete forever', danger: true }))) return;
      await busy($('#bin-del-sel'), async () => {
        const out = await api('/api/bin/empty', { body: { confirm: true, vehicle: id, ids } });
        ids.forEach((x) => sel.delete(x));
        toast(emptyResult(out, bytes), out.failed ? 'bad' : 'ok');
      });
      await loadVehicles().catch(() => {});
      await load();
    };
    $('#bin-empty').onclick = async () => {
      if (!state.admin || !shown || !items.length) return;
      const { id, name } = shown;
      const ids = items.map((i) => i.id); // (what comes in while the question is open stays)
      const total = items.reduce((n, i) => n + i.bytes, 0);
      const hidden = items.length - rowsShown().length;
      if (!(await confirmDialog({ title: 'Empty the Recycle Bin?', body: `<p>${plural(items.length, 'item')} (<b class="num">${bytes(total)}</b>) of ${esc(id ? name : 'every vehicle')} are permanently deleted. This cannot be undone.</p>${hidden ? `<p>Your filter hides ${hidden.toLocaleString()} of these items. Empty deletes them too.</p>` : ''}`, ok: 'Empty Recycle Bin', danger: true }))) return;
      await busy($('#bin-empty'), async () => {
        const out = await api('/api/bin/empty', { body: { confirm: true, vehicle: id, ids } });
        toast(emptyResult(out, bytes), out.failed ? 'bad' : 'ok');
      });
      await loadVehicles().catch(() => {});
      await load();
    };
    wireSeg(el, 'bscope', (x) => { scope = x; store.set('bin:scope', x); load(); });
    $('#bin-text').addEventListener('input', debounce((e) => { text = e.target.value.toLowerCase(); draw(); }, 100));
    await load();
    return {
      onTopics(t) { if (t.includes('bin') && !restoring) load(true).catch(() => {}); },
      onVehicle() { load().catch(() => {}); },
      commands: () => !state.admin ? [] : [{ group: 'Recycle Bin', label: 'Restore every item shown', icon: 'refresh', run: () => restore(rowsShown().map((i) => i.id)) }]
    };
  }
};
