import { showMove } from '/web/binResults.js';
// Footage: a calendar of days with pictures. Tap a day to see what the car
// recorded, play it, keep it safe (protect) or move it to the Recycle Bin.

import { api, esc, enc, icon, bytes, plural, dayTitle, dayShort, niceTime, CATEGORY, CODEC, chip, emptyState, confirmDialog, toast, fail, busy, ago, store, liveDraw, wall, footMinutes, hourOpts, clockPref, reducedMotion } from '../core.js';
import { state, vehicle, setVehicle, vehiclePicker, loadVehicles } from '../state.js';
import { go } from '../app.js';
import { mountSentryUsb } from '/web/sentryUsb.js';
import { missingText, CAME_LATER, laterText, SPACE_LATER } from '/web/cleanupNotes.js';
import { reasonText } from '/web/eventWords.js';
import { footageBack, leaveFootage, watchLeaving } from '/web/footagePlace.js';
import { addHoursCss, dayView, viewSwitchHtml, hoursHtml, wireHours } from '/web/dayHours.js';
import { lastDay, ofOneDay, leftText, crossingHtml, crossingChecked, runsOnText, movingText, driveGone, DRIVE_GONE, sayDriveGone, PROTECTED_HELP, undoMove, UNDO_MS } from '/web/footageDays.js';

/** A recording's place tag: at the saved place it started and ended at, else from one and/or to one. */
const placeText = (r) => (r.place ? `at ${r.place}` : r.from && r.to ? `${r.from} → ${r.to}` : r.from ? `from ${r.from}` : r.to ? `to ${r.to}` : '');

// the Sentry USB line's tag, in this pack's chips (web/sentryUsb.js)
const USB_TAG = { ok: 'chip chip-good', busy: 'chip chip-teal', wait: 'chip chip-slate', bad: 'chip chip-warn', stale: 'chip chip-grey' };
let usb = null;

// "Also delete its CAN data" in a footage delete confirmation: shown only when a CAN Bridge key is
// mapped to the car (can: the server's count, null otherwise), unticked; those logs go for good, now
const canWithHtml = (can, whole) => (!can ? '' : `<label class="check can-with"><input type="checkbox" data-with-can${can.skip ? ' disabled' : ''}> Also delete CAN data${whole ? ' for the whole recordings' : ''} (${plural(can.logs || 0, 'log')})</label>
  <p class="muted small can-with-note">${can.skip ? `Not possible right now: ${esc(can.skip)}.` : 'The CAN logs are deleted for good now: they do not come back if you restore the footage from the Recycle Bin.'}${can.kept ? ` ${plural(can.kept, 'log')} of minutes that other footage still covers stay${can.kept === 1 ? 's' : ''}.` : ''}</p>`);
const withCanChecked = () => Boolean(document.querySelector('[data-with-can]')?.checked);
const canToast = (c) => (!c ? '' : c.skip ? ` Its CAN data was not deleted: ${c.skip}.` : ` ${plural(c.removed, 'CAN log')} deleted${c.pending ? ` (${c.pending} still arriving stay)` : ''}.`);

// Keep the request tied to the car and filters that were on screen at the click.
function moveTarget(v, here, filters) {
  const { id, name, timezone } = v;
  const stamp = JSON.stringify(filters());
  const active = () => here() && vehicle()?.id === id && stamp === JSON.stringify(filters());
  return { id, name: name || id, timezone, base: `/api/vehicles/${encodeURIComponent(id)}`, active };
}

const changedList = 'The list of recordings changed. Refresh Footage and try again.';
async function previewMove({ base, active }, ids) {
  // Both the count and the move have to fit the server's 1 MiB JSON limit.
  if (new TextEncoder().encode(JSON.stringify({ ids, withCan: true })).length > 1024 * 1024)
    throw new Error('Too many recordings. Select fewer and try again.');
  const out = ids.length ? await api(base + '/trash-preview', { body: { ids }, previewWhile: active }) : { recordings: 0 };
  if (out.recordings !== ids.length) throw new Error(changedList);
  if (!active() || (await api('/api/auth/me', { previewWhile: active })).role !== 'admin' || !active()) return null;
  return out;
}

// The day count alone cannot identify recordings. Read every page, including recordings
// hidden by other filters. Never include a drive's next day or a later arrival.
async function previewDay(target, req) {
  const { base, timezone, active } = target;
  const { day, through, category } = req;
  const preview = await api(base + '/trash-days', { body: { ...req, preview: true, crossing: true }, previewWhile: active });
  if (!active()) return null;
  const ids = [];
  let size = 0;
  if (preview.recordings) {
    const q = new URLSearchParams({ category, [through ? 'to' : 'date']: day, limit: 500 });
    for (let offset = 0; ; ) {
      q.set('offset', offset);
      const page = await api(`${base}/recordings?${q}`, { previewWhile: active });
      if (!active()) return null;
      for (const r of page.recordings) {
        if (r.protected || lastDay(r) > day || (!through && r.day !== day) || (category !== 'all' && r.category !== category)) continue;
        if (through && day >= '2018-10-01' && r.arrivedMs &&
            new Date(r.arrivedMs).toLocaleDateString('sv-SE', { timeZone: timezone || 'UTC' }) > day) continue;
        ids.push(r.id);
        size += r.bytes;
      }
      offset += page.recordings.length;
      if (offset >= page.total) break;
      if (!page.recordings.length) throw new Error(changedList);
    }
  }
  if (ids.length !== preview.recordings || new Set(ids).size !== ids.length || size !== preview.bytes) throw new Error(changedList);
  const exact = await previewMove(target, ids);
  if (!exact) return null;
  // Only the whole recordings have an ID-based CAN preview and move.
  return { ...preview, ids, can: exact.can, crossing: preview.crossing && { ...preview.crossing, can: null } };
}

