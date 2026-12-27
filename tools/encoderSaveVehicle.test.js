'use strict';

// "Save for <vehicle>" on the Encoder page: the form's settings are kept for the vehicle, and the
// page opens with them.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');

const ok = (value) => ({ ok: true, value });
const control = (extra = {}) => ({ heard: {}, addEventListener(type, fn) { this.heard[type] = fn; }, ...extra });
const studio = () => import('../src/renderer/scripts/features/footageConverter.js');

async function page({ understood = true, answer = true, refused = null } = {}) {
  const { createFootageConverterController } = await studio();
  const elements = {
    converterSourcePath: control({ value: '/car' }), converterSaveVehicle: control({ hidden: true }), converterStart: control(),
    converterKeepOffTarget: control({ checked: true }), converterReplacementConfirmation: control({ checked: understood })
  };
  const lists = {
    '[data-converter-group]': [control({ dataset: { converterGroup: 'SentryClips' }, checked: true })],
    '[data-converter-output]': [control({ dataset: { converterOutput: 'replace' }, checked: true })]
  };
  const saved = [], asked = [], told = [];
  globalThis.sentrySourceLabel = (folder) => (folder === '/car' ? 'Blue' : null);
  const c = createFootageConverterController({
    root: { querySelector: (sel) => elements[sel.slice(1)] || null, querySelectorAll: (sel) => lists[sel] || [] },
    api: {
      getConverterCapabilities: async () => ok({ replacement: 'available' }), getCurrentConverterJob: async () => ok(null),
      saveConverterVehicle: async (config) => { if (refused) return { ok: false, error: { code: refused } }; saved.push(config); return ok({}); }
    },
    storage: null, autoPollMs: 0, notify: (text) => told.push(text), confirm: (text) => { asked.push(text); return answer; }
  });
  await c.init();
  return { button: elements.converterSaveVehicle, source: elements.converterSourcePath, saved, asked, told, close() { c.destroy(); delete globalThis.sentrySourceLabel; } };
}

test('the button names the vehicle and keeps its settings, asking about the originals first', async () => {
  const p = await page();
  try {
    assert.deepEqual([p.button.hidden, p.button.textContent], [false, 'Save for Blue']);
    await p.button.heard.click();
    assert.deepEqual([p.saved.length, p.saved[0].sourceRoot, p.saved[0].keepOffTarget, p.saved[0].outputMode], [1, '/car', true, 'replace']);
    assert.deepEqual([p.asked.length, p.told], [1, ['Encoding settings saved for Blue.']]);
    p.source.value = '/elsewhere';
    p.source.heard.input();
    assert.equal(p.button.hidden, true, 'no vehicle uses that folder');
  } finally { p.close(); }
});

test('nothing is saved when it is not agreed to, or refused by the server', async () => {
  for (const [options, asked] of [[{ understood: false }, 0], [{ answer: false }, 1], [{ refused: 'SOURCE_READ_ONLY' }, 1]]) {
    const p = await page(options);
    try {
      await p.button.heard.click();
      assert.deepEqual([p.saved.length, p.asked.length, p.told.length], [0, asked, 1], JSON.stringify(options));
      assert.doesNotMatch(p.told[0], /saved for/);
    } finally { p.close(); }
  }
});

test('the page opens with the saved settings, never over what was chosen meanwhile or a running job', async () => {
  const src = readFileSync(join(__dirname, '../web/electronApiShim.js'), 'utf8');
  const code = src.slice(src.indexOf('    let savedLib = null;'), src.indexOf("    window.addEventListener('sentry:converter-saved'"));
  for (const [open, touch, busy, loaded] of [[true, null, false, 1], [false, null, false, 0], [true, 'pointerdown', false, 0], [true, 'keydown', false, 0], [true, null, true, 0], [true, 'other', false, 0]]) {
    let loads = 0;
    const heard = {}, input = { value: '/car', closest: () => ({}) };
    heard.other = () => { input.value = '/other'; };
    const document = {
      createElement: () => ({}), head: { append: (script) => script.onload() },
      getElementById: () => ({ querySelector: () => ({ click: () => { loads += 1; } }) })
    };
    // (chosen while the server still answers)
    const window = { addEventListener: (type, fn) => { heard[type] = fn; }, SentryVehicleEncoding: { encoderLine: async () => { if (touch) heard[touch](); } } };
    const showSaved = new Function('document', 'window', 'vehicles', 'footageOf', 'sourceInput', 'busy', `${code}\nreturn showSaved;`)(
      document, window, [{ name: 'Blue' }], () => '/car', () => input, async () => busy);
    await showSaved('/car', open);
    assert.equal(loads, loaded, JSON.stringify({ open, touch, busy }));
  }
});

