// Fast timeline dragging, shared by the built-in Viewer and the interface
// packs (and the preview over a timeline, and flipping through a thumbnail:
// below). Two parts:
//
// 1. Previews: while the timeline is dragged, every camera shows a small
//    frame of the second under the pointer at once, from a grid the server
//    makes per clip and camera (server/scrubFrames.js, GET /api/scrub). It
//    works across clips too, so the Viewer only has to load another clip
//    when the drag ends. A clip's grid is asked for once the pointer rests
//    on it, dropped when it goes on before it came, and not asked for again
//    for a while when it cannot be made.
// 2. One seek at a time: a camera that is still seeking is not sent the next
//    position; it gets the latest one as soon as it is done, instead of every
//    move cancelling the last before a frame is shown.
//
//   const scrub = createScrubber();
//   // while dragging, the clip under the pointer and the time in it:
//   scrub.show([{ video, src: clip.files.front }, ...], t);   // every camera shown, at once
//   scrub.seek(videos, t);          // same clip: the real seek, one at a time
//   // when the drag ends, after the Viewer's own seek or clip change:
//   scrub.release(videos);          // previews give way once each video shows its frame
//                                   // (and at once over a video no longer among them)
//   scrub.forget(videos);           // drop the seeks still to be sent (another clip comes)
//   scrub.warm([paths...]);         // fetch grids ahead (the clip opened, its neighbours)
//
// A `src` is a clip's file path or its /api/media URL.

const COLS = 10;
const ROWS = 7;
const MAX_IMAGES = 60;

// A grid takes the server a second or two to make, and a day is hundreds of
// clips: one is asked for once the pointer rests on a clip this long, not for
// each clip it passes
const REST_MS = 140;
// Grids asked for ahead (warm) load this many at a time, in the order given
const AHEAD = 3;
// One that could not be made is not asked for again for this long
const FAILED_MS = 120000;
// The server too busy to make one now (503): asked again after this, while it is still wanted
const BUSY_MS = 5000;

const images = new Map(); // path -> { img, ready, last, lit }
const failed = new Map(); // path -> when
const waiters = new Map(); // path -> Set of (ok) => …, told once when its grid is there or cannot be made
// who wants which grids now: a timeline's preview, a drag, a thumbnail, and
// 'ahead'. A load nobody wants any more is dropped (the server drops it too).
const wants = new Map(); // owner -> { paths: Set, timer }
let ahead = []; // paths of warm() still to load

function pathOf(src) {
  if (!src) return null;
  if (src.startsWith('/') && !src.startsWith('/api/')) return src;
  try {
    const u = new URL(src, location.href);
    return u.pathname === '/api/media' || u.pathname === '/api/scrub' ? u.searchParams.get('path') : null;
  } catch {
    return null;
  }
}

/** The grid of a clip if it has been asked for ({ ready, … }); nothing is asked for here. */
function grid(path) {
  const e = path ? images.get(path) : null;
  if (e) {
    images.delete(path);
    images.set(path, e); // most recently used last
  }
  return e || null;
}
/** Whether a clip's grid could not be made, lately. */
function refused(path) {
  const at = failed.get(path);
  if (at !== undefined && Date.now() - at >= FAILED_MS) failed.delete(path);
  return failed.has(path);
}
/** fn(ok) once when the clip's grid is there (true) or cannot be made (false); never when it is dropped. */
function when(path, fn) {
  if (!waiters.has(path)) waiters.set(path, new Set());
  waiters.get(path).add(fn);
}
function tell(path, ok) {
  const fns = waiters.get(path);
  waiters.delete(path);
  for (const fn of fns || []) fn(ok);
}

/**
 * What a grid's pixels (RGBA, w x h) have in them: the last second with a
 * frame (a clip under 70 seconds leaves the rest of its grid black), and
 * which frames show anything at all.
 */
export function readGrid(data, w, h) {
  const cells = COLS * ROWS;
  const top = new Array(cells).fill(0);
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const at = (y * w + x) * 4;
      const i = Math.floor((y * ROWS) / h) * COLS + Math.floor((x * COLS) / w);
      const light = Math.max(data[at], data[at + 1], data[at + 2]);
      if (light > top[i]) top[i] = light;
    }
  }
  let last = cells - 1;
  while (last > 0 && top[last] <= 6) last--;
  return { last, lit: top.map((v) => v > 30) };
}
/**
 * The frame to draw for second t: its own, never past the clip's last. lit: the
 * nearest that shows something instead of a black one, -1 when none does.
 */
