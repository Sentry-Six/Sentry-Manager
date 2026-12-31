// Viewer: the six cameras in a cockpit. Front large in the middle, the pillars
// and repeaters angled around it like side windows, the back camera as a
// rear-view mirror strip on top, and a glass control bar over the video.
// All cameras play in sync from /api/media (any subset), clip after clip;
// the driving data from /api/telemetry shows as a heads-up display.

import { $, $$, esc, icon, api, state, current, setVehicle, vehiclePicker, plural, clock, wall, dayTitle, dayParts, timeOf, store, empty, toast, fin, footMinutes, clockPref, motionOK } from '../core.js';
import * as tele from '../telemetry.js';
import { createViewerMap } from '/web/viewerMap.js';
import { createExportPanel } from '/web/exportPanel.js';
import { createScrubber, attachTimelineTip, timeAfter } from '/web/scrub.js';
import { createMoments } from '/web/moments.js';
import { attachViewerExtras, pauseWhenHidden } from '/web/viewerExtras.js';
import { eventText } from '/web/eventWords.js';
import { cannotPlay } from '/web/codecWords.js';
import { createLayoutSlots } from '/web/layouts.js';
import { syncTo, pastEnd, readyTogether, clipAhead, fileAnswers, shareAway, whenBack, whenSeen, biggest, skipEmpty } from '/web/camSync.js';
import { inOrder, clipOrder, indexOfKey, lateOf, wholeDay, missingText } from '/web/playlist.js';
import { addHoursCss, hourLabel, readHour, hourOf, clipsOfHour, hoursIn, sameMoment, recordingsOf, hourButtonsHtml, wireHours } from '/web/dayHours.js';
import '/web/units.js';

// mph or km/h: the one choice of every page (web/units.js); the car data under the
// cameras shows °F with mph and °C with km/h. This Viewer's own older choice counts until one is made.
const UNITS = globalThis.SentryUnits;
const savedUnits = () => { const u = store.get('unit', null); return u === 'kmh' ? true : u === 'mph' ? false : undefined; };

const CAMS = ['front', 'back', 'left_repeater', 'right_repeater', 'left_pillar', 'right_pillar'];
// on small tiles the labels shrink to these codes (one line, never wrapping)
const SHORT = { front: 'F', back: 'R', left_repeater: 'LR', right_repeater: 'RR', left_pillar: 'LP', right_pillar: 'RP' };
const NAMES = { front: 'Front', back: 'Rear', left_repeater: 'Left repeater', right_repeater: 'Right repeater', left_pillar: 'Left pillar', right_pillar: 'Right pillar' };
const FILE = /(\d{4}-\d{2}-\d{2}_\d{2}-\d{2}-\d{2})-(front|back|left_repeater|right_repeater|left_pillar|right_pillar)\.mp4$/i;
const SPEEDS = [0.25, 0.5, 1, 1.5, 2, 4];
// where a clip's driving data is: with the front camera, else with the first one it has
const dataPath = (c) => c?.cams.front || Object.values(c?.cams || {})[0];
const media = (p) => `/api/media?path=${encodeURIComponent(p)}`;
const stampMs = (s) => {
  // "2026-10-25_09-05-00" or "2026-10-25 09:05:00" (vehicle time, compared only with each other)
  const m = /(\d{4})-(\d{2})-(\d{2})[_ T](\d{2})[-:](\d{2})[-:](\d{2})/.exec(String(s || ''));
  return m ? Date.UTC(+m[1], +m[2] - 1, +m[3], +m[4], +m[5], +m[6]) : NaN;
};

/** When a clip began, in the chosen clock: its name, or before it when the car named it late (lateS). */
const startText = (c) => wall(timeAfter(c.key, 0, c.lateS) || c.key);

/** Clips of one recording detail: [{ key, at, cams: {cam: path}, codecs: {cam: codec}, rec }]; lateS: the seconds one began before its name. */
function clipsOf(detail) {
  const by = new Map();
  for (const f of detail.files || []) {
    const m = FILE.exec(f.rel || f.path || '');
    if (!m) continue;
    const key = m[1];
    if (!by.has(key)) by.set(key, { key, at: stampMs(key), cams: {}, codecs: {}, bytes: {}, rec: detail, eventAt: stampMs(detail.eventAt) });
    const c = by.get(key);
    c.cams[m[2].toLowerCase()] = f.path;
    c.bytes[m[2].toLowerCase()] = f.size;
    c.codecs[m[2].toLowerCase()] = f.codec || null;
    if (f.clockBack) c.clockBack = true;
    if (f.lateS) c.lateS = f.lateS;
  }
  return [...by.values()].sort(clipOrder);
}

