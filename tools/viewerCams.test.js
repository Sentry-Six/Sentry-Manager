'use strict';
// The interfaces' Viewers load only what is seen: with one camera large the hidden ones are not
// downloaded (but for the one that leads), and a day's line on the map keeps a few points a second.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8').replace(/\r\n/g, '\n');
const PACKS = { horizon: 'horizon/web/hz', flux: 'flux/web/flux', aurora: 'aurora/web/aurora', daylight: 'daylight/web/dl' };
const viewer = (name) => read(`examples/ui-packs/${PACKS[name]}/pages/viewer.js`);
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}
const run = (env, code) => new Function(...Object.keys(env), code)(...Object.values(env));
const settle = async () => { for (let i = 0; i < 10; i++) await new Promise(setImmediate); };
const camSync = () => import(pathToFileURL(path.join(ROOT, 'web/camSync.js')).href);
const none = () => {};

class Video {
  constructor() { this.dataset = {}; this.on = {}; this.paused = true; this.playbackRate = 1; this.src = ''; }
  set src(v) { this._src = v; this.readyState = 0; this.duration = NaN; this.error = null; this.currentTime = 0; }
  get src() { return this._src; }
  getAttribute() { return this._src; }
  removeAttribute() { this.src = ''; }
  load() {}
  addEventListener(type, fn) { (this.on[type] ||= []).push(fn); }
  removeEventListener(type, fn) { this.on[type] = (this.on[type] || []).filter((x) => x !== fn); }
  fire(type) { for (const fn of [...(this.on[type] || [])]) fn(); }
  play() { this.paused = false; return Promise.resolve(); }
  pause() { this.paused = true; }
  ready(d = 60) { this.duration = d; this.readyState = 4; this.fire('loadedmetadata'); }
  fail() { this.error = { code: 4 }; this.fire('error'); }
}

const CAMS = ['front', 'back', 'left_repeater'];
const files = (k) => Object.fromEntries(CAMS.map((c) => [c, `${k}-${c}`]));

/** The playing part of Flux's Viewer in a layout, on videos that load when told to. */
async function flux(layout, focus) {
  const src = viewer('flux');
  const node = () => ({ classList: { toggle: none }, setAttribute: none, querySelector: node });
  const tiles = Object.fromEntries(CAMS.map((c) => [c, { fig: node(), video: new Video() }]));
  const segs = ['a', 'b'].map((k) => ({ key: k, files: files(k) }));
  const st = { segs, idx: 0, playing: false, speed: 1, fps: 36, layout, focus };
  const seen = { skips: 0, next: null };
  const env = {
    ...await camSync(), GRID_ORDER: CAMS, tiles, st, msg: none, skip: () => { seen.skips++; return false; }, durOf: () => 60, fin: Number.isFinite,
    drawTimeline: none, drawHead: none, drawTelemetry: none, loadTelemetry: none, scrubbing: false,
    scrubber: { warm: none, show: none, release: none }, ahead: { follow: (_, next) => { seen.next = next; }, clear: none },
    readyTogether: async () => {}, fileAnswers: async () => true, $: node, stage: node(), icon: none, store: { set: none },
    telAhead: none, cannotPlay: () => '',
    requestAnimationFrame: () => 0, cancelAnimationFrame: none, setTimeout: () => 0, alive: true, raf: 0, loadSeq: 0, skipped: 0
  };
  const page = run(env, `
    ${between(src, '    const camsIn', '    function msg(text) {')}
    ${between(src, '    let pauses = 0;', '    // ---------- telemetry ----------')}
    return { open: loadSeg, addCams, master, tick };`);
  const video = (c) => tiles[c].video;
  return { ...page, st, seen, video, loaded: () => CAMS.filter((c) => video(c).src) };
}

test('flux: a layout loads its own cameras and the one that leads, also of the next clip', async () => {
  const of = async (layout, focus) => {
    const p = await flux(layout, focus);
    p.open(0, 5);
    p.video('front').ready();
    await settle();
    assert.equal(p.seen.next().length, p.loaded().length, layout);
    return p.loaded();
  };
  assert.deepEqual(await of('grid', 'front'), CAMS);
  assert.deepEqual(await of('focus', 'back'), CAMS);
  assert.deepEqual(await of('duo', 'left_repeater'), ['front', 'back']);
  assert.deepEqual(await of('single', 'front'), ['front']);
  assert.deepEqual(await of('single', 'left_repeater'), ['front', 'left_repeater']);
});

