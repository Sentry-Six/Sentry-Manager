'use strict';

// Changing only the automatic schedule, in every interface: it is sent without any vehicle's
// settings, so none is changed and none is switched on or off.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const SentryVehicleEncoding = require('../web/vehicleEncoding.js');

const ROOT = path.join(__dirname, '..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8').replace(/\r\n/g, '\n');
/** The code of a file between two marks (the first kept, the second not). */
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}
const car = (sourceRoot, extra = {}) => ({
  sourceRoot, destinationRoot: null, codec: 'av1', profileId: 'quality', qualityLevel: 'high', outputMode: 'replace', includedGroups: ['SentryClips'],
  groupOrder: ['SentryClips', 'SavedClips', 'RecentClips'], replacementConfirmed: true, verifyMode: 'full', concurrency: 3, ...extra
});
const settings = (...configs) => ({ enabled: configs.length > 0, intervalMinutes: 60, window: null, holdManual: false, keepRunning: false, openAtLogin: false, configs });

for (const [name, file, call, ask, config] of [
  ['flux', 'examples/ui-packs/flux/web/flux/pages/encoder.js', 'invoke', 'confirmDialog', 'configFor'],
  ['horizon', 'examples/ui-packs/horizon/web/hz/pages/encoder.js', 'call', 'ask', 'config']
]) {
  const submit = async ({ on, interval, configs, above, useForm = false, refused = false }) => {
    const code = between(read(file), '      f.onsubmit = async (e) => {', "      $('#");
    const sent = [];
    let asked = 0;
    const told = [];
    const f = { on: { checked: on }, interval: { value: String(interval) }, wmode: { value: 'none' }, hold: {}, keep: { checked: false }, querySelector: () => null };
    const s = settings(...configs);
    const run = async (_button, fn) => fn();
    new Function('f', 's', 'mine', 'src', 'veh', 'window', 'auto', call, ask, config, 'busy', 'act', 'unwrap', 'must', 'toast', 'drawAuto', 'esc', 'h', code)(
      f, s, s.configs.find((c) => c.sourceRoot === '/a'), '/a', { name: 'Car' }, { SentryVehicleEncoding }, null,
      async (_name, body) => { sent.push(body); return {}; }, async () => { asked += 1; return useForm; }, () => { if (above instanceof Error) throw above; return above; }, run, run, (x) => x, (x) => x, (text) => told.push(text), () => {}, String, String);
    await f.onsubmit({ preventDefault() {} });
    assert.equal(sent.length, refused ? 0 : 1);
    return { body: sent[0], asked, told };
  };
  test(`${name}: a new schedule leaves the vehicle's own settings`, async () => {
    const same = await submit({ on: true, interval: 180, configs: [car('/a')], above: car('/a') });
    assert.deepEqual([same.body.enabled, same.body.intervalMinutes, 'config' in same.body, same.asked], [true, 180, false, 0]);
    const other = car('/a', { codec: 'h265' });
    const kept = await submit({ on: true, interval: 180, configs: [car('/a')], above: other });
    assert.deepEqual(['config' in kept.body, kept.asked], [false, 1]);
    const chosen = await submit({ on: true, interval: 180, configs: [car('/a')], above: other, useForm: true });
    assert.equal(chosen.body.config, other);
    // the schedule as it was: the settings above are what is saved
    const form = await submit({ on: true, interval: 60, configs: [car('/a')], above: other });
    assert.deepEqual([form.body.config, form.asked], [other, 0]);
  });
  test(`${name}: a new schedule is saved while the form above is incomplete`, async () => {
    const above = new Error('Choose at least one clip group.');
    const { body, asked } = await submit({ on: true, interval: 180, configs: [car('/a')], above });
    assert.deepEqual([body.enabled, body.intervalMinutes, 'config' in body, 'removeSource' in body, asked], [true, 180, false, false, 0]);
    // the schedule as it was, or a vehicle not automatic yet: the form is needed
    for (const [interval, root] of [[60, '/a'], [180, '/b']]) {
      const { told } = await submit({ on: true, interval, configs: [car(root)], above, refused: true });
      assert.deepEqual(told, [above.message]);
    }
  });
  test(`${name}: from a vehicle that is not automatic, the others' schedule is saved`, async () => {
    const { body } = await submit({ on: false, interval: 180, configs: [car('/b')], above: car('/a') });
    assert.deepEqual([body.enabled, body.intervalMinutes, 'config' in body, 'removeSource' in body], [true, 180, false, false]);
  });
}