async function moveDay({ base, active }, req, preview, withCan, crossing) {
  const { ids } = preview;
  const out = ids.length ? await api(base + '/trash', { body: { ids, ...(withCan ? { withCan: true } : {}) } }) : null;
  const results = out ? [out] : [];
  // The day route is only for the checked minutes. Recount them before moving them.
  if (crossing && active() && !out?.stopped && !out?.partial?.length) {
    const body = { ...req, crossing: 'only', waitForResult: true };
    try {
      const { crossing: now } = await api(base + '/trash-days', { body: { ...body, preview: true }, previewWhile: active });
      if (now && ['recordings', 'minutes', 'bytes'].some((k) => now[k] !== preview.crossing[k])) throw new Error(changedList);
      if (active()) results.push(now ? await api(base + '/trash-days', { body }) : { started: false });
    } catch (err) { results.push({ stopped: err.message }); }
  }
  const moved = results.some((r) => r.started || r.moved?.length);
  const failed = results.some((r) => r.stopped || r.partial?.length || (!r.moved?.length && r.started !== false && !r.started));
  const message = results.map((r, i) => {
    if (r.started) return `Moving ${movingText(r, bytes)} to the Recycle Bin. Activity shows the progress.`;
    if (r.moved || r.stopped || r.partial?.length) return (i ? 'Minutes across midnight — ' : '') + showMove(r) + canToast(r.can);
    if (r.started === false) return i ? 'Nothing was moved across midnight.' : 'Nothing was moved.';
    return 'Could not confirm the move. Check the Recycle Bin before trying again.';
  }).join(' ');
  return { message, moved, failed };
}

// "Index speeds": start the speed graph's index now; the button shows how far it is
async function followIndex(b, start) {
  if (!b || b.dataset.following) return;
  b.dataset.following = '1';
  const label = b.innerHTML;
  try {
    let s = start ? await api('/api/speeds/index', { body: {} }) : await api('/api/speeds/status');
    const was = s.running;
    while (s.running && b.isConnected) {
      b.disabled = true;
      b.textContent = s.total ? `Indexing ${s.done.toLocaleString()} / ${s.total.toLocaleString()}` : 'Indexing…';
      await new Promise((r) => setTimeout(r, 3000));
      s = await api('/api/speeds/status');
    }
    if (b.isConnected && (start || was)) toast(`${s.last ? `Speeds indexed for ${s.last.toLocaleString()} clip${s.last === 1 ? '' : 's'}.` : s.failed || s.later ? '' : 'Every clip is indexed already.'}${s.failed ? ` ${s.failed.toLocaleString()} clip${s.failed === 1 ? '' : 's'} could not be read.` : ''}${s.later ? ' Older days are read when the conversion ends.' : ''}`.trim());
  } catch (err) {
    if (start) toast(err.message);
  } finally {
    b.innerHTML = label;
    b.disabled = false;
    delete b.dataset.following;
  }
}

export const thumbUrl = (vid, rid) => `/api/vehicles/${enc(vid)}/recordings/${enc(rid)}/thumbnail`;
const DAYS_PAGE = 30;
const CATS = [['all', 'Everything'], ['Recent', 'Drives'], ['Sentry', 'Sentry'], ['Saved', 'Saved'], ['Other', 'Other']];

// a live update waits while something is being typed or picked
const typing = () => Boolean(document.activeElement?.matches?.('input:not([type=checkbox]), select, textarea') || document.querySelector('dialog[open]'));
// onlyProtected: '' (any), '1' or 'nostar' (protected, but no star marks it)
// shown: how many days "Show older days" has opened (kept while the app is open: Back does not fold them up)
const view$ = { category: 'all', onlyProtected: '', month: null, shown: DAYS_PAGE };

/** Footage on one day of a vehicle with every recording listed: no filter chosen earlier hides the one looked for. */
export function openWholeDay(vehicleId, day) {
  view$.category = 'all';
  view$.onlyProtected = '';
  setVehicle(vehicleId);
  go(`#/footage/${enc(day)}?vehicle=${enc(vehicleId)}`);
}

function catChips(d) {
  return Object.entries(d.byCategory || {}).map(([c, n]) => chip(plural(n, (CATEGORY[c] || CATEGORY.Other).word, (CATEGORY[c] || CATEGORY.Other).many), (CATEGORY[c] || CATEGORY.Other).tone)).join('');
}
function encodedChip(e) {
  if (!e || !e.clips || !e.encoded) return '';
  return chip(e.encoded === e.clips ? `Smaller format${e.codecs?.length ? ` (${e.codecs.map((c) => CODEC[c] || c).join(' + ')})` : ''}` : `${e.encoded} of ${e.clips} clips converted`, 'teal', 'sparkle');
}

/** Moves recordings to the Recycle Bin, offering Undo (restore) after. */
export async function moveToBin(v, recs, { admin, alive } = {}) {
  const target = moveTarget(v, () => admin && alive(), () => [view$.category, view$.onlyProtected]);
  if (!target.active() || !recs.length) return false;
  const selected = recs.length;
  recs = recs.filter((r) => !r.protected);
  if (!recs.length) { toast('Nothing to move. Protected recordings stay where they are.'); return false; }
  const total = recs.reduce((n, r) => n + (r.bytes || 0), 0);
  const targetIds = recs.map((r) => r.id);
  const label = esc(target.name) + (recs.length === 1 ? ' · ' + esc(recs[0].start || recs[0].day) : '');
  let preview;
  try { preview = await previewMove(target, targetIds); } catch (err) { fail(err); return false; }
  if (!preview || !target.active()) return false;
  const can = preview.can;
  if (!(await confirmDialog({
    active: target.active,
    title: recs.length === 1 ? 'Move this to the Recycle Bin?' : `Move ${plural(recs.length, 'recording')} to the Recycle Bin?`,
    body: `<p>${label}</p><p>${bytes(total)} goes to the Recycle Bin on the same storage. It stays there until you empty it, or until your cleanup rule does if it is set to. You can put it back until then. ${SPACE_LATER}</p>${recs.length < selected ? '<p class="muted">Protected recordings stay where they are.</p>' : ''}${canWithHtml(can, false)}`,
    ok: 'Move to Recycle Bin'
  }))) return false;
  if (!target.active()) return false;
  const withCan = can && !can.skip && withCanChecked();
  try {
    const out = await api(target.base + '/trash', { body: { ids: targetIds, ...(withCan ? { withCan: true } : {}) } });
    out.items ??= out.itemIds; // The two server versions name the resulting bin IDs differently.
    const summary = showMove(out);
    if (!out.moved?.length) { toast(summary, { kind: 'bad' }); return !!out.partial?.length; }
    const undo = out.items?.length;
    toast(`${summary} (${bytes(out.bytes)}) ${SPACE_LATER}${canToast(out.can)}${undo && out.can?.removed ? ' Undo brings back only the footage.' : ''}`, {
      kind: out.stopped || out.partial?.length ? 'bad' : 'good',
      timeout: UNDO_MS,
      action: undo ? {
        label: 'Undo',
        run: async () => {
          const back = await undoMove(v.id, recs, out.items || [], api);
          if (!back) return; // (the sign-in ended)
          toast(back.text, { kind: back.ok ? 'good' : 'bad' });
          loadVehicles().catch(() => {});
        }
      } : null
    });
    loadVehicles().catch(() => {});
    return true;
  } catch (err) {
    fail(err);
    return false;
  }
}

