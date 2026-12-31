// Viewer conveniences, the same in every interface:
//
// - Picture in picture: a button that floats the main camera in its own
//   window, so the footage keeps playing while you use other tabs or apps
//   (pauseWhenHidden below keeps the page from pausing it then).
// - Resume: where you were (vehicle, clip, second) is remembered in this
//   browser; opening the Viewer later offers to go back there.
// - Zoom a still: while paused, scrolling (mouse) or pinching (touch) over a
//   camera zooms into it at that spot, up to 6x, and dragging moves around
//   (to read a number plate). Playing, or a double-click, resets it.
// - Frame by frame on phones: while paused, large ‹ › buttons step one
//   frame back or forward (at the sides of a small camera, a little smaller).
//
//   const extras = attachViewerExtras({
//     stage,                       // the element holding the cameras
//     videos: () => [video, …],    // the camera videos shown now
//     main: () => video,           // the large / master one
//     buttons: el,                 // where the picture-in-picture button goes (optional)
//     step: (dir) => …,            // one frame back (-1) or forward (+1), all cameras
//     where: () => ({ vehicle, day, clip, second, lateS }) | null,   // for resume (lateS: the
//                                  // seconds the clip began before its name, if known)
//     resumeTo: (pos) => …,        // go there (a link with at=…)
//     clock: (hms) => …,           // "HH-MM-SS" in the page's clock format (12-hour without it)
//     offerResume: true            // false when the page was opened at a given moment; a day
//                                  // ('2026-12-01') when it was opened on one: then only a spot
//                                  // of that day is offered
//   });
//   extras.destroy();

import { timeAfter } from '/web/scrub.js';

const CSS = `
.sentry-x-btn{all:unset;box-sizing:border-box;cursor:pointer;display:inline-flex;align-items:center;gap:6px;padding:6px 10px;border-radius:8px;
  border:1px solid rgba(127,127,127,.5);font-weight:600;font-size:13px;line-height:1.2}
.sentry-x-btn:hover{background:rgba(127,127,127,.16)}
.sentry-x-btn:focus-visible{outline:2px solid currentColor;outline-offset:2px}
.sentry-x-btn svg{width:16px;height:16px}
@media (max-width:700px){.sentry-x-btn span{display:none}.sentry-x-btn{padding:6px 8px}}
/* touch screens: Pop out at least 40 px to tap */
@media (pointer:coarse){.sentry-x-btn{min-width:40px;min-height:40px;justify-content:center}.sentry-x-btn svg{width:18px;height:18px}}
.sentry-x-steps{position:absolute;left:0;right:0;bottom:12px;z-index:5;display:flex;justify-content:center;gap:28px;pointer-events:none}
.sentry-x-steps.fixed{position:fixed;bottom:calc(96px + env(safe-area-inset-bottom));z-index:2147482000}
.sentry-x-steps button{all:unset;pointer-events:auto;width:58px;height:58px;border-radius:50%;display:grid;place-items:center;cursor:pointer;
  background:rgba(0,0,0,.6);color:#fff;font:700 26px/1 system-ui,sans-serif;border:2px solid rgba(255,255,255,.75);-webkit-tap-highlight-color:transparent}
.sentry-x-steps button:active{background:rgba(0,0,0,.85)}
/* on a small camera (a phone, a grid of six) the two bubbles go to its sides, halfway up, and
   smaller: in the middle of its bottom they covered most of the picture */
.sentry-x-steps.sx-side{top:50%;bottom:auto;transform:translateY(-50%);justify-content:space-between;gap:0;padding:0 6px}
.sentry-x-steps.sx-side button{width:44px;height:44px;font-size:22px;border-width:1.5px;background:rgba(0,0,0,.5)}
.sentry-x-steps.sx-side.sx-tiny{padding:0 3px}
.sentry-x-steps.sx-side.sx-tiny button{width:40px;height:40px;font-size:20px}
.sentry-x-resume{position:fixed;left:50%;bottom:calc(18px + env(safe-area-inset-bottom));transform:translateX(-50%);z-index:2147483647;
  display:flex;gap:10px;align-items:center;flex-wrap:wrap;justify-content:center;max-width:calc(100vw - 24px);padding:10px 14px;border-radius:12px;
  background:rgba(20,22,28,.94);color:#fff;font:500 14px/1.35 system-ui,sans-serif;box-shadow:0 8px 28px rgba(0,0,0,.45)}
.sentry-x-resume.top{top:calc(14px + env(safe-area-inset-top));bottom:auto}
.sentry-x-resume button{all:unset;cursor:pointer;font-weight:700;padding:6px 12px;border-radius:8px;border:1px solid rgba(255,255,255,.55)}
.sentry-x-resume button[data-go]{background:#fff;color:#111}
.sentry-x-resume button:focus-visible{outline:2px solid #fff;outline-offset:2px}
.sentry-x-zoomhint{position:absolute;top:8px;left:50%;transform:translateX(-50%);z-index:6;padding:3px 9px;border-radius:6px;background:rgba(0,0,0,.65);color:#fff;
  font:600 12px/1.4 system-ui,sans-serif;pointer-events:none}
`;
const PIP_ICON = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><rect x="2" y="4" width="20" height="16" rx="2"/><rect x="12" y="11" width="8" height="6" rx="1" fill="currentColor"/></svg>';
const RESUME_KEY = 'sentry-resume';
const RESUME_DAYS = 14;

