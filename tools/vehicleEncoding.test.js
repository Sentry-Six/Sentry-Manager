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

test('saving an editor left open keeps what was changed in the Encoder meanwhile', async (t) => {
  const was = { fetch: globalThis.fetch, FormData: globalThis.FormData };
  t.after(() => Object.assign(globalThis, was));
  const folder = '/footage/tesla/TeslaCam';
  const car = (more) => ({ sourceRoot: folder, destinationRoot: '/output/a', codec: 'h265', profileId: 'balanced', outputMode: 'separate', includedGroups: ['SavedClips'], verifyMode: 'quick', ...more });
  const auto = (settings, config) => ({ settings: { enabled: true, intervalMinutes: 60, window: null, ...settings, configs: [car(config)] }, saved: [] });
  const old = auto({}, { lanes: [{ device: 'gpu', concurrency: 2 }, { device: 'cpu', concurrency: 1 }], concurrency: 3 });
  const fresh = auto({ intervalMinutes: 180, window: { startHour: 1, endHour: 6 }, holdManual: true, keepRunning: true }, { lanes: [{ device: 'cpu', concurrency: 4 }], concurrency: 4 });
  async function saved(changed, current = fresh) {
    // what the form opens with, then what is changed in it
    let fields = { codec: 'h265', profileId: 'balanced', outputMode: 'separate', destinationRoot: '/output/a', verifyMode: 'quick', 'verify-SavedClips': 'quick', group: ['SavedClips'], concurrency: '3', automatic: 'on', intervalMinutes: '60', window: 'any', startHour: '1', endHour: '6' };
    const heard = {};
    const form = { dataset: { veForm: 'a' }, addEventListener: (type, fn) => { form[type] = fn; }, querySelector: () => ({}), querySelectorAll: () => [], scrollIntoView() {} };
    const el = {
      ownerDocument: { getElementById: () => ({}) }, innerHTML: '', contains: () => true, addEventListener: (type, fn) => { heard[type] = fn; },
      querySelector(sel) { return sel === '[data-ve-form]' && this.innerHTML.includes('data-ve-form=') ? form : null; }
    };
    globalThis.fetch = async () => ({ ok: true, json: async () => ({ vehicles: [{ ...CARS[0], name: 'Car' }] }) });
    globalThis.FormData = class { get(k) { return fields[k] ?? null; } getAll(k) { return fields[k] || []; } has(k) { return k in fields; } };
    let now = old;
    const sent = {};
    const view = require('../web/vehicleEncoding.js').mount(el, {
      scope: { invoke: async (name, payload) => { if (payload) sent[name] = payload; return name === 'getAuto' || payload ? now : {}; }, check() {} }
    });
    await view.ready;
    await heard.click({ target: { closest: () => ({ dataset: { veEdit: 'a' }, closest: () => null }) } });
    now = current;
    fields = { ...fields, ...changed };
    form.submit({ preventDefault() {} });
    for (let i = 0; i < 20; i++) await new Promise((r) => setImmediate(r));
    assert.doesNotMatch(el.innerHTML, /data-ve-form=/, 'saved and closed');
    return sent;
  }
  const { setAuto } = await saved({ verifyMode: 'full', 'verify-SavedClips': 'full' });
  assert.equal(setAuto.config.verifyMode, 'full');
  assert.deepEqual(setAuto.config.verifyByGroup, { SavedClips: 'full' });
  assert.deepEqual(setAuto.config.lanes, fresh.settings.configs[0].lanes);
  assert.deepEqual([setAuto.intervalMinutes, setAuto.window, setAuto.holdManual, setAuto.keepRunning], [180, { startHour: 1, endHour: 6 }, true, true]);
  // the hours changed in the form are saved; the interval beside them is the Encoder's
  const hours = (await saved({ window: 'hours', startHour: '2', endHour: '5' })).setAuto;
  assert.deepEqual([hours.intervalMinutes, hours.window], [180, { startHour: 2, endHour: 5 }]);
  // turned off for this vehicle: the others keep the schedule there is now
  const off = await saved({ automatic: null });
  assert.equal(off.setAuto.removeSource, folder);
  assert.deepEqual([off.setAuto.intervalMinutes, off.setAuto.window], [180, { startHour: 1, endHour: 6 }]);
  assert.deepEqual(off.saveVehicle.config.lanes, fresh.settings.configs[0].lanes);
  // Saving just the hours must not demote a folder to the old Quick setting,
  // bring back a dropped folder, or silently drop a newly selected one.
  const newer = auto({}, { ...fresh.settings.configs[0], verifyMode: 'full', codec: 'av1', deviceSettingsSource: 'test',
    includedGroups: ['SavedClips', 'OtherClips'], verifyByGroup: { SavedClips: 'full', OtherClips: 'quick' } });
  const untouched = (await saved({ intervalMinutes: '720' }, newer)).setAuto;
  assert.equal(untouched.intervalMinutes, 720);
  assert.equal(untouched.config.codec, 'av1');
  assert.deepEqual(untouched.config.includedGroups, ['SavedClips', 'OtherClips']);
  assert.deepEqual(untouched.config.verifyByGroup, { SavedClips: 'full', OtherClips: 'quick' });
  assert.equal('deviceSettingsSource' in untouched.config, false);
  const moved = auto({}, { ...newer.settings.configs[0], includedGroups: ['OtherClips'], verifyByGroup: { OtherClips: 'full' } });
  assert.deepEqual((await saved({ intervalMinutes: '720' }, moved)).setAuto.config.includedGroups, ['OtherClips']);
  const disabled = await saved({ codec: 'av1' }, { settings: { configs: [] }, saved: [fresh.settings.configs[0]] });
  assert.equal(disabled.setAuto, undefined, 'an edit to the codec must not re-enable automatic conversion');
  assert.equal(disabled.saveVehicle.config.codec, 'av1');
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

test('the devices of saved settings are named, a whole node by its default device', () => {
  const { devicesWords } = require('../web/vehicleEncoding.js');
  const words = (device, devices) => devicesWords({ profileId: 'balanced', lanes: [{ device, concurrency: 2 }] }, devices);
  const list = [
    { id: 'cpu', kind: 'cpu', name: 'CPU (software encoder)' }, { id: 'pci:0000:01:00.0', kind: 'dri', name: 'Arc A770' },
    { id: 'node:n1@pci:0000:02:00.0', kind: 'node', nodeId: 'n1', nodeName: 'Garage', name: 'Garage · CPU', isDefault: false },
    { id: 'node:n1@pci:0000:03:00.0', kind: 'node', nodeId: 'n1', nodeName: 'Garage', name: 'Garage · RTX 4070', isDefault: true, online: false }
  ];
  assert.equal(words('pci:0000:01:00.0', list), 'Arc A770: 2 at once');
  assert.equal(words('node:n1', list), 'Garage · RTX 4070: 2 at once');
  assert.equal(words('node:n1@pci:0000:09:00.0', list), 'Garage, a device not listed right now: 2 at once');
  assert.equal(words('node:n2', list), 'A node no longer paired (n2): 2 at once');
  assert.equal(words('pci:0000:c5:00.0', list), 'A GPU not found on this server right now (0000:c5:00.0): 2 at once');
  // a list that could not be read says nothing about the node
  assert.equal(words('node:n1@cpu', null), 'A node, its name not available right now (n1): 2 at once');
  assert.equal(words('pci:0000:c5:00.0', undefined), 'A GPU, its name not available right now (0000:c5:00.0): 2 at once');
  assert.equal(words('cpu', null), 'CPU: 2 at once');
});

test('a device list that could not be read is asked again a few times, and never replaces a good one', async (t) => {
  const was = { fetch: globalThis.fetch, setTimeout: globalThis.setTimeout, clearTimeout: globalThis.clearTimeout };
  t.after(() => Object.assign(globalThis, was));
  const settle = async () => { for (let i = 0; i < 20; i++) await new Promise((r) => setImmediate(r)); };
  const later = [];
  globalThis.setTimeout = (fn, ms) => { later.push({ fn, ms }); return later.length; };
  globalThis.clearTimeout = () => {};
  globalThis.fetch = async () => ({ ok: true, json: async () => ({ vehicles: [{ ...CARS[0], name: 'Car' }] }) });
  const config = { sourceRoot: '/footage/tesla/TeslaCam', codec: 'h265', profileId: 'balanced', outputMode: 'replace', includedGroups: ['SavedClips'], lanes: [{ device: 'node:n1', concurrency: 2 }] };
  const el = { ownerDocument: { getElementById: () => ({}) }, innerHTML: '', contains: () => true, addEventListener() {}, querySelector: () => null };
  let good = false;
  let asked = 0;
  const sent = [];
  const invoke = async (name) => {
    sent.push(name);
    if (name === 'getAuto') return { settings: { configs: [config] }, saved: [] };
    if (name !== 'devices') return {};
    asked += 1;
    if (!good) throw new Error('OPERATION_FAILED');
    return { devices: [{ id: 'node:n1@cpu', nodeId: 'n1', nodeName: 'Garage', name: 'Garage · CPU', isDefault: true }] };
  };
  const mount = () => require('../web/vehicleEncoding.js').mount(el, { scope: { invoke, check() {} } });
  const next = async () => { later.shift().fn(); await settle(); };
  let view = mount();
  await view.ready;
  assert.match(el.innerHTML, /name not available right now \(n1\)/);
  assert.equal(later.length, 1);
  await next();
  assert.equal(later.length, 1, 'once more');
  good = true;
  await next();
  assert.match(el.innerHTML, /Garage · CPU: 2 at once/);
  assert.equal(later.length, 0);
  // it fails again: the names stay
  good = false;
  await view.refresh();
  assert.match(el.innerHTML, /Garage · CPU: 2 at once/);
  // and it is not asked for ever, nor after the page was left
  asked = 0;
  while (later.length && asked < 20) await next();
  assert.equal(asked, 3);
  view = mount();
  await view.ready;
  view.destroy();
  asked = 0;
  while (later.length) await next();
  assert.ok(asked <= 1);
  assert.ok(sent.every((n) => ['getAuto', 'getCapabilities', 'devices'].includes(n)), 'the saved settings are not touched');
});