test('Save for car keeps the GPU rows for the selected vehicle', async (t) => {
  const { createFootageConverterController } = await studio();
  const encoders = { h265: 'hevc', av1: 'av1' };
  const gpus = (...ids) => ok({ devices: ids.map((id) => ({ id, kind: 'gpu', name: id, encoders })), defaultDevice: 'a' });
  const config = (concurrency, lanes) => ({ sourceRoot: '/car', codec: 'h265', profileId: 'balanced', outputMode: 'separate', destinationRoot: '/out', includedGroups: ['SentryClips'], concurrency, lanes });
  const both = [{ device: 'a', concurrency: 1 }, { device: 'b', concurrency: 2 }];
  async function withPage(check, { running = false } = {}) {
    const heard = {};
    globalThis.addEventListener = (type, fn) => { heard[type] = fn; };
    const ownerDocument = { createElement: () => element() };
    const element = () => control({
      ownerDocument, children: [], attributes: {}, textContent: '', append(...nodes) { this.children.push(...nodes); },
      replaceChildren(...nodes) { this.children = nodes; }, setAttribute(key, value) { this.attributes[key] = value; }
    });
    const elements = {
      converterLanes: element(), converterSaveVehicle: control(), converterConcurrency: control({ value: '5' }),
      converterSourcePath: control({ value: '/car' }), converterDestinationPath: control({ value: '' })
    };
    const groups = [control({ dataset: { converterGroup: 'SentryClips' } })];
    let saved;
    const codecs = ['h265', 'av1'].map((converterCodec) => control({ dataset: { converterCodec } }));
    let answer;
    const devices = new Promise((resolve) => { answer = resolve; });
    const job = { id: 'job', revision: 1, state: running ? 'encoding' : 'completed', createdAt: 1, updatedAt: 2, items: [],
      config: running ? config(3, both) : config(5, [{ device: 'a', concurrency: 5 }]) };
    let finishEdit;
    const editing = new Promise((resolve) => { finishEdit = resolve; });
    const c = createFootageConverterController({
      root: { querySelector: (sel) => elements[sel.slice(1)] || null, querySelectorAll: (sel) => ({ '[data-converter-group]': groups, '[data-converter-codec]': codecs })[sel] || [] },
      api: {
        getConverterDevices: () => devices, getConverterCapabilities: async () => ok({}), getCurrentConverterJob: async () => ok(job),
        setConverterLanes: () => editing,
        saveConverterVehicle: async (sent) => { saved = sent; return ok({}); }
      },
      storage: null, autoPollMs: 0
    });
    try {
      await c.init();
      heard['sentry:converter-load']({ detail: { config: config(3, both) } });
      await check({
        elements, codecs, refresh: c.refreshDevices,
        increase: (id) => {
          const row = elements.converterLanes.children.find((el) => el.attributes['data-device'] === id);
          row.children[1].children.find((el) => el.attributes['data-step'] === '1').heard.click();
        },
        found: async (list = gpus('a', 'b')) => { answer(list); await new Promise(setImmediate); },
        save: async () => {
          saved = null;
          await elements.converterSaveVehicle.heard.click();
          assert.equal(saved.sourceRoot, elements.converterSourcePath.value);
          return { concurrency: saved.concurrency, lanes: saved.lanes };
        }
      });
    } finally { finishEdit(ok(null)); c.destroy(); delete globalThis.addEventListener; }
  }
  await t.test('devices answer after the settings', async () => {
    for (const [list, change, before, after] of [
      [gpus('a', 'b'), null, { concurrency: 3, lanes: both }, { concurrency: 3, lanes: both }],
      [gpus('a'), null, { concurrency: 3, lanes: both }, { concurrency: 3, lanes: undefined }],
      [gpus('a', 'b'), (e) => { e.converterConcurrency.value = '4'; }, { concurrency: 4, lanes: undefined }, { concurrency: 3, lanes: both }],
      [gpus('a', 'b'), (_e, codecs) => { codecs[0].checked = false; codecs[1].checked = true; }, { concurrency: 3, lanes: undefined }, { concurrency: 3, lanes: both }]
    ]) {
      await withPage(async ({ elements, codecs, save, found }) => {
        change?.(elements, codecs);
        assert.deepEqual(await save(), before);
        await found(list);
        assert.deepEqual(await save(), after);
      });
    }
  });
  await t.test('switching cars discards hidden assignments before and after devices answer', () => withPage(async ({ elements, save, found }) => {
    elements.converterSourcePath.value = '/other';
    elements.converterSourcePath.heard.input();
    assert.deepEqual(await save(), { concurrency: 3, lanes: undefined });
    await found();
    assert.equal((await save()).lanes, undefined);
  }));
  for (const kind of ['loaded', 'edited', 'being edited during a job']) {
    await t.test(`refresh keeps GPU rows ${kind}`, () => withPage(async ({ increase, save, found, refresh }) => {
      await found();
      const edit = kind !== 'loaded';
      if (edit) increase('b');
      const expected = edit ? { concurrency: 4, lanes: [both[0], { device: 'b', concurrency: 3 }] } : { concurrency: 3, lanes: both };
      assert.deepEqual(await save(), expected);
      await refresh();
      assert.deepEqual(await save(), expected);
    }, { running: kind === 'being edited during a job' }));
  }
});