function addCss() {
  if (document.getElementById('sentry-x-css')) return;
  const style = document.createElement('style');
  style.id = 'sentry-x-css';
  style.textContent = CSS;
  document.head.appendChild(style);
}
const clockOf = (hms) => { const [h, m, s] = hms.split('-').map(Number); return `${h % 12 || 12}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')} ${h < 12 ? 'AM' : 'PM'}`; };
const dayOf = (d) => { try { return new Date(`${d}T12:00:00`).toLocaleDateString(undefined, { weekday: 'short', month: 'short', day: 'numeric' }); } catch { return d; } };
/** Where this browser last was in a vehicle's footage (in the last 14 days), or null. */
export function savedPosition(vehicle) { return readResume(vehicle); }
function readResume(vehicle) {
  try {
    const all = JSON.parse(localStorage.getItem(RESUME_KEY) || '{}');
    const pos = all[vehicle];
    return pos && Date.now() - pos.savedAt < RESUME_DAYS * 86400000 ? pos : null;
  } catch { return null; }
}
function saveResume(pos) {
  try {
    const all = JSON.parse(localStorage.getItem(RESUME_KEY) || '{}');
    all[pos.vehicle] = { ...pos, savedAt: Date.now() };
    localStorage.setItem(RESUME_KEY, JSON.stringify(all));
  } catch { /* private window: no resume */ }
}

// ---- "Car data in the Viewer" (the Nerd settings): whether the Viewer shows
// the car-data bar (web/statDash.js) at all. It comes with the bar's own
// dashboards (GET /api/dashboards, carData), asked once per page and again
// when it changes (the 'carData' topic of /api/events, which each interface's
// shell passes on as a 'sentry:changed' event; the Studio Viewer, in a frame,
// hears its page's).
let carDataAsk = null; // Promise<the /api/dashboards answer, or null>
function carDataAnswer() {
  carDataAsk ||= fetch('/api/dashboards', { credentials: 'same-origin' }).then((r) => (r.ok ? r.json() : null)).catch(() => null);
  return carDataAsk;
}
/** Whether a /api/dashboards answer says the Viewer shows the car data (off when unknown). */
export const carDataOn = (d) => d?.carData?.enabled === true;
const carDataWatchers = new Set();
function carDataTopics(e) {
  if (!Array.isArray(e?.detail?.topics) || !e.detail.topics.includes('carData')) return;
  carDataAsk = null;
  for (const fn of [...carDataWatchers]) { try { fn(); } catch { /* the next one still */ } }
}
let carDataHeard = false;
function onCarDataChange(fn) {
  if (!carDataHeard) {
    carDataHeard = true;
    const wins = [globalThis.window];
    try { if (globalThis.window?.top && globalThis.window.top !== globalThis.window && globalThis.window.top.document) wins.push(globalThis.window.top); } catch { /* another site's frame */ }
    for (const w of wins) { try { w?.addEventListener?.('sentry:changed', carDataTopics); } catch { /* not this one */ } }
  }
  carDataWatchers.add(fn);
  return () => carDataWatchers.delete(fn);
}

/**
 * The car-data bar while "Car data in the Viewer" is on: attach(statDash module, answer)
 * makes it (once on), and it is destroyed when it is turned off. Returns a stop function.
 */