function daylightEditor() {
  const code = between(read('examples/ui-packs/daylight/web/dl/pages/encoder.js'), '  async function saveAuto(turnOn, btn) {', '\n  draw();\n');
  const save = async ({ turnOn, configs, fields, above = { concurrency: 3 }, use = true }) => {
    const sent = [];
    const FormDataOf = class { get(k) { return fields[k] ?? null; } getAll(k) { return fields[k] || []; } };
    await new Function('auto', 'view', 'vehicle', 'FormData', 'invoke', 'footageOf', 'vehicleForRoot', 'canReplace', 'GROUPS', 'configFrom', 'confirmDialog', 'busy', 'toast', 'draw', 'describe', 'esc', 'info', 'window', 'parallelConfig',
      `${code}\nreturn saveAuto(${turnOn}, null);`)(
      { settings: settings(...configs) }, { querySelector: () => ({}) }, () => ({ id: 'a', name: 'Car', root: '/a' }), FormDataOf,
      async (_name, body) => { sent.push(body); return { settings: settings(...configs) }; }, (v) => v.root, () => null, () => true, ['RecentClips', 'SavedClips', 'SentryClips'],
      () => 'the form', async () => use, async (_b, fn) => fn(), () => {}, () => {}, String, String, { devices: [] }, { SentryVehicleEncoding }, () => above);
    return sent;
  };
  const fields = { interval: '180', window: 'any', codec: 'av1', profile: 'quality', mode: 'replace', group: ['SentryClips'] };
  return { save, fields };
}

test('daylight: a verification edit keeps the tested lanes without sending server metadata', async () => {
  const { save, fields } = daylightEditor();
  const lanes = [{ device: 'cpu', concurrency: 3 }];
  const mine = car('/a', { lanes, deviceSettingsSource: 'test', nodesOff: ['node:x'] });
  const [edit] = await save({ turnOn: true, configs: [mine], fields: { ...fields, 'verify-SentryClips': 'quick' }, use: false });
  assert.deepEqual(edit.config, car('/a', { lanes, verifyByGroup: { SentryClips: 'quick' } }));
  const [changed] = await save({ turnOn: true, configs: [mine], fields, above: { concurrency: 2 } });
  assert.deepEqual(changed.config, car('/a', { concurrency: 2 }));
});

test('daylight: saving Full replaces a legacy separate-copy off setting', async () => {
  const { save, fields } = daylightEditor();
  const mine = car('/a', { outputMode: 'separate', destinationRoot: '/out', replacementConfirmed: false, verifyMode: 'off' });
  const [edit] = await save({ turnOn: true, configs: [mine], fields: { ...fields, mode: 'separate', 'verify-SentryClips': 'full' } });
  assert.deepEqual(edit.config, { ...mine, verifyMode: 'full', verifyByGroup: { SentryClips: 'full' } });
});

