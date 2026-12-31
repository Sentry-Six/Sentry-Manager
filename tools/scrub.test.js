'use strict';

// web/scrub.js: the preview over the Viewer's timeline is never an empty black box, and moving over
// a day of clips asks the server for the one the pointer rests on, not for each one passed.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const SRC = pathToFileURL(path.join(__dirname, '..', 'web/scrub.js')).href;
let copy = 0;
const load = () => import(`${SRC}?${++copy}`); // (each test its own: the module keeps the grids)
const clip = (m, cam = 'front', folder = 'RecentClips') => `/cars/a/${folder}/2026-11-03_${String(10 + Math.floor(m / 60)).padStart(2, '0')}-${String(m % 60).padStart(2, '0')}-00-${cam}.mp4`;

test('what a grid has in it: the clip\'s last second, and the frames that show something', async () => {
  const { readGrid, frameOf } = await load();
  // (one pixel a frame: 20 seconds of footage, the first two black as the camera wakes)
  const data = new Uint8ClampedArray(70 * 4);
  for (let i = 0; i < 20; i++) data[i * 4] = i < 2 ? 12 : 120;
  const g = readGrid(data, 10, 7);
  assert.equal(g.last, 19);
  assert.deepEqual(g.lit.slice(0, 4), [false, false, true, true]);
  assert.equal(frameOf(g, 7.9), 7);
  assert.equal(frameOf(g, 45), 19, 'never the black rest of the grid');
  assert.equal(frameOf(g, 0), 0);
  assert.equal(frameOf(g, 0, true), 2, 'the nearest that shows something');
  assert.equal(frameOf({ last: 19, lit: new Array(70).fill(false) }, 5, true), -1);
});

test('a frame nearby stands in: the same camera and folder, within ten minutes', async () => {
  const { nearestFrame } = await load();
  const g = (last) => ({ ready: true, last, lit: [] });
  const ready = [[clip(0), g(59)], [clip(9), g(58)], [clip(5, 'back'), g(57)], [clip(6, 'front', 'SavedClips'), g(56)], [clip(6), { ready: false }]];
  assert.deepEqual(nearestFrame(clip(7), 3, ready), { g: ready[1][1], t: 0 });
  assert.deepEqual(nearestFrame(clip(3), 3, ready), { g: ready[0][1], t: 59 });
  assert.equal(nearestFrame(clip(30), 3, ready), null);
  assert.equal(nearestFrame('/x/other.mp4', 3, ready), null);
});

test('the time of day in a clip: from its name, or the seconds before it the clip starts', async () => {
  const { timeAfter } = await load();
  assert.equal(timeAfter('2026-11-03_13-00-51', 4.9), '13-00-55');
  assert.equal(timeAfter('2026-11-03_13-00-51', 4.9, 25), '13-00-30');
  assert.equal(timeAfter('/cars/a/RecentClips/2026-11-04_00-00-20-front.mp4', 5, 30), '23-59-55', 'back over midnight');
  assert.equal(timeAfter('2026-11-03_23-59-50', 15, undefined), '00-00-05');
  assert.equal(timeAfter('x', 5, 3), null);
});

