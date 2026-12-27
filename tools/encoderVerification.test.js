'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const VE = require('../web/vehicleEncoding.js');
const read = (file) => readFileSync(join(__dirname, '..', file), 'utf8');
const order = ['SavedClips', 'SentryClips', 'RecentClips'];
const includedGroups = [...order, 'OtherClips'];
const verifyByGroup = { SavedClips: 'full', SentryClips: 'full', RecentClips: 'quick', OtherClips: 'quick' };
const mixed = { outputMode: 'replace', verifyMode: 'full', includedGroups, verifyByGroup };
const warning = 'For groups set to Quick, the Encoder deletes the original after the lighter check. A damaged frame could go unnoticed.';

test('vehicle editor, saved banner and comparisons agree about legacy and mixed settings', async () => {
  for (const outputMode of ['replace', 'separate']) {
    const fresh = VE.defaults('/car', outputMode === 'replace');
    assert.equal(VE.verifyWords(fresh), 'Full');
    const legacy = { ...fresh, verifyMode: 'quick' };
    assert.equal(VE.verifyWords(legacy), outputMode === 'replace' ? 'Full' : 'Quick');
    assert.equal(VE.formFields(legacy).verifyByGroup.SentryClips, outputMode === 'replace' ? 'full' : 'quick');
    assert.equal(VE.verifyWarning({ ...mixed, outputMode }), outputMode === 'replace' ? warning : '');
  }
  assert.deepEqual(VE.formFields(mixed).verifyByGroup, verifyByGroup);
  assert.equal(VE.sameSettings(mixed, { ...mixed, verifyByGroup: { ...verifyByGroup, SavedClips: 'quick' } }), false);
  assert.equal(VE.sameSettings(mixed, { ...mixed, includedGroups: [...includedGroups].reverse() }), true);
  assert.match(VE.summary(mixed), /Saved clips · Full, Sentry clips · Full, Recent clips · Quick, Other folders · Quick/);
  assert.match(VE.describe({ config: mixed }, {}, []).find(([key]) => key === 'Verify')[1], /Recent clips · Quick/);
  const html = VE.verifyControls(mixed);
  assert.equal((html.match(/data-verify-group=/g) || []).length, 4);
  assert.doesNotMatch(html, /value="off"|role="alert"[^>]* hidden/);
  assert.ok(html.includes(warning));
  const fields = new Map(includedGroups.map((group) => [`verify-${group}`, verifyByGroup[group]]));
  const config = { ...mixed, ...VE.readVerification(fields, includedGroups) };
  for (const automatic of [true, false]) {
    let sent;
    await VE.save({ state: {}, folder: '/car', config, automatic, invoke: (name, payload) => { sent = { name, payload }; } });
    assert.equal(sent.name, automatic ? 'setAuto' : 'saveVehicle');
    assert.deepEqual(sent.payload.config, mixed);
  }
});

test('the automatic timing hint stays out of manual-only forms without hiding the Quick warning', () => {
  assert.match(VE.verifyControls(mixed), /automatic run/i);
  const manual = VE.verifyControls(mixed, 'input', { manualOnly: true });
  assert.doesNotMatch(manual, /automatic run/i);
  assert.ok(manual.includes(warning));
});

test('excluding a Quick group hides the warning and reselecting starts it at Full', () => {
  const select = { value: 'quick', dataset: { verifyGroup: 'RecentClips' }, closest: () => row };
  const row = {}, note = {};
  const form = { querySelectorAll: () => [select], querySelector: () => note };
  assert.deepEqual(VE.updateVerification(form, order, 'replace'), { RecentClips: 'quick' });
  assert.equal(note.hidden, false);
  VE.updateVerification(form, order, 'separate');
  assert.equal(note.hidden, true);
  VE.updateVerification(form, ['SavedClips'], 'replace');
  assert.deepEqual([row.hidden, note.hidden, select.value], [true, true, 'full']);
});

