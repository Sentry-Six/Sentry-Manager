'use strict';
// The Map page (web/eventMap.js), the Viewer map's place search (web/viewerMap.js)
// and Settings > Places (web/placesSettings.js): they say what they left out, and a
// saved place is searched with its own radius.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const read = (f) => fs.readFileSync(path.join(__dirname, '..', f), 'utf8');
const asUrl = (text) => `data:text/javascript;base64,${Buffer.from(text).toString('base64')}`;

/** An element that takes anything, remembers its listeners and has one child per selector. */
function fake() {
  const kids = {};
  const on = {};
  return {
    on, style: {}, dataset: {}, innerHTML: '', textContent: '', hidden: false, disabled: false,
    classList: { add() {}, remove() {}, toggle() {} },
    setAttribute() {}, remove() {}, appendChild() {}, insertAdjacentHTML() {},
    addEventListener(type, f) { on[type] = f; },
    querySelector(sel) { kids[sel] ||= fake(); return kids[sel]; }
  };
}
const until = async (ok, what) => {
  for (let i = 0; i < 200; i += 1) {
    if (ok()) return;
    await new Promise((r) => { setImmediate(r); });
  }
  assert.fail(`never: ${what}`);
};

test('the Map page says how many events are not loaded, and Show older loads them', async () => {
  const ev = (n) => ({ startKey: `2026-03-${n}_10-00-00`, lat: 1, lon: 2, category: 'Sentry', place: null, reason: null, street: null, city: null });
  const asked = [];
  let more = true;
  globalThis.document = { getElementById: () => ({}) };
  globalThis.fetch = async (url) => {
    if (!url.includes('/event-map')) return { ok: true, json: async () => ({ places: [] }) };
    asked.push(url);
    if (url.includes('before=')) return { ok: true, json: async () => ({ events: [ev('01')], withoutPosition: 199 }) };
    return { ok: true, json: async () => ({ events: [ev('03'), ev('02')], withoutPosition: 998, ...(more ? { total: 1200, older: 200, next: '2026-03-02_10-00-00' } : {}) }) };
  };
  const map = asUrl('export const createViewerMap = () => ({ setPins() {}, destroy() {} });');
  const { createEventMapPage } = await import(asUrl(read('web/eventMap.js').replace("'/web/viewerMap.js'", `'${map}'`).replace("'/web/eventWords.js'", `'${asUrl(read('web/eventWords.js'))}'`)));
  const el = fake();
  createEventMapPage(el, { vehicleId: 'v1' });
  const sum = el.querySelector('[data-sum]');
  const older = el.querySelector('[data-older]');
  await until(() => sum.textContent, 'the first page');
  assert.equal(sum.textContent, '2 events with a position (998 without one), from the newest 1,000 of 1,200 events');
  assert.equal(older.hidden, false);
  await el.on.click({ target: { closest: (s) => (s === '[data-older]' ? older : null) } });
  assert.equal(sum.textContent, '3 events with a position (1197 without one)');
  assert.equal(older.hidden, true);
  assert.equal(asked.at(-1), '/api/vehicles/v1/event-map?before=2026-03-02_10-00-00');
  // a car with fewer events: the line as before
  more = false;
  const small = fake();
  createEventMapPage(small, { vehicleId: 'v1' });
  await until(() => small.querySelector('[data-sum]').textContent, 'the only page');
  assert.equal(small.querySelector('[data-sum]').textContent, '2 events with a position (998 without one)');
  assert.equal(small.querySelector('[data-older]').hidden, true);
});

test('a saved place is searched with its own radius, a tapped spot within 150 m', async () => {
  const asked = [];
  const mapOn = {};
  globalThis.self = globalThis;
  globalThis.MapProviders = { DEFAULT_PROVIDER_ID: 'street', DEFAULT_LABELS_ENABLED: true, LABELS_SETTING_KEY: 'labels', RASTER_SOURCE_ID: 'raster', getProvider: () => ({ id: 'street' }), getStyle: () => ({}), isLayerVisible: () => true };
  globalThis.testMap = { on(type, f) { mapOn[type] = f; }, scrollZoom: {}, setStyle() {}, getStyle: () => ({ layers: [] }) };
  globalThis.document = { getElementById: () => ({}), createElement: fake };
  const places = [{ name: 'Work', lat: 10, lon: 20, radius: 600 }, { name: 'Home', lat: 11, lon: 21 }];
  let placesRead = false;
  globalThis.fetch = async (url) => {
    if (url.includes('/near')) asked.push(new URL(url, 'http://x').searchParams.get('radius'));
    return { ok: true, json: async () => { if (url === '/api/places') placesRead = true; return { places, results: [], radius: 1 }; } };
  };
  const gl = asUrl(`export const createMap = () => globalThis.testMap;
    export const htmlMarker = () => ({ remove() {} });
    export const centreOn = () => {};
    export const drawRoute = null, boundsOf = null, fitTo = null, toLngLat = null, toRasterZoom = null, setOverlay = null;`);
  const page = read('web/viewerMap.js')
    .replace("import '/shared/mapProviders.js';", '')
    .replace("'/web/scrub.js'", `'${asUrl('export const timeAfter = () => null;')}'`)
    .replace("'/studio/scripts/ui/mapGl.js'", `'${gl}'`);
  const { createViewerMap } = await import(asUrl(page));
  const box = fake();
  createViewerMap(box, { always: true, onPlaceClip() {} }).setMarks([]);
  await until(() => placesRead && mapOn.click, 'the map');
  await new Promise((r) => { setImmediate(r); });
  const pin = () => box.querySelector('[data-vm="place"]').on.click();
  for (const place of ['0', '1']) {
    pin();
    box.querySelector('.vm-hint').on.click({ target: { closest: () => ({ dataset: { place } }) } });
  }
  pin();
  mapOn.click({ lngLat: { lat: 10, lng: 20 } });
  assert.deepEqual(asked, ['600', '200', '150']);
});

test('Settings > Places says when a busy car\'s events were cut', () => {
  const src = read('web/placesSettings.js');
  const spanText = new Function(`${src.match(/export (function spanText[\s\S]*?\n})/)[1]}; return spanText;`)();
  assert.equal(spanText({ days: 90 }), 'of the last 90 days');
  assert.match(spanText({ cut: 1500, since: '2026-11-20' }), /the newest 1,500 of a car with more, .*since 2026-11-20/);
});
