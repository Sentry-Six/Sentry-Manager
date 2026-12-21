// Footage as a music library: days are albums, recordings are the tracks of a
// playlist, each with a play button and a duration.
import { h, ico, api, car, size, count, since, dayName, words, wall, wallDay, toast, ask, sheet, act, local, segs, onSegs, pill, debounce, CAMS, CAM_NAME, CAM_TAG, CODEC_NAME, paint, liveDraw, footMinutes, trackLength, hourOpts, clockPref } from '../core.js';
import { addHoursCss, dayView, hourShort, hoursHtml, viewSwitchHtml, wireHours } from '/web/dayHours.js';
import { mountSentryUsb } from '/web/sentryUsb.js';
import { missingText, CAME_LATER, laterText } from '/web/cleanupNotes.js';
import { ofOneDay, leftText, crossingHtml, crossingChecked, runsOnText, movingText, driveGone, DRIVE_GONE, sayDriveGone, protectedOptions, PROTECTED_HELP, keepPlace, toDayStart } from '/web/footageDays.js';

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
const canWithHtml = (can, through) => (!can ? '' : `<label class="chk can-with"><input type="checkbox" data-with-can${can.skip ? ' disabled' : ''}> Also delete its CAN data${through ? ', every log through this date' : ''} (${count(can.logs || 0, 'log')})</label>
  <p class="dim can-with-note">${can.skip ? `Not possible right now: ${h(can.skip)}.` : 'The CAN logs are deleted for good now: they do not come back if you restore the footage from the Recycle Bin.'}${can.kept ? ` ${count(can.kept, 'log')} of minutes that other footage still covers stay${can.kept === 1 ? 's' : ''}.` : ''}</p>`);
const withCanChecked = () => Boolean(document.querySelector('[data-with-can]')?.checked);
const canToast = (c) => (!c ? '' : c.skip ? ` Its CAN data was not deleted: ${c.skip}.` : ` ${count(c.removed, 'CAN log')} deleted${c.pending ? ` (${c.pending} still arriving stay)` : ''}.`);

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
    if (b.isConnected && (start || was)) toast(`${s.last ? `Speeds indexed for ${s.last.toLocaleString()} clip${s.last === 1 ? '' : 's'}.` : s.failed ? '' : 'Every clip is indexed already.'}${s.failed ? ` ${s.failed.toLocaleString()} clip${s.failed === 1 ? '' : 's'} could not be read.` : ''}`.trim());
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
// an hour row's tags, as the tracks have theirs
const HOUR_TONE = { sentry: 'org', saved: 'grn', can: 'can', encoded: 'mag' };

// what to check when a day looks only partly archived (the server sends its own words too)
const ARCHIVE_ADVICE = 'Check the Sentry USB: its Logs page, its archive settings and its Wi-Fi to the NAS. Clips it recycles before copying them are lost.';