for (const [pack, folder, fn] of [
  ['aurora', 'aurora', 'buildConfig'], ['daylight', 'dl', 'configFrom'],
  ['flux', 'flux', 'configFor'], ['horizon', 'hz', 'config']
]) {
  test(`${pack} sends group checks and shows them on the job`, () => {
    const source = read(`examples/ui-packs/${pack}/web/${folder}/pages/encoder.js`);
    // Run the pack's actual payload builder with its page-local dependencies.
    const start = source.indexOf(`function ${fn}(`);
    assert.ok(start >= 0);
    const body = source.slice(start, source.indexOf('\n}', start) + 2);
    const snippet = pack === 'daylight' ? body : source.slice(start, source.indexOf('return cfg;', start)) + 'return cfg; }';
    const form = { ...mixed, mode: 'replace', codec: 'h265', profileId: 'balanced', profile: 'balanced',
      groups: pack === 'aurora' ? order : includedGroups, groupOrder: order, included: includedGroups };
    const root = () => '/car';
    const env = { window: { SentryVehicleEncoding: VE }, form, read() {}, readForm() {}, confirmed: true, multiDevice: () => false,
      GROUPS: pack === 'aurora' ? order.map((g) => [g]) : order, parallelConfig: () => ({}), devices: [],
      veh: () => ({}), footageRoot: root, footageOf: root, sourceOf: root, carRoot: root };
    const build = new Function(...Object.keys(env), `${snippet}\nreturn ${fn}`)(...Object.values(env));
    const sent = pack === 'daylight' ? build(form, {}) : build({});
    assert.deepEqual(sent.verifyByGroup, verifyByGroup);
    assert.equal(sent.verifyMode, 'full');
    assert.deepEqual(sent.includedGroups, includedGroups);
    assert.deepEqual(sent.groupOrder, order);
    assert.match(source, /SentryVehicleEncoding\.verifyWords\((snap\.config|cfg|s\.config)\)/);
    assert.match(source, /SentryVehicleEncoding\.verifyControls\(/);
  });
}

test('Studio confirms Quick replacement for Save for car, manual and automatic jobs and describes the job snapshot', async () => {
  const { createFootageConverterController } = await import('../src/renderer/scripts/features/footageConverter.js');
  const control = (extra = {}) => ({ heard: {}, addEventListener(type, fn) { this.heard[type] = fn; }, ...extra });
  const groups = includedGroups.map((g) => control({ dataset: { converterGroup: g }, checked: true }));
  const checks = includedGroups.map((g) => control({ dataset: { converterVerify: g }, value: 'full' }));
  const outputs = ['replace', 'separate'].map((mode) => control({ dataset: { converterOutput: mode }, checked: mode === 'replace' }));
  const elements = {
    converterSourcePath: control({ value: '/car' }), converterReplacementConfirmation: control({ checked: true }),
    converterAutoSave: control(), converterAutoEnabled: control(), converterStart: control(), converterSaveVehicle: control(),
    converterVerifyReplaceNote: control({ textContent: warning }), converterJobVerification: control()
  };
  const root = { querySelector: (sel) => elements[sel.slice(1)] || null, querySelectorAll: (sel) => ({
    '[data-converter-group]': groups, '[data-converter-verify]': checks, '[data-converter-output]': outputs
  })[sel] || [] };
  const ok = (value) => ({ ok: true, value });
  const sent = [];
  const api = {
    getConverterCapabilities: async () => ok({ replacement: 'available' }), getCurrentConverterJob: async () => ok(null),
    getConverterAuto: async () => ok({ settings: { configs: [] } }),
    saveConverterVehicle: async (config) => { sent.push(config); return ok({}); },
    setConverterAuto: async (s) => { sent.push(s.config); return ok({ settings: { configs: [s.config] } }); },
    startConverter: async (c) => { sent.push(c); return ok({ jobId: 'demo' }); }
  };
  const asked = [];
  const c = createFootageConverterController({ root, api, storage: null, autoPollMs: 0, confirm: (text) => { asked.push(text); return true; } });
  await c.init();
  try {
    assert.equal(elements.converterVerifyReplaceNote.hidden, true);
    checks[2].value = checks[3].value = 'quick';
    checks[2].heard.change();
    assert.equal(elements.converterVerifyReplaceNote.hidden, false);
    await elements.converterSaveVehicle.heard.click();
    assert.equal(asked.length, 1);
    elements.converterAutoEnabled.checked = true;
    elements.converterAutoEnabled.heard.change();
    await elements.converterAutoSave.heard.click();
    await new Promise(setImmediate);
    await elements.converterStart.heard.click();
    assert.equal(sent.length, 3);
    for (const payload of sent) {
      assert.deepEqual(payload.verifyByGroup, verifyByGroup);
      assert.equal(payload.verifyMode, 'full');
    }
    assert.equal(asked.length, 3);
    assert.ok(asked.every((text) => text.includes(warning)));
    assert.match(elements.converterJobVerification.textContent, /SavedClips · Full.*RecentClips · Quick.*Other folders · Quick/);
    checks[2].value = 'full';
    checks[2].heard.change();
    assert.match(elements.converterJobVerification.textContent, /RecentClips · Quick/);
  } finally { c.destroy(); }
  for (const file of ['encoder.html', 'index.html']) {
    const page = read('src/renderer/' + file);
    assert.ok(page.includes(warning));
    for (const g of includedGroups) assert.match(page, new RegExp(`data-converter-verify="${g}"`));
    assert.doesNotMatch(page, /value="off" data-i18n="ui.converter.verifyOff"/);
  }
});
