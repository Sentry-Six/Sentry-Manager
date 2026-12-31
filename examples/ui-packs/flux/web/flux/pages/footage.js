import { showMove } from '/web/binResults.js';
// Footage: days on the left, a dense sortable/filterable recordings table on the right,
// keyboard bulk selection and a raw-JSON inspector drawer.
// Footage: days on the left; on the right the chosen day by the hour (web/dayHours.js), or a
// dense sortable/filterable recordings table with keyboard bulk selection and a raw-JSON inspector drawer.
import { esc, api, state, current, bytes, plural, dayTitle, ago, icon, toast, confirmDialog, busy, jsonHtml, debounce, store, CAMERAS, CAMERA_LABEL, CAMERA_SHORT, liveDraw, wall, wallDay, footMinutes, trackLength, hourOpts } from '../core.js';
import { split, seg, wireSeg, drawer, empty, chip } from '../ui.js';
import { mountSentryUsb } from '/web/sentryUsb.js';
import { missingText, CAME_LATER, laterText, SPACE_LATER } from '/web/cleanupNotes.js';
import { addHoursCss, dayView, viewSwitchHtml, hoursHtml, wireHours } from '/web/dayHours.js';
import { lastDay, ofOneDay, leftText, crossingHtml, crossingChecked, runsOnText, movingText, driveGone, DRIVE_GONE, sayDriveGone, protectedOptions, PROTECTED_HELP, keepPlace, toDayStart, undoMove } from '/web/footageDays.js';
import { footageBack, leaveFootage, watchLeaving } from '/web/footagePlace.js';
import { reasonText } from '/web/eventWords.js';

/** A recording's place tag: at the saved place it started and ended at, else from one and/or to one. */
const placeText = (r) => (r.place ? `at ${r.place}` : r.from && r.to ? `${r.from} → ${r.to}` : r.from ? `from ${r.from}` : r.to ? `to ${r.to}` : '');

// the Sentry USB line's tag, in this pack's chips (web/sentryUsb.js)
const USB_TAG = { ok: 'chip green', busy: 'chip cyan', wait: 'chip slate', bad: 'chip amber', stale: 'chip' };
// the day's archive tag: partly archived (amber), waiting for Sentry USB (the car left mid-transfer; neutral) or still arriving
// or "Car didn't record" (neutral): hours in Sentry Mode with no footage from a car that usually
// records then; nothing is missing from the share, the car is what to check
const GAP_TONE = { partial: ' amber', waiting: ' slate', car: ' slate' };
const CAR_LABEL = 'Car didn\'t record';
// the car note next to another tag
// (with Sentry USB's list of what the car wrote: "Car didn't record ~N min" while driving)
const carMin = (a) => (a.carFiles?.carMissed ? ` ~${a.carFiles.carMissed} min` : '');
const carChip = (a) => (a.state !== 'car' && (a.sentryQuiet || a.carFiles?.carMissed) ? ` <span class="chip gap slate" title="${esc(a.sentryQuiet?.note || '')}">${CAR_LABEL}${carMin(a)}</span>` : '');
// ("Pi missed snapshots": the missing minutes are where the Pi took no snapshot in time;
// "Pi missed ~N min": Sentry USB's list shows the car wrote them and the Pi didn't keep or upload them)
const gapLabel = (a) => (a.state === 'car' ? `${CAR_LABEL}${carMin(a)}` : a.state === 'partial' ? (a.carFiles?.piMissed ? `Pi missed ~${a.carFiles.piMissed} min` : `${a.missedSnapshots?.length ? 'Pi missed snapshots' : 'Partly archived?'}${a.missingMinutes ? ` ~${a.missingMinutes} min missing` : ''}`) : a.state === 'waiting' ? 'Waiting for Sentry USB' : 'Still arriving');
// what Sentry USB's list says the car wrote that day (the selected day): the car's counts beside
// the share's, and the minutes it marks in words; unknown minutes only counted, never a warning
const CF_KIND = { pi: ['Pi missed', 'amber'], car: [CAR_LABEL, 'slate'], unknown: ['Unknown', ''], waiting: ['On its way', 'cyan'] };
const carFilesNote = (c) => {
  if (!c) return '';
  const counts = [c.piMissed ? `Pi missed ${c.piMissed} min` : '', c.carMissed ? `${CAR_LABEL} ${c.carMissed} min` : '', c.unknown ? `Unknown ${c.unknown} min` : '', c.waiting ? `On its way ${c.waiting} min` : '', c.deleted ? `Deleted in Manager ${c.deleted} min` : ''].filter(Boolean);
  const cover = c.coverage === 'none' ? ' Sentry USB\'s list doesn\'t cover this day, so it can\'t tell what the car wrote.' : c.coverage === 'partial' ? ' The list covers only part of this day.' : '';
  const kept = c.notArchived ? ` ${c.notArchived.toLocaleString()} file${c.notArchived === 1 ? '' : 's'} the car wrote ${c.notArchived === 1 ? 'is' : 'are'} of a kind this share doesn't get.` : '';
  // (all here is said only of a day the list covers whole)
  const sum = counts.length ? `${counts.join(' · ')}.` : c.coverage === 'full' && !c.notArchived ? 'Every clip the car wrote is here.' : '';
  return `<div class="note small cf-note"><div><span class="faint">Car wrote</span> ${esc(c.carText)}</div><div><span class="faint">On the share</span> ${esc(c.shareText)}</div>
    <div class="cf-sum">${esc(`${sum}${kept}${cover}`.trim())}</div>
    ${(c.runs || []).map((r) => `<div class="cf-run"><span class="chip ${CF_KIND[r.kind]?.[1] || ''}">${esc(CF_KIND[r.kind]?.[0] || r.kind)}</span> <b class="num">${esc(r.when)}</b> ${esc(r.why)}</div>`).join('')}</div>`;
};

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

// an hour's tags in this pack's own (web/dayHours.js says which)
const HOUR_TAG = { sentry: 'cat Sentry', saved: 'cat Saved', can: 'cat can', encoded: 'tag enc', protected: 'prot small' };
const hourTag = (t) => `<span class="${HOUR_TAG[t.kind] || 'cat'}">${t.kind === 'protected' ? `${icon('lock', 'ico xs')} ` : ''}${esc(t.text)}</span>`;

const CODEC = { h264: 'H.264', h265: 'H.265', av1: 'AV1', hevc: 'H.265' };
const COLS = [
  ['start', 'Start'], ['category', 'Type'], ['minutes', 'Dur'], ['cameras', 'Cams'], ['fileCount', 'Files'], ['bytes', 'Size'], ['enc', 'Codec'], ['protected', '']
];

// what to check when a day looks only partly archived (the server sends its own words too)
const ARCHIVE_ADVICE = 'Check the Sentry USB: its Logs page, its archive settings and its Wi-Fi to the NAS. Clips it recycles before copying them are lost.';

const noClips = (r) => r.clipCount === 0; // an event with only its event files: nothing to play or convert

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
  return list.filter((r) => !noClips(r) && at(r.start) <= key && key <= at(r.end || r.start)).sort((a, b) => at(b.start).localeCompare(at(a.start)))[0];
}
/** Text to search in or for: some browsers put a narrow space before AM and PM. */
const plain = (s) => String(s).replace(/[\u202f\u00a0]/g, ' ').toLowerCase();

let last = null; // the car and the address Footage was last open with

