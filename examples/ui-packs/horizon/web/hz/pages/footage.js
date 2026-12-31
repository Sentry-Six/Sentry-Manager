import { showMove } from '/web/binResults.js';
// Footage as a music library: days are albums, recordings are the tracks of a
// playlist, each with a play button and a duration.
import { h, ico, api, app, car, size, count, since, dayName, words, wall, wallDay, toast, ask, sheet, act, local, segs, onSegs, pill, debounce, CAMS, CAM_NAME, CAM_TAG, CODEC_NAME, paint, paintOn, liveDraw, footMinutes, trackLength, hourOpts, clockPref } from '../core.js';
import { addHoursCss, dayView, hourShort, hoursHtml, viewSwitchHtml, wireHours } from '/web/dayHours.js';
import { mountSentryUsb } from '/web/sentryUsb.js';
import { missingText, CAME_LATER, laterText, SPACE_LATER } from '/web/cleanupNotes.js';
import { lastDay, ofOneDay, leftText, crossingHtml, crossingChecked, runsOnText, movingText, driveGone, DRIVE_GONE, sayDriveGone, protectedOptions, PROTECTED_HELP, keepPlace, toDayStart, undoMove } from '/web/footageDays.js';
import { footageBack, leaveFootage, watchLeaving } from '/web/footagePlace.js';
import { reasonText } from '/web/eventWords.js';

/** A recording's place tag: at the saved place it started and ended at, else from one and/or to one. */
const placeText = (r) => (r.place ? `at ${r.place}` : r.from && r.to ? `${r.from} → ${r.to}` : r.from ? `from ${r.from}` : r.to ? `to ${r.to}` : '');

// the Sentry USB line's tag, in this pack's pills (web/sentryUsb.js)
const USB_TAG = { ok: 'pill grn', busy: 'pill cyan', wait: 'pill slate', bad: 'pill org', stale: 'pill' };
// the day's archive tag: partly archived (orange), waiting for Sentry USB (the car left mid-transfer; neutral) or still arriving
// or "Car didn't record" (neutral): hours in Sentry Mode with no footage from a car that usually
// records then; nothing is missing from the share, the car is what to check
const GAP_TONE = { partial: 'org', waiting: 'slate', car: 'slate' };
const CAR_LABEL = 'Car didn\'t record';
const GAP_WORD = { partial: 'Partly archived?', waiting: 'Waiting for Sentry USB', car: CAR_LABEL };
// the car note next to another tag
// (with Sentry USB's list of what the car wrote: "Car didn't record ~N min" while driving)
const carMin = (a) => (a.carFiles?.carMissed ? ` ~${a.carFiles.carMissed} min` : '');
const carPill = (a) => (a.state !== 'car' && (a.sentryQuiet || a.carFiles?.carMissed) ? `<span class="pill slate" title="${h(a.sentryQuiet?.note || '')}">${CAR_LABEL}${carMin(a)}</span>` : '');
// missing minutes where the Pi took no snapshot in time; "Pi missed": Sentry USB's list shows
// the car wrote them and the Pi didn't keep or upload them
const gapWord = (a) => (a.state === 'partial' && a.carFiles?.piMissed ? 'Pi missed' : a.state === 'partial' && a.missedSnapshots?.length ? 'Pi missed snapshots' : a.state === 'car' ? `${CAR_LABEL}${carMin(a)}` : GAP_WORD[a.state] || 'Still arriving');
// what Sentry USB's list says the car wrote that day (the open day's header): the car's counts
// beside the share's, and the minutes it marks in words; unknown minutes only counted
const CF_KIND = { pi: ['Pi missed', 'org'], car: [CAR_LABEL, 'slate'], unknown: ['Unknown', ''], waiting: ['On its way', 'cyan'] };
const carFilesNote = (c) => {
  if (!c) return '';
  const counts = [c.piMissed ? `Pi missed ${c.piMissed} min` : '', c.carMissed ? `${CAR_LABEL} ${c.carMissed} min` : '', c.unknown ? `Unknown ${c.unknown} min` : '', c.waiting ? `On its way ${c.waiting} min` : '', c.deleted ? `Deleted in Manager ${c.deleted} min` : ''].filter(Boolean);
  const cover = c.coverage === 'none' ? ' Sentry USB\'s list doesn\'t cover this day, so it can\'t tell what the car wrote.' : c.coverage === 'partial' ? ' The list covers only part of this day.' : '';
  const kept = c.notArchived ? ` ${c.notArchived.toLocaleString()} file${c.notArchived === 1 ? '' : 's'} the car wrote ${c.notArchived === 1 ? 'is' : 'are'} of a kind this share doesn't get.` : '';
  // (all here is said only of a day the list covers whole)
  const sum = counts.length ? `${counts.join(' · ')}.` : c.coverage === 'full' && !c.notArchived ? 'Every clip the car wrote is here.' : '';
  return `<div class="note small cf-note"><p><span class="faint">Car wrote</span> ${h(c.carText)}</p><p><span class="faint">On the share</span> ${h(c.shareText)}</p>
    <p class="cf-sum">${h(`${sum}${kept}${cover}`.trim())}</p>
    ${(c.runs || []).map((r) => `<p class="cf-run"><span class="pill ${CF_KIND[r.kind]?.[1] || ''}">${h(CF_KIND[r.kind]?.[0] || r.kind)}</span> <b>${h(r.when)}</b> ${h(r.why)}</p>`).join('')}</div>`;
};

// "Also delete its CAN data" in a footage delete confirmation: shown only when a CAN Bridge key is
// mapped to the car (can: the server's count, null otherwise), unticked; those logs go for good, now
const canWithHtml = (can, whole) => (!can ? '' : `<label class="chk can-with"><input type="checkbox" data-with-can${can.skip ? ' disabled' : ''}> Also delete CAN data${whole ? ' for the whole recordings' : ''} (${count(can.logs || 0, 'log')})</label>
  <p class="dim can-with-note">${can.skip ? `Not possible right now: ${h(can.skip)}.` : 'The CAN logs are deleted for good now: they do not come back if you restore the footage from the Recycle Bin.'}${can.kept ? ` ${count(can.kept, 'log')} of minutes that other footage still covers stay${can.kept === 1 ? 's' : ''}.` : ''}</p>`);
const withCanChecked = () => Boolean(document.querySelector('[data-with-can]')?.checked);
const canToast = (c) => (!c ? '' : c.skip ? ` Its CAN data was not deleted: ${c.skip}.` : ` ${count(c.removed, 'CAN log')} deleted${c.pending ? ` (${c.pending} still arriving stay)` : ''}.`);