test('flux: back to all cameras while playing, the others open at the same second and play', async () => {
  const p = await flux('single', 'front');
  p.open(0, 0, true);
  p.video('front').ready();
  await settle();
  p.video('front').currentTime = 20;
  p.st.layout = 'grid';
  p.addCams();
  assert.deepEqual(p.loaded(), CAMS);
  assert.equal(p.video('back').currentTime, 20);
  assert.equal(p.video('front').currentTime, 20, 'the one playing is not touched');
  p.video('back').ready();
  p.tick();
  assert.equal(p.video('back').paused, false);
});

test('flux: a damaged front clip is not skipped while another camera has the minute', async () => {
  const p = await flux('single', 'front');
  p.open(0, 3, true);
  p.video('front').fail();
  await settle();
  assert.deepEqual(p.loaded(), CAMS);
  p.video('front').fail();
  p.video('back').ready();
  await settle();
  assert.equal(p.master(), p.video('back'));
  assert.deepEqual([p.seen.skips, p.video('back').currentTime, p.video('back').paused], [0, 3, false]);
  // every camera's file damaged: then it is the clip
  p.open(1, 0, true);
  p.video('front').fail();
  await settle();
  for (const c of CAMS) p.video(c).fail();
  await settle();
  assert.equal(p.seen.skips, 1);
});

/** The playing part of Horizon's Viewer with its camera layouts, on videos that load when told to. */
async function horizon(solo, main = 'front') {
  const src = viewer('horizon');
  const node = () => ({ classList: { toggle: none, remove: none }, setAttribute: none, querySelector: node });
  const marks = {};
  const tiles = Object.fromEntries(CAMS.map((c) => [c, { fig: node(), video: new Video() }]));
  const st = { clips: ['a', 'b'].map((k) => ({ key: k, files: files(k) })), i: 0, playing: false, speed: 1, fps: 36, main, grid: false, solo };
  const seen = { skips: 0, next: null, previews: [], kept: {} };
  const env = {
    ...await camSync(), CAMS, CAM_NAME: {}, tiles, st, say: none, skip: () => { seen.skips++; return false; }, cantPlay: () => '', lenOf: () => 60, ok: Number.isFinite,
    drawClips: none, drawTime: none, drawHud: none, loadTelemetry: none, telAhead: none, toast: none, h: String, local: { set: (k, v) => { seen.kept[k] = v; } },
    scrubber: { warm: none, show: (list) => { seen.previews = list.filter((x) => x.src).map((x) => x.src); }, release: none },
    ahead: { follow: (_, next) => { seen.next = next; }, clear: none }, status: none, ico: none, window: {}, $: node,
    stage: { ...node(), classList: { toggle: (k, on) => { marks[k] = on; } } },
    readyTogether: async () => {}, fileAnswers: async () => true,
    requestAnimationFrame: () => 0, cancelAnimationFrame: none, setTimeout: () => 0, alive: true, raf: 0, loadSeq: 0, skipped: 0
  };
  const page = run(env, `
    ${between(src, '    const camsIn', '    function say(text) {')}
    ${between(src, '    let pauses = 0;', '    // ---------- the heads-up display ----------')}
    ${between(src, '    function setMain(c) {', '    function setHud(on) {')}
    return { open, setMain, setSolo, setGrid, tick, master };`);
  const video = (c) => tiles[c].video;
  return { ...page, st, seen, marks, video, loaded: () => CAMS.filter((c) => video(c).src) };
}

test('horizon: all cameras load unless One camera is chosen', async () => {
  const p = await horizon(false, 'back');
  p.open(0, 5);
  assert.deepEqual(p.loaded(), CAMS);
  assert.deepEqual(p.seen.previews, CAMS.map((c) => `a-${c}`));
  p.video('back').ready();
  await settle();
  assert.equal(p.seen.next().length, 3);
  assert.equal(p.marks.solo, false);
  // the camera made large then is there already: nothing is loaded again
  const front = p.video('front');
  front.ready();
  front.currentTime = 9;
  p.setMain('front');
  assert.equal(front.currentTime, 9);
});

test('horizon: One camera loads the large one only, also of the next clip, and another when it is picked', async () => {
  const p = await horizon(true);
  p.open(0, 0, true);
  assert.deepEqual(p.loaded(), ['front']);
  assert.deepEqual(p.seen.previews, ['a-front']);
  p.video('front').ready();
  await settle();
  assert.deepEqual([p.seen.next().length, p.marks.solo, p.st.playing], [1, true, true]);
  p.video('front').currentTime = 20;
  p.setMain('back');
  assert.deepEqual(p.loaded(), ['back']);
  p.video('back').ready();
  await settle();
  assert.deepEqual([p.master(), p.video('back').currentTime, p.video('back').paused], [p.video('back'), 20, false]);
  assert.equal(p.seen.kept['vw.main'], 'back');
});

