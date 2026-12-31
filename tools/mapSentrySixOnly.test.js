'use strict';

// One map, as in the other Sentry Six apps: the Sentry Six map server. A provider saved by an
// earlier build (OpenFreeMap, Google Satellite) shows it too. When its style does not load, the
// map shows the style's plain background with the routes on top, and no other server is asked;
// a tile that fails is not that.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const SERVER = 'https://tiles.sentryusb.com';
globalThis.window = { MapProviders: require('../src/shared/mapProviders.js'), electronAPI: { getSetting: async () => undefined, setSetting: async () => {} } };
// (ui/ is not marked as ES modules for Node: the module and what it imports run from a copy that is)
const fs = require('node:fs');
const os = require('node:os');
function load() {
  const from = path.join(__dirname, '../src/renderer/scripts');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'map-fallback-'));
  fs.writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}');
  for (const f of ['ui/mapStyles.js']) {
    fs.mkdirSync(path.dirname(path.join(dir, f)), { recursive: true });
    fs.copyFileSync(path.join(from, f), path.join(dir, f));
  }
  test.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return import(pathToFileURL(path.join(dir, 'ui/mapStyles.js')).href);
}

function fakeMap() {
  const handlers = {};
  const styles = [];
  return {
    styles,
    on: (name, fn) => { (handlers[name] ||= []).push(fn); },
    emit: (name, e) => (handlers[name] || []).forEach((fn) => fn(e)),
    setStyle: (style) => styles.push(style),
    getStyle: () => ({ layers: [] }),
  };
}
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
const quiet = (fn) => { const warn = console.warn; console.warn = () => {}; try { fn(); } finally { console.warn = warn; } };

test('the Sentry Six map only; its background when the server does not answer', async () => {
  const m = await load();
  const map = fakeMap();
  m.attachMapStyle(map);
  await settle();
  assert.equal(m.getEffectiveProviderId(), 'sentry-six');
  assert.equal(map.styles.at(-1), `${SERVER}/assets/styles/colorful/style.json`);
  // a tile that fails, or the app's own layers, change nothing
  quiet(() => map.emit('error', { sourceId: 'versatiles-shortbread', error: { url: `${SERVER}/tiles/osm/3/2/1` } }));
  quiet(() => map.emit('error', { sourceId: 'sx-route', error: { message: 'x' } }));
  assert.equal(m.isMapOffline(), false);
  assert.equal(map.styles.length, 1);
  // the style does not load: its background, light or dark, and no other map server
  quiet(() => map.emit('error', { error: { message: 'Failed to fetch', url: `${SERVER}/assets/styles/colorful/style.json` } }));
  assert.equal(m.isMapOffline(), true);
  const bg = map.styles.at(-1);
  assert.equal(typeof bg, 'object');
  assert.deepEqual(JSON.parse(JSON.stringify(bg.layers)), [{ id: 'background', type: 'background', paint: { 'background-color': '#f8f4f0' } }]);
  window._mapDarkMode = true;
  m.refreshMapStyles();
  assert.equal(map.styles.at(-1).layers[0].paint['background-color'], '#141c21');
  for (const st of map.styles) assert.ok(typeof st === 'object' || String(st).startsWith(SERVER), String(st));
  m.detachMapStyle(map);
  // a captive portal answering the style with a page: an error with no address, before any
  // style loaded (a fresh session: the module's own copy)
  const fresh = await load();
  window._mapDarkMode = false;
  const portal = fakeMap();
  fresh.attachMapStyle(portal);
  await settle();
  assert.equal(fresh.isMapOffline(), false);
  quiet(() => portal.emit('error', { error: { message: 'Unexpected token < in JSON' } }));
  assert.equal(fresh.isMapOffline(), true);
  assert.equal(typeof portal.styles.at(-1), 'object', 'its background too');
  // once a style has loaded, an error with no address is not the server
  const later = await load();
  const ok = fakeMap();
  later.attachMapStyle(ok);
  await settle();
  ok.emit('style.load');
  quiet(() => ok.emit('error', { error: { message: 'image missing' } }));
  assert.equal(later.isMapOffline(), false);
  fresh.detachMapStyle(portal);
  later.detachMapStyle(ok);
});

test('the Viewer reads its map choices before any map exists', async () => {
  const m = await load();
  const keys = [];
  const read = window.electronAPI.getSetting;
  const dark = window._mapDarkMode;
  try {
    window._mapDarkMode = false;
    window.electronAPI.getSetting = async (key) => { keys.push(key); return key === 'mapDarkMode'; };
    await m.loadMapChoices();
    assert.equal(m.getMapLabelsEnabled(), false);
    assert.equal(window._mapDarkMode, true);
    const map = fakeMap();
    m.attachMapStyle(map);
    await settle();
    assert.deepEqual(keys, [window.MapProviders.LABELS_SETTING_KEY, 'mapDarkMode']);
    assert.deepEqual(map.styles, [`${SERVER}/assets/styles/sentry-dark/style.json`]);
    m.detachMapStyle(map);
  } finally {
    window.electronAPI.getSetting = read;
    window._mapDarkMode = dark;
  }
});

test('a provider saved by an earlier build resolves to the Sentry Six map', () => {
  const P = window.MapProviders;
  for (const old of ['openfreemap', 'google-satellite', 'google', 'osm', undefined]) assert.equal(P.getProvider(old).id, 'sentry-six', String(old));
  assert.deepEqual(Object.keys(P.PROVIDERS), ['sentry-six']);
});

test('a non-JSON response after a previous style loaded installs the local background', async () => {
  const m = await load();
  const map = fakeMap();
  window._mapDarkMode = false;
  m.attachMapStyle(map);
  map.emit('style.load'); // the empty style supplied to the Map constructor
  await settle();
  map.emit('style.load'); // the requested light style
  window._mapDarkMode = true;
  m.refreshMapStyles();
  assert.equal(typeof map.styles.at(-1), 'string');
  quiet(() => map.emit('error', { error: { message: 'Unexpected token < in JSON' } }));
  assert.equal(m.isMapOffline(), true);
  assert.equal(map.styles.at(-1).layers[0].paint['background-color'], '#141c21');
  m.detachMapStyle(map);
  window._mapDarkMode = false;
});
