// Viewer: all six cameras of a recording, played together. Tap a camera to
// make it big, tap it again for the grid. Big, simple play controls, the
// driving data under the picture, and keyboard shortcuts.

import { api, esc, enc, icon, bytes, plural, dayTitle, dayShort, niceTime, CATEGORY, chip, emptyState, store, toast, fail, details, clockOf, hourOpts, clockPref, wall, footMinutes, reducedMotion } from '../core.js';
import { state, vehicle, setVehicle, vehiclePicker, vehicleById, on } from '../state.js';
import { go } from '../app.js';
import { thumbUrl, moveToBin, setProtected } from './footage.js';
import { telemetryFor, decodeRoute, at } from '../telemetry.js';
import { createViewerMap } from '/web/viewerMap.js';
import { createExportPanel } from '/web/exportPanel.js';
import { createScrubber, attachTimelineTip } from '/web/scrub.js';
import { createMoments } from '/web/moments.js';
import { attachViewerExtras, savedPosition, pauseWhenHidden } from '/web/viewerExtras.js';
import { eventText, reasonText } from '/web/eventWords.js';
import { cannotPlay } from '/web/codecWords.js';
import { createLayoutSlots } from '/web/layouts.js';
import { syncTo, pastEnd, readyTogether, skipEmpty, biggest, clipAhead, fileAnswers, shareAway, whenBack, whenSeen } from '/web/camSync.js';
import { clipOrder, inOrder, wholeDay, missingText } from '/web/playlist.js';
import { addHoursCss, hourLabel, hourOf, readHour, inHour, clipsOfHour, sameMoment, recordingsOf, hourButtonsHtml, wireHours } from '/web/dayHours.js';
import { pedalScale } from '/web/pedalScale.js';
import '/web/units.js';

// mph or km/h: the one choice of every page (web/units.js); the car data under the
// cameras shows °F with mph and °C with km/h. This Viewer's own older choice counts until one is made.
const UNITS = globalThis.SentryUnits;
const savedUnits = () => { const u = store.get('units', null); return u === 'kmh' ? true : u === 'mph' ? false : undefined; };

// laid out like the car: pillars and front on top, repeaters and back below
const CAMS = ['left_pillar', 'front', 'right_pillar', 'left_repeater', 'back', 'right_repeater'];
const CAM_WORD = { front: 'Front', back: 'Rear', left_repeater: 'Left side', right_repeater: 'Right side', left_pillar: 'Left pillar', right_pillar: 'Right pillar' };
const KEY_CAM = { 1: 'front', 2: 'back', 3: 'left_repeater', 4: 'right_repeater', 5: 'left_pillar', 6: 'right_pillar' };
const SPEEDS = [0.25, 0.5, 1, 1.5, 2, 4];
const CLIP_RE = /(\d{4}-\d{2}-\d{2})_(\d{2})-(\d{2})-(\d{2})-([a-z0-9_]+)\.mp4$/i;
const mediaUrl = (p) => `/api/media?path=${enc(p)}`;

/** The recording's clips grouped by start time: [{ ts, cams: { camera: path }, codecs: { camera: codec } }]. */
function segmentsOf(files) {
  const map = new Map();
  for (const f of files) {
    const m = CLIP_RE.exec(f.rel);
    if (!m) continue;
    const ts = `${m[1]} ${m[2]}:${m[3]}:${m[4]}`;
    // (the second pass of the hour repeated when the clocks go back is its own clip, after the first)
    const k = f.clockBack ? `${ts} again` : ts;
    if (!map.has(k)) map.set(k, { ts, cams: {}, codecs: {}, ...(f.clockBack ? { clockBack: true } : {}) });
    map.get(k).cams[m[5].toLowerCase()] = f.path;
    map.get(k).codecs[m[5].toLowerCase()] = f.codec;
    // (named that many seconds later than it starts: only the times shown go by it, see startOf)
    if (f.lateS) map.get(k).lateS = f.lateS;
  }
  return [...map.values()].sort(clipOrder);
}

// ---------- which recording, and where in it (tools/daylightPlaylist.test.js) ----------
// Recordings of a day overlap: the car copies the minutes before an event into
// Saved or Sentry while Recent keeps them too.

/** A stamp ('2026-11-06_09-01-00' or '2026-11-06 09:01:00') in seconds, to compare; NaN without one. */
function stampSeconds(k) {
  const m = /(\d{4})-(\d{2})-(\d{2})[_ ](\d{2})[-:](\d{2})[-:](\d{2})/.exec(String(k || ''));
  return m ? Date.UTC(+m[1], m[2] - 1, +m[3], +m[4], +m[5], +m[6]) / 1000 : NaN;
}
// two copies of one clip can be named a second or two apart
const TWIN_S = 3;

/** The recordings to look for a clip in, best first: those it falls in (the car's own before an event's copy), else the last one started before it. */
function recordingsAt(playlist, clip) {
  const t = stampSeconds(clip);
  const before = playlist.filter((r) => stampSeconds(r.startKey) <= t).reverse();
  const within = before.filter((r) => stampSeconds(r.end) >= t);
  if (!within.length) return before.slice(0, 1);
  return [...within.filter((r) => !r.eventId), ...within.filter((r) => r.eventId)];
}

/** The recording to play on with after playlist[pos], played up to the clip `last`: one with nothing later in it, or no clips, is skipped. */
function nextToPlay(playlist, pos, last) {
  const t = stampSeconds(last);
  return playlist.slice(pos + 1).find((r) => r.clipCount !== 0 && stampSeconds(r.end) > t + TWIN_S) || null;
}

/** The first clip later than `last`, the one already played (the last clip when none is). */
function segAfter(segs, last) {
  const t = stampSeconds(last);
  const i = segs.findIndex((s) => stampSeconds(s.ts) > t + TWIN_S);
  return i < 0 ? Math.max(0, segs.length - 1) : i;
}

/** Where a recording opens for its event: { index, t }, the clip that has it and a few seconds before it; null when none does. */
function eventSpot(segs, eventAt) {
  const t = stampSeconds(eventAt);
  let best = null;
  segs.forEach((s, index) => {
    // (seconds into the clip; one named late started that much before its name)
    const into = t - stampSeconds(s.ts) + (s.lateS || 0);
    if (into >= 0 && into < 60 && (!best || into < best.into)) best = { index, into };
  });
  return best && { index: best.index, t: Math.max(0, best.into - 5) };
}

/** The camera that leads: front, else the first with video in this clip; one that can't be played never does. */
function leadCam(cams, present, failed) {
  const ok = (c) => present.includes(c) && cams?.[c] && !failed.has(c);
  return ok('front') ? 'front' : present.find(ok);
}
// ---------- (end of the part the test reads) ----------

/** A recording's clips for a playlist of several recordings (web/playlist.js inOrder), named by ts like the rest here. */
function clipsOf(rec) {
  const files = new Map(rec.files.map((f) => [f.path, f]));
  const ms = (k) => stampSeconds(k) * 1000;
  return segmentsOf(rec.files).map((s) => {
    const of = (k) => Object.fromEntries(Object.entries(s.cams).map(([c, p]) => [c, files.get(p)?.[k]]));
    return { ...s, key: s.ts, at: ms(s.ts), rec: rec.id, cat: rec.category, eventAt: rec.eventAt ? ms(rec.eventAt) : null, bytes: of('size'), codecs: of('codec') };
  });
}