test('horizon: One camera off again (also by All six): the others join at the same second, and the large one is not loaded again', async () => {
  for (const off of [(p) => p.setSolo(false), (p) => p.setGrid(true)]) {
    const p = await horizon(true);
    p.open(0, 0, true);
    p.video('front').ready();
    await settle();
    p.video('front').currentTime = 30;
    off(p);
    assert.deepEqual([p.loaded(), p.st.solo, p.video('front').currentTime], [CAMS, false, 30]);
    for (const c of ['back', 'left_repeater']) p.video(c).ready();
    await settle();
    assert.deepEqual(['back', 'left_repeater'].map((c) => [p.video(c).currentTime, p.video(c).paused]), [[30, false], [30, false]]);
    p.setSolo(true);
    assert.deepEqual([p.loaded(), p.st.grid], [['front'], false]);
  }
});

test('horizon: with One camera a damaged file is not skipped while another camera has the minute', async () => {
  const p = await horizon(true);
  p.open(0, 3, true);
  p.video('front').fail();
  await settle();
  assert.deepEqual([p.loaded(), p.marks.solo], [CAMS, false], 'the others are loaded, and shown');
  p.video('front').fail();
  p.video('back').ready();
  await settle();
  assert.deepEqual([p.master(), p.seen.skips, p.video('back').currentTime], [p.video('back'), 0, 3]);
  // the next clip has one camera again
  p.open(1, 0, true);
  assert.deepEqual(p.loaded(), ['front']);
});

test('horizon: with One camera a damaged camera picked while playing leaves the video at its second', async () => {
  const p = await horizon(true);
  p.open(0, 0, true);
  p.video('front').ready();
  await settle();
  p.video('front').currentTime = 20;
  p.setMain('back');
  p.video('back').fail();
  p.tick(); // (a frame comes before the file was asked about)
  await settle();
  assert.deepEqual(p.loaded(), CAMS);
  p.video('back').fail();
  p.video('front').ready();
  await settle();
  assert.deepEqual([p.master(), p.video('front').currentTime, p.st.playing], [p.video('front'), 20, true]);
});

test('aurora: one camera large loads that one and the leading one; all of them again on the way back', async () => {
  const vids = Object.fromEntries(CAMS.map((c) => [c, new Video()]));
  const env = {
    ...await camSync(), showLarge: none,
    CAMS, vids, NAMES: {}, opts: { speed: 1 }, dead: false, durations: [60], clips: [{ key: 'a', cams: files('a') }], media: String,
    camEl: () => ({ classList: { add: none, remove: none } }), note: none, scrubPos: null, scrubber: { warm: none, show: none, release: none },
    ahead: { follow: none, clear: none }, readyTogether: async () => {}, title: none, loadTelemetry: none, paint: none, play: none, fin: Number.isFinite
  };
  const page = run(env, `let index = 0; let master = null; let playing = false; let focus = 'left_repeater';
    ${between(viewer('aurora'), '    function pickMaster() {', '    function play() {')}
    function now() { return pendingAt ?? vids[master].currentTime; }
    return { loadClip, all() { focus = null; addCams(); }, here: () => camsHere() };`);
  page.loadClip(0, 0);
  assert.deepEqual(CAMS.filter((c) => vids[c].src), ['front', 'left_repeater']);
  assert.deepEqual(page.here(), ['front', 'left_repeater']);
  vids.front.ready();
  vids.front.currentTime = 12;
  page.all();
  assert.deepEqual(page.here(), CAMS);
  assert.deepEqual([vids.back.src, vids.back.currentTime, vids.front.currentTime], ['a-back', 12, 12]);
});

test('daylight: only a phone held sideways hides the small cameras', () => {
  const of = (matches, focus, s) => run({ matchMedia: () => ({ matches }), st: { focus }, present: CAMS },
    `${between(viewer('daylight'), '  const onlyBig = ', '  const cantLead')} return camsFor;`)(s);
  const s = { cams: files('a') };
  assert.deepEqual(of(false, 'back', s), CAMS);
  assert.deepEqual(of(true, null, s), CAMS);
  assert.deepEqual(of(true, 'back', s), ['front', 'back']);
  assert.deepEqual(of(true, 'back', { ...s, all: true }), CAMS);
  assert.deepEqual(of(true, 'back', undefined), []);
  // the page and its stylesheet ask the same question
  assert.ok(read('examples/ui-packs/daylight/web/dl/app.css').includes('@media (orientation: landscape) and (max-height: 540px) {'));
});

