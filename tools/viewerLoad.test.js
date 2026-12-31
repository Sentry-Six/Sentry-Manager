'use strict';

// What opening the Viewer asks for (src/renderer/script.js, src/shared, the web shim and
// web/viewerMap.js): the day a link names first, each folder listed once and four at a time,
// clips' lengths in one request, and the map library only for a map that is needed.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const root = path.join(__dirname, '..');
const read = (p) => fs.readFileSync(path.join(root, p), 'utf8').replace(/\r\n/g, '\n');
const load = (p) => import(pathToFileURL(path.join(root, p)).href);
const asUrl = (text) => `data:text/javascript;base64,${Buffer.from(text).toString('base64')}`;

// a function of a page script as text (those scripts need a page to load whole)
function source(file, name) {
  const found = new RegExp(`^( *)(?:export )?((?:async )?function ${name}\\([\\s\\S]*?\\n)\\1\\}\\n`, 'm').exec(read(file));
  assert.ok(found, `${name} in ${file}`);
  return `${found[2]}}\n`;
}
const run = (text, scope) => new Function(...Object.keys(scope), text)(...Object.values(scope));

test('a link opens its own day first, once; no link opens the newest', () => {
  const firstDay = (search) => run(`let linkDayGiven = false;\n${source('web/electronApiShim.js', 'daysToTry')}${source('web/electronApiShim.js', 'firstDay')}return firstDay;`, { params: new URLSearchParams(search) });
  const listed = ['2026-12-18', '2026-12-13', '2026-12-12'];
  const none = () => false;
  const byDate = firstDay('date=2026-12-12');
  assert.equal(byDate([], none), null);
  assert.equal(byDate(listed, none), '2026-12-12');
  assert.equal(byDate(listed, none), null, 'a later read, after a delete, opens as without a link');
  assert.equal(firstDay('date=2026-12-11')(listed, none), null, 'a day that is not listed');
  assert.equal(firstDay('date=2026-12-12&at=2026-12-13_00-10-00~5')(listed, none), '2026-12-13', 'after midnight');
  assert.equal(firstDay('embed=viewer')(listed, none), null);
  assert.match(read('src/renderer/script.js'), /firstDay\?\.\(sortedDates, [^\n]+\) \|\| sortedDates\[0\];/);
});

// gatherFilesForDateElectron over a library of made-up folders
async function gather(dateData, readDir, during = () => {}) {
  const { createAsyncLimiter } = await load('src/shared/asyncLifecycle.mjs');
  const page = run(`${source('src/renderer/script.js', 'gatherFilesForDateElectron')}return { gather: gatherFilesForDateElectron, pickAnother() { dayLoadSeq += 1; } };`, {
    dayLoadSeq: 1, createAsyncLimiter, console: { warn() {} }, extractDateFromFilename: () => 'Unknown',
    folderStructure: { root: { name: 'TeslaCam' }, dateHandles: new Map([['2026-12-12', dateData]]) },
    window: { electronAPI: { readDir: (p, only) => { during(page); return readDir(p, only); } } }
  });
  return page.gather('2026-12-12');
}
const file = (dir, name) => ({ name, path: `${dir}/${name}`, isFile: true, isDirectory: false });

test('a day\'s folders are read four at a time and listed in the same order', async () => {
  const events = (tag) => new Map(Array.from({ length: 7 }, (_, i) => [`E${i}`, { path: `/${tag}/E${i}` }]));
  let now = 0;
  let most = 0;
  const asked = [];
  const files = await gather({ recent: { path: '/Recent', isFlat: true }, sentry: events('S'), saved: events('V') }, async (p, only) => {
    asked.push([p, only]);
    now += 1;
    most = Math.max(most, now);
    // (the later ones answer sooner)
    await new Promise((r) => { setTimeout(r, 20 - asked.length); });
    now -= 1;
    if (p === '/S/E3') throw new Error('gone');
    if (p === '/Recent') return [file(p, '2026-12-11_10-00-00-front.mp4'), file(p, '2026-12-12_10-00-00-front.mp4'), file(p, '2026-12-12_10-00-00.txt')];
    return [file(p, 'event.json'), file(p, 'a-front.mp4')];
  });
  assert.equal(most, 4);
  assert.deepEqual(asked[0], ['/Recent', { day: '2026-12-12' }]);
  assert.equal(asked.length, 15);
  const want = ['TeslaCam/RecentClips/2026-12-12_10-00-00-front.mp4'];
  for (const tag of ['SentryClips', 'SavedClips']) {
    for (let i = 0; i < 7; i += 1) if (tag !== 'SentryClips' || i !== 3) want.push(`TeslaCam/${tag}/E${i}/event.json`, `TeslaCam/${tag}/E${i}/a-front.mp4`);
  }
  assert.deepEqual(files.map((f) => f.webkitRelativePath), want);
});

