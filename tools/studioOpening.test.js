'use strict';

// The built-in Viewer opens what a link asks for at once, not the day's newest item first
// (src/renderer/script.js, web/electronApiShim.js), and the built-in Encoder stops following the
// live conversion while it is put away (footageConverter.js).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const vm = require('node:vm');

const ROOT = path.join(__dirname, '..');
const read = (p) => fs.readFileSync(path.join(ROOT, p), 'utf8').replace(/\r\n/g, '\n');
const SCRIPT = read('src/renderer/script.js');
const SHIM = read('web/electronApiShim.js');
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}
const settle = () => new Promise((done) => setTimeout(done, 5));

// ---------- the Viewer ----------
const EVENT = { key: 'saved:e', tag: 'SavedClips', eventId: 'e', sortEpoch: 9 };
const DRIVE = { key: 'recent:d', tag: 'RecentClips', sortEpoch: 1 };
function day(items, { metaRead = new Set() } = {}) {
  const t = { opened: [], told: 0, late: null, state: { collection: { active: null } }, selection: { selectedGroupId: null } };
  Object.assign(t, new Function('library', 'state', 'selection', 'eventMetaByKey', 'selectDayCollection', 'pause', 'window', 'setTimeout', `
    let libraryGeneration = 1;
    ${between(SCRIPT, 'function latestItem() {', '// Process files for a single date')}
    return { open: openLatestAtItsEvent, another() { libraryGeneration += 1; } };`)(
    { dayCollections: new Map(items.map((c) => [c.key, c])) }, t.state, t.selection, metaRead, (key) => { t.opened.push(key); t.state.collection.active = { key }; }, () => {},
    { dispatchEvent() { t.told++; } }, (fn, ms) => { assert.equal(ms, 1000); t.late = fn; }));
  return t;
}
const assets = new Map([['SavedClips/e', { jsonFile: {} }]]);

test('an event waits for its event.json, for a second at most', async () => {
  let done;
  const t = day([DRIVE, EVENT]);
  t.open(new Promise((resolve) => { done = resolve; }), assets);
  await settle();
  assert.deepEqual(t.opened, []);
  done();
  await settle();
  assert.deepEqual([t.opened, t.told], [['saved:e'], 1]);
  const slow = day([EVENT]);
  slow.open(new Promise(() => {}), assets);
  slow.late();
  await settle();
  assert.deepEqual(slow.opened, ['saved:e']);
  const bad = day([EVENT]);
  bad.open(Promise.reject(new Error('unreadable')), assets);
  await settle();
  assert.deepEqual(bad.opened, ['saved:e']);
});

test('what is picked during that second stays, and a day of drives opens at once', async () => {
  for (const pick of [(t) => { t.state.collection.active = { key: 'other' }; }, (t) => { t.selection.selectedGroupId = 'g'; }, (t) => t.another()]) {
    const t = day([EVENT]);
    t.open(new Promise(() => {}), assets);
    pick(t);
    t.late();
    await settle();
    assert.deepEqual(t.opened, []);
  }
  const drives = day([DRIVE]);
  drives.open(new Promise(() => {}), assets);
  assert.deepEqual(drives.opened, ['recent:d']);
  const noJson = day([EVENT]);
  noJson.open(new Promise(() => {}), new Map());
  assert.deepEqual(noJson.opened, ['saved:e']);
});

