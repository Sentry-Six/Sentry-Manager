import { describeRows, deleteVerification, emptyResult, restoreItem, restoreResult } from '/web/binResults.js';
import { ownedRender, scope } from '../core.js';
import { esc, act, sheet, api as send, toast as say } from '../core.js';
import { binNote, expiresIn } from '../bin.js';
import { binView } from '../binView.js';
import { createSelection, longPress } from '../selection.js';
import { plural, dayLabel, timeLabel, dayKey, size } from '../format.js';
import { icon } from '../icons.js';
import { filesElsewhere, offTheList } from '/web/footageDays.js';
async function renderPage(el, ctx) {
  const { api, confirmDialog, toast } = ctx.scope;
  const { current, state, alive } = ctx;
  const admin = (await api('/api/auth/me')).role === 'admin';
  const v = current();
  if (!v) {
    el.innerHTML = '<div class="empty">The Recycle Bin is empty</div>';
    return;
  }
  const selection = createSelection();
  let stopped = false,
    pending;
  const valid = () => !stopped && alive();
  const cancel = () => pending?.abort();
  const unsubscribe = selection.subscribe(cancel);
  let selecting = false,
    reason = '',
    items = [],
    policy = {},
    busy = false,
    progress = null,
    outcome = '',
    asked = 0,
    stale = false;
  async function load() {
    const mine = ++asked;
    // Brief rows omit the paths needed to explain a hold. Keep both reads in the same vehicle scope.
    const brief = '/api/bin?brief=1&vehicle=' + encodeURIComponent(v.id);
    const list = api(brief).then(out => out.items?.some(i => i.held && !i.files)
      ? api(brief.replace('brief=1', 'brief=0'))
      : out);
    const [b, p] = await Promise.all([
      list,
      api('/api/vehicles/' + encodeURIComponent(v.id) + '/policy'),
    ]);
    if (!valid() || mine !== asked) return;
    items = b.items || [];
    policy = p.policy || p;
    // (what is still there stays selected)
    const gone = selection.ids().filter((id) => !items.some((i) => i.id === id));
    if (gone.length) selection.remove(gone);
    draw();
  }
  // the bin changed elsewhere (another page, a cleanup rule): read again, after a deletion or a
  // question that is open now
  const refresh = () => {
    if (!valid()) return;
    if (busy || pending?.alive()) {
      stale = true;
      return;
    }
    stale = false;
    load().catch(() => {});
  };
  const changed = (e) => {
    if (e.detail?.includes('bin')) refresh();
  };
  // Empty is one request the server finishes by itself, also when this page is left
  async function empty() {
    if (!admin || busy || !valid() || !items.length) return;
    cancel();
    const total = items.reduce((n, i) => n + i.bytes, 0);
    // (only what the question names: an item that arrives later stays)
    const ids = items.map((i) => i.id);
    const hidden = reason ? items.filter(i => i.reason !== reason).length : 0;
    const question = scope(() => [current()?.id], { signal: ctx.scope.signal, alive: valid });
    pending = question;
    const yes = await confirmDialog({
      signal: question.signal,
      title: 'Empty the Recycle Bin?',
      body: `<p>${plural(items.length, 'item')} (${size(total)}) for ${esc(v.name)} will be permanently deleted. This cannot be undone.</p>${hidden ? `<p>Your filter hides ${hidden.toLocaleString()} of these items. Empty deletes them too.</p>` : ''}`,
      ok: 'Empty Recycle Bin',
      danger: true,
    });
    const confirmed = yes && question.alive();
    question.abort();
    if (!confirmed) {
      if (stale) refresh();
      return;
    }
    if (stale) {
      // (something arrived or went while the question was open: it named another list)
      say('The Recycle Bin changed meanwhile. Check the list, then empty it again.', true);
      refresh();
      return;
    }
    busy = true;
    outcome = 'Deleting… The server finishes this by itself, also when you leave this page.';
    draw();
    try {
      const out = await send('/api/bin/empty', { body: { confirm: true, vehicle: v.id, ids } });
      outcome = emptyResult(out, size);
      say(outcome, out.failed > 0);
    } catch (e) {
      outcome = '';
      if (e.name !== 'AbortError') say(e.message, true);
    } finally {
      busy = false;
      stale = false;
      if (valid()) {
        selection.clear();
        draw();
        await load().catch((e) => valid() && say('Could not refresh: ' + e.message, true));
      }
    }
  }
  async function run(ids, action) {
    if (!admin || busy || !valid() || !ids.length) return;
    const chosen = new Set(ids);
    const rows = items.filter((i) => chosen.has(i.id));
    if (rows.length !== ids.length) return;
    cancel();
    const controller = scope(() => [current()?.id, reason, selection.generation()], {
      signal: ctx.scope.signal,
      alive: valid,
    });
    pending = controller;
    const active = controller.alive;
    if (
      action === 'delete' &&
      !(await confirmDialog({
        signal: controller.signal,
        title: 'Delete forever?',
        body: `<p>${plural(ids.length, 'item')} (${size(rows.reduce((n, i) => n + i.bytes, 0))}) will be permanently deleted. This cannot be undone.</p>`,
        ok: 'Delete forever',
        danger: true,
      }))
    ) {
      controller.abort();
      if (stale) refresh();
      return;
    }
    if (!active()) return;
    busy = true;
    outcome = '';
    progress = { action, total: ids.length, at: 0 };
    draw();
    let completed = 0;
    const failures = [];
    const restores = [];
    const deletes = [];
    const elsewhere = []; // (their files are not in this Recycle Bin: only the row can go)
    try {
      for (const id of ids) {
        if (!active()) break;
        progress.at++;
        draw();
        try {
          const result = action === 'restore'
            ? await restoreItem(api, id, { single: ids.length === 1, signal: controller.signal })
            : await api('/api/bin/' + encodeURIComponent(id) + '/delete', { body: { confirm: true }, signal: controller.signal });
          if (!active()) break;
          if (action === 'restore') restores.push(result);
          else deletes.push(result);
          if (!result.remaining && !result.conflicts && !result.failed && !result.missing && !result.accessErrors && !result.error) {
            completed++;
            items = items.filter((item) => item.id !== id);
          }
        } catch (e) {
          if (!active()) break;
          failures.push(e.message);
          if (action === 'restore') continue;
          if (filesElsewhere(e)) elsewhere.push(items.find((i) => i.id === id));
          break;
        }
      }
    } finally {
      controller.abort();
      progress = null;
      if (valid()) {
        selection.clear();
        draw(); // Retain successful removals even if the subsequent GET fails.
        let refreshError = '';
        try {
          await load();
        } catch (e) {
          refreshError = ' Could not refresh: ' + e.message;
        }
        if (valid()) {
          busy = false;
          const restored = action === 'restore' ? restoreResult(restores) : null;
          outcome = restored ? restored.text : `Deleted ${completed} of ${ids.length} items.` + deleteVerification(deletes);
          const failed = restores.length + failures.length - (restored ? completed : 0);
          if (restored && failed) outcome += ` ${plural(failed, 'item')} failed.`;
          if (failures.length) outcome += (restored ? ' ' : ' Stopped: ') + [...new Set(failures)].join('. ');
          outcome += refreshError;
          draw();
          toast(outcome, failed > 0 || !!refreshError || !!restored?.bad);
          if (elsewhere[0] && ids.length === 1) {
            try {
              if (await offTheList(elsewhere[0].id, esc(elsewhere[0].label), api, confirmDialog)) {
                outcome = 'Removed from the list.';
                await load();
              }
            } catch (e) {
              if (e.name !== 'AbortError') say(e.message, true);
            }
          }
        }
      } else if (completed < ids.length) {
        // (the page was left: what was not reached stays in the Recycle Bin)
        say(`Stopped when the Recycle Bin page was left: ${completed.toLocaleString()} of ${ids.length.toLocaleString()} ${action === 'restore' ? 'restored' : 'deleted'}.`, true);
      }
      if (stale && valid()) refresh();
    }
  }

  function draw() {
    if (!valid()) return;
    const total = items.reduce((n, i) => n + i.bytes, 0),
      visible = items.filter((i) => !reason || i.reason === reason),
      groups = new Map();
    for (const i of visible) {
      const group =
        (i.reason === 'policy'
          ? 'Cleanup rules'
          : i.reason === 'recovered'
            ? 'Recovered'
            : i.reason === 'encoder-backup' ? 'Encoder originals' : 'Moved by you') +
        ' · ' +
        (i.dateWrong ? 'on an unknown date' : dayLabel(dayKey(new Date(i.trashedAt))));
      if (!groups.has(group)) groups.set(group, []);
      groups.get(group).push(i);
    }
    // nothing left to select: leave selection mode with the last item
    if (!items.length && selecting) { selecting = false; selection.clear(); }
    const view = binView({ count: items.length, visible: visible.length, reason, busy: !!progress });
    el.innerHTML = `${view.toolbar ? `<div class="toolbar"><span class="grow"></span>${selecting ? `<button data-all>Select all</button><b>${selection.count().toLocaleString()} selected</b>` : ''}${admin && items.length ? `<button data-select>${selecting ? 'Done' : 'Select'}</button>` : ''}</div>` : ''}${view.summary ? `<section class="card"><div class="number">${plural(items.length, 'item')} · ${size(total)}</div><p>File sizes are shown before deletion. Available space is measured separately.</p>${admin ? `<div class="row"><button data-restore-all ${busy ? 'disabled' : ''}>Restore all</button><button class="danger" data-empty ${busy ? 'disabled' : ''}>Empty Recycle Bin</button></div>` : ''}${progress ? `<div role="status" aria-live="polite"><p>${progress.action === 'restore' ? 'Restoring' : 'Deleting'} ${progress.at.toLocaleString()} of ${progress.total.toLocaleString()}…</p><progress value="${progress.at - 1}" max="${progress.total}"></progress></div>` : outcome ? `<p role="status">${esc(outcome)}</p>` : ''}</section>` : `<div class="empty"><h2>The Recycle Bin is empty</h2>${outcome ? `<p role="status">${esc(outcome)}</p>` : `<p>Footage you remove lands here. You can restore it until it is deleted for good.</p><p>${esc(binNote(policy))}</p>`}</div>`}${view.filters ? `<div class="segments bin-segments">${[
      ['', 'All'],
      ['manual', 'Moved by you'],
      ['policy', 'Cleanup rules'],
      ['recovered', 'Recovered'],
    ]
      .map(
        ([r, l]) =>
          `<button data-reason="${r}" class="${reason === r ? 'active' : ''}">${r === 'manual' || r === 'policy' ? `<span class="desktop-label">${l}</span><span class="phone-label">${r === 'manual' ? 'By you' : 'Rules'}</span>` : l}</button>`,
      )
      .join('')}</div><p>${esc(binNote(policy))}</p>` : ''}${view.noMatch ? '<div class="empty"><p>Nothing here for this filter.</p></div>' : ''}${[...groups]
      .map(
        ([g, rows]) =>
          `<h3>${esc(g)}</h3><section class="card">${rows
            .map((i) => {
              // (a wrong date does not count: its days go by when a cleanup first met it)
              const expiry = i.dateWrong && !i.countedFrom ? null : expiresIn({ ...i, trashedAt: i.countedFrom ?? i.trashedAt }, policy);
              return `<div class="recording row" data-bin-row="${esc(i.id)}">${selecting ? `<input data-id="${esc(i.id)}" type="checkbox" aria-label="Select item" ${selection.has(i.id) ? 'checked' : ''}>` : ''}<span class="bin-thumb">${icon(i.category === 'Recent' ? 'videocam' : 'shield')}<img alt="" src="/api/bin/${encodeURIComponent(i.id)}/thumbnail"></span><div class="grow"><b>${i.category === 'Recent' ? 'Driving' : esc(i.category)} · ${dayLabel(i.startAt?.slice(0, 10))}</b><p>${timeLabel(i.startAt, state.h24)} · ${plural(i.fileCount ?? i.files?.length ?? 0, 'file')} · ${size(i.bytes)}</p>${expiry != null ? `<p class="${expiry < 3 ? 'warn' : ''}">Deleted for good in about ${plural(expiry, 'day')}</p>` : ''}</div>${admin ? `<button data-restore="${esc(i.id)}">Restore</button><button data-more="${esc(i.id)}" aria-label="Item actions">⋯</button>` : ''}</div>`;
            })
            .join('')}</section>`,
      )
      .join(
        '',
      )}${selecting ? `<div class="selection-bar"><b>${selection.count().toLocaleString()} selected</b><button data-restore-selected ${busy || !selection.count() ? 'disabled' : ''}>Restore</button><button data-delete-selected class="danger" ${busy || !selection.count() ? 'disabled' : ''}>Delete forever</button></div>` : ''}`;
    describeRows(el, items);
    document.body.classList.toggle('selecting', selecting);
    el.querySelectorAll('img').forEach(
      (i) =>
        (i.onerror = () => {
          i.hidden = true;
        }),
    );
    el.onchange = (e) => {
      if (busy || !e.target.dataset.id) return;
      e.target.checked
        ? selection.add([e.target.dataset.id])
        : selection.remove([e.target.dataset.id]);
      draw();
    };
    el.onclick = act(async (e) => {
      const b = e.target.closest('button');
      if (!b || busy) return;
      const has = (k) => b.hasAttribute('data-' + k);
      if (!admin && !has('reason')) return;
      if (has('select')) {
        selecting = !selecting;
        if (!selecting) selection.clear();
        draw();
      } else if (has('all')) {
        selection.add(visible.map((i) => i.id));
        draw();
      } else if (has('reason')) {
        reason = b.dataset.reason;
        selection.clear();
        draw();
      } else if (has('restore')) await run([b.dataset.restore], 'restore');
      else if (has('restore-all'))
        await run(
          items.map((i) => i.id),
          'restore',
        );
      else if (has('restore-selected')) await run(selection.ids(), 'restore');
      else if (has('delete-selected')) await run(selection.ids(), 'delete');
      else if (has('empty')) await empty();
      else if (has('more')) {
        const box = document.createElement('section'),
          button = document.createElement('button');
        button.textContent = 'Delete forever';
        button.className = 'danger';
        box.append(button);
        const close = sheet(box, { anchor: b });
        button.onclick = act(async () => {
          close();
          await run([b.dataset.more], 'delete');
        });
      }
    });
  }
  const stopPress = longPress(el, '[data-bin-row]', (row) => {
    if (!admin || busy) return;
    selecting = true;
    selection.add([row.dataset.binRow]);
    draw();
  });
  const teardown = () => {
    stopped = true;
    cancel();
    unsubscribe();
    stopPress();
    window.removeEventListener('s6:changed', changed);
    if (el.isConnected) document.body.classList.remove('selecting');
    el.onclick = el.onchange = null;
  };
  window.addEventListener('s6:changed', changed);
  ctx.scope.signal.addEventListener('abort', teardown, { once: true });
  await load();
  return teardown;
}

export const render = ownedRender(renderPage);
