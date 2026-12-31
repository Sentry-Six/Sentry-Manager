// Keeping the cameras in step while they play, shared by the interface
// packs. A small drift is closed by playing that camera up to 10% faster or
// slower for a moment (no jump, no stutter); only one of over a quarter
// second is jumped. Before, any drift past 0.15-0.25 s was jumped, so the
// cameras wandered up to about 0.1 s apart and corrected with a visible
// skip; now they stay within a few milliseconds.
// Call it for each camera every frame while playing.
export function syncTo(master, x, speed = 1) {
  if (x.ended && pastEnd(master, x)) return; // a shorter file holds its last picture
  const d = x.currentTime - master.currentTime;
  if (Math.abs(d) > 0.25) {
    // a camera still loading or seeking is left to finish: jumping it again
    // starts its loading over, and it falls further behind (after a clip
    // change it could stay half a second out for a while)
    if (x.seeking || x.readyState < 3) return;
    x.currentTime = master.currentTime;
    if (x.playbackRate !== speed) x.playbackRate = speed;
    return;
  }
  const want = Math.abs(d) < 0.005 ? speed : speed * Math.max(0.9, Math.min(1.1, 1 - d * 2));
  if (Math.abs(x.playbackRate - want) > 0.004) x.playbackRate = want;
}

/**
 * Whether the main camera is past the end of this one's file (a shorter one:
 * the car lost power, or the copy was cut). It is then not to be played: an
 * ended video that is played starts again from its first picture.
 */
export function pastEnd(master, x) {
  return x !== master && x.duration > 0 && master.currentTime >= x.duration - 0.05;
}

// the files last found on a share that is away
const awayFiles = new Set();
/** Whether the file fileAnswers() just found unreadable is on a footage share that is away (not a lost connection). */
export const shareAway = (url) => awayFiles.has(url);

/** A file the server does not have: whether only its share is away (the server then answers its folder's place with 503). */
async function onAwayShare(url, signal) {
  const path = /[?&]path=([^&]+)/.exec(url)?.[1];
  if (!path) return false;
  const res = await fetch('/api/studio/readDir', {
    method: 'POST', credentials: 'same-origin', signal,
    headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'sentry-six-manager' },
    body: JSON.stringify({ path: decodeURIComponent(path) })
  });
  return res.status === 503;
}

/**
 * Whether the server can send this file now: asked when a video could not be
 * opened, before the file is called damaged. False with the connection lost,
 * the server restarting, the share away (shareAway() is then true) or not
 * answering, or the sign-in ended.
 */
export async function fileAnswers(url, ms = 8000) {
  awayFiles.delete(url);
  const stop = new AbortController();
  const timer = setTimeout(() => stop.abort(), ms);
  try {
    const res = await fetch(url, { credentials: 'same-origin', cache: 'no-store', headers: { Range: 'bytes=0-1' }, signal: stop.signal });
    if (res.status === 206) await res.arrayBuffer();
    if ((res.status === 403 || res.status === 404) && await onAwayShare(url, stop.signal)) {
      awayFiles.add(url);
      return false;
    }
    return res.status < 500 && res.status !== 401;
  } catch {
    return false;
  } finally {
    clearTimeout(timer);
    stop.abort(); // (a server that sends the whole file is not waited for)
  }
}

/** Calls back once the server can send the file again; returns a function that stops waiting. */
export function whenBack(url, back, every = 5000) {
  let over = false;
  let asking = false;
  let timer = 0;
  const stop = () => {
    over = true;
    clearTimeout(timer);
    window.removeEventListener('online', look);
  };
  async function look() {
    if (over || asking) return;
    asking = true;
    clearTimeout(timer);
    const ok = await fileAnswers(url);
    asking = false;
    if (over) return;
    if (ok) { stop(); back(); } else timer = setTimeout(look, every);
  }
  window.addEventListener('online', look);
  timer = setTimeout(look, every);
  return stop;
}

/**
 * Every camera ready to play where it is (HAVE_FUTURE_DATA), or `ms` passed:
 * call before starting them together after a clip change or a jump, so the
 * first frames move as one instead of the ready ones running ahead.
 */
export function readyTogether(videos, ms = 1500) {
  const waiting = videos.filter((v) => v && v.getAttribute('src') && v.readyState < 3 && !v.error);
  if (!waiting.length) return Promise.resolve();
  return new Promise((done) => {
    let left = waiting.length;
    const offs = [];
    const finish = () => { clearTimeout(timer); for (const off of offs) off(); done(); };
    const timer = setTimeout(finish, ms);
    for (const v of waiting) {
      const one = () => { v.removeEventListener('canplay', one); v.removeEventListener('error', one); if (--left === 0) finish(); };
      v.addEventListener('canplay', one);
      v.addEventListener('error', one);
      offs.push(() => { v.removeEventListener('canplay', one); v.removeEventListener('error', one); });
    }
  });
}

/** The camera to show large: the wanted one if the clip has it, else the front, else the first of `order` it has. */
export const biggest = (files, wanted, order = []) => [wanted, 'front', ...order].find((c) => files?.[c]) || wanted;