export function frameOf(g, t, lit = false) {
  const i = Math.max(0, Math.min(g.last, Math.floor(Number(t) || 0)));
  if (!lit || g.lit[i]) return i;
  for (let d = 1; d <= g.last; d++) {
    if (i - d >= 0 && g.lit[i - d]) return i - d;
    if (i + d <= g.last && g.lit[i + d]) return i + d;
  }
  return -1;
}
function look(img) {
  try {
    const c = document.createElement('canvas');
    c.width = COLS * 12;
    c.height = ROWS * 9;
    const x = c.getContext('2d', { willReadFrequently: true });
    x.drawImage(img, 0, 0, c.width, c.height);
    return readGrid(x.getImageData(0, 0, c.width, c.height).data, c.width, c.height);
  } catch { return { last: COLS * ROWS - 1, lit: new Array(COLS * ROWS).fill(true) }; /* drawn as it is */ }
}

/** Whether a picture that did not load is one the server was only too busy to make (an image does not say why). */
async function wasBusy(url, signal) {
  try {
    const res = await fetch(url, { credentials: 'same-origin', signal });
    res.body?.cancel?.().catch(() => { /* not needed */ });
    return res.status === 503 || (res.ok ? 'made' : false); // (made: while it was asked)
  } catch { return false; }
}

function load(path) {
  const img = new Image();
  img.decoding = 'async';
  const url = `/api/scrub?v=2&path=${encodeURIComponent(path)}`; // v: previews made exact (server/scrubFrames.js)
  const e = { img, ready: false, last: COLS * ROWS - 1, lit: [], stop: new AbortController() };
  let made = false;
  const fail = () => {
    if (images.get(path) !== e) return;
    images.delete(path);
    failed.set(path, Date.now());
    if (failed.size > 500) failed.delete(failed.keys().next().value);
    tell(path, false);
    loadAhead();
  };
  img.onload = async () => {
    // (decoded first: a picture still being decoded is drawn as nothing)
    try { await img.decode?.(); } catch { /* looked at below */ }
    if (images.get(path) !== e) return;
    if (!(img.naturalWidth > 0)) { fail(); return; }
    Object.assign(e, look(img), { ready: true });
    tell(path, true);
    loadAhead();
  };
  img.onerror = async () => {
    const busy = await wasBusy(url, e.stop.signal);
    if (images.get(path) !== e) return;
    // (one that is there and still does not load is damaged: loaded once more, not for ever)
    if (!busy || (busy === 'made' && made)) { fail(); return; }
    made = busy === 'made';
    setTimeout(() => { if (images.get(path) === e) img.src = url; }, made ? 0 : BUSY_MS);
  };
  img.src = url;
  images.set(path, e);
  while (images.size > MAX_IMAGES) drop(images.keys().next().value);
}
/** Let go of a grid; one still loading is cancelled. */
function drop(path) {
  const e = images.get(path);
  images.delete(path);
  if (!e || e.ready) return;
  waiters.delete(path);
  e.stop.abort();
  e.img.onload = null;
  e.img.onerror = null;
  e.img.removeAttribute('src');
}
const wanted = (path) => [...wants.values()].some((w) => w.paths.has(path));
function loadAhead() {
  while (ahead.length && [...images.values()].filter((e) => !e.ready).length < AHEAD) {
    const path = ahead.shift();
    if (!images.has(path) && wanted(path) && !refused(path)) load(path);
  }
}
/**
 * The grids `owner` wants now, in place of those it wanted before: asked for
 * once it has wanted these for `rest` ms. None: it wants nothing any more.
 */