export default {
  async mount(el, { params, go, seq: here }) {
    const v = current();
    if (!v) {
      el.innerHTML = `<div class="phead"><div><h1>Footage</h1></div></div>${empty('No vehicles yet. Add one in Settings to see its footage.', '<a class="btn primary" href="#/settings/vehicles?add=1">Add a vehicle</a>')}`;
      return {};
    }
    // back from the Viewer: the same Protected filter, search and place (web/footagePlace.js)
    const back = footageBack(v.id);
    // another car was picked with a day open: it may not have that day
    let switched = Boolean(last && last.car !== v.id && last.hash === location.hash);
    last = { car: v.id, hash: location.hash };
    // "Show in Footage" in the Viewer (at=<clip>): this visit shows the day by recording with no
    // filter on, so its recording is there. The remembered view and filters stay as they are.
    const visit = Boolean(params.get('at') && params.get('day'));
    let want = visit && !back && !switched ? params.get('at') : ''; // the clip to bring in sight, once (it means nothing for another car)
    let backRow = back?.row || ''; // the recording played last, current again once it is there
    const f = {
      category: visit ? 'all' : store.get('fo:cat', 'all'),
      date: params.get('day') || '',
      prot: back?.prot || '',
      conv: visit ? 'all' : store.get('fo:conv', 'all'),
      text: back?.q || '',
      sort: store.get('fo:sort', { key: 'start', dir: -1 }),
      selected: new Set(),
      cursor: 0,
      anchor: null
    };
    let days = null;
    let recs = [];
    let total = 0;
    let meta = {}; // the server's answer the table is of
    let shown = [];
    // One day: by the hour at first, or by recording (remembered in this browser). The search and the
    // codec filter are about recordings, so with one of them set the day is shown by recording.
    let view = visit ? 'recordings' : dayView();
    const hourly = () => Boolean(f.date) && view === 'hours' && f.conv === 'all' && !f.text.trim();
    addHoursCss();

    el.innerHTML = `
      <div class="phead">
        <div><h1>Footage <span class="muted h-sub">${esc(v.name)}</span></h1><p class="muted small" id="fo-sum">Loading…</p></div>
        <div class="phead-actions">
          <button class="btn" type="button" id="fo-scan">${icon('refresh')}Refresh inventory</button>
          <button class="btn" type="button" id="fo-index" title="Read every clip's speed now, for the Viewer's speed graph">${icon('refresh')}Index speeds</button>
          <a class="btn cyan" href="#/encoder?new=1">${icon('encoder')}Review conversion</a>
        </div>
      </div>
      <div id="fo-usb" hidden></div>
      <div class="toolbar wrap" role="search">
        ${seg('cat', [['all', 'All'], ['Recent', 'Recent'], ['Sentry', 'Sentry'], ['Saved', 'Saved'], ['Other', 'Other']], f.category, 'Category')}
        ${seg('conv', [['all', 'Any codec'], ['no', 'Not converted'], ['yes', 'Converted']], f.conv, 'Converted')}
        <select class="input" id="fo-prot" aria-label="Protected" title="${esc(PROTECTED_HELP)}">${protectedOptions(f.prot)}</select>
        <input class="input grow" type="search" id="fo-text" data-filter placeholder="Filter: time, folder, event, camera  ( / )" aria-label="Filter recordings" value="${esc(f.text)}">
      </div>
      <div id="fo-split">
        <section class="days-pane" aria-label="Days"><div class="pane-title"><span>Days</span><input class="input day-date" type="date" id="fo-date" aria-label="Go to a date" title="Go to a date" hidden><span class="faint small" id="fo-days-n"></span></div><div class="days" id="fo-days"></div></section>
        <section class="recs-pane" aria-label="Recordings" id="fo-pane">
          <div id="fo-note"></div>
          <div class="day-view" id="fo-view" hidden></div>
          <div id="fo-hours" hidden></div>
          <div id="fo-recs">
            <div class="bulk" id="fo-bulk"></div>
            <div class="tscroll" id="fo-tbox"><table class="dtable recs" id="fo-table" aria-label="Recordings" aria-multiselectable="true"></table></div>
            <div class="table-foot" id="fo-foot"></div>
          </div>
        </section>
      </div>`;
    split(el.querySelector('#fo-split'), { id: 'footage', initial: 260, min: 230, max: 520 });
    const $ = (s) => el.querySelector(s);
    const usb = mountSentryUsb($('#fo-usb'), v, { tagClass: (tone) => USB_TAG[tone], h24: () => hourOpts().hour12 === false });

    // ---------- loading ----------
    // (a late answer is dropped: the page shows another category by then)
    // The server gives at most 100 days at a time; Older days asks for 100 more.
    let dayWant = 100;
    let dayFilters = {};
    let daySeq = 0;
    async function loadDays(live = false) {
      const { category, prot } = f;
      if (category !== dayFilters.category || prot !== dayFilters.prot) dayWant = 100;
      const mine = ++daySeq;
      const late = () => !alive || category !== f.category || prot !== f.prot || mine !== daySeq;
      const have = new Set();
      let out = { days: [], total: 0, recordings: 0 };
      try {
        for (;;) {
          const got = await api(`/api/vehicles/${encodeURIComponent(v.id)}/days?${new URLSearchParams({ category, offset: String(out.days.length), limit: '100', sum: '1', ...(prot ? { protected: prot } : {}) })}`);
          if (late()) return;
          const more = got.days.filter((d) => !have.has(d.day));
          for (const d of more) have.add(d.day);
          out = { ...got, days: out.days.concat(more) };
          if (!more.length || out.days.length >= got.total) break;
          if (out.days.length < dayWant) continue;
          // The dates cover the whole vehicle. Look for the open day only until the filtered rows pass it.
          const chosen = f.date;
          const oldest = more[more.length - 1].day;
          if (!chosen || have.has(chosen) || oldest <= chosen || !(got.dates || []).includes(chosen)) break;
        }
      } catch (err) {
        out = { ...out, error: err.message }; // (the days read so far stay)
      }
      if (late()) return;
      dayFilters = { category, prot };
      days = out;
      if (live) liveDraw($('#fo-days'), drawDays); else drawDays();
    }
    function recQuery() {
      const q = new URLSearchParams({ category: f.category, limit: '500' });
      if (f.date) q.set('date', f.date);
      if (f.prot) q.set('protected', f.prot);
      return q;
    }
    let recSeq = 0;
    let recDrawn = 0;
    let recsOf = ''; // the question recs answer
    let partial = false; // the first page of a long list is shown, the rest is on its way
    let tableNow = ''; // what the table shows: a live update that changes nothing leaves it (and the focus) alone
    async function loadRecs(live = false) {
      const q = recQuery();
      const question = String(q);
      const mine = ++recSeq;
      // a late answer is dropped whole, never mixed in: another day or filter
      // was picked since, or a newer answer is already there
      const late = () => !alive || question !== String(recQuery()) || mine < recDrawn;
      let out;
      let early = false;
      const show = () => {
        if (late()) return; // (held back while text was highlighted)
        $('#fo-sum').textContent = `${plural(out.total, 'recording')}${f.date ? ` on ${dayTitle(f.date)}` : ''} · ${out.scanning && !out.scannedAt && !out.error ? 'looking through the footage for the first time…' : `inventory ${ago(out.scannedAt)}${out.scanning ? ' · scanning…' : ''}`} · times are the vehicle's (${v.timezone || 'local'})`;
        if (live || early) keepRow(() => drawTable(true)); else drawTable();
      };
      try {
        out = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings?${q}`);
        let list = out.recordings;
        // The newest come first, so the first page is the top of the list: it is shown at once and
        // the rest follows. Not when this list is on the page already (it would shrink), nor with a
        // selection, a search, the codec filter or another order: those need every recording.
        const there = recs.length && recsOf === question;
        if (!live && !there && list.length && list.length < out.total && !late() && f.conv === 'all' && !f.text.trim() && !f.selected.size
          && f.sort.key === 'start' && f.sort.dir < 0) {
          recDrawn = mine;
          recs = list;
          recsOf = question;
          total = out.total;
          meta = out;
          partial = true;
          show();
          early = true;
        }
        // more than one page: fetch the rest
        while (list.length < out.total && list.length < 5000 && !late()) {
          q.set('offset', String(list.length));
          const more = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings?${q}`);
          if (!more.recordings.length) break;
          list = list.concat(more.recordings);
        }
        if (late()) return;
        recDrawn = mine;
        recs = list;
        recsOf = question;
        total = out.total;
        meta = out;
        partial = false;
      } catch (err) {
        if (late()) return;
        partial = false;
        recDrawn = mine;
        recs = [];
        total = 0;
        meta = { error: err.message }; // (drawn again by a filter, it still says why)
        const fail = () => {
          if (late()) return; // (held back while text was highlighted)
          shown = [];
          tableNow = '';
          $('#fo-table').innerHTML = `<tbody><tr><td>${esc(err.message)}</td></tr></tbody>`;
          $('#fo-foot').textContent = '';
          drawBulk();
        };
        if (live) liveDraw([$('#fo-sum'), $('#fo-table')], fail, 'flux:fo-recs'); else fail();
        return;
      }
      for (const id of [...f.selected]) if (!recs.some((r) => r.id === id)) f.selected.delete(id);
      // (an inventory update, or the rest of the list, waits while text in the list is highlighted)
      if (live || early) liveDraw([$('#fo-sum'), $('#fo-table')], show, 'flux:fo-recs'); else show();
    }

    // ---------- days by the hour ----------
    let hourSeq = 0;
    let hourDrawn = 0;
    let hoursNow = ''; // what the rows show: a live update that changes nothing leaves them (and the focus) alone
    const hourQuery = () => String(new URLSearchParams({ date: f.date, ...(f.category === 'all' ? {} : { category: f.category }), ...(f.prot ? { protected: f.prot } : {}) }));
    async function loadHours(live = false) {
      const question = hourQuery();
      const mine = ++hourSeq;
      recDrawn = ++recSeq; // (a list of recordings still on its way is not drawn over the hours)
      const late = () => !alive || !hourly() || question !== hourQuery() || mine < hourDrawn;
      let out;
      try {
        out = await api(`/api/vehicles/${encodeURIComponent(v.id)}/hours?${question}`);
      } catch (err) { out = { failed: err.message }; }
      if (late()) return;
      hourDrawn = mine;
      const show = () => {
        if (late()) return; // (held back while text was highlighted)
        const rows = out.hours || [];
        const day = f.date;
        $('#fo-sum').textContent = out.failed ? dayTitle(day)
          : `${plural(rows.length, 'hour')} with footage on ${dayTitle(day)} · ${plural(out.minutes, 'minute')} · ${bytes(out.bytes)} · inventory ${ago(out.scannedAt)}${out.scanning ? ' · scanning…' : ''} · times are the vehicle's (${v.timezone || 'local'})`;
        const link = (hour) => `#/viewer?day=${encodeURIComponent(day)}&hour=${String(hour).padStart(2, '0')}`;
        const html = out.failed ? `<p class="bad-text">${esc(out.failed)}</p>`
          : !rows.length ? `<p class="muted">${noneHtml(out)}</p>`
            : `${hoursHtml(rows, {
              // (as the table orders them, where that is by time)
              latestFirst: f.sort.key !== 'start' || f.sort.dir < 0, vehicleId: v.id, h24: hourOpts().hour12 === false, bytes,
              play: link, export: (hour) => `${link(hour)}&export=1`, link: 'btn', tag: hourTag
            })}<p class="table-foot hour-key"><span><i class="k-have"></i>footage</span><span><i class="k-sentry"></i>Sentry event</span><span><i class="k-saved"></i>Saved event</span>${state.admin ? '<span>Protect, delete and details are under By recording.</span>' : ''}</p>`;
        if (html === hoursNow) { if (rows.length) back?.show(el); return; }
        hoursNow = html;
        // (drawn anew: the focus stays on the same hour's button)
        const at = document.activeElement?.closest?.('#fo-hours .dh-row');
        const what = at && (document.activeElement.matches('[data-dh-export]') ? '[data-dh-export]' : '[data-dh-play]');
        $('#fo-hours').innerHTML = html;
        if (at) $(`#fo-hours .dh-row[data-hour="${at.dataset.hour}"] ${what}`)?.focus({ preventScroll: true });
        if (rows.length) back?.show(el);
      };
      if (live) liveDraw([$('#fo-sum'), $('#fo-hours')], show, 'flux:fo-hours'); else show();
    }
    /** The switch above a day, and which of the two is shown under it. */
    let barNow = null;
    let pane = null; // the day shown by the hour, '' for the table
    function arrange() {
      const on = hourly();
      const bar = $('#fo-view');
      const forced = !on && view === 'hours';
      bar.hidden = !f.date;
      const html = f.date ? `${viewSwitchHtml(on ? 'hours' : 'recordings')}${forced ? `<span class="small muted" role="status">${f.text.trim() ? 'A search' : 'The codec filter'} works by recording. By hour clears it.</span>` : ''}` : '';
      if (html !== barNow) {
        const focused = bar.contains(document.activeElement);
        barNow = html;
        bar.innerHTML = html;
        if (focused) bar.querySelector('[aria-pressed="true"]')?.focus({ preventScroll: true });
      }
      $('#fo-hours').hidden = !on;
      $('#fo-recs').hidden = on;
      const now = on ? f.date : '';
      if (now === pane) return;
      pane = now;
      if (on) {
        // (nothing stays selected in a table that is out of sight)
        f.selected.clear();
        recs = [];
        shown = [];
        hoursNow = '';
        $('#fo-hours').innerHTML = '<p class="muted">Loading…</p>';
      } else {
        tableNow = '';
        $('#fo-table').innerHTML = '<tbody><tr><td class="muted" style="padding:18px">Loading…</td></tr></tbody>';
        $('#fo-foot').textContent = '';
        drawBulk();
      }
    }
    let listing = null; // the table's answer on its way
    /** What the right side shows now, read again. */
    async function load(live = false) {
      arrange();
      if (hourly()) { await loadHours(live); return; }
      const mine = loadRecs(live);
      listing = mine;
      await mine;
      if (listing === mine) listing = null;
    }
    /** A filter of the page itself changed: the table is drawn again, or the other view comes in. */
    function refilter(was) {
      if (hourly() !== was) { load(); return; }
      arrange();
      if (!hourly() && !(listing && !recs.length)) drawTable();
    }
    const stopHours = wireHours($('#fo-pane'), {
      onView(to) {
        view = to;
        dropAt();
        if (to === 'hours') {
          // (what only the table can filter goes, or the hours could not be shown)
          f.text = '';
          $('#fo-text').value = '';
          if (f.conv !== 'all') { el.querySelector('[data-seg="conv"] button[data-v="all"]').click(); return; }
        }
        load();
      }
    });

    // ---------- what hides footage ----------
    const EVERYTHING = '<button class="btn sm" type="button" data-everything>Show everything</button>';
    /** The filters that are set, in words ('' for none). */
    const hiding = () => [f.category === 'all' ? '' : f.category, f.prot === 'nostar' ? 'protected without a star' : f.prot ? 'protected' : '', f.conv === 'no' ? 'not converted' : f.conv === 'yes' ? 'converted' : ''].filter(Boolean).join(', ');
    /** An empty list, as HTML: why. info: the server's answer. */
    function noneHtml(info) {
      if (info?.error) return esc(info.error);
      if (firstScan(info)) return FIRST_SCAN;
      if (hiding()) return `Nothing matches: only ${esc(hiding())} footage is shown. ${EVERYTHING}`;
      return f.date ? 'No footage on this day.' : 'No recordings here yet.';
    }
    const allOf = (name) => el.querySelector(`[data-seg="${name}"] button[data-v="all"]`);
    $('#fo-split').addEventListener('click', (e) => {
      if (!e.target.closest('[data-everything]')) return;
      f.prot = '';
      $('#fo-prot').value = '';
      if (f.conv !== 'all') allOf('conv').click();
      allOf('cat').click(); // (reads everything again)
      allOf('cat').focus({ preventScroll: true });
    });
    /** The clip "Show in Footage" asked for is let go: something else was picked. */
    function dropAt() {
      want = '';
      if (!here() || !params.has('at')) return;
      params.delete('at');
      history.replaceState(null, '', f.date ? `#/footage?day=${f.date}` : '#/footage');
      last.hash = location.hash;
    }

    // ---------- the day list ----------
    let seek = ''; // a day picked by its date, to bring in sight in the list
    function drawDays() {
      // (it opens another day, and draws; never once another page is open: it writes the address)
      if (here() && (dayMissing() || dayGone())) return;
      const list = days.days || [];
      drawDate();
      $('#fo-days-n').textContent = `${days.total ?? 0} days`;
      // (the server's sum of every day, also those not loaded)
      const exact = typeof days.bytes === 'number';
      const allBytes = exact ? days.bytes : list.reduce((n, d) => n + d.bytes, 0);
      const maxB = Math.max(1, ...list.map((d) => d.bytes));
      keepPlace($('#fo-days'), f.date, () => { $('#fo-days').innerHTML = `<button type="button" class="day${f.date ? '' : ' on'}" data-day=""><div class="day-top"><b>All days</b><span class="num small">${!exact && list.length < days.total ? 'over ' : ''}${bytes(allBytes)}</span></div><div class="small muted">${plural(days.recordings || 0, 'recording')}</div></button>
        ${days.error ? `<p class="bad-text small">${esc(days.error)}</p>${driveGone(days.error) ? `<button class="btn sm" type="button" data-drive-gone>${DRIVE_GONE.button}</button>` : ''}` : ''}
        ${list.map((d) => {
          const cats = Object.entries(d.byCategory || {});
          const encP = d.clips ? (d.encoded / d.clips) * 100 : 0;
          const ix = (d.speedIndex?.indexed ? (d.speedIndex.indexed >= d.speedIndex.clips ? 'Indexed' : `Indexed ${d.speedIndex.indexed}/${d.speedIndex.clips}`) : '');
          return `<div class="day${f.date === d.day ? ' on' : ''}" data-day="${esc(d.day)}" role="button" tabindex="0" aria-pressed="${f.date === d.day}">
            <div class="day-top"><b>${esc(dayTitle(d.day))}</b><span class="num small">${bytes(d.bytes)}</span></div>
            <div class="daybar" title="${esc(cats.map(([c, n]) => `${c}: ${n}`).join(', '))}">${cats.map(([c, n]) => `<i class="cat-${esc(c)}" style="flex:${n}"></i>`).join('')}</div>
            <div class="small muted num">${plural(d.recordings, 'rec')} · ${footMinutes(d.minutes)} · ${d.cameras} cams${d.protected ? ` · ${d.protected} ${icon('lock', 'ico xs')}` : ''}</div>
            <div class="enc-line"><span class="enc-track"><span style="width:${encP.toFixed(1)}%"></span></span><span class="small faint num">${d.encoded}/${d.clips} encoded</span></div>
            ${ix ? `<div><span class="chip violet" title="Speeds read for the Viewer's speed graph">${ix}</span></div>` : ''}
            ${d.canRecordings > 0 ? `<div><span class="chip can" title="${esc(`CAN Bridge data for ${plural(d.canRecordings, 'recording')} of this day (car data in the Viewer)`)}">${(d.canRecordings === d.recordings ? 'CAN' : `CAN ${d.canRecordings}/${d.recordings}`)}</span></div>` : ''}
            ${d.archive ? `<div><span class="chip gap${GAP_TONE[d.archive.state] || ''}" title="${esc(d.archive.summary)}">${gapLabel(d.archive)}</span>${carChip(d.archive)}</div>` : ''}
            <div class="day-actions">
              <button class="btn sm" type="button" data-play-day="${esc(d.day)}" aria-label="Play ${esc(d.day)}">${icon('play')}Play</button>
              ${state.admin ? `<button class="btn sm" type="button" data-del-day="${esc(d.day)}">Delete day</button>
              <button class="btn sm" type="button" data-del-through="${esc(d.day)}">…and older</button>` : ''}
            </div>
            <span class="day-size" style="width:${((d.bytes / maxB) * 100).toFixed(1)}%"></span>
          </div>`;
        }).join('')}
        ${list.length && list.length < days.total ? `<button class="btn sm" type="button" data-older>Older days (${(days.total - list.length).toLocaleString()} more)</button>` : ''}
        ${!list.length && !days.error ? `<p class="muted small" style="padding:8px">${firstScan(days) ? 'Still looking…' : f.category !== 'all' || f.prot ? 'No days match these filters.' : 'No days yet.'}</p>` : ''}`; });
      if (seek) seeDay();
      // (beside the list, not in its row: a row that grows when chosen moves the days under it)
      const d = list.find((x) => x.day === f.date);
      $('#fo-note').innerHTML = d ? `${d.archive ? `<p class="note small gap-note${GAP_TONE[d.archive.state] || ''}">${esc(d.archive.summary)}${d.archive.state === 'partial' ? ` ${esc(d.archive.advice || ARCHIVE_ADVICE)}` : ''}</p>` : ''}${carFilesNote(d.carFiles)}` : '';
    }
    /** After a change of car: a day the new car did not record is not kept open. Once. */
    function dayMissing() {
      if (!switched || days.error || !days.dates?.length) return false;
      switched = false;
      if (!f.date || days.dates.includes(f.date)) return false;
      toast(`${v.name} has no footage on ${dayTitle(f.date)}.`);
      pickDay('');
      return true;
    }
    /** Once the open day was moved to the bin here and has left the list: the next older one opens, else the next newer. */
    function dayGone() {
      if (leaving && leaving.day !== f.date) leaving = null;
      if (!leaving || days.error) return false;
      const list = (days.days || []).map((d) => d.day);
      if (list.includes(f.date)) return false;
      const { day, through } = leaving;
      // (a next older day not read yet is in dates, which knows no filter)
      const older = through ? '' : list.find((d) => d < day) || (list.length < days.total && (days.dates || []).find((d) => d < day)) || '';
      pickDay(older || list.filter((d) => d > day).pop() || '');
      return true;
    }
    /** The date field: its first and last day, and the open one (not under someone typing in it). */
    function drawDate() {
      const date = $('#fo-date');
      const dates = days.dates || [];
      date.hidden = !dates.length;
      date.min = dates[dates.length - 1] || '';
      date.max = dates[0] || '';
      if (document.activeElement !== date) date.value = f.date;
    }
    /** Brings the day picked by its date in sight. Only the list scrolls, never the page. */
    function seeDay() {
      const box = $('#fo-days');
      const row = [...box.querySelectorAll('[data-day]')].find((x) => x.dataset.day === seek)?.getBoundingClientRect();
      if (!row) return; // (it is read next)
      seek = '';
      box.scrollTop += row.top - box.getBoundingClientRect().top - (box.clientHeight - row.height) / 2;
    }
    // (browsers tell of every key that leaves a whole date: 1 on the way to 11 is January. So it waits
    // for a pause in typing, and lets go when another day was opened meanwhile)
    const goToDate = debounce((value, from) => {
      if (!alive || f.date !== from) return;
      const day = nearestDay(value, days?.dates || []);
      if (!day) return;
      if (day !== value) toast(`No footage on ${dayTitle(value)}. Showing ${dayTitle(day)}.`);
      seek = day;
      if (day !== f.date) pickDay(day); else drawDays();
      if (seek) loadDays().finally(() => { seek = ''; }); // (an old day: the list is read as far as it)
    }, 700);
    $('#fo-date').addEventListener('change', (e) => goToDate(e.target.value, f.date));
    $('#fo-date').addEventListener('blur', (e) => { e.target.value = f.date; });
    $('#fo-days').addEventListener('click', (e) => {
      const older = e.target.closest('[data-older]');
      if (older) {
        older.disabled = true;
        dayWant = days.days.length + 100;
        loadDays().finally(() => { older.disabled = false; });
        return;
      }
      if (e.target.closest('[data-drive-gone]')) {
        sayDriveGone(v.id, api, confirmDialog).then((said) => said && toast('Refreshing the inventory…'), (err) => toast(err.message, 'bad'));
        return;
      }
      const play = e.target.closest('[data-play-day]');
      if (play) { leaveFootage(now()); go(`#/viewer?day=${encodeURIComponent(play.dataset.playDay)}`); return; }
      const del = e.target.closest('[data-del-day]');
      if (del) { deleteDays(del.dataset.delDay, false); return; }
      const thr = e.target.closest('[data-del-through]');
      if (thr) { deleteDays(thr.dataset.delThrough, true); return; }
      const d = e.target.closest('[data-day]');
      if (d) pickDay(d.dataset.day);
    });
    $('#fo-days').addEventListener('keydown', (e) => {
      const d = e.target.closest('[data-day]');
      if (d && (e.key === 'Enter' || e.key === ' ') && e.target === d) { e.preventDefault(); pickDay(d.dataset.day); }
    });
    function pickDay(day) {
      f.date = day;
      f.cursor = 0;
      leaving = null;
      want = backRow = '';
      params.delete('at');
      if (visit) view = dayView(); // (By recording was for this visit's day; one picked by hand is remembered)
      toDayStart($('.days-pane'));
      history.replaceState(null, '', day ? `#/footage?day=${day}` : '#/footage');
      last.hash = location.hash;
      drawDays();
      load();
    }
    let asking = false; // a delete question is being counted or is open: no second one
    let alive = true;
    let leaving = null; // { day, through }: the open day is on its way to the bin
    async function deleteDays(day, through) {
      const target = moveTarget(v, () => alive && here() && state.admin, () => [f.date, f.category, f.prot, f.conv, f.text, hourly()]);
      if (asking || !target.active()) return;
      const category = f.category;
      const req = { day, through, category };
      const hidden = f.text || f.prot || f.conv !== 'all';
      let preview;
      let withCan;
      let crossing;
      asking = true;
      try {
        preview = await previewDay(target, req);
        if (!preview || !target.active()) return;
        if (!preview.recordings && !preview.crossing) { toast(preview.continuing ? 'It runs on past midnight into the next day, so it stays. Select the recording itself to move it.' : preview.arrivedLater ? CAME_LATER : preview.protected ? 'Everything there is protected: nothing to move.' : 'Nothing to move.'); return; }
        const scope = category === 'all' ? '' : ` (${category} only, as filtered)`;
        const ok = await confirmDialog({
          title: through ? 'Move this day and every older day to the Recycle Bin?' : 'Move this day to the Recycle Bin?',
          active: target.active,
          body: `<p>${esc(target.name)}</p>${hidden ? '<p>This moves all eligible recordings for the chosen dates and category, including recordings hidden by your other filters.</p>' : ''}${preview.recordings ? `<p><b>${plural(preview.recordings, 'recording')}</b> · <b>${bytes(preview.bytes)}</b> from ${esc(dayTitle(day))}${through ? ` and older${preview.days > 1 ? ` (${preview.days} days, oldest ${esc(preview.oldest)})` : ''}` : ''}${esc(scope)}.</p>` : `<p>${esc(dayTitle(day))}${through ? ' and older' : ''}${esc(scope)}.</p>`}${crossingHtml(preview, through, bytes)}<p class="muted">They stay in the Bin until you empty it, or until your cleanup policy does if it is set to. ${SPACE_LATER}${preview.protected ? ` ${plural(preview.protected, 'protected recording')} stay.` : ''}${runsOnText(preview)}${laterText(preview.arrivedLater)}</p>${canWithHtml(preview.can, true)}`,
          ok: through ? 'Move day and older' : 'Move day', danger: true
        });
        if (!ok) return;
        withCan = preview.can && !preview.can.skip && withCanChecked();
        crossing = preview.crossing && crossingChecked();
      } catch (err) { toast(err.message, 'bad'); return; } finally { asking = false; }
      if (!target.active()) return;
      if (!preview.recordings && !crossing) { toast('Nothing was moved.'); return; }
      await busy(null, async () => {
        const { message, moved, failed } = await moveDay(target, req, preview, withCan, crossing);
        toast(message + (moved ? ` ${SPACE_LATER}` : ''), failed ? 'bad' : 'ok', { label: 'Open Recycle Bin', run: () => go('#/bin') });
        // (the next day opens once this one has left the list, which may be already)
        if (alive && f.date === day && f.category === category && moved) { leaving = { day, through }; loadDays(true); }
      });
    }

    // ---------- table ----------
    const encOf = (r) => (r.encoded?.clips ? r.encoded.encoded / r.encoded.clips : 0);
    const sortVal = (r, key) => (key === 'enc' ? encOf(r) : key === 'cameras' ? r.cameras.length : key === 'protected' ? (r.protected ? 1 : 0) : r[key] ?? '');
    const dayWords = new Map(); // a day's name: worked out once, not per recording
    const wordsOf = (day) => {
      if (!dayWords.has(day)) dayWords.set(day, `${dayTitle(day)} ${new Date(`${day}T12:00:00`).toLocaleDateString(undefined, { weekday: 'long', month: 'long', day: 'numeric' })}`);
      return dayWords.get(day);
    };
    function filtered() {
      const q = plain(f.text).trim();
      let list = recs.filter((r) => {
        if (f.conv === 'yes' && !(r.encoded?.encoded > 0)) return false;
        if (f.conv === 'no' && (noClips(r) || (r.encoded?.encoded > 0 && r.encoded.encoded === r.encoded.clips))) return false;
        if (!q) return true;
        // (the times, the day and the cameras as the page shows them too, the times also without their seconds)
        const times = [r.start, r.end, r.eventAt].filter(Boolean).map((t) => `${wallDay(t)} ${wall(t, false)}`).join(' ');
        return plain(`${r.start} ${r.end} ${r.folder} ${r.category} ${placeText(r)} ${r.eventId || ''} ${r.cameras.map((c) => `${c} ${CAMERA_LABEL[c] || ''}`).join(' ')} ${r.id} ${times} ${wordsOf(r.day)}`).includes(q);
      });
      const { key, dir } = f.sort;
      list = list.slice().sort((a, b) => {
        const x = sortVal(a, key);
        const y = sortVal(b, key);
        return (x > y ? 1 : x < y ? -1 : 0) * dir || String(a.start).localeCompare(String(b.start)) * -1;
      });
      return list;
    }
    function codecCell(r) {
      const e = r.encoded || {};
      if (!e.clips) return '<span class="faint">—</span>';
      const names = (e.codecs || []).map((c) => CODEC[c] || c).join('+');
      const p = (e.encoded / e.clips) * 100;
      if (!e.encoded) return `<span class="tag plain">H.264</span>${e.unknown ? '<span class="faint small"> ·checking</span>' : ''}`;
      return `<span class="tag enc">${esc(names || 'enc')}</span><span class="mini-meter" title="${e.encoded}/${e.clips} clips"><span style="width:${p.toFixed(0)}%"></span></span><span class="num small">${e.encoded}/${e.clips}</span>`;
    }
    function camsCell(r) {
      const have = new Set(r.cameras);
      return `<span class="cams" title="${esc(r.cameras.map((c) => CAMERA_LABEL[c] || c).join(', '))}">${CAMERAS.map((c) => `<i class="${have.has(c) ? 'on' : ''}">${CAMERA_SHORT[c]}</i>`).join('')}</span>`;
    }
    let lostRow = false;
    /** Draws the list again with the cursor and the focus on the row they were on. */
    function keepRow(draw) {
      const a = document.activeElement?.closest?.('#fo-table') ? document.activeElement : null;
      const id = a?.closest('tr[data-id]')?.dataset.id;
      const what = !a ? '' : a.dataset.act ? `[data-act="${a.dataset.act}"]` : a.dataset.sort ? `[data-sort="${a.dataset.sort}"]` : 'input[type=checkbox]';
      const cur = id ?? (f.cursor > 0 ? shown[f.cursor]?.id : null); // (at the top it stays at the top)
      const from = f.anchor === null ? null : shown[f.anchor]?.id;
      if (cur || from) {
        const now = filtered();
        const at = now.findIndex((r) => r.id === cur);
        if (at >= 0) f.cursor = at;
        else if (cur) lostRow = true;
        const start = now.findIndex((r) => r.id === from);
        f.anchor = start >= 0 ? start : null;
      }
      draw();
      if (!a || a.isConnected) return;
      const row = id === undefined ? $('#fo-table') : [...$('#fo-table').querySelectorAll('tr[data-id]')].find((tr) => tr.dataset.id === id);
      row?.querySelector(what)?.focus({ preventScroll: true });
    }
    /** Once, when it is in the list: the recording played last is the current row again, or the one
     *  with the clip asked for is (rec= names it when the Viewer had one open). The latter's id is returned: it is still to be brought in sight. */
    function marked() {
      if (!recs.length) return '';
      const id = backRow || (partial ? '' : (want && shown.find((r) => r.id === params.get('rec')) || withClip(shown, want))?.id) || '';
      const at = id ? shown.findIndex((r) => r.id === id) : -1;
      if (at >= 0) f.cursor = at;
      const show = at >= 0 && want ? id : '';
      if (at >= 0 || !partial) want = backRow = '';
      return show;
    }
    /** live: not asked for by the reader, so the table is left alone when nothing in it changed. */
    function drawTable(live = false) {
      shown = filtered();
      f.cursor = Math.max(0, Math.min(f.cursor, shown.length - 1));
      const show = marked();
      const { key, dir } = f.sort;
      const head = `<thead><tr><th class="cb"><label class="cbl"><input type="checkbox" id="fo-all" aria-label="Select every recording shown"${partial ? ' disabled title="The rest of the list is still loading"' : ''}${pickable().length && pickable().every((r) => f.selected.has(r.id)) ? ' checked' : ''}></label></th><th class="th-thumb"><span class="sr-only">Thumbnail</span></th>
        ${COLS.map(([k, label]) => `<th class="${['bytes', 'minutes', 'fileCount'].includes(k) ? 'r' : ''}" aria-sort="${key === k ? (dir > 0 ? 'ascending' : 'descending') : 'none'}"><button type="button" class="sort" data-sort="${k}"${label ? '' : ' aria-label="Sort by protection"'}>${label || icon('lock', 'ico xs')}${key === k ? `<span class="arrow">${dir > 0 ? '▲' : '▼'}</span>` : ''}</button></th>`).join('')}
        <th class="r">Actions</th></tr></thead>`;
      const rows = shown.map((r, i) => {
        const sel = f.selected.has(r.id);
        const cat = r.category;
        return `<tr data-id="${esc(r.id)}" data-i="${i}" class="${sel ? 'sel' : ''}${i === f.cursor ? ' cur' : ''}" aria-selected="${sel}">
          <td class="cb"><label class="cbl"><input type="checkbox" aria-label="Select ${esc(r.start)}"${sel ? ' checked' : ''}></label></td>
          <td class="thumbc">${r.thumbRel || r.frontRel ? `<img loading="lazy" alt="" src="/api/vehicles/${encodeURIComponent(v.id)}/recordings/${encodeURIComponent(r.id)}/thumbnail">` : ''}</td>
          <td class="mono nowrap">${esc(r.start ? wallDay(r.start) : r.day)}<div class="faint small">${r.end && r.end !== r.start ? `→ ${esc(wall(r.end))}` : ''}${r.eventAt ? ` · event ${esc(wall(r.eventAt))}` : ''}</div></td>
          <td><span class="cat ${esc(cat)}">${esc(cat)}</span>${r.can === true ? ` <span class="cat can" title="CAN Bridge data for this footage (car data in the Viewer)">CAN</span>` : ''}${placeText(r) ? `<div class="faint small">${esc(placeText(r))}</div>` : ''}</td>
          <td class="r num">${noClips(r) ? '<span class="no-clips">No camera clips</span>' : trackLength(r.minutes * 60)}</td>
          <td>${camsCell(r)}</td>
          <td class="r num">${r.fileCount}</td>
          <td class="r num">${bytes(r.bytes)}</td>
          <td class="nowrap">${codecCell(r)}</td>
          <td>${r.protected ? `<span class="prot" title="Protected">${icon('lock', 'ico xs')}</span>` : ''}</td>
          <td class="r nowrap acts">
            ${noClips(r) ? '' : `<button class="btn sm icon" type="button" data-act="play" aria-label="Play ${esc(r.start)}" title="Play (Enter)">${icon('play')}</button>`}
            ${state.admin ? `<button class="btn sm icon" type="button" data-act="protect" aria-label="${r.protected ? 'Unprotect' : 'Protect'} ${esc(r.start)}" title="${r.protected ? 'Unprotect' : 'Protect'} (p)">${icon(r.protected ? 'unlock' : 'lock')}</button>
            <button class="btn sm icon" type="button" data-act="trash" aria-label="Move ${esc(r.start)} to the Recycle Bin" title="Move to the Recycle Bin (Delete)"${r.protected ? ' disabled' : ''}>${icon('bin')}</button>` : ''}
            <button class="btn sm icon" type="button" data-act="inspect" aria-label="Inspect ${esc(r.start)}" title="Raw JSON (i)">${icon('code')}</button>
          </td></tr>`;
      }).join('');
      const html = head + `<tbody>${rows || `<tr><td colspan="12" class="muted" style="padding:18px">${partial ? 'No match so far. Loading the rest…' : recs.length && f.text.trim() ? 'No recordings match the search.' : noneHtml(meta)}</td></tr>`}</tbody>`;
      if (!live || html !== tableNow) $('#fo-table').innerHTML = html;
      tableNow = html;
      $('#fo-foot').textContent = `${shown.length} shown of ${total}${partial ? ', loading the rest…' : ''} · sort: ${f.sort.key} ${f.sort.dir > 0 ? '↑' : '↓'} · j/k move · x select · Enter play · i inspect`;
      drawBulk();
      if (show && here()) {
        // (the same as coming back to this row: in the middle of the window, the keyboard on it)
        leaveFootage({ ...now(), row: show });
        footageBack(v.id)?.show(el);
      } else if (shown.length) back?.show(el);
    }
    function drawBulk() {
      const sel = recs.filter((r) => f.selected.has(r.id));
      const b = sel.reduce((n, r) => n + r.bytes, 0);
      $('#fo-bulk').innerHTML = `<span class="bulk-n"><b class="num">${sel.length}</b> selected${sel.length ? ` · <span class="num">${bytes(b)}</span>` : ''}</span>
        ${state.admin ? `<button class="btn sm" type="button" data-bulk="protect"${sel.length ? '' : ' disabled'}>${icon('lock')}Protect</button>
        <button class="btn sm" type="button" data-bulk="unprotect"${sel.some((r) => r.protected) ? '' : ' disabled'}>${icon('unlock')}Unprotect</button>
        <button class="btn sm danger" type="button" data-bulk="trash"${sel.some((r) => !r.protected) ? '' : ' disabled'}>${icon('bin')}Move to Bin</button>` : ''}
        <button class="btn sm" type="button" data-bulk="all"${shown.length && !partial ? '' : ' disabled'}>Select all</button>
        <button class="btn sm ghost" type="button" data-bulk="clear"${sel.length ? '' : ' disabled'}>Clear</button>`;
    }

    function rowOf(i) { return $('#fo-table')?.querySelector(`tr[data-i="${i}"]`); }
    function moveCursor(i, extend = false) {
      if (!shown.length) return;
      lostRow = false;
      const prev = f.cursor;
      f.cursor = Math.max(0, Math.min(shown.length - 1, i));
      if (extend) {
        if (f.anchor === null) f.anchor = prev;
        const [a, b] = [Math.min(f.anchor, f.cursor), Math.max(f.anchor, f.cursor)];
        for (let k = a; k <= b; k++) f.selected.add(shown[k].id);
        drawTable();
      } else {
        f.anchor = null;
        rowOf(prev)?.classList.remove('cur');
        rowOf(f.cursor)?.classList.add('cur');
      }
      const row = rowOf(f.cursor);
      row?.scrollIntoView({ block: 'nearest' });
      (row?.querySelector('[data-act="play"]') || row?.querySelector('[data-act="inspect"]'))?.focus({ preventScroll: true });
    }
    function toggle(id, on) {
      if (on ?? !f.selected.has(id)) f.selected.add(id); else f.selected.delete(id);
    }

    function pointTo(id) {
      const i = shown.findIndex((r) => r.id === id);
      const r = i >= 0 && recs.find((x) => x.id === id);
      lostRow = !r;
      if (r && f.cursor !== i) {
        const box = $('#fo-table');
        box.querySelector('tr.cur')?.classList.remove('cur');
        box.querySelector(`tr[data-i="${i}"]`)?.classList.add('cur');
        f.cursor = i;
      }
      return r;
    }
    $('#fo-table').addEventListener('focusin', (e) => {
      const id = e.target.closest('tr[data-id]')?.dataset.id;
      if (id) pointTo(id);
    });
    $('#fo-table').addEventListener('click', (e) => {
      if (e.target.closest('label.cbl') && !e.target.matches('input')) return;
      const s = e.target.closest('[data-sort]');
      if (s) {
        const k = s.dataset.sort;
        f.sort = f.sort.key === k ? { key: k, dir: -f.sort.dir } : { key: k, dir: k === 'start' ? -1 : -1 };
        store.set('fo:sort', f.sort);
        drawTable();
        return;
      }
      if (e.target.id === 'fo-all') {
        const on = e.target.checked;
        if (on) selectShown();
        else {
          shown.forEach((r) => toggle(r.id, false));
          drawTable();
        }
        $('#fo-all')?.focus({ preventScroll: true });
        return;
      }
      const tr = e.target.closest('tr[data-id]');
      if (!tr) return;
      const r = pointTo(tr.dataset.id);
      if (!r) { load(); return; }
      const act = e.target.closest('[data-act]')?.dataset.act;
      if (act === 'play') return play(r);
      if (act === 'protect') return protect([r.id], !r.protected);
      if (act === 'trash') return trash([r.id]);
      if (act === 'inspect') return inspect(r);
      if (e.target.matches('input[type=checkbox]')) {
        if (e.shiftKey && f.anchor !== null) {
          const [a, b] = [Math.min(f.anchor, f.cursor), Math.max(f.anchor, f.cursor)];
          for (let k = a; k <= b; k++) f.selected.add(shown[k].id);
        } else toggle(r.id, e.target.checked);
        f.anchor = f.cursor;
        drawTable();
        // (the table was drawn again: the focus stays on this row's tick box)
        rowOf(f.cursor)?.querySelector('input[type=checkbox]')?.focus({ preventScroll: true });
        return;
      }
      if (e.target.closest('td.thumbc, td')) {
        // a click on the row moves the cursor; on touch it selects
        if (matchMedia('(pointer: coarse)').matches) toggle(r.id);
        drawTable();
      }
      return undefined;
    });
    $('#fo-table').addEventListener('dblclick', (e) => {
      const tr = e.target.closest('tr[data-id]');
      if (!tr || e.target.closest('button, input')) return;
      const r = recs.find((x) => x.id === tr.dataset.id);
      if (r) play(r); else load();
    });
    $('#fo-bulk').addEventListener('click', (e) => {
      const b = e.target.closest('[data-bulk]')?.dataset.bulk;
      if (!b) return;
      const ids = [...f.selected];
      if (b === 'protect') protect(ids, true);
      if (b === 'unprotect') protect(ids, false);
      if (b === 'trash') trash(ids);
      if (b === 'all') selectShown();
      if (b === 'clear') { f.selected.clear(); drawTable(); }
    });

    /** Every recording shown; on a day's list, never one that has clips of the next day too. */
    function pickable() { return f.date ? ofOneDay(shown).list : shown; }
    function selectShown() {
      if (partial) { toast('The rest of the list is still loading. Select all works when it is there.'); return; }
      shown = filtered(); // (the rest may have come while its draw waited for a highlight)
      const list = pickable();
      list.forEach((r) => f.selected.add(r.id));
      if (list.length < shown.length) toast(leftText(shown.length - list.length));
      drawTable();
    }

    // ---------- actions ----------
    /** What Back from the Viewer brings back (web/footagePlace.js). */
    const now = () => ({ vehicle: v.id, day: f.date, prot: f.prot, q: f.text });
    const stopLeaving = watchLeaving($('#fo-split'), now); // (the links of the hours)
    function play(r) {
      if (!r) return;
      if (noClips(r)) { toast('This event has no camera clips. Only its event files are here.'); return; }
      leaveFootage({ ...now(), row: r.id });
      go(`#/viewer?rec=${encodeURIComponent(r.id)}`);
    }
    async function protect(ids, on) {
      if (!state.admin || !ids.length) return;
      await busy(null, async () => {
        const out = await api(`/api/vehicles/${encodeURIComponent(v.id)}/protect`, { body: { ids, protected: on } });
        const n = ids.length - (out.missing || 0);
        toast(`${on ? `Protected ${plural(n, 'recording')}: policies and the Recycle Bin skip ${n === 1 ? 'it' : 'them'}.` : 'Protection removed.'}${missingText(out.missing)}`, out.missing ? 'bad' : 'ok');
      });
      await load();
    }
    /** Undo for the message after a move, null when nothing moved. */
    const undo = (list, out) => (out.moved?.length && out.items?.length ? {
      label: 'Undo',
      run: async () => {
        const got = await undoMove(v.id, list, out.items || [], api);
        if (!got) return; // (the sign-in ended)
        toast(got.text, got.ok ? 'ok' : 'bad');
        if (alive) await Promise.all([load(), loadDays()]);
      }
    } : null);
    async function trash(ids) {
      const target = moveTarget(v, () => alive && here() && state.admin, () => [f.date, f.category, f.prot, f.conv, f.text, hourly(), ...f.selected]);
      if (asking || !target.active()) return;
      const wanted = new Set(ids);
      const list = recs.filter((r) => wanted.has(r.id));
      if (list.length !== wanted.size) { toast(changedList, 'bad'); return; }
      const movable = list.filter((r) => !r.protected);
      if (!movable.length) { toast('Protected recordings stay where they are.', 'bad'); return; }
      const targetIds = movable.map((r) => r.id);
      const b = movable.reduce((n, r) => n + r.bytes, 0);
      const label = esc(target.name) + (movable.length === 1 ? ' · ' + esc(wallDay(movable[0].start) || movable[0].day) : '');
      let withCan;
      asking = true;
      try {
        const preview = await previewMove(target, targetIds);
        if (!preview || !target.active()) return;
        const can = preview.can;
        const ok = await confirmDialog({
          title: `Move ${plural(movable.length, 'recording')} to the Recycle Bin?`, active: target.active,
          body: `<p>${label}</p><p><b class="num">${bytes(b)}</b> moves to the Recycle Bin on the same share. It stays there until you empty it, or until your cleanup policy does if it is set to. You can restore it until then. ${SPACE_LATER}</p>${list.length > movable.length ? `<p class="muted">${list.length - movable.length} protected recording(s) are skipped.</p>` : ''}${canWithHtml(can, false)}`,
          ok: 'Move to Bin', danger: true
        });
        if (!ok) return;
        withCan = can && !can.skip && withCanChecked();
      } catch (err) { toast(err.message, 'bad'); return; } finally { asking = false; }
      if (!target.active()) return;
      await busy(null, async () => {
        const out = await api(target.base + '/trash', { body: { ids: targetIds, ...(withCan ? { withCan: true } : {}) } });
        out.items ??= out.itemIds; // The two server versions name the resulting bin IDs differently.
        const message = showMove(out) + canToast(out.can);
        const action = undo(movable, out);
        toast(message + (out.moved?.length ? ` (${bytes(out.bytes)}) ${SPACE_LATER}` : '') + (action && out.can?.removed ? ' Undo brings back only the footage.' : ''),
          out.stopped || out.partial?.length || !out.moved?.length ? 'bad' : 'ok', action);
        movable.forEach((r) => f.selected.delete(r.id));
      });
      await Promise.all([load(), loadDays()]);
    }
    async function inspect(r) {
      const d = drawer({ title: `Recording ${wallDay(r.start)}`, wide: true, html: '<div class="loading"><i></i><i></i><i></i></div>' });
      let detail;
      try {
        detail = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings/${encodeURIComponent(r.id)}`);
      } catch (err) {
        d.body.innerHTML = `<p class="bad-text">${esc(err.message)}</p><h3>List entry</h3><pre class="json">${jsonHtml(r)}</pre>`;
        return;
      }
      const ev = detail.event;
      d.body.innerHTML = `
        <div class="tabs" role="tablist">
          <button role="tab" type="button" data-tab="sum" aria-selected="true" class="on">Summary</button>
          <button role="tab" type="button" data-tab="files" aria-selected="false">Files (${detail.files.length})</button>
          <button role="tab" type="button" data-tab="json" aria-selected="false">Raw JSON</button>
        </div>
        <div data-panel="sum">
          ${r.thumbRel || r.frontRel ? `<img class="insp-thumb" alt="Thumbnail" src="/api/vehicles/${encodeURIComponent(v.id)}/recordings/${encodeURIComponent(r.id)}/thumbnail">` : ''}
          <dl class="kv">
            <dt>id</dt><dd class="mono">${esc(detail.id)}</dd><dt>type</dt><dd>${esc(detail.type)} · ${esc(detail.category)}</dd>
            <dt>start → end</dt><dd class="mono">${esc(wallDay(detail.start))} → ${esc(wallDay(detail.end))}</dd><dt>event at</dt><dd class="mono">${esc(wallDay(detail.eventAt) || '—')}</dd>
            <dt>cameras</dt><dd>${esc(detail.cameras.map((c) => CAMERA_LABEL[c] || c).join(', '))}</dd><dt>size</dt><dd class="num">${bytes(detail.bytes)} · ${detail.fileCount} files · ${detail.clipCount} clips</dd>
            <dt>encoded</dt><dd class="num">${detail.encoded?.encoded ?? 0}/${detail.encoded?.clips ?? 0} clips ${esc((detail.encoded?.codecs || []).map((c) => CODEC[c] || c).join(', '))}</dd>
            <dt>protected</dt><dd>${detail.protected ? 'yes' : 'no'}</dd><dt>folder</dt><dd class="mono small wrap">${esc(detail.folderPath)}</dd>
            ${ev ? `<dt>event</dt><dd>${esc([reasonText(ev.reason), ev.city, ev.street].filter(Boolean).join(' · '))}${ev.est_lat ? `<div class="mono small">${esc(ev.est_lat)}, ${esc(ev.est_lon)}</div>` : ''}</dd>` : ''}
          </dl>
          <div class="row-actions">${noClips(detail) ? '' : `<button class="btn primary" type="button" data-i-play>${icon('play')}Play</button>`}
            ${state.admin ? `<button class="btn" type="button" data-i-prot>${icon(detail.protected ? 'unlock' : 'lock')}${detail.protected ? 'Unprotect' : 'Protect'}</button>
            <button class="btn danger" type="button" data-i-trash${detail.protected ? ' disabled' : ''}>${icon('bin')}Move to Bin</button>` : ''}</div>
        </div>
        <div data-panel="files" hidden><div class="tscroll"><table class="dtable"><thead><tr><th>file</th><th>codec</th><th class="r">size</th><th></th></tr></thead><tbody>
          ${detail.files.map((x) => `<tr><td class="mono small wrap">${esc(x.rel.split('/').pop())}</td><td>${'codec' in x ? (x.codec ? `<span class="tag ${x.codec === 'h264' ? 'plain' : 'enc'}">${esc(CODEC[x.codec] || x.codec)}</span>` : '<span class="faint">checking</span>') : '<span class="faint">asset</span>'}</td><td class="r num">${bytes(x.size)}</td><td class="r"><a class="btn sm" href="/api/media?path=${encodeURIComponent(x.path)}" download>${icon('download')}<span class="sr-only">Download ${esc(x.rel)}</span></a></td></tr>`).join('')}
        </tbody></table></div></div>
        <div data-panel="json" hidden><div class="row-actions"><button class="btn sm" type="button" data-copy>${icon('copy')}Copy JSON</button></div><pre class="json" tabindex="0">${jsonHtml(detail)}</pre></div>`;
      const tabs = d.body.querySelectorAll('[data-tab]');
      tabs.forEach((t) => {
        t.onclick = () => {
          tabs.forEach((x) => { x.classList.toggle('on', x === t); x.setAttribute('aria-selected', String(x === t)); });
          d.body.querySelectorAll('[data-panel]').forEach((p) => { p.hidden = p.dataset.panel !== t.dataset.tab; });
        };
      });
      d.body.querySelector('[data-i-play]')?.addEventListener('click', () => { d.close(); play(detail); });
      if (state.admin) {
        d.body.querySelector('[data-i-prot]').onclick = () => { d.close(); protect([r.id], !detail.protected); };
        d.body.querySelector('[data-i-trash]').onclick = () => { d.close(); trash([r.id]); };
      }
      d.body.querySelector('[data-copy]').onclick = async () => {
        try { await navigator.clipboard.writeText(JSON.stringify(detail, null, 2)); toast('Copied.'); } catch { toast('The browser did not allow copying.', 'bad'); }
      };
    }

    // ---------- filters ----------
    // (another filter shows other days: an open day that is not among them was not deleted)
    wireSeg(el, 'cat', (c) => { f.category = c; store.set('fo:cat', c); leaving = null; dropAt(); loadDays(); load(); });
    wireSeg(el, 'conv', (c) => { const was = hourly(); f.conv = c; store.set('fo:conv', c); dropAt(); refilter(was); });
    $('#fo-prot').onchange = (e) => { f.prot = e.target.value; leaving = null; dropAt(); loadDays(); load(); };
    $('#fo-text').addEventListener('input', debounce((e) => { if (!alive) return; const was = hourly(); f.text = e.target.value; f.cursor = 0; dropAt(); refilter(was); }, 100));
    $('#fo-scan').onclick = (e) => busy(e.currentTarget, async () => { await api(`/api/vehicles/${encodeURIComponent(v.id)}/scan`, { body: {} }); toast('Refreshing the inventory… Jobs shows the progress.'); });
    $('#fo-index').onclick = (e) => followIndex(e.currentTarget, true);
    followIndex($('#fo-index'), false);

    await Promise.all([loadDays(), load()]);

    return {
      unmount() { alive = false; stopHours(); stopLeaving(); usb.destroy(); },
      onTopics(topics) {
        if (topics.includes('inventory')) usb.refresh();
        if (topics.includes('inventory') || topics.includes('bin')) { loadDays(true); load(true); }
      },
      onKey(e) {
        if (hourly()) return false; // (the keys are the table's)
        const focus = (document.activeElement || e.target).closest?.('#fo-table tr[data-id]')?.dataset.id;
        if (focus && !pointTo(focus)) { load(); return false; }
        const r = shown[f.cursor];
        if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'a') { selectShown(); return true; }
        if (e.ctrlKey || e.metaKey || e.altKey) return false;
        // (Space and Enter on a focused button, tick box or day are that control's own keys)
        if ((e.key === ' ' || e.key === 'Enter') && (e.defaultPrevented || e.target.closest?.('button, a[href], summary, input, [role=button], [data-day]'))) return false;
        switch (e.key) {
          case 'j': case 'ArrowDown': moveCursor(f.cursor + 1, e.shiftKey); return true;
          case 'k': case 'ArrowUp': moveCursor(f.cursor - 1, e.shiftKey); return true;
          case 'J': moveCursor(f.cursor + 1, true); return true;
          case 'K': moveCursor(f.cursor - 1, true); return true;
          case 'Home': moveCursor(0); return true;
          case 'End': moveCursor(shown.length - 1); return true;
          case 'x': case ' ': if (r) { toggle(r.id); f.anchor = f.cursor; drawTable(); } return true;
          case 'Enter': case 'o': if (r) play(r); return true;
          case 'i': if (r) inspect(r); return true;
          case 'p': if (!state.admin || lostRow) return false; if (f.selected.size) protect([...f.selected], !recs.filter((x) => f.selected.has(x.id)).every((x) => x.protected)); else if (r) protect([r.id], !r.protected); return true;
          case 'Delete': case 'Backspace': case '#':
            if (!state.admin || lostRow) return false;
            if (f.selected.size && (!focus || f.selected.has(focus))) trash([...f.selected]);
            else if (r) trash([r.id]);
            return true;
          case 'Escape': if (f.selected.size) { f.selected.clear(); drawTable(); return true; } return false;
          default: return false;
        }
      },
      commands: () => [
        ...(f.date ? [['hours', 'Show this day by hour'], ['recordings', 'Show this day by recording']].map(([to, label]) => ({ group: 'Footage', label, icon: 'footage', run: () => $(`#fo-view [data-dh-view="${to}"]`)?.click() })) : []),
        ...(hourly() ? [] : [
          { group: 'Footage', label: 'Select every recording shown', icon: 'check', run: selectShown },
          ...(state.admin ? [
            { group: 'Footage', label: 'Move selection to the Recycle Bin', icon: 'bin', run: () => trash([...f.selected]) },
            { group: 'Footage', label: 'Protect selection', icon: 'lock', run: () => protect([...f.selected], true) }
          ] : [])
        ]),
        { group: 'Footage', label: 'Show not-converted only', icon: 'encoder', run: () => el.querySelector('[data-seg="conv"] button[data-v="no"]')?.click() },
        ...(days?.days || []).slice(0, 10).map((d) => ({ group: 'Footage day', label: `Show ${d.day}`, icon: 'footage', run: () => pickDay(d.day) }))
      ]
    };
  }
};