/** The day's recordings with a drive that began the day before and runs into it, which only the hours tell of. */
function withEarlier(list, answer, day) {
  const have = new Set(list.map((r) => r.id));
  const early = (answer?.recordings || []).filter((r) => r.day < day && !have.has(r.id)).map((r) => {
    if (r.end) return r;
    const last = Math.max(0, ...answer.hours.filter((h) => h.recordings.includes(r.id)).map((h) => h.hour));
    // (a server that does not say its end yet: the latest it can be)
    return { ...r, end: `${day} ${String(last).padStart(2, '0')}:59:59` };
  });
  return [...early, ...list];
}

/** When a clip really started, as its ts: the car names some up to a minute late. */
const startOf = (s) => (s.lateS ? new Date((stampSeconds(s.ts) - s.lateS) * 1000).toISOString().slice(0, 19).replace('T', ' ') : s.ts);

function clockAt(ts, seconds) {
  const [d, t] = ts.split(' ');
  const [h, m, s] = t.split(':').map(Number);
  const date = new Date(`${d}T00:00:00`);
  date.setHours(h, m, s + Math.floor(seconds));
  return date.toLocaleTimeString([], hourOpts({ minute: '2-digit', second: '2-digit' }));
}

export async function render(ctx) {
  const { view, params, query } = ctx;
  const vid = params[0];
  if (vid && vehicleById(vid)) setVehicle(vid);
  const v = vid ? vehicleById(vid) : vehicle();
  if (!v) {
    view.innerHTML = `<div class="page"><div class="page-head"><div><h1>Viewer</h1></div></div>${emptyState({ art: 'car', title: 'No vehicle yet', text: 'Add your Tesla first, then watch its footage here.', action: '<a class="btn btn-primary" href="#/settings/add-vehicle">Add my vehicle</a>' })}</div>`;
    return;
  }
  const day = query.get('day');
  const recId = params[1];
  if (!recId && !day) return chooser(ctx, v);
  return player(ctx, v, day, recId);
}

// ---------- pick something to watch ----------
async function chooser(ctx, v) {
  const { view } = ctx;
  const data = await api(`/api/vehicles/${enc(v.id)}/recordings?limit=60`);
  if (!ctx.alive()) return;
  const byDay = new Map();
  for (const r of data.recordings) {
    if (!byDay.has(r.day)) byDay.set(r.day, []);
    byDay.get(r.day).push(r);
  }
  const last = store.get('lastWatched', null);
  const resume = last && last.vehicle === v.id && data.recordings.find((r) => r.id === last.rec && r.clipCount !== 0);
  // the exact second, when this browser has it (web/viewerExtras.js)
  const exact = savedPosition(v.id);
  const resumeHref = exact ? `#/viewer/${enc(v.id)}?day=${enc(exact.day)}&at=${enc(`${exact.clip}~${exact.second}`)}` : resume ? `#/viewer/${enc(v.id)}/${enc(resume.id)}?day=${enc(resume.day)}` : '';
  view.innerHTML = `<div class="page">
    <div class="page-head"><div><h1>Viewer</h1><p class="lede">Choose something to watch. All cameras play together.</p></div>
      <div class="head-actions">${vehiclePicker()}</div></div>
    ${resume ? `<div class="card row-between" style="margin-bottom:22px"><div><p class="eyebrow">Pick up where you left off</p><h3>${esc((CATEGORY[resume.category] || CATEGORY.Other).word)} · ${esc(dayShort(resume.day))}, ${esc(niceTime(resume.start))}</h3></div>
      <a class="btn btn-primary" href="${resumeHref}">${icon('play')} Continue</a></div>` : ''}
    ${data.recordings.length ? [...byDay].map(([d, list]) => `<section class="section" style="margin-top:20px"><div class="section-head"><h2>${esc(dayTitle(d))}</h2>
        ${list.some((r) => r.clipCount !== 0) ? `<a class="btn btn-ghost btn-sm" href="#/viewer/${enc(v.id)}?day=${enc(d)}${reducedMotion() ? '' : '&autoplay=1'}">${icon('play')} Play the whole day</a>` : ''}</div>
        <div class="pick-list">${[...list].sort((a, b) => String(a.startKey).localeCompare(String(b.startKey))).map((r) => {
          const cat = CATEGORY[r.category] || CATEGORY.Other;
          // (an event the car saved without clips: listed, with nothing to play)
          const none = r.clipCount === 0;
          return `${none ? '<div class="card pick">' : `<a class="card pick" href="#/viewer/${enc(v.id)}/${enc(r.id)}?day=${enc(d)}">`}
            <span class="thumb">${r.thumbRel || r.frontRel ? `<img class="thumb-img" loading="lazy" alt="" src="${thumbUrl(v.id, r.id)}">` : icon('film')}</span>
            <span><b>${esc(niceTime(r.start))}</b><br>${chip(cat.word, cat.tone)} <span class="muted small">${none ? 'No camera clips' : footMinutes(r.minutes)}</span></span>${none ? '</div>' : '</a>'}`;
        }).join('')}</div></section>`).join('')
      : emptyState({ art: 'film', title: 'Nothing to watch yet', text: `Once ${esc(v.name)} records something, you can watch it here.`, action: '<a class="btn btn-soft" href="#/footage">Go to Footage</a>' })}
  </div>`;
  view.querySelector('#vehicle-pick')?.addEventListener('change', (e) => { setVehicle(e.target.value); go(`#/viewer/${enc(e.target.value)}`); });
}

// ---------- the player ----------
// the camera made big, kept from one recording of the day to the next
let bigCam = null; // { vehicle, day, cam }
// what an hour button takes along to the player it opens: { hash, clip, t, marks, focus }
let carry = null;
// Full screen is of the page's view, which stays when the day's next recording
// opens (the player in it is a new one each time); only the player shows in it.
const FULL_CSS = `#view:fullscreen{overflow:auto;padding:0;background:#0b0d0e}
#view:fullscreen .viewer-page{max-width:none;padding:0}
#view:fullscreen .viewer-page>:not(.player){display:none}
#view:fullscreen .player{border-radius:0;min-height:100vh}`;
/** Whether an address opens a recording in the Viewer (its links all name the day). */
const opensPlayer = (hash) => /^#\/?viewer\/[^?]*\?(.*&)?day=/.test(hash);

