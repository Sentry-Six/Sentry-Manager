'use strict';
// The interfaces' Viewers: driving data only where the car recorded it, seeking
// and frame steps across clips, a shorter camera file, and a lost connection.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8').replace(/\r\n/g, '\n');
const load = (rel) => import(pathToFileURL(path.join(ROOT, rel)).href);
const PACKS = { horizon: 'horizon/web/hz', flux: 'flux/web/flux', aurora: 'aurora/web/aurora', daylight: 'daylight/web/dl' };
const viewer = (name) => read(`examples/ui-packs/${PACKS[name]}/pages/viewer.js`);
/** The code of a file between two marks (the first kept, the second not). */
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}
const run = (env, code) => new Function(...Object.keys(env), code)(...Object.values(env));
const settle = async () => { for (let i = 0; i < 10; i++) await new Promise(setImmediate); };

/** A pack's telemetry.js, a new copy each time (its memory is its own). */
let copies = 0;
function telemetry(name) {
  const src = read(`examples/ui-packs/${PACKS[name]}/telemetry.js`).replace(/^import .*pedalScale.*$/m, '');
  const code = `${read('web/pedalScale.js').replace(/^export /gm, '')}\n${src}\n// ${copies++}`;
  return import(`data:text/javascript;base64,${Buffer.from(code).toString('base64')}`);
}