test('a day given up for another lists no more folders', async () => {
  let asked = 0;
  const sentry = new Map(Array.from({ length: 30 }, (_, i) => [`E${i}`, { path: `/S/E${i}` }]));
  await gather({ recent: { path: '/Recent/2026-12-12' }, sentry, saved: new Map() }, async (p, only) => {
    asked += 1;
    assert.equal(only, undefined);
    return [];
  }, (page) => { if (asked === 5) page.pickAnother(); });
  assert.ok(asked < 12, `${asked} folders`);
});

test('one read of a source lists its root once; an empty answer is asked for again', async () => {
  const { discoverGmcSource } = await load('src/shared/dashcamSourceDiscovery.mjs');
  const listedOnce = run(`${source('src/renderer/script.js', 'listedOnce')}return listedOnce;`, {});
  const asked = [];
  let empty = false;
  const adapter = { name: (n) => n.name, list: async (n) => { asked.push(n.path); return empty ? [] : [{ name: 'RecentClips', path: '/T/RecentClips', kind: 'directory', isDirectory: true }]; } };
  const node = { name: 'T', path: '/T', kind: 'directory' };
  const one = listedOnce(adapter);
  await one.list(node);
  assert.equal(await discoverGmcSource(node, one), null);
  await one.list(node);
  assert.deepEqual(asked, ['/T']);
  await listedOnce(adapter).list(node);
  assert.equal(asked.length, 2, 'the next read lists again');
  empty = true;
  const two = listedOnce(adapter);
  await two.list(node);
  await two.list(node);
  assert.equal(asked.length, 4);
});

test('clip lengths come from the server in one go, and only the rest are probed', async () => {
  const { primeSegmentDurations, resolveSegmentDurations } = await load('src/shared/playbackTiming.mjs');
  const { createBoundedLru } = await load('src/shared/asyncLifecycle.mjs');
  const groups = ['a', 'b', 'c', 'd', 'e'];
  const lengths = async (ask, options = {}) => {
    const cache = createBoundedLru(100);
    const asked = [];
    const probed = [];
    const getCacheKey = (g) => `path:${g}`;
    const all = { getCacheKey, cache, ...options };
    await primeSegmentDurations(groups, { ...all, getPath: (g) => g, ask: async (p) => { asked.push(p); return ask(p); } });
    const out = await resolveSegmentDurations(groups, { ...all, profileId: 'tesla', probe: async (g) => { probed.push(g); return 9; } });
    return { asked, probed, out };
  };
  const some = await lengths((p) => p.map((x) => (x === 'c' ? null : x === 'd' ? 0 : 59.5)));
  assert.deepEqual(some, { asked: [groups], probed: ['c', 'd'], out: [59.5, 59.5, 9, 9, 59.5] });
  // a server without the answer: every clip as before, asked for once
  const old = await lengths(() => null, { batch: 2 });
  assert.deepEqual([old.asked.length, old.probed], [1, groups]);
  const parts = await lengths((p) => p.map(() => 60), { batch: 2 });
  assert.deepEqual([parts.asked, parts.probed], [[['a', 'b'], ['c', 'd'], ['e']], []]);
  // another day picked meanwhile
  const gone = new AbortController();
  await assert.rejects(lengths((p) => { gone.abort(); return p.map(() => 60); }, { signal: gone.signal }), { name: 'AbortError' });
});