/** A page with a timeline of `clips`, a pixel each; loading: the pictures asked for and not here yet. */
async function timeline(t, clips) {
  const { attachTimelineTip } = await load();
  const was = { document: globalThis.document, window: globalThis.window, Image: globalThis.Image, fetch: globalThis.fetch, setTimeout, clearTimeout, now: Date.now };
  let timers = new Map();
  let ids = 0;
  let now = 1e12;
  const made = [];
  const asked = [];
  const loading = new Map();
  const node = (tag) => {
    const n = { tag, style: {}, children: [], textContent: '', append(...x) { n.children.push(...x); }, appendChild(x) { n.children.push(x); }, setAttribute() {}, remove() {}, offsetWidth: 180, offsetHeight: 150, getContext: () => ({ drawImage() {}, getImageData: (x, y, w, h) => ({ data: new Uint8ClampedArray(w * h * 4).fill(page.light) }) }) };
    made.push(n);
    return n;
  };
  class Image {
    set src(v) { this.path = new URL(v, 'http://x').searchParams.get('path'); asked.push(this.path); loading.set(this.path, this); this.naturalWidth = 2400; this.naturalHeight = 1260; }
    get src() { return `/api/scrub?path=${this.path}`; }
    removeAttribute() { loading.delete(this.path); }
  }
  const settled = async () => { for (let i = 0; i < 5; i++) await new Promise((r) => { setImmediate(r); }); };
  // (status: what the server answers for a picture that did not load)
  const page = { light: 200, status: 404, asked, loading, settled };
  globalThis.fetch = async () => ({ status: page.status, ok: page.status === 200 });
  Object.assign(globalThis, { document: { createElement: node, body: node('body') }, window: { innerWidth: 1000, addEventListener() {}, removeEventListener() {} }, Image });
  globalThis.setTimeout = (fn) => { timers.set(++ids, fn); return ids; };
  globalThis.clearTimeout = (id) => timers.delete(id);
  Date.now = () => now;
  t.after(() => { Date.now = was.now; delete was.now; Object.assign(globalThis, was); });
  const on = {};
  const bar = { getBoundingClientRect: () => ({ left: 0, top: 500, width: clips.length }), addEventListener: (k, fn) => { on[k] = fn; }, removeEventListener() {} };
  const tip = attachTimelineTip(bar, (x) => ({ src: clips[x], t: 5, label: `at ${x}` }));
  const by = (c) => made.find((n) => n.className === c);
  const frame = made.find((n) => n.tag === 'canvas');
  return Object.assign(page, {
    tip, on,
    move: (x) => on.pointermove({ pointerType: 'mouse', clientX: x }),
    rest() { const all = timers; timers = new Map(); for (const fn of all.values()) fn(); },
    later(ms) { now += ms; },
    async arrive(p, ok = true) { const img = loading.get(p); loading.delete(p); if (ok) img.onload(); else img.onerror(); await settled(); },
    says: () => (by('sentry-tip-said').style.display === 'none' ? '' : by('sentry-tip-said').textContent),
    pictured: () => frame.style.display !== 'none',
    time: () => by('sentry-tip-time').textContent
  });
}

test('passing hundreds of clips asks for the one the pointer rests on, and drops it when it goes on', async (t) => {
  const clips = Array.from({ length: 400 }, (_, i) => clip(i));
  const p = await timeline(t, clips);
  for (let x = 0; x < 300; x++) p.move(x);
  assert.deepEqual(p.asked, [], 'none while it moves');
  assert.equal(p.says(), 'Loading…');
  assert.equal(p.time(), 'at 299');
  p.rest();
  assert.deepEqual(p.asked, [clips[299]]);
  p.move(299);
  p.rest();
  assert.equal(p.asked.length, 1, 'not again while it loads');
  p.move(301);
  assert.equal(p.loading.size, 0, 'no longer wanted');
  p.rest();
  await p.arrive(clips[301]);
  assert.deepEqual([p.says(), p.pictured()], ['', true]);
  // the next clip: the frame nearby stands in, said to be loading
  p.move(302);
  assert.deepEqual([p.says(), p.pictured()], ['Loading…', true]);
  // back on the one there is: nothing asked again
  p.move(301);
  p.rest();
  assert.deepEqual([p.says(), p.asked.length], ['', 2]);
  p.move(310);
  p.on.pointerleave({});
  p.rest();
  assert.equal(p.asked.length, 2, 'left before it rested');
});

test('a server too busy to make a preview is asked again a little later, and it is not said to have none', async (t) => {
  const clips = [clip(0), clip(50)];
  const p = await timeline(t, clips);
  p.move(0);
  p.rest();
  p.status = 503;
  await p.arrive(clips[0], false);
  assert.deepEqual([p.says(), p.asked.length], ['Loading…', 1]);
  p.rest();
  assert.equal(p.asked.length, 2, 'asked again');
  p.status = 200;
  await p.arrive(clips[0], false);
  p.rest();
  assert.equal(p.asked.length, 3, 'made meanwhile');
  await p.arrive(clips[0]);
  assert.deepEqual([p.says(), p.pictured()], ['', true]);
  // one no longer wanted is not
  p.move(1);
  p.rest();
  p.status = 503;
  await p.arrive(clips[1], false);
  p.on.pointerleave({});
  p.rest();
  assert.equal(p.asked.length, 4);
});

test('a clip without previews says so and is not asked for again and again; a black one is said too', async (t) => {
  const clips = [clip(0), clip(50)];
  const p = await timeline(t, clips);
  p.move(0);
  p.rest();
  await p.arrive(clips[0], false);
  assert.deepEqual([p.says(), p.pictured()], ['No preview', false]);
  for (let i = 0; i < 5; i++) { p.on.pointerleave({}); p.move(0); p.rest(); }
  assert.equal(p.asked.length, 1);
  p.later(10 * 60000);
  p.move(0);
  p.rest();
  assert.equal(p.asked.length, 2, 'tried again later');
  p.light = 10;
  p.move(1);
  p.rest();
  await p.arrive(clips[1]);
  assert.deepEqual([p.says(), p.pictured()], ['Too dark to see', false]);
  p.tip.destroy();
});