test('aurora and daylight: a clip is only called damaged after every camera was tried', () => {
  assert.match(viewer('aurora'), /if \(resting\.size\) \{[^}]*\.all = true;\n\s*loadClip\(index, stoppedAt, /);
  assert.match(viewer('daylight'), /if \(resting\.size\) \{[^}]*\.all = true;\n\s*load\(st\.seg, st\.playing \|\| st\.wantPlay, stoppedAt\);/);
});

// ---------- the line on the map ----------
for (const [name, dir] of Object.entries(PACKS)) {
  test(`${name}: the line on the map has every 8th record and the last`, async (t) => {
    const src = read(`examples/ui-packs/${dir}/telemetry.js`).replace(/^import .*pedalScale.*$/m, '');
    const code = `${read('web/pedalScale.js').replace(/^export /gm, '')}\n${src}\n// the line`;
    const m = await import(`data:text/javascript;base64,${Buffer.from(code).toString('base64')}`);
    // (field 3 of a record: the frame's number)
    const frames = (n) => Array.from({ length: n }, (_, i) => [i * 28, Buffer.from([24, i]).toString('base64')]);
    let count = 0;
    let asked = 0;
    const old = globalThis.fetch;
    globalThis.fetch = async () => { asked++; return { ok: true, status: 200, json: async () => ({ v: 1, frames: frames(count) }) }; };
    t.after(() => { globalThis.fetch = old; });
    const line = async (p) => (name === 'daylight' ? m.decodeRoute({ frames: frames(count) }) : (name === 'flux' ? m.routeFor : m.route)(p));
    for (const n of [0, 1, 8, 9, 20]) {
      count = n;
      const want = frames(n).map((_, i) => i).filter((i) => i % 8 === 0 || i === n - 1);
      assert.deepEqual((await line(`/${n}-front.mp4`) || []).map((r) => r.frame), want, `${n} records`);
    }
    if (name === 'daylight') return;
    // the clip that plays gets every record, also after its line was read; then the line asks no more
    asked = 0;
    const tel = await (name === 'flux' ? m.telemetryFor : m.load)('/20-front.mp4');
    assert.equal((tel.recs || tel.rec || tel.r).length, 20);
    assert.equal((await line('/20-front.mp4')).length, 4);
    assert.equal(asked, 1);
  });
}

test('the day\'s line waits until the map is in sight', async (t) => {
  const { whenSeen } = await camSync();
  const old = globalThis.IntersectionObserver;
  t.after(() => { globalThis.IntersectionObserver = old; });
  globalThis.IntersectionObserver = undefined;
  await whenSeen({}); // (a browser without it: at once)
  let tell = null;
  let gone = 0;
  globalThis.IntersectionObserver = class { constructor(fn) { tell = fn; } observe() {} disconnect() { gone++; } };
  let seen = false;
  whenSeen({}).then(() => { seen = true; });
  tell([{ isIntersecting: false }]);
  await settle();
  assert.equal(seen, false);
  tell([{ isIntersecting: true }]);
  await settle();
  assert.deepEqual([seen, gone], [true, 1]);
  for (const name of Object.keys(PACKS)) assert.match(viewer(name), /async function loadRoute\(\) \{[\s\S]{0,300}await (mapSeen|whenSeen\()/, name);
});

test('aurora: a clip opened to play does not start in a tab hidden while it loaded', async () => {
  const start = async (page) => {
    const seen = [];
    const vids = Object.fromEntries(CAMS.map((c) => [c, new Video()]));
    const env = {
      ...await camSync(), showLarge: none, document: page,
      CAMS, vids, NAMES: {}, opts: { speed: 1 }, dead: false, durations: [60], clips: [{ key: 'a', cams: files('a') }], media: String,
      camEl: () => ({ classList: { add: none, remove: none } }), note: none, scrubPos: null, scrubber: { warm: none, show: none, release: none },
      ahead: { follow: none, clear: none }, readyTogether: async () => {}, title: none, loadTelemetry: none, paint: none, fin: Number.isFinite,
      play: () => seen.push('play'), pause: () => seen.push('pause')
    };
    run(env, `let index = 0; let master = null; let playing = false; let focus = null;
      ${between(viewer('aurora'), '    function pickMaster() {', '    function play() {')}
      function now() { return pendingAt ?? vids[master].currentTime; }
      return loadClip;`)(0, 0, true);
    vids.front.ready();
    await settle();
    return seen;
  };
  assert.deepEqual(await start({ hidden: false, pictureInPictureElement: null }), ['play']);
  assert.deepEqual(await start({ hidden: true, pictureInPictureElement: null }), ['pause']);
  assert.deepEqual(await start({ hidden: true, pictureInPictureElement: {} }), ['play'], 'a camera popped out is watched');
});