export function followCarData(attach, { load = () => import('/web/statDash.js') } = {}) {
  let dash = null;
  let gone = false;
  let turn = 0;
  const sync = () => {
    const mine = ++turn;
    carDataAnswer().then((d) => {
      if (gone || mine !== turn) return null;
      if (!carDataOn(d)) { dash?.destroy(); dash = null; return null; }
      if (dash) return null;
      return load().then((mod) => {
        if (gone || mine !== turn || dash) return;
        dash = attach(mod, d);
      });
    }).catch(() => { /* without it */ });
  };
  sync();
  const off = onCarDataChange(sync);
  return () => { gone = true; off(); dash?.destroy(); dash = null; };
}

/**
 * A hidden page pauses (battery on phones), unless a camera is popped out: that goes on playing,
 * and is paused once its window is closed while the page is still hidden. pause(): the page's own,
 * called only when it is to pause. Returns a function that stops listening.
 */
export function pauseWhenHidden(pause) {
  let timer = 0;
  const look = () => { if (document.hidden && !document.pictureInPictureElement) pause(); };
  // (a moment later: "back to tab" closes the window just before the page is shown again)
  const closed = () => { clearTimeout(timer); timer = setTimeout(look, 400); };
  document.addEventListener('visibilitychange', look);
  document.addEventListener('leavepictureinpicture', closed);
  return () => {
    clearTimeout(timer);
    document.removeEventListener('visibilitychange', look);
    document.removeEventListener('leavepictureinpicture', closed);
  };
}