function ask(owner, list, rest = REST_MS) {
  if (!list.length && !wants.has(owner)) return;
  const paths = new Set(list.filter(Boolean));
  const had = wants.get(owner);
  const same = had && had.paths.size === paths.size && [...paths].every((p) => had.paths.has(p));
  // (the same clip still: its wait goes on, however the pointer moves in it)
  if (same && had.timer) return;
  clearTimeout(had?.timer);
  const w = { paths, timer: 0 };
  if (paths.size) wants.set(owner, w); else wants.delete(owner);
  for (const [path, e] of [...images]) if (!e.ready && !wanted(path)) drop(path);
  for (const path of [...waiters.keys()]) if (!wanted(path)) waiters.delete(path);
  const missing = () => [...paths].filter((p) => !images.has(p) && !refused(p));
  if (owner === 'ahead') ahead = missing();
  else if (missing().length) w.timer = setTimeout(() => { w.timer = 0; missing().forEach(load); }, rest);
  loadAhead();
}

// Where a clip's path says it is from: its folder and camera, and its time in ms.
function placeOf(path) {
  const m = /^(.*[\\/])(\d{4})-(\d\d)-(\d\d)_(\d\d)-(\d\d)-(\d\d)-([a-z0-9_]+)\.mp4$/i.exec(path || '');
  return m ? { of: `${m[1]} ${m[8].toLowerCase()}`, ms: Date.UTC(+m[2], m[3] - 1, +m[4], +m[5], +m[6], +m[7]) } : null;
}
// how far off a frame may be that stands in while a clip's own is made
const NEAR_MS = 10 * 60000;
/** The nearest frame there is already of the same camera: { g, t }, or null. ready: [[path, grid]]. */
export function nearestFrame(path, t, ready) {
  const me = placeOf(path);
  if (!me) return null;
  let best = null;
  for (const [p, g] of ready) {
    const it = g.ready && placeOf(p);
    if (!it || it.of !== me.of) continue;
    const off = Math.abs(it.ms - me.ms);
    if (off <= NEAR_MS && (!best || off < best.off)) best = { off, g, t: it.ms < me.ms ? g.last : 0 };
  }
  return best && { g: best.g, t: best.t };
}

// The preview over the timeline, as video sites have it: a small frame of
// the second under the pointer, with its time, above the bar. With a mouse
// it follows the pointer without a click; on a touch screen it shows while
// a finger drags. `at(clientX)` says what is there: { src, t, label } (src
// a clip's path or /api/media URL, t the second in it), or null for nothing.
//
//   const tip = attachTimelineTip(timelineEl, (x) => ({ src, t, label }));
//   tip.destroy();
const TIP_WIDTH = 176;