export async function setProtected(v, ids, on) {
  try {
    const out = await api(`/api/vehicles/${enc(v.id)}/protect`, { body: { ids, protected: on } });
    toast(`${on ? 'Protected. Cleanup rules and the Recycle Bin will leave it alone.' : 'Protection removed.'}${missingText(out.missing)}`, { kind: out.missing ? 'bad' : 'good' });
    return true;
  } catch (err) {
    fail(err);
    return false;
  }
}

async function trashDays(v, day, through, alive, admin) {
  const target = moveTarget(v, () => admin && alive(), () => [view$.category, view$.onlyProtected]);
  if (!target.active()) return false;
  const { category, onlyProtected } = view$;
  const body = { day, through, category };
  let preview;
  try {
    preview = await previewDay(target, body);
  } catch (err) { return fail(err); }
  if (!preview || !target.active()) return false;
  if (!preview.recordings && !preview.crossing) {
    toast(preview.continuing ? 'It runs on past midnight into the next day, so it stays. Select the recording itself to move it.' : preview.arrivedLater ? CAME_LATER : preview.protected ? 'Everything there is protected, so nothing needs moving.' : 'There’s nothing to move.');
    return false;
  }
  const what = through ? `${esc(dayTitle(day))} and every day before it` : esc(dayTitle(day));
  const scope = `${what} of ${esc(target.name)}${body.category !== 'all' ? ` (${esc(CATS.find((c) => c[0] === body.category)?.[1] || '')} only)` : ''}`;
  const ok = await confirmDialog({
    active: target.active,
    title: through ? 'Clear out this day and older?' : 'Move this whole day to the Recycle Bin?',
    body: `${onlyProtected ? '<p>This includes unprotected recordings hidden by the Protected filter.</p>' : ''}${preview.recordings ? `<p>${plural(preview.recordings, 'recording')} from ${scope}, ${bytes(preview.bytes)}${through && preview.days > 1 ? ` across ${plural(preview.days, 'day')}` : ''}, will move to the Recycle Bin.</p>` : `<p>${scope}.</p>`}${crossingHtml(preview, through, bytes)}
      <p class="muted">You can put it back until you delete it or a cleanup rule removes it. ${SPACE_LATER}${preview.protected ? ` ${plural(preview.protected, 'protected recording')} will stay.` : ''}${runsOnText(preview)}${laterText(preview.arrivedLater)}</p>${canWithHtml(preview.can, true)}`,
    ok: 'Move to Recycle Bin', danger: through
  });
  if (!ok || !target.active()) return false;
  const withCan = preview.can && !preview.can.skip && withCanChecked();
  const crossing = preview.crossing && crossingChecked();
  if (!preview.recordings && !crossing) { toast('Nothing was moved.'); return false; }
  try {
    const { message, moved, failed } = await moveDay(target, body, preview, withCan, crossing);
    toast(message + (moved ? ` ${SPACE_LATER}` : ''), { kind: failed ? 'bad' : 'good', action: { label: 'Open Recycle Bin', run: () => go('#/bin') } });
    return true;
  } catch (err) { fail(err); return false; }
}

// ---------- the calendar ----------
/** Today on the car's own clock (its footage is named by it); the device's day without a known zone. */
function carToday(timezone, at = new Date()) {
  const day = { year: 'numeric', month: '2-digit', day: '2-digit' };
  try {
    return new Intl.DateTimeFormat('en-CA', { ...day, timeZone: timezone || undefined }).format(at);
  } catch {
    return new Intl.DateTimeFormat('en-CA', day).format(at);
  }
}
function calendar(dates, month, selected) {
  const have = new Set(dates);
  const [y, m] = month.split('-').map(Number);
  const first = new Date(y, m - 1, 1);
  const startDow = (first.getDay() + 6) % 7; // Monday first
  const daysIn = new Date(y, m, 0).getDate();
  const todayKey = carToday(vehicle()?.timezone);
  const cells = [];
  for (let i = 0; i < startDow; i++) cells.push('<span></span>');
  for (let d = 1; d <= daysIn; d++) {
    const key = `${month}-${String(d).padStart(2, '0')}`;
    const cls = ['cal-day', have.has(key) ? 'has' : '', key === todayKey ? 'today' : '', key === selected ? 'sel' : ''].filter(Boolean).join(' ');
    cells.push(have.has(key)
      ? `<button type="button" class="${cls}" data-day="${key}" aria-label="${esc(dayTitle(key))}, has footage">${d}</button>`
      : `<span class="${cls}" aria-hidden="true">${d}</span>`);
  }
  const months = [...new Set(dates.map((d) => d.slice(0, 7)))].sort();
  const idx = months.indexOf(month);
  const label = first.toLocaleDateString(undefined, { month: 'long', year: 'numeric' });
  return `<div class="card cal" aria-label="Calendar of days with footage">
    <div class="cal-head"><button type="button" class="icon-btn" data-month="${esc(months[idx - 1] || '')}" aria-label="Earlier month"${idx > 0 ? '' : ' disabled'}>${icon('back')}</button>
      <b>${esc(label)}</b>
      <button type="button" class="icon-btn" data-month="${esc(months[idx + 1] || '')}" aria-label="Later month"${idx >= 0 && idx < months.length - 1 ? '' : ' disabled'}>${icon('next')}</button></div>
    <div class="cal-grid">${['M', 'T', 'W', 'T', 'F', 'S', 'S'].map((d) => `<span class="dow" aria-hidden="true">${d}</span>`).join('')}${cells.join('')}</div>
    <p class="cal-legend">Highlighted days have footage. Tap one to open it.</p>
  </div>`;
}

