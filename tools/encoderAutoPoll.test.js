'use strict';

// The Encoder page's automatic-conversion poll stops while the page is put
// away (setVisible(false)) and, shown again, reads the status at once and
// polls again; a host that never calls setVisible keeps polling as before.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const load = () => import(pathToFileURL(path.join(__dirname, '../src/renderer/scripts/features/footageConverter.js')).href);
// a page with none of the Encoder's elements: only the poll is looked at
const emptyRoot = { querySelector: () => null, querySelectorAll: () => [], getElementById: () => null };
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function fakeApi() {
  const calls = { auto: 0 };
  const api = new Proxy({
    getConverterAuto: async () => { calls.auto += 1; return { ok: true, value: {} }; },
  }, {
    get(target, key) {
      if (key in target) return target[key];
      if (key === 'then' || typeof key !== 'string' || key.startsWith('on')) return undefined;
      return async () => ({ ok: true, value: {} });
    },
  });
  return { api, calls };
}

test('the poll stops while put away and starts again when shown', async () => {
  const { createFootageConverterController } = await load();
  const { api, calls } = fakeApi();
  const c = createFootageConverterController({ api, root: emptyRoot, storage: null, autoPollMs: 20 });
  await c.init();
  try {
    await sleep(70);
    assert.ok(calls.auto >= 2, `polled while shown (${calls.auto})`);
    c.setVisible(false);
    const paused = calls.auto;
    await sleep(80);
    assert.equal(calls.auto, paused, 'no poll while put away');
    c.setVisible(true);
    assert.equal(calls.auto, paused + 1, 'shown again: read at once');
    await sleep(70);
    assert.ok(calls.auto >= paused + 3, `polling again (${calls.auto - paused})`);
    // shown twice in a row: no second timer, no extra read
    const before = calls.auto;
    c.setVisible(true);
    assert.equal(calls.auto, before);
  } finally {
    c.destroy();
  }
  const stopped = calls.auto;
  await sleep(60);
  assert.equal(calls.auto, stopped, 'destroyed: no poll');
});

test('put away before the start: no poll until shown', async () => {
  const { createFootageConverterController } = await load();
  const { api, calls } = fakeApi();
  const c = createFootageConverterController({ api, root: emptyRoot, storage: null, autoPollMs: 20 });
  c.setVisible(false);
  await c.init();
  try {
    const first = calls.auto;
    await sleep(70);
    assert.equal(calls.auto, first, 'hidden from the start: no poll');
    c.setVisible(true);
    await sleep(70);
    assert.ok(calls.auto >= first + 3);
  } finally {
    c.destroy();
  }
});

test('switching cars discards the prior schedule draft and cannot remove the new car', async () => {
  const { createFootageConverterController } = await load();
  const control = value => Object.assign(new EventTarget(), { value, hidden: true });
  const source = control('/car-a'), enabled = control(''), save = control('');
  const choose = control('');
  const fields = { '#converterSourcePath': source, '#converterAutoEnabled': enabled, '#converterAutoSave': save, '#converterChooseSource': choose };
  const state = { settings: { enabled: true, configs: [{ sourceRoot: '/car-a' }, { sourceRoot: '/car-b' }] } };
  const writes = [];
  const { api } = fakeApi();
  api.getConverterAuto = async () => state;
  api.setConverterAuto = async change => { writes.push(change); return state; };
  const root = { ...emptyRoot, querySelector: key => fields[key] };
  const c = createFootageConverterController({ api, root, storage: null, autoPollMs: 0 });
  try {
    await c.init();
    assert.equal(enabled.checked, true);
    enabled.checked = false;
    enabled.dispatchEvent(new Event('change'));
    source.dispatchEvent(new Event('input'));
    assert.equal(save.hidden, false, 'same car keeps its draft');
    source.value = '/car-b';
    source.dispatchEvent(new Event('change'));
    assert.equal(enabled.checked, true, 'the new car shows its saved schedule');
    assert.equal(save.hidden, true);
    save.dispatchEvent(new Event('click'));
    assert.deepEqual(writes, []);
    let finish;
    api.setConverterAuto = change => { writes.push(change); return new Promise(resolve => { finish = resolve; }); };
    enabled.checked = false;
    enabled.dispatchEvent(new Event('change'));
    save.dispatchEvent(new Event('click'));
    assert.equal(writes[0].removeSource, '/car-b');
    source.value = '/car-a';
    source.dispatchEvent(new Event('change'));
    enabled.checked = false;
    enabled.dispatchEvent(new Event('change'));
    finish(state);
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(save.hidden, false, 'finishing the old save preserves the newer draft');
    assert.equal(enabled.checked, false);
    api.chooseConverterFolder = async () => '/car-b';
    choose.dispatchEvent(new Event('click'));
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(source.value, '/car-b');
    assert.equal(save.hidden, true, 'the folder picker also discards the old draft');
    assert.equal(enabled.checked, true);
  } finally { c.destroy(); }
});

test('an HTTP error from the converter bridge shows its numeric status', async () => {
  const { createFootageConverterController } = await load();
  const { api } = fakeApi();
  api.getConverterCapabilities = async () => ({ ok: false, error: { code: 'HTTP_ERROR', status: 503 } });
  const notices = [];
  const c = createFootageConverterController({ api, root: emptyRoot, storage: null, autoPollMs: 0, notify: text => notices.push(text) });
  try {
    await c.init();
    assert.match(notices[0], /answered 503/);
  } finally { c.destroy(); }
});