// The time of day `off` seconds into a clip named by its start
// (…_HH-MM-SS), as "HH-MM-SS" for an interface's own clock format, or null.
// lateS: how many seconds before its name the clip starts (the car names some late).
export function timeAfter(key, off, lateS = 0) {
  const m = /(\d{2})-(\d{2})-(\d{2})(?:-[a-z_]+)?(?:\.mp4)?$/i.exec(String(key || ''));
  if (!m) return null;
  const at = (86400 + Number(m[1]) * 3600 + Number(m[2]) * 60 + Number(m[3]) + Math.floor(Math.max(0, off)) - (Math.floor(Number(lateS)) || 0)) % 86400;
  const p2 = (n) => String(n).padStart(2, '0');
  return `${p2(Math.floor(at / 3600))}-${p2(Math.floor(at / 60) % 60)}-${p2(at % 60)}`;
}
export function attachTimelineTip(bar, at, { width = TIP_WIDTH, thumb = null } = {}) {
  // a slider's knob centre travels the bar less its own width: the pointer
  // is mapped the same way, so the preview is the second a click goes to
  const knob = thumb ?? (bar.matches?.('input[type="range"]') ? 16 : 0);
  const along = (x) => {
    if (!knob) return x;
    const r = bar.getBoundingClientRect();
    const f = Math.max(0, Math.min(1, (x - r.left - knob / 2) / Math.max(1, r.width - knob)));
    return r.left + f * r.width;
  };
  if (!bar) return { destroy() {} };
  const tip = document.createElement('div');
  tip.className = 'sentry-tip';
  tip.setAttribute('aria-hidden', 'true');
  tip.style.cssText = 'position:fixed;left:0;top:0;z-index:2147483000;pointer-events:none;display:none;'
    + 'flex-direction:column;align-items:center;gap:4px;transition:opacity .08s;';
  const pic = document.createElement('div');
  pic.className = 'sentry-tip-frame';
  // (never an empty black box: the frame, or one nearby and "Loading", or why there is none)
  pic.style.cssText = `position:relative;width:${width}px;height:${Math.round(width * 3 / 4)}px;border:2px solid rgba(255,255,255,.92);border-radius:6px;`
    + 'background:#39424f;box-shadow:0 4px 18px rgba(0,0,0,.55);overflow:hidden;display:grid;place-items:center;';
  const frame = document.createElement('canvas');
  frame.style.cssText = 'position:absolute;inset:0;width:100%;height:100%;display:none;';
  const said = document.createElement('span');
  said.className = 'sentry-tip-said';
  said.style.cssText = 'position:relative;font:600 12px/1.3 system-ui,sans-serif;color:#fff;padding:3px 8px;border-radius:4px;background:rgba(57,66,79,.85);';
  pic.append(frame, said);
  const label = document.createElement('div');
  label.className = 'sentry-tip-time';
  label.style.cssText = 'font:600 12px/1.2 system-ui,sans-serif;color:#fff;padding:2px 7px;border-radius:4px;'
    + 'background:rgba(0,0,0,.72);font-variant-numeric:tabular-nums;white-space:nowrap;';
  tip.append(pic, label);
  document.body.appendChild(tip);

  let want = null; // { path, t } shown or awaited
  let dragging = false;
  const me = {}; // this preview among those who want grids
  const arrived = () => { if (want) paint(); }; // (one per grid, however often the pointer moves)

  /** Frame i of a grid in the box; text over it ('' for the very frame asked for). i < 0: none. */
  function show(g, i, text) {
    said.textContent = text;
    said.style.display = text ? '' : 'none';
    frame.style.display = g && i >= 0 ? '' : 'none';
    if (!g || i < 0) return;
    const cw = g.img.naturalWidth / COLS;
    const ch = g.img.naturalHeight / ROWS;
    pic.style.height = `${Math.round(width * ch / cw)}px`;
    frame.width = Math.round(cw);
    frame.height = Math.round(ch);
    frame.style.opacity = text ? '.55' : '1';
    frame.getContext('2d').drawImage(g.img, (i % COLS) * cw, Math.floor(i / COLS) * ch, cw, ch, 0, 0, frame.width, frame.height);
  }
  function paint() {
    const { path, t } = want;
    ask(me, [path]);
    const g = grid(path);
    if (g?.ready) {
      const i = frameOf(g, t, true);
      show(g, i, i < 0 ? 'Too dark to see' : '');
    } else if (refused(path)) show(null, -1, 'No preview');
    else {
      when(path, arrived);
      const near = nearestFrame(path, t, images);
      show(near?.g, near ? frameOf(near.g, near.t, true) : -1, 'Loading…');
    }
  }

  function showAt(x) {
    const what = at(along(x));
    const path = what && pathOf(what.src);
    if (!what || !path) { hide(); return; }
    want = { path, t: what.t };
    label.textContent = what.label || '';
    label.style.display = what.label ? '' : 'none';
    paint();
    tip.style.display = 'flex';
    const r = bar.getBoundingClientRect();
    const w = tip.offsetWidth;
    const left = Math.max(6, Math.min(window.innerWidth - w - 6, x - w / 2));
    const top = Math.max(6, r.top - tip.offsetHeight - 10);
    tip.style.transform = `translate(${Math.round(left)}px,${Math.round(top)}px)`;
  }

  function hide() {
    if (want) ask(me, []);
    want = null;
    tip.style.display = 'none';
  }

  const onMove = (e) => {
    // a mouse shows it on hover; a finger or pen only while dragging
    if (e.pointerType === 'mouse' || dragging) showAt(e.clientX);
  };
  const onDown = (e) => { dragging = true; showAt(e.clientX); };
  const onUp = (e) => { dragging = false; if (e.pointerType !== 'mouse') hide(); };
  const onLeave = () => { if (!dragging) hide(); };
  bar.addEventListener('pointermove', onMove);
  bar.addEventListener('pointerdown', onDown);
  bar.addEventListener('pointerup', onUp);
  bar.addEventListener('pointercancel', onUp);
  bar.addEventListener('pointerleave', onLeave);
  window.addEventListener('scroll', hide, { passive: true, capture: true });
  return {
    destroy() {
      hide();
      bar.removeEventListener('pointermove', onMove);
      bar.removeEventListener('pointerdown', onDown);
      bar.removeEventListener('pointerup', onUp);
      bar.removeEventListener('pointercancel', onUp);
      bar.removeEventListener('pointerleave', onLeave);
      window.removeEventListener('scroll', hide, { capture: true });
      tip.remove();
    },
    hide
  };
}