async function player(ctx, v, day, recId) {
  const { view } = ctx;
  // the playlist: the day's recordings, in time order
  let playlist = [];
  // hour=HH: only that hour's clips, of all its recordings joined
  const hour = day && !recId ? readHour(ctx.query.get('hour')) : null;
  const hoursUrl = `/api/vehicles/${enc(v.id)}/hours?date=${enc(day || '')}`;
  let byHour = null; // the day's hours with footage
  const from = carry?.hash === location.hash ? carry : null;
  carry = null;
  if (day) {
    const q = new URLSearchParams({ date: day, limit: '500' });
    const [listed, answer] = await Promise.all([
      api(`/api/vehicles/${enc(v.id)}/recordings?${q}`),
      // (without the hours a whole day still plays; it only has no hour buttons)
      api(hoursUrl).catch((err) => { if (hour !== null) throw err; return null; })
    ]);
    // left while the list came: the shared view is the next page's now
    if (!ctx.alive()) return;
    byHour = answer;
    playlist = withEarlier(listed.recordings, answer, day)
      .sort((a, b) => String(a.startKey).localeCompare(String(b.startKey)));
  }
  addHoursCss();
  const hours = (byHour?.hours || []).map((h) => h.hour);
  const hourHref = (h, more = '') => `#/viewer/${enc(v.id)}?day=${enc(day || '')}${h === null ? '' : `&hour=${String(h).padStart(2, '0')}`}${more}`;
  const hourRow = day && hours.length ? `<div id="hour-row">${hourButtonsHtml(hours, hour, clockPref.h24)}</div>` : '';
  // a link to a moment (search by place, Find moments): at=<clip>~<second>
  const [atClip, atSec] = String(ctx.query.get('at') || '').split('~');
  const digits = (k) => String(k || '').replace(/\D/g, '');
  let segs = [];
  if (hour !== null) {
    const got = await wholeDay(recordingsOf(byHour, hour), (r) => api(`/api/vehicles/${enc(v.id)}/recordings/${enc(r.id)}`),
      async () => recordingsOf(await api(hoursUrl), hour));
    if (!ctx.alive()) return;
    // (the better copy of a minute plays, so it is named after that one)
    segs = clipsOfHour(inOrder(got.recs.flatMap(clipsOf)), day, hour).map((c) => ({ ...c, ts: c.key }));
    if (got.missing) toast(missingText(got.missing, got.of), { kind: 'bad' });
    if (!segs.length) {
      view.innerHTML = `<div class="page">${hourRow}${emptyState({ art: 'film', title: `Nothing recorded from ${esc(hourLabel(hour, clockPref.h24))}`, text: esc(dayTitle(day)), action: `<a class="btn btn-soft" href="${hourHref(null, reducedMotion() ? '' : '&autoplay=1')}">Play the whole day</a>` })}</div>`;
      const row = view.querySelector('#hour-row');
      if (row) ctx.cleanup(wireHours(row, { onHour: (h) => go(hourHref(h)) }));
      return;
    }
  }
  const rid = hour !== null ? segs[0].rec : recId || (atClip && recordingsAt(playlist, atClip)[0]?.id) || (playlist.find((r) => r.clipCount !== 0) || playlist[0])?.id;
  if (!rid) {
    view.innerHTML = `<div class="page">${emptyState({ art: 'film', title: 'Nothing recorded that day', action: `<a class="btn btn-soft" href="#/viewer/${enc(v.id)}">Choose something else</a>` })}</div>`;
    return;
  }
  const admin = hour === null && (await api('/api/auth/me')).role === 'admin';
  let rec = hour !== null ? { id: rid, day, start: segs[0].ts, category: segs[0].cat, files: [] } : await api(`/api/vehicles/${enc(v.id)}/recordings/${enc(rid)}`);
  if (!ctx.alive()) return;
  // the moment's clip is not in it (deleted there): another recording of that time may have it
  const holds = (r) => segmentsOf(r.files).some((s) => digits(s.ts) === digits(atClip));
  if (atClip && hour === null && !holds(rec)) {
    for (const other of recordingsAt(playlist, atClip)) {
      if (other.id === rid) continue;
      const r = await api(`/api/vehicles/${enc(v.id)}/recordings/${enc(other.id)}`).catch(() => null);
      if (!ctx.alive()) return;
      if (r && holds(r)) { rec = r; break; }
    }
  }
  if (!playlist.length) playlist = [rec];
  const pos = playlist.findIndex((r) => r.id === rec.id);
  store.set('lastWatched', { vehicle: v.id, rec: rec.id });
  if (hour === null) segs = segmentsOf(rec.files);
  // (the day asked for: a drive from the evening before is part of it too)
  const theDay = day || rec.day;
  const present = CAMS.filter((c) => segs.some((s) => s.cams[c]));
  const cat = CATEGORY[rec.category] || CATEGORY.Other;
  const st = {
    seg: 0, focus: null, rate: store.get('rate', 1), playing: false,
    units: UNITS.adopt(savedUnits()) ? 'kmh' : 'mph', tele: [], teleFor: null, wantPlay: false, scrubbing: false
  };
  if (!SPEEDS.includes(st.rate)) st.rate = 1;
  if (hour === null && rec.day < theDay) st.seg = Math.max(0, segs.findIndex((s) => s.ts.slice(0, 10) >= theDay));
  const startAt = Number(new URLSearchParams(location.hash.split('?')[1] || '').get('seg'));
  if (Number.isInteger(startAt) && startAt > 0 && startAt < segs.length) st.seg = startAt;
  // playing on from another recording: past the minutes already seen there
  const after = ctx.query.get('after');
  if (after) st.seg = segAfter(segs, after);

  const prevRec = hour === null ? playlist[pos - 1] : undefined;
  const nextRec = hour === null ? playlist[pos + 1] : undefined;
  // Earlier and Later: the day's recordings, or its hours with footage
  const recHref = (r) => (r ? `#/viewer/${enc(v.id)}/${enc(r.id)}?day=${enc(theDay)}` : '');
  const nearHour = (h) => (h === undefined ? '' : hourHref(h));
  const prevHref = hour === null ? recHref(prevRec) : nearHour(hours.filter((h) => h < hour).pop());
  const nextHref = hour === null ? recHref(nextRec) : nearHour(hours.find((h) => h > hour));
  const unit = hour === null ? 'recording' : 'hour';
  // what the event was, and which camera saw it
  const eventWhy = eventText(rec.event, CAM_WORD);
  // (a recording is named by its first clip, which may be named late)
  const begins = segs.length && digits(segs[0].ts) === digits(rec.start) ? startOf(segs[0]) : rec.start;
  view.innerHTML = `<div class="page viewer-page">
    <div class="row-between" style="margin-bottom:14px">
      <a class="back-link" style="margin:0" href="#/footage/${enc(theDay)}?vehicle=${enc(v.id)}">${icon('back')} ${esc(dayShort(theDay))}</a>
      <div class="row">
        <a class="btn btn-sm${prevHref ? '' : ' hide-off'}" ${prevHref ? `href="${prevHref}"` : 'aria-disabled="true"'} id="prev-rec">${icon('back')} <span class="hide-phone">Earlier</span><span class="sr-only">Earlier ${unit}</span></a>
        <a class="btn btn-sm" ${nextHref ? `href="${nextHref}"` : 'aria-disabled="true"'} id="next-rec"><span class="hide-phone">Later</span><span class="sr-only">Later ${unit}</span> ${icon('next')}</a>
      </div></div>
    <div class="viewer-title"><h1 style="font-size:clamp(22px,3vw,30px)">${hour === null ? `${esc(cat.word)} · ${esc(niceTime(begins))}` : esc(hourLabel(hour, clockPref.h24))}</h1>
      <p class="muted">${esc(dayTitle(rec.day))} · ${esc(v.name)}${hour !== null ? ` · ${plural(segs.length, 'clip')}` : playlist.length > 1 ? ` · ${pos + 1} of ${playlist.length} on ${rec.day === theDay ? 'that day' : esc(dayShort(theDay))}` : ''}</p>
      ${eventWhy ? `<p class="small" data-event-why>${esc(eventWhy)}</p>` : ''}</div>
    ${hourRow}
    <section class="player" id="player" aria-label="Video player">
      <div class="cams" id="cams">${present.map((c) => `<button type="button" class="cam" data-cam="${c}" aria-label="${CAM_WORD[c]} camera. Tap to make it big" aria-pressed="false">
          <video muted playsinline preload="auto" disablepictureinpicture></video><span class="cam-label">${CAM_WORD[c]}</span><span class="cam-note" hidden></span></button>`).join('')}
        ${present.length ? '' : `<div class="cam missing">${rec.eventId || rec.event ? 'This event has no camera clips. Only its event files are here.' : 'This recording has no camera clips.'}</div>`}</div>
      <div class="controls">
        <input type="range" class="scrub" id="scrub" min="0" max="60" step="0.05" value="0" aria-label="Position in this clip">
        <div class="ctl-row">
          <button type="button" class="ctl-btn" id="prev-seg" aria-label="Previous clip">${icon('prevClip')}</button>
          <button type="button" class="ctl-btn play" id="play" aria-label="Play"${present.length ? '' : ' disabled'}>${icon('play')}</button>
          <button type="button" class="ctl-btn" id="next-seg" aria-label="Next clip">${icon('nextClip')}</button>
          <span class="ctl-time" id="time" aria-live="off"><b>—</b><br>0:00 / 0:00</span>
          <span class="spacer"></span>
          <label class="sr-only" for="rate">Speed</label>
          <select class="ctl-speed" id="rate">${SPEEDS.map((s) => `<option value="${s}"${s === st.rate ? ' selected' : ''}>${s}×</option>`).join('')}</select>
          <button type="button" class="ctl-btn" id="grid" aria-label="Show all cameras">${icon('grid')}</button>
          <button type="button" class="ctl-btn ctl-export" id="export" aria-label="Export a video">${icon('download')}<span class="hide-phone">Export</span></button>
          <button type="button" class="ctl-btn" id="full" aria-label="Full screen">${icon('expand')}</button>
        </div>
        ${segs.length > 1 ? `<div class="clip-dots" role="group" aria-label="Clips in this ${unit}">${segs.map((s, i) => `<button type="button" class="clip-dot" data-seg="${i}" aria-label="Clip ${i + 1}, ${esc(niceTime(startOf(s)))}">${esc(wall(startOf(s), false))}</button>`).join('')}</div>` : ''}
      </div>
    </section>
    <div class="dash" id="dash" aria-label="Driving data"></div>
    ${present.length ? '<section class="map-card" aria-label="Map"><h2 class="map-title">Where the car was</h2><div class="vw-map" id="vw-map" role="region" aria-label="Map of the drive"></div></section>' : ''}
    <section class="map-card" aria-label="Moments"><h2 class="map-title">Moments that day</h2><div id="vw-moments"></div></section>
    <div class="actions">
      ${!admin ? '' : `<button class="btn btn-sm" type="button" id="protect">${icon(rec.protected ? 'unlock' : 'lock')} ${rec.protected ? 'Unprotect' : 'Protect'}</button>`}
      ${!admin || rec.protected ? '' : `<button class="btn btn-ghost btn-sm" type="button" id="trash">${icon('trash')} Move to Recycle Bin</button>`}
      <button class="btn btn-ghost btn-sm" type="button" id="units">Show speed in ${st.units === 'mph' ? 'km/h' : 'mph'}</button>
    </div>
    ${details('Keyboard shortcuts', `<div class="shortcuts">
      <span><span class="kbd">Space</span> or <span class="kbd">K</span> play / pause</span>
      <span><span class="kbd">←</span> <span class="kbd">→</span> back / forward 5 s</span>
      <span><span class="kbd">J</span> <span class="kbd">L</span> back / forward 10 s</span>
      <span><span class="kbd">,</span> <span class="kbd">.</span> one frame (paused)</span>
      <span><span class="kbd">[</span> <span class="kbd">]</span> previous / next clip</span>
      <span><span class="kbd">P</span> <span class="kbd">N</span> earlier / later ${unit}</span>
      <span><span class="kbd">1</span>–<span class="kbd">6</span> make a camera big</span>
      <span><span class="kbd">0</span> or <span class="kbd">G</span> all cameras</span>
      <span><span class="kbd">−</span> <span class="kbd">+</span> slower / faster</span>
      <span><span class="kbd">F</span> full screen</span>
      <span><span class="kbd">E</span> export a video</span></div>`)}
    ${details('More details', hour !== null ? `<p class="small muted">This hour is put together from ${plural(new Set(segs.map((s) => s.rec)).size, 'recording')}. To protect or delete one, open the day in Footage and choose By recording.</p>` : `<p class="small muted">Folder <span class="mono">${esc(rec.folder)}</span> · ${plural(rec.fileCount, 'file')} · ${bytes(rec.bytes)}${rec.event ? ` · ${esc([reasonText(rec.event.reason), rec.event.street, rec.event.city].filter(Boolean).join(' · '))}` : ''}</p>`)}
    <style>${FULL_CSS}</style>
  </div>`;

  const $ = (sel) => view.querySelector(sel);
  // phones turned sideways give the player the whole screen (app.css)
  document.body.dataset.player = '1';
  ctx.cleanup(() => { delete document.body.dataset.player; });
  const tiles = new Map(present.map((c) => [c, view.querySelector(`.cam[data-cam="${c}"]`)]));
  // the drive on a map, light or dark with the look: teal for driving
  // yourself, Daylight's violet for Autopilot
  const darkLook = () => document.documentElement.dataset.theme === 'dark'
    || (!document.documentElement.dataset.theme && matchMedia('(prefers-color-scheme: dark)').matches);
  // how late a clip of this playlist is named, for the times of moments and places (0 when it is not in it)
  const lateOf = (clip, x) => (x?.vehicle && x.vehicle !== v.id ? 0 : segs[segOf(clip)]?.lateS || 0);
  const map = present.length ? createViewerMap($('#vw-map'), {
    dark: darkLook(), colors: { manual: '#0d8f8f', autopilot: '#7b6ae0' },
    clock: (hms) => wall(hms),
    lateOf,
    // search by place: a clip found there opens at that moment
    onPlaceClip: (x) => { setVehicle(x.vehicle); go(`#/viewer/${enc(x.vehicle)}?day=${enc(x.day)}&at=${enc(`${x.clip}~${x.second}`)}`); }
  }) : null;
  // Find moments: the day's hard braking, swerves and top speeds
  const segOf = (clip) => segs.findIndex((x) => digits(x.ts) === digits(clip) || x.keys?.some((k) => digits(k) === digits(clip)));
  let pendingSeek = null;
  // the cameras in sight again after a press further down the page (nothing moves when all of them are)
  const inSight = () => {
    if (document.fullscreenElement || document.pictureInPictureElement) return;
    $('#cams')?.scrollIntoView({ block: 'nearest', behavior: reducedMotion() ? 'auto' : 'smooth' });
  };
  const moments = createMoments($('#vw-moments'), {
    clock: (hms) => wall(hms),
    speedUnit: () => (st.units === 'mph' ? 'mph' : 'kmh'),
    lateOf,
    onPick: (m) => {
      const i = segOf(m.clip);
      // (picked to be watched: it plays, also when the video was paused)
      if (i >= 0) { load(i, true, Math.max(0, m.second - 3)); inSight(); return; }
      // (opened without its day, the day's other recordings are found there)
      // (its hour, when it is of this day: one past midnight is only in the whole day)
      const of = hour === null ? null : hourOf(String(m.clip));
      const its = of?.day === theDay ? of.hour : null;
      if (!day || recordingsAt(playlist, m.clip).length) go(`#/viewer/${enc(v.id)}?day=${enc(theDay)}${its === null ? '' : `&hour=${String(its).padStart(2, '0')}`}&at=${enc(`${m.clip}~${m.second}`)}&autoplay=1`);
    },
    // the clip's key from its start (2026-11-06 09:01:00 -> 2026-11-06_09-01-00)
    now: () => { const s = seg(); const m = master(); return s && m ? { clip: s.ts.replace(' ', '_').replace(/:/g, '-'), second: m.currentTime } : null; },
    openAt: (x) => go(`#/viewer/${enc(x.vehicle)}?day=${enc(x.day)}&at=${enc(`${x.clip}~${x.second}`)}`)
  });
  ctx.cleanup(() => moments.destroy());

  // a seek asked for before the clip has loaded (a negative one counts from the clip's end)
  function seekWhenReady() {
    const m = master();
    if (pendingSeek === null || !m) return;
    if (m.readyState < 1) { m.addEventListener('loadedmetadata', seekWhenReady, { once: true }); return; }
    let t = pendingSeek;
    pendingSeek = null;
    if (t < 0) {
      t += Number.isFinite(m.duration) ? m.duration : 0;
      // (a clip shorter than the way back: on into the one before)
      if (t < 0 && st.seg > 0) { load(st.seg - 1, st.playing || st.wantPlay, t); return; }
    }
    seek(t);
  }
  if (map) {
    const follow = () => map.setDark(darkLook());
    const mq = matchMedia('(prefers-color-scheme: dark)');
    mq.addEventListener('change', follow);
    const off = on('theme', follow);
    ctx.cleanup(() => { mq.removeEventListener('change', follow); off(); map.destroy(); });
  }
  // Export: mark a start and an end, see the clips, render one video on the server
  let marks = null; // its start and end by clip, to take along to another hour
  const xp = createExportPanel({
    vehicleId: () => v.id,
    clips: () => segs.map((s, i) => ({ key: s.ts, files: s.cams, len: i === st.seg && master()?.duration > 0 ? master().duration : 60, cat: s.cat || rec.category, clockBack: s.clockBack, lateS: s.lateS })),
    position: () => ({ index: st.seg, t: master()?.currentTime || 0 }),
    units: () => (st.units === 'mph' ? 'mph' : 'kmh'),
    onRange: (r) => { marks = r && [r.start, r.end].map((p) => ({ clip: segs[p.index], t: p.t })); },
    toast
  });
  ctx.cleanup(() => xp.destroy());
  // the next clip loads in this one's last seconds (camSync.clipAhead)
  const ahead = clipAhead();
  ctx.cleanup(() => ahead.destroy());
  let loadSeq = 0;
  $('#export').onclick = () => xp.toggle();
  // the whole recording's route, a few clips at a time
  async function loadRoute() {
    await whenSeen($('#vw-map')); // (the day's line is only read once the map is in sight)
    for (let k = 0; k < segs.length && ctx.alive(); k += 4) {
      await Promise.all(segs.slice(k, k + 4).map(async (s) => {
        const p = s.cams.front || Object.values(s.cams)[0];
        try {
          const res = await fetch(`/api/telemetry?path=${enc(p)}&every=8`, { credentials: 'same-origin' });
          if (res.ok && ctx.alive()) map.addRoute(s.ts, decodeRoute(await res.json()));
        } catch { /* that clip's line is left out */ }
      }));
    }
  }
  const videos = new Map(present.map((c) => [c, tiles.get(c).querySelector('video')]));
  // dragging the slider: previews of the second at once, one seek at a time
  const scrubber = createScrubber();
  const seg = () => segs[st.seg];
  // cameras whose file of this clip can't be played
  const failed = new Set();
  // A phone held sideways shows only the big camera (app.css, the same query):
  // the others are not loaded (each would be read, sent and decoded for
  // nothing), but for the one that leads. A clip with `all` set needs every
  // camera: its loaded ones could not be played.
  const onlyBig = matchMedia('(orientation: landscape) and (max-height: 540px)');
  const resting = new Set(); // the cameras of this clip that are not loaded
  function camsFor(s) {
    const cams = present.filter((c) => s?.cams[c]);
    const lead = cams.includes('front') ? 'front' : cams[0];
    return !st.focus || !onlyBig.matches || s?.all ? cams : cams.filter((c) => c === lead || c === st.focus);
  }
  const cantLead = { has: (c) => failed.has(c) || resting.has(c) };
  const masterCam = () => leadCam(seg()?.cams, present, cantLead);
  const master = () => videos.get(masterCam());

  // A clip no camera of which can be opened is skipped while playing (damaged files:
  // Tesla leaves one when the car powers down mid-clip), so a recording or
  // the whole day plays on. Three in a row stop it: then it's the browser
  // that can't play the format, and the note on the camera says so.
  const MAX_SKIPS = 3;
  let skipped = 0;
  // the next clip, or the next recording of the day, or the end
  function advance() {
    if (st.seg < segs.length - 1) load(st.seg + 1, true);
    else {
      if (hour !== null) { pauseAll(); return; } // (only this hour was asked for)
      // an event's copy of minutes just played is passed over, or joined where it goes on
      const last = seg()?.ts;
      const next = last ? nextToPlay(playlist, pos, last) : nextRec;
      if (!next) { pauseAll(); return; }
      // (hidden, only a popped-out camera plays, and its window closes with this recording: the next
      // one opens and waits)
      if (!document.hidden) toast('Playing the next recording of the day.');
      go(`#/viewer/${enc(v.id)}/${enc(next.id)}?day=${enc(theDay)}${document.hidden ? '' : '&autoplay=1'}${last ? `&after=${enc(last)}` : ''}`);
    }
  }
  // a camera comes on screen that is not loaded: it opens where the others are,
  // under the preview of that second, and tick() starts it with them
  function addCams() {
    const m = master();
    if (!resting.size || !m || waitBack) return;
    const cams = camsFor(seg()).filter((c) => resting.has(c));
    if (!cams.length) return;
    const t = pendingSeek > 0 ? pendingSeek : m.currentTime;
    for (const c of cams) {
      const vid = videos.get(c);
      resting.delete(c);
      vid.hidden = false;
      vid.dataset.path = seg().cams[c];
      vid.src = mediaUrl(seg().cams[c]);
      vid.playbackRate = st.rate;
      vid.currentTime = t;
    }
    if (st.scrubbing) return; // (the previews are the drag's)
    scrubber.show([...videos].map(([c, video]) => ({ video, src: seg().cams[c] })), t);
    scrubber.release([...videos.values()]);
  }
  onlyBig.addEventListener('change', addCams);
  ctx.cleanup(() => onlyBig.removeEventListener('change', addCams));
  // the next clip's cameras load in the leading camera's last seconds
  function followAhead() {
    const next = segs[st.seg + 1];
    ahead.follow(master(), () => camsFor(next).map((c) => mediaUrl(next.cams[c])));
  }
  let waitBack = null; // waiting for a clip the server could not send
  ctx.cleanup(() => waitBack?.());
  // `to`: the second to open at (see seekWhenReady); the start without one
  function load(index, autoplay, to = null) {
    const mine = ++loadSeq;
    waitBack?.();
    waitBack = null;
    pendingSeek = to;
    st.seg = Math.max(0, Math.min(segs.length - 1, index));
    st.wantPlay = autoplay;
    // scrub previews of this clip and its neighbours, ready before a drag
    scrubber.warm([segs[st.seg], segs[st.seg + 1], segs[st.seg - 1]].flatMap((x) => (x ? Object.values(x.cams) : [])));
    const wanted = camsFor(seg());
    resting.clear();
    for (const [c, vid] of videos) {
      const p = seg().cams[c];
      const note = tiles.get(c).querySelector('.cam-note');
      note.hidden = Boolean(p);
      note.textContent = p ? '' : 'No video from this camera here';
      if (wanted.includes(c)) {
        vid.hidden = false;
        // (a video that failed is loaded again, or it would stay failed)
        if (vid.dataset.path !== p || vid.error) {
          failed.delete(c);
          vid.dataset.path = p;
          vid.src = mediaUrl(p);
        }
        vid.playbackRate = st.rate;
      } else {
        if (p) resting.add(c);
        failed.delete(c);
        vid.pause();
        vid.removeAttribute('src');
        vid.dataset.path = '';
        vid.hidden = true;
        vid.load();
      }
    }
    view.querySelectorAll('.clip-dot').forEach((b, i) => { b.classList.toggle('on', i === st.seg); b.setAttribute('aria-pressed', String(i === st.seg)); });
    $('#prev-seg').disabled = st.seg === 0 && !prevHref;
    $('#next-seg').disabled = st.seg === segs.length - 1 && !nextHref;
    showBig();
    loadTelemetry();
    // a picture at once: the first second's preview until the videos show theirs
    scrubber.show([...videos].map(([c, video]) => ({ video, src: seg().cams[c] })), 0);
    scrubber.release([...videos.values()]);
    followAhead();
    // every camera ready first, so they start as one
    const shown = [...videos.values()].filter((vid) => !vid.hidden && vid.getAttribute('src'));
    const pausedBefore = pauses;
    readyTogether(shown).then(() => {
      if (mine !== loadSeq) return;
      ahead.clear();
      // (asked now: the front camera may have failed meanwhile, and another leads)
      const m = master();
      if (!m || m.error) return;
      if (autoplay && pauses === pausedBefore) playAll();
      // (it stays paused at its start: past the green pictures of a camera that had none yet)
      else if (!st.playing && pendingSeek === null) skipEmpty([m, ...shown], { alive: () => mine === loadSeq && !st.scrubbing });
    });
    seekWhenReady();
    updateTime();
  }

  // the file a clip's driving data is read from
  const teleFile = (s) => s?.cams.front || s?.cams[present[0]];
  async function loadTelemetry() {
    const p = teleFile(seg());
    st.tele = [];
    st.teleFor = p;
    drawDash(null, 'loading');
    if (!p) return drawDash(null, 'none');
    try {
      const data = await telemetryFor(p);
      if (st.teleFor !== p || !ctx.alive()) return undefined;
      st.tele = data;
      st.pedal = pedalScale(data.map((r) => r.accelerator), p);
      map?.addRoute(seg().ts, data);
      drawDash(at(data, (master()?.currentTime || 0) * 1000), data.length ? '' : 'none');
      // the next clip's now, so its speed and gear are there when it starts
      const next = teleFile(segs[st.seg + 1]);
      if (next) telemetryFor(next).catch(() => { /* asked again when that clip opens */ });
    } catch {
      if (st.teleFor === p) drawDash(null, 'failed');
    }
    return undefined;
  }

  function drawDash(r, mode = '') {
    const el = $('#dash');
    if (!el) return;
    if (mode === 'loading') { el.innerHTML = '<div class="gauge"><span>Driving data</span><b class="muted" style="font-size:16px">Loading…</b></div>'; return; }
    if (mode || !r) {
      const why = mode === 'failed' ? 'The driving data could not be read. Open the clip again to try once more.'
        : mode === 'none' ? 'This clip has no driving data (speed, gear, Autopilot).'
          : 'No driving data at this moment: the car records none while it is parked.';
      el.innerHTML = `<div class="gauge" style="grid-column:1/-1"><span>Driving data</span><b style="font-size:16px;font-weight:500" class="muted">${why}</b></div>`;
      return;
    }
    const speed = st.units === 'mph' ? r.speedMps * 2.23694 : r.speedMps * 3.6;
    el.innerHTML = `
      <div class="gauge"><span>Speed</span><b>${Math.round(Math.abs(speed))}</b><small>${st.units === 'mph' ? 'mph' : 'km/h'}</small></div>
      <div class="gauge"><span>Gear</span><b class="gear">${['P', 'R', 'N', 'D'].map((g) => `<i class="${r.gear === g ? 'on' : ''}">${g}</i>`).join('')}</b></div>
      <div class="gauge${r.autopilot ? ' on' : ''}"><span>Autopilot</span><b style="font-size:18px">${esc(r.autopilot || 'Off')}</b></div>
      <div class="gauge${r.brake ? ' on' : ''}"><span>Brake</span><b style="font-size:18px">${r.brake ? 'Pressed' : '—'}</b></div>
      <div class="gauge"><span>Accelerator</span><b>${Math.round(st.pedal(r.accelerator))}</b><small>%</small></div>
      <div class="gauge"><span>Steering</span><b>${Math.round(r.steering || 0)}</b><small>°</small></div>
      <div class="gauge${r.blinkLeft || r.blinkRight ? ' on' : ''}"><span>Turn signal</span><b style="font-size:18px">${r.blinkLeft ? '← Left' : r.blinkRight ? 'Right →' : '—'}</b></div>`;
  }

  function playAll() {
    const m = master();
    if (!m) {
      // (no camera could be opened: loaded again, the connection may be back)
      if (failed.size) load(st.seg, true, pendingSeek);
      return;
    }
    st.playing = true;
    if (m.ended) m.currentTime = 0; // played again: every camera from the start, whichever comes first below
    for (const vid of videos.values()) {
      if (vid.hidden || !vid.src) continue;
      if (vid !== m) vid.currentTime = m.currentTime;
      vid.playbackRate = st.rate;
      // (a shorter file holds its last picture: played, it would start again)
      if (!pastEnd(m, vid)) vid.play().catch(() => {});
    }
    drawPlay();
  }
  let pauses = 0; // a pause while a clip change waits for its cameras keeps it paused
  function pauseAll() {
    pauses++;
    st.playing = false;
    st.wantPlay = false;
    for (const vid of videos.values()) vid.pause();
    drawPlay();
  }
  const toggle = () => (st.playing ? pauseAll() : playAll());
  function drawPlay() {
    const b = $('#play');
    if (!b) return;
    b.innerHTML = icon(st.playing ? 'pause' : 'play');
    b.setAttribute('aria-label', st.playing ? 'Pause' : 'Play');
  }
  function seek(t) {
    const m = master();
    if (!m) return;
    if (m.readyState < 1) { pendingSeek = Math.max(0, t); seekWhenReady(); return; }
    const d = Number.isFinite(m.duration) ? m.duration : 0;
    const to = Math.max(0, Math.min(d ? d - 0.01 : t, t));
    for (const vid of videos.values()) if (!vid.hidden && vid.src) vid.currentTime = to;
    updateTime();
  }
  function step(dir) {
    // across clips: past the end goes to the next one, before the start to the previous
    const m = master();
    if (!m) return;
    if (pendingSeek !== null) {
      // the clip is still loading: counted from the second it will open at
      const t = pendingSeek + dir;
      if (pendingSeek < 0 && t >= 0 && st.seg < segs.length - 1) load(st.seg + 1, st.playing, t);
      else if (pendingSeek >= 0 && t < 0 && st.seg > 0) load(st.seg - 1, st.playing, t);
      else pendingSeek = pendingSeek < 0 ? Math.min(t, -0.01) : Math.max(0, t);
      updateTime();
      return;
    }
    const t = m.currentTime + dir;
    const d = Number.isFinite(m.duration) ? m.duration : 0;
    // (one frame on from the last frame, which never passes the end)
    const last = dir > 0 && dir < 1 && m.currentTime >= d - Math.min(dir, 1 / 36) - 0.002;
    if (t < 0 && st.seg > 0) load(st.seg - 1, st.playing, t);
    else if (d && (t > d || last) && st.seg < segs.length - 1) load(st.seg + 1, st.playing, 0);
    else seek(t);
  }
  function changeSeg(dir) {
    const next = st.seg + dir;
    if (next < 0) { if (prevHref) go(prevHref); return; }
    if (next >= segs.length) { if (nextHref) go(nextHref); return; }
    load(next, st.playing);
  }
  function setRate(r) {
    st.rate = r;
    store.set('rate', r);
    for (const vid of videos.values()) vid.playbackRate = r;
    $('#rate').value = String(r);
  }
  // the camera shown large: the chosen one, or another in a clip without a file of it
  const bigNow = () => (st.focus ? biggest(seg()?.cams, st.focus, present) : null);
  function showBig() {
    const now = bigNow();
    $('#cams').classList.toggle('focus', tiles.has(now));
    for (const [c, t] of tiles) {
      const big = c === now;
      t.classList.toggle('big', big);
      t.setAttribute('aria-pressed', String(big));
      t.setAttribute('aria-label', `${CAM_WORD[c]} camera. ${big || c === st.focus ? 'Tap to show all cameras' : 'Tap to make it big'}`);
    }
  }
  function setFocus(cam) {
    st.focus = cam && st.focus !== cam ? cam : null;
    bigCam = st.focus && { vehicle: v.id, day: theDay, cam: st.focus };
    showBig();
    addCams();
  }
  // a camera's tile or its key: large, or all of them again when it is the large one
  const pickCam = (c) => setFocus(c === bigNow() ? null : c);
  function updateTime() {
    const m = master();
    const t = pendingSeek > 0 ? pendingSeek : m?.currentTime || 0;
    const d = m && Number.isFinite(m.duration) ? m.duration : 0;
    const scrub = $('#scrub');
    if (!scrub) return;
    if (!st.scrubbing) {
      scrub.max = String(d || 60);
      scrub.value = String(t);
    }
    scrub.setAttribute('aria-valuetext', `${clockOf(t * 1000)} of ${clockOf(d * 1000)}`);
    $('#time').innerHTML = `<b>${esc(seg() ? clockAt(startOf(seg()), t) : '—')}</b><br>${clockOf(t * 1000)} / ${clockOf(d * 1000)}${segs.length > 1 ? ` · clip ${st.seg + 1} of ${segs.length}` : ''}`;
    if (st.tele.length) drawDash(at(st.tele, t * 1000));
    map?.setPosition(st.tele.length ? at(st.tele, t * 1000) : null);
  }

  // keep the cameras together: the front camera leads, the others follow
  let raf = 0;
  let lastSync = 0;
  const tick = (now) => {
    raf = requestAnimationFrame(tick);
    if (now - lastSync < 100) return;
    lastSync = now;
    const m = master();
    if (!m) return;
    if (st.playing) {
      for (const vid of videos.values()) {
        if (vid === m || vid.hidden || !vid.src || vid.readyState < 1) continue;
        if (!vid.seeking) syncTo(m, vid, st.rate);
        if (vid.paused && !m.paused && !vid.ended) vid.play().catch(() => {});
      }
    }
    updateTime();
  };
  raf = requestAnimationFrame(tick);
  ctx.cleanup(() => cancelAnimationFrame(raf));

  for (const [c, vid] of videos) {
    vid.addEventListener('ended', () => {
      if (c !== masterCam()) return;
      advance();
    });
    vid.addEventListener('error', async () => {
      const src = vid.getAttribute('src');
      if (!src) return;
      const mine = loadSeq;
      const stoppedAt = pendingSeek ?? vid.currentTime;
      // what the camera's tile says: a lost connection is not a damaged file
      const asked = fileAnswers(src).then((readable) => {
        if (!ctx.alive() || mine !== loadSeq || vid.getAttribute('src') !== src) return null;
        const note = tiles.get(c).querySelector('.cam-note');
        note.textContent = readable ? cannotPlay(seg()?.codecs?.[c])
          : shareAway(src) ? 'The footage share is away: the server cannot reach it right now.'
            : 'The connection was lost: the server could not send this video.';
        note.hidden = false;
        return readable;
      });
      const led = c === masterCam();
      failed.add(c);
      if (!led) return;
      const m = master();
      if (m) {
        // another camera has this minute: it leads from here
        if (m.readyState >= 2) skipped = 0;
        followAhead();
        seekWhenReady();
        if (st.playing && m.ended) advance();
        else if (st.playing) m.play().catch(() => {});
        return;
      }
      const readable = await asked;
      if (readable === null || waitBack) return;
      if (!readable) {
        // the clip waits here, and opens again by itself
        const resume = st.playing || st.wantPlay;
        pauseAll();
        const paused = pauses;
        pendingSeek = stoppedAt;
        waitBack = whenBack(src, () => { if (ctx.alive() && mine === loadSeq) load(st.seg, resume && pauses === paused, pendingSeek); });
        toast(`${shareAway(src) ? 'The footage share is away' : 'The connection was lost'}. The clip opens again by itself when it is back.`);
        return;
      }
      if (resting.size) {
        // a camera that was not loaded may still have this minute
        seg().all = true;
        load(st.seg, st.playing || st.wantPlay, stoppedAt);
        return;
      }
      pendingSeek = null;
      // while playing, a clip no camera can play is skipped (see advance)
      if ((st.playing || st.wantPlay) && skipped < MAX_SKIPS) {
        skipped++;
        toast(`Skipped the clip at ${niceTime(startOf(seg()))}: it can’t be played.`);
        advance();
      }
    });
    vid.addEventListener('loadeddata', () => { if (c === masterCam() && (st.playing || st.wantPlay)) skipped = 0; });
    vid.addEventListener('loadeddata', () => { tiles.get(c).querySelector('.cam-note').hidden = true; });
  }

  // controls
  $('#play').onclick = toggle;
  $('#prev-seg').onclick = () => changeSeg(-1);
  $('#next-seg').onclick = () => changeSeg(1);
  $('#grid').onclick = () => setFocus(null);
  $('#rate').onchange = (e) => setRate(Number(e.target.value));
  const scrub = $('#scrub');
  const shown = () => [...videos.values()].filter((v) => !v.hidden && v.src);
  scrub.addEventListener('input', () => {
    st.scrubbing = true;
    const t = Number(scrub.value);
    scrubber.show([...videos].map(([c, video]) => ({ video, src: seg().cams[c] })), t);
    scrubber.seek(shown(), t);
    updateTime();
  });
  const scrubDone = () => {
    if (!st.scrubbing) return;
    st.scrubbing = false;
    seek(Number(scrub.value));
    scrubber.release([...videos.values()]);
  };
  scrub.addEventListener('change', scrubDone);
  scrub.addEventListener('pointerup', scrubDone);
  // the frame and time under the pointer, above the slider (hover with a
  // mouse, while dragging on a phone)
  const tip = attachTimelineTip(scrub, (x) => {
    const s = seg();
    if (!s) return null;
    const r = scrub.getBoundingClientRect();
    const t = Math.max(0, Math.min(1, (x - r.left) / r.width)) * (Number(scrub.max) || 60);
    const src = s.cams[st.focus] || s.cams.front || Object.values(s.cams)[0];
    return src ? { src, t, label: clockAt(startOf(s), t) } : null;
  });
  ctx.cleanup(() => tip.destroy());
  view.querySelectorAll('.clip-dot').forEach((b) => { b.onclick = () => load(Number(b.dataset.seg), st.playing); });
  for (const [c, t] of tiles) t.addEventListener('click', () => pickCam(c));
  $('#full').onclick = () => {
    const p = view;
    if (document.fullscreenElement) document.exitFullscreen?.().catch(() => {});
    else if (p.requestFullscreen) p.requestFullscreen().catch(() => toast('Full screen isn’t available here.'));
    else {
      // iPhone Safari: only a video can go full screen
      const m = videos.get(bigNow() || masterCam());
      if (m?.webkitEnterFullscreen) m.webkitEnterFullscreen();
    }
  };
  const setUnits = (u) => {
    st.units = u;
    if (UNITS.metric() !== (u === 'kmh')) UNITS.set(u === 'kmh');
    const b = $('#units');
    if (b) b.textContent = `Show speed in ${st.units === 'mph' ? 'km/h' : 'mph'}`;
    moments.refresh();
    updateTime();
  };
  $('#units').onclick = () => setUnits(st.units === 'mph' ? 'kmh' : 'mph');
  // (flipped on the car data's button, another page or another tab)
  ctx.cleanup(UNITS.onChange((m) => { if (ctx.alive() && (st.units === 'kmh') !== m) setUnits(m ? 'kmh' : 'mph'); }));
  $('#protect')?.addEventListener('click', async (e) => {
    const b = e.currentTarget;
    if (await setProtected(v, [rec.id], !rec.protected)) {
      // (the page is made anew: a paused video does not start by itself then)
      if (ctx.alive() && !st.playing && !st.wantPlay) history.replaceState(history.state, '', location.hash.replace('&autoplay=1', ''));
      ctx.rerender();
    }
    b.blur();
  });
  $('#trash')?.addEventListener('click', async () => {
    pauseAll();
    if (await moveToBin(v, [rec], { alive: ctx.alive, admin }) && ctx.alive()) {
      if (nextHref) go(nextHref);
      else go(`#/footage/${enc(theDay)}?vehicle=${enc(v.id)}`);
    }
  });

  // the hour buttons: another part of the day, at the same moment when it is in it
  function wireHourRow() {
    const row = $('#hour-row');
    if (!row) return;
    ctx.cleanup(wireHours(row, {
      onHour: (h) => {
        const s = seg();
        const t = pendingSeek > 0 ? pendingSeek : master()?.currentTime || 0;
        const stays = s && (h === null || inHour(s, theDay, h));
        const at = stays ? `&at=${enc(`${s.ts.replace(' ', '_').replace(/:/g, '-')}~${t.toFixed(2)}`)}` : '';
        const hash = hourHref(h, `${at}${st.playing || st.wantPlay ? '&autoplay=1' : ''}`);
        // (the keyboard's place is kept; after a click, Space is the player's again)
        carry = { hash, clip: stays ? s : null, t, marks: xp.isOpen() ? marks || [] : null, focus: Boolean(row.querySelector(':focus-visible')) };
        go(hash);
      }
    }));
    const on = row.querySelector('[aria-pressed="true"]');
    const list = on?.parentElement;
    if (!on) return;
    if (from?.focus) on.focus({ preventScroll: true });
    // on a phone the row scrolls: the chosen hour is in sight
    const [a, b] = [on.getBoundingClientRect(), list.getBoundingClientRect()];
    list.scrollLeft += a.left - b.left - (b.width - a.width) / 2;
  }

  const onKey = (e) => {
    if (e.defaultPrevented || e.metaKey || e.ctrlKey || e.altKey) return;
    if (document.querySelector('dialog[open]')) return;
    const tag = e.target?.tagName;
    if ((tag === 'INPUT' && e.target.type !== 'range') || tag === 'TEXTAREA' || tag === 'SELECT') return;
    const k = e.key;
    let handled = true;
    if (k === ' ' || k === 'k' || k === 'K') {
      if (tag === 'BUTTON' && k === ' ') { handled = false; } else toggle();
    } else if (k === 'ArrowLeft') step(-5);
    else if (k === 'ArrowRight') step(5);
    else if (k === 'j' || k === 'J') step(-10);
    else if (k === 'l' || k === 'L') step(10);
    else if (k === ',') { pauseAll(); step(-1 / 30); }
    else if (k === '.') { pauseAll(); step(1 / 30); }
    else if (k === '[') changeSeg(-1);
    else if (k === ']') changeSeg(1);
    else if (k === 'p' || k === 'P') { if (prevHref) go(prevHref); }
    else if (k === 'n' || k === 'N') { if (nextHref) go(nextHref); }
    else if (KEY_CAM[k] && tiles.has(KEY_CAM[k])) pickCam(KEY_CAM[k]);
    else if (k === '0' || k === 'g' || k === 'G' || (k === 'Escape' && st.focus)) setFocus(null);
    else if (k === '+' || k === '=') setRate(SPEEDS[Math.min(SPEEDS.length - 1, SPEEDS.indexOf(st.rate) + 1)]);
    else if (k === '-' || k === '_') setRate(SPEEDS[Math.max(0, SPEEDS.indexOf(st.rate) - 1)]);
    else if (k === 'f' || k === 'F') $('#full').click();
    else if (k === 'e' || k === 'E') xp.toggle();
    else handled = false;
    if (handled) e.preventDefault();
  };
  document.addEventListener('keydown', onKey);
  ctx.cleanup(() => {
    document.removeEventListener('keydown', onKey);
    for (const vid of videos.values()) { vid.pause(); vid.removeAttribute('src'); vid.load(); }
    // (the day's next recording opens in the same full screen)
    if (opensPlayer(location.hash)) return;
    bigCam = null;
    if (document.fullscreenElement) document.exitFullscreen?.().catch(() => {});
  });
  // a hidden tab stops playing (battery on phones), unless a camera is popped out (web/viewerExtras.js)
  ctx.cleanup(pauseWhenHidden(() => { if (st.playing || st.wantPlay) pauseAll(); }));

  // pop out, zoom a still, frame by frame on phones, and where you were for
  // "Pick up where you left off" (web/viewerExtras.js)
  const extras = attachViewerExtras({
    stage: $('#cams'), videos: () => shown(), main: () => master(), buttons: $('#full').parentElement,
    // one frame (Tesla records 36 a second); step() moves by seconds
    step: (dir) => { pauseAll(); step(dir / 36); },
    where: () => { const s = seg(); const m = master(); return s && m ? { vehicle: v.id, day: theDay, clip: s.ts.replace(' ', '_').replace(/:/g, '-'), second: m.currentTime, lateS: s.lateS } : null; },
    clock: (hms) => wall(hms),
    offerResume: false
  });
  ctx.cleanup(() => extras.destroy());
  // three saved camera layouts (web/layouts.js)
  const slots = createLayoutSlots($('#full').parentElement, {
    key: 'daylight',
    get: () => ({ focus: st.focus || null }),
    apply: (l) => { if ((l.focus || null) !== (st.focus || null)) setFocus(l.focus || st.focus); },
    describe: (l) => (l.focus ? `${CAM_WORD[l.focus] || l.focus} camera large` : 'all cameras')
  });
  ctx.cleanup(() => slots.destroy());
  const atSeg = atClip ? segOf(atClip) : -1;
  if (atSeg >= 0) st.seg = atSeg;
  if (bigCam?.vehicle === v.id && bigCam.day === theDay) {
    if (tiles.has(bigCam.cam)) setFocus(bigCam.cam);
    else st.focus = bigCam.cam; // (this recording has no file of it: load() shows another one large)
  }
  // (from an hour button: the very moment, without the run-up a found moment gets)
  const same = from?.clip ? sameMoment(segs, from.clip, from.t) : null;
  if (same) st.seg = same.index;
  // an event opened by itself starts just before it happened (not one the day plays on into: no minute is skipped)
  const event = recId && hour === null && !atClip && !after && !ctx.query.get('seg') ? eventSpot(segs, rec.eventAt) : null;
  if (event) st.seg = event.index;
  // (with less motion asked for, only what already played goes on by itself, and a moment picked to be watched)
  const autoplay = ctx.query.get('autoplay') === '1' && (!reducedMotion() || Boolean(after || from || atClip));
  load(st.seg, autoplay, same ? same.t : atSeg >= 0 ? Math.max(0, (Number(atSec) || 0) - 3) : event ? event.t : null);
  wireHourRow();
  // (a moment of another hour or day, opened from further down the page before)
  if (atClip && !from && window.scrollY > 0) inSight();
  // export=1 (Footage's Export): the panel open, from the first clip to the last
  if (segs.length && ctx.query.get('export') === '1') xp.openWith();
  else if (segs.length && from?.marks) {
    // it was open: with the same start and end, or this hour's when they are not in it
    const [a, b] = from.marks.map((p) => sameMoment(segs, p.clip, p.t));
    if (a && b) xp.openWith(a, b);
    else if (hour !== null) xp.openWith();
    else xp.open();
  }
  moments.load(v.id, theDay);
  if (!present.length) drawDash(null, 'none');
  if (map) loadRoute();
}