export function attachViewerExtras({ stage, videos: listVideos = () => [], main: mainVideo = () => null, buttons = null, step = null, where: whereNow = null, resumeTo = null, offerResume = true, stepsFixed = false, carData = false, clock = clockOf } = {}) {
  addCss();
  // a page may attach this before everything it asks about exists yet
  const videos = () => { try { return (listVideos() || []).filter(Boolean); } catch { return []; } };
  const main = () => { try { return mainVideo() || null; } catch { return null; } };
  const where = whereNow ? () => { try { return whereNow(); } catch { return null; } } : null;
  const cleanups = [];
  const on = (el, type, fn, opts) => { el.addEventListener(type, fn, opts); cleanups.push(() => el.removeEventListener(type, fn, opts)); };

  // a short message over the page, gone by itself
  let sayBox = null;
  let sayTimer = 0;
  function say(text) {
    clearTimeout(sayTimer);
    sayBox?.remove();
    sayBox = document.createElement('div');
    sayBox.className = `sentry-x-resume${stepsFixed ? ' top' : ''}`;
    sayBox.setAttribute('role', 'status');
    sayBox.textContent = text;
    document.body.appendChild(sayBox);
    sayTimer = setTimeout(() => sayBox.remove(), 6000);
  }
  cleanups.push(() => { clearTimeout(sayTimer); sayBox?.remove(); });

  // ---- picture in picture
  if (buttons && document.pictureInPictureEnabled) {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'sentry-x-btn';
    b.title = 'Picture in picture: keep the main camera playing in its own window while you use other tabs or apps';
    b.setAttribute('aria-label', 'Picture in picture');
    b.innerHTML = `${PIP_ICON}<span>Pop out</span>`;
    let asking = false; // (a second press while the browser opens the window would keep it allowed for good)
    on(b, 'click', async () => {
      if (asking) return;
      if (document.pictureInPictureElement) {
        try { await document.exitPictureInPicture(); } catch { /* closed already */ }
        return;
      }
      const v = main();
      if (!v) return;
      // the pages turn it off on their videos, for the browser's own button on the picture; the
      // browser then refuses this one too, so it is allowed for as long as the window is open
      const was = v.disablePictureInPicture;
      const back = () => { v.disablePictureInPicture = was; };
      v.disablePictureInPicture = false;
      asking = true;
      try {
        await v.requestPictureInPicture();
        v.addEventListener('leavepictureinpicture', back, { once: true });
      } catch {
        back();
        say(v.readyState < 1 ? 'The camera is still loading. Try Pop out again in a moment.' : 'This browser did not let the camera pop out.');
      } finally {
        asking = false;
      }
    });
    buttons.appendChild(b);
    // a row that cannot fit one more button wraps instead of widening the page
    if (getComputedStyle(buttons).display.includes('flex')) buttons.style.flexWrap = 'wrap';
    cleanups.push(() => b.remove());
  }

  // ---- resume where you left off
  let lastSave = 0;
  const remember = () => {
    const pos = where?.();
    if (held && otherDay(pos)) held = false;
    if (held || !pos?.vehicle || !pos.clip || Date.now() - lastSave < 4000) return;
    lastSave = Date.now();
    saveResume({ ...pos, second: Math.floor(pos.second || 0) });
  };
  // until the offer below is answered or turns out not to be needed, the spot saved before
  // stays (a slow load, or an offer not seen), unless half a minute of footage has played here
  let held = Boolean(offerResume && where && resumeTo);
  // opened on a day: a spot saved on another day is no reason to ask (the car is known once
  // where() answers)
  const forDay = typeof offerResume === 'string' ? offerResume : '';
  const otherDay = (here) => Boolean(forDay && here?.vehicle && readResume(here.vehicle)?.day !== forDay);
  let played = 0;
  const ticker = setInterval(() => {
    if (held && where?.() && !paused()) { played += 5; held = played < 30; }
    remember();
  }, 5000);
  cleanups.push(() => { clearInterval(ticker); lastSave = 0; remember(); });
  if (held) {
    // what this page opened on, to tell a saved spot elsewhere from here: asked once a clip
    // has been there for 2 seconds (a slow connection can take long to list the clips)
    let seen = 0;
    cleanups.push(() => clearInterval(offer));
    const offer = setInterval(() => {
      const here = where();
      if (otherDay(here)) { clearInterval(offer); held = false; return; }
      seen = here?.vehicle && here.clip ? seen + 1 : 0;
      if (seen < 5) return;
      clearInterval(offer);
      const saved = readResume(here.vehicle);
      if (!held || !saved || (saved.clip === here.clip && (saved.second < 5 || Math.abs(saved.second - (here.second || 0)) < 10))) { held = false; return; }
      const box = document.createElement('div');
      // (at the top where the page's own controls sit at the bottom)
      box.className = `sentry-x-resume${stepsFixed ? ' top' : ''}`;
      box.setAttribute('role', 'status');
      const at = timeAfter(saved.clip, saved.second, saved.lateS || 0);
      box.innerHTML = '<span></span><button type="button" data-go>Resume</button><button type="button" data-no>No thanks</button>';
      box.firstChild.textContent = `Pick up where you left off: ${dayOf(saved.day)}, ${at ? clock(at) : saved.clip}?`;
      box.addEventListener('click', (e) => {
        if (e.target.closest('[data-go]')) resumeTo(saved);
        if (e.target.closest('[data-no]')) held = false;
        if (e.target.closest('[data-go], [data-no]')) box.remove();
      });
      document.body.appendChild(box);
      const hide = setTimeout(() => box.remove(), 15000);
      cleanups.push(() => { clearTimeout(hide); box.remove(); });
    }, 500);
  }

  // ---- zoom a still (paused): wheel or pinch over a camera, drag to move
  const zoom = new Map(); // video -> { s, x, y }
  const paused = () => videos().every((v) => v.paused);
  // the camera under the pointer, also under its own overlays (a HUD,
  // labels, the tile around it), but not under a panel that floats over it
  // (a clip list that scrolls with the wheel)
  // (by position: a page may give its videos pointer-events: none)
  const videoAt = (e) => {
    if (e.target?.tagName === 'VIDEO') return e.target;
    if (!e.target) return null;
    return videos().find((v) => {
      const r = v.getBoundingClientRect();
      return e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom
        && (v.parentElement?.contains(e.target) || e.target.contains?.(v));
    }) || null;
  };
  // touches while paused: a zoomed camera takes them all (drag the picture);
  // one not zoomed lets the page scroll up and down, and a pinch still zooms
  function touchOf(v) { v.style.touchAction = paused() ? (zoom.has(v) ? 'none' : 'pan-y') : ''; }
  function apply(v) {
    const z = zoom.get(v);
    if (!z || z.s <= 1.01) {
      zoom.delete(v);
      zoomWatch?.unobserve(v);
      touchOf(v);
      v.style.scale = '';
      v.style.translate = '';
      v.style.transformOrigin = '';
      v.parentElement?.querySelector('.sentry-x-zoomhint')?.remove();
      return;
    }
    touchOf(v);
    v.style.transformOrigin = '0 0';
    v.style.translate = `${z.x}px ${z.y}px`;
    v.style.scale = String(z.s);
    if (v.parentElement && getComputedStyle(v.parentElement).overflow === 'visible') v.parentElement.style.overflow = 'hidden';
    let hint = v.parentElement?.querySelector('.sentry-x-zoomhint');
    if (!hint && v.parentElement) {
      hint = document.createElement('div');
      hint.className = 'sentry-x-zoomhint';
      if (getComputedStyle(v.parentElement).position === 'static') v.parentElement.style.position = 'relative';
      v.parentElement.appendChild(hint);
    }
    if (hint) hint.textContent = `${z.s.toFixed(1)}× · double-click or play to reset`;
  }
  function zoomAt(v, factor, cx, cy) {
    const r = v.getBoundingClientRect();
    const z = zoom.get(v) || { s: 1, x: 0, y: 0 };
    const s = Math.max(1, Math.min(6, z.s * factor));
    // keep the point under the pointer where it is: with the origin at the
    // top left, the box's left edge on screen is its own plus the shift
    const px = cx - (r.left - z.x);
    const py = cy - (r.top - z.y);
    const ux = (px - z.x) / z.s; // that point in the unzoomed picture
    const uy = (py - z.y) / z.s;
    z.x = Math.min(0, Math.max(v.offsetWidth * (1 - s), px - ux * s));
    z.y = Math.min(0, Math.max(v.offsetHeight * (1 - s), py - uy * s));
    z.s = s;
    z.w = v.offsetWidth;
    z.h = v.offsetHeight;
    zoom.set(v, z);
    zoomWatch?.observe(v);
    apply(v);
  }
  // a zoomed camera that changed size (the phone turned, the window resized): the shift is in
  // pixels of the old size, and could leave the whole picture outside its box
  function refit() {
    for (const [v, z] of zoom) {
      const w = v.offsetWidth;
      const h = v.offsetHeight;
      if (!w || !h || (w === z.w && h === z.h)) continue;
      z.x = Math.min(0, Math.max(w * (1 - z.s), z.x * (w / (z.w || w))));
      z.y = Math.min(0, Math.max(h * (1 - z.s), z.y * (h / (z.h || h))));
      z.w = w;
      z.h = h;
      apply(v);
    }
  }
  const zoomWatch = window.ResizeObserver ? new ResizeObserver(refit) : null;
  if (!zoomWatch) on(window, 'resize', refit);
  cleanups.push(() => zoomWatch?.disconnect());
  const resetAll = () => { for (const v of [...zoom.keys()]) { zoom.delete(v); apply(v); } };
  on(stage, 'wheel', (e) => {
    const v = videoAt(e);
    if (!v || !paused()) return;
    e.preventDefault();
    e.stopPropagation();
    zoomAt(v, e.deltaY < 0 ? 1.15 : 1 / 1.15, e.clientX, e.clientY);
  }, { passive: false, capture: true }); // before the page's own handlers (a tile that drags)
  on(stage, 'dblclick', (e) => { if (zoom.size && videoAt(e)) { e.preventDefault(); e.stopPropagation(); resetAll(); } }, true);
  // drag to move, pinch to zoom
  const pts = new Map();
  let pinch = null;
  let drag = null;
  let movedAt = 0; // when a drag of the picture was let go (its click comes just after)
  on(stage, 'pointerdown', (e) => {
    movedAt = 0;
    const v = videoAt(e);
    if (!v || !paused()) return;
    pts.set(e.pointerId, { x: e.clientX, y: e.clientY, v });
    if (pts.size === 2) {
      const [a, b] = [...pts.values()];
      pinch = { v: a.v, d: Math.hypot(a.x - b.x, a.y - b.y) };
      drag = null;
    } else if (zoom.has(v)) drag = { v, x: e.clientX, y: e.clientY, moved: false };
  }, true);
  on(stage, 'pointermove', (e) => {
    if (!pts.has(e.pointerId)) return;
    pts.get(e.pointerId).x = e.clientX;
    pts.get(e.pointerId).y = e.clientY;
    if (pinch && pts.size === 2) {
      const [a, b] = [...pts.values()];
      const d = Math.hypot(a.x - b.x, a.y - b.y);
      if (pinch.d > 0) zoomAt(pinch.v, d / pinch.d, (a.x + b.x) / 2, (a.y + b.y) / 2);
      pinch.d = d;
      e.preventDefault();
    } else if (drag) {
      const z = zoom.get(drag.v);
      if (!z) return;
      z.x = Math.min(0, Math.max(drag.v.offsetWidth * (1 - z.s), z.x + e.clientX - drag.x));
      z.y = Math.min(0, Math.max(drag.v.offsetHeight * (1 - z.s), z.y + e.clientY - drag.y));
      drag.moved = drag.moved || Math.abs(e.clientX - drag.x) + Math.abs(e.clientY - drag.y) > 3;
      drag.x = e.clientX;
      drag.y = e.clientY;
      apply(drag.v);
    }
  }, true);
  const up = (e) => {
    pts.delete(e.pointerId);
    if (pts.size < 2) pinch = null;
    if (!pts.size) {
      if (drag?.moved) movedAt = performance.now();
      drag = null;
    }
  };
  on(stage, 'pointerup', up, true);
  on(stage, 'pointercancel', up, true);
  // a click that only moved the zoomed picture does not also act (swap cameras)
  on(stage, 'click', (e) => {
    const after = movedAt && performance.now() - movedAt < 400;
    movedAt = 0;
    if (after) { e.stopPropagation(); e.preventDefault(); }
  }, true);
  // a zoomed camera takes touches itself (no page zoom or scroll) while paused
  const touchMode = () => { for (const v of videos()) touchOf(v); };

  // ---- frame by frame on phones (paused)
  let steps = null;
  const coarse = window.matchMedia('(pointer: coarse)');
  // how big the camera they are on is: at its sides when it is small (not for the fixed ones)
  const fitSteps = () => {
    if (!steps || stepsFixed) return;
    const r = steps.parentElement?.getBoundingClientRect?.();
    if (!r || !r.width) return;
    const side = r.width < 480 || r.height < 270;
    steps.classList.toggle('sx-side', side);
    steps.classList.toggle('sx-tiny', side && (r.width < 240 || r.height < 150));
  };
  const tileWatch = window.ResizeObserver ? new ResizeObserver(fitSteps) : null;
  cleanups.push(() => tileWatch?.disconnect());
  function drawSteps() {
    const m = main();
    const want = step && coarse.matches && m && paused() && !m.hidden;
    if (!want) { steps?.remove(); steps = null; tileWatch?.disconnect(); return; }
    // (fixed: above everything, for a page whose panels float over the cameras)
    const host = stepsFixed ? document.body : m.parentElement;
    if (!host) return;
    if (!steps) {
      steps = document.createElement('div');
      steps.className = `sentry-x-steps${stepsFixed ? ' fixed' : ''}`;
      steps.innerHTML = '<button type="button" data-step="-1" aria-label="One frame back">‹</button><button type="button" data-step="1" aria-label="One frame forward">›</button>';
      steps.addEventListener('click', (e) => {
        const b = e.target.closest('[data-step]');
        if (b) { e.stopPropagation(); step(Number(b.dataset.step)); }
      });
    }
    if (steps.parentElement !== host) {
      if (!stepsFixed && getComputedStyle(host).position === 'static') host.style.position = 'relative';
      host.appendChild(steps);
      tileWatch?.disconnect();
      if (!stepsFixed) tileWatch?.observe(host);
    }
    fitSteps();
  }
  cleanups.push(() => steps?.remove());

  // playing again: zoom off; paused: steps and touch handling on
  const sync = (e) => {
    if (e?.type === 'play' || e?.type === 'playing') resetAll();
    drawSteps();
    touchMode();
  };
  for (const type of ['play', 'playing', 'pause', 'loadeddata', 'emptied']) on(stage, type, sync, true);
  setTimeout(sync, 0);

  // ---- the car's data at this moment, in blocks you choose (web/statDash.js);
  // over the cameras where a page's panels float over them (Studio). Only when
  // "Car data in the Viewer" is on (the Nerd settings; off by default): while off
  // nothing of it is made, not even its Show button. Turned on or off, it comes or
  // goes here at once (the interface's live updates), else at the next Viewer.
  // Only in an interface that asks for it (carData: true): Horizon alone.
  if (carData) cleanups.push(followCarData(({ attachStatDash, primeBoards }, d) => {
    primeBoards(d); // (its dashboards came with the answer: not asked for again)
    // (the row of buttons: the playback controls the floating boxes keep clear of)
    return attachStatDash({ stage, videos, main, over: stepsFixed, controls: buttons });
  }));

  return {
    destroy() {
      resetAll();
      for (const fn of cleanups.splice(0)) { try { fn(); } catch { /* gone */ } }
    },
    /** Redraw after the page swapped which camera is the main one. */
    refresh: sync
  };
}