// where one value of a video's object-position puts the frame's edge in its
// box: `room` is the box less the frame (centred for any other value)
function placed(v, room) {
  const m = /^(-?[\d.]+)(%|px)$/.exec(v);
  if (!m) return room / 2;
  return m[2] === '%' ? (room * Number(m[1])) / 100 : Number(m[1]);
}

export function createScrubber() {
  const me = {}; // this scrubber among those who want grids
  const layers = new WeakMap(); // video -> preview element
  const seeks = new WeakMap(); // video -> { want, sent }
  const shown = new Set();
  // video -> the preview request waiting for its grid ({ path, t }). hide()
  // drops them all; release() keeps only those of the videos it names (also
  // when it is called again for them), and those draw only while their video
  // loads that clip and shows no frame of its own yet (settle drops them then)
  let wanted = new WeakMap();
  const waiting = new Set(); // the last release()'s videos whose request still waits
  const released = new WeakSet(); // its drag or load is over: the preview goes when the video shows a frame
  let settling = 0;
  let settleStart = 0;

  // previews of released videos give way once each video shows its frame
  // (restarted when a late preview appears)
  function settle(restart = true) {
    if (restart) settleStart = performance.now();
    cancelAnimationFrame(settling);
    const check = () => {
      const age = performance.now() - settleStart;
      const ownFrame = (v) => age > 60 && !v.seeking && v.readyState >= 2;
      for (const v of [...shown]) {
        if (released.has(v) && ownFrame(v)) hideOne(v, true);
      }
      for (const v of [...waiting]) {
        if (!wanted.has(v) || ownFrame(v)) {
          wanted.delete(v);
          waiting.delete(v);
        }
      }
      const left = [...shown].some((v) => released.has(v)) || waiting.size > 0;
      if (left && age < 8000) settling = requestAnimationFrame(check);
      else if (left) {
        for (const v of [...shown]) if (released.has(v)) hideOne(v, true);
        for (const v of waiting) wanted.delete(v);
        waiting.clear();
      }
    };
    settling = requestAnimationFrame(check);
  }

  function layerFor(video) {
    let el = layers.get(video);
    // (a video moved to another place gets a layer there)
    if (el && el.isConnected && el.parentElement === video.parentElement) return el;
    el?.remove();
    const host = video.parentElement;
    if (!host) return null;
    if (getComputedStyle(host).position === 'static') host.style.position = 'relative';
    el = document.createElement('div');
    el.className = 'sentry-scrub';
    el.setAttribute('aria-hidden', 'true');
    el.style.cssText = 'position:absolute;pointer-events:none;background-repeat:no-repeat;z-index:0;display:none';
    video.after(el);
    layers.set(video, el);
    return el;
  }

  // the frame of second t, fitted to the video as the video itself is
  // (object-fit, object-position), over the video's box, mirrored or zoomed
  // if the video is. Only the frame is drawn: where the video shows black
  // bands (a frame of another shape than the box), the layer is cut away, or
  // the grid's frames before and after would show there.
  function draw(video, path, t) {
    const g = grid(path);
    const el = layerFor(video);
    if (!el) {
      wanted.delete(video);
      return;
    }
    if (!g?.ready) {
      hideOne(video);
      // drawn when the grid arrives (show() asks for it), if this is still
      // wanted and the video still has nothing to show
      if (!refused(path)) {
        const req = { path, t };
        wanted.set(video, req);
        when(path, (ok) => {
          // (a newer request took its place, or hide() or a release() without
          // this video dropped it)
          if (wanted.get(video) !== req) return;
          wanted.delete(video);
          waiting.delete(video);
          if (!ok || showsIt(video, path, t)) return;
          // once let go, only for the clip the video is loading
          if (released.has(video) && pathOf(video.currentSrc || video.src) !== path) return;
          // never over a frame of its own: of this clip, or any once let go
          if (video.readyState >= 2 && !video.seeking && (pathOf(video.currentSrc) === path || released.has(video))) return;
          draw(video, path, t);
          if (released.has(video)) settle();
        });
      }
      return;
    }
    const W = video.offsetWidth;
    const H = video.offsetHeight;
    if (!W || !H) { hideOne(video, true); return; }
    const cs = getComputedStyle(video);
    // the frame's shape: the video's own once it is known, else a grid
    // frame's (those are rounded to even pixels, so a little off at times)
    const known = video.videoWidth > 0 && video.videoHeight > 0;
    const cw = known ? video.videoWidth : g.img.naturalWidth / COLS;
    const ch = known ? video.videoHeight : g.img.naturalHeight / ROWS;
    let fw = W;
    let fh = H;
    if (cs.objectFit !== 'fill') {
      let s = cs.objectFit === 'cover' ? Math.max(W / cw, H / ch) : Math.min(W / cw, H / ch);
      // none: the video's own size; scale-down: that, if it is smaller (both
      // as contain while the video's size is not known yet)
      if (known && cs.objectFit === 'none') s = 1;
      else if (known && cs.objectFit === 'scale-down') s = Math.min(s, 1);
      fw = cw * s;
      fh = ch * s;
    }
    // the frame's top left corner in the box (centred unless the video
    // places it otherwise)
    const place = String(cs.objectPosition || '').split(' ');
    const fx = place.length === 2 ? placed(place[0], W - fw) : (W - fw) / 2;
    const fy = place.length === 2 ? placed(place[1], H - fh) : (H - fh) / 2;
    const i = frameOf(g, t);
    const ox = fx - (i % COLS) * fw;
    const oy = fy - Math.floor(i / COLS) * fh;
    // the bands beside the frame, cut away (top, right, bottom, left); none
    // when the frame fills the box (cover, fill)
    const cut = [fy, W - fx - fw, H - fy - fh, fx].map((v) => (v > 0.01 ? v : 0));
    // at the video's own stacking level, so just over it (the layer comes
    // after it) and under what the page puts over it: the Viewer lifts the
    // front tile's video (that tile holds the compact dashboard)
    const z = /^-?\d+$/.test(cs.zIndex) ? cs.zIndex : '0';
    // moved as the video is: its transform, and a zoom given apart from it
    // (scale, translate: web/viewerExtras.js), about the same origin. The
    // cut is made first, so it zooms with the frame.
    const moved = (v) => (v && v !== 'none' ? v : '');
    Object.assign(el.style, {
      left: `${video.offsetLeft}px`, top: `${video.offsetTop}px`, width: `${W}px`, height: `${H}px`,
      backgroundImage: `url("${g.img.src}")`, backgroundSize: `${fw * COLS}px ${fh * ROWS}px`,
      backgroundPosition: `${ox}px ${oy}px`, transform: moved(cs.transform),
      scale: moved(cs.scale), translate: moved(cs.translate), rotate: moved(cs.rotate),
      transformOrigin: cs.transformOrigin || '',
      clipPath: cut.some((v) => v > 0) ? `inset(${cut.map((v) => `${v}px`).join(' ')})` : '',
      borderRadius: cs.borderRadius, zIndex: z, display: 'block'
    });
    shown.add(video);
    wanted.delete(video);
  }

  function hideOne(video, forget = false) {
    if (forget) {
      wanted.delete(video);
      waiting.delete(video);
    }
    const el = layers.get(video);
    if (el) el.style.display = 'none';
    shown.delete(video);
  }

  // the video already shows (about) this frame of this clip: no preview
  function showsIt(video, path, t) {
    return pathOf(video.currentSrc || video.src) === path && !video.seeking && video.readyState >= 2
      && Math.abs(video.currentTime - t) < 0.25;
  }

  function onSeeked(e) {
    const v = e.target;
    const s = seeks.get(v);
    if (s && s.want !== s.sent && Number.isFinite(s.want)) {
      s.sent = s.want;
      try { v.currentTime = s.want; } catch { /* not seekable yet */ }
    } else if (s && s.path && Number.isFinite(s.want) && showsIt(v, s.path, s.want)) {
      hideOne(v, true);
    }
  }

  return {
    // previews of the clip under the pointer: [{ video, src }] and the time in
    // that clip. These are all the videos previewed now: a request still
    // waiting from before is dropped, and so is the preview of any other video
    // (one taken off the screen meanwhile: a preloaded minute swaps its own in)
    show(pairs, t) {
      cancelAnimationFrame(settling);
      wanted = new WeakMap();
      waiting.clear();
      const now = new Set();
      const paths = [];
      for (const { video, src } of pairs) {
        if (!video) continue;
        now.add(video);
        released.delete(video);
        const path = pathOf(src);
        const s = seeks.get(video);
        if (s) { s.path = path; s.want = s.want ?? t; }
        if (!path || showsIt(video, path, t)) hideOne(video, true);
        else {
          paths.push(path);
          draw(video, path, t);
        }
      }
      // (asked for once the drag rests on this clip; those of the clips it passed are dropped)
      ask(me, paths);
      for (const v of [...shown]) if (!now.has(v)) hideOne(v, true);
    },
    // the real seek within the clip that is loaded, one at a time per video
    seek(videos, t) {
      for (const v of videos) {
        if (!v) continue;
        let s = seeks.get(v);
        if (!s) {
          s = { want: t, sent: null, path: null };
          seeks.set(v, s);
          v.addEventListener('seeked', onSeeked);
        }
        s.want = t;
        if (!v.seeking) {
          s.sent = t;
          try { v.currentTime = t; } catch { /* not seekable yet */ }
        }
      }
    },
    // the drag ended: each preview goes once its video shows the frame
    release(videos) {
      const kept = new WeakMap();
      waiting.clear();
      for (const v of videos) {
        if (!v) continue;
        const s = seeks.get(v);
        if (s) s.want = s.sent = s.path = null;
        released.add(v);
        const req = wanted.get(v);
        if (req) {
          kept.set(v, req);
          waiting.add(v);
        }
      }
      wanted = kept;
      // a video taken off the screen meanwhile (another took its place) shows
      // nothing through its preview any more
      const now = new Set(videos);
      for (const v of [...shown]) if (!now.has(v)) hideOne(v, true);
      settle();
    },
    // seeks not sent yet are dropped: the video is about to show another clip
    // or place, and must not be sent back to an earlier one
    forget(videos) {
      for (const v of videos) {
        const s = v && seeks.get(v);
        if (s) s.want = s.sent = s.path = null;
      }
    },
    warm(srcs) {
      ask('ahead', (srcs || []).map(pathOf));
    },
    hide() {
      ask(me, []);
      cancelAnimationFrame(settling);
      wanted = new WeakMap();
      waiting.clear();
      for (const v of [...shown]) hideOne(v, true);
    }
  };
}