test('the speed is never negative: in reverse the car records it below zero', () => {
  assert.match(viewer('aurora'), /const sp = fin\(r\.speed\) \? Math\.abs\(r\.speed\) \*/);
  assert.equal(viewer('flux').match(/Math\.abs\(r\.speed\) \* f/g).length, 2, 'the number and the chart');
  for (const name of ['aurora', 'flux']) assert.doesNotMatch(viewer(name), /[^(]r\.speed \*/, name);
});

test('daylight: played again after its end, every camera starts from the beginning', () => {
  const cam = (duration) => ({ src: 'x', duration, currentTime: duration, ended: true, plays: 0, play() { this.plays += 1; return Promise.resolve(); } });
  const [pillar, front, back] = [cam(60), cam(60), cam(60)];
  const pastEnd = (m, x) => x !== m && x.duration > 0 && m.currentTime >= x.duration - 0.05;
  run({ videos: new Map([['left_pillar', pillar], ['front', front], ['back', back]]), master: () => front, pastEnd, st: { rate: 1 }, failed: new Set(), load() {}, drawPlay() {} },
    `let pendingSeek = 0; ${between(viewer('daylight'), '  function playAll() {', '  const toggle = ')} playAll();`);
  for (const v of [pillar, front, back]) assert.deepEqual([v.currentTime, v.plays], [0, 1]);
});

// ---------- driving data ----------
for (const name of Object.keys(PACKS)) {
  test(`${name}: no driving data where the car recorded none`, async () => {
    const m = await telemetry(name);
    const of = (from, to) => {
      const t = [];
      for (let ms = from; ms <= to; ms += 100) t.push(ms);
      if (name === 'daylight') return t.map((ms) => ({ t: ms }));
      const r = t.map((ms) => ({ t: ms }));
      return name === 'flux' ? { times: t, recs: r } : name === 'horizon' ? { t, r } : { t, rec: r };
    };
    const at = name === 'flux' ? m.recordAt : m.at;
    const late = of(40000, 60000);
    assert.equal(at(late, 10000), null);
    assert.equal(at(late, 39000).t, 40000);
    assert.equal(at(late, 50000).t, 50000);
    const early = of(0, 20000);
    assert.equal(at(early, 22000).t, 20000);
    assert.equal(at(early, 30000), null);
  });
}

for (const name of ['horizon', 'flux', 'aurora']) {
  test(`${name}: a failed telemetry read is asked again, a clip without any is not`, async (t) => {
    const m = await telemetry(name);
    const get = name === 'flux' ? m.telemetryFor : m.load;
    const answers = [{ ok: false, status: 500 }, { ok: true, json: async () => ({ frames: [[0, '']] }) }, { ok: true, json: async () => ({ frames: [] }) }];
    let asked = 0;
    const old = globalThis.fetch;
    globalThis.fetch = async () => answers[asked++];
    t.after(() => { globalThis.fetch = old; });
    await assert.rejects(get('/a/x-front.mp4'));
    assert.ok(await get('/a/x-front.mp4'));
    assert.ok(await get('/a/x-front.mp4'));
    assert.equal(asked, 2);
    assert.equal(await get('/a/y-front.mp4'), null);
    assert.equal(await get('/a/y-front.mp4'), null);
    assert.equal(asked, 3);
  });

  test(`${name}: the whole day's route is loaded, a failed clip again`, async () => {
    const to = { horizon: '    function drawHud() {', flux: '    return {\n      unmount,', aurora: '    function paintHud() {' }[name];
    const clips = Array.from({ length: 120 }, (_, k) => ({ key: String(k), files: { front: `/p/${k}` }, cams: { front: `/p/${k}` } }));
    const added = new Set();
    let failed = 0;
    const get = async (p) => {
      if (p === '/p/7' && !failed++) throw new Error('500');
      return [{}];
    };
    const env = {
      st: { clips, segs: clips, i: 60, idx: 60 }, clips, index: 60, alive: true, dead: false, routed: new Set(),
      mapSeen: Promise.resolve(), telRoute: get, routeFor: get, tele: { route: get }, map: { addRoute: (k) => added.add(k) }, setTimeout: (fn) => fn()
    };
    await run(env, `${between(viewer(name), '    async function loadRoute() {', to)}; return loadRoute();`);
    assert.equal(added.size, 120);
    assert.equal(failed, 2);
  });
}

test('the accelerator: the scale is the clip\'s, and the car\'s', async () => {
  const { pedalScale, carOf } = await load('web/pedalScale.js');
  const shown = (list, p) => { const f = pedalScale(list, p); return list.map((x) => Math.round(f(x) * 10) / 10); };
  const a = '/footage/a/TeslaCam/SentryClips/2026-11-01_10-00-00/2026-11-01_10-00-00-front.mp4';
  const b = '/footage/b/RecentClips/2026-11-01/2026-11-01_10-00-00-front.mp4';
  const light = pedalScale([0, 0.8], a);
  assert.deepEqual(shown([0, 0.8, 1, 2, 35], a), [0, 0.8, 1, 2, 35]);
  assert.deepEqual(shown([0, 0.2, 1], b), [0, 20, 100]);
  assert.deepEqual(shown([0, 0.8], a), [0, 0.8]);
  assert.equal(Math.round(light(0.8) * 10) / 10, 0.8, 'a clip read before the car was known');
  assert.equal(carOf(a), '/footage/a');
  assert.equal(carOf(b), '/footage/b');
  // (a car's folder named after its model year is not a day's)
  assert.equal(carOf('/footage/2024-model-y/TeslaCam/RecentClips/x-front.mp4'), '/footage/2024-model-y');
  assert.equal(carOf('/footage/c/2026-11-01/2026-11-01_10-00-00-front.mp4'), '/footage/c');
  for (const src of [...['horizon', 'flux', 'aurora'].map((n) => read(`examples/ui-packs/${PACKS[n]}/telemetry.js`)), viewer('daylight'), read('web/statDash.js')]) assert.match(src, /pedalScale\(/);
});

test('the car-data bar: no values where the car recorded none, and a failed read is asked again', async () => {
  let answer = { ok: false, status: 503 };
  let asked = 0;
  const env = { fetch: async () => { asked++; return answer; }, decodeFrames: (json) => json.frames };
  const { recordsFor, recordAt } = run(env, `${between(read('web/statDash.js'), 'const cache = new Map(); // front path', '/** The front camera\'s file')} return { recordsFor, recordAt };`);
  await assert.rejects(recordsFor('/a-front.mp4'));
  answer = { ok: true, status: 200, json: async () => ({ frames: [{ t: 5000 }, { t: 6000 }, { t: 20000 }] }) };
  const recs = await recordsFor('/a-front.mp4');
  await recordsFor('/a-front.mp4');
  assert.equal(asked, 2, 'a read that worked is kept');
  assert.deepEqual([0, 2500, 5500, 8000, 12000, 20500].map((ms) => recordAt(recs, ms)?.t ?? null), [null, 5000, 5000, 6000, null, 20000]);
});

// ---------- playing ----------
class Video {
  constructor() { this.dataset = {}; this.on = {}; this.paused = true; this.plays = 0; this.playbackRate = 1; this.src = ''; }
  set src(v) { this._src = v; this.readyState = 0; this.duration = NaN; this.error = null; this.currentTime = 0; }
  get src() { return this._src; }
  set currentTime(v) { this._t = v; this.ended = false; }
  get currentTime() { return this._t; }
  getAttribute() { return this._src; }
  removeAttribute() { this.src = ''; }
  load() {}
  addEventListener(type, fn) { (this.on[type] ||= []).push(fn); }
  removeEventListener(type, fn) { this.on[type] = (this.on[type] || []).filter((x) => x !== fn); }
  fire(type) { for (const fn of [...(this.on[type] || [])]) fn(); }
  play() { this.plays++; this.paused = false; return Promise.resolve(); }
  pause() { this.paused = true; }
  ready(d) { this.duration = d; this.readyState = 4; this.fire('loadedmetadata'); }
  fail() { this.error = { code: 2 }; this.fire('error'); }
}

/** The playing part of Horizon's or Flux's Viewer, on videos that load when told to. */
async function player(name, count = 5) {
  const cam = await load('web/camSync.js');
  const { cannotPlay } = await load('web/codecWords.js');
  const src = viewer(name);
  const flux = name === 'flux';
  const cams = ['front', 'back'];
  const node = () => ({ classList: { toggle() {}, remove() {}, add() {} }, setAttribute() {}, querySelector: node });
  const tiles = Object.fromEntries(cams.map((c) => [c, { fig: node(), video: new Video() }]));
  const all = cams.map((c) => tiles[c].video);
  const clips = Array.from({ length: count }, (_, k) => ({ key: String(k), files: Object.fromEntries(cams.map((c) => [c, `/p/${k}-${c}`])) }));
  const st = { clips, segs: clips, i: 0, idx: 0, playing: false, speed: 1, fps: 36 };
  const seen = { said: '', skips: 0, readable: true, back: null, page: { hidden: false, pictureInPictureElement: null } };
  const len = (c) => c.len || c.dur || 60;
  const master = () => all.find((v) => !v.error && v === seen.page.pictureInPictureElement) || all.find((v) => !v.error) || all[0];
  const say = (x) => { seen.said = x; };
  const skip = () => { seen.skips++; return false; };
  const off = (i) => clips.slice(0, i).reduce((n, c) => n + len(c), 0);
  const none = () => {};
  const env = {
    ...cam, CAMS: cams, GRID_ORDER: cams, tiles, st, master, camsIn: () => cams, camsFor: () => cams, resting: new Set(), active: () => all, activeVideos: () => all, say, msg: say, skip,
    lenOf: len, durOf: len, offset: off, offsetOf: off, ok: Number.isFinite, fin: Number.isFinite,
    onlyOne: () => false, pics: none, telAhead: none, cannotPlay, document: seen.page,
    drawClips: none, drawTimeline: none, drawTime: none, drawHead: none, drawHud: none, drawTelemetry: none, loadTelemetry: none,
    scrubber: { warm: none, show: none, release: none }, ahead: { follow: none, clear: none }, readyTogether: async () => {},
    fileAnswers: async () => seen.readable, whenBack: (_, fn) => { seen.back = fn; return none; }, cantPlay: () => 'damaged',
    $: node, stage: node(), window: {}, status: none, ico: none, icon: none, toast: none, h: String, local: { set: none }, store: { set: none },
    requestAnimationFrame: () => 0, cancelAnimationFrame: none, setTimeout: () => 0, alive: true, raf: 0, loadSeq: 0, skipped: 0
  };
  const page = run(env, `
    ${between(src, flux ? '    function seekGlobal(sec) {' : '    function seekAll(sec) {', '    const tl = ')}
    ${between(src, '    let pauses = 0;', flux ? '    // ---------- telemetry ----------' : '    // ---------- the heads-up display ----------')}
    return { open: ${flux ? 'loadSeg' : 'open'}, go: ${flux ? 'seekGlobal' : 'seekAll'}, here, step, tick, play, pause, onEnded, onPaused, onPlayed };`);
  return {
    ...page, st, seen, front: tiles.front.video, rear: tiles.back.video,
    index: () => (flux ? st.idx : st.i),
    back5() { page.go(off(this.index()) + page.here() - 5); },
    async ready(d = 60) { for (const v of all) v.ready(d); await settle(); },
    async fail() { for (const v of all) v.fail(); await settle(); }
  };
}

for (const name of ['horizon', 'flux']) {
  test(`${name}: quick presses of the left arrow add up while a clip loads`, async () => {
    const p = await player(name);
    p.open(4, 3);
    await p.ready();
    assert.equal(p.front.currentTime, 3);
    p.back5();
    p.back5();
    assert.equal(p.index(), 3);
    await p.ready();
    assert.equal(p.index(), 3);
    assert.equal(p.front.currentTime, 53);
    assert.equal(p.rear.currentTime, 53);
  });

  test(`${name}: frame by frame goes on into the next clip and back`, async () => {
    const p = await player(name);
    p.open(0, 59.9);
    await p.ready();
    for (let i = 0; i < 10 && p.index() === 0; i++) p.step(1);
    assert.equal(p.index(), 1);
    await p.ready();
    assert.equal(p.front.currentTime, 0);
    assert.equal(p.st.playing, false);
    p.step(-1);
    assert.equal(p.index(), 0);
    await p.ready(50);
    assert.ok(p.front.currentTime > 49.96 && p.front.currentTime < 50, String(p.front.currentTime));
  });

  test(`${name}: a shorter camera file holds its last picture`, async () => {
    const p = await player(name);
    p.open(0, 0);
    await p.ready();
    Object.assign(p.rear, { duration: 50, currentTime: 50, plays: 0 });
    p.rear.ended = true;
    p.front.currentTime = 55;
    p.front.paused = false;
    p.st.playing = true;
    p.tick();
    assert.equal(p.rear.plays, 0);
    assert.equal(p.rear.currentTime, 50);
    p.front.currentTime = 2;
    p.tick();
    assert.equal(p.rear.currentTime, 2);
    assert.equal(p.rear.plays, 1);
  });

  test(`${name}: a lost connection is waited for, a damaged file is not`, async () => {
    const p = await player(name);
    p.seen.readable = false;
    p.open(1, 4, true);
    await p.fail();
    assert.equal(p.seen.skips, 0);
    assert.equal(p.index(), 1);
    assert.match(p.seen.said, /connection was lost/);
    assert.doesNotMatch(p.seen.said, /damaged/);
    p.seen.back();
    assert.equal(p.front.error, null, 'loaded again');
    await p.ready();
    assert.equal(p.front.currentTime, 4);
    assert.equal(p.front.paused, false);
    p.seen.readable = true;
    p.open(2, 0, true);
    await p.fail();
    assert.equal(p.seen.skips, 1);
    assert.match(p.seen.said, /damaged/);
  });
}

for (const name of ['horizon', 'flux']) {
  test(`${name}: stopped in the middle of a clip, it goes on there by itself, and never loops on a damaged second`, async () => {
    const p = await player(name);
    const stop = async (at) => {
      p.front.currentTime = at;
      p.rear.currentTime = at;
      await p.fail();
      p.tick();
      await settle();
    };
    p.open(1, 0, true);
    await p.ready();
    // one camera stops: the other leads on
    p.front.fail();
    p.tick();
    assert.equal(p.st.playing, true);
    // all of them, with the connection gone: the same second once it is back
    p.seen.readable = false;
    await stop(12);
    await p.fail();
    assert.match(p.seen.said, /connection was lost/);
    p.seen.readable = true;
    p.seen.back();
    await p.ready();
    assert.deepEqual([p.index(), p.front.currentTime, p.front.paused, p.seen.skips], [1, 12, false, 0]);
    // further on it is tried once more, and a second stop at the same place is a damaged file
    await stop(30);
    await p.ready();
    assert.deepEqual([p.front.currentTime, p.front.paused, p.seen.skips], [30, false, 0]);
    await stop(30.4);
    assert.equal(p.seen.skips, 1);
    assert.match(p.seen.said, /damaged/);
    assert.equal(p.st.playing, false);
  });
}

for (const name of ['horizon', 'flux']) {
  test(`${name}: with a camera popped out the next clip starts without frames, one clip at a time`, async () => {
    const p = await player(name);
    p.seen.page.hidden = true;
    p.seen.page.pictureInPictureElement = p.front;
    p.open(0, 0, true);
    await p.ready();
    for (const v of [p.front, p.rear]) { v.currentTime = 60; v.ended = true; }
    p.onEnded(p.rear);
    assert.equal(p.index(), 0, 'only the leading camera ends the clip');
    p.onEnded(p.front);
    assert.equal(p.index(), 1);
    p.onEnded(p.front);
    p.tick();
    assert.equal(p.index(), 1, 'the frame loop and `ended` do not both go on');
    await p.ready();
    assert.deepEqual([p.index(), p.st.playing, p.front.paused], [1, true, false]);
    // the end of the last one: it stops
    p.open(4, 0, true);
    await p.ready();
    p.front.currentTime = 60;
    p.front.ended = true;
    p.onEnded(p.front);
    assert.deepEqual([p.index(), p.st.playing], [4, false]);
  });
}

for (const name of ['horizon', 'flux']) {
  test(`${name}: a hidden page without a popped out camera stays at the end of its clip`, async () => {
    const p = await player(name);
    p.seen.page.hidden = true; // (hidden while its first clip loads: that one still starts)
    p.open(0, 0, true);
    await p.ready();
    p.front.currentTime = 60;
    p.front.ended = true;
    p.onEnded(p.front);
    assert.equal(p.index(), 0);
    p.seen.page.hidden = false;
    p.tick();
    assert.equal(p.index(), 1, 'shown again, it goes on');
  });

  test(`${name}: pause and play in the small window are the page's too`, async () => {
    const p = await player(name);
    p.open(0, 0, true);
    await p.ready();
    p.seen.page.pictureInPictureElement = p.rear;
    p.front.pause();
    p.onPaused(p.front);
    assert.equal(p.st.playing, true, 'only the leading camera counts');
    p.front.play();
    p.rear.pause();
    p.onPaused(p.rear);
    assert.deepEqual([p.st.playing, p.front.paused], [false, true]);
    p.rear.play();
    p.onPlayed(p.rear);
    await settle();
    assert.deepEqual([p.st.playing, p.front.paused], [true, false]);
    // closed with X: the browser pauses it, and it is no longer popped out
    p.seen.page.pictureInPictureElement = null;
    p.front.pause();
    p.onPaused(p.front);
    assert.deepEqual([p.st.playing, p.rear.paused], [false, true]);
    // the end of a clip is no pause, and a late event of a play that was stopped starts nothing
    p.play();
    p.front.pause();
    p.front.ended = true;
    p.onPaused(p.front);
    assert.equal(p.st.playing, true);
    p.front.currentTime = 59.98; // (stopped just short of it)
    p.onPaused(p.front);
    assert.equal(p.st.playing, true);
    p.front.currentTime = 0;
    p.pause();
    p.seen.page.pictureInPictureElement = p.front;
    p.onPlayed(p.front);
    assert.equal(p.st.playing, false);
    if (name === 'flux') { // (an iPhone's own full screen has these buttons too)
      p.seen.page.pictureInPictureElement = null;
      p.front.webkitDisplayingFullscreen = true;
      p.front.ended = false;
      p.front.play();
      p.onPlayed(p.front);
      assert.equal(p.st.playing, true);
    }
    for (const [type, fn] of [['pause', 'onPaused'], ['play', 'onPlayed']]) assert.match(viewer(name), new RegExp(`addEventListener\\('${type}', \\(\\) => ${fn}\\(`));
  });

  test(`${name}: the popped out camera leads and stays loaded when another one is made large`, (t) => {
    const cams = ['front', 'back', 'left_repeater'];
    const tiles = Object.fromEntries(cams.map((c) => [c, { video: { error: null } }]));
    const files = Object.fromEntries(cams.map((c) => [c, c]));
    const st = { main: 'back', focus: 'back', layout: 'single', solo: true, i: 0, idx: 0, clips: [{ files }], segs: [{ files }] };
    const old = globalThis.document;
    t.after(() => { if (old === undefined) delete globalThis.document; else globalThis.document = old; });
    globalThis.document = { pictureInPictureElement: null };
    const page = run({ CAMS: cams, GRID_ORDER: cams, tiles, st, picked: () => st.focus, biggest: (f, want) => (f?.[want] ? want : 'front') },
      `${between(viewer(name), '    const camsIn', '    const active')} return { camsFor, master };`);
    const lead = () => cams.find((c) => tiles[c].video === page.master());
    const loaded = () => page.camsFor({ files }).join();
    assert.deepEqual([lead(), loaded()], name === 'flux' ? ['front', 'front,back'] : ['back', 'back']);
    globalThis.document.pictureInPictureElement = tiles.left_repeater.video;
    assert.deepEqual([lead(), loaded()], ['left_repeater', name === 'flux' ? 'front,back,left_repeater' : 'back,left_repeater']);
    if (name === 'flux') { // (full screen on an iPhone: its pause button is the page's only when it leads)
      globalThis.document.pictureInPictureElement = null;
      tiles.left_repeater.video.webkitDisplayingFullscreen = true;
      assert.equal(lead(), 'left_repeater');
    }
    tiles.left_repeater.video.error = { code: 4 };
    assert.notEqual(lead(), 'left_repeater', 'a damaged file does not lead');
  });
}

test('a file of a share that is away is not called damaged, nor a lost connection', async (t) => {
  const { fileAnswers, shareAway } = await load('web/camSync.js');
  const old = globalThis.fetch;
  t.after(() => { globalThis.fetch = old; });
  const url = '/api/media?path=%2Ffootage%2Fa%20car%2Fx-front.mp4';
  let folder = 503;
  const asked = [];
  globalThis.fetch = async (u, o = {}) => {
    if (u !== '/api/studio/readDir') return { status: 403 };
    asked.push(JSON.parse(o.body).path);
    return { status: folder };
  };
  assert.deepEqual([await fileAnswers(url), shareAway(url)], [false, true]);
  assert.deepEqual(asked, ['/footage/a car/x-front.mp4']);
  // the share is there: the file is gone, which waiting does not bring back
  folder = 200;
  assert.deepEqual([await fileAnswers(url), shareAway(url)], [true, false]);
  for (const name of Object.keys(PACKS)) assert.match(viewer(name), /shareAway\(src\) \?|away = shareAway\(src\)/, name);
});

test('the server is asked before a file is called damaged', async (t) => {
  const { fileAnswers, syncTo, pastEnd } = await load('web/camSync.js');
  const old = globalThis.fetch;
  t.after(() => { globalThis.fetch = old; });
  globalThis.fetch = async () => ({ status: 206, arrayBuffer: async () => null });
  assert.equal(await fileAnswers('/x'), true);
  for (const status of [503, 401]) {
    globalThis.fetch = async () => ({ status });
    assert.equal(await fileAnswers('/x'), false, `${status}`);
  }
  globalThis.fetch = async () => { throw new TypeError('offline'); };
  assert.equal(await fileAnswers('/x'), false);
  const x = { currentTime: 50, duration: 50, ended: true, readyState: 4, playbackRate: 1 };
  syncTo({ currentTime: 55 }, x);
  assert.equal(x.currentTime, 50);
  assert.equal(pastEnd({ currentTime: 55 }, x), true);
  assert.equal(pastEnd({ currentTime: 20 }, x), false);
});

test('aurora: the same rules', () => {
  const src = viewer('aurora');
  assert.match(src, /if \(el\.paused && !m\.paused && !el\.ended\) el\.play\(\)/);
  assert.match(src, /function now\(\) \{ return pendingAt \?\? /);
  assert.match(src, /else if \(pendingAt !== null\) pendingAt = local;/);
  assert.match(src, /const readable = await fileAnswers\(src\);/);
});

test('daylight: steps add up while a clip loads, and cross its edges', () => {
  const src = viewer('daylight');
  const p = run({ segs: [0, 1, 2, 3, 4], updateTime() {} }, `
    let pendingSeek = null;
    const st = { seg: 4, playing: false, wantPlay: false };
    const video = { hidden: false, src: 'x', currentTime: 3, duration: 60, readyState: 4, addEventListener() {} };
    const videos = new Map([['front', video]]);
    const master = () => video;
    function load(i, play, to = null) { st.seg = i; pendingSeek = to; video.currentTime = 0; video.readyState = 0; video.duration = NaN; }
    ${between(src, '  function seekWhenReady() {', '  if (map) {')}
    ${between(src, '  function seek(t) {', '  function changeSeg(')}
    return { st, video, step, ready(d) { video.readyState = 4; video.duration = d; seekWhenReady(); } };`);
  p.step(-5);
  p.step(-5);
  assert.equal(p.st.seg, 3);
  p.ready(60);
  assert.equal(p.video.currentTime, 53);
  p.video.currentTime = 59.9;
  for (let i = 0; i < 10 && p.st.seg === 3; i++) p.step(1 / 30);
  assert.equal(p.st.seg, 4);
  p.ready(60);
  assert.equal(p.video.currentTime, 0);
  p.step(-1 / 30);
  assert.equal(p.st.seg, 3);
  p.ready(60);
  assert.ok(p.video.currentTime > 59.96 && p.video.currentTime < 60);
});

test('daylight: full screen and the big camera last from one recording to the next', () => {
  const src = viewer('daylight');
  const opens = run({}, `${between(src, 'const opensPlayer = ', '\n\n')} return opensPlayer;`);
  assert.equal(opens('#/viewer/car/r2?day=2026-11-01&autoplay=1'), true);
  assert.equal(opens('#/viewer/car?day=2026-11-01'), true);
  assert.equal(opens('#/viewer/car'), false);
  assert.equal(opens('#/footage/2026-11-01?vehicle=car'), false);
  assert.match(src, /if \(opensPlayer\(location\.hash\)\) return;\n\s*bigCam = null;\n\s*if \(document\.fullscreenElement\)/);
  assert.match(src, /const p = view;\n\s*if \(document\.fullscreenElement\)/);
  assert.match(src, /tiles\.has\(bigCam\.cam\)\) setFocus\(bigCam\.cam\);/);
});