/** Footage the car recorded that is not on the share yet (the Sentry USB's archive; server/archiveGap.js). */
// "Car didn't record": hours in Sentry Mode with no footage from a car that usually records then.
// Nothing is missing from the share (the car to check), so neutral, alone or next to another tag
const CAR_LABEL = 'Car didn\'t record';
// With Sentry USB's list of what the car wrote: "Car didn't record ~N min" while driving, and
// "Pi missed ~N min" (the car wrote them, the Pi didn't keep or upload them)
const carChip = (note, min = 0) => `<span class="chip chip-slate chip-gap" title="${esc(note || '')}">${CAR_LABEL}${min ? ` ~${min} min` : ''}</span>`;
function archiveChip(d) {
  const a = d.archive;
  if (!a) return '';
  const carMin = a.carFiles?.carMissed || 0;
  if (a.state === 'car') return carChip(a.summary, carMin);
  return archiveTag(a) + (a.sentryQuiet || carMin ? carChip(a.sentryQuiet?.note || '', carMin) : '');
}
function archiveTag(a) {
  if (a.state === 'filling') return `<span class="chip chip-grey chip-gap" title="${esc(a.summary)}">Still arriving</span>`;
  // the car drove off mid-transfer: nothing is lost, the clips stay on the Pi (neutral, not a warning)
  if (a.state === 'waiting') return `<span class="chip chip-slate chip-gap" title="${esc(a.summary)}">Waiting for Sentry USB</span>`;
  return `<span class="chip chip-warn chip-gap" title="${esc(a.summary)}">${icon('alert')}<span>${a.carFiles?.piMissed ? `Pi missed ~${a.carFiles.piMissed} min` : `${a.missedSnapshots?.length ? 'Pi missed snapshots' : 'Partly archived?'}${a.missingMinutes ? ` ~${a.missingMinutes} min missing` : ''}`}</span></span>`;
}
/**
 * What Sentry USB's list says the car wrote that day, on the day's own page: the car's counts
 * beside the share's, and the minutes it marks in words. Unknown minutes are only counted.
 */
const CF_KIND = { pi: ['Pi missed', 'chip-warn'], car: [CAR_LABEL, 'chip-slate'], unknown: ['Unknown', 'chip-grey'], waiting: ['On its way', 'chip-teal'] };
function carFilesNote(c) {
  if (!c) return '';
  const counts = [c.piMissed ? `Pi missed ${c.piMissed} min` : '', c.carMissed ? `${CAR_LABEL} ${c.carMissed} min` : '', c.unknown ? `Unknown ${c.unknown} min` : '', c.waiting ? `On its way ${c.waiting} min` : '', c.deleted ? `Deleted in Manager ${c.deleted} min` : ''].filter(Boolean);
  const cover = c.coverage === 'none' ? ' Sentry USB\'s list doesn\'t cover this day, so it can\'t tell what the car wrote.' : c.coverage === 'partial' ? ' The list covers only part of this day.' : '';
  const kept = c.notArchived ? ` ${c.notArchived.toLocaleString()} file${c.notArchived === 1 ? '' : 's'} the car wrote ${c.notArchived === 1 ? 'is' : 'are'} of a kind this share doesn't get.` : '';
  // (all here is said only of a day the list covers whole)
  const sum = counts.length ? `${counts.join(' · ')}.` : c.coverage === 'full' && !c.notArchived ? 'Every clip the car wrote is here.' : '';
  return `<div class="card cf-note" role="note"><h3>What the car wrote</h3>
    <dl class="cf-counts"><dt>The car (Sentry USB's list)</dt><dd>${esc(c.carText)}</dd><dt>On the share</dt><dd>${esc(c.shareText)}</dd></dl>
    <p class="cf-sum">${esc(`${sum}${kept}${cover}`.trim())}</p>
    ${(c.runs || []).length ? `<ul class="cf-runs">${c.runs.map((r) => `<li><span class="chip ${CF_KIND[r.kind]?.[1] || 'chip-grey'}">${esc(CF_KIND[r.kind]?.[0] || r.kind)}</span> <b>${esc(r.when)}</b> <span>${esc(r.why)}</span></li>`).join('')}</ul>` : ''}</div>`;
}
const ADVICE = 'Check the Sentry USB: its Logs page, its archive settings and its Wi-Fi to the NAS. Clips it recycles before copying them are lost.';
/** The evidence in words, on the day's own page (a tag's tooltip never shows on a phone). */
function archiveNote(a) {
  if (!a) return '';
  return `<div class="card gap-note${a.state === 'partial' ? ' warn' : a.state === 'waiting' || a.state === 'car' ? ' slate' : ''}" role="note">${a.state === 'partial' ? icon('alert') : ''}<p>${esc(a.summary)}${a.state === 'partial' ? ` ${esc(a.advice || ADVICE)}` : ''}</p></div>`;
}

function dayCard(v, d) {
  return `<a class="card day-card" href="#/footage/${enc(d.day)}?vehicle=${enc(v.id)}">
    <div class="thumb">${d.thumbId ? `<img class="thumb-img" loading="lazy" alt="" src="${thumbUrl(v.id, d.thumbId)}">` : icon('film')}
      <span class="thumb-badge">${plural(d.recordings, 'recording')}</span><span class="play-over">${icon('playOutline')}</span></div>
    <div class="dc-body"><span class="dc-title">${esc(dayTitle(d.day, { weekday: 'long', month: 'short', day: 'numeric' }))}</span>
      <div class="row">${catChips(d)}${d.protected ? chip(`${d.protected} protected`, 'good', 'lock') : ''}${d.encodedRecordings ? chip(d.encodedRecordings === d.recordings ? 'Converted' : `${d.encodedRecordings}/${d.recordings} converted`, 'teal', 'sparkle') : ''}${d.speedIndex?.indexed ? chip(d.speedIndex.indexed >= d.speedIndex.clips ? 'Speed indexed' : `Speed indexed ${d.speedIndex.indexed}/${d.speedIndex.clips}`, 'violet') : ''}${d.canRecordings > 0 ? `<span class="chip chip-can" title="${esc(`CAN Bridge data for ${plural(d.canRecordings, 'recording')} of this day (car data in the Viewer)`)}">${(d.canRecordings === d.recordings ? 'CAN' : `CAN ${d.canRecordings}/${d.recordings}`)}</span>` : ''}${archiveChip(d)}</div>
      <span class="dc-meta">${footMinutes(d.minutes)} of video · ${bytes(d.bytes)}</span></div></a>`;
}