// Flip through a recording on its thumbnail: moving the mouse across a
// recording's picture shows its frames from start to end (the front camera's
// preview grids), as streaming sites do. One listener for a whole list:
//
//   hoverFrames(listEl, '.thumb');   // which recording: the thumbnail's own URL
//   hoverFrames(listEl, '.thumb', (thumb) => ({ vehicleId, recordingId }));
//
// The picture's box gets a layer on top while the mouse is over it.
const FLIP_CLIP_SECONDS = 60;
const flipClips = new Map(); // `${vehicle}/${recording}` -> Promise<[front clip paths]>
function frontClipsOf(vehicleId, recordingId) {
  const key = `${vehicleId}/${recordingId}`;
  if (!flipClips.has(key)) {
    flipClips.set(key, fetch(`/api/vehicles/${encodeURIComponent(vehicleId)}/recordings/${encodeURIComponent(recordingId)}`, { credentials: 'same-origin' })
      .then((r) => (r.ok ? r.json() : { files: [] }))
      .then((d) => (d.files || []).map((f) => f.path).filter((p) => /-front\.mp4$/i.test(p || '')).sort())
      .catch(() => []));
    if (flipClips.size > 300) flipClips.delete(flipClips.keys().next().value);
  }
  return flipClips.get(key);
}

