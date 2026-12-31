'use strict';

// What the Viewers keep and say: dashboards made on another page, the spot to pick up from,
// a zoomed still, the starred moment, the drive a Play button was pressed for, and playback
// and folder reads while the connection is away.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const read = (p) => fs.readFileSync(path.join(__dirname, '..', p), 'utf8').replace(/\r\n/g, '\n');
const between = (src, from, to) => {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a);
  assert.ok(a >= 0 && b > a, `${from} … ${to}`);
  return src.slice(a, b);
};
// a piece of a page module, run with what it uses from outside
const run = (src, names, scope) => new Function(...Object.keys(scope), `${src.replace(/^import .*$/gm, '').replace(/^export /gm, '')}\nreturn { ${names} };`)(...Object.values(scope));
const settle = async () => { for (let i = 0; i < 20; i += 1) await new Promise((r) => { setImmediate(r); }); };

/** A clock that moves only when told. */
function clock() {
  let now = 1e6;
  let ids = 0;
  const due = new Map();
  const add = (fn, ms, every) => { ids += 1; due.set(ids, { fn, at: now + ms, every }); return ids; };
  const clear = (id) => { due.delete(id); };
  return {
    setTimeout: (fn, ms = 0) => add(fn, ms, 0),
    setInterval: (fn, ms) => add(fn, ms, ms),
    clearTimeout: clear,
    clearInterval: clear,
    Date: { now: () => now },
    run(ms) {
      const end = now + ms;
      for (;;) {
        const next = [...due].filter(([, t]) => t.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
        if (!next) break;
        const [id, t] = next;
        now = t.at;
        if (t.every) t.at += t.every; else due.delete(id);
        t.fn();
      }
      now = end;
    }
  };
}
function element(more = {}) {
  const heard = {};
  const parts = new Map();
  return {
    style: {}, dataset: {}, children: [], hidden: false, value: '', textContent: '', firstChild: {},
    classList: { toggle() {}, add() {}, remove() {} },
    addEventListener: (type, fn) => { (heard[type] ||= []).push(fn); },
    removeEventListener() {},
    setAttribute() {}, focus() {}, remove() { this.gone = true; },
    appendChild(x) { this.children.push(x); return x; },
    contains: () => true,
    querySelector(sel) { if (!parts.has(sel)) parts.set(sel, element()); return parts.get(sel); },
    fire: (type, e) => Promise.all((heard[type] || []).map((fn) => fn(e))),
    ...more
  };
}

function extras({ where, saved = null, playing = false, videos = null, at = null, clock: format, offerResume, doc = {}, ...more }) {
  const time = clock();
  const store = new Map(saved ? [['sentry-resume', JSON.stringify({ car: { ...saved, savedAt: 1e6 } })]] : []);
  const body = element();
  const win = element({ matchMedia: () => ({ matches: false }) });
  const stage = element();
  const { attachViewerExtras } = run(read('web/viewerExtras.js'), 'attachViewerExtras', {
    timeAfter: typeof at === 'function' ? at : () => at, window: win, performance: time.Date,
    document: Object.assign(doc, { getElementById: () => ({}), createElement: () => element(), body }),
    getComputedStyle: () => ({ overflow: 'hidden', position: 'relative', display: 'flex' }),
    localStorage: { getItem: (k) => store.get(k) ?? null, setItem: (k, v) => store.set(k, v) },
    setTimeout: time.setTimeout, setInterval: time.setInterval, clearTimeout: time.clearTimeout, clearInterval: time.clearInterval, Date: time.Date
  });
  const x = attachViewerExtras({ stage, videos: () => videos || [{ paused: !playing, style: {} }], where, resumeTo() {}, clock: format, offerResume, ...more });
  return { x, time, stage, win, offers: () => body.children.filter((b) => !b.gone), kept: () => JSON.parse(store.get('sentry-resume') || '{}').car };
}
const OLD = { vehicle: 'car', day: '2026-12-01', clip: '2026-12-01_08-00-00', second: 40 };
const NEW = { vehicle: 'car', day: '2026-12-18', clip: '2026-12-18_09-00-00', second: 0 };

test('the offer to pick up comes however late the clips are, and the spot stays until it is answered', async () => {
  let here = null;
  const v = extras({ where: () => here, saved: OLD });
  v.time.run(8000);
  assert.equal(v.offers().length, 0);
  here = NEW;
  v.time.run(3000);
  assert.equal(v.offers().length, 1);
  v.time.run(60000);
  assert.equal(v.offers().length, 0, 'it goes by itself');
  assert.equal(v.kept().clip, OLD.clip, 'not seen: offered again next time');
  v.x.destroy();
  assert.equal(v.kept().clip, OLD.clip);
});

test('the offer to pick up shows the time in the page\'s clock format', () => {
  for (const [clock, says] of [[undefined, '3:10:05 PM'], [(hms) => hms.replace(/-/g, ':'), '15:10:05']]) {
    const v = extras({ where: () => NEW, saved: OLD, at: '15-10-05', clock });
    v.time.run(3000);
    assert.ok(v.offers()[0].firstChild.textContent.endsWith(`, ${says}?`), v.offers()[0].firstChild.textContent);
  }
  for (const f of ['aurora/web/aurora', 'daylight/web/dl', 'flux/web/flux', 'horizon/web/hz']) {
    assert.match(read(`examples/ui-packs/${f}/pages/viewer.js`), /attachViewerExtras\(\{[\s\S]{0,1500}?clock: \(hms\) => wall\(hms\),\n\s*offerResume/, f);
  }
  const shim = read('web/electronApiShim.js');
  assert.match(shim, /createMoments\(list, \{\n\s*clock,/);
  assert.match(shim, /clock,\n\s*offerResume/);
});

test('the Viewer\'s km/h choice stays in this browser', () => {
  const src = read('src/renderer/script.js');
  assert.match(src, /if \(!sharedUnits && window\.electronAPI\?\.setSetting\) \{\n\s*window\.electronAPI\.setSetting\('useMetric'/);
  assert.match(src, /if \(sharedUnits\) showUnits\(\);\n\s*else window\.electronAPI\.getSetting\('useMetric'\)/);
  assert.doesNotMatch(src, /sharedUnits\.adopt/);
});

test('No thanks, half a minute of playing, or nothing saved: the new spot is kept', async () => {
  const no = extras({ where: () => NEW, saved: OLD });
  no.time.run(3000);
  await no.offers()[0].fire('click', { target: { closest: (s) => s.includes('data-no') } });
  no.time.run(5000);
  assert.equal(no.kept().clip, NEW.clip);
  const watched = extras({ where: () => NEW, saved: OLD, playing: true });
  watched.time.run(20000);
  assert.equal(watched.kept().clip, OLD.clip);
  watched.time.run(15000);
  assert.equal(watched.kept().clip, NEW.clip);
  const first = extras({ where: () => NEW });
  first.time.run(6000);
  assert.equal(first.kept().clip, NEW.clip);
});

test('a day opened again offers the spot saved in it, and only that day does', () => {
  const again = extras({ where: () => ({ ...NEW, clip: '2026-12-01_06-00-00', day: OLD.day }), saved: OLD, offerResume: OLD.day });
  again.time.run(3000);
  assert.equal(again.offers().length, 1);
  again.time.run(7000);
  assert.equal(again.kept().clip, OLD.clip, 'the spot stays until it is answered');
  // another day: no question, and the new spot is kept at once
  const other = extras({ where: () => NEW, saved: OLD, offerResume: NEW.day });
  other.time.run(6000);
  assert.equal(other.offers().length, 0);
  assert.equal(other.kept().clip, NEW.clip);
  const left = extras({ where: () => NEW, saved: OLD, offerResume: NEW.day });
  left.x.destroy();
  assert.equal(left.kept().clip, NEW.clip, 'also when it is left at once');
  const none = extras({ where: () => NEW, saved: OLD, offerResume: false });
  none.time.run(6000);
  assert.deepEqual([none.offers().length, none.kept().clip], [0, NEW.clip]);
});

test('Pop out is allowed on the page\'s videos while its window is open, and says when it is refused', async () => {
  const buttons = element();
  const doc = { pictureInPictureEnabled: true, pictureInPictureElement: null };
  let refuse = false;
  const video = element({ paused: true, readyState: 4, disablePictureInPicture: true });
  video.requestPictureInPicture = async () => {
    if (refuse || video.disablePictureInPicture) throw new Error('refused');
    doc.pictureInPictureElement = video;
  };
  const v = extras({ where: () => null, videos: [video], main: () => video, buttons, doc });
  const b = buttons.children[0];
  assert.match(b.title, /other tabs or apps/);
  await b.fire('click', {});
  assert.equal(doc.pictureInPictureElement, video);
  assert.equal(video.disablePictureInPicture, false);
  doc.pictureInPictureElement = null;
  await video.fire('leavepictureinpicture', {});
  assert.equal(video.disablePictureInPicture, true, 'the browser\'s own button stays off');
  assert.equal(v.offers().length, 0);
  refuse = true;
  await b.fire('click', {});
  assert.equal(video.disablePictureInPicture, true);
  assert.match(v.offers()[0].textContent, /did not let the camera pop out/);
  v.time.run(7000);
  assert.equal(v.offers().length, 0);
});

test('a hidden page pauses, but not while a camera is popped out, until that is closed', () => {
  const time = clock();
  const heard = {};
  const document = { hidden: false, pictureInPictureElement: null, addEventListener: (k, fn) => { heard[k] = fn; }, removeEventListener: (k) => { delete heard[k]; } };
  const { pauseWhenHidden } = run(read('web/viewerExtras.js'), 'pauseWhenHidden', { document, setTimeout: time.setTimeout, clearTimeout: time.clearTimeout });
  let pauses = 0;
  const stop = pauseWhenHidden(() => { pauses += 1; });
  const show = (hidden, popped) => { document.hidden = hidden; document.pictureInPictureElement = popped ? {} : null; };
  show(true, false);
  heard.visibilitychange();
  assert.equal(pauses, 1);
  show(true, true);
  heard.visibilitychange();
  assert.equal(pauses, 1, 'popped out: it plays on');
  show(true, false);
  heard.leavepictureinpicture();
  time.run(1000);
  assert.equal(pauses, 2, 'closed behind another tab');
  heard.leavepictureinpicture();
  show(false, false);
  time.run(1000);
  assert.equal(pauses, 2, '"back to tab" plays on');
  stop();
  assert.deepEqual(heard, {});
});

test('a star removed by mistake is put back with its note, or its note is shown', async () => {
  const root = element();
  const time = clock();
  const sent = [];
  let stars = [{ id: 's1', vehicle: 'car', day: '2026-12-18', clip: '2026-12-18_08-00-00', second: 12, note: 'near miss, plate ABC' }];
  let down = false;
  const { createMoments } = run(read('web/moments.js'), 'createMoments', {
    timeAfter: () => '08-00-12', footMinutes: String,
    document: { getElementById: () => ({}), createElement: () => root },
    fetch: async (url, o = {}) => {
      if (o.method) sent.push([o.method, url, o.body && JSON.parse(o.body)]);
      if (down && o.method === 'POST') return { ok: false, json: async () => ({ error: 'no answer' }) };
      if (o.method === 'DELETE') { stars = []; return { ok: true, json: async () => ({ ok: true, unprotected: true }) }; }
      return { ok: true, json: async () => ({ protected: true, stars, moments: [] }) };
    },
    setTimeout: time.setTimeout, clearTimeout: time.clearTimeout
  });
  const m = createMoments(element(), {});
  const status = root.querySelector('.sentry-moments-status');
  const undo = root.querySelector('.sentry-moments-undo');
  const remove = () => root.fire('click', { target: { closest: (s) => (s === '[data-unstar]' ? { dataset: { unstar: 's1' } } : null) } });
  await m.load('car', '2026-12-18');
  await settle();
  await remove();
  await settle();
  assert.equal(status.textContent, 'Star removed. Its recording is no longer protected, so cleanup may remove it.', 'the reload leaves it');
  assert.equal(undo.hidden, false);
  down = true;
  await undo.fire('click', {});
  assert.match(status.textContent, /could not be put back: no answer \(its note: near miss, plate ABC\)/);
  time.run(60000);
  assert.equal(undo.hidden, false, 'the note stays until it is back');
  down = false;
  await undo.fire('click', {});
  assert.deepEqual(sent.at(-1), ['POST', '/api/stars', { vehicle: 'car', clip: '2026-12-18_08-00-00', second: 12, note: 'near miss, plate ABC' }]);
  assert.match(status.textContent, /^The star is back, and its recording is protected/);
  assert.equal(undo.hidden, true);
  // Undo goes by itself, and with the car
  const again = async () => { stars = [{ id: 's1', vehicle: 'car', day: '2026-12-18', clip: '2026-12-18_08-00-00', second: 12, note: '' }]; await m.load('car', '2026-12-18'); await settle(); await remove(); await settle(); };
  await again();
  assert.equal(undo.hidden, false);
  time.run(11000);
  assert.deepEqual([undo.hidden, status.hidden], [true, true]);
  await again();
  await m.load('other', '2026-12-18');
  assert.equal(undo.hidden, true);
});

test('a zoomed still: letting go of a drag is not a click, and a smaller screen keeps it in its box', async () => {
  const video = element({ tagName: 'VIDEO', paused: true, offsetWidth: 800, offsetHeight: 450, parentElement: element() });
  const x = () => parseFloat(video.style.translate || '0');
  video.getBoundingClientRect = () => ({ left: x(), top: parseFloat((video.style.translate || '0 0').split(' ')[1]) });
  const { stage, win, time } = extras({ where: () => null, videos: [video] });
  const ev = (more) => ({ target: video, pointerId: 1, preventDefault() {}, stopPropagation() { this.stopped = true; }, ...more });
  for (let i = 0; i < 8; i += 1) await stage.fire('wheel', ev({ deltaY: -1, clientX: 800, clientY: 200 }));
  const scale = Number(video.style.scale);
  assert.ok(scale > 2.5);
  assert.ok(x() < -1000, 'zoomed at the right edge');
  await stage.fire('pointerdown', ev({ clientX: 300, clientY: 200 }));
  await stage.fire('pointermove', ev({ clientX: 340, clientY: 200 }));
  await stage.fire('pointerup', ev({}));
  const click = ev({});
  await stage.fire('click', click);
  assert.ok(click.stopped, 'the click of the drag');
  const second = ev({});
  await stage.fire('click', second);
  assert.ok(!second.stopped, 'a click of its own');
  await stage.fire('pointerdown', ev({ clientX: 300, clientY: 200 }));
  await stage.fire('pointermove', ev({ clientX: 260, clientY: 200 }));
  await stage.fire('pointerup', ev({}));
  time.run(1000);
  const late = ev({});
  await stage.fire('click', late);
  assert.ok(!late.stopped, 'long after the drag');
  Object.assign(video, { offsetWidth: 390, offsetHeight: 219 });
  await win.fire('resize', {});
  assert.equal(Number(video.style.scale), scale);
  assert.ok(x() <= 0 && x() + 390 * scale >= 390 - 0.001, 'the picture still covers its box');
});

test('a star is put where it was pressed, however long the note takes', async () => {
  const posts = [];
  const root = element();
  let here = { clip: '2026-12-18_08-00-00', second: 50.4 };
  const { createMoments } = run(read('web/moments.js'), 'createMoments', {
    timeAfter: () => '08-00-50', footMinutes: String,
    document: { getElementById: () => ({}), createElement: () => root },
    fetch: async (url, o = {}) => { if (o.method === 'POST') posts.push(JSON.parse(o.body)); return { ok: true, json: async () => ({ protected: true, stars: [], moments: [] }) }; },
    setTimeout: () => 0, clearTimeout: () => {}
  });
  const m = createMoments(element(), { now: () => here });
  await m.load('car', '2026-12-18');
  const form = root.querySelector('.sentry-moments-form');
  const star = root.querySelector('.sentry-moments-starbtn');
  await star.fire('click', {});
  assert.equal(form.querySelector('[data-star-at]').textContent, '8:00:50 AM');
  here = { clip: '2026-12-18_08-01-00', second: 5 };
  await form.fire('submit', { preventDefault() {} });
  assert.equal(posts.length, 1);
  assert.deepEqual([posts[0].vehicle, posts[0].clip, posts[0].second], ['car', '2026-12-18_08-00-00', 50]);
  // another car picked while the note is open: the form closes, nothing is starred on it
  await star.fire('click', {});
  await m.load('other', '2026-12-18');
  assert.equal(form.hidden, true);
  await form.fire('submit', { preventDefault() {} });
  assert.equal(posts.length, 1);
});

test('dashboards of another page stay when this page saves', async () => {
  const src = between(read('web/statDash.js'), 'let saved = null;', '// ---- where a floating box goes');
  const later = [];
  let server = { boards: [{ id: 'a', name: 'A', blocks: [] }, { id: 'b', name: 'B', blocks: [] }], active: 'a', version: 3 };
  const puts = [];
  const answer = (status, body) => ({ ok: status < 300, status, json: async () => JSON.parse(JSON.stringify(body)) });
  const page = run(src, 'primeBoards, loadBoards, saveBoards, saveActive, mergeBoards', {
    H: {}, SLOTS: { small: 1 }, DEFAULT_SIGNAL: { small: ['dash.speed'] }, SIGNALS: new Map(), DEFAULT_BOARD: () => ({ id: 'default', name: 'Drive', blocks: [] }),
    setTimeout: (fn) => later.push(fn), clearTimeout: () => { later.length = 0; },
    fetch: async (url, o) => {
      const body = JSON.parse(o.body);
      puts.push(body);
      if (!body.boards) { server.active = body.active; return answer(200, { active: body.active }); }
      if (body.version !== server.version) return answer(409, { error: 'changed', ...server });
      server = { boards: body.boards, active: body.active, version: server.version + 1 };
      return answer(200, server);
    }
  });
  page.primeBoards(JSON.parse(JSON.stringify(server)));
  const state = await page.loadBoards();
  // meanwhile another page makes one and renames another
  server = { boards: [{ id: 'a', name: 'A2', blocks: [] }, { id: 'b', name: 'B', blocks: [] }, { id: 'track', name: 'Track day', blocks: [] }], active: 'track', version: 5 };
  state.active = 'b';
  page.saveActive(state);
  await settle();
  assert.deepEqual(puts, [{ active: 'b' }], 'picking one sends no list');
  state.boards.find((b) => b.id === 'b').name = 'Mine';
  page.saveBoards(state);
  later.splice(0).forEach((fn) => fn());
  await settle();
  assert.deepEqual(server.boards.map((b) => b.name), ['A2', 'Mine', 'Track day']);
  assert.deepEqual(state.boards.map((b) => b.name), ['A2', 'Mine', 'Track day']);
  assert.equal(server.active, 'b');
  // deleted here stays deleted, deleted there too unless it was changed here
  const b = (id, name = id) => ({ id, name });
  const was = new Map(['x', 'y', 'z'].map((id) => [id, JSON.stringify(b(id))]));
  assert.deepEqual(page.mergeBoards(was, [b('y'), b('z', 'changed'), b('new')], [b('x'), b('other')]).map((k) => k.name), ['other', 'changed', 'new']);
});

test('Play on a drive names its day and first clip; an event opens its folder', async () => {
  const src = between(read('examples/ui-packs/sentry/web/s6/pages/footage.js'), 'export async function playParams', 'async function renderPage');
  const params = (detail) => run(src, 'playParams', { api: async () => detail }).playParams('/api/vehicles/v', '2026-11-10', { id: 'r' });
  const drive = { folderPath: '/car/RecentClips', day: '2026-11-10', startKey: '2026-11-10_08-00-00', eventId: null };
  assert.deepEqual(await params(drive), { folder: '/car/RecentClips', day: '2026-11-10', at: '2026-11-10_08-00-00~0' });
  assert.deepEqual(await params({ ...drive, startKey: null }), { folder: '/car/RecentClips' });
  assert.deepEqual(await params({ ...drive, folderPath: '/car/SavedClips/E', eventId: 'E' }), { folder: '/car/SavedClips/E' });
  let opened = null;
  const { play } = run(between(read('web/app.js'), '  async function play(v, id) {', '  // ---------- embedded Studio'), 'play', { api: async () => drive, openStudio: (kind, x) => { opened = x; }, toast() {} });
  await play({ id: 'v' }, 'r');
  assert.deepEqual(opened, { folder: '/car/RecentClips', date: '2026-11-10', at: '2026-11-10_08-00-00~0' });
});

// the messages of the built-in Viewer's waiting, as t() gives them
const viewerWords = (key) => ({ 'ui.notifications.shareAway': 'share is away', 'ui.notifications.connectionLost': 'connection was lost', 'ui.notifications.signedOut': 'signed out' }[key] || key);

/** The built-in Viewer's step to the next clip. loads(i): whether clip i plays; answers: what /api/auth/me says in turn. */
async function playOn({ loads, answers = [], clips = 10 }) {
  const src = between(read('src/renderer/script.js'), 'async function serverAnswer()', '// Load a segment using native video elements');
  const tried = [];
  const told = [];
  const nativeVideo = { currentSegmentIdx: 0, playing: true, isTransitioning: false };
  const played = [];
  const { onMasterEnded } = run(src, 'onMasterEnded', {
    nativeVideo, state: { collection: { active: { groups: Array(clips).fill({}) } }, ui: { nativeVideoMode: true } },
    badFiles: new Set(), updatePlayButton() {}, t: viewerWords, notify: (text) => told.push(text), console: { log() {}, error() {} },
    loadNativeSegment: async (i) => { tried.push(i); nativeVideo.currentSegmentIdx = i; if (!loads(i, tried)) throw new Error('no'); },
    playNative: () => { nativeVideo.playing = true; played.push(nativeVideo.currentSegmentIdx); },
    fetch: async () => { const a = answers.length ? answers.shift() : 200; if (!a) throw new TypeError('Failed to fetch'); return { status: a }; },
    setTimeout: (fn, ms) => { if (ms === 5000) setImmediate(fn); return 0; }, clearTimeout() {}
  });
  onMasterEnded();
  await settle();
  await settle();
  return { tried, told, played, at: nativeVideo.currentSegmentIdx, playing: nativeVideo.playing };
}

test('playing on: a damaged clip is skipped, and three in a row stop it', async () => {
  const one = await playOn({ loads: (i) => i !== 1 });
  assert.deepEqual([one.tried, one.played, one.told], [[1, 2], [2], []]);
  const all = await playOn({ loads: () => false });
  assert.deepEqual([all.tried, all.playing, all.told.length], [[1, 2, 3], false, 1]);
});

test('playing on with the connection or the sign-in gone waits at the clip, then goes on there', async () => {
  for (const [gone, words] of [[0, /connection/], [502, /connection/], [401, /signed out/]]) {
    const r = await playOn({ loads: (i, tried) => tried.length > 1, answers: [gone, gone, 200] });
    assert.deepEqual([r.tried, r.played, r.at], [[1, 1], [1], 1]);
    assert.equal(r.told.length, 1);
    assert.match(r.told[0], words);
  }
});

test('Play while a clip waits for the connection does not end the waiting; a clip that did not load is loaded again', async () => {
  const file = read('src/renderer/script.js');
  const src = between(file, 'async function serverAnswer()', '// Load a segment using native video elements') + between(file, 'function playNative()', '// Keep the other cameras with the master');
  const open = (idx, error) => {
    let wake = null;
    let up = false;
    const tried = [];
    const master = { id: 'front', src: 'x', error, currentTime: 12, played: 0, play() { this.played += 1; return Promise.resolve(); } };
    const nativeVideo = { currentSegmentIdx: idx, master, playing: false, isTransitioning: false, waiting: null };
    const page = run(src, 'skipOrWait, playNative', {
      nativeVideo, state: { collection: { active: { groups: Array(5).fill({}) } }, ui: { nativeVideoMode: true } }, player: {}, dayDrag: null,
      badFiles: new Set(), updatePlayButton() {}, t: viewerWords, notify() {}, describeMediaError: () => 'no', console: { log() {}, error() {} },
      multi: { enabled: false }, videoBySlot: {}, segmentPreloader: { wake() {} }, syncMultiVideos() {}, startFollowingMaster() {}, pauseNative() {},
      loadNativeSegment: async (i) => { tried.push(i); nativeVideo.currentSegmentIdx = i; master.error = null; master.currentTime = 0; },
      fetch: async () => { if (!up) throw new TypeError('Failed to fetch'); return { status: 200 }; },
      setTimeout: (fn, ms) => { if (ms === 5000) wake = fn; return 0; }, clearTimeout() {}
    });
    return { ...page, nativeVideo, master, tried, back() { up = true; wake(); } };
  };
  const p = open(2, { code: 2 });
  p.skipOrWait(2, 1);
  await settle();
  p.playNative();
  assert.deepEqual([p.nativeVideo.playing, p.master.played, p.tried], [false, 0, []]);
  p.back();
  await settle();
  assert.deepEqual([p.tried, p.nativeVideo.playing, p.master.played, p.master.currentTime, p.nativeVideo.waiting], [[2], true, 1, 12, null]);
  // nothing waits: Play loads the clip again, the day's first one too
  const q = open(0, { code: 4 });
  q.playNative();
  await settle();
  assert.deepEqual([q.tried, q.nativeVideo.playing, q.master.played], [[0], true, 1]);
});

test('a folder read that fails once is tried again; one that cannot be read is counted', async () => {
  const load = (answers) => {
    let asked = 0;
    const noop = () => {};
    const el = () => ({ dataset: {}, style: {}, addEventListener: noop, append: noop, querySelector: () => null });
    const window = { addEventListener: noop, open: noop };
    const ctx = {
      window, console, location: { search: '', pathname: '/studio/index.html', href: '' }, top: { location: {} },
      fetch: async () => { const a = answers[Math.min(asked, answers.length - 1)]; asked += 1; if (!a) throw new TypeError('Failed to fetch'); return { ok: a === 200, status: a, json: async () => (a === 200 ? [{ name: 'x.mp4' }] : { error: 'no' }) }; },
      document: { documentElement: el(), addEventListener: noop, createElement: el, getElementById: () => null, querySelector: () => null, querySelectorAll: () => [], body: el() },
      crypto: { randomUUID: () => 'test-client' }, navigator: { userAgent: 'node' },
      URLSearchParams, AbortSignal, AbortController, setTimeout: (fn) => setImmediate(fn), clearTimeout: noop,
      EventSource: function () { return { addEventListener: noop, close: noop }; }
    };
    ctx.self = ctx.globalThis = ctx;
    vm.runInNewContext(read('web/electronApiShim.js'), ctx);
    return { api: window.electronAPI, asked: () => asked };
  };
  const once = load([0, 200]);
  assert.equal((await once.api.readDir('/e')).length, 1);
  assert.equal(once.api.readsFailed(), 0);
  const down = load([503]);
  assert.equal((await down.api.readDir('/e')).length, 0);
  assert.equal((await down.api.readDir('/f')).length, 0);
  assert.equal(down.api.readsFailed(), 2);
  assert.equal(down.asked(), 4, 'the second folder is not waited for again');
  const gone = load([403]);
  await gone.api.readDir('/e');
  assert.deepEqual([gone.asked(), gone.api.readsFailed()], [1, 0], 'a folder that is gone is an answer');
});

test('a day with a folder that could not be read does not say it loaded', async () => {
  const src = between(read('src/renderer/script.js'), 'async function loadDateContentElectron', 'function formatDateDisplay');
  const says = async (files, misses) => {
    let failed = 0;
    const told = [];
    const { loadDateContentElectron } = run(src, 'loadDateContentElectron', {
      dayLoadSeq: 0, dayLoading: 0, folderStructure: { dateHandles: new Map([['2026-12-18', {}]]) },
      readsFailed: () => failed, gatherFilesForDateElectron: async () => { failed += misses; return files; },
      notify: (t, o) => told.push([t, o.type]), t: (k) => k, formatDateDisplay: String, showLoading() {}, hideLoading() {},
      buildTeslaCamIndex: async () => ({}), mergeIntoLibrary: () => true, reportIgnoredDashcamFiles() {}, updateExportButtonState() {}, setTimeout() {}
    });
    await loadDateContentElectron('2026-12-18');
    return told;
  };
  assert.deepEqual(await says([{}], 1), [['ui.notifications.someNotRead', 'warn']]);
  assert.deepEqual(await says([], 1), [['ui.notifications.someNotRead', 'warn']]);
  assert.deepEqual(await says([{}], 0), [['ui.notifications.loadedFilesForDate', 'success']]);
});

test('a moment of a minute in an event folder opens that minute, not the folder\'s time', () => {
  const { inMinute } = run(between(read('web/moments.js'), 'const inMinute', 'const esc'), 'inMinute', {});
  const folder = { clip: '2026-12-18_08-10-00', second: 3, path: '/car/SentryClips/2026-12-18_08-10-00/2026-12-18_08-02-00-left_repeater.mp4' };
  assert.deepEqual(inMinute(folder), { ...folder, clip: '2026-12-18_08-02-00' });
  assert.equal(inMinute({ clip: '2026-12-18_08-10-00' }).clip, '2026-12-18_08-10-00');
});

test('playing on waits for a share that is away, and does not skip its clips', async () => {
  const src = between(read('src/renderer/script.js'), 'async function serverAnswer()', '// Load a segment using native video elements');
  const tried = [];
  const told = [];
  const folder = [503, 503, 200];
  const nativeVideo = { currentSegmentIdx: 0, playing: true, isTransitioning: false };
  const file = { filesByCamera: new Map([['front', { file: { path: '/car/x-front.mp4' } }]]) };
  const { onMasterEnded } = run(src, 'onMasterEnded', {
    nativeVideo, state: { collection: { active: { groups: Array(4).fill(file) } }, ui: { nativeVideoMode: true } },
    badFiles: new Set(), updatePlayButton() {}, t: viewerWords, notify: (text) => told.push(text), console: { log() {}, error() {} },
    loadNativeSegment: async (i) => { tried.push(i); nativeVideo.currentSegmentIdx = i; if (tried.length === 1) throw new Error('no'); },
    playNative: () => { nativeVideo.playing = true; }, AbortController,
    fetch: async (url) => ({ status: url === '/api/studio/readDir' ? folder.shift() : 200 }),
    setTimeout: (fn, ms) => { if (ms === 5000) setImmediate(fn); return 0; }, clearTimeout() {}
  });
  onMasterEnded();
  for (let i = 0; i < 4; i++) await settle();
  assert.deepEqual([tried, nativeVideo.playing, told.length], [[1, 1], true, 1]);
  assert.match(told[0], /share is away/);
});

test('export lengths never say 60 minutes or 60 seconds', () => {
  const { len } = run(between(read('web/exportPanel.js'), 'export function len', 'const lenOf'), 'len', {});
  assert.deepEqual([59.6, 119.7, 3599.6, 7180, 7199.9, 7200, 12, 95].map(len), ['1 min 0 s', '2 min 0 s', '1 h 0 min', '2 h 0 min', '2 h 0 min', '2 h 0 min', '12 s', '1 min 35 s']);
});

test('a clip the car named late: the moments, the stars and the offer to pick up say when it was', async () => {
  const timeAfter = (key, t, lateS = 0) => `08-00-${String(t - lateS).padStart(2, '0')}`;
  const v = extras({ where: () => NEW, saved: { ...OLD, lateS: 25 }, at: timeAfter });
  v.time.run(3000);
  assert.match(v.offers()[0].firstChild.textContent, /, 8:00:15 AM\?$/);
  // a spot kept before this was known
  const old = extras({ where: () => NEW, saved: OLD, at: timeAfter });
  old.time.run(3000);
  assert.match(old.offers()[0].firstChild.textContent, /, 8:00:40 AM\?$/);
  const root = element();
  const late = '2026-12-18_08-00-00';
  const { createMoments } = run(read('web/moments.js'), 'createMoments', {
    timeAfter, footMinutes: String,
    document: { getElementById: () => ({}), createElement: () => root },
    fetch: async (url) => ({
      ok: true,
      json: async () => (url.startsWith('/api/stars')
        ? { stars: [{ id: 's', vehicle: 'car', day: '2026-12-18', clip: late, second: 40 }] }
        : { clips: 2, indexed: 2, moments: [{ kind: 'brake', value: 5, clip: late, second: 30 }, { kind: 'brake', value: 5, clip: '2026-12-18_08-01-00', second: 30 }] })
    }),
    AbortSignal: { timeout: () => undefined }, setTimeout: () => 0, clearTimeout: () => {}
  });
  const m = createMoments(element(), { lateOf: (key) => (key === late ? 25 : 0) });
  await m.load('car', '2026-12-18');
  await settle();
  const html = root.querySelector('.sentry-moments-list').innerHTML;
  assert.match(html, /8:00:05 AM/);
  assert.match(html, /8:00:30 AM/, 'a clip with a right name');
  assert.match(root.querySelector('.sentry-moments-starlist').innerHTML, /8:00:15 AM/);
  assert.match(read('web/viewerMap.js'), /timeAfter\(x\.clip, x\.second, opts\.lateOf\?\.\(x\.clip, x\) \|\| 0\)/);
});