test('daylight: the schedule goes without settings, unless the settings were changed too', async () => {
  const { save, fields } = daylightEditor();
  let sent = await save({ turnOn: true, configs: [car('/a')], fields });
  assert.deepEqual([sent.length, sent[0].enabled, sent[0].intervalMinutes, 'config' in sent[0]], [1, true, 180, false]);
  // a setting changed: only that one changes, the vehicle's level, check, order and clips at once stay
  sent = await save({ turnOn: true, configs: [car('/a')], fields: { ...fields, codec: 'h265' } });
  assert.deepEqual(sent[0].config, { ...car('/a'), codec: 'h265', verifyByGroup: { SentryClips: 'full' } });
  sent = await save({ turnOn: true, configs: [car('/a')], fields: { ...fields, quality: 'small', 'verify-SentryClips': 'quick' } });
  assert.deepEqual(sent[0].config, { ...car('/a'), qualityLevel: 'small', verifyByGroup: { SentryClips: 'quick' } });
  const mixed = car('/a', { includedGroups: ['SentryClips', 'OtherClips'], verifyByGroup: { SentryClips: 'full', OtherClips: 'quick' } });
  const edits = { ...fields, group: mixed.includedGroups, 'verify-OtherClips': 'quick' };
  sent = await save({ turnOn: true, configs: [mixed], fields: edits });
  assert.equal('config' in sent[0], false);
  sent = await save({ turnOn: true, configs: [mixed], fields: { ...edits, 'verify-OtherClips': 'full' } });
  assert.deepEqual(sent[0].config.verifyByGroup, { SentryClips: 'full', OtherClips: 'full' });
  // a custom bitrate and a folder of its own are kept, and Smallest too
  const { qualityLevel, ...noLevel } = car('/a', { outputMode: 'separate', destinationRoot: '/out/mine', replacementConfirmed: false, networkMode: 'auto' });
  for (const size of [{ profileId: 'custom', bitrateKbps: 4000 }, { codec: 'h265', profileId: 'smallest' }]) {
    const mine = { ...noLevel, ...size };
    const shown = { ...fields, codec: mine.codec, profile: mine.profileId, mode: 'separate' };
    sent = await save({ turnOn: true, configs: [mine], fields: shown });
    assert.deepEqual([sent.length, 'config' in sent[0]], [1, false], mine.profileId);
    sent = await save({ turnOn: true, configs: [mine], fields: { ...shown, group: ['RecentClips', 'SentryClips'] } });
    assert.deepEqual(sent[0].config, { ...mine, includedGroups: ['RecentClips', 'SentryClips'], verifyByGroup: { SentryClips: 'full', RecentClips: 'full' } });
  }
  // a vehicle that is not automatic yet goes by the form
  sent = await save({ turnOn: true, configs: [], fields });
  assert.equal(sent[0].config, 'the form');
  // only the clips at once differ: the owner is asked, and everything else stays the vehicle's own
  const above = { concurrency: 4, lanes: [{ device: 'cpu', concurrency: 4 }] };
  const own = car('/a', { lanes: [{ device: 'cpu', concurrency: 3 }], nodesOff: ['node:x'] });
  sent = await save({ turnOn: true, configs: [own], fields, above });
  assert.deepEqual(sent[0].config, { ...car('/a'), ...above });
  sent = await save({ turnOn: true, configs: [own], fields, above, use: false });
  assert.deepEqual([sent.length, 'config' in sent[0]], [1, false]);
  // the vehicle shown is not automatic, or is turned off: the other one is not sent again
  sent = await save({ turnOn: false, configs: [car('/b')], fields });
  assert.deepEqual([sent.length, sent[0].enabled, 'config' in sent[0], 'removeSource' in sent[0]], [1, true, false, false]);
  sent = await save({ turnOn: false, configs: [car('/a'), car('/b')], fields });
  assert.deepEqual([sent.length, sent[0].removeSource, 'config' in sent[0]], [1, '/a', false]);
});

test('aurora: every schedule choice is saved at once, without settings', () => {
  const src = read('examples/ui-packs/aurora/web/aurora/pages/encoder.js');
  const code = between(src, "      if (t.id === 'a-win' &&", "      if (t.id === 'b-h265'");
  const payload = between(src, '    function autoPayload(', '    async function setAuto(');
  for (const id of ['a-win', 'a-int', 'a-from', 'a-to', 'a-hold', 'a-keep']) {
    const sent = [];
    const controls = { '#a-win': { value: 'offpeak' }, '#a-int': { value: '180' } };
    new Function('t', 'auto', 'setAuto', '$', 'body', 'drawAuto', `${payload}\n(() => { ${code} })();`)(
      { id }, { settings: settings(car('/a')) }, (body) => sent.push(body), (sel) => controls[sel] || null, null, () => {});
    assert.equal(sent.length, 1, id);
    assert.deepEqual([sent[0].enabled, sent[0].intervalMinutes, sent[0].window, 'config' in sent[0], 'removeSource' in sent[0]], [true, 180, { follow: 'off-peak' }, false, false]);
  }
});

