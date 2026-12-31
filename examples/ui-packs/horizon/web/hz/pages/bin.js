import { describeRows, deleteVerification, readOnlyBin, restoreItem, restoreResult, emptyResult } from '/web/binResults.js';
// Recycle Bin: restore, delete forever or empty, per vehicle or for all of them.
import { h, ico, api, app, local, car, size, count, stampFull, toast, ask, act, segs, onSegs, pill, loadCars, debounce, blank, paint, liveDraw } from '../core.js';
import { readBinNote } from '/web/cleanupNotes.js';
import { movedWhen, filesElsewhere, offTheList } from '/web/footageDays.js';

export default {
  async mount(el, { status }) {
    let scope = local.get('bin.scope', 'car') === 'all' ? 'all' : 'car'; // (the choice is remembered)
    let items = [];
    let q = '';
    const sel = new Set();
    el.innerHTML = `<section class="ptitle hud"><div><h1 class="chrome">Recycle Bin</h1><p id="b-sub"></p></div>
        <div class="pacts"><button class="btn" type="button" id="b-restore" disabled>${ico('refresh')}Restore selected</button><button class="btn danger" type="button" id="b-del" disabled>${ico('x')}Delete selected forever</button><button class="btn danger" type="button" id="b-empty">${ico('bin')}Empty…</button></div></section>
      <p class="note grn hud-note" id="b-note" hidden></p>
      <section class="panel hud">
        <div class="row" style="margin-bottom:12px">${segs('bs', [['car', 'This vehicle'], ['all', 'Every vehicle']], scope, 'Vehicles')}
          <label class="chk"><input type="checkbox" id="b-all"> Select all</label>
          <input class="in grow" type="search" id="b-q" placeholder="Filter" aria-label="Filter the Recycle Bin"></div>
        <ul class="binlist" id="b-list"></ul>
      </section>`;
    const $ = (s) => el.querySelector(s);
    // whose list is on the page ({ id: null } = every vehicle): Empty acts on that one only,
    // whatever the vehicle picker says by then. null while it loads or could not be read.
    let shown = null;
    let failed = '';
    let note = null;
    let asked = 0;
    let restoring = false; // several items are being put back: the list is read once, after the last
    const matches = (i) => !q || `${i.label} ${i.reason}`.toLowerCase().includes(q);
    async function load(live = false) {
      const mine = ++asked;
      const v = scope === 'car' ? car() : null;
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
        const [out, words] = await Promise.all([list, readBinNote(v ? [v] : app.vehicles, api)]);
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
      if (items.length) return blank('Nothing matches.');
      const others = shown.id ? app.vehicles.reduce((n, x) => n + (x.id === shown.id ? 0 : x.binItems || 0), 0) : 0;
      if (!others) return blank('The Recycle Bin is empty.');
      return blank(h(`Nothing here for ${shown.name}. ${count(others, 'item')} of other vehicles.`), '<button class="btn" type="button" data-every>Show every vehicle</button>');
    }
    function draw() {
      if (!app.admin) {
        $('#b-all').closest('label').style.display = 'none';
        $('#b-del').hidden = true;
        $('#b-del').style.display = 'none';
        readOnlyBin(el);
      }
      $('#b-note').hidden = !note;
      $('#b-note').className = `note hud-note ${note?.auto ? 'org' : 'grn'}`;
      $('#b-note').textContent = note?.text || '';
      if (!shown) {
        $('#b-sub').textContent = failed ? '' : 'Loading…';
        status('');
        $('#b-empty').disabled = true;
        $('#b-restore').disabled = true;
        $('#b-del').disabled = true;
        $('#b-all').checked = false;
        paint($('#b-list'), `<li>${failed ? blank(h(failed), `<button class="btn" type="button" data-retry>${ico('refresh')}Try again</button>`) : blank('Loading…')}</li>`);
        return;
      }
      const rows = items.filter(matches);
      const picked = items.filter((i) => sel.has(i.id));
      const total = items.reduce((n, i) => n + i.bytes, 0);
      $('#b-sub').textContent = `${count(items.length, 'item')} · ${size(total)}${shown.id ? ` · ${shown.name}` : ' · every vehicle'}${picked.length ? ` · ${picked.length.toLocaleString()} selected (${size(picked.reduce((n, i) => n + i.bytes, 0))})` : ''}`;
      status(`${count(items.length, 'item')} · ${size(total)}`);
      $('#b-empty').disabled = !items.length;
      $('#b-restore').disabled = !picked.length;
      $('#b-del').disabled = !picked.length;
      $('#b-all').checked = rows.length > 0 && rows.every((i) => sel.has(i.id));
      const name = (id) => app.vehicles.find((x) => x.id === id)?.name || id;
      paint($('#b-list'), rows.map((i) => `<li class="binit${sel.has(i.id) ? ' sel' : ''}" data-id="${h(i.id)}">
          <label class="chk"><input type="checkbox" aria-label="Select ${h(i.label)}"${sel.has(i.id) ? ' checked' : ''}></label>
          <div class="bin-main"><b>${h(i.label)}</b><span class="small dim">${count(i.fileCount ?? i.files?.length ?? 0, 'file')} · ${size(i.bytes)} · moved ${h(movedWhen(i, stampFull))}${scope === 'all' ? ` · ${h(name(i.vehicleId))}` : ''}</span>
            ${i.conflict ?? (i.files || []).some((f) => f.conflict) ? '<span class="small warm">Some files could not be restored: the name is taken.</span>' : ''}</div>
          ${pill(i.reason === 'encoder-backup' ? 'Encoder original' : i.reason === 'recovered' ? 'Recovered' : i.reason === 'policy' ? 'by policy' : 'by you', i.reason === 'policy' ? 'mag' : '')}
          <div class="row bin-acts"><button class="btn sm" type="button" data-restore>${ico('refresh')}Restore</button><button class="btn sm danger" type="button" data-del>${ico('x')}Delete forever</button></div></li>`).join('') || `<li>${noneHtml()}</li>`);
      describeRows(el, items);
      if (!app.admin) readOnlyBin(el);
    }
    async function restore(ids) {
      if (!app.admin || restoring || !ids.length) return;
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
      await loadCars().catch(() => {});
      await load();
    }
    $('#b-list').addEventListener('click', async (e) => {
      if (e.target.closest('[data-retry]')) { load(); return; }
      if (e.target.closest('[data-every]')) { el.querySelector('[data-segs="bs"] [data-v="all"]').click(); return; }
      const li = e.target.closest('li[data-id]');
      if (!li) return;
      const id = li.dataset.id;
      if (!app.admin) return;
      const item = items.find((i) => i.id === id);
      if (!item) return;
      if (e.target.matches('input[type=checkbox]')) { if (e.target.checked) sel.add(id); else sel.delete(id); draw(); return; }
      if (e.target.closest('[data-restore]')) { await act(e.target.closest('button'), () => restore([id])); return; }
      if (e.target.closest('[data-del]')) {
        if (!(await ask({ title: 'Delete forever?', body: `<p><b>${h(item.label)}</b> (${size(item.bytes)}) is deleted from the share for good. This cannot be undone.</p>`, yes: 'Delete forever', danger: true }))) return;
        await act(null, async () => {
          try {
            const result = await api(`/api/bin/${encodeURIComponent(id)}/delete`, { body: { confirm: true } });
            toast('Deleted.' + deleteVerification([result]));
          } catch (err) {
            if (!filesElsewhere(err)) throw err;
            if (await offTheList(id, h(item.label), api, (x) => ask({ ...x, yes: x.ok }))) toast('Removed from the list.');
          }
        });
        await loadCars().catch(() => {});
        await load();
      }
    });
    $('#b-all').onchange = (e) => { items.filter(matches).forEach((i) => (e.target.checked ? sel.add(i.id) : sel.delete(i.id))); draw(); };
    $('#b-restore').onclick = (e) => act(e.currentTarget, () => restore([...sel]));
    $('#b-del').onclick = async () => {
      // (just these, whatever is ticked or comes in while the question is open: without a list the
      // server would empty the whole bin)
      const picked = items.filter((i) => sel.has(i.id));
      if (!app.admin || !shown || !picked.length) return;
      const { id, name } = shown;
      const ids = picked.map((i) => i.id);
      const unseen = picked.filter((i) => !matches(i)).length;
      if (!(await ask({ title: `Delete ${count(ids.length, 'item')} forever?`, body: `<p>${count(ids.length, 'item')} (<b>${size(picked.reduce((n, i) => n + i.bytes, 0))}</b>) of ${h(id ? name : 'every vehicle')} ${ids.length === 1 ? 'is' : 'are'} deleted for good. This cannot be undone.</p>${unseen ? `<p><b>${ids.length === 1 ? 'It is' : `${unseen.toLocaleString()} of these ${unseen === 1 ? 'is' : 'are'}`} not shown now, because of the filter.</b></p>` : ''}`, yes: 'Delete forever', danger: true }))) return;
      await act($('#b-del'), async () => {
        const out = await api('/api/bin/empty', { body: { confirm: true, vehicle: id, ids } });
        ids.forEach((x) => sel.delete(x));
        toast(emptyResult(out, size), out.failed ? 'bad' : 'ok');
      });
      await loadCars().catch(() => {});
      await load();
    };
    $('#b-empty').onclick = async () => {
      if (!app.admin || !shown || !items.length) return;
      const { id, name } = shown;
      const ids = items.map((i) => i.id); // (what comes in while the question is open stays)
      const total = items.reduce((n, i) => n + i.bytes, 0);
      const hidden = items.length - items.filter(matches).length;
      if (!(await ask({ title: 'Empty the Recycle Bin?', body: `<p>${count(items.length, 'item')} (<b>${size(total)}</b>) of ${h(id ? name : 'every vehicle')} are deleted for good. This cannot be undone.</p>${hidden ? `<p>Your filter hides ${hidden.toLocaleString()} of these items. Empty deletes them too.</p>` : ''}`, yes: 'Empty Recycle Bin', danger: true }))) return;
      await act($('#b-empty'), async () => {
        const out = await api('/api/bin/empty', { body: { confirm: true, vehicle: id, ids } });
        toast(emptyResult(out, size), out.failed ? 'bad' : 'ok');
      });
      await loadCars().catch(() => {});
      await load();
    };
    onSegs(el, 'bs', (x) => { scope = x; local.set('bin.scope', x); load(); });
    $('#b-q').addEventListener('input', debounce((e) => { q = e.target.value.toLowerCase(); draw(); }, 120));
    await load();
    return { onTopics(t) { if (t.includes('bin') && !restoring) load(true).catch(() => {}); }, onCar() { load().catch(() => {}); } };
  }
};