export default {
  async mount(el, { params, go, status }) {
    const v = car();
    if (!v) {
      el.innerHTML = `<section class="ptitle hud"><div><h1 class="chrome">Footage</h1></div></section><section class="panel hud"><div class="blank">${ico('car', 'i big')}<p>No vehicle yet. Add one to see its footage.</p><a class="btn go" href="#/settings/vehicles?add=1">${ico('plus')}Add a vehicle</a></div></section>`;
      return {};
    }
    const f = { cat: local.get('ft.cat', 'all'), day: params.get('day') || '', prot: '', conv: local.get('ft.conv', 'all'), q: '', sel: new Set(), cur: 0 };
    let days = { days: [] };
    let recs = [];
    let total = 0;
    let shown = [];
    let alive = true;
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
          <input class="in grow" type="search" id="ft-q" placeholder="Search time, event, place, camera" aria-label="Search recordings">
        </div>
      </section>
      <div class="ft-body">
        <section class="albums hud" aria-label="Days"><div class="ph"><h2>${ico('film')}Days</h2><span class="faint tiny" id="ft-dayn"></span></div><div class="album-list" id="ft-days"></div></section>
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
      try {
        info = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings?${q}`);
        list = info.recordings;
        n = info.total;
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
      recDrawn = mine;
      recs = list;
      total = n;
      meta = info;
      for (const id of [...f.sel]) if (!recs.some((r) => r.id === id)) f.sel.delete(id);
      const show = () => { drawHead(); drawTracks(); };
      // (an inventory update waits while text on the page is highlighted)
      if (live) liveDraw(el, show, 'hz:ft-recs'); else show();
    }

    // ---------- days (albums) ----------
    function drawDays() {
      const list = days.days || [];
      $('#ft-dayn').textContent = count(days.total || 0, 'day');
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
        ${!list.length && !days.error ? '<p class="small dim">No days match these filters.</p>' : ''}`));
    }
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
      toDayStart($('.albums'));
      history.replaceState(null, '', day ? `#/footage?day=${day}` : '#/footage');
      drawDays();
      loadRecs();
      loadHours();
      if (byHour()) drawTracks(); // (the hours of the day before go at once)
    }

    function drawHead() {
      const d = (days.days || []).find((x) => x.day === f.day);
      const b = recs.reduce((n, r) => n + r.bytes, 0);
      const mins = recs.reduce((n, r) => n + (r.minutes || 0), 0);
      $('#ft-head').innerHTML = `
        <div class="pl-art" aria-hidden="true">${d?.thumbId ? `<img alt="" src="${thumbUrl(v.id, d.thumbId)}">` : ico('horizon', 'i big')}</div>
        <div class="pl-info">
          <span class="tiny faint pl-kind">${f.day ? 'DAY' : 'LIBRARY'} · ${h(v.name)}</span>
          <h2 class="chrome pl-title">${h(f.day ? dayName(f.day, true) : 'All days')}</h2>
          <p class="small dim">${count(total, 'track')} · ${footMinutes(mins)} · ${size(b)}${f.cat !== 'all' ? ` · ${h(f.cat)} only` : ''}${f.prot === 'nostar' ? ' · protected without a star' : f.prot ? ' · protected only' : ''}</p>
          ${d?.archive ? `<p class="note small gap-note${d.archive.state === 'partial' ? ' org' : d.archive.state === 'waiting' || d.archive.state === 'car' ? ' slate' : ''}">${h(d.archive.summary)}${d.archive.state === 'partial' ? ` ${h(d.archive.advice || ARCHIVE_ADVICE)}` : ''}</p>` : ''}
          ${carFilesNote(d?.carFiles)}
          <div class="row">
            <button class="btn go" type="button" id="ft-playall"${recs.length || hoursHere()?.length ? '' : ' disabled'}>${ico('play')}${f.day ? 'Play day' : 'Play newest day'}</button>
            ${f.day ? `<button class="btn danger" type="button" id="ft-delday">${ico('bin')}Move day to Bin</button><button class="btn danger" type="button" id="ft-delthru">${ico('bin')}This day and older</button>` : ''}
          </div>
        </div>`;
      $('#ft-playall').onclick = () => {
        const day = f.day || recs[0]?.day || days.dates?.[0];
        if (day) go(`#/viewer?day=${encodeURIComponent(day)}`);
      };
      $('#ft-delday')?.addEventListener('click', () => trashDays(f.day, false));
      $('#ft-delthru')?.addEventListener('click', () => trashDays(f.day, true));
      const inv = meta.scannedAt ? `inventory ${since(meta.scannedAt)}${meta.scanning ? ' · scanning…' : ''}` : '';
      $('#ft-sum').textContent = `${v.name} · ${count(days.recordings || 0, 'recording')} on ${count(days.total || 0, 'day')} · ${inv} · times are the car's (${v.timezone || 'local'})`;
      status(`${count(total, 'track')}${f.day ? ` · ${dayName(f.day)}` : ''}`);
    }

    // ---------- a day by its hours (web/dayHours.js) ----------
    // The server filters the hours by category and protection. Search and the codec filter go by
    // recording, so with one of those the day shows its recordings.
    const perTrack = () => Boolean(f.q.trim()) || f.conv !== 'all';
    const byHour = () => Boolean(f.day) && dayView() === 'hours' && !perTrack();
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
        got = { of, rows: a.hours || [], error: a.error || '' };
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
      const changed = paint(box, `${viewSwitchHtml(byHour() ? 'hours' : 'recordings', { button: 'btn sm' })}<p class="small faint" role="status">${byHour() ? 'Protect, delete and details are under By recording.' : perTrack() ? 'Search and the codec filter go by recording. By hour clears them.' : ''}</p>`);
      if (changed && was) box.querySelector(`[data-dh-view="${was}"]`)?.focus({ preventScroll: true });
    }
    function drawHours() {
      const rows = hoursHere();
      const link = (hour, more = '') => `#/viewer?${new URLSearchParams({ day: f.day, hour: String(hour).padStart(2, '0') })}${more}`;
      paint($('#ft-hours'), !rows ? '<p class="blank" role="status">Reading the day\'s hours…</p>'
        : rows.length ? hoursHtml(rows, { latestFirst: true, vehicleId: v.id, h24: clockPref.h24, bytes: size, link: 'btn', play: (x) => link(x), export: (x) => link(x, '&export=1'), tag: (t) => pill(t.text, HOUR_TONE[t.kind] || '') })
          : `<p class="blank">${hours.error ? h(hours.error) : 'No footage of this day matches these filters.'}</p>`);
      $('#ft-foot').textContent = rows?.length ? `${count(rows.length, 'hour')} with footage, ${hourShort(rows[0].hour, clockPref.h24)} to ${hourShort(rows[rows.length - 1].hour + 1, clockPref.h24)} · keyboard: j / k move · Enter play` : '';
    }
    const offHours = wireHours($('#ft-hours').parentElement, {
      onView: (view) => {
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
    function filtered() {
      const q = f.q.trim().toLowerCase();
      return recs.filter((r) => {
        if (f.conv === 'yes' && !(r.encoded?.encoded > 0)) return false;
        if (f.conv === 'no' && r.encoded?.clips && r.encoded.encoded === r.encoded.clips) return false;
        if (!q) return true;
        return `${r.start} ${r.end} ${r.folder} ${r.category} ${placeText(r)} ${r.eventId || ''} ${r.cameras.map((c) => CAM_NAME[c] || c).join(' ')}`.toLowerCase().includes(q);
      }).sort((a, b) => String(b.startKey).localeCompare(String(a.startKey)));
    }
    function codec(r) {
      const e = r.encoded || {};
      if (!e.clips) return '';
      if (!e.encoded) return pill('H.264', '');
      return pill(`${(e.codecs || []).map((c) => CODEC_NAME[c] || c).join('+') || 'converted'}${e.encoded < e.clips ? ` ${e.encoded}/${e.clips}` : ''}`, 'mag');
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
        drawBulk();
        return;
      }
      shown = filtered();
      f.cur = Math.max(0, Math.min(f.cur, shown.length - 1));
      paint($('#ft-tracks'), shown.map((r, i) => {
        const sel = f.sel.has(r.id);
        const have = new Set(r.cameras);
        const ev = r.eventAt ? ` · event ${wall(r.eventAt)}` : '';
        return `<li class="track${sel ? ' sel' : ''}${i === f.cur ? ' cur' : ''}" data-id="${h(r.id)}" data-i="${i}">
          <label class="tk-sel chk"><input type="checkbox" aria-label="Select ${h(r.start)}"${sel ? ' checked' : ''}></label>
          <span class="tk-n num" aria-hidden="true">${String(i + 1).padStart(2, '0')}</span>
          <button class="tk-play" type="button" data-act="play" aria-label="Play ${h(r.start)}">${ico('play')}</button>
          <span class="tk-art" aria-hidden="true">${r.thumbRel || r.frontRel ? `<img loading="lazy" alt="" src="${thumbUrl(v.id, r.id)}">` : ''}</span>
          <span class="tk-t"><b class="num">${h(wall(r.start))}<span class="faint"> – ${h(wall(r.end || r.start))}</span></b>
            <span class="tk-sub small">${pill(r.category, CAT_TONE[r.category] || '')}${placeText(r) ? pill(placeText(r), '') : ''}${r.can === true ? '<span class="pill can" title="CAN Bridge data for this footage (car data in the Viewer)">CAN</span>' : ''}<span class="dim">${h(f.day ? '' : `${dayName(r.day)} · `)}${h(words(r.type || ''))}${h(ev)}</span>${r.protected ? `<span class="lock" title="Protected">${ico('lock')}<span class="sr-only">Protected</span></span>` : ''}</span></span>
          <span class="tk-cams" aria-label="Cameras: ${h(r.cameras.map((c) => CAM_NAME[c] || c).join(', '))}">${CAMS.map((c) => `<i class="${have.has(c) ? 'on' : ''}">${CAM_TAG[c]}</i>`).join('')}</span>
          <span class="tk-codec">${codec(r)}</span>
          <span class="tk-dur num">${dur(r.minutes)}<span class="faint small"> · ${size(r.bytes)}</span></span>
          <span class="tk-acts">
            <button class="btn icon ghost" type="button" data-act="protect" aria-label="${r.protected ? 'Unprotect' : 'Protect'} ${h(r.start)}">${ico(r.protected ? 'unlock' : 'lock')}</button>
            <button class="btn icon ghost" type="button" data-act="trash" aria-label="Move ${h(r.start)} to the Recycle Bin"${r.protected ? ' disabled' : ''}>${ico('bin')}</button>
            <button class="btn icon ghost" type="button" data-act="info" aria-label="Details of ${h(r.start)}">${ico('info')}</button>
          </span></li>`;
      }).join('') || `<li class="blank">${meta.error ? h(meta.error) : recs.length ? 'No track matches the search.' : 'No recordings here yet.'}</li>`);
      $('#ft-foot').textContent = shown.length ? `${shown.length} of ${total} shown · keyboard: j / k move · Enter play · x select · p protect · Delete to Bin` : '';
      drawBulk();
    }
    function drawBulk() {
      const sel = recs.filter((r) => f.sel.has(r.id));
      $('#ft-bulk').hidden = !sel.length;
      if (!sel.length) return;
      $('#ft-bulk').innerHTML = `<b class="num">${sel.length} selected · ${size(sel.reduce((n, r) => n + r.bytes, 0))}</b>
        <button class="btn sm" type="button" data-bulk="protect">${ico('lock')}Protect</button>
        <button class="btn sm" type="button" data-bulk="unprotect"${sel.some((r) => r.protected) ? '' : ' disabled'}>${ico('unlock')}Unprotect</button>
        <button class="btn sm danger" type="button" data-bulk="trash"${sel.some((r) => !r.protected) ? '' : ' disabled'}>${ico('bin')}Move to Bin</button>
        <button class="btn sm" type="button" data-bulk="all">Select all shown</button>
        <button class="btn sm ghost" type="button" data-bulk="clear">Clear</button>`;
    }
    $('#ft-tracks').addEventListener('click', (e) => {
      const li = e.target.closest('li[data-id]');
      if (!li) return;
      const r = recs.find((x) => x.id === li.dataset.id);
      f.cur = Number(li.dataset.i);
      const a = e.target.closest('[data-act]')?.dataset.act;
      if (a === 'play') return play(r);
      if (a === 'protect') return protect([r.id], !r.protected);
      if (a === 'trash') return trash([r.id]);
      if (a === 'info') return info(r);
      if (e.target.matches('input[type=checkbox]')) {
        if (e.target.checked) f.sel.add(r.id); else f.sel.delete(r.id);
        li.classList.toggle('sel', e.target.checked);
        drawBulk();
      }
      return undefined;
    });
    $('#ft-tracks').addEventListener('dblclick', (e) => {
      const li = e.target.closest('li[data-id]');
      if (li && !e.target.closest('button, input, label')) play(recs.find((x) => x.id === li.dataset.id));
    });
    $('#ft-bulk').addEventListener('click', (e) => {
      const b = e.target.closest('[data-bulk]')?.dataset.bulk;
      const ids = [...f.sel];
      if (b === 'protect') protect(ids, true);
      if (b === 'unprotect') protect(ids, false);
      if (b === 'trash') trash(ids);
      if (b === 'all') {
        // (on a day's list, never one that has clips of the next day too)
        const { list, left } = f.day ? ofOneDay(shown) : { list: shown, left: 0 };
        list.forEach((r) => f.sel.add(r.id));
        if (left) toast(leftText(left));
        drawTracks();
      }
      if (b === 'clear') { f.sel.clear(); drawTracks(); }
    });

    // ---------- actions ----------
    const play = (r) => r && go(`#/viewer?rec=${encodeURIComponent(r.id)}`);
    async function protect(ids, on) {
      if (!ids.length) return;
      await act(null, async () => {
        const out = await api(`/api/vehicles/${encodeURIComponent(v.id)}/protect`, { body: { ids, protected: on } });
        const n = ids.length - (out.missing || 0);
        toast(`${on ? `Protected ${count(n, 'recording')}: policies and the Bin skip ${n === 1 ? 'it' : 'them'}.` : 'Protection removed.'}${missingText(out.missing)}`, out.missing ? 'bad' : 'ok');
      });
      await Promise.all([loadRecs(), loadHours()]);
    }
    async function trash(ids) {
      const list = recs.filter((r) => ids.includes(r.id));
      const movable = list.filter((r) => !r.protected);
      if (!movable.length) { toast('Protected recordings stay where they are.', 'bad'); return; }
      const b = movable.reduce((n, r) => n + r.bytes, 0);
      const can = await api(`/api/vehicles/${encodeURIComponent(v.id)}/trash-preview`, { body: { ids: movable.map((r) => r.id) } }).then((x) => x.can, () => null);
      if (!(await ask({ title: `Move ${count(movable.length, 'recording')} to the Recycle Bin?`, body: `<p><b>${size(b)}</b> moves to the Recycle Bin on the same share. It stays there until you empty it, or until your cleanup policy does if it is set to. You can restore it until then.</p>${list.length > movable.length ? `<p class="dim">${list.length - movable.length} protected recording(s) stay.</p>` : ''}${canWithHtml(can, false)}`, yes: 'Move to Bin', danger: true }))) return;
      const withCan = withCanChecked();
      await act(null, async () => {
        const out = await api(`/api/vehicles/${encodeURIComponent(v.id)}/trash`, { body: { ids: movable.map((r) => r.id), ...(withCan ? { withCan: true } : {}) } });
        const why = out.skipped?.length ? ` ${out.skipped.length} skipped (${[...new Set(out.skipped.map((s) => s.reason))].join(', ')}).` : '';
        toast(`${count(out.moved.length, 'recording')} moved to the Recycle Bin (${size(out.bytes)}).${why}${canToast(out.can)}`, out.skipped?.length && !out.moved.length ? 'bad' : 'ok');
        movable.forEach((r) => f.sel.delete(r.id));
      });
      await Promise.all([loadRecs(), loadDays(), loadHours()]);
    }
    async function trashDays(day, through) {
      let pv;
      try {
        pv = await api(`/api/vehicles/${encodeURIComponent(v.id)}/trash-days`, { body: { day, through, category: f.cat, preview: true, crossing: true } });
      } catch (err) { toast(err.message, 'bad'); return; }
      if (!pv.recordings && !pv.crossing) { toast(pv.continuing ? 'It runs on past midnight into the next day, so it stays. Select the recording itself to move it.' : pv.arrivedLater ? CAME_LATER : pv.protected ? 'Everything there is protected: nothing to move.' : 'Nothing to move.'); return; }
      if (!(await ask({
        title: through ? 'Move this day and every older day to the Bin?' : 'Move this day to the Recycle Bin?',
        body: `${pv.recordings ? `<p><b>${count(pv.recordings, 'recording')}</b> · <b>${size(pv.bytes)}</b> from ${h(dayName(day, true))}${through ? ` and older${pv.days > 1 ? ` (${pv.days} days, the oldest ${h(pv.oldest)})` : ''}` : ''}${f.cat === 'all' ? '' : ` (${h(f.cat)} only, as filtered)`}.</p>` : ''}${crossingHtml(pv, through, size, { box: 'chk', note: 'dim' })}<p class="dim">They stay in the Bin until you empty it, or until your cleanup policy does if it is set to.${pv.protected ? ` ${count(pv.protected, 'protected recording')} stay.` : ''}${runsOnText(pv)}${laterText(pv.arrivedLater)}</p>${canWithHtml(pv.can || (!pv.recordings && pv.crossing?.can), through)}`,
        yes: through ? 'Move day and older' : 'Move day', danger: true
      }))) return;
      const withCan = withCanChecked();
      const crossing = crossingChecked();
      if (!pv.recordings && !crossing) { toast('Nothing was moved.'); return; }
      await act(null, async () => {
        const out = await api(`/api/vehicles/${encodeURIComponent(v.id)}/trash-days`, { body: { day, through, category: f.cat, ...(withCan ? { withCan: true } : {}), ...(crossing ? { crossing: true } : {}) } });
        toast(`Moving ${movingText(out, size)} to the Recycle Bin${withCan ? ', and deleting its CAN data' : ''}. Jobs shows the progress.`);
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
            ${ev ? `<dt>Event</dt><dd>${h([words(ev.reason), ev.city, ev.street].filter(Boolean).join(' · '))}${ev.est_lat ? `<br><span class="mono small">${h(ev.est_lat)}, ${h(ev.est_lon)}</span>` : ''}</dd>` : ''}
            <dt>Cameras</dt><dd>${h(d.cameras.map((c) => CAM_NAME[c] || c).join(', '))}</dd>
            <dt>Size</dt><dd class="num">${size(d.bytes)} · ${count(d.fileCount, 'file')} · ${count(d.clipCount, 'clip')}</dd>
            <dt>Converted</dt><dd class="num">${d.encoded?.encoded ?? 0} of ${d.encoded?.clips ?? 0} clips ${h((d.encoded?.codecs || []).map((c) => CODEC_NAME[c] || c).join(', '))}</dd>
            <dt>Protected</dt><dd>${d.protected ? 'yes' : 'no'}</dd><dt>Folder</dt><dd class="mono small">${h(d.folderPath)}</dd></dl></div>
        <div class="row"><button class="btn go" type="button" value="play" data-i="play">${ico('play')}Play</button><button class="btn" type="button" data-i="protect">${ico(d.protected ? 'unlock' : 'lock')}${d.protected ? 'Unprotect' : 'Protect'}</button><button class="btn danger" type="button" data-i="trash"${d.protected ? ' disabled' : ''}>${ico('bin')}Move to Bin</button></div>
        <h3 class="sub-h">Files</h3>
        <div class="tblwrap"><table class="tbl stack"><thead><tr><th>File</th><th>Codec</th><th class="r">Size</th><th class="r">Download</th></tr></thead><tbody>
          ${d.files.map((x) => `<tr><td data-label="File" class="mono small wrap-any">${h(x.rel.split('/').pop())}</td><td data-label="Codec">${'codec' in x ? (x.codec ? pill(CODEC_NAME[x.codec] || x.codec, x.codec === 'h264' ? '' : 'mag') : '<span class="faint">checking</span>') : '<span class="faint">asset</span>'}</td><td data-label="Size" class="r num">${size(x.size)}</td><td class="r"><a class="btn icon ghost" href="/api/media?path=${encodeURIComponent(x.path)}" download aria-label="Download ${h(x.rel.split('/').pop())}">${ico('download')}</a></td></tr>`).join('')}
        </tbody></table></div>`, {
        onOpen(form, dlg) {
          form.querySelector('[data-i="play"]').onclick = () => { dlg.close(); play(r); };
          form.querySelector('[data-i="protect"]').onclick = () => { dlg.close(); protect([r.id], !d.protected); };
          form.querySelector('[data-i="trash"]').onclick = () => { dlg.close(); trash([r.id]); };
        }
      });
    }

    // ---------- filters ----------
    onSegs(el, 'cat', (c) => { f.cat = c; local.set('ft.cat', c); loadDays(); loadRecs(); loadHours(); });
    onSegs(el, 'conv', (c) => { f.conv = c; local.set('ft.conv', c); drawTracks(); });
    $('#ft-prot').onchange = (e) => { f.prot = e.target.value; loadDays(); loadRecs(); loadHours(); };
    $('#ft-q').addEventListener('input', debounce((e) => { f.q = e.target.value; f.cur = 0; drawTracks(); }, 120));
    $('#ft-scan').onclick = (e) => act(e.currentTarget, async () => { await api(`/api/vehicles/${encodeURIComponent(v.id)}/scan`, { body: {} }); toast('Refreshing the inventory. Jobs shows the progress.'); });
    $('#ft-index').onclick = (e) => followIndex(e.currentTarget, true);
    followIndex($('#ft-index'), false);

    await Promise.all([loadDays(), loadRecs(), loadHours()]);

    const row = (i) => $(`#ft-tracks li[data-i="${i}"]`);
    function move(i) {
      if (!shown.length) return;
      row(f.cur)?.classList.remove('cur');
      f.cur = Math.max(0, Math.min(shown.length - 1, i));
      const r = row(f.cur);
      r?.classList.add('cur');
      r?.scrollIntoView({ block: 'nearest' });
      r?.querySelector('.tk-play')?.focus({ preventScroll: true });
    }
    return {
      unmount() { alive = false; offHours(); usb.destroy(); },
      onTopics(t) {
        if (t.includes('inventory')) usb.refresh();
        if (t.includes('inventory') || t.includes('bin')) { loadDays(true); loadRecs(true); loadHours(true); }
      },
      keys: [['j / k', 'Next / previous track or hour'], ['Enter', 'Play it'], ['x', 'Select the track'], ['p', 'Protect / unprotect'], ['Delete', 'Move to the Recycle Bin'], ['i', 'Track details'], ['/', 'Search']],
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
        const r = shown[f.cur];
        switch (e.key) {
          case 'j': case 'ArrowDown': move(f.cur + 1); return true;
          case 'k': case 'ArrowUp': move(f.cur - 1); return true;
          case 'Enter': if (r && !e.target.closest?.('button, a')) { play(r); return true; } return false;
          case 'x': if (r) { if (f.sel.has(r.id)) f.sel.delete(r.id); else f.sel.add(r.id); drawTracks(); } return true;
          case 'p': if (r) protect(f.sel.size ? [...f.sel] : [r.id], f.sel.size ? true : !r.protected); return true;
          case 'Delete': case 'Backspace': if (r) trash(f.sel.size ? [...f.sel] : [r.id]); return true;
          case 'i': if (r) info(r); return true;
          case '/': $('#ft-q').focus(); return true;
          case 'Escape': if (f.sel.size) { f.sel.clear(); drawTracks(); return true; } return false;
          default: return false;
        }
      }
    };
  }
};
