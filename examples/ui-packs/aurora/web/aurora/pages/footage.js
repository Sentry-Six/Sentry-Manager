import { showMove } from '/web/binResults.js';
// Footage: a filmstrip of days (thumbnails, newest first, scroll sideways),
// and under it the chosen day by the hour (web/dayHours.js: a bar of each
// hour's minutes, Play, Export) or its recordings as glass cards: play, protect,
// move to the Recycle Bin (one, several, the day, or "through this date"),
// and the files of each with their codecs and downloads.

import {
  $, $$, esc, icon, api, current, vehiclePicker, bytes, plural, dayParts, dayTitle, timeOf, toast, confirmDialog, empty, loadVehicles, footMinutes, hourOpts, clockPref
} from '../core.js';
import { mountSentryUsb } from '/web/sentryUsb.js';
import { addHoursCss, dayView, viewSwitchHtml, hoursHtml, wireHours } from '/web/dayHours.js';
import { missingText, CAME_LATER, laterText, SPACE_LATER } from '/web/cleanupNotes.js';
import { footageBack, leaveFootage, watchLeaving } from '/web/footagePlace.js';
import { reasonText } from '/web/eventWords.js';
import { lastDay, ofOneDay, leftText, crossingHtml, crossingChecked, runsOnText, movingText, driveGone, DRIVE_GONE, sayDriveGone, protectedOptions, PROTECTED_HELP, undoMove } from '/web/footageDays.js';

// "Also delete its CAN data" in a footage delete confirmation: shown only when a CAN Bridge key is
// mapped to the car (can: the server's count, null otherwise), unticked; those logs go for good, now
const canWithHtml = (can, whole) => (!can ? '' : `<label class="check can-with"><input type="checkbox" data-with-can${can.skip ? ' disabled' : ''}> Also delete CAN data${whole ? ' for the whole recordings' : ''} (${plural(can.logs || 0, 'log')})</label>
  <p class="muted can-with-note">${can.skip ? `Not possible right now: ${esc(can.skip)}.` : 'The CAN logs are deleted for good now: they do not come back if you restore the footage from the Recycle Bin.'}${can.kept ? ` ${plural(can.kept, 'log')} of minutes that other footage still covers stay${can.kept === 1 ? 's' : ''}.` : ''}</p>`);
const withCanChecked = () => Boolean(document.querySelector('[data-with-can]')?.checked);
const canToast = (c) => (!c ? '' : c.skip ? ` Its CAN data was not deleted: ${c.skip}.` : ` ${plural(c.removed, 'CAN log')} deleted${c.pending ? ` (${c.pending} still arriving stay)` : ''}.`);