/** Whether the video shows the flat green of an empty camera buffer. False when its picture cannot be read. */
function emptyPicture(v, canvas) {
  try {
    if (v.readyState < 2) return false;
    canvas.width = 16;
    canvas.height = 12;
    const g = canvas.getContext('2d', { willReadFrequently: true });
    g.drawImage(v, 0, 0, 16, 12);
    const px = g.getImageData(0, 0, 16, 12).data;
    let green = 0;
    let low = 255;
    let high = 0;
    for (let i = 0; i < px.length; i += 4) {
      if (px[i] > 12 || px[i + 2] > 12 || px[i + 1] < 50 || px[i + 1] > 160) continue;
      green += 1;
      low = Math.min(low, px[i + 1]);
      high = Math.max(high, px[i + 1]);
    }
    return green >= (px.length / 4) * 0.95 && high - low <= 16;
  } catch { return false; }
}

/** Resolves once none of the videos is seeking, or after `ms`. */
function seeksDone(videos, ms = 1500) {
  const waiting = videos.filter((v) => v.seeking);
  if (!waiting.length) return Promise.resolve();
  return new Promise((done) => {
    let left = waiting.length;
    const offs = [];
    const finish = () => { clearTimeout(timer); for (const off of offs) off(); done(); };
    const timer = setTimeout(finish, ms);
    for (const v of waiting) {
      const off = () => { v.removeEventListener('seeked', one); v.removeEventListener('error', one); };
      const one = () => { off(); if (--left === 0) finish(); };
      v.addEventListener('seeked', one);
      v.addEventListener('error', one);
      offs.push(off);
    }
  });
}

/**
 * Past the empty green picture or two some clips begin with (the car writes them): for a clip
 * opened paused at its start, after readyTogether(). `videos`: the cameras, the main one first.
 * While its picture is empty, all of them move on together, 0.1 s at a time and at most 0.5 s.
 * Resolves to the time the main one is at then.
 */
export async function skipEmpty(videos, { alive = () => true } = {}) {
  const list = [...new Set(videos || [])].filter((v) => v && v.getAttribute('src'));
  const m = list[0];
  if (!m) return 0;
  const at = () => m.currentTime || 0;
  if (!m.paused || m.seeking || at() > 0.05) return at();
  let canvas;
  try { canvas = document.createElement('canvas'); } catch { return at(); }
  for (let k = 1; k <= 5 && emptyPicture(m, canvas); k++) {
    const t = k / 10;
    if (m.duration > 0 && t > m.duration - 0.05) break;
    for (const v of list) if (!v.error) { try { v.currentTime = t; } catch { /* not loaded: it stays */ } }
    await seeksDone(list);
    // (left, played or moved meanwhile: not touched any more)
    if (!alive() || !m.paused || Math.abs(at() - t) > 0.05) break;
  }
  return at();
}

/**
 * Resolves once el is on screen or nearly (never while it stays out of sight).
 * For what only el shows: a day's line on the map is one request per clip,
 * which a map further down a phone's page does not need while cameras play.
 */
export function whenSeen(el) {
  if (typeof IntersectionObserver !== 'function') return Promise.resolve();
  return new Promise((done) => {
    const io = new IntersectionObserver((entries) => {
      if (!entries.some((e) => e.isIntersecting)) return;
      io.disconnect();
      done();
    }, { rootMargin: '300px' });
    io.observe(el);
  });
}

/**
 * The next clip, loaded ahead: hidden players open the next minute's cameras
 * in its last `lead` seconds (real ones, at any speed), so the change to it
 * starts at once (the browser shares what they loaded with the page's own
 * players of the same address). const ahead = clipAhead(); ahead.follow(mainVideo, () => urls);
 * ahead.clear() on a clip change; ahead.destroy() when leaving.
 */
export function clipAhead({ lead = 12 } = {}) {
  const box = document.createElement('div');
  box.setAttribute('aria-hidden', 'true');
  box.style.cssText = 'position:fixed;left:-10px;top:-10px;width:1px;height:1px;overflow:hidden;opacity:0;pointer-events:none';
  const players = new Map(); // url -> video
  let watched = null;
  let urlsOf = null;
  let warmed = false;
  function warm(urls) {
    const want = new Set((urls || []).filter(Boolean).slice(0, 8));
    for (const [u, v] of players) {
      if (want.has(u)) continue;
      v.removeAttribute('src');
      v.load();
      v.remove();
      players.delete(u);
    }
    if (want.size && !box.isConnected) document.body.appendChild(box);
    for (const u of want) {
      if (players.has(u)) continue;
      const v = document.createElement('video');
      v.muted = true;
      v.playsInline = true;
      v.preload = 'auto';
      v.src = u;
      box.appendChild(v);
      players.set(u, v);
    }
  }
  const onTime = () => {
    const m = watched;
    if (!m || warmed || !(m.duration > 0) || m.paused) return;
    // at 4x a clip's last 12 real seconds are its last 48; not in its first 3 (or its first half,
    // when it is that short): the clip just opened still loads then
    const rate = m.playbackRate > 0 ? m.playbackRate : 1;
    if (m.currentTime < Math.min(3 * rate, m.duration / 2)) return;
    if ((m.duration - m.currentTime) / rate <= lead) { warmed = true; warm(urlsOf?.() || []); }
  };
  return {
    /** Load `next()`'s addresses when `master` is in its last seconds. */
    follow(master, next) {
      watched?.removeEventListener('timeupdate', onTime);
      watched = master || null;
      urlsOf = next;
      warmed = false;
      watched?.addEventListener('timeupdate', onTime);
    },
    /** Drop what was loaded ahead (the clip changed, or it is not needed). */
    clear() { warmed = false; warm([]); },
    warm,
    destroy() { watched?.removeEventListener('timeupdate', onTime); watched = null; warm([]); box.remove(); }
  };
}