// Keep the request tied to the car and filters that were on screen at the click.
function moveTarget(v, here, filters) {
  const { id, name, timezone } = v;
  const stamp = JSON.stringify(filters());
  const active = () => here() && car()?.id === id && stamp === JSON.stringify(filters());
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
    if (r.started) return `Moving ${movingText(r, size)} to the Recycle Bin. Activity shows the progress.`;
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

const CAT_TONE = { Recent: 'cyan', Sentry: 'org', Saved: 'grn', Other: '' };
const thumbUrl = (vid, rid) => `/api/vehicles/${encodeURIComponent(vid)}/recordings/${encodeURIComponent(rid)}/thumbnail`;
const dur = (min) => trackLength(Math.floor(min) * 60);
/** Whether there is something to play: an event can hold only its own files, without a camera clip. */
const hasClips = (r) => r.clipCount !== 0;
// an hour row's tags, as the tracks have theirs
const HOUR_TONE = { sentry: 'org', saved: 'grn', can: 'can', encoded: 'mag' };

// what to check when a day looks only partly archived (the server sends its own words too)
const ARCHIVE_ADVICE = 'Check the Sentry USB: its Logs page, its archive settings and its Wi-Fi to the NAS. Clips it recycles before copying them are lost.';

// the first scan of a car is still on its way: nothing is missing, it is only not read yet
const FIRST_SCAN = 'Looking through the footage for the first time. This can take a few minutes; it shows up here by itself.';
const firstScan = (info) => Boolean(info?.scanning && !info.scannedAt && !info.error);

/** The day a picked date opens: that day, else the last one before it, else the oldest. '' while a year is still being typed. dates: newest first. */
function nearestDay(value, dates) {
  const oldest = dates[dates.length - 1] || '';
  if (!oldest || !/^\d{4}-\d\d-\d\d$/.test(value) || value.slice(0, 4) < oldest.slice(0, 4)) return '';
  return dates.find((d) => d <= value) || oldest;
}
/** The recording with the clip of that key (YYYY-MM-DD_HH-MM-SS): of two, the one that began last (an event, not the drive around it). */
function withClip(list, key) {
  const at = (s) => String(s || '').replace(' ', '_').replace(/:/g, '-');
  if (!key) return undefined;
  return list.filter((r) => hasClips(r) && at(r.start) <= key && key <= at(r.end || r.start)).sort((a, b) => at(b.start).localeCompare(at(a.start)))[0];
}
/** Text to search in or for: some browsers put a narrow space before AM and PM. */
const plain = (s) => String(s).replace(/[\u202f\u00a0]/g, ' ').toLowerCase();

let last = null; // the car and the address Footage was last open with

export default {
  async mount(el, { params, go, status, alive: here }) {
    const v = car();
    if (!v) {
      el.innerHTML = `<section class="ptitle hud"><div><h1 class="chrome">Footage</h1></div></section><section class="panel hud"><div class="blank">${ico('car', 'i big')}<p>No vehicle yet. Add one to see its footage.</p><a class="btn go" href="#/settings/vehicles?add=1">${ico('plus')}Add a vehicle</a></div></section>`;
      return {};
    }
    // back from the Viewer: the same Protected filter, search and place (web/footagePlace.js)
    const back = footageBack(v.id);
    // another car was picked with a day open: it may not have that day
    let switched = Boolean(last && last.car !== v.id && last.hash === location.hash);
    last = { car: v.id, hash: location.hash };
    // "Show in Footage" in the Viewer (at=<clip>): this visit shows the day by recording with no
    // filter on, so its recording is there. The remembered view and filters stay as they are.
    let visit = Boolean(params.get('at') && params.get('day'));
    let want = visit && !back && !switched ? params.get('at') : ''; // the clip to bring in sight, once (it means nothing for another car)
    let backRow = back?.row || ''; // the recording played last, current again once it is there
    const f = { cat: visit ? 'all' : local.get('ft.cat', 'all'), day: params.get('day') || '', prot: back?.prot || '', conv: visit ? 'all' : local.get('ft.conv', 'all'), q: back?.q || '', sel: new Set(), from: null, cur: 0 };
    let days = { days: [] };
    let recs = [];
    let total = 0;
    let shown = [];
    let meta = {};
    addHoursCss();

    el.innerHTML = `
      <section class="ptitle hud">
        <div><h1 class="chrome">Footage</h1><p id="ft-sum">${h(v.name)} · loading the library…</p></div>
        <div class="pacts"><button class="btn" type="button" id="ft-scan">${ico('refresh')}Refresh inventory</button><button class="btn" type="button" id="ft-index" title="Read every clip's speed now, for the Viewer's speed graph">${ico('hud')}Index speeds</button><a class="btn" href="#/encoder?new=1">${ico('engine')}Convert</a></div>
      </section>
      <div id="ft-usb" hidden></div>
      <section class="hud panel ft-filters" aria-label="Filters">
        <div class="row">
          ${segs('cat', [['all', 'All'], ['Recent', 'Recent'], ['Sentry', 'Sentry'], ['Saved', 'Saved'], ['Other', 'Other']], f.cat, 'Category')}
          ${segs('conv', [['all', 'Any codec'], ['no', 'Not converted'], ['yes', 'Converted']], f.conv, 'Conversion')}
          <select class="in" id="ft-prot" aria-label="Protected" title="${h(PROTECTED_HELP)}">${protectedOptions(f.prot)}</select>
          <input class="in grow" type="search" id="ft-q" placeholder="Search time, event, place, camera" aria-label="Search recordings" value="${h(f.q)}">
        </div>
      </section>
      <div class="ft-body">
        <section class="albums hud" aria-label="Days"><div class="ph"><h2>${ico('film')}Days</h2><input class="in ft-date" type="date" id="ft-date" aria-label="Go to a date" title="Go to a date" hidden><span class="faint tiny" id="ft-dayn"></span></div><div class="album-list" id="ft-days"></div></section>
        <section class="playlist hud" aria-label="Track list">
          <div class="pl-head" id="ft-head"></div>
          <div class="bulk" id="ft-bulk" hidden></div>
          <div class="ft-view" id="ft-view" hidden></div>
          <div class="ft-hours" id="ft-hours" hidden></div>
          <ol class="tracks" id="ft-tracks" aria-label="Recordings"></ol>
          <p class="pl-foot small faint" id="ft-foot"></p>
        </section>
      </div>`;
    const $ = (s) => el.querySelector(s);
    const usb = mountSentryUsb($('#ft-usb'), v, { tagClass: (tone) => USB_TAG[tone], h24: () => hourOpts().hour12 === false });

    // ---------- data ----------
    // (a late answer is dropped: the page shows another category by then)
    // The server gives at most 100 days at a time; Older days asks for 100 more.
    let dayWant = 100;
    let dayFilters = {};
    let daySeq = 0;
    async function loadDays(live = false) {
      const { cat, prot } = f;
      if (cat !== dayFilters.cat || prot !== dayFilters.prot) dayWant = 100;
      const mine = ++daySeq;
      const late = () => !alive || cat !== f.cat || prot !== f.prot || mine !== daySeq;
      const have = new Set();
      let out = { days: [], total: 0 };
      try {
        for (;;) {
          const got = await api(`/api/vehicles/${encodeURIComponent(v.id)}/days?${new URLSearchParams({ category: cat, offset: String(out.days.length), limit: '100', sum: '1', ...(prot ? { protected: prot } : {}) })}`);
          if (late()) return;
          const more = got.days.filter((d) => !have.has(d.day));
          for (const d of more) have.add(d.day);
          out = { ...got, days: out.days.concat(more) };
          if (!more.length || out.days.length >= got.total) break;
          if (out.days.length < dayWant) continue;
          // The dates cover the whole vehicle. Look for the open day only until the filtered rows pass it.
          const chosen = f.day;
          const oldest = more[more.length - 1].day;
          if (!chosen || have.has(chosen) || oldest <= chosen || !(got.dates || []).includes(chosen)) break;
        }
      } catch (err) {
        out = { ...out, error: err.message }; // (the days read so far stay)
      }
      if (late()) return;
      dayFilters = { cat, prot };
      days = out;
      if (live) liveDraw(el, drawDays); else drawDays();
    }
    function recQuery() {
      const q = new URLSearchParams({ category: f.cat, limit: '500' });
      if (f.day) q.set('date', f.day);
      if (f.prot) q.set('protected', f.prot);
      return q;
    }
    let recSeq = 0;
    let recDrawn = 0;
    let recsOf = ''; // the question recs answer
    let partial = false; // the first page of a long list is shown, the rest is on its way
    async function loadRecs(live = false) {
      const q = recQuery();
      const question = String(q);
      const mine = ++recSeq;
      // a late answer is dropped whole, never mixed in: another day or filter
      // was picked since, or a newer answer is already there
      const late = () => !alive || question !== String(recQuery()) || mine < recDrawn;
      let list = [];
      let n = 0;
      let info;
      let early = false;
      const show = () => {
        if (late()) return; // (held back while text was highlighted)
        drawHead();
        drawTracks();
      };
      const take = () => {
        recDrawn = mine;
        recs = list;
        recsOf = question;
        total = n;
        meta = info;
      };
      try {
        info = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings?${q}`);
        list = info.recordings;
        n = info.total;
        // The newest come first, so the first page is the top of the list: it is shown at once and
        // the rest follows. Not when this list is on the page already (it would shrink), nor with a
        // selection, a search or the codec filter: those need every recording.
        const there = recs.length && recsOf === question;
        if (!live && !there && list.length && list.length < n && !late() && f.conv === 'all' && !f.q.trim() && !f.sel.size) {
          early = partial = true;
          take();
          show();
        }
        while (list.length < n && list.length < 5000 && !late()) {
          q.set('offset', String(list.length));
          const more = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings?${q}`);
          if (!more.recordings.length) break;
          list = list.concat(more.recordings);
        }
      } catch (err) {
        list = [];
        n = 0;
        info = { error: err.message };
      }
      if (late()) return;
      partial = false;
      take();
      for (const id of [...f.sel]) if (!recs.some((r) => r.id === id)) f.sel.delete(id);
      // (an inventory update, or the rest of the list, waits while text on the page is highlighted)
      if (live || early) liveDraw(el, show, 'hz:ft-recs'); else show();
    }

    // ---------- days (albums) ----------
    let seek = ''; // a day picked by its date, to bring in sight in the list
    function drawDays() {
      // (it opens another day, and draws; never once another page is open: it writes the address)
      if (here() && (dayMissing() || dayGone())) return;
      const list = days.days || [];
      drawDate();
      $('#ft-dayn').textContent = count(days.total || 0, 'day');
      drawSum();
      // (the server's sum of every day, also those not loaded)
      const exact = typeof days.bytes === 'number';
      const all = exact ? days.bytes : list.reduce((n, d) => n + d.bytes, 0);
      keepPlace($('#ft-days'), f.day, () => paint($('#ft-days'), `<button type="button" class="album${f.day ? '' : ' on'}" data-day="" aria-pressed="${!f.day}">
          <span class="album-art all" aria-hidden="true">${ico('horizon')}</span>
          <span class="album-t"><b>All days</b><span class="small dim">${count(days.recordings || 0, 'track')} · ${!exact && list.length < days.total ? 'over ' : ''}${size(all)}</span></span></button>
        ${days.error ? `<p class="small badtx">${h(days.error)}</p>${driveGone(days.error) ? `<button class="btn sm" type="button" data-drive-gone>${DRIVE_GONE.button}</button>` : ''}` : ''}
        ${list.map((d) => {
          const cats = Object.entries(d.byCategory || {});
          const enc = d.clips ? Math.round((d.encoded / d.clips) * 100) : 0;
          // the speed graph's index for this day
          const ix = (d.speedIndex?.indexed ? (d.speedIndex.indexed >= d.speedIndex.clips ? 'Indexed' : `Indexed ${d.speedIndex.indexed}/${d.speedIndex.clips}`) : '');
          // footage the car recorded that is not on the share yet (the Sentry USB's archive)
          const gap = d.archive ? `<span class="album-gap"><span class="pill ${GAP_TONE[d.archive.state] || 'cyan'}" title="${h(d.archive.summary)}">${gapWord(d.archive)}</span>${d.archive.state === 'partial' && d.archive.carFiles?.piMissed ? `<span class="tiny faint">~${d.archive.carFiles.piMissed} min</span>` : d.archive.missingMinutes ? `<span class="tiny faint">~${d.archive.missingMinutes} min missing</span>` : ''}${carPill(d.archive)}</span>` : '';
          return `<button type="button" class="album${f.day === d.day ? ' on' : ''}" data-day="${h(d.day)}" aria-pressed="${f.day === d.day}">
            <span class="album-art" aria-hidden="true">${d.thumbId ? `<img alt="" loading="lazy" src="${thumbUrl(v.id, d.thumbId)}">` : ico('film')}</span>
            <span class="album-t"><b>${h(dayName(d.day))}</b><span class="small dim">${count(d.recordings, 'track')} · ${footMinutes(d.minutes)} · ${size(d.bytes)}</span>
              <span class="catbar" aria-hidden="true">${cats.map(([c, n]) => `<i class="c-${h(c)}" style="flex:${n}"></i>`).join('')}</span>
              <span class="tiny faint">${cats.map(([c, n]) => `${c} ${n}`).join(' · ')}${d.protected ? ` · ${d.protected} protected` : ''} · ${enc}% converted${ix ? ` · <span class="album-ix">${h(ix.toLowerCase())}</span>` : ''}</span>${d.canRecordings > 0 ? `<span class="album-gap"><span class="pill can" title="${h(`CAN Bridge data for ${count(d.canRecordings, 'recording')} of this day (car data in the Viewer)`)}">${(d.canRecordings === d.recordings ? 'CAN' : `CAN ${d.canRecordings}/${d.recordings}`)}</span></span>` : ''}${gap}</span></button>`;
        }).join('')}
        ${list.length && list.length < days.total ? `<button class="btn sm" type="button" data-older>Older days (${(days.total - list.length).toLocaleString()} more)</button>` : ''}
        ${!list.length && !days.error ? `<p class="small dim">${firstScan(days) ? 'Still looking…' : f.cat !== 'all' || f.prot ? 'No days match these filters.' : 'No days yet.'}</p>` : ''}`));
      if (seek) seeDay();
    }
    /** After a change of car: a day the new car did not record is not kept open. Once. */
    function dayMissing() {
      if (!switched || days.error || !days.dates?.length) return false;
      switched = false;
      if (!f.day || days.dates.includes(f.day)) return false;
      toast(`${v.name} has no footage on ${dayName(f.day, true)}.`);
      pickDay('');
      return true;
    }
    /** Once the open day was moved to the bin here and has left the list: the next older one opens, else the next newer. */
    function dayGone() {
      if (leaving && leaving.day !== f.day) leaving = null;
      if (!leaving || days.error) return false;
      const list = (days.days || []).map((d) => d.day);
      if (list.includes(f.day)) return false;
      const { day, through } = leaving;
      // (a next older day not read yet is in dates, which knows no filter)
      const older = through ? '' : list.find((d) => d < day) || (list.length < days.total && (days.dates || []).find((d) => d < day)) || '';
      pickDay(older || list.filter((d) => d > day).pop() || '');
      return true;
    }
    /** The date field: its first and last day, and the open one (not under someone typing in it). */
    function drawDate() {
      const date = $('#ft-date');
      const dates = days.dates || [];
      date.hidden = !dates.length;
      date.min = dates[dates.length - 1] || '';
      date.max = dates[0] || '';
      if (document.activeElement !== date) date.value = f.day;
    }
    /** Brings the day picked by its date in sight. Only the list scrolls, never the page. */
    function seeDay() {
      const box = $('#ft-days');
      const row = [...box.querySelectorAll('[data-day]')].find((x) => x.dataset.day === seek)?.getBoundingClientRect();
      if (!row) return; // (it is read next)
      seek = '';
      const at = box.getBoundingClientRect();
      box.scrollTop += row.top - at.top - (box.clientHeight - row.height) / 2;
      box.scrollLeft += row.left - at.left - (box.clientWidth - row.width) / 2;
    }
    // (browsers tell of every key that leaves a whole date: 1 on the way to 11 is January. So it waits
    // for a pause in typing, and lets go when another day was opened meanwhile)
    const goToDate = debounce((value, from) => {
      if (!alive || f.day !== from) return;
      const day = nearestDay(value, days.dates || []);
      if (!day) return;
      if (day !== value) toast(`No footage on ${dayName(value, true)}. Showing ${dayName(day, true)}.`);
      seek = day;
      if (day !== f.day) pickDay(day); else drawDays();
      if (seek) loadDays().finally(() => { seek = ''; }); // (an old day: the list is read as far as it)
    }, 700);
    $('#ft-date').addEventListener('change', (e) => goToDate(e.target.value, f.day));
    $('#ft-date').addEventListener('blur', (e) => { e.target.value = f.day; });
    $('#ft-days').addEventListener('click', (e) => {
      const older = e.target.closest('[data-older]');
      if (older) {
        older.disabled = true;
        dayWant = days.days.length + 100;
        loadDays().finally(() => { older.disabled = false; });
        return;
      }
      if (e.target.closest('[data-drive-gone]')) {
        sayDriveGone(v.id, api, (x) => ask({ ...x, yes: x.ok })).then((said) => said && toast('Refreshing the inventory…'), (err) => toast(err.message, 'bad'));
        return;
      }
      const b = e.target.closest('[data-day]');
      if (b) pickDay(b.dataset.day);
    });
    function pickDay(day) {
      f.day = day;
      f.cur = 0;
      leaving = null;
      want = backRow = '';
      visit = false;
      params.delete('at');
      toDayStart($('.albums'));
      history.replaceState(null, '', day ? `#/footage?day=${day}` : '#/footage');
      last.hash = location.hash;
      drawDays();
      loadRecs();
      loadHours();
      if (byHour()) drawTracks(); // (the hours of the day before go at once)
    }

    // ---------- what hides footage ----------
    const EVERYTHING = '<button class="btn sm" type="button" data-everything>Show everything</button>';
    /** The filters that are set, in words ('' for none). */
    const hiding = () => [f.cat === 'all' ? '' : f.cat, f.prot === 'nostar' ? 'protected without a star' : f.prot ? 'protected' : '', f.conv === 'no' ? 'not converted' : f.conv === 'yes' ? 'converted' : ''].filter(Boolean).join(', ');
    /** An empty list, as HTML: why. info: the server's answer. */
    function noneHtml(info, error = info?.error) {
      if (error) return h(error);
      if (firstScan(info)) return FIRST_SCAN;
      if (hiding()) return `Nothing matches: only ${h(hiding())} footage is shown. ${EVERYTHING}`;
      return f.day ? 'No footage on this day.' : 'No recordings here yet.';
    }
    const allOf = (name) => el.querySelector(`[data-segs="${name}"] [data-v="all"]`);
    el.addEventListener('click', (e) => {
      if (!e.target.closest('[data-everything]')) return;
      f.prot = '';
      $('#ft-prot').value = '';
      if (f.conv !== 'all') allOf('conv').click();
      allOf('cat').click(); // (reads everything again)
      allOf('cat').focus({ preventScroll: true });
    });
    /** The clip "Show in Footage" asked for is let go: something else was picked. */
    function dropAt() {
      want = '';
      if (!here() || !params.has('at')) return;
      params.delete('at');
      history.replaceState(null, '', f.day ? `#/footage?day=${f.day}` : '#/footage');
      last.hash = location.hash;
    }

    /** The totals above the lists: those of the days, which can answer after the recordings. */
    function drawSum() {
      if (!recDrawn) return; // (when it was scanned comes with the recordings)
      const inv = meta.scannedAt ? `inventory ${since(meta.scannedAt)}${meta.scanning ? ' · scanning…' : ''}` : '';
      $('#ft-sum').textContent = [v.name, ...(firstScan(meta) ? ['looking through the footage for the first time…'] : [`${count(days.recordings || 0, 'recording')} on ${count(days.total || 0, 'day')}`, inv]), `times are the car's (${v.timezone || 'local'})`].filter(Boolean).join(' · ');
    }
    function drawHead() {
      const d = (days.days || []).find((x) => x.day === f.day);
      const b = recs.reduce((n, r) => n + r.bytes, 0);
      // (a day's minutes from the server: a minute in Recent and in an event counts once)
      const mins = f.day && typeof meta.dayMinutes === 'number' ? meta.dayMinutes : recs.reduce((n, r) => n + (r.minutes || 0), 0);
      const first = recs.find(hasClips); // the newest that can be played
      $('#ft-head').innerHTML = `
        <div class="pl-art" aria-hidden="true">${d?.thumbId ? `<img alt="" src="${thumbUrl(v.id, d.thumbId)}">` : ico('horizon', 'i big')}</div>
        <div class="pl-info">
          <span class="tiny faint pl-kind">${f.day ? 'DAY' : 'LIBRARY'} · ${h(v.name)}</span>
          <h2 class="chrome pl-title">${h(f.day ? dayName(f.day, true) : 'All days')}</h2>
          <p class="small dim">${count(total, 'track')} · ${partial ? 'loading the rest…' : `${footMinutes(mins)} · ${size(b)}`}${f.cat !== 'all' ? ` · ${h(f.cat)} only` : ''}${f.prot === 'nostar' ? ' · protected without a star' : f.prot ? ' · protected only' : ''}</p>
          ${d?.archive ? `<p class="note small gap-note${d.archive.state === 'partial' ? ' org' : d.archive.state === 'waiting' || d.archive.state === 'car' ? ' slate' : ''}">${h(d.archive.summary)}${d.archive.state === 'partial' ? ` ${h(d.archive.advice || ARCHIVE_ADVICE)}` : ''}</p>` : ''}
          ${carFilesNote(d?.carFiles)}
          <div class="row">
            <button class="btn go" type="button" id="ft-playall"${first || hoursHere()?.length ? '' : ' disabled'}>${ico('play')}${f.day ? 'Play day' : 'Play newest day'}</button>
            ${app.admin && f.day ? `<button class="btn danger" type="button" id="ft-delday">${ico('bin')}Move day to Bin</button><button class="btn danger" type="button" id="ft-delthru">${ico('bin')}This day and older</button>` : ''}
          </div>
        </div>`;
      $('#ft-playall').onclick = () => {
        const day = f.day || first?.day || days.dates?.[0];
        if (!day) return;
        leaveFootage(now());
        go(`#/viewer?day=${encodeURIComponent(day)}`);
      };
      $('#ft-delday')?.addEventListener('click', () => trashDays(f.day, false));
      $('#ft-delthru')?.addEventListener('click', () => trashDays(f.day, true));
      drawSum();
      status(`${count(total, 'track')}${f.day ? ` · ${dayName(f.day)}` : ''}`);
    }

    // ---------- a day by its hours (web/dayHours.js) ----------
    // The server filters the hours by category and protection. Search and the codec filter go by
    // recording, so with one of those the day shows its recordings.
    const perTrack = () => Boolean(f.q.trim()) || f.conv !== 'all';
    const byHour = () => Boolean(f.day) && !visit && dayView() === 'hours' && !perTrack();
    const hourQuery = () => String(new URLSearchParams({ date: f.day, ...(f.cat !== 'all' ? { category: f.cat } : {}), ...(f.prot ? { protected: f.prot } : {}) }));
    let hours = null; // { of: the question, rows, error }
    let hourSeq = 0;
    let hoursAsked = ''; // the question on its way
    /** The rows of the day and filters on the page, null until they are read. */
    const hoursHere = () => (hours && f.day && hours.of === hourQuery() ? hours.rows : null);
    async function loadHours(live = false) {
      const mine = ++hourSeq;
      if (!byHour()) { hours = null; hoursAsked = ''; return; } // (read again when they are shown next)
      const of = hourQuery();
      hoursAsked = of;
      let got;
      try {
        const a = await api(`/api/vehicles/${encodeURIComponent(v.id)}/hours?${of}`);
        got = { of, rows: a.hours || [], error: a.error || '', info: a };
      } catch (err) {
        got = { of, rows: [], error: err.message };
      }
      if (!alive || mine !== hourSeq) return;
      hours = got;
      hoursAsked = '';
      const show = () => {
        if (byHour()) drawTracks();
        const all = $('#ft-playall');
        if (all && hoursHere()?.length) all.disabled = false; // (only a drive from the night before)
      };
      if (live) liveDraw(el, show, 'hz:ft-hours'); else show();
    }
    function drawSwitch() {
      const box = $('#ft-view');
      box.hidden = !f.day;
      if (!f.day) return;
      const was = document.activeElement?.closest?.('#ft-view [data-dh-view]')?.dataset.dhView;
      const changed = paint(box, `${viewSwitchHtml(byHour() ? 'hours' : 'recordings', { button: 'btn sm' })}<p class="small faint" role="status">${byHour() && app.admin ? 'Protect, delete and details are under By recording.' : perTrack() ? 'Search and the codec filter go by recording. By hour clears them.' : ''}</p>`);
      if (changed && was) box.querySelector(`[data-dh-view="${was}"]`)?.focus({ preventScroll: true });
    }
    function drawHours() {
      const rows = hoursHere();
      const link = (hour, more = '') => `#/viewer?${new URLSearchParams({ day: f.day, hour: String(hour).padStart(2, '0') })}${more}`;
      paint($('#ft-hours'), !rows ? '<p class="blank" role="status">Reading the day\'s hours…</p>'
        : rows.length ? hoursHtml(rows, { latestFirst: true, vehicleId: v.id, h24: clockPref.h24, bytes: size, link: 'btn', play: (x) => link(x), export: (x) => link(x, '&export=1'), tag: (t) => pill(t.text, HOUR_TONE[t.kind] || '') })
          : `<p class="blank">${noneHtml(hours.info, hours.error)}</p>`);
      $('#ft-foot').textContent = rows?.length ? `${count(rows.length, 'hour')} with footage, ${hourShort(rows[0].hour, clockPref.h24)} to ${hourShort(rows[rows.length - 1].hour + 1, clockPref.h24)} · keyboard: j / k move · Enter play` : '';
      if (rows?.length) back?.show(el);
    }
    const offHours = wireHours($('#ft-hours').parentElement, {
      onView: (view) => {
        visit = false;
        dropAt();
        if (view === 'hours') {
          if (perTrack()) {
            f.q = '';
            $('#ft-q').value = '';
            f.conv = 'all';
            local.set('ft.conv', 'all');
            el.querySelectorAll('[data-segs="conv"] [data-v]').forEach((b) => { b.classList.toggle('on', b.dataset.v === 'all'); b.setAttribute('aria-checked', String(b.dataset.v === 'all')); });
          }
          loadHours();
        }
        drawTracks();
      }
    });

    // ---------- tracks ----------
    const dayWords = new Map(); // a day's name, short and long: worked out once, not per recording
    const wordsOf = (day) => {
      if (!dayWords.has(day)) dayWords.set(day, `${dayName(day)} ${dayName(day, true)}`);
      return dayWords.get(day);
    };
    function filtered() {
      const q = plain(f.q).trim();
      return recs.filter((r) => {
        if (f.conv === 'yes' && !(r.encoded?.encoded > 0)) return false;
        if (f.conv === 'no' && !hasClips(r)) return false; // (nothing to convert)
        if (f.conv === 'no' && r.encoded?.clips && r.encoded.encoded === r.encoded.clips) return false;
        if (!q) return true;
        // (the times and the day as the row shows them too, the times also without their seconds)
        const times = [r.start, r.end, r.eventAt].filter(Boolean).map((t) => `${wall(t)} ${wall(t, false)}`).join(' ');
        return plain(`${r.start} ${r.end} ${r.folder} ${r.category} ${words(r.type || '')} ${placeText(r)} ${r.eventId || ''} ${r.cameras.map((c) => CAM_NAME[c] || c).join(' ')} ${times} ${wordsOf(r.day)}`).includes(q);
      }).sort((a, b) => String(b.startKey).localeCompare(String(a.startKey)));
    }
    function codec(r) {
      const e = r.encoded || {};
      if (!e.clips) return '';
      if (!e.encoded) return pill('H.264', '');
      return pill(`${(e.codecs || []).map((c) => CODEC_NAME[c] || c).join('+') || 'converted'}${e.encoded < e.clips ? ` ${e.encoded}/${e.clips}` : ''}`, 'mag');
    }
    let listOf = ''; // the day, filters and search the list on the page is of
    let lostRow = false;
    const listKey = () => JSON.stringify([String(recQuery()), f.conv, f.q.trim()]);
    /** What the list shows now. In the same list the keys stay on the recording they were on. */
    function relist() {
      const focused = document.activeElement?.closest?.('#ft-tracks li[data-id]');
      const on = listOf === listKey() && (f.cur > 0 || focused) ? focused?.dataset?.id || shown[f.cur]?.id : null;
      shown = filtered();
      const at = on ? shown.findIndex((r) => r.id === on) : -1;
      if (on && at < 0) lostRow = true;
      f.cur = at >= 0 ? at : Math.max(0, Math.min(f.cur, shown.length - 1));
    }
    /** Draws the list with draw: the same list again keeps its first row in sight and the focus. */
    function keepRow(draw) {
      const box = $('#ft-tracks');
      const was = listOf;
      listOf = listKey();
      if (was !== listOf) { draw(); return; }
      const on = document.activeElement?.closest?.('#ft-tracks li[data-id]');
      const what = on && (document.activeElement.dataset.act ? `[data-act="${document.activeElement.dataset.act}"]` : 'input');
      const top = [...box.children].find((x) => x.getBoundingClientRect().bottom > 0);
      const at = top ? top.getBoundingClientRect().top : 0;
      draw();
      const row = (li) => [...box.children].find((x) => x.dataset.id === li.dataset.id);
      if (on && !on.isConnected) row(on)?.querySelector(what)?.focus({ preventScroll: true });
      // (rows out of sight have a guessed height, so new ones above can move the page)
      if (at < 0 && top.dataset.id && !top.isConnected) {
        const now = row(top)?.getBoundingClientRect().top;
        if (now !== undefined && now !== at) window.scrollBy({ top: now - at, behavior: 'instant' });
      }
    }
    /** Once, when it is in the list: the recording played last is the current row again, or the one
     *  with the clip asked for is (rec= names it when the Viewer had one open). The latter's id is returned: it is still to be brought in sight. */
    function marked() {
      if (!recs.length) return '';
      const id = backRow || (partial ? '' : (want && shown.find((r) => r.id === params.get('rec')) || withClip(shown, want))?.id) || '';
      const at = id ? shown.findIndex((r) => r.id === id) : -1;
      if (at >= 0) f.cur = at;
      const show = at >= 0 && want ? id : '';
      if (at >= 0 || !partial) want = backRow = '';
      return show;
    }
    function drawTracks() {
      const hourly = byHour();
      $('#ft-hours').hidden = !hourly;
      $('#ft-tracks').hidden = hourly;
      drawSwitch();
      if (hourly) {
        shown = []; // (no track is under the keys)
        if (!hoursHere() && hoursAsked !== hourQuery()) loadHours();
        drawHours();
        f.sel.clear(); // (nothing stays selected out of sight)
        f.from = null;
        drawBulk();
        return;
      }
      relist();
      const show = marked();
      const html = shown.map((r, i) => {
        const sel = f.sel.has(r.id);
        const have = new Set(r.cameras);
        const ev = r.eventAt ? ` · event ${wall(r.eventAt)}` : '';
        return `<li class="track${sel ? ' sel' : ''}${i === f.cur ? ' cur' : ''}" data-id="${h(r.id)}" data-i="${i}">
          <label class="tk-sel chk"><input type="checkbox" aria-label="Select ${h(r.start)}"${sel ? ' checked' : ''}></label>
          <span class="tk-n num" aria-hidden="true">${String(i + 1).padStart(2, '0')}</span>
          ${hasClips(r) ? `<button class="tk-play" type="button" data-act="play" aria-label="Play ${h(r.start)}">${ico('play')}</button>` : '<span class="tk-noplay" aria-hidden="true"></span>'}
          <span class="tk-art" aria-hidden="true">${r.thumbRel || r.frontRel ? `<img loading="lazy" alt="" src="${thumbUrl(v.id, r.id)}">` : ''}</span>
          <span class="tk-t"><b class="num">${h(wall(r.start))}<span class="faint"> – ${h(wall(r.end || r.start))}</span></b>
            <span class="tk-sub small">${pill(r.category, CAT_TONE[r.category] || '')}${placeText(r) ? pill(placeText(r), '') : ''}${r.can === true ? '<span class="pill can" title="CAN Bridge data for this footage (car data in the Viewer)">CAN</span>' : ''}<span class="dim">${h(f.day ? '' : `${dayName(r.day)} · `)}${h(words(r.type || ''))}${h(ev)}</span>${r.protected ? `<span class="lock" title="Protected">${ico('lock')}<span class="sr-only">Protected</span></span>` : ''}</span></span>
          <span class="tk-cams" aria-label="Cameras: ${h(r.cameras.map((c) => CAM_NAME[c] || c).join(', '))}">${CAMS.map((c) => `<i class="${have.has(c) ? 'on' : ''}">${CAM_TAG[c]}</i>`).join('')}</span>
          <span class="tk-codec">${codec(r)}</span>
          <span class="tk-dur num${hasClips(r) ? '' : ' none'}">${hasClips(r) ? dur(r.minutes) : 'No camera clips'}<span class="faint small"> · ${size(r.bytes)}</span></span>
          <span class="tk-acts">
            ${app.admin ? `<button class="btn icon ghost" type="button" data-act="protect" aria-label="${r.protected ? 'Unprotect' : 'Protect'} ${h(r.start)}">${ico(r.protected ? 'unlock' : 'lock')}</button>
            <button class="btn icon ghost" type="button" data-act="trash" aria-label="Move ${h(r.start)} to the Recycle Bin"${r.protected ? ' disabled' : ''}>${ico('bin')}</button>` : ''}
            <button class="btn icon ghost" type="button" data-act="info" aria-label="Details of ${h(r.start)}">${ico('info')}</button>
          </span></li>`;
      }).join('') || `<li class="blank">${meta.error ? h(meta.error) : partial ? 'No match so far. Loading the rest…' : recs.length && f.q.trim() ? 'No track matches the search.' : noneHtml(meta)}</li>`;
      keepRow(() => paintOn($('#ft-tracks'), html));
      // (a tick or j / k changes the row itself, so the same markup can still leave an old tick there)
      for (const li of $('#ft-tracks').children) {
        const box = li.querySelector('input[type=checkbox]');
        if (!box) continue;
        const on = f.sel.has(li.dataset.id);
        if (box.checked !== on) box.checked = on;
        li.classList.toggle('sel', on);
        li.classList.toggle('cur', Number(li.dataset.i) === f.cur);
      }
      $('#ft-foot').textContent = shown.length ? `${shown.length} of ${total} shown${partial ? ', loading the rest…' : ''} · keyboard: j / k move · Enter play · x select${app.admin ? ' · p protect · Delete to Bin' : ''}` : '';
      drawBulk();
      if (show && here()) {
        // (the same as coming back to this row: in the middle of the window, the keyboard on it)
        leaveFootage({ ...now(), row: show });
        footageBack(v.id)?.show(el);
      } else if (shown.length) back?.show(el);
    }
    function drawBulk() {
      const sel = recs.filter((r) => f.sel.has(r.id));
      $('#ft-bulk').hidden = !sel.length;
      if (!sel.length) return;
      $('#ft-bulk').innerHTML = `<b class="num">${sel.length} selected · ${size(sel.reduce((n, r) => n + r.bytes, 0))}</b>
        ${app.admin ? `<button class="btn sm" type="button" data-bulk="protect">${ico('lock')}Protect</button>
        <button class="btn sm" type="button" data-bulk="unprotect"${sel.some((r) => r.protected) ? '' : ' disabled'}>${ico('unlock')}Unprotect</button>
        <button class="btn sm danger" type="button" data-bulk="trash"${sel.some((r) => !r.protected) ? '' : ' disabled'}>${ico('bin')}Move to Bin</button>` : ''}
        <button class="btn sm" type="button" data-bulk="all"${partial ? ' disabled title="The rest of the list is still loading"' : ''}>Select all shown</button>
        <button class="btn sm ghost" type="button" data-bulk="clear">Clear</button>`;
    }
    function pointTo(id) {
      const i = shown.findIndex((r) => r.id === id);
      const r = i >= 0 && recs.find((x) => x.id === id);
      lostRow = !r;
      if (r && f.cur !== i) {
        const box = $('#ft-tracks');
        box.querySelector('li.cur')?.classList.remove('cur');
        box.querySelector(`li[data-i="${i}"]`)?.classList.add('cur');
        f.cur = i;
      }
      return r;
    }
    $('#ft-tracks').addEventListener('focusin', (e) => {
      const id = e.target.closest('li[data-id]')?.dataset.id;
      if (id) pointTo(id);
    });
    $('#ft-tracks').addEventListener('click', (e) => {
      const li = e.target.closest('li[data-id]');
      if (!li) return;
      const r = pointTo(li.dataset.id);
      if (!r) { loadRecs(); return; }
      const a = e.target.closest('[data-act]')?.dataset.act;
      if (a === 'play') return play(r);
      if (a === 'protect') return protect([r.id], !r.protected);
      if (a === 'trash') return trash([r.id]);
      if (a === 'info') return info(r);
      if (e.target.matches('input[type=checkbox]')) {
        // Shift: every track between the one ticked last and this one, in the same list
        const from = e.shiftKey && f.from?.of === listKey() ? shown.findIndex((x) => x.id === f.from.id) : -1;
        f.from = { id: r.id, of: listKey() };
        if (from >= 0) {
          for (const x of shown.slice(Math.min(from, f.cur), Math.max(from, f.cur) + 1)) f.sel.add(x.id);
          drawTracks();
          return undefined;
        }
        if (e.target.checked) f.sel.add(r.id); else f.sel.delete(r.id);
        li.classList.toggle('sel', e.target.checked);
        drawBulk();
      }
      return undefined;
    });
    // (Shift + click on a tick box is not a highlight of the page's text)
    $('#ft-tracks').addEventListener('mousedown', (e) => { if (e.shiftKey && e.target.closest('.tk-sel')) e.preventDefault(); });
    $('#ft-tracks').addEventListener('dblclick', (e) => {
      const li = e.target.closest('li[data-id]');
      if (!li || e.target.closest('button, input, label')) return;
      const r = recs.find((x) => x.id === li.dataset.id);
      if (r) play(r); else loadRecs();
    });
    $('#ft-bulk').addEventListener('click', (e) => {
      const b = e.target.closest('[data-bulk]')?.dataset.bulk;
      const ids = [...f.sel];
      if (b === 'protect') protect(ids, true);
      if (b === 'unprotect') protect(ids, false);
      if (b === 'trash') trash(ids);
      if (b === 'all') {
        relist(); // (the rest may have come while its draw waited for a highlight)
        // (on a day's list, never one that has clips of the next day too)
        const { list, left } = f.day ? ofOneDay(shown) : { list: shown, left: 0 };
        list.forEach((r) => f.sel.add(r.id));
        if (left) toast(leftText(left));
        drawTracks();
      }
      if (b === 'clear') { f.sel.clear(); f.from = null; drawTracks(); }
    });

    // ---------- actions ----------
    /** What Back from the Viewer brings back (web/footagePlace.js). */
    const now = () => ({ vehicle: v.id, day: f.day, prot: f.prot, q: f.q });
    const offLeaving = watchLeaving(el, now); // (the links of the hours)
    function play(r) {
      if (!r || !hasClips(r)) return;
      leaveFootage({ ...now(), row: r.id });
      go(`#/viewer?rec=${encodeURIComponent(r.id)}`);
    }
    async function protect(ids, on) {
      if (!app.admin || !ids.length) return;
      await act(null, async () => {
        const out = await api(`/api/vehicles/${encodeURIComponent(v.id)}/protect`, { body: { ids, protected: on } });
        const n = ids.length - (out.missing || 0);
        toast(`${on ? `Protected ${count(n, 'recording')}: policies and the Bin skip ${n === 1 ? 'it' : 'them'}.` : 'Protection removed.'}${missingText(out.missing)}`, out.missing ? 'bad' : 'ok');
      });
      await Promise.all([loadRecs(), loadHours()]);
    }
    let asking = false; // a delete question is being counted or is open: no second one
    let alive = true;
    let leaving = null; // { day, through }: the open day is on its way to the bin
    /** Undo for the message after a move, null when nothing moved. */
    const undo = (list, out) => (out.moved?.length && out.items?.length ? {
      label: 'Undo',
      run: async () => {
        const got = await undoMove(v.id, list, out.items || [], api);
        if (!got) return; // (the sign-in ended)
        toast(got.text, got.ok ? 'ok' : 'bad');
        if (alive) await Promise.all([loadRecs(), loadDays(), loadHours()]);
      }
    } : null);
    async function trash(ids) {
      const target = moveTarget(v, () => alive && here() && app.admin, () => [f.day, f.cat, f.prot, f.conv, f.q, byHour(), ...f.sel]);
      if (asking || !target.active()) return;
      const wanted = new Set(ids);
      const list = recs.filter((r) => wanted.has(r.id));
      if (list.length !== wanted.size) { toast(changedList, 'bad'); return; }
      const movable = list.filter((r) => !r.protected);
      if (!movable.length) { toast('Protected recordings stay where they are.', 'bad'); return; }
      const targetIds = movable.map((r) => r.id);
      const b = movable.reduce((n, r) => n + r.bytes, 0);
      const label = h(target.name) + (movable.length === 1 ? ' · ' + h(wallDay(movable[0].start) || movable[0].day) : '');
      let withCan;
      asking = true;
      try {
        const preview = await previewMove(target, targetIds);
        if (!preview || !target.active()) return;
        const can = preview.can;
        if (!(await ask({ title: `Move ${count(movable.length, 'recording')} to the Recycle Bin?`, active: target.active, body: `<p>${label}</p><p><b>${size(b)}</b> moves to the Recycle Bin on the same share. It stays there until you empty it, or until your cleanup policy does if it is set to. You can restore it until then. ${SPACE_LATER}</p>${list.length > movable.length ? `<p class="dim">${list.length - movable.length} protected recording(s) stay.</p>` : ''}${canWithHtml(can, false)}`, yes: 'Move to Bin', danger: true }))) return;
        withCan = can && !can.skip && withCanChecked();
      } catch (err) { toast(err.message, 'bad'); return; } finally { asking = false; }
      if (!target.active()) return;
      await act(null, async () => {
        const out = await api(target.base + '/trash', { body: { ids: targetIds, ...(withCan ? { withCan: true } : {}) } });
        out.items ??= out.itemIds; // The two server versions name the resulting bin IDs differently.
        const message = showMove(out) + canToast(out.can);
        const action = undo(movable, out);
        toast(message + (out.moved?.length ? ` (${size(out.bytes)}) ${SPACE_LATER}` : '') + (action && out.can?.removed ? ' Undo brings back only the footage.' : ''),
          out.stopped || out.partial?.length || !out.moved?.length ? 'bad' : 'ok', action);
        movable.forEach((r) => f.sel.delete(r.id));
      });
      await Promise.all([loadRecs(), loadDays(), loadHours()]);
    }
    async function trashDays(day, through) {
      const target = moveTarget(v, () => alive && here() && app.admin, () => [f.day, f.cat, f.prot, f.conv, f.q, byHour()]);
      if (asking || !target.active()) return;
      const category = f.cat;
      const req = { day, through, category };
      const hidden = f.q || f.prot || f.conv !== 'all';
      let pv;
      let withCan;
      let crossing;
      asking = true;
      try {
        pv = await previewDay(target, req);
        if (!pv || !target.active()) return;
        if (!pv.recordings && !pv.crossing) { toast(pv.continuing ? 'It runs on past midnight into the next day, so it stays. Select the recording itself to move it.' : pv.arrivedLater ? CAME_LATER : pv.protected ? 'Everything there is protected: nothing to move.' : 'Nothing to move.'); return; }
        if (!(await ask({
          title: through ? 'Move this day and every older day to the Bin?' : 'Move this day to the Recycle Bin?',
          active: target.active,
          body: `<p>${h(target.name)}</p>${hidden ? '<p>This moves all eligible recordings for the chosen dates and category, including recordings hidden by your other filters.</p>' : ''}${pv.recordings ? `<p><b>${count(pv.recordings, 'recording')}</b> · <b>${size(pv.bytes)}</b> from ${h(dayName(day, true))}${through ? ` and older${pv.days > 1 ? ` (${pv.days} days, the oldest ${h(pv.oldest)})` : ''}` : ''}${category === 'all' ? '' : ` (${h(category)} only, as filtered)`}.</p>` : `<p>${h(dayName(day, true))}${through ? ' and older' : ''}${category === 'all' ? '' : ` (${h(category)} only)`}.</p>`}${crossingHtml(pv, through, size, { box: 'chk', note: 'dim' })}<p class="dim">They stay in the Bin until you empty it, or until your cleanup policy does if it is set to. ${SPACE_LATER}${pv.protected ? ` ${count(pv.protected, 'protected recording')} stay.` : ''}${runsOnText(pv)}${laterText(pv.arrivedLater)}</p>${canWithHtml(pv.can, true)}`,
          yes: through ? 'Move day and older' : 'Move day', danger: true
        }))) return;
        withCan = pv.can && !pv.can.skip && withCanChecked();
        crossing = pv.crossing && crossingChecked();
      } catch (err) { toast(err.message, 'bad'); return; } finally { asking = false; }
      if (!target.active()) return;
      if (!pv.recordings && !crossing) { toast('Nothing was moved.'); return; }
      await act(null, async () => {
        const { message, moved, failed } = await moveDay(target, req, pv, withCan, crossing);
        toast(message + (moved ? ` ${SPACE_LATER}` : ''), failed ? 'bad' : 'ok', { label: 'Open Recycle Bin', run: () => go('#/bin') });
        // (the next day opens once this one has left the list, which may be already)
        if (alive && f.day === day && f.cat === category && moved) { leaving = { day, through }; loadDays(true); }
      });
    }
    async function info(r) {
      let d;
      try { d = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings/${encodeURIComponent(r.id)}`); } catch (err) { toast(err.message, 'bad'); return; }
      const ev = d.event;
      await sheet(`Track ${wallDay(d.start)}`, `
        <div class="info-top">${r.thumbRel || r.frontRel ? `<img class="info-art" alt="Thumbnail of ${h(wallDay(d.start))}" src="${thumbUrl(v.id, r.id)}">` : ''}
          <dl class="kv"><dt>Type</dt><dd>${h(words(d.type))} · ${h(d.category)}</dd><dt>Start → end</dt><dd class="num">${h(wallDay(d.start))} → ${h(wallDay(d.end))}</dd>
            ${d.eventAt ? `<dt>Event at</dt><dd class="num">${h(wallDay(d.eventAt))}</dd>` : ''}
            ${ev ? `<dt>Event</dt><dd>${h([reasonText(ev.reason), ev.city, ev.street].filter(Boolean).join(' · '))}${ev.est_lat ? `<br><span class="mono small">${h(ev.est_lat)}, ${h(ev.est_lon)}</span>` : ''}</dd>` : ''}
            <dt>Cameras</dt><dd>${h(d.cameras.map((c) => CAM_NAME[c] || c).join(', '))}</dd>
            <dt>Size</dt><dd class="num">${size(d.bytes)} · ${count(d.fileCount, 'file')} · ${count(d.clipCount, 'clip')}</dd>
            <dt>Converted</dt><dd class="num">${d.encoded?.encoded ?? 0} of ${d.encoded?.clips ?? 0} clips ${h((d.encoded?.codecs || []).map((c) => CODEC_NAME[c] || c).join(', '))}</dd>
            <dt>Protected</dt><dd>${d.protected ? 'yes' : 'no'}</dd><dt>Folder</dt><dd class="mono small">${h(d.folderPath)}</dd></dl></div>
        <div class="row">${hasClips(d) ? `<button class="btn go" type="button" value="play" data-i="play">${ico('play')}Play</button>` : ''}
          ${app.admin ? `<button class="btn" type="button" data-i="protect">${ico(d.protected ? 'unlock' : 'lock')}${d.protected ? 'Unprotect' : 'Protect'}</button>
          <button class="btn danger" type="button" data-i="trash"${d.protected ? ' disabled' : ''}>${ico('bin')}Move to Bin</button>` : ''}</div>
        <h3 class="sub-h">Files</h3>
        <div class="tblwrap"><table class="tbl stack"><thead><tr><th>File</th><th>Codec</th><th class="r">Size</th><th class="r">Download</th></tr></thead><tbody>
          ${d.files.map((x) => `<tr><td data-label="File" class="mono small wrap-any">${h(x.rel.split('/').pop())}</td><td data-label="Codec">${'codec' in x ? (x.codec ? pill(CODEC_NAME[x.codec] || x.codec, x.codec === 'h264' ? '' : 'mag') : '<span class="faint">checking</span>') : '<span class="faint">asset</span>'}</td><td data-label="Size" class="r num">${size(x.size)}</td><td class="r"><a class="btn icon ghost" href="/api/media?path=${encodeURIComponent(x.path)}" download aria-label="Download ${h(x.rel.split('/').pop())}">${ico('download')}</a></td></tr>`).join('')}
        </tbody></table></div>`, {
        onOpen(form, dlg) {
          form.querySelector('[data-i="play"]')?.addEventListener('click', () => { dlg.close(); play(r); });
          if (!app.admin) return;
          form.querySelector('[data-i="protect"]').onclick = () => { dlg.close(); protect([r.id], !d.protected); };
          form.querySelector('[data-i="trash"]').onclick = () => { dlg.close(); trash([r.id]); };
        }
      });
    }

    // ---------- filters ----------
    // (another filter shows other days: an open day that is not among them was not deleted)
    onSegs(el, 'cat', (c) => { f.cat = c; local.set('ft.cat', c); leaving = null; dropAt(); loadDays(); loadRecs(); loadHours(); });
    onSegs(el, 'conv', (c) => { f.conv = c; local.set('ft.conv', c); dropAt(); drawTracks(); });
    $('#ft-prot').onchange = (e) => { f.prot = e.target.value; leaving = null; dropAt(); loadDays(); loadRecs(); loadHours(); };
    $('#ft-q').addEventListener('input', debounce((e) => { f.q = e.target.value; f.cur = 0; dropAt(); drawTracks(); }, 120));
    $('#ft-scan').onclick = (e) => act(e.currentTarget, async () => { await api(`/api/vehicles/${encodeURIComponent(v.id)}/scan`, { body: {} }); toast('Refreshing the inventory. Jobs shows the progress.'); });
    $('#ft-index').onclick = (e) => followIndex(e.currentTarget, true);
    followIndex($('#ft-index'), false);

    await Promise.all([loadDays(), loadRecs(), loadHours()]);

    const row = (i) => $(`#ft-tracks li[data-i="${i}"]`);
    function move(i) {
      if (!shown.length) return;
      lostRow = false;
      row(f.cur)?.classList.remove('cur');
      f.cur = Math.max(0, Math.min(shown.length - 1, i));
      const r = row(f.cur);
      r?.classList.add('cur');
      r?.scrollIntoView({ block: 'nearest' });
      // (a row without Play takes the focus on its Details)
      (r?.querySelector('.tk-play') || r?.querySelector('[data-act="info"]'))?.focus({ preventScroll: true });
    }
    return {
      unmount() { alive = false; offHours(); offLeaving(); usb.destroy(); },
      onTopics(t) {
        if (t.includes('inventory')) usb.refresh();
        if (t.includes('inventory') || t.includes('bin')) { loadDays(true); loadRecs(true); loadHours(true); }
      },
      keys: [['j / k', 'Next / previous track or hour'], ['Enter', 'Play it'], ['x', 'Select the track'], ['Shift + click', 'On a tick box: every track in between'], ...(app.admin ? [['p', 'Protect / unprotect'], ['Delete', 'Move to the Recycle Bin']] : []), ['i', 'Track details'], ['/', 'Search']],
      onKey(e) {
        if (byHour()) {
          const step = { j: 1, ArrowDown: 1, k: -1, ArrowUp: -1 }[e.key];
          if (step) {
            const all = [...el.querySelectorAll('#ft-hours .dh-row')];
            const at = all.findIndex((x) => x.contains(document.activeElement));
            all[at < 0 ? 0 : Math.max(0, Math.min(all.length - 1, at + step))]?.querySelector('[data-dh-play]')?.focus();
            return all.length > 0;
          }
          if (e.key !== '/') return false; // (the other keys act on a track)
        }
        const focus = (document.activeElement || e.target).closest?.('#ft-tracks li[data-id]')?.dataset.id;
        if (focus && !pointTo(focus)) { loadRecs(); return false; }
        const r = shown[f.cur];
        switch (e.key) {
          case 'j': case 'ArrowDown': move(f.cur + 1); return true;
          case 'k': case 'ArrowUp': move(f.cur - 1); return true;
          case 'Enter': if (r && !e.target.closest?.('button, a')) { play(r); return true; } return false;
          case 'x': if (r) { if (f.sel.has(r.id)) f.sel.delete(r.id); else f.sel.add(r.id); f.from = { id: r.id, of: listKey() }; drawTracks(); } return true;
          case 'p': if (!app.admin || lostRow) return false; if (r) protect(f.sel.size ? [...f.sel] : [r.id], f.sel.size ? true : !r.protected); return true;
          case 'Delete': case 'Backspace':
            if (!app.admin || lostRow) return false;
            if (f.sel.size && (!focus || f.sel.has(focus))) trash([...f.sel]);
            else if (r) trash([r.id]);
            return true;
          case 'i': if (r) info(r); return true;
          case '/': $('#ft-q').focus(); return true;
          case 'Escape': if (f.sel.size) { f.sel.clear(); f.from = null; drawTracks(); return true; } return false;
          default: return false;
        }
      }
    };
  }
};