// (an hour's picture says which hour: ?at=YYYY-MM-DD_HH, and flips through that alone)
const THUMB_URL = /\/api\/vehicles\/([^/]+)\/recordings\/([^/]+)\/thumbnail(?:\?(?:.*&)?at=([\d_-]+))?/;
function fromThumbnail(el) {
  const img = el.matches?.('img') ? el : el.querySelector?.('img[src*="/thumbnail"]');
  const m = img && THUMB_URL.exec(img.getAttribute('src') || '');
  return m ? { vehicleId: decodeURIComponent(m[1]), recordingId: decodeURIComponent(m[2]), at: m[3] || '' } : null;
}

export function hoverFrames(root, selector, info = fromThumbnail) {
  if (!root) return { destroy() {} };
  let box = null;
  let layer = null;
  let clips = null;
  let token = 0;
  let lastX = 0;
  const me = {}; // this list among those who want grids
  const stop = () => {
    ask(me, []);
    token++;
    layer?.remove();
    layer = null;
    box = null;
    clips = null;
  };
  // one waiter however often the pointer moves while a grid loads (a Set keeps it once)
  const repaint = () => { if (box && clips?.length) paint(); };
  function paint() {
    if (!box || !clips?.length) return;
    const r = box.getBoundingClientRect();
    const f = Math.max(0, Math.min(0.999, (lastX - r.left) / r.width));
    const pos = f * clips.length;
    const i = Math.floor(pos);
    const t = (pos - i) * FLIP_CLIP_SECONDS;
    // (the clip under the pointer, then the next: the thumbnail stays until its frames are there)
    ask(me, clips.slice(i, i + 2));
    const g = grid(clips[i]);
    if (!g?.ready) {
      if (!refused(clips[i])) when(clips[i], repaint);
      return;
    }
    const n = frameOf(g, t, true);
    if (n < 0) return;
    if (!layer) {
      layer = document.createElement('div');
      layer.className = 'sentry-flip';
      layer.setAttribute('aria-hidden', 'true');
      layer.style.cssText = 'position:absolute;inset:0;pointer-events:none;background-repeat:no-repeat;z-index:1;border-radius:inherit;overflow:hidden';
      const bar = document.createElement('i');
      bar.style.cssText = 'position:absolute;left:0;bottom:0;height:3px;background:rgba(255,255,255,.9)';
      layer.appendChild(bar);
      if (getComputedStyle(box).position === 'static') box.style.position = 'relative';
      box.appendChild(layer);
    }
    // the frame covers the box (as a cropped thumbnail does)
    const cw = g.img.naturalWidth / COLS;
    const ch = g.img.naturalHeight / ROWS;
    const s = Math.max(r.width / cw, r.height / ch);
    const fw = cw * s;
    const fh = ch * s;
    Object.assign(layer.style, {
      backgroundImage: `url("${g.img.src}")`,
      backgroundSize: `${fw * COLS}px ${fh * ROWS}px`,
      backgroundPosition: `${(r.width - fw) / 2 - (n % COLS) * fw}px ${(r.height - fh) / 2 - Math.floor(n / COLS) * fh}px`
    });
    layer.firstChild.style.width = `${(f * 100).toFixed(1)}%`;
  }
  const onMove = (e) => {
    if (e.pointerType !== 'mouse') return;
    const el = e.target.closest?.(selector);
    if (!el || !root.contains(el)) { if (box) stop(); return; }
    lastX = e.clientX;
    if (el !== box) {
      stop();
      box = el;
      const want = info(el);
      if (!want?.vehicleId || !want?.recordingId) return;
      const mine = token;
      frontClipsOf(want.vehicleId, want.recordingId).then((list) => {
        if (mine !== token) return;
        clips = want.at ? list.filter((p) => p.split(/[\\/]/).pop().startsWith(want.at)) : list;
        paint();
      });
      return;
    }
    paint();
  };
  const onLeave = (e) => { if (box && !box.contains(e.relatedTarget)) stop(); };
  root.addEventListener('pointermove', onMove);
  root.addEventListener('pointerout', onLeave);
  return {
    destroy() {
      stop();
      root.removeEventListener('pointermove', onMove);
      root.removeEventListener('pointerout', onLeave);
    }
  };
}