export default {
  title: 'Viewer',
  kicker: 'Cockpit',
  icon: 'cockpit',
  vehicle: true,
  wide: true,
  topics: [],
  async mount(ctx) {
    const { body, params, query, go } = ctx;
    const sky = window.auroraSky;
    if (params[0] && state.vehicles.some((x) => x.id === params[0]) && params[0] !== state.vehicleId) {
      // a link to another vehicle's recording: that vehicle, without a re-render
      state.vehicleId = params[0];
      store.set('vehicle', params[0]);
    }
    const v = current();
    // (the title bar is hidden on the Viewer: its vehicle picker is by the list of recordings)
    if (!v) {
      body.innerHTML = empty('No vehicle yet', 'Add one in Settings to watch its footage.', `<a class="btn primary" href="#/settings/vehicles/new">${icon('plus')} Add a vehicle</a>`);
      return {};
    }
    // speed in the units of every page (web/units.js: mph where miles are the custom, until changed on any of them)
    const opts = { tele: store.get('hud', true), unit: UNITS.adopt(savedUnits()) ? 'kmh' : 'mph', mirror: store.get('mirror', false), speed: SPEEDS.includes(store.get('speed', 1)) ? store.get('speed', 1) : 1 };
    let dead = false;
    let clips = [];
    let index = 0;
    let focus = null; // the camera asked for large (large() is the one shown)
    let playing = false;
    let durations = [];
    let telem = null;
    let telemFor = null;
    let syncTimer = 0;
    let day = null;
    let dayRecs = [];
    let recId = null;
    let hour = null; // the hour of the day that is loaded, null for all of it
    let hours = null; // the day by the hour (GET …/hours), null when it could not be read
    addHoursCss();
    let events = []; // [{ clip, offset }]
    let master = null;

    const q = (sel) => body.querySelector(sel) || document.querySelector(`.ctrl[data-owner="viewer"] ${sel}`);
    body.innerHTML = `<div class="vw-top"><div class="vw-title" id="vw-title"><span class="muted">Loading…</span></div>
        <div class="row vw-days"><a class="btn sm" id="vw-foot" href="#/footage" hidden aria-label="Show in Footage" title="Show in Footage: protect, delete or download this recording">${icon('film')}<span class="lbl">Show in Footage</span></a><button class="btn sm" type="button" id="day-prev" aria-label="Previous day">${icon('left')}<span class="lbl">Day</span></button><button class="btn sm" type="button" id="day-next" aria-label="Next day"><span class="lbl">Day</span>${icon('right')}</button></div></div>
      <div class="vw-hours" id="vw-hours" hidden></div>
      <div class="vw-stage" id="vw-stage">
        <div class="cockpit" id="cockpit">
          ${CAMS.map((c) => `<div class="cam${c === 'back' && opts.mirror ? ' mirror' : ''}" data-cam="${c}" role="button" tabindex="0" aria-label="${NAMES[c]} camera: focus">
            <video muted playsinline preload="auto" disablepictureinpicture></video><span class="cam-label"><span class="lbl-full">${NAMES[c]}</span><span class="lbl-short" aria-hidden="true">${SHORT[c]}</span></span>
            ${c === 'front' ? '<div class="hud" id="hud" aria-live="off"></div>' : ''}
            <div class="cam-note" hidden></div></div>`).join('')}
        </div>
        <div class="ctrl glass" id="ctrl" role="group" aria-label="Playback">
          <div class="ctrl-row">
            <button class="btn icon" type="button" id="c-prev" aria-label="Previous clip ([)">${icon('prev')}</button>
            <button class="btn icon c-seek" type="button" id="c-back" aria-label="Back 5 seconds (←)">${icon('back5')}</button>
            <button class="btn icon play-btn" type="button" id="c-play" aria-label="Play (Space)">${icon('play')}</button>
            <button class="btn icon c-seek" type="button" id="c-fwd" aria-label="Forward 5 seconds (→)">${icon('fwd5')}</button>
            <button class="btn icon" type="button" id="c-next" aria-label="Next clip (])">${icon('next')}</button>
            <div class="scrub" id="scrub" role="slider" tabindex="0" aria-label="Position" aria-valuemin="0" aria-valuemax="0" aria-valuenow="0"><div class="scrub-track" id="track"><div class="scrub-fill" id="fill"></div><div class="scrub-knob" id="knob"></div></div></div>
            <span class="time" id="time">0:00 / 0:00</span>
            <label class="sr-only" for="c-speed">Speed</label>
            <select class="input speed-sel c-tune" id="c-speed">${SPEEDS.map((x) => `<option value="${x}"${x === opts.speed ? ' selected' : ''}>${x}×</option>`).join('')}</select>
            <button class="btn sm c-tune" type="button" id="c-hud" aria-pressed="${opts.tele}" aria-label="HUD: driving data on the front camera (t)">${icon('speed')}<span class="hud-lbl"> HUD</span></button>
            <span class="ctrl-extra" id="ctrl-extra">
              <button class="btn sm" type="button" id="c-unit">${opts.unit === 'mph' ? 'mph' : 'km/h'}</button>
              <button class="btn sm" type="button" id="c-mirror" aria-pressed="${opts.mirror}">Mirror</button>
              <button class="btn sm" type="button" id="c-export" aria-label="Export a video (e)">${icon('download')} Export</button>
            </span>
            <button class="btn sm" type="button" id="c-all" hidden>All cameras</button>
            <button class="btn icon" type="button" id="c-more" aria-expanded="false" aria-controls="ctrl-extra" aria-label="More controls">⋯</button>
            <button class="btn icon" type="button" id="c-full" aria-label="Full screen (f)">${icon('expand')}</button>
          </div>
        </div>
      </div>
      <p class="vw-meta" id="vw-meta"><span id="vw-why"></span><span class="clipline" id="clipline"></span></p>
      <section class="vw-mappanel panel"><div class="panel-head"><h3>${icon('pin')} Map</h3></div><div class="vw-map" id="vw-map" role="region" aria-label="Map of the drive"></div></section>
      <section class="vw-side panel"><div class="panel-head"><h3 id="list-title">Recordings that day</h3>${vehiclePicker('veh-pick-vw')}</div><div class="vw-list" id="vw-list"></div></section>
      <section class="vw-moments panel"><div class="panel-head"><h3>${icon('alert')} Moments</h3></div><div id="vw-moments"></div></section>`;

    const cockpit = q('#cockpit');
    // the drive on a map: Aurora's teal for driving yourself, its green for Autopilot
    const map = createViewerMap(q('#vw-map'), {
      dark: true, colors: { manual: '#2fd6d8', autopilot: '#46f0a8' },
      clock: (hms) => wall(hms),
      lateOf: (key, x) => (x.vehicle === v.id ? lateOf(clips, key) : 0),
      // search by place: a clip found there opens at that moment
      onPlaceClip: (x) => go(`#/viewer/${encodeURIComponent(x.vehicle)}/day/${encodeURIComponent(x.day)}?at=${encodeURIComponent(`${x.clip}~${x.second}`)}`)
    });
    const mapSeen = whenSeen(q('#vw-map')); // (the day's line is only read once the map is in sight)
    // Find moments: the day's hard braking, swerves and top speeds
    const moments = createMoments(q('#vw-moments'), {
      clock: (hms) => wall(hms),
      speedUnit: () => (opts.unit === 'mph' ? 'mph' : 'kmh'),
      lateOf: (key) => lateOf(clips, key),
      onPick: (m) => {
        const i = indexOfKey(clips, m.clip);
        const at = Math.max(0, m.second - 3);
        if (i >= 0) loadClip(i, at, true);
        // (the list is the whole day's: a moment of another hour opens that hour, one past midnight the whole day)
        else if (hour !== null) showHour(hourOf(m.clip)?.day === day ? hourOf(m.clip).hour : null, { clip: m.clip, second: at, play: true });
        // (one recording is open and the moment is in another: the day, at that moment)
        else if (recId) { go(`#/viewer/${encodeURIComponent(v.id)}/day/${encodeURIComponent(day)}?at=${encodeURIComponent(`${m.clip}~${m.second}`)}&autoplay=1`); return; }
        else return;
        bringUp();
      },
      now: () => { const c = clips[index]; const m = vids[master || camsHere()[0]]; return c && m ? { clip: c.key, second: m.currentTime } : null; },
      openAt: (x) => go(`#/viewer/${encodeURIComponent(x.vehicle)}/day/${encodeURIComponent(x.day)}?at=${encodeURIComponent(`${x.clip}~${x.second}`)}`)
    });
    // pop out, resume, zoom a still, frame by frame on phones (web/viewerExtras.js)
    const extras = attachViewerExtras({
      stage: q('#vw-stage'), videos: () => camsHere().map((k) => vids[k]), main: () => vids[large() || master || 'front'], buttons: q('#c-full').parentElement, step,
      where: () => { const c = clips[index]; const m = vids[master || camsHere()[0]]; return c && m ? { vehicle: v.id, day: c.key.slice(0, 10), clip: c.key, second: m.currentTime, lateS: c.lateS } : null; },
      resumeTo: (pos) => go(`#/viewer/${encodeURIComponent(pos.vehicle)}/day/${encodeURIComponent(pos.day)}?at=${encodeURIComponent(`${pos.clip}~${pos.second}`)}`),
      // (what to go on with: nothing asked for, anything; only a day, that day; a moment, an hour or a recording, nothing)
      clock: (hms) => wall(hms),
      offerResume: ['at', 'hour', 'export'].some((k) => query?.get(k)) ? false : !params[0] ? true : params[1] === 'day' && params[2] ? params[2] : false
    });
    // three saved camera layouts (web/layouts.js)
    const slots = createLayoutSlots(q('#c-full').parentElement, {
      key: 'aurora',
      get: () => ({ focus: focus || null }),
      apply: (l) => { if ((l.focus || null) !== (focus || null)) { focus = null; setFocus(l.focus || null); } },
      describe: (l) => (l.focus ? `${NAMES[l.focus] || l.focus} large` : 'all cameras')
    });
    // Export: mark a start and an end, see the clips, render one video on the server
    const ahead = clipAhead();
    const xp = createExportPanel({
      vehicleId: () => v.id,
      clips: () => clips.map((c, k) => ({ key: c.key, files: c.cams, len: durations[k], cat: c.rec?.category, clockBack: c.clockBack, lateS: c.lateS })),
      position: () => ({ index, t: now() }),
      units: () => (opts.unit === 'mph' ? 'mph' : 'kmh'),
      toast
    });
    const ctrlEl = q('#ctrl');
    const stageEl = q('#vw-stage');
    const root = document.documentElement;
    // the cameras in sight again after a moment was picked under them
    function bringUp() {
      if (document.fullscreenElement || document.pictureInPictureElement) return;
      const r = stageEl.getBoundingClientRect();
      if (r.top < 0 || r.bottom > innerHeight) stageEl.scrollIntoView({ block: 'nearest' });
    }
    // the bar floats over the page above the dock while the Viewer is open
    ctrlEl.dataset.owner = 'viewer';
    document.body.append(ctrlEl);

    // ---------- fitting the cockpit above the bar ----------
    // Every camera must sit above where the bar and the dock rest, so the
    // cameras are sized from the room between the title row and the bar.
    const GAP = 10;
    const carData = () => { const n = stageEl.nextElementSibling; return n?.matches?.('.sentry-sd.below:not(.sd-listpanel)') ? n : null; };
    let fitRaf = 0;
    function fit() {
      cancelAnimationFrame(fitRaf);
      fitRaf = requestAnimationFrame(doFit);
    }
    function doFit() {
      if (dead || !cockpit.isConnected) return;
      const fs = document.fullscreenElement === stageEl;
      const dockEl = document.getElementById('dock');
      const bottom = fs ? 12 : Math.round(innerHeight - dockEl.offsetTop + 10);
      root.style.setProperty('--ctrl-bottom', `${bottom}px`);
      const ctrlTop = innerHeight - bottom - ctrlEl.offsetHeight;
      // the page scrolls far enough that its end (Moments, Starred) clears the bar
      if (!fs) root.style.setProperty('--ctrl-room', `${bottom + ctrlEl.offsetHeight + 16}px`);
      const r = cockpit.getBoundingClientRect();
      const top = fs ? r.top : r.top + scrollY;
      const availW = stageEl.clientWidth * 0.98;
      const g = GAP;
      // every camera stays a 44 px tap target: the mirror strip and small side
      // cameras never get shorter than that
      const T = 44;
      const hWide = (f) => Math.max(0.165 * f, T) + g + Math.max(0.75 * f, 2 * Math.max(0.315 * f, T) + g);
      const wWide = (f) => f + 2 * Math.max(0.42 * f, T) + 2 * g;
      const hTall = (f) => Math.max(0.18 * f, T) + 0.75 * f + Math.max(0.1875 * (f - 3 * g), T) + 2 * g;
      const biggest = (fitsH, fitsW) => {
        let lo = 60;
        let hi = 4000;
        for (let i = 0; i < 30; i++) {
          const mid = (lo + hi) / 2;
          if (fitsH(mid) && fitsW(mid)) lo = mid;
          else hi = mid;
        }
        return lo;
      };
      // the car data (web/statDash.js) docked under the cameras: they make room for it above the
      // bar, so the bar does not cover it, when the front camera stays at least 300 px wide that
      // way (a big window); else they keep the room and the car data is under them, scrolled to
      const room = ctrlTop - top - 8;
      const data = fs || focus ? null : carData();
      const less = data ? room - data.offsetHeight - 16 : room;
      const frontFor = (h) => Math.max(biggest((f) => hWide(f) <= h, (f) => wWide(f) <= availW), biggest((f) => hTall(f) <= h, (f) => f <= availW && (f - 3 * g) / 4 >= T));
      // (a little room for the angled side windows' perspective)
      const availH = (less < room && frontFor(less * 0.97) >= 300 ? less : room) * 0.97;
      let lay;
      let F;
      let FH = null;
      let M = null;
      // phones held sideways: the Viewer takes the screen. The cockpit fills the
      // height between the safe areas (down to the bar while it shows), the front
      // camera gets most of the width, the pillars and repeaters stand at its
      // sides and the rear camera hangs over it like a rear-view mirror.
      const theatre = !fs && innerHeight < 500 && innerWidth > innerHeight;
      const idle = root.classList.contains('vw-idle');
      const safeB = safeProbe.offsetHeight;
      const Ht = Math.floor((theatre && idle ? innerHeight - safeB - 6 : ctrlTop - 6) - top);
      if (focus) {
        lay = 'lay-focus';
        F = Math.min(availW, ((theatre ? Ht : availH) * 4) / 3);
      } else if (theatre) {
        lay = 'lay-theatre';
        F = Math.min((Ht * 4) / 3, availW * 0.64);
        FH = F * 0.75;
        // very wide, very short screens (a folded Fold): the front tile may trim
        // a little of the sky and the bonnet to keep at least 55% of the width
        if (idle && F < 0.55 * innerWidth) {
          F = Math.min(0.56 * innerWidth, Ht * 1.6, availW * 0.64);
          FH = Ht;
        }
        F = Math.floor(F);
        FH = Math.floor(FH);
        // the mirror stays a 44 px tall tap target; on a small front it is narrower (cropped)
        M = Math.min(300, Math.max(120, Math.floor(F * 0.42)));
      } else {
        const fw = biggest((f) => hWide(f) <= availH, (f) => wWide(f) <= availW);
        const ft = biggest((f) => hTall(f) <= availH, (f) => f <= availW && (f - 3 * g) / 4 >= T);
        lay = ft > fw * 1.15 ? 'lay-tall' : 'lay-wide';
        F = lay === 'lay-tall' ? ft : fw;
      }
      F = Math.max(100, Math.floor(F));
      const S = lay === 'lay-wide' ? Math.max(T, Math.floor(F * 0.42))
        : lay === 'lay-tall' ? Math.floor((F - 3 * g) / 4)
        : lay === 'lay-theatre' ? Math.max(T, Math.floor(Math.min((availW - F - 2 * g) / 2, ((FH - g) / 2) * 4 / 3)))
        : F;
      cockpit.classList.remove('lay-wide', 'lay-tall', 'lay-focus', 'lay-theatre');
      cockpit.classList.add(lay);
      // a small front camera (a phone, a short window) keeps only the speed of the HUD, so the
      // picture is not hidden under the gear, blinker, pedal and GPS tags
      const frontH = FH ?? F * 0.75;
      cockpit.classList.toggle('compact', frontH < 300);
      cockpit.classList.toggle('tiny', frontH < 160);
      const wasTheatre = root.classList.contains('vw-theatre');
      root.classList.toggle('vw-theatre', theatre);
      // the page's own padding changes with it: measure again
      if (wasTheatre !== theatre) fit();
      cockpit.style.setProperty('--F', `${F}px`);
      cockpit.style.setProperty('--S', `${S}px`);
      cockpit.style.setProperty('--g', `${g}px`);
      cockpit.style.setProperty('--FH', `${FH ?? Math.round(F * 0.75)}px`);
      cockpit.style.setProperty('--M', `${M ?? Math.round(F * 0.66)}px`);
      // small tiles get the short codes
      for (const k of CAMS) camEl(k).classList.toggle('small', camEl(k).offsetWidth < 180);
      addCams(); // (now that they are laid out, their previews have a size)
    }
    // the bottom safe area, measured once by a probe
    const safeProbe = document.createElement('div');
    safeProbe.className = 'safe-probe';
    document.body.append(safeProbe);
    const sizes = new ResizeObserver(() => fit());
    sizes.observe(ctrlEl);
    sizes.observe(stageEl);
    sizes.observe(q('.vw-top'));
    sizes.observe(q('#vw-hours'));
    // (the car data's bar comes, goes and changes size: the cameras fit again)
    let dataSeen = null;
    const dataWatch = new MutationObserver(() => {
      const d = carData();
      if (d === dataSeen) return;
      if (dataSeen) sizes.unobserve(dataSeen);
      dataSeen = d;
      if (d) sizes.observe(d);
      fit();
    });
    if (stageEl.parentElement) dataWatch.observe(stageEl.parentElement, { childList: true });
    addEventListener('resize', fit);

    // ---------- the bar and the dock hide while playing ----------
    let idleTimer = 0;
    let hover = false;
    let wokeAt = 0;
    const dockEl = document.getElementById('dock');
    function arm() {
      clearTimeout(idleTimer);
      if (playing && !dead) idleTimer = setTimeout(sleep, 2500);
    }
    function showBars() {
      clearTimeout(idleTimer);
      if (root.classList.contains('vw-idle')) {
        root.classList.remove('vw-idle');
        fit();
      }
    }
    function sleep() {
      if (dead || !playing) return;
      const a = document.activeElement;
      const keyFocus = a && (ctrlEl.contains(a) || dockEl.contains(a)) && a.matches(':focus-visible');
      if (hover || keyFocus || ctrlEl.classList.contains('more-open') || document.querySelector('dialog[open]') || !more.hidden) {
        arm();
        return;
      }
      root.classList.add('vw-idle');
      fit();
    }
    const more = document.getElementById('more');
    const wake = (e) => {
      if (dead) return;
      // a mouse over the bar or the dock keeps them (judged on every move:
      // leave events are not always sent when the pointer jumps)
      if (e?.type === 'pointermove' && e.pointerType === 'mouse') hover = ctrlEl.contains(e.target) || dockEl.contains(e.target);
      if (root.classList.contains('vw-idle')) {
        root.classList.remove('vw-idle');
        fit();
        if (e?.type === 'pointerdown' || e?.type === 'touchstart') wokeAt = Date.now();
      }
      arm();
    };
    // the tap that brings the bar back does only that
    const swallow = (e) => {
      if (Date.now() - wokeAt < 600 && e.target.closest?.('.cockpit')) {
        e.stopPropagation();
        e.preventDefault();
      }
      wokeAt = 0;
    };
    const ACTIVITY = ['pointermove', 'pointerdown', 'keydown', 'wheel', 'touchstart'];
    for (const t of ACTIVITY) document.addEventListener(t, wake, { capture: true, passive: true });
    document.addEventListener('click', swallow, true);
    const vids = Object.fromEntries(CAMS.map((c) => [c, $(`.cam[data-cam="${c}"] video`, cockpit)]));
    // while the scrubber is dragged: the clip and time under the pointer
    let scrubPos = null;
    const scrubber = createScrubber();
    const camEl = (c) => $(`.cam[data-cam="${c}"]`, cockpit);
    const note = (c, html) => {
      const n = $('.cam-note', camEl(c));
      n.hidden = !html;
      n.innerHTML = html || '';
    };

    // ---------- loading what to play ----------
    async function detail(id) {
      return api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings/${encodeURIComponent(id)}`);
    }
    let partOf = ''; // "2 of 3 recordings" when the rest of the day could not be loaded
    async function listDay(d) {
      const out = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings?date=${encodeURIComponent(d)}&limit=500`);
      out.recordings.sort((a, b) => String(a.start).localeCompare(String(b.start)));
      return out;
    }
    async function loadDayList(d) {
      try {
        const out = await listDay(d);
        dayRecs = out.recordings;
        state.viewerDates = out.dates || [];
      } catch {
        dayRecs = [];
      }
    }
    function drawList() {
      q('#list-title').textContent = day ? `${dayTitle(day)}` : 'Recordings';
      q('#vw-list').innerHTML = dayRecs.length ? dayRecs.map((r) => `<button class="vw-item${r.id === recId ? ' on' : ''}" type="button" data-rec="${esc(r.id)}" aria-pressed="${r.id === recId}">
        <img class="thumb-img" loading="lazy" alt="" src="/api/vehicles/${encodeURIComponent(v.id)}/recordings/${encodeURIComponent(r.id)}/thumbnail">
        <span>${esc(timeOf(r.start))}${r.end !== r.start ? `–${esc(timeOf(r.end))}` : ''}<small>${esc(r.category)} · ${r.clipCount === 0 ? 'No camera clips' : footMinutes(r.minutes)}${r.protected ? ' · protected' : ''}</small></span></button>`).join('')
        + `<a class="vw-item${recId || hour !== null ? '' : ' on'}" href="#/viewer/${encodeURIComponent(v.id)}/day/${encodeURIComponent(day || '')}">${icon('film')}<span>The whole day<small>every recording in order</small></span></a>` : '<p class="muted">No recordings.</p>';
      const dates = state.viewerDates || [];
      const i = dates.indexOf(day);
      q('#day-prev').disabled = i < 0 || i >= dates.length - 1;
      q('#day-next').disabled = i <= 0;
    }

    // ---------- the hours of the day ----------
    const hoursUrl = () => `/api/vehicles/${encodeURIComponent(v.id)}/hours?date=${encodeURIComponent(day)}`;
    async function loadHours() { hours = await api(hoursUrl()).catch(() => null); }
    const details = new Map(); // recording -> its detail, so going between hours asks once
    /** What there is to play of the day: one hour of it, or all of it (h null). */
    async function readClips(h) {
      // (the hours know the drive that began the day before, which the day's list does not)
      const rows = () => (hours ? recordingsOf(hours, h) : dayRecs);
      const got = await wholeDay(rows(), async (r) => {
        if (!details.has(r.id)) details.set(r.id, await detail(r.id));
        return details.get(r.id);
      }, async () => {
        await Promise.all([hours && api(hoursUrl()).then((x) => { hours = x; }), listDay(day).then((x) => { dayRecs = x.recordings; })]);
        return rows();
      }, { atOnce: 6 });
      const { recs } = got;
      if (got.missing && !dead) toast(missingText(got.missing, got.of), 'bad');
      const all = inOrder(recs.flatMap(clipsOf));
      // (the whole day: without the evening before of a drive that ran into it)
      return { recs, all, list: h === null ? all.filter((c) => c.key.slice(0, 10) >= day) : clipsOfHour(all, day, h), part: got.missing ? `${recs.length} of ${got.of} recordings` : '' };
    }
    /** Put a playlist in place: list is what plays, of all the clips of recs. */
    function usePlaylist({ recs, all, list, part = '' }) {
      clips = list;
      partOf = part;
      const startOf = (c) => c.at - (c.lateS || 0) * 1000;
      // (until its real length is known: up to where the next one starts, a minute at most. The hour
      // that comes twice starts again)
      const turned = (a, b) => (b.clockBack && !a.clockBack ? 3600 : 0);
      durations = clips.map((c, k) => (clips[k + 1] ? Math.min(60, Math.max(1, (startOf(clips[k + 1]) - startOf(c)) / 1000 + turned(c, clips[k + 1]))) : 60));
      events = [];
      // (every recording's: a minute two of them hold is in the playlist once)
      for (const rec of recs) {
        const at = stampMs(rec.eventAt);
        // (an event whose clips are gone has no place here)
        const own = clipsOf(rec);
        if (!fin(at) || !own.length) continue;
        const again = own[own.length - 1].clockBack;
        let of = null;
        for (const c of all) if (startOf(c) <= at && (again || !c.clockBack)) of = c;
        // (an event of another hour is not in this one)
        const ci = of ? clips.indexOf(of) : -1;
        if (ci >= 0) events.push({ clip: ci, offset: Math.min(durations[ci], (at - startOf(clips[ci])) / 1000), why: rec.event?.reason || '' });
      }
    }
    function drawHours() {
      const box = q('#vw-hours');
      const html = hourButtonsHtml(hours ? hours.hours : recId ? [] : hoursIn(clips, day), recId ? -1 : hour, clockPref.h24, { button: 'btn sm' });
      box.hidden = !html;
      box.innerHTML = html;
      // (the chosen one in sight, on a phone too)
      const on = $('[aria-pressed="true"]', box);
      if (on) on.parentElement.scrollLeft = on.offsetLeft - on.parentElement.offsetLeft - 60;
    }
    /** Which button is down, without drawing them again (the keyboard stays where it is). */
    function pressHour(h) {
      for (const b of $$('[data-dh-hour]', q('#vw-hours'))) b.setAttribute('aria-pressed', String(b.dataset.dhHour === String(h ?? '')));
    }
    const dayAddress = () => history.replaceState(null, '', `#/viewer/${encodeURIComponent(v.id)}/day/${encodeURIComponent(day)}${hour === null ? '' : `?hour=${String(hour).padStart(2, '0')}`}`);
    // HW3 or HW4 from the footage itself, as the built-in Viewer does: only
    // HW4 cars record the pillar cameras, so without them the cockpit has no
    // pillar windows and the repeaters stand beside the front camera
    const fitPillars = () => cockpit.classList.toggle('hw3', !clips.some((c) => c.cams.left_pillar || c.cams.right_pillar));
    let hourSeq = 0;
    /** Another hour of the day, or all of it (null): what is on screen stays when it is in there. to: { clip, second, play } to go to. */
    async function showHour(h, to = null) {
      const mine = ++hourSeq;
      const back = () => pressHour(recId ? -1 : hour);
      pressHour(h);
      let got;
      try {
        got = await readClips(h);
      } catch (err) {
        if (!dead && mine === hourSeq) { back(); toast(err.message, 'bad'); }
        return;
      }
      if (dead || mine !== hourSeq) return;
      if (!got.list.length) { back(); toast('There is no footage there any more.', 'bad'); return; }
      const was = clips[index];
      const t = now();
      const len = durations[index];
      const run = to?.play || playing || wanted === pauses;
      recId = null;
      hour = h;
      usePlaylist(got);
      scrubPos = null;
      let at = null;
      if (to) {
        const i = indexOfKey(clips, to.clip);
        if (i >= 0) at = { index: i, t: to.second };
      } else at = sameMoment(clips, was, t);
      routed.clear();
      map.clearRoute();
      // the same videos: they just go on
      if (at && !to && !waitBack && CAMS.every((k) => clips[at.index].cams[k] === was.cams[k])) {
        index = at.index;
        durations[index] = len;
        if (telem) { routed.add(clips[index]); map.addRoute(clips[index].key, telem.rec); }
        title();
        paint();
      } else loadClip(at?.index ?? 0, at?.t ?? 0, run);
      // (marks set in an open panel follow their clips)
      if (!xp.isOpen()) xp.reset();
      moments.refresh(); // (this hour's late names are known now)
      dayAddress();
      drawList();
      fitPillars();
      fit();
      loadLengths();
      loadRoute();
    }
    const offHours = wireHours(q('#vw-hours'), { onHour: (h) => showHour(h) });

    async function setup() {
      let target = params[1] || null;
      if (!params[0] || params[0] !== v.id) target = null;
      if (target === 'day') {
        day = params[2];
        recId = null;
        hour = readHour(query?.get('hour'));
        await Promise.all([loadDayList(day), loadHours()]);
        if (hour !== null && hours?.hours.length && !hours.hours.some((h) => h.hour === hour)) {
          if (!dead) toast(`There is no footage from ${hourLabel(hour, clockPref.h24)} that day. This is the whole day.`);
          hour = null;
          if (!dead) dayAddress();
        }
        usePlaylist(await readClips(hour));
      } else {
        if (!target) {
          // the newest recording (past events that hold no camera clips)
          const out = await api(`/api/vehicles/${encodeURIComponent(v.id)}/recordings?limit=60`);
          target = (out.recordings.find((r) => r.clipCount !== 0) || out.recordings[0])?.id || null;
          if (!target) return false;
        }
        const d = await detail(target);
        recId = d.id;
        day = d.day;
        details.set(d.id, d);
        const own = clipsOf(d);
        usePlaylist({ recs: [d], all: own, list: own });
        await Promise.all([loadDayList(day), loadHours()]);
      }
      return clips.length > 0;
    }

    // "Fri 6 Nov": the date on a phone, beside the category
    const shortDay = (d) => { const p = dayParts(d); return [p.wd, p.dd, p.mon].filter(Boolean).join(' '); };
    function title() {
      const c = clips[index];
      const rec = c?.rec;
      const shown = recId ? rec?.day : day; // (a drive can have begun the day before)
      // (a recording is named by its first clip, which may be named late)
      const first = clips[0]?.lateS ? wall(timeAfter(clips[0].key, 0, clips[0].lateS), false) : timeOf(rec?.start);
      const part = recId ? first : `${hour !== null ? hourLabel(hour, clockPref.h24) : `${rec?.day === day ? `${timeOf(rec.start)} · ` : ''}whole day`}${partOf ? `, ${partOf}` : ''}`;
      q('#vw-title').innerHTML = rec
        ? `<span class="chip ${rec.category === 'Sentry' ? 'magenta' : rec.category === 'Saved' ? 'green' : 'teal'}">${esc(rec.category)}</span><span class="vw-date"><span class="d-long">${esc(dayTitle(shown))}</span><span class="d-short">${esc(shortDay(shown))}</span></span><span class="muted">${esc(part)}</span>`
        : '';
      // its recording in Footage, where it is protected or deleted (a drive from the evening before is on its own day)
      const foot = q('#vw-foot');
      foot.hidden = !c;
      if (c) foot.href = `#/footage/${encodeURIComponent(rec?.day || day)}?at=${encodeURIComponent(c.key)}${rec?.id ? `&rec=${encodeURIComponent(rec.id)}` : ''}`;
      const why = rec?.event ? eventText(rec.event, NAMES) : '';
      q('#vw-why').innerHTML = rec ? `${why ? `<span class="chip">${esc(why)}</span>` : ''}${rec.event?.city ? `<span class="muted small">${icon('pin', 'ico-sm')} ${esc([rec.event.street, rec.event.city].filter(Boolean).join(', '))}</span>` : ''}` : '';
    }

    // ---------- playback ----------
    function pickMaster() {
      master = camsHere().find((k) => !vids[k].dataset.bad) || null;
      return master;
    }
    // With one camera large the others are not on screen: they are not loaded
    // (each would be read, sent and decoded for nothing), but for the one that
    // leads. A clip with `all` set needs every camera: its loaded ones could not be played.
    const resting = new Set(); // the cameras of this clip that are not loaded
    const recorded = (c) => CAMS.filter((k) => c?.cams[k]);
    // the camera shown large: the one asked for, or one this clip has when it has no video of
    // that one (the choice stays, for the next clip that does); null with all of them on screen
    const large = (c = clips[index]) => (focus ? biggest(c?.cams, focus, CAMS) : null);
    const camsFor = (c) => recorded(c).filter((k, i) => !focus || c.all || i === 0 || k === large(c));
    function camsHere() { return recorded(clips[index]).filter((k) => !resting.has(k)); }
    // a camera comes on screen that is not loaded: it opens where the others are,
    // under the preview of that second, and sync() starts it with them
    function addCams() {
      if (!resting.size || !master || waitBack) return;
      const c = clips[index];
      const cams = camsFor(c).filter((k) => resting.has(k));
      if (!cams.length) return;
      const t = now();
      for (const k of cams) {
        resting.delete(k);
        vids[k].src = media(c.cams[k]);
        vids[k].playbackRate = opts.speed;
        vids[k].currentTime = t;
      }
      if (scrubPos) return; // (the previews are the drag's)
      scrubber.show(CAMS.map((k) => ({ video: vids[k], src: c.cams[k] })), t);
      if (pendingAt === null) scrubber.release(CAMS.map((k) => vids[k])); // (else loadClip does)
    }

    // A clip that cannot be opened while the playlist plays is skipped (a
    // damaged file: Tesla leaves one when the car powers down mid-clip), so
    // a whole day plays on. Three in a row stop it: then it is the browser
    // that cannot play the format, and the message says so.
    const MAX_SKIPS = 3;
    let skipped = 0;
    function skip(why) {
      if (index >= clips.length - 1 || skipped >= MAX_SKIPS) return false;
      skipped++;
      toast(`Skipped the clip at ${startText(clips[index])}: ${why}`, 'bad');
      loadClip(index + 1, 0, true);
      return true;
    }
    let clipSeq = 0;
    let masterFailed = null; // what loadClip does when the master's file is damaged
    let pauses = 0; // a pause while a clip change waits for its cameras keeps it paused
    let pendingAt = null; // the second asked for while a clip loads (its videos still say 0)
    let waitBack = null; // waiting for a clip the server could not send
    let wanted = -1; // `pauses` when a clip was opened to play (the same still: it is to play)
    function loadClip(i, at = 0, autoplay = playing, eventOffset = null) {
      const mine = ++clipSeq;
      const pausedBefore = pauses; // (a pause from here on keeps it paused)
      waitBack?.();
      waitBack = null;
      pendingAt = Math.max(0, at);
      wanted = autoplay ? pauses : -1;
      index = Math.max(0, Math.min(clips.length - 1, i));
      const c = clips[index];
      if (focus) showLarge();
      const load = camsFor(c);
      resting.clear();
      for (const k of CAMS) {
        const el = vids[k];
        delete el.dataset.bad;
        const cam = camEl(k);
        if (c.cams[k]) {
          cam.classList.remove('missing');
          note(k, '');
          if (load.includes(k)) {
            el.src = media(c.cams[k]);
            el.playbackRate = opts.speed;
          } else {
            resting.add(k);
            el.removeAttribute('src');
            el.load();
          }
        } else {
          el.removeAttribute('src');
          el.load();
          cam.classList.add('missing');
          note(k, `<b>${NAMES[k]}</b><span>not recorded in this clip</span>`);
        }
      }
      pickMaster();
      // scrub previews of this clip and its neighbours, ready before a drag
      scrubber.warm([c, clips[index + 1], clips[index - 1]].flatMap((x) => (x ? Object.values(x.cams) : [])));
      // a picture at once: the preview of this second until the videos show theirs
      scrubber.show(CAMS.map((k) => ({ video: vids[k], src: c.cams[k] })), at);
      masterFailed = null;
      if (!master) pendingAt = null;
      if (!master && autoplay && skip('it has no video.')) return;
      let started = false;
      const start = () => {
        if (started || mine !== clipSeq || dead) return;
        started = true;
        const len = vids[master]?.duration;
        if (fin(len) && len > 0) durations[index] = len;
        at = now(); // (moved on while it loaded: there)
        pendingAt = null;
        if (autoplay) skipped = 0;
        // (a camera already there is not sent a seek: even one to where it is
        // throws its decoded frames away, about half a second for six)
        // A shortened recording can end before the event in its metadata.
        const startAt = eventOffset !== null && eventOffset > vids[master].duration ? 0 : Math.max(0, at);
        for (const k of camsHere()) {
          try { if (Math.abs(vids[k].currentTime - startAt) > 0.01) vids[k].currentTime = startAt; } catch { /* not ready */ }
        }
        scrubber.release(CAMS.map((k) => vids[k]));
        // the next clip loads in this one's last seconds (camSync.clipAhead)
        // (the next one then: the playlist can have become another hour's)
        ahead.follow(vids[master], () => { const next = clips[index + 1]; dataAhead(next); return camsFor(next).map((k) => media(next.cams[k])); });
        // every camera ready first, so they start as one
        const ready = readyTogether(camsHere().map((k) => vids[k]));
        if (!autoplay) {
          paint();
          ready.then(() => {
            if (mine !== clipSeq || dead) return;
            ahead.clear();
            // (some clips begin with an empty green picture or two: it stands past those)
            if (!playing && !scrubPos) skipEmpty([vids[master], ...camsHere().map((k) => vids[k])], { alive: () => mine === clipSeq && !dead && !playing && !scrubPos });
          });
          return;
        }
        ready.then(() => {
          if (mine !== clipSeq || dead || pauses !== pausedBefore) return;
          ahead.clear();
          // (the page was hidden while it loaded: nothing plays unseen, except a camera popped out)
          if (document.hidden && !document.pictureInPictureElement) { pause(); return; }
          play();
        });
      };
      // the master starts the clip; when its file is damaged the next camera
      // does, or the previews would stay over the others
      const whenOpen = () => {
        if (!master) return;
        if (vids[master].readyState >= 1) start();
        else vids[master].addEventListener('loadedmetadata', start, { once: true });
      };
      masterFailed = () => {
        pickMaster();
        if (!started) whenOpen();
        else if (master && playing) play();
      };
      whenOpen();
      title();
      loadTelemetry();
      paint();
    }

    function play() {
      if (!clips.length) return;
      // (no camera could be opened: loaded again, the connection may be back)
      if (!master && camsHere().length) { loadClip(index, now(), true); return; }
      playing = true;
      sky?.hold('video', true);
      for (const k of camsHere()) {
        if (vids[k].dataset.bad) continue;
        vids[k].playbackRate = opts.speed;
        if (master && pastEnd(vids[master], vids[k])) continue;
        vids[k].play().catch(() => {});
      }
      sync();
      paintPlay();
      root.classList.add('vw-playing');
      arm();
    }
    function pause() {
      pauses++;
      playing = false;
      sky?.hold('video', false);
      for (const k of CAMS) vids[k].pause();
      clearTimeout(syncTimer);
      paintPlay();
      root.classList.remove('vw-playing');
      showBars();
    }
    function toggle() { if (playing) pause(); else play(); }

    // The camera popped out while this tab is behind another: a browser may stop the videos nobody
    // sees, so then the one still seen leads, and its end opens the next clip.
    const popped = () => (document.hidden && document.pictureInPictureElement ? camsHere().find((k) => vids[k] === document.pictureInPictureElement && !vids[k].dataset.bad) : null) || null;

    function sync() {
      clearTimeout(syncTimer);
      if (!playing || dead) return;
      const lead = popped() || master;
      const m = lead && vids[lead];
      if (m) {
        for (const k of camsHere()) {
          const el = vids[k];
          if (k === lead || el.dataset.bad || el.readyState < 1) continue;
          if (!el.seeking) { try { syncTo(m, el, opts.speed); } catch { /* later */ } }
          // (an ended one would start again from its first picture)
          if (el.paused && !m.paused && !el.ended) el.play().catch(() => {});
        }
      }
      syncTimer = setTimeout(sync, 150);
    }

    const offsetOf = (i) => durations.slice(0, i).reduce((a, b) => a + b, 0);
    const totalDur = () => durations.reduce((a, b) => a + b, 0);
    function now() { return pendingAt ?? (master ? vids[master].currentTime || 0 : 0); }

    function seekGlobal(t) {
      const tot = totalDur();
      t = Math.max(0, Math.min(tot - 0.05, t));
      let i = 0;
      while (i < clips.length - 1 && t >= offsetOf(i + 1)) i++;
      const local = t - offsetOf(i);
      if (i !== index) loadClip(i, local, playing);
      else if (pendingAt !== null) pendingAt = local; // (still loading: it opens there)
      else for (const k of camsHere()) { try { vids[k].currentTime = local; } catch { /* not ready */ } }
      paint();
    }
    function step(frames) {
      pause();
      const f = tele.fps(telem) || 36;
      seekGlobal(offsetOf(index) + now() + frames / f);
    }
    function nextClip(dir) {
      if (index + dir < 0 || index + dir >= clips.length) return;
      loadClip(index + dir, 0, playing);
    }

    // ---------- painting ----------
    function paintPlay() {
      const b = q('#c-play');
      b.innerHTML = icon(playing ? 'pause' : 'play');
      b.setAttribute('aria-label', playing ? 'Pause (Space)' : 'Play (Space)');
    }
    let drawnMarks = '';
    function paint() {
      if (dead) return;
      const tot = totalDur();
      const pos = scrubPos ? offsetOf(scrubPos.i) + scrubPos.off : offsetOf(index) + now();
      const f = tot ? Math.min(1, pos / tot) : 0;
      q('#fill').style.width = `${(f * 100).toFixed(3)}%`;
      q('#knob').style.left = `${(f * 100).toFixed(3)}%`;
      q('#time').textContent = `${clock(pos)} / ${clock(tot)}`;
      const s = q('#scrub');
      s.setAttribute('aria-valuemax', String(Math.round(tot)));
      s.setAttribute('aria-valuenow', String(Math.round(pos)));
      s.setAttribute('aria-valuetext', `${clock(pos)} of ${clock(tot)}`);
      // hundreds of clips (a whole day): no dividers, which would fill the track
      const dividers = clips.length > 1 && clips.length <= (q('#track').clientWidth || 800) / 6;
      const recordedEvents = events.filter((e) => e.offset <= durations[e.clip]);
      const marks = clips.length > 1 || recordedEvents.length ? `${(dividers ? clips.slice(1) : []).map((c, i) => `<span class="scrub-clip" style="left:${((offsetOf(i + 1) / tot) * 100).toFixed(2)}%"></span>`).join('')}${recordedEvents.map((e) => `<span class="scrub-event" title="Event" style="left:${(((offsetOf(e.clip) + e.offset) / tot) * 100).toFixed(2)}%"></span>`).join('')}` : '';
      if (marks !== drawnMarks) {
        $$('.scrub-clip, .scrub-event', ctrlEl).forEach((x) => x.remove());
        q('#track').insertAdjacentHTML('beforeend', marks);
        drawnMarks = marks;
      }
      const c = clips[index];
      q('#clipline').textContent = c ? `Clip ${index + 1} of ${clips.length} · ${startText(c)} · ${plural(recorded(c).length, 'camera')}` : '';
      q('#c-prev').disabled = index <= 0;
      q('#c-next').disabled = index >= clips.length - 1;
      paintHud();
    }

    // The next clip's driving data ahead of time, so speed and gear are there when it starts
    // (telemetry.js keeps it, and asks again at the clip change if it failed here).
    function dataAhead(next) {
      const path = dataPath(next);
      if (path) tele.load(path).catch(() => {});
    }
    async function loadTelemetry() {
      const c = clips[index];
      const path = dataPath(c);
      telem = null;
      telemFor = path;
      paintHud();
      if (!path) return;
      const t = await tele.load(path).catch(() => undefined); // (undefined: it could not be read)
      if (dead || telemFor !== path) return;
      telem = t || null;
      if (t !== undefined) { routed.add(c); map.addRoute(c.key, t?.rec); }
      paintHud();
      if (clips[index] === c) dataAhead(clips[index + 1]);
    }
    const routed = new Set(); // the clips whose route the map has
    // every clip's length from the server's speed index (one reading a
    // second): the last clip of a drive is often well under a minute
    async function loadLengths() {
      for (const day of new Set(clips.map((c) => String(c.key).slice(0, 10)))) {
        try {
          const { speeds } = await api(`/api/vehicles/${encodeURIComponent(v.id)}/speeds?date=${encodeURIComponent(day)}`);
          if (dead) return;
          clips.forEach((c, k) => {
            const sp = c.cams.front && speeds?.[c.cams.front];
            if (k !== index && Array.isArray(sp) && sp.length) durations[k] = sp.length;
          });
        } catch { /* a minute each stands */ }
      }
      paint();
    }
    // the rest of the playlist's route, a few clips at a time, nearest to what plays first
    async function loadRoute() {
      const list = clips; // (another hour chosen: that one's own run goes on)
      const left = list.map((_, k) => k);
      const tries = new Map();
      await mapSeen;
      while (left.length && !dead && clips === list) {
        left.sort((a, b) => Math.abs(a - index) - Math.abs(b - index));
        let failed = false;
        await Promise.all(left.splice(0, 4).map(async (k) => {
          const c = list[k];
          if (routed.has(c)) return;
          try {
            const line = await tele.route(c.cams.front || Object.values(c.cams)[0]);
            if (dead || clips !== list || routed.has(c)) return;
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
    function paintHud() {
      map.setPosition(telem ? tele.at(telem, now() * 1000) : null);
      const hud = q('#hud');
      if (!opts.tele || !telem) {
        hud.hidden = true;
        return;
      }
      const r = tele.at(telem, now() * 1000);
      if (!r) { hud.hidden = true; return; }
      hud.hidden = false;
      // (negative in reverse)
      const sp = fin(r.speed) ? Math.abs(r.speed) * (opts.unit === 'mph' ? 2.23694 : 3.6) : null;
      hud.innerHTML = `<div class="hud-speed"><b>${sp === null ? '—' : Math.round(sp)}</b><span>${opts.unit === 'mph' ? 'mph' : 'km/h'}</span></div>
        <div class="hud-row"><span class="hud-tag on">${esc(r.gear)}</span><span class="hud-tag${r.pilot !== 'Off' ? ' on' : ''}">${esc(r.pilot === 'Off' ? 'Manual' : r.pilot)}</span></div>
        <div class="hud-row"><span class="hud-tag blink${r.left ? ' on' : ''}" aria-label="Left blinker">◀</span><span class="hud-tag"><svg class="ico hud-wheel" style="transform:rotate(${fin(r.steer) ? Math.max(-540, Math.min(540, r.steer)).toFixed(0) : 0}deg)" aria-hidden="true"><use href="#i-wheel"/></svg>${fin(r.steer) ? `${Math.round(r.steer)}°` : ''}</span><span class="hud-tag blink${r.right ? ' on' : ''}" aria-label="Right blinker">▶</span></div>
        <div class="hud-row"><span class="hud-tag${r.brake ? ' brake' : ''}">${r.brake ? 'Brake' : 'No brake'}</span><span class="hud-tag">Pedal ${fin(r.accel) ? Math.round(telem.pedal(r.accel)) : 0}%</span></div>
        ${fin(r.lat) && fin(r.lon) && (r.lat || r.lon) ? `<div class="hud-row"><span class="hud-tag">${icon('pin')}${r.lat.toFixed(5)}, ${r.lon.toFixed(5)}${fin(r.heading) ? ` · ${Math.round(r.heading)}°` : ''}</span></div>` : ''}`;
    }

    function setFocus(cam) {
      // (a tap on the large one, also when it stands in for the one asked for: all of them)
      focus = cam && large() !== cam ? cam : null;
      q('#c-all').hidden = !focus;
      showLarge();
    }
    function showLarge() {
      const big = large();
      CAMS.forEach((k) => {
        const el = camEl(k);
        el.classList.toggle('focused', k === big);
        el.setAttribute('aria-label', `${NAMES[k]} camera: ${k === big ? 'show all cameras' : 'focus'}`);
      });
      fit();
    }

    // ---------- video events ----------
    for (const k of CAMS) {
      const el = vids[k];
      el.addEventListener('error', async () => {
        const src = el.getAttribute('src');
        if (!src) return;
        const mine = clipSeq;
        const stoppedAt = pendingAt ?? (el.currentTime || 0);
        el.dataset.bad = '1';
        if (k === master) masterFailed?.();
        // a lost connection is not a damaged file
        const readable = await fileAnswers(src);
        if (dead || mine !== clipSeq || el.getAttribute('src') !== src) return;
        if (!readable) {
          const away = shareAway(src);
          note(k, away ? '<b>The footage share is away</b><span>The server cannot reach it right now.</span>' : '<b>The connection was lost</b><span>The server could not send this video.</span>');
          if (waitBack || !camsHere().every((c) => vids[c].dataset.bad)) return;
          // every camera: the clip waits here and opens again by itself
          const resume = playing || wanted === pauses;
          pause();
          const paused = pauses;
          pendingAt = stoppedAt;
          waitBack = whenBack(src, () => { if (!dead && mine === clipSeq) loadClip(index, now(), resume && pauses === paused); });
          q('#clipline').textContent = away ? 'The footage share is away: the server cannot reach it right now. This clip opens by itself when the share is back.'
            : 'The connection was lost: the server could not send this clip. It opens by itself when the connection is back.';
          return;
        }
        const codec = clips[index]?.codecs[k];
        note(k, `<b>This browser can’t play this video</b><span>${esc(cannotPlay(codec))}</span><a class="btn sm" href="${esc(el.getAttribute('src'))}" download>${icon('download')} Download</a>`);
        if (!waitBack && camsHere().every((c) => vids[c].dataset.bad)) {
          if (resting.size) {
            // a camera that was not loaded may still have this minute
            clips[index].all = true;
            loadClip(index, stoppedAt, playing || wanted === pauses);
            return;
          }
          pendingAt = null;
          if (playing && skip('the files are damaged or this browser cannot play them.')) return;
          pause();
          q('#clipline').textContent = 'This clip can’t be played: the files may be damaged, or this browser can’t play the format.';
        }
      });
      el.addEventListener('timeupdate', () => { if (k === master) paint(); });
      el.addEventListener('loadedmetadata', () => {
        if (k === master && fin(el.duration) && el.duration > 0) {
          if (playing) skipped = 0;
          durations[index] = el.duration;
          paint();
        }
      });
      el.addEventListener('ended', () => {
        if (!el.ended || (k !== master && k !== popped())) return; // (not ended: the next clip is in it already)
        if (index < clips.length - 1) loadClip(index + 1, 0, true);
        else pause();
      });
      // a smooth HUD while playing
      if (el.requestVideoFrameCallback) {
        const frame = () => {
          if (dead) return;
          if (k === master && telem) paintHud();
          el.requestVideoFrameCallback(frame);
        };
        el.requestVideoFrameCallback(frame);
      }
    }

    // ---------- controls ----------
    const scrub = q('#scrub');
    let dragging = false;
    // dragging: previews of the second under the pointer at once, the real
    // seek one at a time within the loaded clip, another clip on letting go
    const scrubTo = (e) => {
      const r = q('#track').getBoundingClientRect();
      const f = Math.max(0, Math.min(1, (e.clientX - r.left) / r.width));
      const tot = totalDur();
      const t = Math.max(0, Math.min(tot - 0.05, f * tot));
      let i = 0;
      while (i < clips.length - 1 && t >= offsetOf(i + 1)) i++;
      const off = t - offsetOf(i);
      scrubPos = { i, off };
      const c = clips[i];
      scrubber.show(CAMS.map((k) => ({ video: vids[k], src: c?.cams[k] })), off);
      if (i === index) scrubber.seek(camsHere().map((k) => vids[k]), off);
      paint();
    };
    const scrubEnd = () => {
      if (!dragging) return;
      dragging = false;
      const to = scrubPos;
      scrubPos = null;
      if (to && to.i === index) { for (const k of camsHere()) { try { vids[k].currentTime = to.off; } catch { /* not ready */ } } paint(); } else if (to) loadClip(to.i, to.off, playing);
      scrubber.release(CAMS.map((k) => vids[k]));
    };
    scrub.addEventListener('pointerdown', (e) => { dragging = true; scrub.setPointerCapture(e.pointerId); scrubTo(e); });
    scrub.addEventListener('pointermove', (e) => { if (dragging) scrubTo(e); });
    scrub.addEventListener('pointerup', scrubEnd);
    // the frame and time under the pointer, above the bar (hover with a
    // mouse, while dragging on a phone)
    const tip = attachTimelineTip(scrub, (x) => {
      const r = q('#track').getBoundingClientRect();
      const tot = totalDur();
      if (!clips.length || !tot) return null;
      const t = Math.max(0, Math.min(tot - 0.05, Math.max(0, Math.min(1, (x - r.left) / r.width)) * tot));
      let i = 0;
      while (i < clips.length - 1 && t >= offsetOf(i + 1)) i++;
      const off = t - offsetOf(i);
      const c = clips[i];
      const src = c.cams[focus] || c.cams.front || Object.values(c.cams)[0];
      const at = timeAfter(c.key, off, c.lateS);
      return src ? { src, t: off, label: at ? wall(at) : clock(t) } : null;
    });
    scrub.addEventListener('pointercancel', scrubEnd);
    scrub.addEventListener('keydown', (e) => {
      if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
        e.preventDefault();
        e.stopPropagation();
        seekGlobal(offsetOf(index) + now() + (e.key === 'ArrowLeft' ? -5 : 5));
      }
    });

    const speedSel = q('#c-speed');
    const setSpeed = (s) => {
      opts.speed = s;
      store.set('speed', s);
      speedSel.value = String(s);
      for (const k of CAMS) vids[k].playbackRate = s;
    };
    speedSel.addEventListener('change', () => setSpeed(Number(speedSel.value)));

    const onFull = () => {
      if (dead) return;
      if (document.fullscreenElement === stageEl) stageEl.append(ctrlEl);
      else document.body.append(ctrlEl);
      fit();
    };
    document.addEventListener('fullscreenchange', onFull);
    const full = async () => {
      const stage = stageEl;
      try {
        if (document.fullscreenElement) await document.exitFullscreen();
        else if (stage.requestFullscreen) await stage.requestFullscreen();
        else {
          const el = vids[large() || master || 'front'];
          el.webkitEnterFullscreen?.();
        }
      } catch { toast('Full screen isn’t available here.', 'bad'); }
    };

    const onClick = async (e) => {
      const t = e.target;
      if (t.closest('#c-play')) return toggle();
      if (t.closest('#c-back')) return seekGlobal(offsetOf(index) + now() - 5);
      if (t.closest('#c-fwd')) return seekGlobal(offsetOf(index) + now() + 5);
      if (t.closest('#c-prev')) return nextClip(-1);
      if (t.closest('#c-next')) return nextClip(1);
      if (t.closest('#c-full')) return full();
      if (t.closest('#c-more')) {
        const open = ctrlEl.classList.toggle('more-open');
        q('#c-more').setAttribute('aria-expanded', String(open));
        return fit();
      }
      if (t.closest('#c-all')) return setFocus(null);
      if (t.closest('#c-export')) return xp.toggle();
      if (t.closest('#c-hud')) {
        opts.tele = !opts.tele;
        store.set('hud', opts.tele);
        t.closest('#c-hud').setAttribute('aria-pressed', String(opts.tele));
        return paintHud();
      }
      if (t.closest('#c-unit')) return setUnit(opts.unit === 'mph' ? 'kmh' : 'mph');
      if (t.closest('#c-mirror')) {
        opts.mirror = !opts.mirror;
        store.set('mirror', opts.mirror);
        camEl('back').classList.toggle('mirror', opts.mirror);
        t.closest('#c-mirror').setAttribute('aria-pressed', String(opts.mirror));
        return undefined;
      }
      const rec = t.closest('[data-rec]');
      if (rec) return ctx.go(`#/viewer/${encodeURIComponent(v.id)}/${encodeURIComponent(rec.dataset.rec)}`);
      const dp = t.closest('#day-prev, #day-next');
      if (dp) {
        const dates = state.viewerDates || [];
        const i = dates.indexOf(day);
        const d = dates[i + (dp.id === 'day-prev' ? 1 : -1)];
        if (d) ctx.go(`#/viewer/${encodeURIComponent(v.id)}/day/${encodeURIComponent(d)}`);
        return undefined;
      }
      if (t.closest('.cam-note a')) return undefined;
      const cam = t.closest('.cam[data-cam]');
      if (cam && !cam.classList.contains('missing')) setFocus(cam.dataset.cam);
      return undefined;
    };
    body.addEventListener('click', onClick);
    ctrlEl.addEventListener('click', onClick);
    cockpit.addEventListener('keydown', (e) => {
      const cam = e.target.closest('.cam[data-cam]');
      if (cam && (e.key === 'Enter' || e.key === ' ')) {
        e.preventDefault();
        e.stopPropagation();
        if (!cam.classList.contains('missing')) setFocus(cam.dataset.cam);
      }
    });

    const onKey = (e) => {
      if (e.ctrlKey || e.metaKey || e.altKey || document.querySelector('dialog[open]')) return;
      if (e.target.closest?.('input, select, textarea')) return;
      const k = e.key;
      let hit = true;
      if (k === ' ' || k === 'k') { if (e.target.closest?.('button, a')) return; toggle(); }
      else if (k === 'ArrowLeft') seekGlobal(offsetOf(index) + now() - (e.shiftKey ? 1 : 5));
      else if (k === 'ArrowRight') seekGlobal(offsetOf(index) + now() + (e.shiftKey ? 1 : 5));
      else if (k === ',') step(-1);
      else if (k === '.') step(1);
      else if (k === '[') nextClip(-1);
      else if (k === ']') nextClip(1);
      else if (k === '-' || k === '_') setSpeed(SPEEDS[Math.max(0, SPEEDS.indexOf(opts.speed) - 1)]);
      else if (k === '+' || k === '=') setSpeed(SPEEDS[Math.min(SPEEDS.length - 1, SPEEDS.indexOf(opts.speed) + 1)]);
      else if (/^[1-6]$/.test(k)) { const c = CAMS[Number(k) - 1]; if (clips[index]?.cams[c]) { focus = null; setFocus(c); } }
      else if (k === '0' || (k === 'Escape' && focus)) setFocus(null);
      else if (k === 't') q('#c-hud').click();
      else if (k === 'm') q('#c-mirror').click();
      else if (k === 'f') full();
      else if (k === 'e') xp.toggle();
      else hit = false;
      if (hit) e.preventDefault();
    };
    document.addEventListener('keydown', onKey);
    // (not while a camera is popped out: that is watched in another tab)
    const stopHide = pauseWhenHidden(() => { if (playing) pause(); });

    // ---------- go ----------
    let ok = false;
    try {
      ok = await setup();
    } catch (err) {
      q('#vw-title').innerHTML = `<span class="note bad">${esc(err.message)}</span>`;
    }
    if (dead) { stopHide(); offHours(); tip.destroy(); moments.destroy(); extras.destroy(); slots.destroy(); map.destroy(); xp.destroy(); return {}; }
    drawList();
    if (ok) drawHours();
    fitPillars();
    fit();
    if (!ok) {
      ctrlEl.remove();
      map.destroy();
      xp.destroy();
      q('.vw-mappanel')?.remove();
      // (nothing loaded: no "Loading…" left in the title row)
      if (q('#vw-title .muted')?.textContent === 'Loading…') q('#vw-title').innerHTML = `<span class="vw-date">${esc(v.name)}</span>`;
      // (an event, or a day of them, that holds only event files: the vehicle can have other footage)
      const none = recId ? 'This event has no camera clips. Only its event files are here.' : dayRecs.length && dayRecs.every((r) => r.clipCount === 0) ? 'This day has no camera clips. Only event files are here.' : '';
      q('#vw-stage').innerHTML = empty(none ? 'Nothing to play' : 'Nothing to play yet', none || 'This vehicle has no recordings with camera clips here.', `<a class="btn" href="#/footage">${icon('film')} Footage</a>`);
    } else {
      // an event: start a little before it
      const ev = events[0];
      // a link to a moment (search by place): ?at=<clip>~<second>; what was asked to play (a drive,
      // Play in Footage unless motion is reduced on this device) plays at once: autoplay=1
      const auto = query?.get('autoplay') === '1';
      const [atClip, atSec] = String(query?.get('at') || '').split('~');
      const atIdx = atClip ? indexOfKey(clips, atClip) : -1;
      if (atIdx >= 0) loadClip(atIdx, Math.max(0, (Number(atSec) || 0) - 3), auto);
      else if (ev && recId) loadClip(ev.clip, Math.max(0, ev.offset - 8), auto && motionOK(), ev.offset);
      else loadClip(0, 0, auto && motionOK());
      moments.load(v.id, day || clips[0]?.key.slice(0, 10));
      paintPlay();
      fit();
      loadLengths();
      loadRoute();
      // Export on the Footage page: the panel, from the start of what is loaded to its end
      if (query?.get('export') === '1') xp.openWith();
    }

    function setUnit(u) {
      opts.unit = u;
      if (UNITS.metric() !== (u === 'kmh')) UNITS.set(u === 'kmh');
      const b = q('#c-unit');
      if (b) b.textContent = u === 'mph' ? 'mph' : 'km/h';
      moments.refresh();
      return paintHud();
    }
    // (flipped on the car data's button, another page or another tab)
    const offUnits = UNITS.onChange((m) => { if (!dead && (opts.unit === 'kmh') !== m) setUnit(m ? 'kmh' : 'mph'); });

    return {
      destroy() {
        dead = true;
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
        document.removeEventListener('keydown', onKey);
        stopHide();
        clearTimeout(syncTimer);
        for (const k of CAMS) {
          vids[k].pause();
          vids[k].removeAttribute('src');
          vids[k].load();
        }
        sky?.hold('video', false);
        clearTimeout(idleTimer);
        cancelAnimationFrame(fitRaf);
        root.classList.remove('vw-idle', 'vw-theatre', 'vw-playing');
        root.style.removeProperty('--ctrl-bottom');
        root.style.removeProperty('--ctrl-room');
        safeProbe.remove();
        sizes.disconnect();
        dataWatch.disconnect();
        removeEventListener('resize', fit);
        for (const t of ACTIVITY) document.removeEventListener(t, wake, { capture: true });
        document.removeEventListener('click', swallow, true);
        document.removeEventListener('fullscreenchange', onFull);
        ctrlEl.remove();
        if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
      }
    };
  }
};
