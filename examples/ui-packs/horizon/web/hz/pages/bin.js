// Recycle Bin: restore, delete forever or empty, per vehicle or for all of them.
import { h, ico, api, app, car, size, count, stampFull, toast, ask, act, segs, onSegs, pill, loadCars, debounce, blank, paint, liveDraw } from '../core.js';
import { readBinNote, KEPT_SAFE } from '/web/cleanupNotes.js';
import { movedWhen, filesElsewhere, offTheList } from '/web/footageDays.js';

export default {
  async mount(el, { status }) {
    let scope = 'car';
    let items = [];
    let q = '';
    const sel = new Set();
    el.innerHTML = `<section class="ptitle hud"><div><h1 class="chrome">Recycle Bin</h1><p id="b-sub"></p></div>
        <div class="pacts"><button class="btn" type="button" id="b-restore" disabled>${ico('refresh')}Restore selected</button><button class="btn danger" type="button" id="b-empty">${ico('bin')}Empty…</button></div></section>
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
        const [out, words] = await Promise.all([api(`/api/bin${v ? `?vehicle=${encodeURIComponent(v.id)}` : ''}`), readBinNote(v ? [v] : app.vehicles, api)]);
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
    function draw() {
      $('#b-note').hidden = !note;
      $('#b-note').className = `note hud-note ${note?.auto ? 'org' : 'grn'}`;
      $('#b-note').textContent = note?.text || '';
      if (!shown) {
        $('#b-sub').textContent = failed ? '' : 'Loading…';
        status('');
        $('#b-empty').disabled = true;
        $('#b-restore').disabled = true;
        $('#b-all').checked = false;
        paint($('#b-list'), `<li>${failed ? blank(h(failed), `<button class="btn" type="button" data-retry>${ico('refresh')}Try again</button>`) : blank('Loading…')}</li>`);
        return;
      }
      const rows = items.filter((i) => !q || `${i.label} ${i.reason}`.toLowerCase().includes(q));
      const total = items.reduce((n, i) => n + i.bytes, 0);
      $('#b-sub').textContent = `${count(items.length, 'item')} · ${size(total)}${shown.id ? ` · ${shown.name}` : ' · every vehicle'}`;
      status(`${count(items.length, 'item')} · ${size(total)}`);
      $('#b-empty').disabled = !items.length;
      $('#b-restore').disabled = !sel.size;
      $('#b-all').checked = rows.length > 0 && rows.every((i) => sel.has(i.id));
      const name = (id) => app.vehicles.find((x) => x.id === id)?.name || id;
      paint($('#b-list'), rows.map((i) => `<li class="binit${sel.has(i.id) ? ' sel' : ''}" data-id="${h(i.id)}">
          <label class="chk"><input type="checkbox" aria-label="Select ${h(i.label)}"${sel.has(i.id) ? ' checked' : ''}></label>
          <div class="bin-main"><b>${h(i.label)}</b><span class="small dim">${count(i.files?.length || 0, 'file')} · ${size(i.bytes)} · moved ${h(movedWhen(i, stampFull))}${scope === 'all' ? ` · ${h(name(i.vehicleId))}` : ''}</span>
            ${(i.files || []).some((f) => f.conflict) ? '<span class="small warm">Some files could not be restored: the name is taken.</span>' : ''}</div>
          ${pill(i.reason === 'policy' ? 'by policy' : 'by you', i.reason === 'policy' ? 'mag' : '')}
          <div class="row bin-acts"><button class="btn sm" type="button" data-restore>${ico('refresh')}Restore</button><button class="btn sm danger" type="button" data-del>${ico('x')}Delete forever</button></div></li>`).join('') || `<li>${blank(items.length ? 'Nothing matches.' : 'The Recycle Bin is empty.')}</li>`);
    }
    async function restore(ids) {
      let done = 0;
      let files = 0;
      let clash = 0;
      let missing = 0;
      let failed = 0;
      let error = '';
      let safe = '';
      for (const id of ids) {
        try {
          const out = await api(`/api/bin/${encodeURIComponent(id)}/restore`, { body: {} });
          done++;
          files += out.restored || 0;
          clash += out.conflicts || 0;
          missing += out.missing || 0;
          failed += out.failed || 0;
          if (out.failed && !error) error = out.error || 'unknown error';
          if (out.protected) safe = KEPT_SAFE;
        } catch (err) { toast(err.message, 'bad'); }
      }
      const why = [clash ? `${clash} file(s) could not be (name taken)` : '', missing ? `${missing} file(s) not found in the Recycle Bin` : '', failed ? `${failed} file(s) could not be moved back: ${error}` : ''].filter(Boolean).join('; ');
      if (done) toast(`${why ? `Restored ${files} file(s); ${why}.` : `Restored ${count(done, 'item')}.`}${safe}`, why ? 'bad' : 'ok');
      ids.forEach((id) => sel.delete(id));
      await loadCars().catch(() => {});
      await load();
    }
    $('#b-list').addEventListener('click', async (e) => {
      if (e.target.closest('[data-retry]')) { load(); return; }
      const li = e.target.closest('li[data-id]');
      if (!li) return;
      const id = li.dataset.id;
      const item = items.find((i) => i.id === id);
      if (e.target.matches('input[type=checkbox]')) { if (e.target.checked) sel.add(id); else sel.delete(id); draw(); return; }
      if (e.target.closest('[data-restore]')) { await act(e.target.closest('button'), () => restore([id])); return; }
      if (e.target.closest('[data-del]')) {
        if (!(await ask({ title: 'Delete forever?', body: `<p><b>${h(item.label)}</b> (${size(item.bytes)}) is deleted from the share for good. This cannot be undone.</p>`, yes: 'Delete forever', danger: true }))) return;
        await act(null, async () => {
          try {
            await api(`/api/bin/${encodeURIComponent(id)}/delete`, { body: { confirm: true } });
            toast('Deleted.');
          } catch (err) {
            if (!filesElsewhere(err)) throw err;
            if (await offTheList(id, h(item.label), api, (x) => ask({ ...x, yes: x.ok }))) toast('Removed from the list.');
          }
        });
        await loadCars().catch(() => {});
        await load();
      }
    });
    $('#b-all').onchange = (e) => { items.filter((i) => !q || `${i.label} ${i.reason}`.toLowerCase().includes(q)).forEach((i) => (e.target.checked ? sel.add(i.id) : sel.delete(i.id))); draw(); };
    $('#b-restore').onclick = (e) => act(e.currentTarget, () => restore([...sel]));
    $('#b-empty').onclick = async () => {
      if (!shown) return;
      const { id, name } = shown;
      const total = items.reduce((n, i) => n + i.bytes, 0);
      if (!(await ask({ title: 'Empty the Recycle Bin?', body: `<p>${count(items.length, 'item')} (<b>${size(total)}</b>) of ${h(id ? name : 'every vehicle')} are deleted for good. This cannot be undone.</p>`, yes: 'Empty Recycle Bin', danger: true }))) return;
      await act($('#b-empty'), async () => {
        const out = await api('/api/bin/empty', { body: { confirm: true, vehicle: id } });
        toast(`Deleted ${count(out.deleted, 'item')} (${size(out.bytes)}).`, out.failed ? 'bad' : 'ok');
      });
      await loadCars().catch(() => {});
      await load();
    };
    onSegs(el, 'bs', (x) => { scope = x; load(); });
    $('#b-q').addEventListener('input', debounce((e) => { q = e.target.value.toLowerCase(); draw(); }, 120));
    await load();
    return { onTopics(t) { if (t.includes('bin')) load(true).catch(() => {}); }, onCar() { load().catch(() => {}); } };
  }
};
