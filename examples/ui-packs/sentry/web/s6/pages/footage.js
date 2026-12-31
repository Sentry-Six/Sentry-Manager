import { showMove } from '/web/binResults.js';
import { icon } from '../icons.js';
import { ownedRender, scope } from '../core.js';
import { api, esc, act, sheet, api as send, toast as say } from '../core.js';
import { firstScan, FIRST_SCAN, FIRST_SCAN_MORE, shareTrouble } from '../status.js';
import {
  dayKey,
  carNow,
  dayLabel as labelOn,
  timeRange,
  timeLabel,
  size,
  duration,
  plural,
  categoryEntries,
  categoryCount,
} from '../format.js';
import { createSelection, longPress, changeScope } from '../selection.js';
import { open as datepicker } from './datepicker.js';
import { missingText, CAME_LATER, laterText, SPACE_LATER } from '/web/cleanupNotes.js';
import { ofOneDay, leftText, crossingHtml, runsOnText, movingText, driveGone, DRIVE_GONE, sayDriveGone, protectedOptions, PROTECTED_HELP, undoMove, UNDO_MS } from '/web/footageDays.js';
import { addHoursCss, dayView, hoursHtml, viewSwitchHtml, wireHours } from '/web/dayHours.js';
const HOUR_TAG = { sentry: 'category-Sentry', saved: 'category-Saved' };
const RUNS_ON =
  'It runs on past midnight into the next day, so it stays. Select the recording itself to move it.';
// Undo restores the recordings one by one: more than this many are left to the Recycle Bin page
const UNDO_MOST = 50;
const OPEN_BIN = {
  label: 'Open Recycle Bin',
  ms: UNDO_MS,
  run: () => {
    location.hash = '#/bin';
  },
};
/** The day a recording's last clip is of (its own day when the end is not known). */
export function lastDay(r) {
  const end = String(r.end || '').slice(0, 10);
  return end > r.day ? end : r.day;
}
/** A recording named from before the car set its clock, that reached the share after this day (as the server's trash-days). */
function cameLater(r, day, timezone) {
  return day >= '2018-10-01' && !!r.arrivedMs && dayKey(carNow(timezone, new Date(r.arrivedMs))) > day;
}
/** How far a day's speeds are read, for its tag. */
const unindexed = (x) => !!x?.clips && x.indexed < x.clips;
const indexText = (x) =>
  unindexed(x) ? 'Indexing ' + Math.round((100 * x.indexed) / x.clips) + '%' : '✓ Indexed';