// Keep the request tied to the car and filters that were on screen at the click.
function moveTarget(v, here, filters) {
  const { id, name, timezone } = v;
  const stamp = JSON.stringify(filters());
  const active = () => here() && current()?.id === id && stamp === JSON.stringify(filters());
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

const PAGE = 30;
const CATS = [['all', 'All'], ['Recent', 'Drives'], ['Sentry', 'Sentry'], ['Saved', 'Saved'], ['Other', 'Other']];
const CAT_CHIP = { Recent: 'teal', Sentry: 'magenta', Saved: 'green', Other: 'violet' };
const CODEC = { h265: 'H.265', av1: 'AV1', h264: 'H.264' };
const ENCODED = new Set(['h265', 'av1']);
const keep = { category: 'all', protectedOnly: false, vehicleId: null };

/** The recording that holds a clip ("2026-12-01_10-04-33"): of several, the one that starts last (an event inside a drive). */
export function recordingAt(recs, key) {
  const at = String(key).replace(/^(\d{4}-\d\d-\d\d)_(\d\d)-(\d\d)-(\d\d).*$/, '$1 $2:$3:$4');
  const text = (s) => String(s || '').replace('T', ' ');
  let best = null;
  for (const r of recs) {
    if (r.clipCount === 0 || !r.start || text(r.start) > at || at > text(r.end || r.start)) continue;
    if (!best || text(r.start) > text(best.start)) best = r;
  }
  return best;
}

const thumb = (v, id) => `/api/vehicles/${encodeURIComponent(v.id)}/recordings/${encodeURIComponent(id)}/thumbnail`;

// what to check when a day looks only partly archived (the server sends its own words too)
const ADVICE = 'Check the Sentry USB: its Logs page, its archive settings and its Wi-Fi to the NAS. Clips it recycles before copying them are lost.';

/** A recording's place tag: at the saved place it started and ended at, else from one and/or to one. */
const placeText = (r) => (r.place ? `at ${r.place}` : r.from && r.to ? `${r.from} → ${r.to}` : r.from ? `from ${r.from}` : r.to ? `to ${r.to}` : '');
// the green "CAN" tag (the Nerd panel's green): CAN Bridge data covers the recording
const CAN_TITLE = 'CAN Bridge data for this footage (car data in the Viewer)';

// the Sentry USB line's tag, in this pack's chips (web/sentryUsb.js)
const USB_TAG = { ok: 'chip green', busy: 'chip teal', wait: 'chip slate', bad: 'chip amber', stale: 'chip' };
// the day's archive tag: still arriving, waiting for Sentry USB (the car left mid-transfer) or partly
// archived ("Pi missed snapshots" when the Pi took no snapshot in time for the missing minutes);
// "Car didn't record" (neutral) when the car spent hours in Sentry Mode with no footage, though it
// usually records then: the car to check, nothing missing from the share
const CAR_LABEL = 'Car didn\'t record';
// With Sentry USB's list of what the car wrote: "Pi missed ~N min" (the car wrote them, the Pi
// didn't keep or upload them) and "Car didn't record ~N min" (driving, and the car wrote nothing)
const carMin = (a) => (a?.carFiles?.carMissed ? ` ~${a.carFiles.carMissed} min` : '');
const gapLabel = (a) => (!a ? '' : a.state === 'car' ? `${CAR_LABEL}${carMin(a)}` : a.state === 'partial' ? (a.carFiles?.piMissed ? `Pi missed ~${a.carFiles.piMissed} min` : `${a.missedSnapshots?.length ? 'Pi missed snapshots' : 'Partly archived?'}${a.missingMinutes ? ` ~${a.missingMinutes} min missing` : ''}`) : a.state === 'waiting' ? 'Waiting for Sentry USB' : 'Still arriving');
const GAP_TONE = { partial: 'amber', waiting: 'slate', car: 'slate' };
// the car note on top of another tag
const carChip = (a) => (a && a.state !== 'car' && (a.sentryQuiet || a.carFiles?.carMissed) ? `<span class="chip gap slate" title="${esc(a.sentryQuiet?.note || '')}">${CAR_LABEL}${carMin(a)}</span>` : '');
// what Sentry USB's list says the car wrote that day (the chosen day): the car's counts beside the
// share's, and the minutes it marks in words; unknown minutes only counted, never a warning
const CF_KIND = { pi: ['Pi missed', 'amber'], car: [CAR_LABEL, 'slate'], unknown: ['Unknown', ''], waiting: ['On its way', 'teal'] };
function carFilesNote(c) {
  if (!c) return '';
  const counts = [c.piMissed ? `Pi missed ${c.piMissed} min` : '', c.carMissed ? `${CAR_LABEL} ${c.carMissed} min` : '', c.unknown ? `Unknown ${c.unknown} min` : '', c.waiting ? `On its way ${c.waiting} min` : '', c.deleted ? `Deleted in Manager ${c.deleted} min` : ''].filter(Boolean);
  const cover = c.coverage === 'none' ? ' Sentry USB\'s list doesn\'t cover this day, so it can\'t tell what the car wrote.' : c.coverage === 'partial' ? ' The list covers only part of this day.' : '';
  const kept = c.notArchived ? ` ${c.notArchived.toLocaleString()} file${c.notArchived === 1 ? '' : 's'} the car wrote ${c.notArchived === 1 ? 'is' : 'are'} of a kind this share doesn't get.` : '';
  // (all here is said only of a day the list covers whole)
  const sum = counts.length ? `${counts.join(' · ')}.` : c.coverage === 'full' && !c.notArchived ? 'Every clip the car wrote is here.' : '';
  return `<div class="gap-note cf-note"><dl class="cf-counts"><dt>The car wrote</dt><dd>${esc(c.carText)}</dd><dt>On the share</dt><dd>${esc(c.shareText)}</dd></dl>
    <p class="cf-sum">${esc(`${sum}${kept}${cover}`.trim())}</p>
    ${(c.runs || []).map((r) => `<p class="cf-run"><span class="chip ${CF_KIND[r.kind]?.[1] || ''}">${esc(CF_KIND[r.kind]?.[0] || r.kind)}</span> <b>${esc(r.when)}</b> ${esc(r.why)}</p>`).join('')}</div>`;
}

function frame(v, d, on) {
  const p = dayParts(d.day);
  const cats = Object.entries(d.byCategory || {}).filter(([, n]) => n);
  const enc = d.encodedRecordings ? (d.encodedRecordings === d.recordings ? 'all encoded' : `${d.encodedRecordings}/${d.recordings} encoded`) : '';
  const ix = (d.speedIndex?.indexed ? (d.speedIndex.indexed >= d.speedIndex.clips ? 'Indexed' : `Indexed ${d.speedIndex.indexed}/${d.speedIndex.clips}`) : '');
  // footage the car recorded that is not on the share yet (the Sentry USB's archive)
  const gap = gapLabel(d.archive);
  return `<button class="frame${on ? ' on' : ''}" type="button" data-day="${esc(d.day)}" aria-pressed="${on}" aria-label="${esc(dayTitle(d.day))}: ${plural(d.recordings, 'recording')}, ${esc(bytes(d.bytes))}${gap ? `, ${esc(gap)}` : ''}">
    <div class="frame-pic">${d.thumbId ? `<img class="thumb-img" loading="lazy" alt="" src="${thumb(v, d.thumbId)}">` : ''}<div class="frame-date"><b>${esc(p.dd)}</b><span>${esc(p.mon)} · ${esc(p.wd)}</span></div></div>
    <div class="frame-info"><span class="frame-cats">${cats.map(([c, n]) => `<span class="chip ${CAT_CHIP[c] || ''}" style="padding:1px 8px;font-size:12px"><i class="dot cat-${esc(c)}"></i>${n}</span>`).join('')}</span>
      <span class="muted">${footMinutes(d.minutes)} · ${esc(bytes(d.bytes))}${d.protected ? ` · ${d.protected} protected` : ''}${enc ? ` · ${enc}` : ''}</span>${ix ? `<span class="chip violet" style="padding:1px 8px;font-size:12px;align-self:flex-start" title="Speeds read for the Viewer's speed graph">${esc(ix)}</span>` : ''}${gap ? `<span class="chip gap ${GAP_TONE[d.archive.state] || 'teal'}" title="${esc(d.archive.summary)}">${esc(gap)}</span>${carChip(d.archive)}` : ''}${d.canRecordings > 0 ? `<span class="chip can" style="padding:1px 8px;font-size:12px;align-self:flex-start" title="${esc(`CAN Bridge data for ${plural(d.canRecordings, 'recording')} of this day (car data in the Viewer)`)}">${d.canRecordings === d.recordings ? 'CAN' : `CAN ${d.canRecordings}/${d.recordings}`}</span>` : ''}</div>
  </button>`;
}

function encodedChip(r) {
  const e = r.encoded;
  if (!e || !e.clips || !e.encoded) return '';
  const names = (e.codecs || []).map((c) => CODEC[c] || c).join(' + ');
  return `<span class="chip violet">${e.encoded === e.clips ? `${esc(names)}` : `${e.encoded}/${e.clips} encoded`}</span>`;
}

// an hour's tags in this pack's chips (web/dayHours.js)
const HOUR_CHIP = { sentry: 'magenta', saved: 'green', can: 'can', encoded: 'violet', protected: 'green' };
const hourTag = (t) => `<span class="chip ${HOUR_CHIP[t.kind] || ''}"${t.kind === 'can' ? ` title="${esc(CAN_TITLE)}"` : ''}>${t.kind === 'protected' ? icon('lock') : ''}${esc(t.text)}</span>`;

function card(v, r, selected, open, admin) {
  const range = r.end && r.end !== r.start ? `${timeOf(r.start)}–${timeOf(r.end)}` : timeOf(r.start);
  const none = r.clipCount === 0; // an event with only its event files: nothing to play
  return `<article class="rec${selected ? ' sel' : ''}" data-id="${esc(r.id)}">
    ${none ? '<div class="rec-pic none">' : `<button class="rec-pic" type="button" data-play aria-label="Play ${esc(r.category)} recording at ${esc(range)}">`}
      ${r.thumbRel || r.frontRel ? `<img class="thumb-img" loading="lazy" alt="" src="${thumb(v, r.id)}">` : ''}
      <span class="tags"><span class="chip ${CAT_CHIP[r.category] || ''}">${esc(r.category)}</span>${placeText(r) ? `<span class="chip">${esc(placeText(r))}</span>` : ''}${r.can === true ? `<span class="chip can" title="${esc(CAN_TITLE)}">CAN</span>` : ''}${r.protected ? `<span class="chip green">${icon('lock')}Protected</span>` : ''}${encodedChip(r)}</span>
      ${none ? '</div>' : `<span class="play-orb">${icon('play')}</span>
    </button>`}
    <div class="rec-body">
      <div class="rec-time">${esc(range)}</div>
      <div class="rec-meta">${none ? '<span>No camera clips</span>' : `<span>${footMinutes(r.minutes)}</span><span>${plural(r.cameras.length, 'camera')}</span>`}<span>${plural(r.fileCount, 'file')}</span><span>${esc(bytes(r.bytes))}</span>${r.eventAt ? `<span>event ${esc(timeOf(r.eventAt))}</span>` : ''}</div>
      <div class="rec-acts">
        ${admin ? `<label class="check"><input type="checkbox" data-pick${selected ? ' checked' : ''}> Select</label>
        <button class="btn sm" type="button" data-protect="${r.protected ? 'off' : 'on'}">${icon(r.protected ? 'unlock' : 'lock')}${r.protected ? 'Unprotect' : 'Protect'}</button>
        ${r.protected ? '' : `<button class="btn sm" type="button" data-trash>${icon('trash')}Bin</button>`}` : ''}
        <button class="btn sm ghost" type="button" data-files aria-expanded="${open}">${open ? 'Hide files' : 'Files'}</button>
      </div>
      ${open ? `<ul class="files" data-files-list><li><span class="muted">Loading…</span></li></ul>` : ''}
    </div>
  </article>`;
}

export default {
  title: 'Footage',
  kicker: 'Filmstrip',
  icon: 'film',
  vehicle: true,
  topics: ['inventory', 'vehicles'],
  async mount(ctx) {
    const { body, actions } = ctx;
    const v = current();
    const admin = (await api('/api/auth/me')).role === 'admin';
    if (!ctx.alive()) return {};
    actions.innerHTML = `${vehiclePicker()}${v ? `<button class="btn" type="button" id="rescan">${icon('refresh')} Refresh</button><button class="btn" type="button" id="speed-index" title="Read every clip's speed now, for the Viewer's speed graph">${icon('refresh')} Index speeds</button><a class="btn" href="#/encoder">${icon('orbit')} Convert</a>` : ''}`;
    if (!v) {
      body.innerHTML = empty('No vehicle yet', 'Add one in Settings to see its footage.', `<a class="btn primary" href="#/settings/vehicles/new">${icon('plus')} Add a vehicle</a>`);
      return {};
    }
    if (keep.vehicleId !== v.id) Object.assign(keep, { vehicleId: v.id });
    // back from the Viewer: the hour or recording that was pressed (before anything rewrites the address)
    const back = footageBack(v.id);
    // "Show in Footage" (?at=<clip>&rec=<recording>) and a clip that will not play (?all=1) show every kind of
    // footage for this visit: a filter left on would hide what was asked for
    let at = ctx.query?.get('at') || '';
    // (the recording that was watched: an event can hold copies of the same minutes)
    const atRec = ctx.query?.get('rec') || '';
    let scrollTo = Boolean(at) && !back;
    // (on the way back the filter as it was left, whatever the address still asks for)
    let filt = (back ? back.more?.all : at || ctx.query?.get('all')) ? { category: 'all', protectedOnly: false } : keep;
    // a filter picked here is the one that is remembered again
    const setFilter = (change) => { filt = Object.assign(keep, filt, change); };
    let days = [];
    let total = 0;
    let dates = [];
    let chosen = ctx.params[0] || back?.day || null;
    let recs = [];
    let view = at ? 'recordings' : back?.more?.view || dayView(); // 'hours' or 'recordings', remembered in this browser
    let shown = ''; // the view whose answer is here
    let byHour = []; // the day's hours with footage
    addHoursCss();
    const selected = new Set();
    const open = new Set();
    let dead = false;
    let meta = null;
    let stripHtml = '';
    let dayHtml = '';

    body.innerHTML = `<div class="foot-bar">
        <div class="field"><span>Show</span><div class="seg" role="group" aria-label="Category">${CATS.map(([k, label]) => `<button type="button" data-cat="${k}" aria-pressed="${filt.category === k}">${label}</button>`).join('')}</div></div>
        <label class="field" title="${esc(PROTECTED_HELP)}">Protected<select class="input" id="prot">${protectedOptions(filt.protectedOnly)}</select></label>
        <label class="field" style="margin-left:auto">Jump to a date<input class="input" type="date" id="jump"></label>
      </div>
      <p class="muted small" id="foot-sum"></p>
      <div class="note warn" id="foot-gone" hidden></div>
      <div id="foot-usb" hidden></div>
      <div class="filmstrip-wrap">
        <button class="btn icon strip-nav l glass" type="button" data-strip="-1" aria-label="Scroll to newer days">${icon('left')}</button>
        <div class="filmstrip" id="strip" role="group" aria-label="Days, newest first"></div>
        <button class="btn icon strip-nav r glass" type="button" data-strip="1" aria-label="Scroll to older days">${icon('right')}</button>
      </div>
      <div id="day"></div>`;
    const strip = $('#strip', body);
    const dayBox = $('#day', body);
    const usb = mountSentryUsb($('#foot-usb', body), v, { tagClass: (tone) => USB_TAG[tone], h24: () => hourOpts().hour12 === false });

    const q = (extra = {}) => new URLSearchParams({ category: filt.category, ...(filt.protectedOnly ? { protected: filt.protectedOnly } : {}), ...extra });
    // (more: this visit shows every kind of footage, or another view, than the remembered ones)
    const now = () => ({ vehicle: v.id, day: chosen, more: { all: filt !== keep, view } });
    const offLeaving = watchLeaving(dayBox, now);
    // the clip asked for is only for the first look: another view or filter is a look of its own
    const dropAt = () => {
      if (!at) return;
      at = '';
      if (chosen) history.replaceState(null, '', `#/footage/${encodeURIComponent(chosen)}`);
    };
    // nothing to show: which filter hides it, and a way out of it
    const filtered = () => filt.category !== 'all' || Boolean(filt.protectedOnly);
    const noMatch = () => empty('Nothing matches', `The filter is set to: ${esc([filt.category === 'all' ? '' : CATS.find(([k]) => k === filt.category)?.[1] || filt.category, !filt.protectedOnly ? '' : filt.protectedOnly === 'nostar' ? 'protected without a star' : 'protected'].filter(Boolean).join(', '))}.`, '<button class="btn" type="button" data-show-all>Show everything</button>');
    const drawFilter = () => {
      $$('[data-cat]', body).forEach((b) => b.setAttribute('aria-pressed', String(b.dataset.cat === filt.category)));
      $('#prot', body).value = filt.protectedOnly || '';
    };
    // the strip of days could not be read: said, with a retry (the days read before stay)
    const reload = async () => {
      try {
        await loadDays();
      } catch (err) {
        if (dead) return;
        if (days.length) toast(err.message, 'bad');
        else dayBox.innerHTML = `<div class="note bad"><p>${esc(err.message)}</p><button class="btn sm" type="button" data-strip-retry>Try again</button></div>`;
        return;
      }
      await loadDay();
    };

    // One read of older days at a time (a second press shares it), and never across a full
    // read: both would start from the same place and list the same days twice.
    let daySeq = 0;
    // a day moved to the Recycle Bin, and the one to show once it is gone: { day, next }
    let goneTo = null;
    let full = null;
    let adding = null;
    async function loadDays(append = false) {
      if (append) {
        adding ||= (async () => {
          try {
            do { await full?.catch(() => {}); } while (full);
            await readDays(true);
          } finally { adding = null; }
        })();
        return adding;
      }
      const run = readDays(false);
      full = run;
      try { await run; } finally { if (full === run) full = null; }
    }
    async function readDays(append) {
      const mine = ++daySeq;
      const want = append ? days.length + PAGE : Math.max(PAGE, days.length);
      let list = append ? days : [];
      let out;
      for (;;) {
        // (the server gives at most 100 days at a time)
        const limit = list.length < want ? Math.min(100, want - list.length) : 100;
        out = await api(`/api/vehicles/${encodeURIComponent(v.id)}/days?${q({ offset: String(list.length), limit: String(limit) })}`);
        if (dead || mine !== daySeq) return; // a newer read is under way
        const have = new Set(list.map((d) => d.day));
        const more = out.days.filter((d) => !have.has(d.day));
        // footage came or went meanwhile, so the places moved: read them again from the newest
        if (append && !more.length && list.length < out.total) { await readDays(false); return; }
        list = [...list, ...more];
        if (!more.length || list.length >= out.total) break;
        // the chosen day may be further back (an old day's address, opened again)
        const seen = goneTo && goneTo.day === chosen && !(out.dates || []).includes(chosen) ? goneTo.next : chosen;
        const further = !append && seen && (out.dates || []).includes(seen) && list[list.length - 1].day > seen;
        if (list.length >= want && !further) break;
      }
      meta = out;
      total = out.total;
      dates = out.dates || [];
      days = list;
      if (!chosen || (!days.some((d) => d.day === chosen) && !append)) {
        // (the day beside the one deleted, not the newest: the next to look at)
        const beside = goneTo && goneTo.day === chosen && days.find((d) => d.day === goneTo.next)?.day;
        chosen = beside || days[0]?.day || null;
        if (beside) history.replaceState(null, '', `#/footage/${encodeURIComponent(beside)}`);
        goneTo = null;
      }
      drawStrip();
    }

    function drawStrip() {
      $('#foot-sum', body).textContent = `${plural(total, 'day')} · ${plural(meta?.recordings || 0, 'recording')}${meta?.scanning ? ' · scanning…' : ''} · times in the vehicle’s time zone (${v.timezone || 'UTC'})`;
      const jump = $('#jump', body);
      if (dates.length) { jump.min = dates[dates.length - 1]; jump.max = dates[0]; }
      // scans wait for a drive the footage was on: someone can say it is not coming back
      const gone = $('#foot-gone', body);
      gone.hidden = !driveGone(meta?.error);
      gone.innerHTML = gone.hidden ? '' : `<p>${esc(meta.error)}</p><button class="btn sm" type="button" data-drive-gone>${DRIVE_GONE.button}</button>`;
      if (!days.length) {
        strip.innerHTML = '';
        dayBox.innerHTML = !meta?.error && !meta?.scanning && filtered() ? noMatch() : empty(meta?.error ? 'The footage can’t be read' : meta?.scanning ? 'Scanning…' : 'No footage here', meta?.error ? esc(meta.error) : 'Recordings show up here once the vehicle has some.');
        return;
      }
      const html = days.map((d) => frame(v, d, d.day === chosen)).join('')
        + (days.length < total ? `<button class="frame more-days" type="button" id="older">${icon('right')}<span>Older days<br><span class="muted small">${total - days.length} more</span></span></button>` : '');
      // a live update with nothing new leaves the strip (and the focus in it) alone
      if (html === stripHtml && strip.childElementCount) return;
      stripHtml = html;
      const sx = strip.scrollLeft;
      strip.innerHTML = html;
      strip.scrollLeft = sx;
    }

    async function loadDay() {
      if (!chosen) return;
      const day = chosen;
      // an answer counts only while the page still asks for the same day and filters
      const { category, protectedOnly } = filt;
      const asked = view;
      const late = () => dead || day !== chosen || asked !== view || category !== filt.category || protectedOnly !== filt.protectedOnly;
      if (!dayBox.querySelector('.day-head') || dayBox.dataset.day !== day) { dayBox.innerHTML = '<p class="loading">Loading the recordings…</p>'; dayHtml = ''; }
      dayBox.dataset.day = day;
      try {
        if (asked === 'hours') {
          const out = await api(`/api/vehicles/${encodeURIComponent(v.id)}/hours?${q({ date: day })}`);
          if (late()) return;
          byHour = out.hours;
        } else {
          const extra = { date: day, limit: '500' };
          const out = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings?${q(extra)}`);
          if (late()) return;
          recs = out.recordings.sort((a, b) => String(a.start).localeCompare(String(b.start)));
        }
        shown = asked;
      } catch (err) {
        if (late()) return;
        dayBox.innerHTML = `<div class="note bad"><p>${esc(err.message)}</p><button class="btn sm" type="button" data-day-retry>Try again</button></div><div class="day-view">${viewSwitchHtml(view, { button: 'btn sm' })}</div>`;
        return;
      }
      drawDay();
    }

    // the day by the hour, earliest first as its recordings are
    function hoursPart() {
      if (!byHour.length) return filtered() ? noMatch() : empty('Nothing that day', 'No footage left on this day.');
      const open = (h) => `#/viewer/${encodeURIComponent(v.id)}/day/${encodeURIComponent(chosen)}?hour=${String(h).padStart(2, '0')}`;
      return hoursHtml(byHour, { latestFirst: false, vehicleId: v.id, h24: clockPref.h24, bytes, play: (h) => `${open(h)}&autoplay=1`, export: (h) => `${open(h)}&export=1`, link: 'btn sm', tag: hourTag });
    }

    function drawDay() {
      const hourly = shown === 'hours';
      const d = days.find((x) => x.day === chosen);
      const sel = recs.filter((r) => selected.has(r.id));
      const plays = hourly ? byHour.length > 0 : recs.some((r) => r.clipCount !== 0);
      const html = `<div class="day-head"><div><p class="muted small">${d ? `${plural(d.recordings, 'recording')} · ${footMinutes(d.minutes)} · ${esc(bytes(d.bytes))}` : ''}</p><h2>${esc(dayTitle(chosen))}</h2></div>
        <div class="row">${plays ? `<a class="btn primary" href="#/viewer/${encodeURIComponent(v.id)}/day/${encodeURIComponent(chosen)}?autoplay=1">${icon('play')} Play day</a>` : ''}
          ${admin ? `${hourly ? '' : `<button class="btn" type="button" data-select-all>${icon('select')} Select all</button>`}
          <button class="btn" type="button" data-trash-day="day">${icon('trash')} Delete this day</button>
          <button class="btn" type="button" data-trash-day="through">Delete through this date</button>` : ''}</div></div>
        ${d?.archive ? `<p class="gap-note${d.archive.state === 'partial' ? ' amber' : d.archive.state === 'waiting' || d.archive.state === 'car' ? ' slate' : ''}">${esc(d.archive.summary)}${d.archive.state === 'partial' ? ` ${esc(d.archive.advice || ADVICE)}` : ''}</p>` : ''}
        ${carFilesNote(d?.carFiles)}
        <div class="day-view">${viewSwitchHtml(view, { button: 'btn sm' })}${hourly ? `<p class="muted small">The bar is the hour's 60 minutes, filled where there is footage. <span class="day-key"><i class="cat-Sentry"></i>Sentry</span> <span class="day-key"><i class="cat-Saved"></i>Saved</span>${admin ? ' To protect, delete or download one recording, use By recording.' : ''}</p>` : ''}</div>
        ${admin && selected.size && !hourly ? `<div class="selbar" role="region" aria-label="Selection"><b>${selected.size} selected</b><span class="spacer"></span>
          <button class="btn sm" type="button" data-bulk="protect">${icon('lock')} Protect</button>
          <button class="btn sm" type="button" data-bulk="unprotect"${sel.some((r) => r.protected) ? '' : ' disabled'}>${icon('unlock')} Unprotect</button>
          <button class="btn sm danger" type="button" data-bulk="trash">${icon('trash')} Move to Bin</button>
          <button class="btn sm ghost" type="button" data-bulk="clear">Clear</button></div>` : ''}
        ${hourly ? hoursPart() : recs.length ? `<div class="recs">${recs.map((r) => card(v, r, selected.has(r.id), open.has(r.id), admin)).join('')}</div>` : filtered() ? noMatch() : empty('Nothing that day', 'No footage left on this day.')}`;
      if (html === dayHtml && dayBox.querySelector('.day-head')) return;
      dayHtml = html;
      dayBox.innerHTML = html;
      if (!hourly) for (const id of open) loadFiles(id);
      back?.show(dayBox);
      showAt();
    }
    // the recording with the clip asked for: marked, and in sight once
    function showAt() {
      const r = at && shown === 'recordings' ? recs.find((x) => x.id === atRec) || recordingAt(recs, at) : null;
      const row = r && $(`.rec[data-id="${CSS.escape(r.id)}"]`, dayBox);
      if (!row) return;
      row.classList.add('at');
      if (!scrollTo) return;
      scrollTo = false;
      row.scrollIntoView({ block: 'center', behavior: 'instant' });
      if (!document.activeElement || document.activeElement === document.body) row.querySelector('[data-play]')?.focus({ preventScroll: true });
    }

    async function loadFiles(id) {
      const list = $(`.rec[data-id="${CSS.escape(id)}"] [data-files-list]`, dayBox);
      if (!list) return;
      try {
        const d = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings/${encodeURIComponent(id)}`);
        const ev = d.event ? `<li><span>${icon('pin', 'ico-sm')} ${esc([reasonText(d.event.reason), d.event.city, d.event.street].filter(Boolean).join(' · ') || 'Event')}</span><span></span><span></span></li>` : '';
        list.innerHTML = ev + d.files.map((f) => `<li><span title="${esc(f.rel)}">${esc(f.rel.split('/').pop())}</span><span>${'codec' in f ? (f.codec ? `<span class="chip ${ENCODED.has(f.codec) ? 'violet' : ''}" style="font-size:12px;padding:1px 8px">${esc(CODEC[f.codec] || f.codec)}</span>` : '<span class="muted">checking</span>') : ''} <span class="muted">${esc(bytes(f.size))}</span></span><a class="btn icon ghost" href="/api/media?path=${encodeURIComponent(f.path)}" download aria-label="Download ${esc(f.rel.split('/').pop())}">${icon('download', 'ico-sm')}</a></li>`).join('');
      } catch (err) {
        list.innerHTML = `<li><span>${esc(err.message)}</span></li>`;
      }
    }

    async function protect(ids, on) {
      if (!admin) return;
      try {
        const out = await api(`/api/vehicles/${encodeURIComponent(v.id)}/protect`, { body: { ids, protected: on } });
        toast(`${on ? 'Protected: policies and the Bin leave it alone.' : 'Protection removed.'}${missingText(out.missing)}`, out.missing ? 'bad' : 'ok');
      } catch (err) { toast(err.message, 'bad'); }
      await loadDay();
    }

    // the day to show once this one is gone: the next older, or newer (everything older went with it)
    function dayBeside(day, through) {
      const i = dates.indexOf(day);
      goneTo = i < 0 ? null : { day, next: (through ? '' : dates[i + 1]) || dates[i - 1] || '' };
    }

    async function trash(ids) {
      const target = moveTarget(v, () => admin && !dead && ctx.alive(), () => [chosen, filt.category, filt.protectedOnly, view, ...selected]);
      if (!target.active()) return;
      const wanted = new Set(ids);
      const selectedRows = recs.filter((r) => wanted.has(r.id));
      if (selectedRows.length !== wanted.size) { toast(changedList, 'bad'); return; }
      const list = selectedRows.filter((r) => !r.protected);
      if (!list.length) { toast('Nothing to move. Protected recordings stay where they are.'); return; }
      ids = list.map((r) => r.id);
      const size = list.reduce((n, r) => n + r.bytes, 0);
      const label = esc(target.name) + (list.length === 1 ? ' · ' + esc(list[0].start || list[0].day) : '');
      let preview;
      try { preview = await previewMove(target, ids); } catch (err) { toast(err.message, 'bad'); return; }
      if (!preview || !target.active()) return;
      const can = preview.can;
      if (!(await confirmDialog({
        title: `Move ${plural(ids.length, 'recording')} to the Recycle Bin?`,
        active: target.active,
        body: `<p>${label}</p><p>${esc(bytes(size))} moves to the Recycle Bin on the same share. It stays there until you empty it, or until your cleanup policy does if it is set to. You can restore it until then. ${SPACE_LATER}</p>${selectedRows.length > list.length ? '<p>Protected recordings are skipped.</p>' : ''}${canWithHtml(can, false)}`,
        ok: 'Move to Bin', danger: true
      })) || !target.active()) return;
      const withCan = can && !can.skip && withCanChecked();
      // (before it is sent: a live update can list the days again before the answer is here)
      dayBeside(chosen, false);
      try {
        const out = await api(target.base + '/trash', { body: { ids, ...(withCan ? { withCan: true } : {}) } });
        out.items ??= out.itemIds; // The two server versions name the resulting bin IDs differently.
        const message = showMove(out) + canToast(out.can);
        const undo = out.moved?.length && out.items?.length;
        toast(message + (out.moved?.length ? ` (${bytes(out.bytes)}) ${SPACE_LATER}` : '') + (undo && out.can?.removed ? ' Undo brings back only the footage.' : ''),
          out.stopped || out.partial?.length || !out.moved?.length ? 'bad' : 'ok', undo ? {
          label: 'Undo',
          async run() {
            const done = await undoMove(target.id, list, out.items || [], api);
            if (!done) return; // (signed out)
            toast(done.text, done.ok ? 'ok' : 'bad');
            await loadVehicles().catch(() => {});
            if (!dead) await reload();
          }
        } : null);
        ids.forEach((id) => selected.delete(id));
      } catch (err) { toast(err.message, 'bad'); }
      await loadVehicles().catch(() => {});
      await loadDays();
      await loadDay();
    }

    async function trashDays(through) {
      const target = moveTarget(v, () => admin && !dead && ctx.alive(), () => [chosen, filt.category, filt.protectedOnly, view]);
      if (!target.active()) return;
      const day = chosen;
      const { category, protectedOnly } = filt;
      const req = { day, through, category };
      let pre;
      try {
        pre = await previewDay(target, req);
      } catch (err) { toast(err.message, 'bad'); return; }
      if (!pre || !target.active()) return;
      if (!pre.recordings && !pre.crossing) {
        toast(pre.continuing ? 'It runs on past midnight into the next day, so it stays. Select the recording itself to move it.' : pre.arrivedLater ? CAME_LATER : pre.protected ? 'Everything there is protected: nothing to move.' : 'Nothing to move.');
        return;
      }
      const what = `${through ? `${esc(dayTitle(day))} and every older day` : esc(dayTitle(day))} of ${esc(target.name)}`;
      const scope = `${what}${category === 'all' ? '' : ` (${esc(category)} only)`}`;
      if (!(await confirmDialog({
        active: target.active,
        title: through ? 'Delete through this date?' : 'Delete this day?',
        body: `${protectedOnly ? '<p>This includes unprotected recordings hidden by the Protected filter.</p>' : ''}${pre.recordings ? `<p>${plural(pre.recordings, 'recording')} from ${scope}, ${esc(bytes(pre.bytes))}${through && pre.days > 1 ? ` over ${plural(pre.days, 'day')}` : ''}, move to the Recycle Bin.</p>` : `<p>${scope}.</p>`}${crossingHtml(pre, through, bytes)}
          <p class="muted">They stay in the Bin until you empty it, or until your cleanup policy does if it is set to.${pre.protected ? ` ${plural(pre.protected, 'protected recording')} stay${pre.protected === 1 ? 's' : ''}.` : ''}${runsOnText(pre)}${laterText(pre.arrivedLater)} ${SPACE_LATER}</p>${canWithHtml(pre.can, true)}`,
        ok: through ? 'Delete through this date' : 'Delete this day',
        danger: true
      }))) return;
      if (!target.active()) return;
      const withCan = pre.can && !pre.can.skip && withCanChecked();
      const crossing = pre.crossing && crossingChecked();
      if (!pre.recordings && !crossing) { toast('Nothing was moved.'); return; }
      if (chosen === day && filt.category === category) dayBeside(day, through); // (before it is sent, as above)
      try {
        const { message, moved, failed } = await moveDay(target, req, pre, withCan, crossing);
        toast(message + (moved ? ` ${SPACE_LATER}` : ''), failed ? 'bad' : 'ok', { label: 'Open Recycle Bin', run: () => ctx.go('#/bin') });
        selected.clear();
      } catch (err) { toast(err.message, 'bad'); }
    }

    const offHours = wireHours(dayBox, {
      async onView(to) {
        dropAt();
        view = to;
        selected.clear();
        await loadDay();
        // (drawn again: the keyboard stays on the switch)
        if (!dead && document.activeElement === document.body) $(`[data-dh-view="${view}"]`, dayBox)?.focus({ preventScroll: true });
      }
    });

    const choose = (day, scroll = true) => {
      if (!day || day === chosen) return;
      at = '';
      chosen = day;
      selected.clear();
      history.replaceState(null, '', `#/footage/${encodeURIComponent(day)}`);
      $$('.frame[data-day]', strip).forEach((f) => {
        const on = f.dataset.day === day;
        f.classList.toggle('on', on);
        f.setAttribute('aria-pressed', String(on));
        if (on && scroll) f.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'smooth' });
      });
      loadDay();
    };

    body.addEventListener('click', async (e) => {
      const t = e.target;
      if (t.closest('[data-day-retry]')) { dayBox.innerHTML = ''; loadDay(); return; }
      if (t.closest('[data-strip-retry]')) { dayBox.innerHTML = '<p class="loading">Loading…</p>'; reload(); return; }
      if (t.closest('[data-drive-gone]')) {
        sayDriveGone(v.id, api, confirmDialog).then((said) => said && toast('Looking through the footage again…'), (err) => toast(err.message, 'bad'));
        return;
      }
      const cat = t.closest('[data-cat]');
      if (cat) {
        dropAt();
        setFilter({ category: cat.dataset.cat });
        drawFilter();
        selected.clear();
        await reload();
        return;
      }
      if (t.closest('[data-show-all]')) {
        dropAt();
        setFilter({ category: 'all', protectedOnly: false });
        drawFilter();
        await reload();
        // (the button is gone: the keyboard goes to the filter it changed)
        if (!dead && document.activeElement === document.body) $('[data-cat="all"]', body)?.focus({ preventScroll: true });
        return;
      }
      const fr = t.closest('.frame[data-day]');
      if (fr) { choose(fr.dataset.day, false); return; }
      const older = t.closest('#older');
      if (older) {
        older.disabled = true;
        try { await loadDays(true); } catch (err) { toast(err.message, 'bad'); } finally { older.disabled = false; }
        return;
      }
      const nav = t.closest('[data-strip]');
      if (nav) { strip.scrollBy({ left: Number(nav.dataset.strip) * strip.clientWidth * 0.8, behavior: 'smooth' }); return; }
      if (t.closest('[data-select-all]')) {
        // (never clips of the next day with it)
        const { list, left } = ofOneDay(recs);
        list.forEach((r) => selected.add(r.id));
        if (left) toast(leftText(left));
        drawDay();
        return;
      }
      const td = t.closest('[data-trash-day]');
      if (td) { trashDays(td.dataset.trashDay === 'through'); return; }
      const bulk = t.closest('[data-bulk]');
      if (bulk) {
        const ids = [...selected];
        if (bulk.dataset.bulk === 'clear') { selected.clear(); drawDay(); } else if (bulk.dataset.bulk === 'trash') trash(ids);
        else protect(ids, bulk.dataset.bulk === 'protect');
        return;
      }
      const rec = t.closest('.rec');
      if (!rec) return;
      const id = rec.dataset.id;
      if (t.closest('[data-play]')) {
        leaveFootage({ ...now(), row: id });
        ctx.go(`#/viewer/${encodeURIComponent(v.id)}/${encodeURIComponent(id)}?autoplay=1`);
        return;
      }
      const pr = t.closest('[data-protect]');
      if (pr) { protect([id], pr.dataset.protect === 'on'); return; }
      if (t.closest('[data-trash]')) { trash([id]); return; }
      if (t.closest('[data-files]')) {
        if (open.has(id)) open.delete(id);
        else open.add(id);
        drawDay();
      }
    });
    body.addEventListener('change', async (e) => {
      const t = e.target;
      if (t.id === 'prot') { dropAt(); setFilter({ protectedOnly: t.value }); selected.clear(); await reload(); return; }
      if (t.id === 'jump' && t.value) {
        const want = t.value;
        const has = dates.includes(want) ? want : dates.find((d) => d <= want) || dates[dates.length - 1];
        if (!has) return;
        while (!dead && !days.some((d) => d.day === has) && days.length < total) await loadDays(true);
        choose(has);
        return;
      }
      if (t.matches('[data-pick]')) {
        const id = t.closest('.rec').dataset.id;
        if (t.checked) selected.add(id);
        else selected.delete(id);
        drawDay();
      }
    });
    strip.addEventListener('keydown', (e) => {
      if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
      const i = days.findIndex((d) => d.day === chosen);
      const next = days[i + (e.key === 'ArrowRight' ? 1 : -1)];
      if (next) {
        e.preventDefault();
        choose(next.day);
        $(`.frame[data-day="${CSS.escape(next.day)}"]`, strip)?.focus();
      }
    });
    $('#speed-index', actions)?.addEventListener('click', (e) => followIndex(e.currentTarget, true));
    followIndex($('#speed-index', actions), false);
    $('#rescan', actions)?.addEventListener('click', async () => {
      try {
        await api(`/api/vehicles/${encodeURIComponent(v.id)}/scan`, { body: {} });
        toast('Looking through the footage again…');
      } catch (err) { toast(err.message, 'bad'); }
    });

    await reload();
    // the chosen day in the middle of the strip (sideways only: the page may be at a recording by now)
    const on = !dead && chosen && $(`.frame[data-day="${CSS.escape(chosen)}"]`, strip);
    if (on) strip.scrollLeft += on.getBoundingClientRect().left - strip.getBoundingClientRect().left - (strip.clientWidth - on.offsetWidth) / 2;
    return {
      async refresh() {
        usb.refresh();
        await reload();
      },
      destroy() { dead = true; offHours(); offLeaving(); usb.destroy(); }
    };
  }
};