test('the map: its library only when needed, and one line for all the clips that arrive', async () => {
  // nothing the Viewer starts with imports MapLibre
  assert.doesNotMatch(read('src/renderer/scripts/ui/mapGl.js'), /^import /m);

  globalThis.self = globalThis;
  globalThis.libLoads = 0;
  globalThis.MapProviders = { DEFAULT_PROVIDER_ID: 'street', DEFAULT_LABELS_ENABLED: true, LABELS_SETTING_KEY: 'labels', RASTER_SOURCE_ID: 'raster', getProvider: () => ({ id: 'street' }), getStyle: () => ({}), isLayerVisible: () => true };
  globalThis.fetch = async () => ({ ok: true, json: async () => ({}) });
  const fake = () => {
    const kids = {};
    return {
      style: {}, dataset: {}, classList: { add() {}, remove() {}, toggle() {} }, setAttribute() {}, remove() {}, appendChild() {}, addEventListener() {},
      querySelector(sel) { kids[sel] ||= fake(); return kids[sel]; }
    };
  };
  globalThis.document = { getElementById: () => ({}), createElement: fake };
  const lib = asUrl(`globalThis.libLoads += 1;
    export class LngLatBounds { extend() {} }
    export class AttributionControl {}
    export class Map {
      constructor() { this.style = { _loaded: true }; this.sources = {}; this.layers = {}; this.did = { add: 0, set: 0, fit: 0 }; this.scrollZoom = {}; this.touchZoomRotate = { disableRotation() {} }; globalThis.madeMap = this; }
      on() {} once() {} addControl() {} setStyle() {} remove() {}
      getStyle() { return { layers: [] }; }
      getContainer() { return { clientWidth: 300, clientHeight: 200, querySelector: () => null }; }
      getBearing() { return 0; }
      fitBounds() { this.did.fit += 1; }
      getSource(id) { return this.sources[id]; }
      addSource(id, s) { this.did.add += 1; const kept = { data: s.data, setData: (d) => { this.did.set += 1; kept.data = d; } }; this.sources[id] = kept; }
      removeSource(id) { delete this.sources[id]; }
      getLayer(id) { return this.layers[id]; }
      addLayer(l) { this.layers[l.id] = l; }
      removeLayer(id) { delete this.layers[id]; }
    }`);
  const gl = asUrl(read('src/renderer/scripts/ui/mapGl.js').replace("'../../vendor/maplibre/maplibre-gl.mjs'", `'${lib}'`));
  const page = read('web/viewerMap.js')
    .replace("import '/shared/mapProviders.js';", '')
    .replace("'/web/scrub.js'", `'${asUrl('export const timeAfter = () => null;')}'`)
    .replace("'/studio/scripts/ui/mapGl.js'", `'${gl}'`)
    .replace('REDRAW_MS = 700', 'REDRAW_MS = 40');
  const { createViewerMap } = await import(asUrl(page));
  const wait = (ms) => new Promise((r) => { setTimeout(r, ms); });

  const box = createViewerMap(fake(), { places: false });
  box.addRoute('clip-000', [{ lat: 0, lon: 0 }]);
  await wait(20);
  assert.equal(globalThis.libLoads, 0, 'a clip without GPS');

  const clip = (n) => [{ lat: 40 + n / 1000, lon: -80, pilot: n % 3 }, { lat: 40.0005 + n / 1000, lon: -80, pilot: n % 3 }];
  const key = (n) => `clip-${String(n).padStart(3, '0')}`;
  box.addRoute(key(1), clip(1));
  for (let i = 0; i < 200 && !globalThis.madeMap?.did.add; i += 1) await wait(5);
  const map = globalThis.madeMap;
  assert.equal(globalThis.libLoads, 1);
  assert.equal(map.did.add, 1, 'the first line at once');
  for (let n = 100; n > 1; n -= 1) box.addRoute(key(n), clip(n));
  await wait(120);
  assert.equal(map.did.add, 1);
  assert.ok(map.did.set >= 1 && map.did.set <= 3, `${map.did.set} drawings`);
  const line = map.sources['sx-route'].data.features;
  const points = line.flatMap((f, i) => f.geometry.coordinates.slice(i ? 1 : 0)).map((c) => c[1]);
  assert.deepEqual(points, Array.from({ length: 100 }, (_, i) => clip(i + 1).map((p) => p.lat)).flat());

  // another hour chosen while a drawing waits: the old line does not come back
  box.addRoute(key(101), clip(101));
  box.clearRoute();
  assert.equal(map.getSource('sx-route'), undefined);
  await wait(80);
  assert.equal(map.getSource('sx-route'), undefined);
  box.addRoute(key(1), clip(1));
  box.addRoute(key(2), clip(2));
  const { set } = map.did;
  box.destroy();
  await wait(80);
  assert.equal(map.did.set, set, 'nothing is drawn after the page is left');
});