test('the moment a link names is opened by the day that has it, once', () => {
  const page = (search, has) => {
    const asked = [];
    const window = { sentryViewer: { seekTo: (clip, sec) => { asked.push([clip, sec]); return has(); } } };
    const open = new Function('location', 'window', `${between(SCRIPT, 'let wantMoment = ', 'const hoursReady = ')} return openLinkedMoment;`)({ search }, window);
    return { open, asked };
  };
  let there = false;
  const p = page('?date=2026-12-12&at=2026-12-12_10-00-00~20', () => there);
  assert.equal(p.open(), false, 'not of this day: the next one is tried');
  there = true;
  assert.equal(p.open(), true);
  assert.deepEqual(p.asked[1], ['2026-12-12_10-00-00', 17]);
  assert.equal(p.open(), false, 'a later day does not go back to it');
  assert.equal(p.asked.length, 2);
  assert.equal(page('?date=2026-12-12', () => true).open(), false);
  assert.match(SCRIPT, /if \(!openWanted\(\) && !openLinkedMoment\(\)\) openLatestAtItsEvent\(/);
  assert.match(SHIM, /if \(window\.sentryViewer\?\.momentOpened\?\.\(\)\) clearInterval\(seekAt\);/);
});

test('only a first look through a share that answers is called that', () => {
  const firstScan = new Function(`${between(SHIM, '  function firstScan(v) {', '  // The days that may hold')}; return firstScan;`)();
  const v = { inventory: null, scanning: true, share: { healthy: true } };
  assert.equal(firstScan(v), true);
  for (const x of [{ inventory: { recordings: 0 } }, { scanError: 'no' }, { share: { healthy: false } }, { share: null }]) assert.equal(firstScan({ ...v, ...x }), false, JSON.stringify(x));
  assert.equal(firstScan(null), false);
});

// ---------- the Encoder ----------
const load = () => import(pathToFileURL(path.join(ROOT, 'src/renderer/scripts/features/footageConverter.js')).href);
const emptyRoot = { querySelector: () => null, querySelectorAll: () => [], getElementById: () => null };
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const job = (id, revision, state = 'encoding') => ({ id, revision, state, items: [], counters: {} });

async function encoder(first) {
  const t = { current: first, subs: 0, unsubs: 0, asked: 0, send: null };
  const api = new Proxy({
    getCurrentConverterJob: async () => { t.asked++; return { ok: true, value: t.current }; },
    getConverterAuto: async () => ({ ok: true, value: {} }),
    onConverterProgress: (fn) => { t.subs++; t.send = fn; return () => { t.unsubs++; t.send = null; }; }
  }, {
    get(target, key) {
      if (key in target) return target[key];
      if (key === 'then' || typeof key !== 'string' || key.startsWith('on')) return undefined;
      return async () => ({ ok: true, value: {} });
    }
  });
  const { createFootageConverterController } = await load();
  t.c = createFootageConverterController({ api, root: emptyRoot, storage: null, autoPollMs: 0, awayMs: 20 });
  await t.c.init();
  t.c.setVisible(true);
  return t;
}

test('put away for longer the live conversion is not followed; shown again it is, with the job as it is now', async () => {
  const t = await encoder(job('a', 5));
  try {
    t.c.setVisible(false);
    t.c.setVisible(true);
    await sleep(50);
    assert.deepEqual([t.subs, t.unsubs, t.asked], [1, 0, 1], 'a quick look elsewhere changes nothing');
    t.c.setVisible(false);
    await sleep(50);
    assert.deepEqual([t.unsubs, t.send], [1, null]);
    t.current = job('a', 9, 'verifying');
    t.c.setVisible(true);
    await sleep(5);
    assert.deepEqual([t.subs, t.asked, t.c.snapshot.revision, t.c.snapshot.state], [2, 2, 9, 'verifying']);
  } finally { t.c.destroy(); }
});

test('another job, or none, since it was put away: the old one does not stay', async () => {
  for (const [now, id] of [[job('b', 1), 'b'], [null, undefined]]) {
    const t = await encoder(job('a', 50));
    try {
      t.c.setVisible(false);
      await sleep(50);
      t.current = now;
      t.c.setVisible(true);
      await sleep(5);
      assert.equal(t.c.snapshot?.id, id);
    } finally { t.c.destroy(); }
  }
});

test('put away before it started, it stops following too', async () => {
  const { createFootageConverterController } = await load();
  let unsubs = 0;
  const api = { onConverterProgress: () => () => { unsubs++; }, getConverterCapabilities: async () => ({ ok: true, value: {} }), getCurrentConverterJob: async () => ({ ok: true, value: null }) };
  const c = createFootageConverterController({ api, root: emptyRoot, storage: null, autoPollMs: 0, awayMs: 20 });
  c.setVisible(false);
  await c.init();
  try {
    await sleep(50);
    assert.equal(unsubs, 1);
  } finally { c.destroy(); }
});

test('the page subscribes once for each stream, so one unsubscribe ends the live updates', async () => {
  const calls = [];
  const streams = [];
  const noop = () => {};
  const el = () => ({ dataset: {}, style: {}, addEventListener: noop, append: noop, querySelector: () => null });
  const window = { addEventListener: noop, open: noop };
  const ctx = {
    window, console, location: { search: '', pathname: '/studio/encoder.html', href: '' }, top: { location: {} },
    fetch: async (url) => {
      const name = /\/invoke\/(\w+)$/.exec(url)?.[1];
      if (name) calls.push(name);
      return { ok: true, status: 200, json: async () => (name === 'getCurrent' ? { ok: true, value: { id: 'j', revision: 3 } } : {}) };
    },
    document: { documentElement: el(), addEventListener: noop, createElement: el, getElementById: () => null, querySelector: () => null, querySelectorAll: () => [], body: el() },
    crypto: { randomUUID: () => 'test-client' }, navigator: { userAgent: 'node' },
    URLSearchParams, AbortSignal, AbortController, setTimeout, clearTimeout,
    EventSource: function () {
      const on = {};
      const stream = { readyState: 1, addEventListener: (type, fn) => { (on[type] ||= []).push(fn); }, close: noop, hello: () => on.hello.forEach((fn) => fn()) };
      streams.push(stream);
      return stream;
    }
  };
  ctx.self = ctx.globalThis = ctx;
  vm.runInNewContext(SHIM, ctx);
  const api = window.electronAPI;
  const got = [];
  const since = async () => { await settle(); return calls.splice(0); };
  await since();
  const off = api.onConverterProgress((p) => got.push(p.revision));
  assert.deepEqual(await since(), [], 'the stream is not greeted yet');
  streams[0].hello();
  assert.deepEqual(await since(), ['subscribeProgress']);
  off();
  assert.deepEqual(await since(), ['unsubscribeProgress']);
  api.onConverterProgress((p) => got.push(p.revision));
  assert.deepEqual(await since(), ['subscribeProgress']);
  assert.deepEqual(got, []);
  // a reconnect: a new stream on the server, and what was missed
  streams[0].hello();
  assert.deepEqual(await since(), ['subscribeProgress', 'getCurrent']);
  assert.deepEqual(got, [3]);
});
