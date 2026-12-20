// Viewer: a six-camera synced player with frame stepping, speed, a playlist
// timeline, camera layouts and a live telemetry readout.
import { esc, api, current, setVehicle, icon, toast, store, fin, clock, wall, wallDay, dayTitle, CAMERAS, CAMERA_LABEL, CAMERA_SHORT, humanize, reducedMotion, hourOpts } from '../core.js';
import { telemetryFor, recordAt, fpsOf } from '../telemetry.js';
import { createViewerMap } from '/web/viewerMap.js';
import { createExportPanel } from '/web/exportPanel.js';
import { createScrubber, attachTimelineTip, timeAfter } from '/web/scrub.js';
import { createMoments } from '/web/moments.js';
import { attachViewerExtras } from '/web/viewerExtras.js';
import { createLayoutSlots } from '/web/layouts.js';
import { syncTo, pastEnd, readyTogether, clipAhead, fileAnswers, shareAway, whenBack } from '/web/camSync.js';
import { inOrder, clipOrder, indexOfKey, eventsOf, wholeDay, missingText } from '/web/playlist.js';
import { addHoursCss, readHour, hourOf, hourLabel, hoursIn, clipsOfHour, sameMoment, recordingsOf, hourButtonsHtml, wireHours } from '/web/dayHours.js';
import { TimeChart, C } from '../charts.js';
import { split, seg, wireSeg, empty } from '../ui.js';
import '/web/units.js';

// mph or km/h: the one choice of every page (web/units.js); the car data under the
// cameras shows °F with mph and °C with km/h. This Viewer's own older choice counts until one is made.
const UNITS = globalThis.SentryUnits;
const savedUnits = () => { const u = store.get('vw:units', null); return u === 'kmh' ? true : u === 'mph' ? false : undefined; };

const CLIP_RE = /(\d{4}-\d{2}-\d{2}_\d{2}-\d{2}-\d{2})-([a-z0-9_]+)\.mp4$/i;
const LAYOUTS = [['grid', 'Grid'], ['focus', 'Focus'], ['duo', 'Front + Back'], ['single', 'Single']];
// grid order: pillars beside the front camera, repeaters beside the rear one
const GRID_ORDER = ['left_pillar', 'front', 'right_pillar', 'left_repeater', 'back', 'right_repeater'];
const SPEEDS = [0.1, 0.25, 0.5, 1, 1.5, 2, 4, 8];
const DEFAULT_DUR = 60;

const keyTime = (k) => {
  const m = /^(\d{4})-(\d{2})-(\d{2})_(\d{2})-(\d{2})-(\d{2})$/.exec(k || '');
  return m ? Date.UTC(+m[1], m[2] - 1, +m[3], +m[4], +m[5], +m[6]) : null;
};
const textTime = (t) => {
  const m = /^(\d{4})-(\d{2})-(\d{2})[ T](\d{2}):(\d{2}):(\d{2})/.exec(t || '');
  return m ? Date.UTC(+m[1], m[2] - 1, +m[3], +m[4], +m[5], +m[6]) : null;
};

/** Segments (one timestamp, up to six cameras) of a recording detail. */
function segmentsOf(detail) {
  const by = new Map();
  for (const f of detail.files || []) {
    const m = CLIP_RE.exec(f.rel);
    if (!m) continue;
    const key = m[1];
    if (!by.has(key)) by.set(key, { key, at: keyTime(key), files: {}, bytes: {}, codecs: {}, rec: detail.id, recLabel: detail.start, category: detail.category, eventAt: textTime(detail.eventAt), dur: null });
    by.get(key).files[m[2].toLowerCase()] = f.path;
    by.get(key).bytes[m[2].toLowerCase()] = f.size;
    by.get(key).codecs[m[2].toLowerCase()] = f.codec || null;
    if (f.clockBack) by.get(key).clockBack = true;
  }
  return [...by.values()].sort(clipOrder);
}