function noVehicle(view) {
  view.innerHTML = `<div class="page"><div class="page-head"><div><h1>Footage</h1></div></div>${emptyState({ art: 'car', title: 'No vehicle yet', text: 'Add your Tesla and its footage shows up here, day by day.', action: '<a class="btn btn-primary" href="#/settings/add-vehicle">Add my vehicle</a>' })}</div>`;
}

export async function render(ctx) {
  const { view, params, query } = ctx;
  if (query.get('vehicle')) setVehicle(query.get('vehicle'));
  const v = vehicle();
  if (!v) return noVehicle(view);
  // back from the Viewer: the hour or the recording pressed there comes into sight again
  const back = footageBack(v.id);
  if (params[0] && /^\d{4}-\d{2}-\d{2}$/.test(params[0])) return renderDay(ctx, v, params[0], back);
  return renderDays(ctx, v);
}

async function renderDays(ctx, v) {
  const { view } = ctx;
  const load = async () => {
    const q = new URLSearchParams({ category: view$.category, offset: '0', limit: String(Math.min(100, view$.shown)) });
    // "protected only": the days that hold a protected recording, older ones than the newest 100 too
    if (view$.onlyProtected) q.set('protected', view$.onlyProtected);
    const data = await api(`/api/vehicles/${enc(v.id)}/days?${q}`);
    // (a server from before protected=1 sends every day)
    if (view$.onlyProtected) data.days = data.days.filter((d) => d.protected > 0);
    return data;
  };
  let data = await load();
  if (!ctx.alive()) return;

  const draw = () => {
    const month = view$.month && data.dates.some((d) => d.startsWith(view$.month)) ? view$.month : (data.dates[0] || new Date().toISOString().slice(0, 10)).slice(0, 7);
    view$.month = month;
    const byMonth = new Map();
    for (const d of data.days) {
      const k = d.day.slice(0, 7);
      if (!byMonth.has(k)) byMonth.set(k, []);
      byMonth.get(k).push(d);
    }
    const lists = [...byMonth].map(([k, list]) => `<h2 class="month-label">${esc(new Date(`${k}-15T12:00:00`).toLocaleDateString(undefined, { month: 'long', year: 'numeric' }))}</h2>
      <div class="day-grid">${list.map((d) => dayCard(v, d)).join('')}</div>`).join('');
    const empty = data.error
      ? emptyState({ art: 'alert', title: 'Can’t read the footage right now', text: esc(data.error), action: '<button class="btn btn-primary" type="button" id="scan2">Try again</button>' })
      : data.scanning && !data.days.length ? emptyState({ art: 'film', title: 'Looking through the footage…', text: 'This can take a minute the first time.' })
        : emptyState({ art: 'film', title: view$.category === 'all' && !view$.onlyProtected ? 'No footage yet' : 'Nothing matches', text: view$.category === 'all' && !view$.onlyProtected ? `Once ${esc(v.name)} records something, it shows up here.` : 'Try another filter.', action: view$.category !== 'all' || view$.onlyProtected ? '<button class="btn btn-soft" type="button" id="reset-filter">Show everything</button>' : '' });
    view.innerHTML = `<div class="page">
      <div class="page-head"><div><h1>Footage</h1><p class="lede">${plural(data.total, 'day')} · ${plural(data.recordings, 'recording')}${data.scannedAt ? ` · up to date as of ${ago(data.scannedAt)}` : ''}${data.scanning ? ' · looking for new footage…' : ''}</p></div>
        <div class="head-actions">${vehiclePicker()}<button class="btn" type="button" id="scan">${icon('refresh')} <span>Refresh</span></button><button class="btn" type="button" id="speed-index" title="Read every clip's speed now, for the Viewer's speed graph">${icon('refresh')} <span>Index speeds</span></button></div></div>
      <div id="dl-usb" hidden></div>
      <div class="toolbar"><div class="filter-chips" role="group" aria-label="Show">
        ${CATS.map(([k, label]) => `<button type="button" class="filter-chip" data-cat="${k}" aria-pressed="${view$.category === k}">${label}</button>`).join('')}
        <button type="button" class="filter-chip" id="only-prot" aria-pressed="${Boolean(view$.onlyProtected)}">${icon('lock')} Protected</button>
        ${view$.onlyProtected ? `<button type="button" class="filter-chip" id="no-star" aria-pressed="${view$.onlyProtected === 'nostar'}" title="${esc(PROTECTED_HELP)}">Without a star</button>` : ''}</div></div>
      ${driveGone(data.error) ? `<div class="note note-warn">${icon('alert')}<span>${esc(data.error)} <button class="btn btn-sm" type="button" id="drive-gone">${DRIVE_GONE.button}</button></span></div>` : ''}
      <div class="footage-layout">
        <div>${data.dates.length ? calendar(data.dates, month, null) : ''}
          <div class="card" style="margin-top:16px"><h3>Save space</h3><p class="muted small" style="margin:6px 0 12px">Convert this car’s footage to a smaller format. Every clip stays watchable.</p><a class="btn btn-soft btn-block" href="#/encoder?vehicle=${enc(v.id)}">Review conversion</a></div></div>
        <div>${data.days.length ? lists : empty}
          ${data.total > data.days.length && view$.shown < 100 ? '<div class="row" style="justify-content:center"><button class="btn" type="button" id="older">Show older days</button></div>' : ''}
          ${data.total > 100 && view$.shown >= 100 ? `<p class="muted small" style="text-align:center">Showing the newest 100 days. Use the calendar to jump to an older one.</p>` : ''}
        </div>
      </div></div>`;
    wire();
    usb?.destroy();
    usb = mountSentryUsb(view.querySelector('#dl-usb'), v, { tagClass: (tone) => USB_TAG[tone], h24: () => hourOpts().hour12 === false });
  };
  let asked = 0; // (a filter pressed while an older list loads: the newest answer counts)
  const refresh = async () => {
    const mine = ++asked;
    let got;
    try { got = await load(); } catch (err) { return mine === asked ? fail(err) : undefined; }
    if (mine !== asked) return undefined;
    data = got;
    if (ctx.alive()) draw();
    return undefined;
  };
  const wire = () => {
    view.querySelector('#vehicle-pick')?.addEventListener('change', (e) => { setVehicle(e.target.value); go(`#/footage?vehicle=${enc(e.target.value)}`); });
    view.querySelectorAll('[data-cat]').forEach((b) => { b.onclick = () => { view$.category = b.dataset.cat; refresh(); }; });
    view.querySelector('#only-prot').onclick = () => { view$.onlyProtected = view$.onlyProtected ? '' : '1'; refresh(); };
    view.querySelector('#no-star')?.addEventListener('click', () => { view$.onlyProtected = view$.onlyProtected === 'nostar' ? '1' : 'nostar'; refresh(); });
    view.querySelector('#drive-gone')?.addEventListener('click', () => { sayDriveGone(v.id, api, confirmDialog).then((said) => said && toast('Looking for new footage…'), fail); });
    view.querySelector('#reset-filter')?.addEventListener('click', () => { view$.category = 'all'; view$.onlyProtected = ''; refresh(); });
    const scan = (b) => busy(b, () => api(`/api/vehicles/${enc(v.id)}/scan`, { body: {} }).then(() => toast('Looking for new footage…'), fail));
    view.querySelector('#scan').onclick = (e) => scan(e.currentTarget);
    view.querySelector('#speed-index').onclick = (e) => followIndex(e.currentTarget, true);
    followIndex(view.querySelector('#speed-index'), false);
    view.querySelector('#scan2')?.addEventListener('click', (e) => scan(e.currentTarget));
    view.querySelector('#older')?.addEventListener('click', () => { view$.shown += DAYS_PAGE; refresh(); });
    view.querySelectorAll('[data-month]').forEach((b) => { b.onclick = () => { if (b.dataset.month) { view$.month = b.dataset.month; draw(); view.querySelector('.cal [data-month]')?.focus(); } }; });
    view.querySelectorAll('.cal [data-day]').forEach((b) => { b.onclick = () => go(`#/footage/${b.dataset.day}?vehicle=${enc(v.id)}`); });
  };
  draw();
  ctx.on('topics', (t) => { if (t.includes('inventory') && !typing()) liveDraw(view.firstElementChild || view, () => ctx.alive() && refresh(), 'dl:footage'); });
  ctx.on('vehicle', () => ctx.rerender());
}