const memories = new Map();
let lastVehicle;
export function clearFootageSelections() {
  for (const saved of memories.values()) {
    saved.selection.clear();
    saved.selecting = false;
  }
}
export async function playParams(base, day, rec) {
  if (!rec) return { day };
  const detail = await api(base + '/recordings/' + encodeURIComponent(rec.id));
  // a drive's folder can hold every day there is: its day and first clip go along
  // (an event has a folder of its own, and opens at the event)
  return {
    folder: detail.folderPath,
    ...(!detail.eventId && detail.startKey ? { day: detail.day, at: `${detail.startKey}~0` } : {}),
  };
}
async function renderPage(el, ctx) {
  const { api, confirmDialog, toast } = ctx.scope;
  const { current, state, alive } = ctx;
  const admin = (await api('/api/auth/me')).role === 'admin';
  let v = current();
  addHoursCss();
  if (!v) {
    el.innerHTML = admin
      ? '<h2>Add your car to get started.</h2><a href="#/settings/vehicle-new">Add your car</a>'
      : '<h2>No vehicles yet.</h2><p>An administrator can add a vehicle.</p>';
    return;
  }
  // (days go by the car's own clock, not this device's)
  const dayLabel = (day) => labelOn(day, carNow(v.timezone));
  const id = encodeURIComponent(v.id),
    base = `/api/vehicles/${id}`,
    query = new URLSearchParams(location.hash.split('?')[1] || '');
  if (lastVehicle !== v.id) {
    clearFootageSelections();
    lastVehicle = v.id;
  }
  let f = memories.get(v.id);
  if (!f) {
    f = {
      category: 'all',
      prot: '',
      from: '',
      to: '',
      offset: 0,
      selecting: false,
      selection: createSelection(),
      expanded: new Set(),
      dayRecs: new Map(),
      dayHours: new Map(),
      limits: new Map(),
    };
    memories.set(v.id, f);
  }
  // days picked; one day alone opens at once
  const pickDays = (range) => {
    changeScope(f, range);
    if (range.from && range.from === range.to) f.expanded.add(range.from);
  };
  if (query.has('from') || query.has('to')) {
    // (a day asked for by a link shows all of it: a filter left from before could hide it)
    pickDays({
      category: 'all',
      prot: '',
      from: query.get('from') || '',
      to: query.get('to') || '',
    });
    history.replaceState(null, '', '#/footage');
  }
  if (!admin) {
    f.selection.clear();
    f.selecting = false;
  }
  let stopped = false,
    drawSeq = 0,
    poll;
  const valid = () => alive() && !stopped;
  const params = (extra) =>
    new URLSearchParams({
      category: f.category,
      ...(f.prot ? { protected: f.prot } : {}),
      ...(f.from ? { from: f.from } : {}),
      ...(f.to ? { to: f.to } : {}),
      ...extra,
    });
  async function selectRecords(load) {
    const generation = f.selection.generation();
    const rows = await load();
    if (valid() && generation === f.selection.generation()) f.selection.add(rows.map((r) => r.id));
  }
  // "Select this day" never takes a recording that has clips of the next day too
  async function oneDay(day) {
    const { list, left } = ofOneDay(await records(day));
    if (left && valid()) toast(leftText(left));
    return list;
  }
  async function allRecords(extra = {}, options) {
    const all = [],
      scope = params().toString();
    for (let offset = 0; ; ) {
      const r = await api(`${base}/recordings?${params({ limit: 500, offset, ...extra })}`, options);
      if (!valid() || params().toString() !== scope) return [];
      all.push(...r.recordings);
      offset += r.recordings.length;
      if (offset >= r.total || !r.recordings.length) return all;
    }
  }
  async function records(day) {
    if (!f.dayRecs.has(day)) {
      const stamp = params().toString();
      const rows = await allRecords({ date: day });
      if (!valid() || stamp !== params().toString()) return [];
      f.dayRecs.set(day, rows);
    }
    return f.dayRecs.get(day);
  }
  // an open day shows its hours at first (web/dayHours.js); while selecting, always its recordings
  const byHour = (day) =>
    !f.selecting && dayView() === 'hours' && /^\d{4}-\d{2}-\d{2}$/.test(day);
  async function hours(day) {
    if (f.dayHours.get(day)) return;
    const stamp = params().toString();
    const q = new URLSearchParams({
      date: day,
      ...(f.category === 'all' ? {} : { category: f.category }),
      ...(f.prot ? { protected: f.prot } : {}),
    });
    // (one that could not be read says so, and is asked for again with the next draw)
    const got = await api(`${base}/hours?${q}`).catch(() => null);
    if (valid() && stamp === params().toString()) f.dayHours.set(day, got);
  }
  const hourLink = (day, hour, more = {}) =>
    '#/viewer?' +
    new URLSearchParams({ vehicle: v.id, day, hour: String(hour).padStart(2, '0'), ...more });
  function dayBody(day, recs, limit) {
    const head =
      f.selecting || !/^\d{4}-\d{2}-\d{2}$/.test(day)
        ? ''
        : `<div class="day-view">${viewSwitchHtml()}${admin && byHour(day) ? '<small>To protect, delete or look into one recording, pick By recording.</small>' : ''}</div>`;
    if (!byHour(day))
      return `${head}${recs.slice(0, limit).map(recording).join('')}${recs.length > limit ? `<button data-show-more="${day}">Show ${plural(recs.length - limit, 'more recording')}</button>` : ''}`;
    const got = f.dayHours.get(day);
    if (!got)
      return `${head}<p>The hours of this day could not be read. <button data-hours-again>Try again</button></p>`;
    if (!got.hours.length) return `${head}<p>No footage by the hour on this day.</p>`;
    return (
      head +
      hoursHtml(got.hours, {
        vehicleId: v.id,
        h24: state.h24,
        bytes: size,
        play: (h) => hourLink(day, h),
        export: (h) => hourLink(day, h, { export: '1' }),
        tag: (t) => `<span class="tag ${HOUR_TAG[t.kind] || ''}">${esc(t.text)}</span>`,
      })
    );
  }
  let pendingAction;
  const cancelAction = () => pendingAction?.abort();
  const unsubscribeSelection = f.selection.subscribe(cancelAction);
  const scopeToken = () =>
    JSON.stringify([current()?.id, f.category, f.prot, f.from, f.to, f.offset, f.selecting, f.selection.generation()]);
  // moving: to the Recycle Bin, where a recording that runs past midnight goes by its last day
  // (as the server's trash-days); how many stay for that is `continuing`, and `later` how many came after that day
  async function targets(ids, day, through, explicit, moving = false) {
    if (!admin) return null;
    cancelAction();
    const token = scopeToken();
    const wantedIds = ids && new Set(ids);
    const filter = day && !through && !f.from && !f.to ? { date: day } : {};
    // Selecting the results changes the selection, so the count has its own lifetime.
    const count = scope(scopeToken, { signal: ctx.scope.signal, alive: valid });
    pendingAction = count;
    const rows = await allRecords(filter, { signal: count.signal, timeout: 30000 }).finally(count.abort);
    if (!valid() || token !== scopeToken()) return null;
    const asked = rows.filter((r) =>
      day ? (through ? r.day <= day : r.day === day) : wantedIds.has(r.id),
    );
    if ((wantedIds && wantedIds.size !== asked.length) || new Set(asked.map((r) => r.id)).size !== asked.length) {
      toast('The list of recordings changed. Refresh Footage and try again.', true);
      return null;
    }
    const stays = new Set(
      day && through ? asked.filter((r) => !r.protected && cameLater(r, day, v.timezone)) : [],
    );
    const wanted =
      day && moving ? asked.filter((r) => lastDay(r) <= day && !stays.has(r)) : asked;
    const continuing = day && moving ? asked.filter(
      (r) => !r.protected && lastDay(r) > day && !stays.has(r),
    ).length : 0;
    if (explicit) {
      f.selection.clear();
      f.selection.add(wanted.map((r) => r.id));
    }
    const selected = wanted.filter((r) => f.selection.has(r.id) && !(moving && r.protected));
    const controller = scope(scopeToken, {
      signal: ctx.scope.signal,
      alive: valid,
    });
    pendingAction = controller;
    const stamp = scopeToken();
    const active = () => valid() && !controller.signal.aborted && stamp === scopeToken();
    return {
      ids: selected.map((r) => r.id),
      recs: selected,
      wholeDay: !!day,
      continuing,
      later: stays.size,
      active,
      signal: controller.signal,
    };
  }
  async function protect(ids, on, day, explicit = false) {
    const flow = await targets(ids, day, false, explicit || !!day);
    if (!flow?.active() || !flow.ids.length) return;
    const yes = await confirmDialog({
      title: on ? 'Protect recordings?' : 'Unprotect recordings?',
      body: `<p>${plural(flow.ids.length, 'recording')} will be ${on ? 'protected' : 'unprotected'}.</p>`,
      ok: on ? 'Protect' : 'Unprotect',
      signal: flow.signal,
    });
    if (!flow.active() || !yes) return;
    const out = await api(base + '/protect', {
      body: { ids: flow.ids, protected: on },
      signal: flow.signal,
    });
    if (!flow.active()) return;
    if (out.missing)
      toast((on ? 'Protected.' : 'Protection removed.') + missingText(out.missing), true);
    f.dayRecs.clear();
    f.dayHours.clear();
    await draw();
  }
  async function move(ids, day, through = false, explicit = false) {
    const { id: car, name } = v;
    const { category } = f;
    if (current()?.id !== car) return;
    const flow = await targets(ids, day, through, explicit || !!day, true);
    if (!flow?.active()) return;
    // the day's minutes in drives that run past midnight: counted by the server, moved only when
    // ticked (not with a filter that shows only some recordings of the days asked for)
    const ofDay = { day, through, category, crossing: 'only', waitForResult: true };
    const crossing =
      day && !f.prot && !f.from && !f.to
        ? (await api(base + '/trash-days', { body: { ...ofDay, preview: true }, signal: flow.signal, timeout: 30000 })).crossing
        : null;
    if (!flow.active()) return;
    if (!flow.ids.length && !crossing) {
      toast(flow.continuing ? RUNS_ON : flow.later ? CAME_LATER : 'Nothing to move. Protected recordings stay.');
      return;
    }
    const body = { ids: flow.ids };
    // Include the largest possible checkbox value in the server's 1 MiB limit.
    if (new TextEncoder().encode(JSON.stringify({ ...body, withCan: true })).length > 1024 * 1024) {
      toast('Too many recordings. Select fewer and try again.', true);
      return;
    }
    const preview = flow.ids.length
      ? await api(base + '/trash-preview', {
          body,
          signal: flow.signal,
          timeout: 30000,
        })
      : { recordings: 0, can: null };
    if (!flow.active() || (await api('/api/auth/me', { signal: flow.signal })).role !== 'admin' || !flow.active()) return;
    if (preview.recordings !== flow.ids.length) {
      toast('The list of recordings changed. Refresh Footage and try again.', true);
      return;
    }
    let withCan = false,
      withCrossing = false;
    const can = preview.recordings ? preview.can : null;
    const label = esc(name || car) + (!day && flow.recs.length === 1 ? ' · ' + esc(flow.recs[0].start || flow.recs[0].day) : '');
    const yes = await confirmDialog({
      title: through ? 'Move this day and older?' : 'Move to Recycle Bin?',
      body: `<p>${label}</p><p>${day ? `${esc(day)}${through ? ' and older' : ''}${category === 'all' ? '' : ' · ' + esc(category)}. ` : ''}${preview.recordings ? `${plural(preview.recordings, 'recording')} will move to the Recycle Bin. ` : ''}Protected recordings stay.${runsOnText({ continuing: flow.continuing, crossing })}${laterText(flow.later)} You can restore the footage until you empty the bin, or until your cleanup rule does if it is set to. ${SPACE_LATER}</p>${crossingHtml({ recordings: preview.recordings, crossing: crossing && { ...crossing, can: null } }, through, size)}${can ? `<label><input type="checkbox" name="withCan" ${can.skip ? 'disabled' : ''}> Also delete CAN data for the whole recordings (${Number(can.logs || 0).toLocaleString()} logs)</label><p class="danger">${can.skip ? esc(can.skip) : 'CAN data is permanently deleted now. It does not come back if you restore the footage.'}</p>` : ''}`,
      ok: 'Move to Recycle Bin',
      danger: true,
      signal: flow.signal,
      onConfirm: (form) => {
        withCan = !!can && !can.skip && !!form.elements.withCan?.checked;
        withCrossing = !!crossing && !!form.querySelector('[data-crossing]')?.checked;
      },
    });
    if (!flow.active() || !yes) return;
    if (!preview.recordings && !withCrossing) return;
    const out = preview.recordings
      ? await api(base + '/trash', { body: withCan ? { ...body, withCan } : body, signal: flow.signal })
      : { moved: [] };
    // A split recording needs attention before another move. Report the first result
    // even when the separate request for the minutes across midnight fails.
    let part = null;
    if (withCrossing && flow.active() && !out.stopped && !out.partial?.length) {
      try {
        const { crossing: now } = await api(base + '/trash-days', { body: { ...ofDay, preview: true }, signal: flow.signal, timeout: 30000 });
        if (!flow.active()) return;
        if (now && ['recordings', 'minutes', 'bytes'].some((k) => now[k] !== crossing[k]))
          throw new Error('The list of recordings changed. Refresh Footage and try again.');
        part = now ? await api(base + '/trash-days', { body: ofDay, signal: flow.signal }) : { started: false };
      } catch (error) {
        if (!flow.active()) return;
        part = { stopped: error.message };
      }
    }
    if (!flow.active()) return;
    f.selection.clear();
    f.dayRecs.clear();
    f.dayHours.clear();
    const moved = out.moved || [];
    const undo = !flow.wholeDay && moved.length > 0 && moved.length <= UNDO_MOST && !part;
    const problem = out.partial?.length || out.stopped || out.skipped?.some((row) => row.message || row.reason);
    const result = problem ? showMove(out)
      : `${plural(moved.length, 'recording')} moved to the Recycle Bin.${out.skipped?.length ? ' ' + out.skipped.length + ' skipped.' : ''}`;
    const minutes = !part ? '' : part.started
      ? ` Moving ${movingText(part, size)}. Activity shows the progress.`
      : part.moved || part.stopped || part.partial?.length
        ? ` Minutes across midnight — ${showMove(part)}`
        : part.started === false ? ' Nothing was moved across midnight.' : ' Could not confirm the move across midnight.';
    const movedAny = moved.length || part?.started || part?.moved?.length;
    const failed = out.stopped || out.partial?.length || part?.stopped || part?.partial?.length;
    toast(
      `${part && !moved.length && !out.skipped?.length ? '' : result}${minutes}${out.can?.skip ? ' CAN data was not deleted: ' + out.can.skip : out.can ? ' ' + out.can.removed + ' CAN logs permanently deleted.' : ''}${undo && out.can?.removed ? ' Undo brings back only the footage.' : ''}${movedAny ? ' ' + SPACE_LATER : ''}`.trim(),
      !!failed,
      undo
        ? { label: 'Undo', ms: UNDO_MS, run: () => putBack(car, flow.recs, out.itemIds ?? out.items ?? []) }
        : moved.length || part || failed
          ? OPEN_BIN
          : null,
    );
    await draw();
  }
  // (Undo works after this page was left too: so not by the page's own scope)
  async function putBack(car, recs, items) {
    const back = await undoMove(car, recs, items, send);
    if (!back) return;
    say(back.text, !back.ok);
    if (!valid()) return;
    f.dayRecs.clear();
    f.dayHours.clear();
    await draw();
  }
  async function details(rec) {
    const d = await api(base + '/recordings/' + encodeURIComponent(rec.id));
    if (!valid()) return;
    const panel = document.createElement('section');
    panel.innerHTML = `<h2>Files and details</h2><p>${esc(d.folderPath)}</p>${d.files.map((x) => `<div class="row"><a class="grow" href="/api/media?path=${encodeURIComponent(x.path)}" download>${esc(x.rel)}</a><span>${size(x.size)}</span></div>`).join('')}`;
    sheet(panel);
  }
  function menu(anchor, actions) {
    const panel = document.createElement('section');
    panel.className = 'more-list';
    for (const [label, action] of actions) {
      const b = document.createElement('button');
      b.textContent = label;
      b.onclick = act(async () => {
        close();
        await action();
      });
      panel.append(b);
    }
    const close = sheet(panel, { anchor });
  }
  const play = async (day, rec) => {
    const params = await playParams(base, day, rec);
    if (valid()) location.hash = '#/viewer?' + new URLSearchParams(params);
  };
  function recording(r) {
    // (an event can hold only its event.json or event.mp4: nothing to play)
    const none = r.clipCount === 0,
      picture = `<img loading="lazy" alt="" src="${base}/recordings/${encodeURIComponent(r.id)}/thumbnail">`;
    return `<div class="recording row">${f.selecting ? `<input type="checkbox" data-rec="${esc(r.id)}" aria-label="Select recording at ${esc(timeLabel(r.start, state.h24))}" ${f.selection.has(r.id) ? 'checked' : ''}>` : ''}${none ? `<div class="thumb-play recording-thumb">${picture}</div>` : `<button class="thumb-play recording-thumb" data-play-rec="${esc(r.id)}" aria-label="Play recording">${picture}<span aria-hidden="true">${icon('play_fill')}</span></button>`}<div class="grow"><b>${esc(timeRange(r.start, r.end || r.start, state.h24))}</b> <span class="tag category-${esc(r.category)}">${r.category === 'Recent' ? 'Driving' : esc(r.category)}</span><p>${r.eventAt ? 'Event at ' + esc(timeLabel(r.eventAt, state.h24)) + ' · ' : ''}<span class="value">${none ? 'No camera clips' : duration(r.minutes)}</span> · <span class="value">${size(r.bytes)}</span>${r.can ? ' · CAN' : ''}${r.protected ? ' · Protected' : ''}</p></div>${none ? '' : `<button class="play-button" data-play-rec="${esc(r.id)}" aria-label="Play recording">${icon('play_fill')}</button>`}<button class="icon-button" data-menu-rec="${esc(r.id)}" aria-label="Recording actions">${icon('more_horiz')}</button></div>`;
  }
  // A tick changes only what the page keeps itself: the boxes, the count and the buttons, as
  // draw() below shows them. Nothing is asked of the server for it.
  function showPicked() {
    const n = f.selection.count();
    document
      .querySelectorAll('.footage-actions .selected-count, .selection-bar .selected-count')
      .forEach((x) => (x.textContent = `${n.toLocaleString()} selected`));
    el.querySelectorAll('.selection-bar button').forEach((x) => (x.disabled = !n));
    el.querySelectorAll('[data-rec]').forEach((x) => (x.checked = f.selection.has(x.dataset.rec)));
    el.querySelectorAll('[data-day-check]').forEach((x) => {
      const state = f.selection.dayState(dayIds(x.dataset.dayCheck));
      x.checked = state === 'all';
      x.indeterminate = state === 'some';
      x.dataset.mixed = String(state === 'some');
    });
  }
  /** The recordings a day's box stands for: not those that run on into the next day, if it has others. */
  function dayIds(day) {
    const recs = f.dayRecs.get(day) || [],
      one = ofOneDay(recs).list;
    return (one.length ? one : recs).map((r) => r.id);
  }
  /** Why no day is shown, as plain text. */
  function noDays(d) {
    if (d.error && !driveGone(d.error)) return d.error;
    if (firstScan(v)) return `${FIRST_SCAN} ${FIRST_SCAN_MORE}`;
    if (!v.inventory) return v.scanError || 'The footage has not been read yet.';
    return f.category !== 'all' || f.prot || f.from || f.to
      ? 'No footage matches these filters.'
      : 'No footage has been found yet.';
  }
  // The days as last read, and what was asked for them. keep: only the selection or an open row
  // changed, so they are drawn again as they are (a read on its way empties this: it is never lost).
  let daysRead = null;
  let lastPass, // the speed index as last seen: 'running', or when it finished
    tagsAt = 0; // when the days' index tags were last read
  async function draw(keep = false) {
    const ticket = ++drawSeq;
    const asked = params({ limit: 30, offset: f.offset }).toString();
    const kept = keep && daysRead?.asked === asked ? daysRead.d : null;
    if (!kept) daysRead = null;
    const d = kept || (await api(base + '/days?' + asked));
    if (!valid() || ticket !== drawSeq) return;
    if (!kept) tagsAt = Date.now();
    daysRead = { asked, d };
    const lastOffset = d.total > 0 ? Math.floor((d.total - 1) / 30) * 30 : 0;
    if (f.offset > lastOffset) {
      f.offset = lastOffset;
      return draw();
    }
    // (a few days at a time: one after another, 30 of them kept the page waiting)
    for (let i = 0; i < d.days.length; i += 6) {
      if (!valid() || ticket !== drawSeq) return;
      await Promise.all(
        d.days.slice(i, i + 6).map(({ day }) => {
          if (f.expanded.has(day) && byHour(day)) return hours(day);
          return f.expanded.has(day) || f.selecting ? records(day) : null;
        }),
      );
    }
    if (!valid() || ticket !== drawSeq) return;
    const pager = () =>
      `<div class="row pager"><span class="grow">Days ${(d.total ? f.offset + 1 : 0).toLocaleString()}–${Math.min(f.offset + 30, d.total).toLocaleString()} of ${d.total.toLocaleString()}</span><button data-prev ${f.offset === 0 ? 'disabled' : ''} aria-label="Previous days">‹</button><button data-next ${f.offset + 30 >= d.total ? 'disabled' : ''} aria-label="Next days">›</button></div>`;
    el.innerHTML = `${!v.share?.healthy ? `<div class="card bad">Can't reach your footage share. ${esc(shareTrouble(v.share))}</div>` : ''}<div class="toolbar footage-actions"><a class="index-pill index-desktop" data-index href="#/activity" hidden></a><div class="grow"></div><a class="trips-link" href="#/drives">Trips & map</a>${f.selecting ? `<button data-all>Select all</button><b class="selected-count">${f.selection.count().toLocaleString()} selected</b>` : ''}${admin ? `<button data-select>${f.selecting ? 'Done' : 'Select'}</button>` : ''}</div><div class="toolbar footage-filters"><div class="segments">${['all', 'Recent', 'Sentry', 'Saved', ...(v.inventory?.byCategory?.Other ? ['Other'] : [])].map((k) => `<button data-category="${k}" class="${f.category === k ? 'active' : ''}">${k === 'all' ? 'All' : k === 'Recent' ? 'Driving' : k} <small>${Number(k === 'all' ? v.inventory?.recordings || 0 : v.inventory?.byCategory?.[k]?.recordings || 0).toLocaleString()}</small></button>`).join('')}</div><button data-date>${f.from || f.to ? esc((f.from ? dayLabel(f.from) : 'Any start') + ' – ' + (f.to ? dayLabel(f.to) : 'Any end')) : 'Any date'}</button><select data-prot aria-label="Protected" title="${esc(PROTECTED_HELP)}">${protectedOptions(f.prot)}</select>${f.from || f.to ? '<button data-clear-date aria-label="Clear date range">×</button>' : ''}${pager()}</div><a class="index-pill index-phone" data-index href="#/activity" hidden></a>${driveGone(d.error) ? `<div class="card bad">${esc(d.error)}${admin ? ` <button data-drive-gone>${DRIVE_GONE.button}</button>` : ''}</div>` : ''}${d.days.length ? '' : `<div class="empty">${esc(noDays(d))}</div>`}${d.days
      .map((day) => {
        const recs = f.dayRecs.get(day.day) || [],
          selected = f.selection.dayState(dayIds(day.day)),
          limit = f.limits.get(day.day) || 5;
        return `<article class="card day" data-day="${day.day}"><div class="row day-summary">${f.selecting ? `<input type="checkbox" data-day-check="${day.day}" data-mixed="${selected === 'some'}" ${selected === 'all' ? 'checked' : ''} aria-label="Select ${esc(dayLabel(day.day))}">` : ''}<button class="thumb-play day-thumb" data-play-day="${day.day}" aria-label="Play day"><img loading="lazy" alt="" src="${base}/recordings/${encodeURIComponent(day.thumbId)}/thumbnail"><span aria-hidden="true">${icon('play_fill')}</span></button><button class="grow day-toggle" data-expand="${day.day}" aria-expanded="${f.expanded.has(day.day)}"><b>${esc(dayLabel(day.day))}</b><p>${categoryEntries(
          day.byCategory,
        )
          .map(
            ([k, n]) => `<span class="tag category-${esc(k)}">● ${esc(categoryCount(k, n))}</span>`,
          )
          .join(
            '',
          )}${day.archive?.state === 'filling' ? '<span class="tag arriving">Still arriving</span>' : ''}${day.protected ? '<span class="tag">' + Number(day.protected).toLocaleString() + ' protected</span>' : ''}${day.canRecordings ? '<span class="tag">CAN</span>' : ''}${day.speedIndex?.clips ? `<span class="tag" data-day-index="${day.day}">${indexText(day.speedIndex)}</span>` : ''}</p><small><span class="value">${duration(day.minutes)}</span> · <span class="value">${plural(day.cameras, 'camera')}</span> · <span class="value">${size(day.bytes)}</span></small></button></div><div class="day-actions"><button class="play-button" data-play-day="${day.day}" aria-label="Play day">${icon('play_fill')}</button><button class="icon-button" data-menu-day="${day.day}" aria-label="Day actions">${icon('more_horiz')}</button></div><button class="expand-count" data-expand="${day.day}" aria-expanded="${f.expanded.has(day.day)}">${icon(f.expanded.has(day.day) ? 'expand_more' : 'chevron_right')}<span>${plural(day.recordings, 'recording')}</span></button>${f.expanded.has(day.day) ? `<div class="day-recs">${dayBody(day.day, recs, limit)}</div>` : ''}</article>`;
      })
      .join(
        '',
      )}${pager()}${f.selecting ? `<div class="selection-bar"><b class="selected-count">${f.selection.count().toLocaleString()} selected</b><button data-protect ${f.selection.count() ? '' : 'disabled'}>Protect</button><button data-unprotect ${f.selection.count() ? '' : 'disabled'}>Unprotect</button><button data-move ${f.selection.count() ? '' : 'disabled'}><span class="desktop-label">Move to Recycle Bin</span><span class="phone-label">Move to Bin</span></button><button data-deselect ${f.selection.count() ? '' : 'disabled'}>Deselect all</button></div>` : ''}`;
    const headerActions = document.getElementById('page-actions');
    if (headerActions) {
      headerActions.replaceChildren(el.querySelector('.footage-actions'));
    }
    document.body.classList.toggle('selecting', f.selecting);
    el.querySelectorAll('[data-mixed=true]').forEach((x) => (x.indeterminate = true));
    el.querySelectorAll('img').forEach(
      (x) =>
        (x.onerror = () => {
          x.hidden = true;
        }),
    );
    el.onclick = act(async (e) => {
      const b = e.target.closest('button');
      if (!b) return;
      const has = (k) => b.hasAttribute('data-' + k),
        day = b.dataset.expand || b.dataset.playDay || b.dataset.menuDay || b.dataset.showMore;
      if (!admin && ['select', 'all', 'deselect', 'protect', 'unprotect', 'move', 'drive-gone'].some(has)) return;
      if (has('drive-gone')) {
        if (await sayDriveGone(v.id, api, confirmDialog)) toast('Looking through the footage again…');
        return;
      }
      let keep = false; // whether the days read before still answer the page
      if (has('select')) {
        f.selecting = !f.selecting;
        if (!f.selecting) f.selection.clear();
        keep = true;
      } else if (has('all')) {
        await selectRecords(() => allRecords());
        if (valid()) showPicked();
        return;
      } else if (has('deselect')) {
        f.selection.clear();
        showPicked();
        return;
      } else if (has('category')) {
        changeScope(f, { category: b.dataset.category });
      } else if (has('prev')) f.offset = Math.max(0, f.offset - 30);
      else if (has('next')) f.offset += 30;
      else if (has('expand')) {
        if (f.expanded.has(day)) f.expanded.delete(day);
        else f.expanded.add(day);
        keep = true;
      } else if (has('hours-again')) {
        keep = true; // (drawn again below, which asks for them)
      } else if (has('show-more')) {
        f.limits.set(day, (f.dayRecs.get(day) || []).length);
        keep = true;
      } else if (has('date')) {
        datepicker(b, {
          from: f.from,
          to: f.to,
          now: carNow(v.timezone),
          daysWithFootage: new Set(d.dates),
          getSummary: async (range) => {
            const out = await api(
              base +
                '/days?' +
                new URLSearchParams({
                  category: f.category,
                  ...(f.prot ? { protected: f.prot } : {}),
                  ...range,
                  limit: 1,
                }),
            );
            return { days: out.total, recordings: out.recordings };
          },
          onApply: (range) => {
            pickDays(range);
            draw().catch((e) => toast(e.message, true));
          },
        });
        return;
      } else if (has('clear-date')) {
        changeScope(f, { from: '', to: '' });
      } else if (has('play-day')) {
        await play(day);
        return;
      } else if (has('menu-day')) {
        menu(b, [
          ['Play day', () => play(day)],
          ...(admin
            ? [
                [
                  'Select this day',
                  async () => {
                    f.selecting = true;
                    await selectRecords(() => oneDay(day));
                    await draw(true);
                  },
                ],
                ['Protect every recording', () => protect(null, true, day)],
                ['Move day to Recycle Bin', () => move(null, day)],
                ['Move this day and older…', () => move(null, day, true)],
              ]
            : []),
        ]);
        return;
      } else if (has('protect')) {
        await protect(f.selection.ids(), true);
        return;
      } else if (has('unprotect')) {
        await protect(f.selection.ids(), false);
        return;
      } else if (has('move')) {
        await move(f.selection.ids());
        return;
      } else if (has('menu-rec') || has('play-rec')) {
        const r = [...f.dayRecs.values()]
          .flat()
          .find((r) => r.id === (b.dataset.menuRec || b.dataset.playRec));
        if (!r) return;
        if (has('play-rec')) await play(r.day, r);
        else
          menu(b, [
            ...(admin
              ? [
                  [
                    r.protected ? 'Unprotect' : 'Protect',
                    () => protect([r.id], !r.protected, null, true),
                  ],
                  ['Move to Recycle Bin', () => move([r.id], null, false, true)],
                ]
              : []),
            ['Files and details', () => details(r)],
          ]);
        return;
      } else return;
      await draw(keep);
    });
    if (headerActions) headerActions.onclick = el.onclick;
    el.onchange = act(async (e) => {
      const x = e.target;
      if (x.dataset.dayCheck) {
        const generation = f.selection.generation();
        const ids = (await (x.checked ? oneDay : records)(x.dataset.dayCheck)).map((r) => r.id);
        if (!valid() || generation !== f.selection.generation()) return;
        x.checked ? f.selection.add(ids) : f.selection.remove(ids);
        showPicked();
        return;
      } else if (x.dataset.rec) {
        x.checked ? f.selection.add([x.dataset.rec]) : f.selection.remove([x.dataset.rec]);
        showPicked();
        return;
      } else if (x.dataset.prot !== undefined) {
        changeScope(f, { prot: x.value });
      } else return;
      await draw();
    });
    await indexStatus();
  }
  async function indexStatus() {
    if (!valid()) return;
    try {
      const s = await api('/api/speeds/status');
      for (const chip of document.querySelectorAll('[data-index]')) {
        if (!valid()) return;
        chip.hidden = !s.running && !s.later;
        chip.textContent = s.running
          ? 'Indexing speed data' +
            (s.total ? ' · ' + Math.round((100 * s.done) / s.total) + '%' : '…')
          : s.later
            ? 'Older days: speeds after the conversion'
            : '';
      }
      // the days' own tags: once when a pass has finished, and now and then while one runs
      const pass = s.running ? 'running' : String(s.finishedAt);
      const due = s.running
        ? Date.now() - tagsAt >= 30000
        : lastPass !== undefined && pass !== lastPass;
      if (due) await indexTags();
      lastPass = pass; // (not after a read that failed: the next look tries again)
    } catch {}
  }
  /** The index tags of the days shown, read again and changed in place. */
  async function indexTags() {
    const shown = daysRead;
    if (!shown?.d.days.some((x) => unindexed(x.speedIndex))) return;
    tagsAt = Date.now();
    const fresh = await api(base + '/days?' + shown.asked);
    if (!valid() || shown.d !== daysRead?.d) return;
    for (const day of shown.d.days) {
      const now = fresh.days.find((x) => x.day === day.day)?.speedIndex;
      if (!now) continue;
      day.speedIndex = now;
      const tag = el.querySelector(`[data-day-index="${day.day}"]`);
      if (tag) tag.textContent = indexText(now);
    }
  }
  const visible = () => {
    if (!document.hidden) indexStatus();
  };
  const changed = () => {
    if (!valid()) return;
    v = current();
    f.dayRecs.clear();
    f.dayHours.clear();
    draw().catch((e) => toast(e.message, true));
  };
  window.addEventListener('s6:changed', changed);
  const stopHours = wireHours(el, {
    onView: (view) => {
      const day = document.activeElement?.closest?.('article[data-day]')?.dataset.day;
      draw()
        // (drawn anew: the focus goes back to the switch of that day)
        .then(() => day && el.querySelector(`article[data-day="${day}"] [data-dh-view="${view}"]`)?.focus({ preventScroll: true }))
        .catch((e) => toast(e.message, true));
    },
  });
  const stopPress = longPress(el, '[data-day]', (row) => {
    if (!admin) return;
    f.selecting = true;
    selectRecords(() => oneDay(row.dataset.day))
      .then(() => {
        return draw(true);
      })
      .catch((e) => toast(e.message, true));
  });
  const teardown = () => {
    cancelAction();
    unsubscribeSelection();
    stopPress();
    stopHours();
    window.removeEventListener('s6:changed', changed);
    stopped = true;
    clearInterval(poll);
    document.removeEventListener('visibilitychange', visible);
    const actions = document.getElementById('page-actions');
    if (actions && actions.onclick === el.onclick) {
      document.body.classList.remove('selecting');
      actions.replaceChildren();
      actions.onclick = null;
    }
    el.onclick = el.onchange = null;
  };
  ctx.scope.signal.addEventListener('abort', teardown, { once: true });
  await draw();
  if (!valid()) return teardown;
  // (a hidden tab asks nothing; it catches up when shown)
  poll = setInterval(() => {
    if (!document.hidden) indexStatus();
  }, 5000);
  document.addEventListener('visibilitychange', visible);
  return teardown;
}

export const render = ownedRender(renderPage);
