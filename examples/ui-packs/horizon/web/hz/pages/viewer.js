// Viewer: a full-bleed heads-up display. The main camera fills the stage with the
// car's telemetry drawn over it (speed, gear, blinkers, Autopilot, brake, wheel);
// the other cameras ride along as picture-in-picture tiles you tap to swap in.
import { h, ico, api, send, app, car, pickCar, toast, local, ok, dayName, mmss, wall, count, clockPref, CAMS, CAM_NAME, CAM_TAG } from '../core.js';
import { load as loadTel, route as telRoute, at as telAt, rate as telRate } from '../telemetry.js';
import { createViewerMap } from '/web/viewerMap.js';
import { createExportPanel } from '/web/exportPanel.js';
import { createScrubber, attachTimelineTip, timeAfter } from '/web/scrub.js';
import { createMoments } from '/web/moments.js';
import { attachViewerExtras, pauseWhenHidden } from '/web/viewerExtras.js';
import { eventText } from '/web/eventWords.js';
import { cannotPlay } from '/web/codecWords.js';
import { createLayoutSlots } from '/web/layouts.js';
import { syncTo, pastEnd, readyTogether, clipAhead, fileAnswers, shareAway, whenBack, whenSeen, biggest, skipEmpty } from '/web/camSync.js';
import { inOrder, clipOrder, indexOfKey, eventsOf, wholeDay, missingText, lateOf } from '/web/playlist.js';
import { addHoursCss, readHour, hourOf, hourLabel, hourButtonsHtml, wireHours, clipsOfHour, recordingsOf, sameMoment } from '/web/dayHours.js';
import '/web/units.js';

// mph or km/h: the one choice of every page (web/units.js); the car data under the
// cameras shows °F with mph and °C with km/h. This Viewer's own older choice counts until one is made.
const UNITS = globalThis.SentryUnits;
const savedUnits = () => { const u = local.get('vw.units', null); return u === 'kmh' ? true : u === 'mph' ? false : undefined; };

const FILE_RE = /(\d{4}-\d{2}-\d{2}_\d{2}-\d{2}-\d{2})-([a-z0-9_]+)\.mp4$/i;
const SPEEDS = [0.25, 0.5, 1, 1.5, 2, 4];
const NOMINAL = 60;
const PIP_ORDER = ['left_pillar', 'right_pillar', 'left_repeater', 'right_repeater', 'back', 'front'];
const utc = (k) => {
  const m = /^(\d{4})-(\d{2})-(\d{2})[_ T](\d{2})[-:](\d{2})[-:](\d{2})/.exec(k || '');
  return m ? Date.UTC(+m[1], m[2] - 1, +m[3], +m[4], +m[5], +m[6]) : null;
};

function clipsOf(d) {
  const by = new Map();
  for (const f of d.files || []) {
    const m = FILE_RE.exec(f.rel);
    if (!m) continue;
    if (!by.has(m[1])) by.set(m[1], { key: m[1], at: utc(m[1]), files: {}, bytes: {}, codecs: {}, rec: d.id, cat: d.category, eventAt: utc(d.eventAt), len: null });
    by.get(m[1]).files[m[2].toLowerCase()] = f.path;
    by.get(m[1]).bytes[m[2].toLowerCase()] = f.size;
    by.get(m[1]).codecs[m[2].toLowerCase()] = f.codec || null;
    if (f.clockBack) by.get(m[1]).clockBack = true;
    if (f.lateS) by.get(m[1]).lateS = f.lateS;
  }
  return [...by.values()].sort(clipOrder);
}

// The car names some clips up to a minute late (lateS, told by the server): the times shown
// count from when the clip really began. Its key stays the name.
/** When the clip began (ms, as its `at`). */
const beganAt = (c) => c.at - (c.lateS || 0) * 1000;
/** The time of day t seconds into the clip. */
const clockOf = (c, t = 0) => { const at = timeAfter(c.key, t, c.lateS); return at ? wall(at) : wall(c.key); };

/** The days with footage right before and after one (dates: all of the car's), null at an end. */
const daysBeside = (dates, day) => {
  const all = (dates || []).filter((d) => /^\d{4}-\d{2}-\d{2}$/.test(d)).sort();
  return { prev: all.filter((d) => d < day).pop() || null, next: all.find((d) => d > day) || null };
};
/** The events with clips right before and after the recording `id` in its day's list, null at an end; null when it is no event itself. */
const eventsBeside = (list, id) => {
  const all = list.filter((r) => r.eventAt && (r.id === id || r.clipCount !== 0)).sort((a, b) => String(a.startKey).localeCompare(String(b.startKey)));
  const i = all.findIndex((r) => r.id === id);
  return i < 0 ? null : { prev: all[i - 1] || null, next: all[i + 1] || null };
};
/** Whether the car's footage was never looked through yet (its share answers: else that is what to say). */
const firstScan = (v) => Boolean(v) && v.inventory === null && !v.scanError && v.share?.healthy !== false;
const FIRST_SCAN = 'Looking through the footage for the first time. This can take a few minutes; it shows up here by itself.';