export default {
  async mount(el, { params, go }) {
    const v = current();
    if (!v) {
      el.innerHTML = `<div class="phead"><div><h1>Viewer</h1></div></div>${empty('Add a vehicle in Settings to play its footage.', '<a class="btn primary" href="#/settings/vehicles?add=1">Add a vehicle</a>')}`;
      return {};
    }
    const st = {
      layout: store.get('vw:layout', 'grid'),
      focus: store.get('vw:focus', 'front'),
      speed: store.get('vw:speed', 1),
      units: UNITS.adopt(savedUnits()) ? 'kmh' : 'mph',
      tele: store.get('vw:tele', true),
      segs: [],
      idx: 0,
      playing: false,
      tel: null,
      fps: 36,
      title: '',
      day: null, // the day played, null for one recording
      hour: null // the hour of it, null for the whole day
    };
    let alive = true;
    let raf = 0;
    let loadSeq = 0;
    let scrubbing = false;
    // while the timeline is dragged: the clip and time under the pointer
    // (previews show it; another clip only loads when the drag ends)
    let scrubTo = null;
    const scrubber = createScrubber();
    addHoursCss();

    el.innerHTML = `
      <div class="phead vw-head">
        <div><h1>Viewer <span class="muted h-sub" id="vw-title">loading…</span></h1><p class="muted small" id="vw-sub"></p></div>
        <div class="phead-actions">
          <label class="field inline"><span class="sr-only">Recording</span><select class="input" id="vw-pick" aria-label="Recording"></select></label>
          ${seg('layout', LAYOUTS, st.layout, 'Camera layout')}
          <button class="btn" type="button" id="vw-tele-btn" aria-pressed="${st.tele}">${icon('gauge')}Telemetry</button>
        </div>
      </div>
      <div id="vw-split" class="${st.tele ? '' : 'no-tele'}">
        <section class="vw-main" aria-label="Player">
          <div class="stage lay-${st.layout}" id="vw-stage" data-focus="${esc(st.focus)}">
            ${GRID_ORDER.map((c) => `<figure class="cam" data-cam="${c}" style="--o:${GRID_ORDER.indexOf(c)}">
              <video muted playsinline preload="auto" disablepictureinpicture aria-label="${esc(CAMERA_LABEL[c])} camera"></video>
              <figcaption><b>${CAMERA_SHORT[c]}</b> ${esc(CAMERA_LABEL[c])}</figcaption>
              <span class="cam-none" hidden>no ${esc(CAMERA_LABEL[c])} video</span>
              <button class="cam-hit" type="button" aria-label="Focus the ${esc(CAMERA_LABEL[c])} camera"></button>
            </figure>`).join('')}
            <div class="stage-msg" id="vw-msg" hidden></div>
          </div>
          <div class="timeline" id="vw-tl" role="slider" tabindex="0" aria-label="Position in the playlist" aria-valuemin="0" aria-valuemax="100" aria-valuenow="0">
            <div class="tl-segs" id="vw-tl-segs"></div><div class="tl-head" id="vw-tl-head"></div><div class="tl-hover" id="vw-tl-hover" hidden></div>
          </div>
          <div class="transport">
            <div class="tr-left">
              <button class="btn icon" type="button" id="vw-prev" aria-label="Previous clip (p)" title="Previous clip (p)">${icon('prev')}</button>
              <button class="btn icon" type="button" id="vw-back" aria-label="One frame back (,)" title="One frame back (,)">${icon('step-back')}</button>
              <button class="btn icon primary play" type="button" id="vw-play" aria-label="Play (Space)" title="Play / pause (Space)">${icon('play')}</button>
              <button class="btn icon" type="button" id="vw-fwd" aria-label="One frame forward (.)" title="One frame forward (.)">${icon('step-fwd')}</button>
              <button class="btn icon" type="button" id="vw-next" aria-label="Next clip (n)" title="Next clip (n)">${icon('next')}</button>
            </div>
            <div class="tr-time num" id="vw-time">0:00.0 / 0:00.0</div>
            <div class="tr-right">
              <label class="speed"><span class="sr-only">Speed</span><select class="input" id="vw-speed" aria-label="Playback speed">${SPEEDS.map((s) => `<option value="${s}"${s === st.speed ? ' selected' : ''}>${s}×</option>`).join('')}</select></label>
              <button class="btn" type="button" id="vw-export" aria-label="Export a video (e)" title="Export a video (e)">${icon('download')}Export</button>
              <button class="btn icon" type="button" id="vw-full" aria-label="Fullscreen (f)" title="Fullscreen (f)">${icon('maximize')}</button>
            </div>
          </div>
          <div class="vw-hours" id="vw-hours" hidden></div>
          <div class="camchips" id="vw-camchips" role="group" aria-label="Focus a camera">
            <button type="button" class="btn sm" data-cam-pick="all">All <kbd>0</kbd></button>
            ${CAMERAS.map((c, i) => `<button type="button" class="btn sm" data-cam-pick="${c}">${esc(CAMERA_LABEL[c])} <kbd>${i + 1}</kbd></button>`).join('')}
          </div>
        </section>
        <aside class="vw-side" aria-label="Telemetry">
          <section class="card tele" id="vw-tele">
            <header class="card-h"><h2>Telemetry</h2>${seg('units', [['mph', 'mph'], ['kmh', 'km/h']], st.units, 'Speed units')}</header>
            <div class="tele-grid">
              <div class="speedo"><b class="num" id="t-speed">—</b><span id="t-unit">${st.units === 'mph' ? 'mph' : 'km/h'}</span></div>
              <div class="gears" id="t-gear">${['P', 'R', 'N', 'D'].map((g) => `<span data-g="${g}">${g}</span>`).join('')}</div>
              <div class="wheel"><svg viewBox="0 0 60 60" id="t-wheel" aria-hidden="true"><circle cx="30" cy="30" r="25" fill="none" stroke="currentColor" stroke-width="4"/><path d="M8 32h16l6 6 6-6h16M30 38v14" fill="none" stroke="currentColor" stroke-width="4" stroke-linecap="round"/></svg><span class="num small" id="t-steer">—</span></div>
              <div class="ap" id="t-ap"><span class="faint small">Autopilot</span><b id="t-apv">—</b></div>
            </div>
            <div class="pedals">
              <div><span class="small muted">Accelerator</span><div class="meter green"><span id="t-acc" style="width:0%"></span></div></div>
              <div class="flags"><span id="t-blinkL" class="blink">◀</span><span id="t-brake" class="brake">BRAKE</span><span id="t-blinkR" class="blink">▶</span></div>
            </div>
            <dl class="kv tight" id="t-kv"></dl>
            <div id="t-chart"></div>
            <p class="small faint" id="t-note"></p>
          </section>
          <section class="card vw-mapcard">
            <header class="card-h"><h2>Map</h2></header>
            <div class="vw-map" id="vw-map" role="region" aria-label="Map of the drive"></div>
          </section>
          <section class="card">
            <header class="card-h"><h2>Clips</h2><span class="faint small" id="vw-count"></span></header>
            <ol class="seglist" id="vw-segs"></ol>
          </section>
          <section class="card">
            <header class="card-h"><h2>Moments</h2></header>
            <div id="vw-moments"></div>
          </section>
        </aside>
      </div>`;
    const $ = (s) => el.querySelector(s);
    split($('#vw-split'), { id: 'viewer', initial: (room) => Math.max(600, room - 370), min: 420, max: 2400 });
    const stage = $('#vw-stage');
    const tiles = Object.fromEntries([...stage.querySelectorAll('.cam')].map((f) => [f.dataset.cam, { fig: f, video: f.querySelector('video') }]));
    // the drive on a map: Flux's violet for driving yourself, its cyan for Autopilot
    const map = createViewerMap($('#vw-map'), {
      dark: true, colors: { manual: '#a78bfa', autopilot: '#4fd8f0' },
      clock: (hms) => wall(hms),
      // search by place: a clip found there opens at that moment
      onPlaceClip: (x) => {
        if (x.vehicle !== current()?.id) setVehicle(x.vehicle);
        go(`#/viewer?day=${encodeURIComponent(x.day)}&at=${encodeURIComponent(`${x.clip}~${x.second}`)}&autoplay=0`);
      }
    });
    // Export: mark a start and an end, see the clips, render one video on the server
    // Find moments: the day's hard braking, swerves and top speeds
    const moments = createMoments($('#vw-moments'), {
      clock: (hms) => wall(hms),
      speedUnit: () => (st.units === 'mph' ? 'mph' : 'kmh'),
      onPick: (m) => {
        const i = indexOfKey(st.segs, m.clip);
        if (i >= 0) seekGlobal(offsetOf(i) + Math.max(0, m.second - 3));
        // (the moments are the whole day's: one of another hour opens that hour, one past midnight the whole day)
        else if (st.day && st.hour !== null) openHour(hourOf(m.clip)?.day === st.day ? hourOf(m.clip).hour : null, { clip: m.clip, t: Math.max(0, m.second - 3) });
      },
      now: () => { const s = st.segs[st.idx]; const m = master(); return s && m ? { clip: s.key, second: m.currentTime } : null; },
      openAt: (x) => go(`#/viewer?day=${encodeURIComponent(x.day)}&at=${encodeURIComponent(`${x.clip}~${x.second}`)}&autoplay=0`)
    });
    // pop out, resume, zoom a still, frame by frame on phones (web/viewerExtras.js)
    const extras = attachViewerExtras({
      stage: $('#vw-stage'), videos: () => activeVideos(), main: () => master(), buttons: $('#vw-export').parentElement, step,
      where: () => { const s = st.segs[st.idx]; const m = master(); return s && m ? { vehicle: current()?.id, day: s.key.slice(0, 10), clip: s.key, second: m.currentTime } : null; },
      resumeTo: (pos) => go(`#/viewer?day=${encodeURIComponent(pos.day)}&at=${encodeURIComponent(`${pos.clip}~${pos.second}`)}&autoplay=0`),
      clock: (hms) => wall(hms),
      offerResume: !params.get('at') && !params.get('rec') && !params.get('day')
    });
    // three saved camera layouts (web/layouts.js)
    const slots = createLayoutSlots($('#vw-export').parentElement, {
      key: 'flux',
      get: () => ({ layout: st.layout, focus: st.focus }),
      apply: (l) => { if (l.focus) setFocus(l.focus); if (l.layout) setLayout(l.layout); },
      describe: (l) => `${l.layout === 'grid' ? 'grid' : l.layout === 'duo' ? 'front and rear' : `${l.layout}, ${String(l.focus || 'front').replace('_', ' ')} large`}`
    });
    const ahead = clipAhead();
    const xp = createExportPanel({
      vehicleId: () => v.id,
      clips: () => st.segs.map((s) => ({ key: s.key, files: s.files, len: durOf(s), cat: s.category, clockBack: s.clockBack })),
      position: () => ({ index: st.idx, t: master()?.currentTime || 0 }),
      units: () => (st.units === 'mph' ? 'mph' : 'kmh'),
      toast
    });
    $('#vw-export').onclick = () => xp.toggle();
    const chart = new TimeChart($('#t-chart'), {
      height: 96, floor: 10, format: (x) => `${Math.round(x)}`, legend: true,
      timeFormat: (t) => `${(t / 1000).toFixed(0)}s`,
      series: [{ key: 'speed', label: 'speed', color: C.cyan }, { key: 'steer', label: '|steering|°', color: C.violet, fill: false }]
    });

    // ---------- playlist ----------
    const details = new Map(); // what was read: another hour of the day does not ask again
    async function detailOf(id) {
      // (a whole day asks for every recording at once: the browser queues them, so each may wait)
      if (!details.has(id)) details.set(id, await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings/${encodeURIComponent(id)}`, { timeoutMs: 120000 }));
      return details.get(id);
    }
    const h24 = () => hourOpts().hour12 === false;
    const known = new Map();
    /** A clip that was in the list before stays the same object: its length, route and telemetry are kept. */
    const kept = (segs) => segs.map((s) => {
      const k = `${s.key} ${Boolean(s.clockBack)} ${Object.values(s.files).join()}`;
      const had = known.get(k);
      if (had) return Object.assign(had, s, { dur: had.dur });
      known.set(k, s);
      return s;
    });
    let dayHas = { rows: [], hours: null };
    /** The day's recordings and its hours with footage. A drive that began the day before is only in the hours' answer. */
    async function readDay() {
      const url = `/api/vehicles/${encodeURIComponent(v.id)}`;
      const date = encodeURIComponent(st.day);
      const [list, hours] = await Promise.all([api(`${url}/recordings?date=${date}&limit=500`), api(`${url}/hours?date=${date}`).catch(() => null)]);
      const have = new Set(list.recordings.map((r) => r.id));
      dayHas = { rows: [...list.recordings, ...recordingsOf(hours).filter((r) => !have.has(r.id))], hours };
    }
    const rowsOf = (hour) => (hour === null || !dayHas.hours ? dayHas.rows : recordingsOf(dayHas.hours, hour));
    /** The clips of the day, or of one of its hours: { segs, recs, of, missing }. */
    async function clipsFor(hour) {
      const got = await wholeDay(rowsOf(hour), (r) => detailOf(r.id), async () => { await readDay(); return rowsOf(hour); });
      const recs = got.recs;
      if (got.missing && alive) toast(missingText(got.missing, got.of), 'bad');
      // (of a drive that began the day before, the day has what came after midnight)
      const all = inOrder(recs.flatMap((d) => segmentsOf(d).filter((s) => d.day >= st.day || s.key >= st.day)));
      return { segs: kept(clipsOfHour(all, st.day, hour)), recs: recs.length, of: got.of, missing: got.missing };
    }
    let sub = '';
    function titles() {
      st.title = `${dayTitle(st.day)} · ${st.hour === null ? 'whole day' : hourLabel(st.hour, h24())}`;
      $('#vw-title').textContent = st.title;
      $('#vw-sub').textContent = sub;
    }
    function take(got, hour) {
      st.segs = got.segs;
      st.hour = hour;
      sub = `${got.missing ? `${got.recs} of ${got.of}` : got.recs} recording${got.of === 1 ? '' : 's'}${hour === null ? '' : ' in this hour'}, played in order`;
      titles();
    }
    async function buildPlaylist() {
      const recId = params.get('rec');
      const day = params.get('day');
      if (recId) {
        const d = await detailOf(recId);
        const all = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings?date=${encodeURIComponent(d.day)}&limit=500`);
        st.segs = kept(inOrder(segmentsOf(d)));
        st.title = `${d.category} · ${wallDay(d.start)}`;
        $('#vw-sub').textContent = `${d.folder}${d.event ? ` · ${[humanize(d.event.reason), d.event.city, d.event.street].filter(Boolean).join(' · ')}` : ''}`;
        return { recId, date: d.day, pickList: all.recordings };
      }
      let date = day;
      if (!date) {
        const latest = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings?limit=1`);
        date = latest.recordings[0]?.day || latest.dates?.[0];
      }
      if (!date) return { pickList: [] };
      st.day = date;
      const hour = day ? readHour(params.get('hour')) : null;
      await readDay();
      const got = await clipsFor(hour);
      if (!alive) return { pickList: [] };
      take(got, hour);
      $('#vw-hours').innerHTML = hourButtonsHtml(hourList(), hour, h24(), { button: 'btn sm' });
      $('#vw-hours').hidden = !$('#vw-hours').innerHTML;
      showHour();
      return { date, pickList: dayHas.rows };
    }

    // ---------- the day's hours ----------
    const hourList = () => (dayHas.hours ? dayHas.hours.hours : hoursIn(st.segs, st.day)) || [];
    function markHour(hour) {
      el.querySelectorAll('#vw-hours [data-dh-hour]').forEach((b) => b.setAttribute('aria-pressed', String(readHour(b.dataset.dhHour) === hour)));
    }
    /** The chosen hour's button, in sight in a row that scrolls sideways. */
    function showHour() {
      const row = $('#vw-hours .dh-hours');
      const b = row?.querySelector('[aria-pressed="true"]');
      if (b) row.scrollLeft = b.offsetLeft - row.offsetLeft - (row.clientWidth - b.offsetWidth) / 2;
    }
    let hourTurn = 0;
    /** The day narrowed to one of its hours or widened again (null). The moment on screen goes on when it is in there, or it opens at `to` ({ clip, t }). */
    async function openHour(hour, to = null) {
      const mine = ++hourTurn;
      markHour(hour);
      $('#vw-sub').textContent = 'Loading…';
      let got;
      try {
        got = await clipsFor(hour);
        if (!got.segs.length) throw new Error('There are no clips to play in that hour.');
      } catch (err) {
        if (!alive || mine !== hourTurn) return;
        markHour(st.hour);
        titles();
        toast(err.message, 'bad');
        return;
      }
      if (!alive || mine !== hourTurn) return;
      if (scrubbing) {
        scrubbing = false;
        scrubTo = null;
        scrubber.release(GRID_ORDER.map((c) => tiles[c].video));
      }
      const was = st.segs[st.idx];
      const on = st.playing || starting;
      const i = to ? indexOfKey(got.segs, to.clip) : -1;
      const at = (to ? i >= 0 && { index: i, t: to.t } : sameMoment(got.segs, was, here())) || { index: 0, t: 0 };
      // (the clip on screen, open and well: it plays on untouched)
      const stays = !to && was && got.segs[at.index] === was && pendingAt === null && master() && !master().error;
      take(got, hour);
      st.idx = at.index;
      markHour(hour);
      showHour();
      history.replaceState(null, '', `#/viewer?day=${encodeURIComponent(st.day)}${hour === null ? '' : `&hour=${String(hour).padStart(2, '0')}`}`);
      drawPick({ date: st.day, pickList: dayHas.rows });
      fitCams();
      if (!xp.isOpen()) xp.reset(); // (open, its marks follow their clips)
      map.clearRoute();
      routed.clear();
      if (stays) { drawTimeline(); drawFrame(); } else loadSeg(at.index, at.t, on);
      if (!was) moments.load(current()?.id, st.day);
      loadLengths();
      loadRoute();
    }
    const stopHours = wireHours($('#vw-hours'), { onHour: (hour) => openHour(hour) });
    // (Space on a button presses it: not the player's Space)
    $('#vw-hours').addEventListener('keydown', (e) => { if (e.key === ' ') e.stopPropagation(); });

    function drawPick({ pickList, recId, date: day }) {
      const sel = $('#vw-pick');
      sel.innerHTML = `${day ? `<option value="day:${esc(day)}"${recId ? '' : ' selected'}>${st.hour === null ? `Whole day ${esc(day)}` : `${esc(day)} · ${esc(hourLabel(st.hour, h24()))}`}</option>` : ''}${pickList.slice().sort((a, b) => String(a.startKey).localeCompare(String(b.startKey))).map((r) => `<option value="${esc(r.id)}"${r.id === recId ? ' selected' : ''}>${esc(r.day && r.day !== day ? wallDay(r.start) : wall(r.start))} · ${esc(r.category)}${r.eventAt ? ' ★' : ''}</option>`).join('')}`;
      sel.onchange = () => {
        const val = sel.value;
        go(val.startsWith('day:') ? `#/viewer?day=${encodeURIComponent(val.slice(4))}` : `#/viewer?rec=${encodeURIComponent(val)}`);
      };
    }

    // ---------- timeline ----------
    // a clip's length: its video's once played, else the speed index's (one
    // reading a second), else a minute; never one clip's length for all
    // (a short first clip made every block short until each was played)
    const durOf = (s) => (fin(s.dur) && s.dur > 0 ? s.dur : fin(s.idxLen) && s.idxLen > 0 ? s.idxLen : DEFAULT_DUR);
    const total = () => st.segs.reduce((n, s) => n + durOf(s), 0);
    const offsetOf = (i) => st.segs.slice(0, i).reduce((n, s) => n + durOf(s), 0);
    // A whole day can hold hundreds of clips: with a gap between each, the
    // gaps alone outgrow the bar and every clip shrinks to nothing. Below
    // 6 px a clip the bar is drawn solid, without gaps.
    function denseBar() {
      const bar = $('#vw-tl-segs');
      bar.classList.toggle('dense', st.segs.length > (bar.clientWidth || 800) / 6);
    }
    function drawTimeline() {
      const T = total() || 1;
      denseBar();
      $('#vw-tl-segs').innerHTML = st.segs.map((s, i) => {
        let mark = '';
        for (const ev of eventsOf(s)) {
          if (!s.at || ev < s.at || ev >= s.at + durOf(s) * 1000 + 30000) continue;
          const p = Math.min(100, ((ev - s.at) / 1000 / durOf(s)) * 100);
          mark += `<i class="tl-event" style="left:${p.toFixed(1)}%" title="Event"></i>`;
        }
        return `<span class="tl-seg cat-${esc(s.category)}${i === st.idx ? ' on' : ''}" style="width:${((durOf(s) / T) * 100).toFixed(3)}%" title="${esc(s.key)}">${mark}</span>`;
      }).join('');
      $('#vw-segs').innerHTML = st.segs.map((s, i) => `<li><button type="button" class="${i === st.idx ? 'on' : ''}" data-seg="${i}"><span class="num">${String(i + 1).padStart(2, '0')}</span><span class="mono">${esc(wall(s.key))}</span><span class="cat ${esc(s.category)}">${esc(s.category)}</span><span class="faint small num">${fin(s.dur) ? clock(s.dur) : ''} · ${Object.keys(s.files).length} cams</span></button></li>`).join('');
      $('#vw-count').textContent = `${st.segs.length} clips · ${clock(total())}`;
    }
    $('#vw-segs').addEventListener('click', (e) => {
      const b = e.target.closest('[data-seg]');
      if (b) loadSeg(Number(b.dataset.seg), 0, st.playing);
    });
    function drawHead() {
      const m = master();
      const idx = scrubTo ? scrubTo.i : st.idx;
      const t = scrubTo ? scrubTo.off : m ? here() : 0;
      const T = total() || 1;
      const pos = offsetOf(idx) + t;
      $('#vw-tl-head').style.left = `${Math.min(100, (pos / T) * 100).toFixed(3)}%`;
      $('#vw-tl').setAttribute('aria-valuenow', String(Math.round((pos / T) * 100)));
      $('#vw-tl').setAttribute('aria-valuetext', `${clock(pos)} of ${clock(T)}`);
      $('#vw-time').textContent = `${clock(t)} / ${clock(durOf(st.segs[idx] || {}))}  ·  clip ${idx + 1}/${st.segs.length}`;
    }
    function seekGlobal(sec) {
      let acc = 0;
      for (let i = 0; i < st.segs.length; i++) {
        const d = durOf(st.segs[i]);
        if (sec < acc + d || i === st.segs.length - 1) {
          const off = Math.max(0, Math.min(d - 0.05, sec - acc));
          if (i === st.idx) seekLocal(off);
          else loadSeg(i, off, st.playing);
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
      let i = st.segs.length - 1;
      for (let k = 0; k < st.segs.length; k++) {
        if (sec < acc + durOf(st.segs[k]) || k === st.segs.length - 1) { i = k; break; }
        acc += durOf(st.segs[k]);
      }
      const off = Math.max(0, Math.min(durOf(st.segs[i]) - 0.05, sec - acc));
      scrubTo = { i, off };
      const s = st.segs[i];
      scrubber.show(GRID_ORDER.map((c) => ({ video: tiles[c].video, src: s.files[c] })), off);
      if (i === st.idx) scrubber.seek(activeVideos(), off);
      drawHead();
    }
    function scrubEnd() {
      if (!scrubbing) return;
      scrubbing = false;
      const to = scrubTo;
      scrubTo = null;
      if (to && to.i === st.idx) seekLocal(to.off); else if (to) loadSeg(to.i, to.off, st.playing);
      scrubber.release(GRID_ORDER.map((c) => tiles[c].video));
    }
    tl.addEventListener('pointerdown', (e) => {
      scrubbing = true;
      tl.setPointerCapture(e.pointerId);
      scrubAt(posAt(e));
    });
    tl.addEventListener('pointermove', (e) => { if (scrubbing) scrubAt(posAt(e)); });
    tl.addEventListener('pointerup', scrubEnd);
    tl.addEventListener('pointercancel', scrubEnd);
    // the frame and time under the pointer, above the bar (hover with a
    // mouse, while dragging on a phone); it carries the time the small
    // hover label used to show
    const tip = attachTimelineTip(tl, (x) => {
      const r = tl.getBoundingClientRect();
      const sec = Math.max(0, Math.min(1, (x - r.left) / r.width)) * total();
      let acc = 0;
      for (let k = 0; k < st.segs.length; k++) {
        const s = st.segs[k];
        const d = durOf(s);
        if (sec < acc + d || k === st.segs.length - 1) {
          const off = Math.max(0, Math.min(d - 0.05, sec - acc));
          const at = timeAfter(s.key, off);
          const src = s.files[st.focus] || s.files.front || Object.values(s.files)[0];
          return src ? { src, t: off, label: at ? wall(at) : clock(sec) } : null;
        }
        acc += d;
      }
      return null;
    });
    tl.addEventListener('keydown', (e) => {
      const m = master();
      if (!m) return;
      if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
        e.preventDefault();
        e.stopPropagation();
        seekGlobal(offsetOf(st.idx) + here() + (e.key === 'ArrowLeft' ? -5 : 5));
      }
    });

    // ---------- videos ----------
    const camsIn = (s) => GRID_ORDER.filter((c) => s?.files[c]);
    // the camera the others follow: the front, else any; a damaged file only
    // when every camera's is
    function master() {
      const cams = camsIn(st.segs[st.idx]);
      const good = cams.filter((x) => !tiles[x].video.error);
      const from = good.length ? good : cams;
      const c = from.includes('front') ? 'front' : from[0];
      return c ? tiles[c].video : null;
    }
    const activeVideos = () => {
      const s = st.segs[st.idx];
      return s ? camsIn(s).map((c) => tiles[c].video) : [];
    };
    function msg(text) {
      $('#vw-msg').hidden = !text;
      $('#vw-msg').textContent = text || '';
    }

    // A clip that cannot be opened while the playlist plays is skipped (a
    // damaged file: Tesla leaves one when the car powers down mid-clip), so
    // a whole day plays on. Three in a row stop it: then it is the browser
    // that cannot play the format, and the message says so.
    const MAX_SKIPS = 3;
    let skipped = 0;
    function skip(s, why) {
      if (st.idx >= st.segs.length - 1 || skipped >= MAX_SKIPS) return false;
      skipped++;
      toast(`Skipped the clip at ${wall(s.key)}: ${why}`, 'bad');
      loadSeg(st.idx + 1, 0, true);
      return true;
    }
    let pauses = 0; // a pause while a clip change waits for its cameras keeps it paused
    let pendingAt = null; // the second asked for while a clip loads (its videos still say 0)
    const here = () => pendingAt ?? master()?.currentTime ?? 0;
    let starting = false; // the clip being opened plays once it is there
    let waitBack = null; // waiting for a clip the server could not send
    // (a negative `offset` counts from the clip's end)
    async function loadSeg(i, offset = 0, autoplay = false) {
      if (i < 0 || i >= st.segs.length) return;
      waitBack?.();
      waitBack = null;
      const seq = ++loadSeq;
      const pausedBefore = pauses; // (a pause from here on keeps it paused)
      st.idx = i;
      starting = autoplay;
      const s = st.segs[i];
      const guess = offset < 0 ? durOf(s) : null; // its length until the video tells
      if (offset < 0) offset = Math.max(0, guess + offset);
      pendingAt = offset;
      for (const c of GRID_ORDER) {
        const { fig, video } = tiles[c];
        const path = s.files[c];
        fig.classList.toggle('missing', !path);
        fig.querySelector('.cam-none').hidden = Boolean(path);
        if (path) {
          const src = `/api/media?path=${encodeURIComponent(path)}`;
          // (a video that failed is loaded again, or it would stay failed)
          if (video.dataset.src !== src || video.error) {
            video.dataset.src = src;
            video.src = src;
          }
          video.playbackRate = st.speed;
        } else {
          video.removeAttribute('src');
          delete video.dataset.src;
          video.load();
        }
      }
      drawTimeline();
      // scrub previews of this clip and its neighbours, ready before a drag
      scrubber.warm([s, st.segs[i + 1], st.segs[i - 1]].flatMap((x) => (x ? Object.values(x.files) : [])));
      // a picture at once: the preview of this second until the videos show theirs
      scrubber.show(GRID_ORDER.map((c) => ({ video: tiles[c].video, src: s.files[c] })), offset);
      msg('loading…');
      let m = master();
      if (!m) {
        pendingAt = null;
        if (autoplay && skip(s, 'it has no video.')) return;
        starting = false;
        msg('This clip has no video.');
        return;
      }
      const opened = (x) => new Promise((res) => {
        if (x.readyState >= 1 || x.error) { res(); return; }
        const done = () => { x.removeEventListener('loadedmetadata', done); x.removeEventListener('error', done); res(); };
        x.addEventListener('loadedmetadata', done);
        x.addEventListener('error', done);
        setTimeout(done, 8000);
      });
      // (a damaged file leaves the clip to the next camera: master() is then another one)
      for (let tried = null; tried !== m; m = master()) {
        tried = m;
        await opened(m);
        if (seq !== loadSeq || !alive) return;
      }
      if (m.error) {
        // a lost connection is not a damaged file: wait for it here
        const src = m.dataset.src;
        const readable = await fileAnswers(src);
        if (seq !== loadSeq || !alive) return;
        if (!readable) {
          setPlaying(false);
          loadTelemetry(s);
          msg(shareAway(src) ? 'The footage share is away: the server cannot reach it right now. This clip opens by itself when the share is back.'
            : 'The connection was lost: the server could not send this clip. It opens by itself when the connection is back.');
          waitBack = whenBack(src, () => { if (seq === loadSeq && alive) loadSeg(i, here(), autoplay && pauses === pausedBefore); });
          return;
        }
        pendingAt = null;
        if (autoplay && skip(s, 'the file is damaged or this browser cannot play it.')) return;
        setPlaying(false);
        msg(`This clip can't be played: the file may be damaged, or this browser has no decoder for it (${m.error.message || m.error.code}). Telemetry still shows.`);
        loadTelemetry(s);
        return;
      }
      if (autoplay) skipped = 0;
      msg('');
      offset = here(); // (moved on while it loaded: there)
      pendingAt = null;
      if (fin(m.duration)) {
        if (guess !== null) offset += m.duration - guess;
        offset = Math.max(0, Math.min(m.duration - 0.01, offset));
        s.dur = m.duration;
        drawTimeline();
      }
      // (a camera already there is not sent a seek: even one to where it is
      // throws its decoded frames away, about half a second for six)
      for (const vid of activeVideos()) {
        try { if (Math.abs(vid.currentTime - offset) > 0.01) vid.currentTime = offset; } catch { /* not seekable yet */ }
      }
      scrubber.release(GRID_ORDER.map((c) => tiles[c].video));
      loadTelemetry(s);
      drawHead();
      // the next clip loads in this one's last seconds (camSync.clipAhead)
      // (looked up then: an hour button can change what comes next)
      ahead.follow(m, () => {
        const next = st.segs[st.idx + 1];
        return next ? GRID_ORDER.map((c) => next.files[c] && `/api/media?path=${encodeURIComponent(next.files[c])}`) : [];
      });
      if (!autoplay) {
        setPlaying(false);
        readyTogether(activeVideos()).then(() => { if (seq === loadSeq) ahead.clear(); });
        return;
      }
      // every camera ready first, so they start as one
      await readyTogether(activeVideos());
      if (seq !== loadSeq || !alive || pauses !== pausedBefore) return;
      ahead.clear();
      if (master().error) stoppedMidway(master()); else play();
    }

    // Every camera stopped in the middle of the clip: it is opened again at that second, and waits
    // there while the connection or the share is away. Stopped there once more with the file
    // readable, it is damaged from there on: the next clip, never the same second over and over.
    let stoppedAt = null;
    async function stoppedMidway(m) {
      const s = st.segs[st.idx];
      const at = m.currentTime || 0;
      const again = stoppedAt?.s === s && Math.abs(at - stoppedAt.at) < 1;
      const [seq, paused] = [loadSeq, pauses];
      setPlaying(false);
      if (again && await fileAnswers(m.dataset.src)) {
        if (seq !== loadSeq || !alive || pauses !== paused) return;
        if (!skip(s, 'the file is damaged from there on.')) msg('This clip can\'t be played further: the file is damaged from here on.');
        return;
      }
      if (seq !== loadSeq || !alive || pauses !== paused) return;
      stoppedAt = { s, at };
      loadSeg(st.idx, at, true);
    }

    function setPlaying(on) {
      st.playing = on;
      starting = false;
      $('#vw-play').innerHTML = icon(on ? 'pause' : 'play');
      $('#vw-play').setAttribute('aria-label', on ? 'Pause (Space)' : 'Play (Space)');
      stage.classList.toggle('playing', on);
      cancelAnimationFrame(raf);
      if (on) raf = requestAnimationFrame(tick);
      else drawFrame();
    }
    async function play() {
      const vids = activeVideos();
      if (!vids.length) return;
      const m = master();
      if (m?.error) { loadSeg(st.idx, here(), true); return; } // (loaded again: the connection may be back)
      if (m && fin(m.duration) && m.currentTime >= m.duration - 0.05) {
        if (st.idx < st.segs.length - 1) { loadSeg(st.idx + 1, 0, true); return; }
        vids.forEach((x) => { x.currentTime = 0; });
      }
      setPlaying(true);
      await Promise.all(vids.filter((x) => !pastEnd(m, x)).map((x) => x.play().catch(() => null)));
    }
    function pause() {
      pauses++;
      activeVideos().forEach((x) => x.pause());
      // line every camera up on the master's frame
      const m = master();
      if (m) for (const x of activeVideos()) if (x !== m && Math.abs(x.currentTime - m.currentTime) > 0.02) x.currentTime = m.currentTime;
      setPlaying(false);
    }
    const toggle = () => (st.playing ? pause() : play());
    function seekLocal(t) {
      const m = master();
      if (!m) return;
      const d = fin(m.duration) ? m.duration : durOf(st.segs[st.idx]);
      const target = Math.max(0, Math.min(d - 0.01, t));
      if (pendingAt !== null) { pendingAt = target; drawFrame(); return; } // (still loading: it opens there)
      for (const x of activeVideos()) {
        try { x.currentTime = target; } catch { /* not seekable */ }
      }
      drawFrame();
    }
    function step(dir) {
      pause();
      const m = master();
      if (!m) return;
      const one = 1 / (st.fps || 30);
      const d = m.error ? 0 : fin(m.duration) ? m.duration : durOf(st.segs[st.idx]);
      const t = here();
      // past the last frame the next clip, before the first one the clip before
      if (dir > 0 && t >= d - one - 0.002 && st.idx < st.segs.length - 1) loadSeg(st.idx + 1, 0);
      else if (dir < 0 && t < one - 0.002 && st.idx > 0) loadSeg(st.idx - 1, -one / 2);
      else seekLocal(t + dir * one);
    }
    function setSpeed(s) {
      st.speed = s;
      store.set('vw:speed', s);
      activeVideos().forEach((x) => { x.playbackRate = s; });
      $('#vw-speed').value = String(s);
    }
    function tick() {
      if (!alive) return;
      const m = master();
      if (m && st.playing) {
        if (m.error) { stoppedMidway(m); return; } // (every camera: another one leads while it plays)
        // keep the other cameras within a frame or two of the master
        for (const x of activeVideos()) {
          if (x === m || x.seeking || x.readyState < 2 || x.error) continue;
          syncTo(m, x, st.speed);
          // (an ended one would start again from its first picture)
          if (x.paused && !m.paused && !x.ended) x.play().catch(() => {});
        }
        if (m.ended || (fin(m.duration) && m.currentTime >= m.duration - 0.03 && m.paused)) {
          if (st.idx < st.segs.length - 1) { loadSeg(st.idx + 1, 0, true); return; }
          setPlaying(false);
        }
      }
      drawFrame();
      if (st.playing) raf = requestAnimationFrame(tick);
    }
    function drawFrame() {
      drawHead();
      drawTelemetry();
    }

    // ---------- telemetry ----------
    const routed = new Set(); // the clips whose route the map has
    async function loadTelemetry(s) {
      const path = s.files.front || Object.values(s.files)[0];
      st.tel = null;
      $('#t-note').textContent = 'reading telemetry…';
      let failed = false;
      const tel = await telemetryFor(path).catch(() => { failed = true; return null; });
      if (st.segs[st.idx] !== s || !alive) return;
      st.tel = tel;
      st.fps = fpsOf(tel) || 36;
      if (!failed) { routed.add(s); map.addRoute(s.key, tel?.recs); }
      if (!tel) {
        $('#t-note').textContent = failed ? 'The telemetry could not be read. Open the clip again to try once more.' : 'This clip has no telemetry (older firmware, parked, or not a Tesla clip).';
        chart.set([], {});
      } else {
        $('#t-note').textContent = `${tel.recs.length} telemetry records · ${st.fps.toFixed(1)} fps · tap or drag the chart for a readout`;
        const f = st.units === 'mph' ? 2.23694 : 3.6;
        chart.set(tel.times, { speed: tel.recs.map((r) => (fin(r.speed) ? Math.abs(r.speed) * f : null)), steer: tel.recs.map((r) => (fin(r.steering) ? Math.abs(r.steering) : null)) });
      }
      drawTelemetry();
    }
    function drawTelemetry() {
      const m = master();
      const r = st.tel && m ? recordAt(st.tel, m.currentTime * 1000) : null;
      map.setPosition(r);
      const f = st.units === 'mph' ? 2.23694 : 3.6;
      $('#t-speed').textContent = r && fin(r.speed) ? Math.round(Math.abs(r.speed) * f) : '—';
      el.querySelectorAll('#t-gear [data-g]').forEach((g) => g.classList.toggle('on', Boolean(r) && g.dataset.g === r.gear));
      const ang = r && fin(r.steering) ? r.steering : 0;
      $('#t-wheel').style.transform = `rotate(${ang.toFixed(1)}deg)`;
      $('#t-steer').textContent = r && fin(r.steering) ? `${ang.toFixed(0)}°` : '—';
      $('#t-apv').textContent = r ? r.autopilot : '—';
      $('#t-ap').classList.toggle('on', Boolean(r) && r.autopilot !== 'Off');
      const acc = r && fin(r.accel) ? st.tel.pedal(r.accel) : 0;
      $('#t-acc').style.width = `${Math.max(0, Math.min(100, acc)).toFixed(0)}%`;
      $('#t-brake').classList.toggle('on', Boolean(r?.brake));
      $('#t-blinkL').classList.toggle('on', Boolean(r?.blinkL));
      $('#t-blinkR').classList.toggle('on', Boolean(r?.blinkR));
      $('#t-kv').innerHTML = r ? [
        ['lat, lon', fin(r.lat) && (r.lat || r.lon) ? `${r.lat.toFixed(5)}, ${r.lon.toFixed(5)}` : '—'],
        ['heading', fin(r.heading) ? `${r.heading.toFixed(0)}°` : '—'],
        ['accel x/y/z', [r.ax, r.ay, r.az].some(fin) ? [r.ax, r.ay, r.az].map((x) => (fin(x) ? x.toFixed(2) : '—')).join(' / ') : '—'],
        ['frame', fin(r.frame) ? String(r.frame) : '—']
      ].map(([k, x]) => `<dt>${esc(k)}</dt><dd class="num">${esc(x)}</dd>`).join('') : '';
    }
    const setUnits = (u) => {
      st.units = u;
      if (UNITS.metric() !== (u === 'kmh')) UNITS.set(u === 'kmh');
      el.querySelectorAll('[data-seg="units"] button').forEach((b) => { b.classList.toggle('on', b.dataset.v === u); b.setAttribute('aria-checked', String(b.dataset.v === u)); });
      moments.refresh();
      $('#t-unit').textContent = u === 'mph' ? 'mph' : 'km/h';
      const s = st.segs[st.idx];
      if (s) loadTelemetry(s);
    };
    wireSeg(el, 'units', setUnits);
    // (flipped on the car data's button, another page or another tab)
    const offUnits = UNITS.onChange((m) => { if (alive && (st.units === 'kmh') !== m) setUnits(m ? 'kmh' : 'mph'); });

    // ---------- layout ----------
    function setLayout(l) {
      st.layout = l;
      store.set('vw:layout', l);
      stage.className = `stage lay-${l}${st.hw3 ? ' hw3' : ''}${st.playing ? ' playing' : ''}`;
      el.querySelectorAll('[data-seg="layout"] button').forEach((b) => { b.classList.toggle('on', b.dataset.v === l); b.setAttribute('aria-checked', String(b.dataset.v === l)); });
      drawCamChips();
    }
    function setFocus(c) {
      st.focus = c;
      store.set('vw:focus', c);
      stage.dataset.focus = c;
      GRID_ORDER.forEach((x) => tiles[x].fig.classList.toggle('focused', x === c));
      if (st.layout === 'grid' || st.layout === 'duo') setLayout('focus');
      drawCamChips();
    }
    function drawCamChips() {
      el.querySelectorAll('[data-cam-pick]').forEach((b) => {
        const on = b.dataset.camPick === 'all' ? st.layout === 'grid' : st.layout !== 'grid' && st.focus === b.dataset.camPick;
        b.classList.toggle('on', on);
        b.setAttribute('aria-pressed', String(on));
      });
    }
    wireSeg(el, 'layout', setLayout);
    stage.addEventListener('click', (e) => {
      const hit = e.target.closest('.cam-hit');
      if (!hit) return;
      const c = hit.closest('.cam').dataset.cam;
      if (st.layout !== 'grid' && st.focus === c) setLayout(st.layout === 'single' ? 'focus' : 'single');
      else setFocus(c);
    });
    stage.addEventListener('dblclick', (e) => {
      const fig = e.target.closest('.cam');
      if (!fig) return;
      st.focus = fig.dataset.cam;
      stage.dataset.focus = st.focus;
      GRID_ORDER.forEach((x) => tiles[x].fig.classList.toggle('focused', x === st.focus));
      setLayout(st.layout === 'single' ? 'grid' : 'single');
    });
    $('#vw-camchips').addEventListener('click', (e) => {
      const b = e.target.closest('[data-cam-pick]');
      if (!b) return;
      if (b.dataset.camPick === 'all') setLayout('grid'); else setFocus(b.dataset.camPick);
    });
    GRID_ORDER.forEach((x) => tiles[x].fig.classList.toggle('focused', x === st.focus));
    drawCamChips();

    // ---------- controls ----------
    $('#vw-play').onclick = toggle;
    $('#vw-back').onclick = () => step(-1);
    $('#vw-fwd').onclick = () => step(1);
    $('#vw-prev').onclick = () => loadSeg(Math.max(0, st.idx - 1), 0, st.playing);
    $('#vw-next').onclick = () => loadSeg(Math.min(st.segs.length - 1, st.idx + 1), 0, st.playing);
    $('#vw-speed').onchange = (e) => setSpeed(Number(e.target.value));
    $('#vw-full').onclick = () => {
      const box = $('.vw-main');
      if (document.fullscreenElement) document.exitFullscreen?.().catch(() => {});
      else if (box.requestFullscreen) box.requestFullscreen().catch(() => toast('Fullscreen is not available here.', 'bad'));
      else toast('Fullscreen is not available here.', 'bad');
    };
    $('#vw-tele-btn').onclick = () => {
      st.tele = !st.tele;
      store.set('vw:tele', st.tele);
      $('#vw-split').classList.toggle('no-tele', !st.tele);
      $('#vw-tele-btn').setAttribute('aria-pressed', String(st.tele));
      window.dispatchEvent(new Event('resize'));
    };
    // master errors and stalls
    for (const c of GRID_ORDER) {
      tiles[c].video.addEventListener('error', () => {
        if (tiles[c].video.getAttribute('src')) tiles[c].fig.classList.add('err');
      });
      tiles[c].video.addEventListener('loadeddata', () => tiles[c].fig.classList.remove('err'));
    }

    // ---------- start ----------
    let info;
    try {
      info = await buildPlaylist();
    } catch (err) {
      el.querySelector('.vw-main').innerHTML = empty(esc(err.message));
      // everything made above is taken down when leaving, as after a start
      return { unmount() { alive = false; stopHours(); offUnits(); tip.destroy(); moments.destroy(); extras.destroy(); slots.destroy(); cancelAnimationFrame(raf); chart.destroy(); map.destroy(); xp.destroy(); ahead.destroy(); } };
    }
    $('#vw-title').textContent = st.title || 'no footage';
    drawPick(info);
    // HW3 or HW4 from the footage itself, as the built-in Viewer does: only
    // HW4 cars record the pillar cameras, so without them there are no
    // pillar tiles or buttons and the grid is 2 x 2
    function fitCams() {
      st.hw3 = !st.segs.some((s) => s.files.left_pillar || s.files.right_pillar);
      stage.classList.toggle('hw3', st.hw3);
      for (const c of GRID_ORDER) tiles[c].fig.hidden = st.hw3 && c.endsWith('_pillar');
      el.querySelectorAll('[data-cam-pick]').forEach((b) => { b.hidden = st.hw3 && b.dataset.camPick.endsWith('_pillar'); });
      if (st.hw3 && String(st.focus).endsWith('_pillar')) {
        // a pillar was the focused camera: the front instead, layout unchanged
        st.focus = 'front';
        stage.dataset.focus = 'front';
        GRID_ORDER.forEach((x) => tiles[x].fig.classList.toggle('focused', x === 'front'));
        drawCamChips();
      }
    }
    fitCams();
    if (!st.segs.length) {
      msg(st.hour === null ? 'No clips to play yet. Footage appears here once the car has recorded some.'
        : `No footage on this day from ${hourLabel(st.hour, h24())}. Choose another hour, or the whole day.`);
      drawTimeline();
    } else {
      // an event: start a little before the event moment
      let start = 0;
      let off = 0;
      const ev = st.segs.find((s) => s.eventAt);
      if (info.recId && ev) {
        const i = st.segs.findIndex((s) => s.at && ev.eventAt >= s.at && ev.eventAt < s.at + 60000);
        if (i >= 0) { start = i; off = Math.max(0, (ev.eventAt - st.segs[i].at) / 1000 - 5); }
      }
      // a link to a moment (search by place): at=<clip>~<second>
      const [atClip, atSec] = String(params.get('at') || '').split('~');
      const atIdx = atClip ? indexOfKey(st.segs, atClip) : -1;
      if (atIdx >= 0) { start = atIdx; off = Math.max(0, (Number(atSec) || 0) - 3); }
      // (opened to export: the panel with all of it as start and end, and the video waiting)
      const toExport = params.get('export') === '1';
      const opening = loadSeg(start, off, !reducedMotion() && params.get('autoplay') !== '0' && !toExport);
      if (toExport) xp.openWith();
      await opening;
      moments.load(current()?.id, st.day || st.segs[0].key.slice(0, 10));
      loadLengths();
      loadRoute();
    }

    // every clip's length from the server's speed index, so the timeline's
    // blocks are their true size before each clip is played
    async function loadLengths() {
      for (const day of new Set(st.segs.map((s) => String(s.key).slice(0, 10)))) {
        try {
          const { speeds } = await api(`/api/vehicles/${encodeURIComponent(v.id)}/speeds?date=${encodeURIComponent(day)}`);
          for (const s of st.segs) {
            const sp = s.files.front && speeds?.[s.files.front];
            if (Array.isArray(sp) && sp.length) s.idxLen = sp.length;
          }
        } catch { /* a minute each until played */ }
        if (!alive) return;
      }
      drawTimeline();
      drawHead();
    }

    // the rest of the playlist's route, a few clips at a time, nearest to what plays first
    async function loadRoute() {
      const segs = st.segs; // (another hour opened: it starts again with those)
      const left = segs.map((_, k) => k);
      const tries = new Map();
      while (left.length && alive && st.segs === segs) {
        left.sort((a, b) => Math.abs(a - st.idx) - Math.abs(b - st.idx));
        let failed = false;
        await Promise.all(left.splice(0, 4).map(async (k) => {
          const s = segs[k];
          if (routed.has(s)) return;
          try {
            const tel = await telemetryFor(s.files.front || Object.values(s.files)[0]);
            if (!alive || st.segs !== segs || routed.has(s)) return;
            routed.add(s);
            // (a whole day: a few points a second draw the same line)
            if (tel) map.addRoute(s.key, tel.recs.filter((_, n) => n % 8 === 0 || n === tel.recs.length - 1));
          } catch {
            failed = true;
            tries.set(k, (tries.get(k) || 0) + 1);
            if (tries.get(k) < 3) left.push(k);
          }
        }));
        if (failed) await new Promise((res) => { setTimeout(res, 5000); });
      }
    }

    return {
      unmount() {
        alive = false;
        waitBack?.();
        stopHours();
        offUnits();
        tip.destroy();
        moments.destroy();
        extras.destroy();
        slots.destroy();
        cancelAnimationFrame(raf);
        chart.destroy();
        map.destroy();
        xp.destroy();
        ahead.destroy();
        for (const c of GRID_ORDER) {
          const vid = tiles[c].video;
          vid.pause();
          vid.removeAttribute('src');
          vid.load();
        }
      },
      onVehicle() { go('#/viewer'); },
      onKey(e) {
        if (e.ctrlKey || e.metaKey || e.altKey) return false;
        const m = master();
        switch (e.key) {
          case ' ': case 'k': toggle(); return true;
          case ',': step(-1); return true;
          case '.': step(1); return true;
          case 'ArrowLeft': if (m) seekGlobal(offsetOf(st.idx) + here() - (e.shiftKey ? 1 : 5)); return true;
          case 'ArrowRight': if (m) seekGlobal(offsetOf(st.idx) + here() + (e.shiftKey ? 1 : 5)); return true;
          case '[': setSpeed(SPEEDS[Math.max(0, SPEEDS.indexOf(st.speed) - 1)] ?? 1); toast(`Speed ${st.speed}×`); return true;
          case ']': setSpeed(SPEEDS[Math.min(SPEEDS.length - 1, SPEEDS.indexOf(st.speed) + 1)] ?? 1); toast(`Speed ${st.speed}×`); return true;
          case 'n': $('#vw-next').click(); return true;
          case 'p': $('#vw-prev').click(); return true;
          case '0': setLayout('grid'); return true;
          case 'l': setLayout(LAYOUTS[(LAYOUTS.findIndex(([x]) => x === st.layout) + 1) % LAYOUTS.length][0]); return true;
          case 't': $('#vw-tele-btn').click(); return true;
          case 'f': $('#vw-full').click(); return true;
          case 'e': xp.toggle(); return true;
          default:
            if (/^[1-6]$/.test(e.key)) { const c = CAMERAS[Number(e.key) - 1]; if (!tiles[c].fig.hidden) setFocus(c); return true; }
            return false;
        }
      },
      commands: () => [
        { group: 'Viewer', label: st.playing ? 'Pause' : 'Play', hint: 'Space', icon: st.playing ? 'pause' : 'play', run: toggle },
        { group: 'Viewer', label: 'Next clip', hint: 'n', icon: 'next', run: () => $('#vw-next').click() },
        { group: 'Viewer', label: 'Export a video', hint: 'e', icon: 'download', run: () => xp.open() },
        { group: 'Viewer', label: 'Previous clip', hint: 'p', icon: 'prev', run: () => $('#vw-prev').click() },
        ...(st.day && hourList().length ? [null, ...hourList().map((x) => x.hour)] : []).map((x) => ({ group: 'Viewer hour', label: x === null ? 'Play the whole day' : `Play ${hourLabel(x, h24())}`, icon: 'footage', run: () => openHour(x) })),
        ...LAYOUTS.map(([l, label]) => ({ group: 'Viewer layout', label: `Layout: ${label}`, icon: 'grid', run: () => setLayout(l) })),
        ...CAMERAS.map((c, i) => ({ group: 'Viewer camera', label: `Focus ${CAMERA_LABEL[c]}`, hint: String(i + 1), icon: 'viewer', run: () => setFocus(c) })),
        ...SPEEDS.map((s) => ({ group: 'Viewer speed', label: `Speed ${s}×`, icon: 'gauge', run: () => setSpeed(s) }))
      ]
    };
  }
};