// ---------- one day ----------
function recCard(v, r, selecting, selected, admin) {
  const cat = CATEGORY[r.category] || CATEGORY.Other;
  const hasThumb = r.thumbRel || r.frontRel;
  // (an event the car saved without clips: nothing to play)
  const none = r.clipCount === 0;
  const picture = hasThumb ? `<img class="thumb-img" loading="lazy" alt="" src="${thumbUrl(v.id, r.id)}">` : icon('film');
  const time = r.end && r.end !== r.start ? `${niceTime(r.start)} – ${niceTime(r.end)}` : niceTime(r.start);
  return `<article class="card rec-card${selected ? ' selected' : ''}" data-id="${esc(r.id)}">
    ${none ? `<div class="thumb">${picture}<span class="thumb-badge">No camera clips</span></div>`
    : `<button type="button" class="thumb" data-play aria-label="Play ${esc(cat.word)} at ${esc(time)}">${picture}<span class="thumb-badge">${footMinutes(r.minutes)}</span><span class="play-over">${icon('playOutline')}</span></button>`}
    <div class="rc-body">
      <div class="row-between"><span class="rc-time">${esc(time)}</span>
        ${selecting ? `<label class="rc-select"><input type="checkbox" data-select${selected ? ' checked' : ''}> Select</label>` : ''}</div>
      <div class="row">${chip(cat.word, cat.tone)}${placeText(r) ? chip(placeText(r)) : ''}${r.can === true ? '<span class="chip chip-can" title="CAN Bridge data for this footage (car data in the Viewer)">CAN</span>' : ''}${r.protected ? chip('Protected', 'good', 'lock') : ''}${encodedChip(r.encoded)}</div>
      <p class="rc-sub">${r.eventAt ? `Event at ${esc(niceTime(r.eventAt))} · ` : ''}${plural(r.cameras.length, 'camera')} · ${bytes(r.bytes)}</p>
      <div class="rc-actions">
        ${none ? '' : `<button class="btn btn-primary btn-sm" type="button" data-play>${icon('play')} Play</button>`}
        ${admin ? `<button class="btn btn-sm" type="button" data-protect="${r.protected ? 'off' : 'on'}">${icon(r.protected ? 'unlock' : 'lock')} ${r.protected ? 'Unprotect' : 'Protect'}</button>
        ${r.protected ? '' : `<button class="btn btn-ghost btn-sm" type="button" data-trash>${icon('trash')} Move to Recycle Bin</button>`}` : ''}
      </div>
      <details class="more" data-files><summary>More details</summary><div class="more-body"><p class="muted small">Loading…</p></div></details>
    </div></article>`;
}

async function filesBody(v, r) {
  const d = await api(`/api/vehicles/${enc(v.id)}/recordings/${enc(r.id)}`);
  const ev = d.event ? `<p class="small"><b>${esc(reasonText(d.event.reason) || 'Event')}</b>${d.event.street || d.event.city ? ` · ${esc([d.event.street, d.event.city].filter(Boolean).join(', '))}` : ''}</p>` : '';
  const codecTag = (f) => (!('codec' in f) ? '<span></span>' : !f.codec ? '<span class="muted">checking</span>' : chip(CODEC[f.codec] || f.codec.toUpperCase(), f.codec === 'h264' ? 'grey' : 'teal'));
  return `${ev}<p class="small muted">Folder: <span class="mono">${esc(d.folder)}</span> · captured ${esc(d.startKey ? `${d.startKey.slice(0, 10)} ${wall(d.startKey)}` : d.day)} (car’s time)</p>
    <ul class="files">${d.files.map((f) => `<li><span title="${esc(f.rel)}">${esc(f.rel.split('/').pop())}</span>${codecTag(f)}<span class="muted">${bytes(f.size)}</span><a class="btn btn-ghost btn-sm" href="/api/media?path=${enc(f.path)}" download>${icon('download')}<span class="sr-only">Download ${esc(f.rel.split('/').pop())}</span></a></li>`).join('')}</ul>`;
}