export default {
  async mount(el, { params, go, status }) {
    const v = car();
    if (!v) {
      el.innerHTML = `<section class="panel hud"><div class="blank">${ico('viewer', 'i big')}<p>Add a vehicle to play its footage.</p><a class="btn go" href="#/settings/vehicles?add=1">${ico('plus')}Add a vehicle</a></div></section>`;
      return {};
    }
    const st = {
      main: local.get('vw.main', 'front'),
      grid: local.get('vw.grid', false),
      solo: local.get('vw.solo', false), // one camera: only the large one is loaded (never with the grid)
      hud: local.get('vw.hud', true),
      units: UNITS.adopt(savedUnits()) ? 'kmh' : 'mph',
      speed: local.get('vw.speed', 1),
      clips: [],
      i: 0,
      playing: false,
      tel: null,
      fps: 36
    };
    let alive = true;
    let raf = 0;
    let loadSeq = 0;
    let scrub = false;
    // while the timeline is dragged: the clip and time under the pointer
    // (previews show it; another clip only loads when the drag ends)
    let scrubTo = null;
    let scrubFrom = null; // where the video was when the drag began
    const scrubber = createScrubber();
    // a day by its hours (web/dayHours.js): the day open (null: one recording), the server's
    // answer about its hours, and the hour shown (null: the whole day)
    let openDay = null;
    let hoursNow = null;
    let hour = readHour(params.get('hour'));
    let shownDay = null; // the day of what is open, also of one recording
    let dates = null; // the days with footage, once known
    let momentsDay = null; // the day the Moments list is of
    if (st.grid) st.solo = false;
    addHoursCss();

    el.innerHTML = `
      <section class="vw" id="vw">
        <div class="vw-stage${st.grid ? ' all' : ''}${st.solo ? ' solo' : ''}${st.hud ? '' : ' nohud'}" id="vw-stage" data-main="${h(st.main)}">
          ${CAMS.map((c) => `<figure class="cam${c === st.main ? ' main' : ''}" data-cam="${c}" style="--o:${PIP_ORDER.indexOf(c)}">
            <video muted playsinline webkit-playsinline preload="auto" disablepictureinpicture disableremoteplayback aria-label="${h(CAM_NAME[c])} camera"></video>
            <figcaption><b>${CAM_TAG[c]}</b><span>${h(CAM_NAME[c])}</span></figcaption>
            <span class="cam-none" hidden>No ${h(CAM_NAME[c])} video</span>
            <button class="cam-swap" type="button" aria-label="Show the ${h(CAM_NAME[c])} camera large"><span class="sr-only">Swap</span></button>
          </figure>`).join('')}
          <div class="hud-layer" id="vw-hud" aria-hidden="true">
            <div class="hud-tl"><span class="hud-clock num" id="h-clock">--:--:--</span><span class="hud-tag" id="h-tag"></span></div>
            <div class="hud-tr"><span class="hud-cam" id="h-cam"></span><span class="hud-gps num" id="h-gps"></span></div>
            <div class="hud-center">
              <span class="blink l" id="h-bl">${ico('arrow-l')}</span>
              <div class="speed"><b class="num" id="h-speed">--</b><span id="h-unit">${st.units === 'mph' ? 'MPH' : 'KM/H'}</span></div>
              <span class="blink r" id="h-br">${ico('arrow-r')}</span>
            </div>
            <div class="hud-low">
              <div class="gears" id="h-gear">${['P', 'R', 'N', 'D'].map((g) => `<i data-g="${g}">${g}</i>`).join('')}</div>
              <span class="ap" id="h-ap">${ico('wheel')}<em id="h-apt">AP off</em></span>
              <span class="brake" id="h-brake">BRAKE</span>
              <span class="steer" id="h-steer">${ico('wheel')}<em class="num" id="h-steert">0°</em></span>
              <span class="pedal"><i id="h-pedal"></i></span>
            </div>
          </div>
          <div class="vw-msg" id="vw-msg" role="status" hidden></div>
        </div>
        <div class="vw-bar hud cyan">
          <div class="vw-hours" id="vw-hours" hidden></div>
          <div class="tl" id="vw-tl" role="slider" tabindex="0" aria-label="Position in the playlist" aria-valuemin="0" aria-valuemax="100" aria-valuenow="0">
            <canvas class="tl-spd" id="vw-spd" aria-hidden="true"></canvas><span class="tl-max num" id="vw-spdmax" hidden></span>
            <div class="tl-clips" id="vw-tlc"></div><div class="tl-xr" id="vw-xr" hidden title="The export's start to end"></div><div class="tl-head" id="vw-tlh"></div>
          </div>
          <div class="transport">
            <div class="tp-l">
              <button class="btn icon" type="button" id="vw-prev" aria-label="Previous clip (p)">${ico('prev')}</button>
              <button class="btn icon" type="button" id="vw-back" aria-label="One frame back ( , )">${ico('step-b')}</button>
              <button class="btn icon play" type="button" id="vw-play" aria-label="Play (Space)">${ico('play')}</button>
              <button class="btn icon" type="button" id="vw-fwd" aria-label="One frame forward ( . )">${ico('step-f')}</button>
              <button class="btn icon" type="button" id="vw-next" aria-label="Next clip (n)">${ico('next')}</button>
            </div>
            <div class="tp-time num" id="vw-time">0:00 / 0:00</div>
            <div class="tp-r">
              <label class="sr-only" for="vw-speed">Playback speed</label>
              <select class="in" id="vw-speed">${SPEEDS.map((s) => `<option value="${s}"${s === st.speed ? ' selected' : ''}>${s}×</option>`).join('')}</select>
              <button class="btn sm" type="button" id="vw-units" aria-label="Speed units (u)">${st.units === 'mph' ? 'mph' : 'km/h'}</button>
              <button class="btn icon" type="button" id="vw-hudb" aria-pressed="${st.hud}" aria-label="Heads-up display (h)">${ico('hud')}</button>
              <button class="btn icon" type="button" id="vw-gridb" aria-pressed="${st.grid}" aria-label="All six cameras (0)">${ico('grid')}</button>
              <button class="btn sm" type="button" id="vw-solob" aria-pressed="${st.solo}" title="Load and play only the large camera: about a sixth of the data, for a slow connection">One camera</button>
              <button class="btn sm" type="button" id="vw-export" aria-label="Export a video (e)">${ico('download')}Export</button>
              <button class="btn icon" type="button" id="vw-full" aria-label="Fullscreen (f)">${ico('full')}</button>
            </div>
          </div>
          <div class="camrow" role="group" aria-label="Main camera">${CAMS.map((c, k) => `<button class="btn sm" type="button" data-pick="${c}" aria-pressed="${c === st.main}">${h(CAM_NAME[c])} <kbd>${k + 1}</kbd></button>`).join('')}</div>
        </div>
        <aside class="vw-side">
          <section class="panel hud"><div class="ph"><h2>${ico('film')}Now playing</h2></div>
            <p class="chrome vw-title" id="vw-title">Loading…</p><p class="small dim" id="vw-sub"></p>
            <a class="btn sm vw-infootage" id="vw-infootage" href="#/footage" title="The recording being watched, in Footage: protect it or delete it there">${ico('film')}Show in Footage</a>
            <label class="fld">Recording<select class="in" id="vw-pick"></select></label>
            <div class="vw-nav" id="vw-days"><button class="btn sm" type="button" data-to="prev" disabled>${ico('chev-l')}Previous day</button><button class="btn sm" type="button" data-to="next" disabled>Next day${ico('chev-r')}</button></div>
            <div class="vw-nav" id="vw-events" hidden></div>
            <ol class="cliplist" id="vw-clips" aria-label="Clips"></ol>
          </section>
          <section class="panel hud"><div class="ph"><h2>${ico('warn')}Moments</h2></div><div id="vw-moments"></div></section>
          <section class="panel hud vw-mappanel"><div class="ph"><h2>${ico('map')}Map</h2></div><div class="vw-map" id="vw-map" role="region" aria-label="Map of the drive"></div></section>
          <section class="panel hud"><div class="ph"><h2>${ico('hud')}Telemetry</h2></div><dl class="kv" id="vw-kv"></dl><p class="small faint" id="vw-tnote"></p></section>
        </aside>
      </section>`;
    const $ = (s) => el.querySelector(s);
    const stage = $('#vw-stage');
    const tiles = Object.fromEntries([...stage.querySelectorAll('.cam')].map((f) => [f.dataset.cam, { fig: f, video: f.querySelector('video') }]));
    // the drive on a map: Horizon's cyan for driving yourself, its green for Autopilot
    const map = createViewerMap($('#vw-map'), {
      dark: true, colors: { manual: '#3df0ff', autopilot: '#5dffb0' },
      clock: (hms) => wall(hms),
      lateOf: (key, x) => lateAt(key, x),
      // search by place: a clip found there opens at that moment
      onPlaceClip: (x) => {
        if (x.vehicle !== v.id) pickCar(x.vehicle);
        go(`#/viewer?day=${encodeURIComponent(x.day)}&at=${encodeURIComponent(`${x.clip}~${x.second}`)}&autoplay=0`);
      }
    });
    const mapSeen = whenSeen($('#vw-map')); // (the day's line is only read once the map is in sight)
    // Export: mark a start and an end, see the clips, render one video on the server
    // the export's stretch on the timeline, and the clip the list last followed
    let xrange = null;
    let followed = -1;
    const ahead = clipAhead();
    const xp = createExportPanel({
      vehicleId: () => v.id,
      clips: () => st.clips.map((c) => ({ key: c.key, files: c.files, len: lenOf(c), cat: c.cat, clockBack: c.clockBack, lateS: c.lateS })),
      position: () => ({ index: st.i, t: master()?.currentTime || 0 }),
      units: () => (st.units === 'mph' ? 'mph' : 'kmh'),
      toast,
      // "Go to" shows that moment, paused, so the frame can be checked
      seek: ({ index, t }) => {
        if (!st.clips[index]) return;
        const at = Math.max(0, Math.min(lenOf(st.clips[index]) - 0.05, t));
        pause(); // (really paused: open() alone keeps a playing clip running)
        if (index === st.i) seek(at); else open(index, at, false);
      },
      // the export's stretch, drawn on the timeline
      onRange: (r) => { xrange = r; drawRange(); }
    });
    $('#vw-export').onclick = () => xp.toggle();
    // Find moments: the day's hard braking, swerves and top speeds; picking
    // one plays it from a few seconds before
    const moments = createMoments($('#vw-moments'), {
      clock: (hms) => wall(hms),
      speedUnit: () => (st.units === 'mph' ? 'mph' : 'kmh'),
      lateOf: (key, x) => lateAt(key, x),
      onPick: (m) => {
        const i = indexOfKey(st.clips, m.clip);
        const t = Math.max(0, m.second - 3);
        if (i >= 0) playFrom(i, t);
        // (the moments are the whole day's: one of another hour opens that hour)
        else if (openDay && hour !== null) { showHour(hourOf(m.clip)?.day === openDay ? hourOf(m.clip).hour : null, { key: m.clip, t }); stageInSight(); }
        // (one recording is open: the day opens at that moment, and Back returns to it)
        else if (!openDay && momentsDay) go(`#/viewer?day=${encodeURIComponent(momentsDay)}&at=${encodeURIComponent(`${m.clip}~${m.second}`)}`);
      },
      now: () => { const c = st.clips[st.i]; const m = master(); return c && m ? { clip: c.key, second: m.currentTime } : null; },
      openAt: (x) => go(`#/viewer?day=${encodeURIComponent(x.day)}&at=${encodeURIComponent(`${x.clip}~${x.second}`)}&autoplay=0`)
    });
    // pop out, resume, zoom a still, frame by frame on phones (web/viewerExtras.js)
    const extras = attachViewerExtras({
      carData: true, // the car-data bar: Horizon is the only interface with it
      stage: $('#vw-stage'), videos: () => active(), main: () => master(), buttons: $('#vw-export').parentElement, step,
      where: () => { const c = st.clips[st.i]; const m = master(); return c && m ? { vehicle: v.id, day: c.key.slice(0, 10), clip: c.key, second: m.currentTime, lateS: c.lateS } : null; },
      resumeTo: (pos) => go(`#/viewer?day=${encodeURIComponent(pos.day)}&at=${encodeURIComponent(`${pos.clip}~${pos.second}`)}&autoplay=0`),
      // (opened on a day, it asks only for a spot of that day; opened at a moment, not at all)
      clock: (hms) => wall(hms),
      offerResume: ['at', 'rec', 'hour', 'export'].some((k) => params.get(k)) ? false : params.get('day') || true
    });
    // three saved camera layouts (web/layouts.js)
    const slots = createLayoutSlots($('#vw-export').parentElement, {
      key: 'horizon',
      get: () => ({ main: st.main, grid: st.grid, hud: st.hud, ...(st.solo ? { solo: true } : {}) }), // (saved before One camera: without it)
      apply: (l) => {
        if (!l.solo) setSolo(false);
        if (l.main && l.main !== st.main) setMain(l.main);
        setGrid(Boolean(l.grid));
        setHud(l.hud !== false);
        if (l.solo) setSolo(true);
      },
      describe: (l) => `${l.grid ? 'all cameras' : `${CAM_NAME[l.main] || 'Front'} ${l.solo ? 'only' : 'large'}`}${l.hud === false ? ', no heads-up display' : ''}`
    });

    // ---------- playlist ----------
    // (a whole day asks for every recording at once: the browser queues them, so each may wait)
    const detail = (id) => api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings/${encodeURIComponent(id)}`, { timeout: 120000 });
    // each recording's details are read once on this page: an hour widened to the day asks only for the rest
    const details = new Map();
    const detailOnce = async (id) => { if (!details.has(id)) details.set(id, await detail(id)); return details.get(id); };
    // the same clip in another list stays the same object: its length, speeds and route are known already
    const known = new Map();
    const keep = (c) => {
      const id = `${c.key}${c.clockBack ? ' again' : ''}`;
      const what = JSON.stringify([c.files, c.rec, c.cat, c.eventAt, c.events, c.keys, c.lateS]);
      if (known.get(id)?.what !== what) known.set(id, { c, what });
      return known.get(id).c;
    };
    /** How many seconds before its name the clip key began, for one of this list or read earlier on this page (x: a find, perhaps another car's). */
    const lateAt = (key, x) => (x?.vehicle && x.vehicle !== v.id ? 0 : lateOf(st.clips, key) || known.get(key)?.c.lateS || 0);
    /** When a recording began, as a time of day. */
    const recClock = (r) => { const late = lateAt(r.startKey); return late ? clockOf({ key: r.startKey, lateS: late }) : wall(r.start); };
    const hoursUrl = () => `/api/vehicles/${encodeURIComponent(v.id)}/hours?date=${encodeURIComponent(openDay)}`;
    /** The open day's clips of one hour, or all of them (with the end of a drive past midnight, not the start of one from the night before). */
    async function dayClips(at) {
      const listed = async () => { hoursNow = await api(hoursUrl(), { timeout: 120000 }); return recordingsOf(hoursNow, at); };
      const got = await wholeDay(hoursNow ? recordingsOf(hoursNow, at) : await listed(), (r) => detailOnce(r.id), listed);
      const { recs } = got;
      if (got.missing && alive) toast(missingText(got.missing, got.of), 'bad');
      const all = inOrder(recs.flatMap(clipsOf));
      return { clips: clipsOfHour(all.filter((c) => c.key.slice(0, 10) >= openDay), openDay, at).map(keep), recs: recs.length, of: got.of, missing: got.missing };
    }
    const spanName = () => (hour === null ? 'Whole day' : hourLabel(hour, clockPref.h24));
    function drawSpan({ clips, recs, of, missing }) {
      $('#vw-title').textContent = spanName();
      $('#vw-sub').textContent = `${dayName(openDay, true)} · ${hour === null ? '' : `${count(clips.length, 'clip')} from `}${missing ? `${recs} of ${of} recordings` : count(recs, 'recording')} in order`;
      $('#h-tag').textContent = `${dayName(openDay)}${hour === null ? '' : ` · ${spanName()}`}`;
    }
    /** The day's recordings for the picker, as its hours know them. */
    function dayList() {
      const events = new Set((hoursNow?.hours || []).flatMap((x) => (x.events || []).map((e) => e.recording)));
      return (hoursNow?.recordings || []).map((r) => ({ ...r, eventAt: events.has(r.id) }));
    }
    async function build() {
      const recId = params.get('rec');
      let day = params.get('day');
      let list = [];
      if (recId) {
        hour = null; // (the hours are a day's)
        const d = await detailOnce(recId);
        shownDay = day = d.day;
        const all = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings?date=${encodeURIComponent(d.day)}&limit=500`);
        list = all.recordings;
        dates = all.dates || null;
        st.clips = inOrder(clipsOf(d));
        $('#vw-title').textContent = `${d.category} · ${recClock(d)}`;
        $('#vw-sub').textContent = `${dayName(d.day, true)}${d.event ? ` · ${[eventText(d.event, CAM_NAME), d.event.city, d.event.street].filter(Boolean).join(' · ')}` : ''}`;
      } else {
        if (!day) {
          // (the newest with clips: an event can hold only its own files)
          const latest = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings?limit=60`);
          day = (latest.recordings.find((r) => r.clipCount !== 0) || latest.recordings[0])?.day || latest.dates?.[0];
          dates = latest.dates || null;
        }
        if (!day) return { list: [], recId: null, day: null };
        openDay = shownDay = day;
        if (!dates) loadDates(day); // (beside the clips, which do not wait for it)
        const got = await dayClips(hour);
        st.clips = got.clips;
        list = dayList();
        drawSpan(got);
      }
      return { list, recId, day };
    }
    async function loadDates(day) {
      try {
        dates = (await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings?date=${encodeURIComponent(day)}&limit=1`)).dates || null;
        if (alive) drawDays();
      } catch { /* the two buttons stay off */ }
    }
    /** Previous day and Next day, off at the ends and until the days are known. */
    function drawDays() {
      const beside = dates && shownDay ? daysBeside(dates, shownDay) : {};
      for (const b of $('#vw-days').children) {
        const day = beside[b.dataset.to];
        b.disabled = !day;
        b.title = day ? dayName(day, true) : '';
        b.onclick = () => { if (day) go(`#/viewer?day=${encodeURIComponent(day)}`); };
      }
    }
    /** With an event open, the day's event before and after it. */
    function drawEvents(list, recId) {
      const box = $('#vw-events');
      const beside = recId ? eventsBeside(list, recId) : null;
      box.hidden = !beside;
      if (!beside) { box.innerHTML = ''; return; }
      box.innerHTML = [['prev', 'Previous', 'First'], ['next', 'Next', 'Last']].map(([k, to, end]) => {
        const r = beside[k];
        const text = h(r ? `${to} event ${wall(r.eventAt, false)}` : `${end} event of this day`);
        return `<button class="btn sm" type="button" data-to="${k}"${r ? '' : ' disabled'}>${k === 'prev' ? `${ico('chev-l')}${text}` : `${text}${ico('chev-r')}`}</button>`;
      }).join('');
      for (const b of box.children) b.onclick = () => { const r = beside[b.dataset.to]; if (r) go(`#/viewer?rec=${encodeURIComponent(r.id)}`); };
    }
    /** "Show in Footage" leads to the recording being watched, on its own day (a drive past midnight is listed the evening before).
     *  One opened by itself is named: an event can hold the same minute. */
    function drawLink() {
      const c = st.clips[st.i];
      const day = details.get(c?.rec)?.day || shownDay;
      $('#vw-infootage').setAttribute('href', day ? `#/footage?day=${encodeURIComponent(day)}${c ? `&at=${encodeURIComponent(c.key)}` : ''}${c && params.get('rec') ? `&rec=${encodeURIComponent(c.rec)}` : ''}` : '#/footage');
    }
    function drawPick({ list, recId, day }) {
      drawDays();
      drawEvents(list, recId);
      const sel = $('#vw-pick');
      sel.innerHTML = `${day ? `<option value="day:${h(day)}"${recId ? '' : ' selected'}>${h(spanName())} · ${h(dayName(day))}</option>` : ''}${list.slice().sort((a, b) => String(a.startKey).localeCompare(String(b.startKey))).map((r) => `<option value="${h(r.id)}"${r.id === recId ? ' selected' : ''}>${r.day && r.day !== day ? `${h(dayName(r.day))} ` : ''}${h(recClock(r))} · ${h(r.category)}${r.eventAt ? ' · event' : ''}</option>`).join('')}`;
      sel.onchange = () => go(sel.value.startsWith('day:') ? `#/viewer?day=${encodeURIComponent(sel.value.slice(4))}` : `#/viewer?rec=${encodeURIComponent(sel.value)}`);
    }

    // ---------- timeline ----------
    // a clip's length: its video's once played, else the speed index's (one
    // reading a second), else a minute; never one clip's length for all
    // (a short first clip made every block short until each was played)
    const lenOf = (c) => (ok(c?.len) && c.len > 0 ? c.len : Array.isArray(c?.spd) && c.spd.length ? c.spd.length : NOMINAL);
    const total = () => st.clips.reduce((n, c) => n + lenOf(c), 0);
    const offset = (i) => st.clips.slice(0, i).reduce((n, c) => n + lenOf(c), 0);
    // A whole day can hold hundreds of clips: with a gap between each, the
    // gaps alone outgrow the bar and every clip shrinks to nothing. Below
    // 6 px a clip the bar is drawn solid, without gaps.
    function denseBar() {
      const bar = $('#vw-tlc');
      bar.classList.toggle('dense', st.clips.length > (bar.clientWidth || 800) / 6);
    }
    function drawClips() {
      const T = total() || 1;
      denseBar();
      $('#vw-tlc').innerHTML = st.clips.map((c, i) => {
        let mark = '';
        const from = beganAt(c);
        for (const ev of eventsOf(c)) if (c.at && ev >= from && ev < from + lenOf(c) * 1000 + 30000) mark += `<i class="tl-ev" style="left:${Math.min(100, ((ev - from) / 1000 / lenOf(c)) * 100).toFixed(1)}%"></i>`;
        return `<span class="tl-c c-${h(c.cat)}${i === st.i ? ' on' : ''}" style="width:${((lenOf(c) / T) * 100).toFixed(3)}%">${mark}</span>`;
      }).join('');
      drawSpeed();
      drawRange();
      drawLink();
      $('#vw-clips').innerHTML = st.clips.map((c, i) => `<li><button type="button" class="clipbtn${i === st.i ? ' on' : ''}" data-clip="${i}"${i === st.i ? ' aria-current="true"' : ''}><span class="num faint">${String(i + 1).padStart(2, '0')}</span><b class="num">${h(clockOf(c))}</b><span class="pill ${c.cat === 'Sentry' ? 'org' : c.cat === 'Saved' ? 'grn' : 'cyan'}">${h(c.cat)}</span><span class="num faint small">${ok(c.len) ? mmss(c.len) : ''} · ${Object.keys(c.files).length} cams</span></button></li>`).join('');
    }
    // ---------- speed over the whole timeline ----------
    // one speed a second per clip (m/s, null where there is none) from the
    // front camera, as indexed by the server
    function drawSpeed() {
      const cv = $('#vw-spd');
      const w = cv.clientWidth;
      const hgt = cv.clientHeight;
      if (!w || !hgt) return;
      const dpr = window.devicePixelRatio || 1;
      if (cv.width !== Math.round(w * dpr) || cv.height !== Math.round(hgt * dpr)) { cv.width = Math.round(w * dpr); cv.height = Math.round(hgt * dpr); }
      const g = cv.getContext('2d');
      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.clearRect(0, 0, w, hgt);
      let top = 0;
      for (const c of st.clips) for (const x of c.spd || []) if (x > top) top = x;
      const f = st.units === 'mph' ? 2.23694 : 3.6;
      const lab = $('#vw-spdmax');
      lab.hidden = !(top > 0);
      if (!(top > 0)) return;
      lab.textContent = `top ${Math.round(top * f)} ${st.units === 'mph' ? 'mph' : 'km/h'}`;
      const T = total() || 1;
      const scale = Math.max(top, 5);
      let acc = 0;
      g.lineWidth = 1.5;
      g.strokeStyle = '#ff4fd8';
      g.fillStyle = 'rgba(255, 79, 216, 0.22)';
      for (const c of st.clips) {
        const len = lenOf(c);
        const sp = c.spd;
        if (sp?.length) {
          const x0 = (acc / T) * w;
          const per = (len / T) * w / Math.max(len, sp.length);
          let run = [];
          const flush = () => {
            if (run.length > 1) {
              g.beginPath();
              g.moveTo(run[0][0], hgt);
              for (const [x, y] of run) g.lineTo(x, y);
              g.lineTo(run[run.length - 1][0], hgt);
              g.closePath();
              g.fill();
              g.beginPath();
              run.forEach(([x, y], k) => (k ? g.lineTo(x, y) : g.moveTo(x, y)));
              g.stroke();
            }
            run = [];
          };
          sp.forEach((x, k) => {
            if (!ok(x)) { flush(); return; }
            run.push([x0 + (k + 0.5) * per, hgt - 1 - (Math.abs(x) / scale) * (hgt - 3)]);
          });
          flush();
        }
        acc += len;
      }
    }
    async function loadSpeeds() {
      // the server's index first (a day in one request), then any clip it has not reached
      // (for this list: one of another hour asks for what it lacks itself)
      const list = st.clips;
      const lacking = () => list.filter((c) => c.files.front && c.spd === undefined);
      const current = () => alive && st.clips === list;
      for (const day of new Set(lacking().map((c) => String(c.key).slice(0, 10)))) {
        try {
          const { speeds } = await api(`/api/vehicles/${encodeURIComponent(v.id)}/speeds?date=${encodeURIComponent(day)}`);
          for (const c of list) if (c.files.front && Object.prototype.hasOwnProperty.call(speeds || {}, c.files.front)) c.spd = speeds[c.files.front];
        } catch { /* read below */ }
        if (!current()) return;
      }
      drawClips();
      drawTime();
      const todo = lacking();
      for (let k = 0; k < todo.length && current(); k += 6) {
        const part = todo.slice(k, k + 6);
        try {
          const { speeds } = await send('/api/telemetry/speeds', JSON.stringify({ paths: part.map((c) => c.files.front) }), { 'Content-Type': 'application/json' });
          part.forEach((c, j) => { c.spd = Array.isArray(speeds?.[j]) ? speeds[j] : null; });
        } catch {
          return;
        }
        if (current()) { drawClips(); drawTime(); }
      }
    }
    const spdSize = new ResizeObserver(() => { denseBar(); drawSpeed(); });
    spdSize.observe($('#vw-tl'));

    $('#vw-clips').addEventListener('click', (e) => {
      const b = e.target.closest('[data-clip]');
      if (b) { open(Number(b.dataset.clip), 0, st.playing); stageInSight(); }
    });
    /** Play from a second of a clip (a moment picked), also when the video stood still. */
    function playFrom(i, t) {
      if (i === st.i && pendingAt === null && !master()?.error) {
        seek(t);
        if (!st.playing) play();
      } else open(i, t, true);
      stageInSight();
    }
    /** On a phone the lists are below the cameras: what was picked there comes into view. Nothing moves when it is in view. */
    function stageInSight() {
      if (document.fullscreenElement || document.pictureInPictureElement || $('#vw').classList.contains('theater')) return;
      stage.scrollIntoView({ block: 'nearest' }); // (the bars on top are its scroll-margin, app.css)
    }
    function drawTime() {
      const m = master();
      const i = scrubTo ? scrubTo.i : st.i;
      const t = scrubTo ? scrubTo.off : m ? here() : 0;
      const T = total() || 1;
      const pos = offset(i) + t;
      $('#vw-tlh').style.transform = `translateX(${(Math.min(1, pos / T) * $('#vw-tl').clientWidth).toFixed(1)}px)`;
      $('#vw-tl').setAttribute('aria-valuenow', String(Math.round((pos / T) * 100)));
      $('#vw-tl').setAttribute('aria-valuetext', `${mmss(pos)} of ${mmss(T)}`);
      const c = st.clips[i];
      // the time of day first (what the export panel speaks in), then the place in the clip
      const clock = c?.at ? clockOf(c, t) : '';
      $('#vw-time').textContent = `${clock ? `${clock} · ` : ''}${mmss(t)} / ${mmss(lenOf(c))} · clip ${i + 1}/${st.clips.length}`;
      if (clock) $('#h-clock').textContent = clock;
      followList();
    }
    // the clip list keeps the playing clip in view, once each time it changes,
    // so it can still be scrolled freely
    function followList() {
      if (st.i === followed) return;
      const list = $('#vw-clips');
      const li = list.children[st.i];
      if (!li) return;
      followed = st.i;
      const lr = list.getBoundingClientRect();
      const r = li.getBoundingClientRect();
      if (r.top < lr.top || r.bottom > lr.bottom) list.scrollTop += r.top - lr.top - (list.clientHeight - r.height) / 2;
    }
    function drawRange() {
      const bar = $('#vw-xr');
      const T = total() || 0;
      if (!xrange || !T) { bar.hidden = true; return; }
      const at = (p) => Math.min(1, Math.max(0, (offset(p.index) + p.t) / T)) * 100;
      const a = at(xrange.start);
      bar.style.left = `${a.toFixed(3)}%`;
      bar.style.width = `${Math.max(0, at(xrange.end) - a).toFixed(3)}%`;
      bar.hidden = false;
    }
    function seekAll(sec) {
      let acc = 0;
      for (let i = 0; i < st.clips.length; i++) {
        const d = lenOf(st.clips[i]);
        if (sec < acc + d || i === st.clips.length - 1) {
          const off = Math.max(0, Math.min(d - 0.05, sec - acc));
          if (i === st.i) seek(off); else open(i, off, st.playing);
          return;
        }
        acc += d;
      }
    }
    const tl = $('#vw-tl');
    const posAt = (e) => {
      const r = tl.getBoundingClientRect();
      return Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * total();
    };
    // dragging: previews of the second under the pointer at once, the real
    // seek one at a time within the loaded clip, another clip on letting go
    function scrubAt(sec) {
      let acc = 0;
      let i = st.clips.length - 1;
      for (let k = 0; k < st.clips.length; k++) {
        if (sec < acc + lenOf(st.clips[k]) || k === st.clips.length - 1) { i = k; break; }
        acc += lenOf(st.clips[k]);
      }
      const off = Math.max(0, Math.min(lenOf(st.clips[i]) - 0.05, sec - acc));
      scrubTo = { i, off };
      const c = st.clips[i];
      scrubber.show(pics(c), off);
      if (i === st.i) {
        if (scrubFrom) scrubFrom.moved = true;
        scrubber.seek(active(), off);
      }
      frame();
    }
    function scrubEnd() {
      if (!scrub) return;
      scrub = false;
      const to = scrubTo;
      scrubTo = null;
      if (to && to.i === st.i) seek(to.off); else if (to) open(to.i, to.off, st.playing);
      scrubber.release(CAMS.map((k) => tiles[k].video));
    }
    // the browser took the touch over (a swipe up or down scrolls the page): the video goes back
    // to where it was, and no other clip opens
    function scrubCancel() {
      if (!scrub) return;
      scrub = false;
      scrubTo = null;
      if (scrubFrom?.moved && scrubFrom.c === st.clips[st.i]) seek(scrubFrom.t);
      scrubber.release(CAMS.map((k) => tiles[k].video));
      frame();
    }
    tl.addEventListener('pointerdown', (e) => {
      scrub = true;
      scrubFrom = { c: st.clips[st.i], t: here(), moved: false };
      tl.setPointerCapture(e.pointerId);
      scrubAt(posAt(e));
    });
    tl.addEventListener('pointermove', (e) => { if (scrub) scrubAt(posAt(e)); });
    tl.addEventListener('pointerup', scrubEnd);
    tl.addEventListener('pointercancel', scrubCancel);
    // the frame and time under the pointer, above the bar (hover with a
    // mouse, while dragging on a phone)
    const tip = attachTimelineTip(tl, (x) => {
      const r = tl.getBoundingClientRect();
      const sec = Math.max(0, Math.min(1, (x - r.left) / r.width)) * total();
      let acc = 0;
      for (let k = 0; k < st.clips.length; k++) {
        const c = st.clips[k];
        const d = lenOf(c);
        if (sec < acc + d || k === st.clips.length - 1) {
          const off = Math.max(0, Math.min(d - 0.05, sec - acc));
          const src = c.files[biggest(c.files, st.main, CAMS)];
          return src ? { src, t: off, label: clockOf(c, off) } : null;
        }
        acc += d;
      }
      return null;
    });
    tl.addEventListener('keydown', (e) => {
      const m = master();
      if (!m || !['ArrowLeft', 'ArrowRight'].includes(e.key)) return;
      e.preventDefault();
      e.stopPropagation();
      seekAll(offset(st.i) + here() + (e.key === 'ArrowLeft' ? -5 : 5));
    });

    // ---------- video ----------
    const camsIn = (c) => CAMS.filter((x) => c?.files[x]);
    /** Whether a camera is in the browser's small window. */
    const popped = (x) => tiles[x].video === globalThis.document?.pictureInPictureElement;
    // One camera: the others are not loaded (each would be read, sent and decoded for nothing),
    // but for one in the small window, which would lose its picture.
    // A clip with `all` set needs every camera: its large one could not be played.
    const resting = new Set(); // the cameras of this clip that are not loaded
    const onlyOne = (c) => Boolean(st.solo && !c?.all);
    const camsFor = (c) => (onlyOne(c) ? camsIn(c).filter((x) => x === biggest(c.files, st.main, CAMS) || popped(x)) : camsIn(c));
    // the camera the others follow: the one in the small window (behind other tabs the browser may
    // stop those nobody sees), else the main one, else the front, else any;
    // a damaged file only when every camera's is
    function master() {
      const cams = camsIn(st.clips[st.i]).filter((x) => !resting.has(x));
      const good = cams.filter((x) => !tiles[x].video.error);
      const from = good.length ? good : cams;
      const k = from.find(popped) || [st.main, 'front'].find((x) => from.includes(x)) || from[0];
      return k ? tiles[k].video : null;
    }
    const active = () => camsIn(st.clips[st.i]).filter((c) => !resting.has(c)).map((c) => tiles[c].video);
    /** The cameras with what their previews are of (one not loaded has none). */
    const pics = (c) => { const cams = camsFor(c); return CAMS.map((k) => ({ video: tiles[k].video, src: cams.includes(k) ? c.files[k] : undefined })); };
    function say(text) {
      $('#vw-msg').hidden = !text;
      $('#vw-msg').innerHTML = text || '';
    }
    // A clip that cannot be opened while the playlist plays is skipped (a
    // damaged file: Tesla leaves one when the car powers down mid-clip), so
    // a whole day plays on. Three in a row stop it: then it is the browser
    // that cannot play the format, and the message says so.
    const MAX_SKIPS = 3;
    let skipped = 0;
    function skip(c, why) {
      if (st.i >= st.clips.length - 1 || skipped >= MAX_SKIPS) return false;
      skipped++;
      toast(`Skipped the clip at ${clockOf(c)}: ${why}`, 'bad');
      open(st.i + 1, 0, true);
      return true;
    }
    function cantPlay(err) {
      const c = st.clips[st.i];
      const cam = camsIn(c).find((k) => tiles[k].video === master());
      return `<span>${h(cannotPlay(c?.codecs?.[cam]))}<small class="tech"> (${h(err?.message || `code ${err?.code ?? '?'}`)})</small> Telemetry still shows.</span>`;
    }

    let pauses = 0; // a pause while a clip change waits for its cameras keeps it paused
    let pendingAt = null; // the second asked for while a clip loads (its videos still say 0)
    const here = () => pendingAt ?? master()?.currentTime ?? 0;
    let starting = false; // the clip being opened plays once it is there
    let waitBack = null; // waiting for a clip the server could not send
    // the next clip loads in this one's last seconds (camSync.clipAhead)
    function followNext(m) {
      const next = st.clips[st.i + 1];
      ahead.follow(m, () => {
        telAhead();
        return camsFor(next).map((k) => `/api/media?path=${encodeURIComponent(next.files[k])}`);
      });
    }
    /** The camera shown large: the chosen one, or while this clip has no file of it another it has. */
    const large = () => biggest(st.clips[st.i]?.files, st.main, CAMS);
    function showMain() {
      const c = large();
      for (const k of CAMS) {
        tiles[k].fig.classList.toggle('main', k === c);
        $(`[data-pick="${k}"]`).setAttribute('aria-pressed', String(k === c));
      }
      stage.setAttribute('data-main', c);
      stage.classList.toggle('solo', onlyOne(st.clips[st.i]));
      $('#h-cam').textContent = tiles[c].fig.querySelector('figcaption span').textContent;
    }
    // (a negative `at` counts from the clip's end)
    async function open(i, at = 0, autoplay = false) {
      if (i < 0 || i >= st.clips.length) return;
      waitBack?.();
      waitBack = null;
      const mine = ++loadSeq;
      const pausedBefore = pauses; // (a pause from here on keeps it paused)
      st.i = i;
      starting = autoplay;
      const c = st.clips[i];
      const guess = at < 0 ? lenOf(c) : null; // its length until the video tells
      if (at < 0) at = Math.max(0, guess + at);
      pendingAt = at;
      const load = camsFor(c);
      resting.clear();
      for (const k of CAMS) {
        const { fig, video } = tiles[k];
        const path = c.files[k];
        fig.classList.toggle('missing', !path);
        fig.classList.remove('err');
        fig.querySelector('.cam-none').hidden = Boolean(path);
        if (load.includes(k)) {
          const src = `/api/media?path=${encodeURIComponent(path)}`;
          // (a video that failed is loaded again, or it would stay failed)
          if (video.dataset.src !== src || video.error) { video.dataset.src = src; video.src = src; }
          video.playbackRate = st.speed;
        } else {
          if (path) resting.add(k);
          video.removeAttribute('src');
          delete video.dataset.src;
          video.load();
        }
      }
      showMain();
      drawClips();
      // scrub previews of this clip and its neighbours, ready before a drag
      scrubber.warm([c, st.clips[i + 1], st.clips[i - 1]].flatMap((x) => (!x ? [] : onlyOne(x) ? camsFor(x).map((k) => x.files[k]) : Object.values(x.files))));
      // a picture at once: the preview of this second until the videos show theirs
      scrubber.show(pics(c), at);
      say('<span class="spin" aria-hidden="true"></span><span>Loading the clip…</span>');
      let m = master();
      if (!m) {
        pendingAt = null;
        if (autoplay && skip(c, 'it has no video.')) return;
        starting = false;
        say('<b>This clip has no video.</b>');
        return;
      }
      const opened = (x) => new Promise((res) => {
        if (x.readyState >= 1 || x.error) { res(); return; }
        const done = () => { x.removeEventListener('loadedmetadata', done); x.removeEventListener('error', done); res(); };
        x.addEventListener('loadedmetadata', done);
        x.addEventListener('error', done);
        setTimeout(done, 10000);
      });
      // (a damaged file leaves the clip to the next camera: master() is then another one)
      for (let tried = null; tried !== m; m = master()) {
        tried = m;
        await opened(m);
        if (mine !== loadSeq || !alive) return;
      }
      loadTelemetry(c);
      if (m.error) {
        // a lost connection is not a damaged file: wait for it here
        const src = m.dataset.src;
        const readable = await fileAnswers(src);
        if (mine !== loadSeq || !alive) return;
        if (!readable) {
          say(shareAway(src) ? '<b>The footage share is away.</b><span>The server cannot reach it right now, so this clip cannot play. It opens by itself when the share is back.</span>'
            : '<b>The connection was lost.</b><span>The server could not send this clip. It opens by itself when the connection is back.</span>');
          setPlaying(false);
          waitBack = whenBack(src, () => { if (mine === loadSeq && alive) open(i, here(), autoplay && pauses === pausedBefore); });
          return;
        }
        if (load.length < camsIn(c).length) {
          // a camera that was not loaded may still have this minute
          c.all = true;
          open(i, here(), autoplay && pauses === pausedBefore);
          return;
        }
        pendingAt = null;
        if (autoplay && skip(c, 'the file is damaged or this browser cannot play it.')) return;
        say(cantPlay(m.error));
        setPlaying(false);
        return;
      }
      if (autoplay) skipped = 0;
      say('');
      at = here(); // (moved on while it loaded: there)
      pendingAt = null;
      if (ok(m.duration)) {
        if (guess !== null) at += m.duration - guess;
        at = Math.max(0, Math.min(m.duration - 0.01, at));
        c.len = m.duration;
        drawClips();
      }
      // (a camera already there is not sent a seek: even one to where it is
      // throws its decoded frames away, about half a second for six)
      for (const x of active()) {
        try { if (Math.abs(x.currentTime - at) > 0.01) x.currentTime = at; } catch { /* not seekable yet */ }
      }
      scrubber.release(CAMS.map((k) => tiles[k].video));
      drawTime();
      followNext(m);
      if (!autoplay) {
        setPlaying(false);
        readyTogether(active()).then(async () => {
          if (mine !== loadSeq) return;
          ahead.clear();
          // (opened at its start: past the empty green picture some clips begin with)
          await skipEmpty([master(), ...active()], { alive: () => alive && mine === loadSeq });
          if (alive && mine === loadSeq) frame();
        });
        return;
      }
      // every camera ready first, so they start as one
      await readyTogether(active());
      if (mine !== loadSeq || !alive || pauses !== pausedBefore) return;
      ahead.clear();
      if (master().error) stoppedMidway(master()); else play();
    }

    // Every camera stopped in the middle of the clip: it is opened again at that second, and waits
    // there while the connection or the share is away. Stopped there once more with the file
    // readable, it is damaged from there on: the next clip, never the same second over and over.
    let stoppedAt = null;
    async function stoppedMidway(m) {
      const c = st.clips[st.i];
      const at = m.currentTime || 0;
      const again = stoppedAt?.c === c && Math.abs(at - stoppedAt.at) < 1;
      const [mine, paused] = [loadSeq, pauses];
      setPlaying(false);
      if (again && await fileAnswers(m.dataset.src)) {
        if (mine !== loadSeq || !alive || pauses !== paused) return;
        // (a camera that was not loaded can lead on from there)
        if (resting.size) { c.all = true; open(st.i, at, true); return; }
        if (!skip(c, 'the file is damaged from there on.')) say('<b>This clip can\'t be played further.</b><span>The file is damaged from here on.</span>');
        return;
      }
      if (mine !== loadSeq || !alive || pauses !== paused) return;
      stoppedAt = { c, at };
      open(st.i, at, true);
    }

    function setPlaying(on) {
      st.playing = on;
      starting = false;
      $('#vw-play').innerHTML = ico(on ? 'pause' : 'play');
      $('#vw-play').setAttribute('aria-label', on ? 'Pause (Space)' : 'Play (Space)');
      stage.classList.toggle('playing', on);
      window.HorizonSky?.hold('video', on);
      cancelAnimationFrame(raf);
      if (on) raf = requestAnimationFrame(tick); else frame();
      status(`${on ? '▶' : 'Ⅱ'} clip ${st.i + 1}/${st.clips.length}`);
    }
    async function play() {
      const vids = active();
      const m = master();
      if (!vids.length || !m) return;
      if (m.error) { open(st.i, here(), true); return; } // (loaded again: the connection may be back)
      if (ok(m.duration) && m.currentTime >= m.duration - 0.05) {
        if (st.i < st.clips.length - 1) { open(st.i + 1, 0, true); return; }
        vids.forEach((x) => { x.currentTime = 0; });
      }
      setPlaying(true);
      await Promise.all(vids.filter((x) => !pastEnd(m, x)).map((x) => x.play().catch(() => null)));
      const now = master(); // (another camera when that one failed)
      if (now?.paused && now.error) { setPlaying(false); say(cantPlay(now.error)); }
    }
    function pause() {
      pauses++;
      active().forEach((x) => x.pause());
      const m = master();
      if (m) for (const x of active()) if (x !== m && Math.abs(x.currentTime - m.currentTime) > 0.02) x.currentTime = m.currentTime;
      setPlaying(false);
    }
    const toggle = () => (st.playing ? pause() : play());
    function seek(t) {
      const m = master();
      if (!m) return;
      const d = ok(m.duration) ? m.duration : lenOf(st.clips[st.i]);
      const target = Math.max(0, Math.min(d - 0.01, t));
      if (pendingAt !== null) { pendingAt = target; frame(); return; } // (still loading: it opens there)
      for (const x of active()) {
        try { x.currentTime = target; } catch { /* not seekable */ }
      }
      frame();
    }
    function step(dir) {
      pause();
      const m = master();
      if (!m) return;
      const one = 1 / (st.fps || 30);
      const d = m.error ? 0 : ok(m.duration) ? m.duration : lenOf(st.clips[st.i]);
      const t = here();
      // past the last frame the next clip, before the first one the clip before
      if (dir > 0 && t >= d - one - 0.002 && st.i < st.clips.length - 1) open(st.i + 1, 0);
      else if (dir < 0 && t < one - 0.002 && st.i > 0) open(st.i - 1, -one / 2);
      else seek(t + dir * one);
    }
    function setSpeed(s) {
      st.speed = s;
      local.set('vw.speed', s);
      active().forEach((x) => { x.playbackRate = s; });
      $('#vw-speed').value = String(s);
    }
    function tick() {
      if (!alive) return;
      const m = master();
      if (m && st.playing) {
        // (every camera: another one leads while it plays; one that fails while its clip opens is that one's to handle)
        if (m.error && pendingAt === null) { stoppedMidway(m); return; }
        for (const x of active()) {
          if (x === m || x.seeking || x.readyState < 2 || x.error) continue;
          syncTo(m, x, st.speed);
          // (an ended one would start again from its first picture)
          if (x.paused && !m.paused && !x.ended) x.play().catch(() => {});
        }
        if (m.ended || (ok(m.duration) && m.currentTime >= m.duration - 0.03 && m.paused)) { clipOver(); return; }
      }
      frame();
      if (st.playing) raf = requestAnimationFrame(tick);
    }
    function clipOver() {
      cancelAnimationFrame(raf); // (the next clip starts it again)
      if (st.i < st.clips.length - 1) open(st.i + 1, 0, true); else setPlaying(false);
    }
    // A page behind other tabs has no frames, so tick() rests while a popped out camera plays on: there
    // its own `ended` leads to the next clip. (Once a clip: the one that opens is not at its end.)
    // With no camera popped out nobody watches: it goes on when the page is shown again.
    function onEnded(x) {
      if (document.hidden && !document.pictureInPictureElement) return;
      if (st.playing && pendingAt === null && x === master() && x.ended) clipOver();
    }

    // Paused in the small window, or by closing it: the page pauses with it. (Its own pause() has set
    // st.playing already, and a clip that ended or failed is handled elsewhere.
    // Some browsers stop just short of the end: tick() goes on from there.)
    function onPaused(x) {
      if (ok(x.duration) && x.currentTime >= x.duration - 0.03) return;
      if (alive && st.playing && pendingAt === null && x === master() && x.paused && !x.ended && !x.error) pause();
    }
    // Played in the small window: every camera plays, not only that one.
    function onPlayed(x) {
      if (alive && !st.playing && !starting && pendingAt === null && !x.paused && x === document.pictureInPictureElement) play();
    }
    function frame() {
      drawTime();
      drawHud();
    }

    // ---------- the heads-up display ----------
    const routed = new Set(); // the clips whose route the map has
    /** The next clip's records, asked for before it starts (telemetry.js remembers them): its speed and gear are there at once. */
    function telAhead() {
      const next = st.clips[st.i + 1];
      const path = next && (next.files.front || Object.values(next.files)[0]);
      if (path) loadTel(path).catch(() => {}); // (one that fails is asked for again when its clip opens)
    }
    async function loadTelemetry(c) {
      const path = c.files.front || Object.values(c.files)[0];
      st.tel = null;
      $('#vw-tnote').textContent = 'Reading telemetry…';
      let failed = false;
      const tel = await loadTel(path).catch(() => { failed = true; return null; });
      if (st.clips[st.i] !== c || !alive) return;
      st.tel = tel;
      st.fps = telRate(tel) || 36;
      $('#vw-tnote').textContent = tel ? `${tel.r.length} telemetry records · ${st.fps.toFixed(1)} per second` : failed ? 'The telemetry could not be read. Open the clip again to try once more.' : 'This clip carries no telemetry (older firmware, parked, or not a Tesla clip).';
      stage.classList.toggle('notel', !tel);
      if (!failed) { routed.add(c); map.addRoute(c.key, tel?.r); telAhead(); }
      drawHud();
    }
    // the rest of the playlist's route, a few clips at a time, nearest to what plays first
    async function loadRoute() {
      const list = st.clips; // (another hour's list loads its own)
      const left = list.map((_, k) => k);
      const tries = new Map();
      await mapSeen;
      while (left.length && alive && st.clips === list) {
        left.sort((a, b) => Math.abs(a - st.i) - Math.abs(b - st.i));
        let failed = false;
        await Promise.all(left.splice(0, 4).map(async (k) => {
          const c = list[k];
          if (routed.has(c)) return;
          try {
            const line = await telRoute(c.files.front || Object.values(c.files)[0]);
            if (!alive || st.clips !== list || routed.has(c)) return;
            routed.add(c);
            if (line) map.addRoute(c.key, line);
          } catch {
            failed = true;
            tries.set(k, (tries.get(k) || 0) + 1);
            if (tries.get(k) < 3) left.push(k);
          }
        }));
        if (failed) await new Promise((res) => { setTimeout(res, 5000); });
      }
    }
    function drawHud() {
      const m = master();
      const r = st.tel && m ? telAt(st.tel, m.currentTime * 1000) : null;
      const f = st.units === 'mph' ? 2.23694 : 3.6;
      $('#h-speed').textContent = r && ok(r.speed) ? String(Math.round(Math.abs(r.speed) * f)) : '--';
      el.querySelectorAll('#h-gear [data-g]').forEach((g) => g.classList.toggle('on', Boolean(r) && g.dataset.g === r.gear));
      $('#h-bl').classList.toggle('on', Boolean(r?.left));
      $('#h-br').classList.toggle('on', Boolean(r?.right));
      $('#h-brake').classList.toggle('on', Boolean(r?.brake));
      const ap = r && r.pilot !== 'off';
      $('#h-ap').classList.toggle('on', Boolean(ap));
      $('#h-apt').textContent = r ? (ap ? r.pilot : 'AP off') : 'AP —';
      const ang = r && ok(r.steer) ? r.steer : 0;
      $('#h-steer').querySelector('.i').style.transform = `rotate(${ang.toFixed(0)}deg)`;
      $('#h-steert').textContent = `${ang.toFixed(0)}°`;
      const ped = r && ok(r.pedal) ? st.tel.pedal(r.pedal) : 0;
      $('#h-pedal').style.transform = `scaleX(${Math.max(0, Math.min(100, ped)) / 100})`;
      map.setPosition(r);
      $('#h-gps').textContent = r && ok(r.lat) && (r.lat || r.lon) ? `${r.lat.toFixed(4)}, ${r.lon.toFixed(4)}${ok(r.heading) ? ` · ${Math.round(r.heading)}°` : ''}` : '';
      $('#vw-kv').innerHTML = r ? [
        ['Speed', ok(r.speed) ? `${(Math.abs(r.speed) * f).toFixed(1)} ${st.units === 'mph' ? 'mph' : 'km/h'}` : '—'],
        ['Gear', r.gear], ['Autopilot', r.pilot], ['Steering', `${ang.toFixed(1)}°`], ['Accelerator', `${Math.round(ped)}%`], ['Brake', r.brake ? 'on' : 'off'],
        ['Blinkers', [r.left && 'left', r.right && 'right'].filter(Boolean).join(' + ') || 'off'],
        ['Position', ok(r.lat) && (r.lat || r.lon) ? `${r.lat.toFixed(5)}, ${r.lon.toFixed(5)}` : '—'],
        ['Heading', ok(r.heading) ? `${r.heading.toFixed(0)}°` : '—'],
        ['Accel x/y/z', [r.ax, r.ay, r.az].some(ok) ? [r.ax, r.ay, r.az].map((x) => (ok(x) ? x.toFixed(2) : '—')).join(' / ') : '—'],
        ['Frame', ok(r.frame) ? String(r.frame) : '—']
      ].map(([k, x]) => `<dt>${h(k)}</dt><dd class="num">${h(x)}</dd>`).join('') : '<dt>Telemetry</dt><dd>—</dd>';
    }

    // ---------- cameras ----------
    function setMain(c) {
      st.main = c;
      local.set('vw.main', c);
      showMain();
      if (large() !== c) toast(`This clip has no ${CAM_NAME[c]} video. That camera shows large in the clips that have it.`);
      if (st.grid) setGrid(false);
      // (One camera: the picked one is not loaded yet, and opens at this second in place of the other)
      if (camsFor(st.clips[st.i]).some((k) => resting.has(k))) { reopen(); return; }
      // the clock follows the new main camera
      const m = master();
      if (m) for (const x of active()) if (x !== m && Math.abs(x.currentTime - m.currentTime) > 0.1) x.currentTime = m.currentTime;
      frame();
    }
    /** The clip once more at this second, with the cameras the layout needs now; one still loaded plays on. */
    function reopen() {
      if (!waitBack && st.clips[st.i]) open(st.i, here(), st.playing || starting); // (waiting for the server: it opens with them then)
    }
    function setSolo(on) {
      if (on === st.solo) return;
      st.solo = on;
      local.set('vw.solo', on);
      $('#vw-solob').setAttribute('aria-pressed', String(on));
      if (on && st.grid) setGrid(false);
      showMain();
      if (on ? camsFor(st.clips[st.i]).length < active().length : resting.size) reopen();
    }
    function setGrid(on) {
      if (on) setSolo(false);
      st.grid = on;
      local.set('vw.grid', on);
      stage.classList.toggle('all', on);
      $('#vw-gridb').setAttribute('aria-pressed', String(on));
    }
    function setHud(on) {
      st.hud = on;
      local.set('vw.hud', on);
      stage.classList.toggle('nohud', !on);
      $('#vw-hudb').setAttribute('aria-pressed', String(on));
    }
    function setUnits(u) {
      st.units = u;
      if (UNITS.metric() !== (u === 'kmh')) UNITS.set(u === 'kmh');
      $('#vw-units').textContent = u === 'mph' ? 'mph' : 'km/h';
      $('#h-unit').textContent = u === 'mph' ? 'MPH' : 'KM/H';
      moments.refresh();
      drawHud();
      drawSpeed();
    }
    stage.addEventListener('click', (e) => {
      const b = e.target.closest('.cam-swap');
      if (!b) return;
      const c = b.closest('.cam').dataset.cam;
      if (c === large() && !st.grid) toggle(); else setMain(c);
    });
    el.querySelector('.camrow').addEventListener('click', (e) => {
      const b = e.target.closest('[data-pick]');
      if (b) setMain(b.dataset.pick);
    });
    for (const k of CAMS) {
      tiles[k].video.addEventListener('error', () => { if (tiles[k].video.getAttribute('src')) tiles[k].fig.classList.add('err'); });
      tiles[k].video.addEventListener('loadeddata', () => tiles[k].fig.classList.remove('err'));
      tiles[k].video.addEventListener('ended', () => onEnded(tiles[k].video));
      tiles[k].video.addEventListener('pause', () => onPaused(tiles[k].video));
      tiles[k].video.addEventListener('play', () => onPlayed(tiles[k].video));
    }

    // ---------- controls ----------
    $('#vw-play').onclick = toggle;
    $('#vw-back').onclick = () => step(-1);
    $('#vw-fwd').onclick = () => step(1);
    $('#vw-prev').onclick = () => open(Math.max(0, st.i - 1), 0, st.playing);
    $('#vw-next').onclick = () => open(Math.min(st.clips.length - 1, st.i + 1), 0, st.playing);
    $('#vw-speed').onchange = (e) => setSpeed(Number(e.target.value));
    $('#vw-units').onclick = () => setUnits(st.units === 'mph' ? 'kmh' : 'mph');
    // (flipped on the car data's button, Settings or another tab)
    const offUnits = UNITS.onChange((m) => { if (alive && (st.units === 'kmh') !== m) setUnits(m ? 'kmh' : 'mph'); });
    $('#vw-hudb').onclick = () => setHud(!st.hud);
    $('#vw-gridb').onclick = () => setGrid(!st.grid);
    $('#vw-solob').onclick = () => setSolo(!st.solo);
    const box = $('#vw');
    $('#vw-full').onclick = () => {
      if (document.fullscreenElement) { document.exitFullscreen?.().catch(() => {}); return; }
      if (box.classList.contains('theater')) { box.classList.remove('theater'); document.body.classList.remove('theater-on'); return; }
      if (box.requestFullscreen && document.fullscreenEnabled !== false) box.requestFullscreen().catch(() => { box.classList.add('theater'); document.body.classList.add('theater-on'); });
      else { box.classList.add('theater'); document.body.classList.add('theater-on'); }
    };
    const stopHide = pauseWhenHidden(() => { if (st.playing) pause(); });

    // ---------- the hours of the day ----------
    let hourSeq = 0;
    /** Mark the button of an hour (null: the whole day) and bring it into view in its row. */
    function markHour(at) {
      const row = $('#vw-hours').firstElementChild;
      if (!row) return;
      let on = null;
      for (const b of row.querySelectorAll('[data-dh-hour]')) {
        const it = readHour(b.dataset.dhHour) === at;
        b.setAttribute('aria-pressed', String(it));
        if (it) on = b;
      }
      if (on) row.scrollLeft = on.offsetLeft - (row.clientWidth - on.offsetWidth) / 2;
    }
    function drawHours() {
      const box = $('#vw-hours');
      box.innerHTML = openDay ? hourButtonsHtml(hoursNow?.hours || [], hour, clockPref.h24, { button: 'btn sm' }) : '';
      box.hidden = !box.firstElementChild;
      markHour(hour);
    }
    let waiting = false; // the first look through the footage is what is waited for
    function sayNone() {
      waiting = firstScan(carNow());
      say(waiting ? `<b>No clips to play yet.</b><span>${h(FIRST_SCAN)}</span>`
        : params.get('rec') ? '<b>This event has no camera clips.</b><span>Only its event files are here.</span>'
        : openDay && hour !== null && hoursNow?.hours?.length ? `<b>No footage from ${h(spanName())}.</b><span>Pick another hour below, or Whole day.</span>`
        : '<b>No clips to play yet.</b><span>Footage shows up here once the car has recorded some.</span>');
    }
    // One hour of the day, or all of it (null). The moment on screen stays when it is in there,
    // without a break when it is the same clip; else it starts at the first clip. moment:
    // one to show instead, { key, t }.
    async function showHour(at, moment = null) {
      const mine = ++hourSeq;
      const sub = $('#vw-sub').textContent;
      markHour(at);
      $('#vw-sub').textContent = 'Loading the clips…';
      let got;
      try {
        got = await dayClips(at);
      } catch (err) {
        if (mine === hourSeq && alive) { markHour(hour); $('#vw-sub').textContent = sub === 'Loading the clips…' ? dayName(openDay, true) : sub; toast(err.message, 'bad'); }
        return;
      }
      if (mine !== hourSeq || !alive) return;
      const clip = st.clips[st.i];
      const playing = st.playing || starting;
      const still = pendingAt === null && !starting && !master()?.error;
      const asked = moment ? indexOfKey(got.clips, moment.key) : -1;
      const on = playing || asked >= 0; // (a moment picked plays)
      const to = asked >= 0 ? { index: asked, t: moment.t } : sameMoment(got.clips, clip, here());
      if (!got.clips.length) { loadSeq++; pendingAt = null; pause(); }
      hour = at;
      st.clips = got.clips;
      st.i = to?.index ?? 0;
      followed = -1;
      scrub = false;
      scrubTo = null;
      drawSpan(got);
      moments.refresh(); // (more clips are known now: their times can be corrected)
      drawPick({ list: dayList(), recId: null, day: openDay });
      history.replaceState(null, '', `#/viewer?${new URLSearchParams({ day: openDay, ...(hour === null ? {} : { hour: String(hour).padStart(2, '0') }) })}`);
      // (marks set in an open panel go along with their clips)
      if (!xp.isOpen()) xp.reset();
      map.clearRoute();
      routed.clear();
      if (!st.clips.length) { drawClips(); sayNone(); return; }
      fitCams();
      if (still && to && asked < 0 && st.clips[st.i] === clip) {
        scrubber.release(CAMS.map((k) => tiles[k].video));
        drawClips();
        followNext(master());
        setPlaying(st.playing);
      } else open(st.i, to?.t ?? 0, on);
      loadSpeeds();
      loadRoute();
    }
    const offHours = wireHours($('#vw-hours'), { onHour: (at) => showHour(at) });

    // HW3 or HW4 from the footage itself, as the built-in Viewer does: only
    // HW4 cars record the pillar cameras, so without them there are no
    // pillar tiles or buttons and all cameras make a 2 x 2 grid
    let hw4 = false;
    function fitCams() {
      hw4 = hw4 || st.clips.some((c) => c.files.left_pillar || c.files.right_pillar);
      const shown = hw4 ? CAMS : CAMS.filter((c) => !c.endsWith('_pillar'));
      stage.classList.toggle('hw3', !hw4);
      for (const k of CAMS) tiles[k].fig.hidden = !shown.includes(k);
      el.querySelectorAll('[data-pick]').forEach((b) => { b.hidden = !shown.includes(b.dataset.pick); });
    }

    // ---------- leaving, and news from the server ----------
    const carNow = () => app.vehicles.find((x) => x.id === v.id) || null;
    /** Footage has come while there was none to show: the page opens again with it. Never while there are clips. */
    function onTopics() {
      if (st.clips.length) return;
      if (waiting ? !firstScan(carNow()) : !openDay && !params.get('rec') && carNow()?.inventory?.lastDay) go(location.hash);
    }
    function unmount() {
      alive = false;
      waitBack?.();
      offUnits();
      offHours();
      tip.destroy();
      moments.destroy();
      extras.destroy();
      slots.destroy();
      map.destroy();
      xp.destroy();
      ahead.destroy();
      spdSize.disconnect();
      cancelAnimationFrame(raf);
      stopHide();
      document.body.classList.remove('theater-on');
      window.HorizonSky?.hold('video', false);
      for (const k of CAMS) {
        const x = tiles[k].video;
        x.pause();
        x.removeAttribute('src');
        x.load();
      }
    }

    // ---------- start ----------
    $('#h-cam').textContent = CAM_NAME[st.main];
    let info;
    try {
      info = await build();
    } catch (err) {
      // (a link to a recording the first look through the footage has not reached yet)
      if (firstScan(carNow())) sayNone(); else say(`<b>${h(err.message)}</b>`);
      return { unmount, onTopics, onCar() { go('#/viewer'); } };
    }
    drawPick(info);
    drawHours();
    if (info.recId) $('#h-tag').textContent = $('#vw-title').textContent;
    if (st.clips.length) fitCams();
    if (!st.clips.length) {
      sayNone();
      drawClips();
      if (openDay) moments.load(v.id, momentsDay = openDay);
    } else {
      let start = 0;
      let off = 0;
      const ev = st.clips.find((c) => c.eventAt);
      if (info.recId && ev) {
        const k = st.clips.findIndex((c) => c.at && ev.eventAt >= beganAt(c) && ev.eventAt < beganAt(c) + 60000);
        if (k >= 0) { start = k; off = Math.max(0, (ev.eventAt - beganAt(st.clips[k])) / 1000 - 5); }
      }
      // a link to a moment (search by place, Find moments): at=<clip>~<second>
      const [atClip, atSec] = String(params.get('at') || '').split('~');
      const atIdx = atClip ? indexOfKey(st.clips, atClip) : -1;
      if (atIdx >= 0) { start = atIdx; off = Math.max(0, (Number(atSec) || 0) - 3); }
      // (export=1, from the Footage page: the panel open with all of this hour, the video still)
      const exporting = params.get('export') === '1';
      const opened = open(start, off, params.get('autoplay') !== '0' && !exporting);
      if (exporting) xp.openWith();
      await opened;
      moments.load(v.id, momentsDay = info.day || st.clips[0].key.slice(0, 10));
      loadSpeeds();
      loadRoute();
    }

    return {
      unmount,
      onTopics,
      onCar() { go('#/viewer'); },
      keys: [['Space or k', 'Play / pause'], ['← / →', 'Seek 5 s (Shift: 1 s)'], [', / .', 'One frame back / forward'], ['n / p', 'Next / previous clip'], ['1 … 6', 'Camera large: front, rear, repeaters, pillars'], ['0', 'All six cameras'], ['h', 'Heads-up display on / off'], ['u', 'mph / km/h'], ['- / +', 'Slower / faster'], ['f', 'Fullscreen'], ['e', 'Export a video']],
      onKey(e) {
        const m = master();
        // (Space on an hour, day or event button, or One camera, presses it)
        if (e.key === ' ' && e.target.closest?.('#vw-hours, .vw-nav, #vw-solob')) return false;
        switch (e.key) {
          case ' ': case 'k': toggle(); return true;
          case ',': step(-1); return true;
          case '.': step(1); return true;
          case 'ArrowLeft': if (m) seekAll(offset(st.i) + here() - (e.shiftKey ? 1 : 5)); return true;
          case 'ArrowRight': if (m) seekAll(offset(st.i) + here() + (e.shiftKey ? 1 : 5)); return true;
          case 'n': $('#vw-next').click(); return true;
          case 'p': $('#vw-prev').click(); return true;
          case '0': setGrid(!st.grid); return true;
          case 'h': setHud(!st.hud); return true;
          case 'u': setUnits(st.units === 'mph' ? 'kmh' : 'mph'); return true;
          case 'f': $('#vw-full').click(); return true;
          case 'e': xp.toggle(); return true;
          case '-': case '_': setSpeed(SPEEDS[Math.max(0, SPEEDS.indexOf(st.speed) - 1)] ?? 1); toast(`Speed ${st.speed}×`); return true;
          case '+': case '=': setSpeed(SPEEDS[Math.min(SPEEDS.length - 1, SPEEDS.indexOf(st.speed) + 1)] ?? 1); toast(`Speed ${st.speed}×`); return true;
          case 'Escape': if (box.classList.contains('theater')) { box.classList.remove('theater'); document.body.classList.remove('theater-on'); return true; } return false;
          default:
            if (/^[1-6]$/.test(e.key)) { const c = CAMS[Number(e.key) - 1]; if (!tiles[c].fig.hidden) setMain(c); return true; }
            return false;
        }
      }
    };
  }
};