test('aurora: Turn off takes every vehicle out of automatic conversion, and stops at an error', async () => {
  const src = read('examples/ui-packs/aurora/web/aurora/pages/encoder.js');
  const code = between(src, "      const offBtn = t.closest('#a-off');", "      if (t.closest('#a-check'))");
  const payload = between(src, '    function autoPayload(', '    async function setAuto(');
  const press = async (answer) => {
    const sent = [];
    const told = [];
    const button = { disabled: false };
    const run = new Function('t', 'auto', 'invoke', 'toast', 'explain', 'drawAuto', '$', 'body', `${payload}\nreturn (async () => { ${code} })();`);
    await run({ closest: (sel) => (sel === '#a-off' ? button : null) }, { settings: settings(car('/a'), car('/b')) },
      async (name, body) => { sent.push([name, body]); return answer(sent.length); }, (text) => told.push(text), (e) => e.code, () => {}, () => null, null);
    return { sent, told, button };
  };
  const done = await press(() => ({ ok: true, value: { settings: settings() } }));
  assert.deepEqual(done.sent.map(([name, b]) => [name, b.enabled, b.removeSource, 'config' in b]), [['setAuto', false, '/a', false], ['setAuto', false, '/b', false]]);
  assert.deepEqual([done.told, done.button.disabled], [['Automatic conversion is off.'], true]);
  const failed = await press(() => ({ ok: false, error: { code: 'EIO' } }));
  assert.deepEqual([failed.sent.length, failed.told], [1, ['EIO']]);
});

test('the original page: a schedule control sends the schedule only', async () => {
  const { createFootageConverterController } = await import(pathToFileURL(path.join(ROOT, 'src/renderer/scripts/features/footageConverter.js')).href);
  const control = (extra) => ({ heard: {}, addEventListener(type, fn) { this.heard[type] = fn; }, ...extra });
  const els = { '#converterAutoSave': control({}), '#converterSourcePath': control({ value: '/a' }), '#converterAutoEnabled': control({ checked: false }), '#converterAutoInterval': control({ value: '60' }) };
  const root = { querySelector: (sel) => els[sel] || null, querySelectorAll: () => [], getElementById: () => null };
  const sent = [];
  let configs = [car('/a')];
  const api = new Proxy({
    getConverterAuto: async () => ({ ok: true, value: { settings: settings(...configs) } }),
    setConverterAuto: async (s) => { sent.push(s); return { ok: true, value: { settings: settings(...configs) } }; }
  }, {
    get(target, key) {
      if (key in target) return target[key];
      if (key === 'then' || typeof key !== 'string' || key.startsWith('on')) return undefined;
      return async () => ({ ok: true, value: {} });
    }
  });
  for (const list of [[car('/a')], [car('/b')]]) {
    configs = list;
    sent.length = 0;
    const c = createFootageConverterController({ api, root, storage: null, autoPollMs: 0 });
    await c.init();
    try {
      // (the box may still show another source's)
      els['#converterAutoEnabled'].checked = list[0].sourceRoot !== '/a';
      els['#converterAutoInterval'].value = '180';
      els['#converterAutoInterval'].heard.change();
      assert.equal(sent.length, 0, 'edits wait for Save schedule');
      await els['#converterAutoSave'].heard.click();
      await new Promise(setImmediate);
      assert.equal(sent.length, 1);
      assert.deepEqual([sent[0].enabled, sent[0].intervalMinutes, 'config' in sent[0], 'removeSource' in sent[0]], [true, 180, false, false]);
    } finally { c.destroy(); }
  }
});
