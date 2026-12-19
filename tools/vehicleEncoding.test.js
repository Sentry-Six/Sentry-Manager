'use strict';

// Encoding per vehicle: settings left behind by a folder no vehicle uses are
// listed, and can be removed.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { unusedFolders, remove, errorText } = require('../web/vehicleEncoding.js');

const CARS = [{ id: 'a', root: '/footage/tesla', studioRoot: '/footage/tesla/TeslaCam' }];
const state = (configs, saved = []) => ({ settings: { enabled: configs.length > 0, intervalMinutes: 60, window: null, configs: configs.map((sourceRoot) => ({ sourceRoot })) }, saved: saved.map((sourceRoot) => ({ sourceRoot })) });

test('only the folders no vehicle uses are listed', () => {
  const folders = (s) => unusedFolders(s, CARS).map((e) => [e.config.sourceRoot, e.automatic]);
  assert.deepEqual(folders(state(['/footage/car', '/footage/tesla/TeslaCam'], ['/footage/tesla2', '/footage/tesla'])), [['/footage/car', true], ['/footage/tesla2', false]]);
  assert.deepEqual(folders(null), []);
});

test('removing one turns its automatic conversion off, then forgets it', async () => {
  const sent = [];
  const invoke = async (name, payload) => { sent.push([name, payload]); return 'new state'; };
  assert.equal(await remove({ state: state(['/footage/car', '/footage/tesla/TeslaCam']), folder: '/footage/car', invoke }), 'new state');
  assert.deepEqual(sent.map(([n]) => n), ['setAuto', 'forgetVehicle']);
  assert.equal(sent[0][1].removeSource, '/footage/car');
  assert.equal(sent[0][1].enabled, true, 'the other vehicle stays automatic');
  assert.deepEqual(sent[1][1], { forgetSource: '/footage/car' });
  sent.length = 0;
  await remove({ state: state([], ['/footage/car']), folder: '/footage/car', invoke });
  assert.deepEqual(sent.map(([n]) => n), ['forgetVehicle']);
});

test('the schedule and the settings of a vehicle are told apart', () => {
  const { sameSettings, scheduleChanged } = require('../web/vehicleEncoding.js');
  const car = { sourceRoot: '/a', destinationRoot: null, codec: 'h265', profileId: 'balanced', outputMode: 'replace', includedGroups: ['RecentClips', 'SavedClips'], verifyMode: 'quick', lanes: [{ device: 'x', concurrency: 1 }, { device: 'cpu', concurrency: 2 }], concurrency: 3, nodesOff: ['node:1'] };
  assert.equal(sameSettings(car, { ...car, nodesOff: undefined, concurrency: undefined, lanes: [...car.lanes].reverse(), includedGroups: ['SavedClips', 'RecentClips'] }), true);
  for (const other of [{ codec: 'av1' }, { outputMode: 'separate' }, { lanes: [car.lanes[0]] }, { keepOffTarget: true }]) assert.equal(sameSettings(car, { ...car, ...other }), false);
  assert.equal(sameSettings({ ...car, profileId: 'smallest', lanes: undefined }, { ...car, profileId: 'smallest', concurrency: undefined }), true);
  const s = { intervalMinutes: 60, window: { startHour: 1, endHour: 5 }, holdManual: true, keepRunning: false };
  assert.equal(scheduleChanged(s, { ...s, window: { endHour: 5, startHour: 1 } }), false);
  for (const other of [{ intervalMinutes: 180 }, { window: null }, { window: { follow: 'off-peak' } }, { holdManual: false }, { keepRunning: true }]) assert.equal(scheduleChanged(s, { ...s, ...other }), true);
});

test('a read-only folder is said in words', () => {
  assert.match(errorText({ code: 'SOURCE_READ_ONLY' }), /read-only/);
});

// ---------- the page, on a form of plain values ----------
test('removing leftover settings asks in its own words and keeps what was typed in an open editor', async () => {
  const fs = require('node:fs');
  const path = require('node:path');
  const fields = { codec: 'av1', profileId: 'custom', bitrate: '12', outputMode: 'separate', destinationRoot: '/output/New', verifyMode: 'full', group: ['SentryClips'], concurrency: '3', automatic: 'on', intervalMinutes: '720', window: 'hours', startHour: '2', endHour: '5' };
  const form = { dataset: { veForm: 'a' }, addEventListener() {}, querySelector: () => null, querySelectorAll: () => [], scrollIntoView() {} };
  const heard = {};
  const el = {
    ownerDocument: { getElementById: () => ({}) }, innerHTML: '', contains: () => true,
    addEventListener: (type, fn) => { heard[type] = fn; },
    querySelector(sel) { return sel === '[data-ve-form]' && this.innerHTML.includes('data-ve-form=') ? form : null; }
  };
  const press = (dataset) => { const b = { dataset, hasAttribute: () => false, closest: () => null }; return heard.click({ target: { closest: () => b } }); };
  const was = { fetch: globalThis.fetch, FormData: globalThis.FormData };
  globalThis.fetch = async () => ({ ok: true, json: async () => ({ vehicles: [{ ...CARS[0], name: 'Car' }] }) });
  globalThis.FormData = class { get(k) { return fields[k] ?? null; } getAll(k) { return fields[k] || []; } has(k) { return k in fields; } };
  try {
    const asked = [];
    const before = state(['/footage/car']);
    const view = require('../web/vehicleEncoding.js').mount(el, {
      scope: { invoke: async (name) => (name === 'getAuto' ? before : name === 'forgetVehicle' ? state([]) : {}), check() {} },
      confirm: async (text, words) => { asked.push(words); return true; }
    });
    await view.ready;
    assert.match(el.innerHTML, /data-ve-unused="\/footage\/car"/);
    await press({ veEdit: 'a' });
    assert.match(el.innerHTML, /value="60" selected/);
    await press({ veUnused: '/footage/car' });
    assert.deepEqual(asked, [{ title: 'Remove these settings?', ok: 'Remove' }]);
    assert.doesNotMatch(el.innerHTML, /data-ve-unused/);
    for (const kept of [/value="av1" checked/, /value="custom" selected/, /value="12"/, /value="\/output\/New"/, /value="720" selected/, /value="hours" selected/, /name="startHour">.*?value="2" selected/, /name="endHour">.*?value="5" selected/]) assert.match(el.innerHTML, kept);
  } finally { Object.assign(globalThis, was); }
  // every interface uses the title and button it is given, and keeps its own for replacing
  for (const f of ['web/app.js', ...['aurora/web/aurora/pages/vehicles', 'daylight/web/dl/pages/vehicles', 'flux/web/flux/pages/vehicles', 'horizon/web/hz/pages/vehicles', 'sentry/web/s6/pages/settings'].map((x) => `examples/ui-packs/${x}.js`)]) {
    const src = fs.readFileSync(path.join(__dirname, '..', f), 'utf8');
    assert.match(src, /confirm: \(text, \{ title = 'Replace originals\?', ok = 'Replace originals' \} = \{\}\) =>/, f);
  }
});