// an hour's tags in this pack's chips (web/dayHours.js)
const HOUR_TAG = {
  sentry: (t) => chip(t.text, 'amber'), saved: (t) => chip(t.text, 'violet'), encoded: (t) => chip(t.text, 'teal', 'sparkle'), protected: (t) => chip(t.text, 'good', 'lock'),
  can: () => '<span class="chip chip-can" title="CAN Bridge data for this footage (car data in the Viewer)">CAN</span>'
};

async function renderDay(ctx, v, day, back = null) {
  const { view } = ctx;
  const admin = (await api('/api/auth/me')).role === 'admin';
  if (!ctx.alive()) return;
  // a Play button plays at once, unless this device or Calm mode asks for less motion
  const autoplay = reducedMotion() ? '' : '&autoplay=1';
  ctx.cleanup(watchLeaving(view, () => ({ vehicle: v.id, day })));
  addHoursCss();
  let recs = [];
  let dayMinutes; // the day's minutes with footage, each once (recordings share some)
  let byHour = null; // the day by the hour (GET …/hours), null in the view by recording
  let selecting = false;
  let gap = null; // footage of the day that looks only partly archived
  let carFiles = null; // what Sentry USB's list says the car wrote that day
  const selected = new Set();
  let asked = 0;
  const load = async () => {
    const q = new URLSearchParams({ date: day, category: view$.category, limit: '500', ...(view$.onlyProtected ? { protected: view$.onlyProtected } : {}) });
    const hq = new URLSearchParams({ date: day, ...(view$.category !== 'all' ? { category: view$.category } : {}), ...(view$.onlyProtected ? { protected: view$.onlyProtected } : {}) });
    const mine = ++asked;
    const [out, gaps, hours] = await Promise.all([
      api(`/api/vehicles/${enc(v.id)}/recordings?${q}`),
      api(`/api/vehicles/${enc(v.id)}/archive-gaps`).catch(() => null),
      dayView() === 'hours' ? api(`/api/vehicles/${enc(v.id)}/hours?${hq}`) : null
    ]);
    if (mine !== asked) return; // (the other view was pressed meanwhile: that answer counts)
    recs = out.recordings;
    dayMinutes = out.dayMinutes;
    byHour = hours;
    if (byHour) { selecting = false; selected.clear(); } // (also when another tab chose the hours: nothing stays selected out of sight)
    gap = (gaps?.days || []).find((x) => x.day === day) || null;
    carFiles = (gaps?.carFiles?.days || []).find((x) => x.day === day) || null;
    for (const id of [...selected]) if (!recs.some((r) => r.id === id)) selected.delete(id);
  };
  await load();
  if (!ctx.alive()) return;
  const openFiles = new Set();

  const draw = () => {
    const sorted = [...recs].sort((a, b) => String(a.startKey).localeCompare(String(b.startKey)));
    const totalBytes = recs.reduce((n, r) => n + r.bytes, 0);
    // (a server from before dayMinutes: the recordings' own, added up)
    const minutes = dayMinutes ?? recs.reduce((n, r) => n + r.minutes, 0);
    const watch = (hour, more = '') => `#/viewer/${enc(v.id)}?day=${enc(day)}&hour=${String(hour).padStart(2, '0')}${more}`;
    const hours = byHour?.hours || [];
    // (a drive that began the day before is in the hours, and not in the day's recordings)
    const any = recs.length > 0 || hours.length > 0;
    const plays = hours.length > 0 || recs.some((r) => r.clipCount !== 0);
    const summary = byHour ? `${plural(hours.length, 'hour')} with footage · ${footMinutes(byHour.minutes)} · ${bytes(byHour.bytes)}` : `${plural(recs.length, 'recording')} · ${footMinutes(minutes)} of video · ${bytes(totalBytes)}`;
    const list = hours.length ? hoursHtml(hours, { latestFirst: false, vehicleId: v.id, h24: clockPref.h24, bytes, play: (h) => watch(h, autoplay), export: (h) => watch(h, '&export=1'), tag: (t) => HOUR_TAG[t.kind]?.(t) || chip(t.text) })
      : byHour ? emptyState({ art: 'film', title: 'No hours to show', text: 'The recordings of this day have no clips with a time in their name.', action: '<button class="btn btn-soft" type="button" data-dh-view="recordings">Show the recordings</button>' })
        : `<div class="rec-list">${sorted.map((r) => recCard(v, r, selecting, selected.has(r.id), admin)).join('')}</div>`;
    view.innerHTML = `<div class="page">
      <a class="back-link" href="#/footage?vehicle=${enc(v.id)}">${icon('back')} All days</a>
      <div class="day-hero"><div><p class="eyebrow">${esc(v.name)}</p><h1>${esc(dayTitle(day, { weekday: 'long', month: 'long', day: 'numeric', year: 'numeric' }))}</h1>
        <p class="lede muted">${summary}${view$.category !== 'all' ? ` · ${esc(CATS.find((c) => c[0] === view$.category)?.[1])} only` : ''}${view$.onlyProtected === 'nostar' ? ' · protected without a star' : view$.onlyProtected ? ' · protected only' : ''}${view$.onlyProtected ? ' <button class="btn btn-ghost btn-sm" type="button" id="show-all">Show all</button>' : ''}</p></div>
        <div class="head-actions row">
          ${plays ? `<a class="btn btn-primary" href="#/viewer/${enc(v.id)}?day=${enc(day)}${autoplay}">${icon('play')} Play this day</a>` : ''}
          ${admin && recs.length && !byHour ? `<button class="btn" type="button" id="select-mode" aria-pressed="${selecting}">${icon('select')} ${selecting ? 'Done selecting' : 'Select'}</button>` : ''}
        </div></div>
      ${archiveNote(gap)}
      ${carFilesNote(carFiles)}
      ${any ? `<div class="day-view">${viewSwitchHtml(byHour ? 'hours' : 'recordings')}${admin && byHour ? '<span class="muted small">To protect, move or look inside a recording, choose By recording.</span>' : ''}</div>` : ''}
      ${recs.length || hours.length ? list
        : view$.onlyProtected ? emptyState({ art: 'film', title: 'Nothing protected here', text: 'No recording of this day matches the Protected filter.' })
        : emptyState({ art: 'film', title: 'Nothing left on this day', text: 'It may have moved to the Recycle Bin.', action: '<a class="btn btn-soft" href="#/bin">Open Recycle Bin</a>' })}
      ${admin && recs.length ? `<div class="card" style="margin-top:22px"><h3>Tidy up this day</h3>
        <p class="muted small" style="margin:6px 0 12px">Protected recordings always stay. Everything else goes to the Recycle Bin, where you can restore it.</p>
        <div class="row"><button class="btn" type="button" id="trash-day">${icon('trash')} Move this day to Recycle Bin</button>
        <button class="btn btn-ghost" type="button" id="trash-through">Move this day and everything older…</button></div></div>` : ''}
      ${admin && selecting ? `<div class="selbar" role="region" aria-label="Selected recordings"><b>${selected.size} selected</b><span class="spacer"></span>
        <button class="btn btn-sm" type="button" id="sel-all">${allPicked() ? 'Select none' : 'Select all'}</button>
        <button class="btn btn-sm" type="button" id="sel-protect"${selected.size ? '' : ' disabled'}>${icon('lock')} Protect</button>
        <button class="btn btn-sm" type="button" id="sel-unprotect"${recs.some((r) => selected.has(r.id) && r.protected) ? '' : ' disabled'}>${icon('unlock')} Unprotect</button>
        <button class="btn btn-primary btn-sm" type="button" id="sel-trash"${selected.size ? '' : ' disabled'}>${icon('trash')} Move to Recycle Bin</button></div>` : ''}
    </div>`;
    wire();
    back?.show(view);
  };
  const refresh = async () => {
    try { await load(); } catch (err) { return fail(err); }
    if (ctx.alive()) draw();
    return undefined;
  };
  // By hour / By recording (web/dayHours.js); the button stays the one in use after the redraw
  ctx.cleanup(wireHours(view, {
    onView: async (to) => {
      selecting = false;
      selected.clear();
      await refresh();
      if (ctx.alive()) view.querySelector(`.dh-switch [data-dh-view="${to}"]`)?.focus({ preventScroll: true });
    }
  }));
  const byId = (id) => recs.find((r) => r.id === id);
  // ("Select all" never takes one that has clips of the next day too)
  const allPicked = () => selected.size > 0 && ofOneDay(recs).list.every((r) => selected.has(r.id));
  const wire = () => {
    view.querySelector('#select-mode')?.addEventListener('click', () => { selecting = !selecting; if (!selecting) selected.clear(); draw(); });
    view.querySelectorAll('.rec-card').forEach((el) => {
      const r = byId(el.dataset.id);
      el.querySelectorAll('[data-play]').forEach((b) => { b.onclick = () => { leaveFootage({ vehicle: v.id, day, row: r.id }); go(`#/viewer/${enc(v.id)}/${enc(r.id)}?day=${enc(day)}${autoplay}`); }; });
      if (admin) el.querySelector('[data-protect]').onclick = (e) => busy(e.currentTarget, async () => { if (await setProtected(v, [r.id], e.currentTarget.dataset.protect === 'on')) refresh(); });
      el.querySelector('[data-trash]')?.addEventListener('click', async (e) => { if (await busy(e.currentTarget, () => moveToBin(v, [r], { alive: ctx.alive, admin }))) refresh(); });
      el.querySelector('[data-select]')?.addEventListener('change', (e) => { if (e.target.checked) selected.add(r.id); else selected.delete(r.id); draw(); view.querySelector(`.rec-card[data-id="${CSS.escape(r.id)}"] [data-select]`)?.focus(); });
      const det = el.querySelector('[data-files]');
      if (openFiles.has(r.id)) det.open = true;
      const fill = async () => {
        try { det.querySelector('.more-body').innerHTML = await filesBody(v, r); } catch (err) { det.querySelector('.more-body').innerHTML = `<p class="muted">${esc(err.message)}</p>`; }
      };
      if (det.open) fill();
      det.addEventListener('toggle', () => { if (det.open) { openFiles.add(r.id); fill(); } else openFiles.delete(r.id); });
    });
    view.querySelector('#trash-day')?.addEventListener('click', (e) => busy(e.currentTarget, async () => { if (await trashDays(v, day, false, ctx.alive, admin)) setTimeout(refresh, 800); }));
    view.querySelector('#trash-through')?.addEventListener('click', (e) => busy(e.currentTarget, async () => { if (await trashDays(v, day, true, ctx.alive, admin)) setTimeout(refresh, 800); }));
    view.querySelector('#show-all')?.addEventListener('click', () => { view$.onlyProtected = ''; refresh(); });
    view.querySelector('#sel-all')?.addEventListener('click', () => {
      if (allPicked()) selected.clear();
      else {
        const { list, left } = ofOneDay(recs);
        list.forEach((r) => selected.add(r.id));
        if (left) toast(leftText(left));
      }
      draw();
    });
    view.querySelector('#sel-protect')?.addEventListener('click', (e) => busy(e.currentTarget, async () => { if (await setProtected(v, [...selected], true)) refresh(); }));
    view.querySelector('#sel-unprotect')?.addEventListener('click', (e) => busy(e.currentTarget, async () => { if (await setProtected(v, [...selected], false)) refresh(); }));
    view.querySelector('#sel-trash')?.addEventListener('click', (e) => busy(e.currentTarget, async () => {
      const ids = [...selected];
      const alive = () => ctx.alive() && ids.length === selected.size && ids.every((id) => selected.has(id));
      if (await moveToBin(v, recs.filter((r) => selected.has(r.id)), { alive, admin })) { selected.clear(); refresh(); }
    }));
  };
  draw();
  ctx.on('topics', (t) => { if (t.includes('inventory') && !document.querySelector('dialog[open]') && !typing()) liveDraw(view.firstElementChild || view, () => ctx.alive() && refresh(), 'dl:footage-day'); });
  ctx.on('vehicle', () => go(`#/footage?vehicle=${enc(vehicle().id)}`));
  store.set('lastDay', day);
}
