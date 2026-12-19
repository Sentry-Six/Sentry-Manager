'use strict';

// "Use N at once" under Nodes: every interface's Encoder rows take the number
// once (the devices answer's atOnce), a row changed by hand afterwards stays.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const shared = require('../web/vehicleEncoding.js').withNodeCounts;
const studio = async () => (await import(pathToFileURL(path.join(__dirname, '../src/renderer/scripts/features/footageConverter.js')).href)).withNodeCounts;
const memory = () => { const m = new Map(); return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => { m.set(k, v); } }; };
const GPU = 'node:abcdefabcdef@pci:0000:01:00.0';
const CPU = 'node:abcdefabcdef@cpu';
const devices = (atOnce) => [{ id: 'cpu', kind: 'cpu' }, { id: GPU, kind: 'node', isDefault: true, ...(atOnce ? { atOnce } : {}) }, { id: CPU, kind: 'node', isDefault: false }];

test('the number set for a node is taken once, and a row set by hand afterwards stays', async () => {
  for (const take of [shared, await studio()]) {
    const storage = memory();
    const run = (lanes, set, o = {}) => take('x', lanes, devices(set), { storage, ...o });
    assert.equal(run({ cpu: 1, [GPU]: 2 }, null), null, 'nothing set');
    assert.deepEqual(run({ cpu: 1, [GPU]: 2 }, { count: 6, at: 10 }), { cpu: 1, [GPU]: 6 });
    assert.equal(run({ cpu: 1, [GPU]: 3 }, { count: 6, at: 10 }), null, 'changed by hand since');
    assert.deepEqual(run({ cpu: 1, [GPU]: 3 }, { count: 4, at: 20 }), { cpu: 1, [GPU]: 4 }, 'set again');
    assert.deepEqual(take('y', { [GPU]: 3 }, devices({ count: 4, at: 20 }), { storage }), { [GPU]: 4 }, 'each interface has its own rows');
  }
});

test('a row that is Off stays Off, and a whole-node row becomes its default device', async () => {
  for (const take of [shared, await studio()]) {
    const run = (lanes, o = {}) => take('x', lanes, devices({ count: 6, at: 10 }), { storage: memory(), ...o });
    assert.equal(run({ [GPU]: 0 }, { missing: true }), null);
    assert.equal(run(null), null);
    assert.deepEqual(run({}, { missing: true }), { [GPU]: 6 });
    assert.deepEqual(run({ 'node:abcdefabcdef': 2, cpu: 1 }), { [GPU]: 6, cpu: 1 });
    // a browser that keeps nothing: the rows are left alone
    assert.equal(take('x', { [GPU]: 2 }, devices({ count: 6, at: 10 }), { storage: { getItem() { throw new Error('no'); } } }), null);
  }
});

test('the original page: an ended job does not bring back a node row older than the number set since', async () => {
  const { createFootageConverterController } = await import(pathToFileURL(path.join(__dirname, '../src/renderer/scripts/features/footageConverter.js')).href);
  const LOCAL = 'pci:0000:03:00.0';
  // the rows' numbers after the page opened (0: Off)
  const open = async ({ lanes, stored, at = 2000 }) => {
    const ownerDocument = { createElement: () => element() };
    const element = () => ({
      ownerDocument, children: [], attributes: {}, textContent: '',
      append(...nodes) { this.children.push(...nodes); },
      replaceChildren(...nodes) { this.children = nodes; },
      setAttribute(key, value) { this.attributes[key] = value; },
      addEventListener() {}
    });
    const box = element();
    const root = { querySelector: (sel) => (sel === '#converterLanes' ? box : null), querySelectorAll: () => [] };
    const storage = memory();
    if (stored) storage.setItem('converterLanes', JSON.stringify(stored));
    const encoders = { h265: 'hevc', av1: 'av1' };
    const listed = [{ id: LOCAL, kind: 'gpu', name: 'Local', encoders }, ...devices({ count: 4, at }).map((d) => ({ ...d, name: d.id, encoders }))];
    const job = {
      id: 'job', revision: 1, state: 'completed', createdAt: 500, updatedAt: 1000, items: [],
      config: { sourceRoot: '/a', codec: 'h265', profileId: 'balanced', outputMode: 'replace', includedGroups: ['RecentClips'], concurrency: lanes.reduce((n, l) => n + l.concurrency, 0), lanes }
    };
    const api = {
      getConverterDevices: async () => ({ ok: true, value: { devices: listed, defaultDevice: LOCAL } }),
      getConverterCapabilities: async () => ({ ok: true, value: {} }),
      getCurrentConverterJob: async () => ({ ok: true, value: job })
    };
    const c = createFootageConverterController({ api, root, storage, autoPollMs: 0 });
    await c.init();
    await new Promise(setImmediate);
    const counts = {};
    const walk = (node) => {
      const id = node.attributes?.['data-device'];
      // (a row: its name, then − number +)
      if (id) counts[id] = Number(node.children[1].children[1].textContent) || 0;
      else for (const child of node.children || []) walk(child);
    };
    walk(box);
    c.destroy();
    return counts;
  };
  const local = [{ device: LOCAL, concurrency: 2 }];
  const both = [...local, { device: GPU, concurrency: 2 }];
  const rows = (here, node) => ({ [LOCAL]: here, [GPU]: node, [CPU]: 0, cpu: 0 });
  assert.deepEqual(await open({ lanes: local, stored: { [GPU]: 4 } }), rows(2, 4), 'the job did not use the node');
  assert.deepEqual(await open({ lanes: both, stored: { [LOCAL]: 2, [GPU]: 4 } }), rows(2, 4));
  assert.deepEqual(await open({ lanes: both, stored: { [LOCAL]: 2, [GPU]: 0 } }), rows(2, 0), 'turned off by hand since');
  assert.deepEqual(await open({ lanes: [both[1]], stored: { [LOCAL]: 3, [GPU]: 0 } }), rows(3, 0), 'the job used only the node');
  // nothing remembered in this browser: the number set, when the job used the node
  assert.deepEqual(await open({ lanes: both }), rows(2, 4));
  assert.deepEqual(await open({ lanes: local }), rows(2, 0));
  // a job that ended after the number was set shows what it used
  assert.deepEqual(await open({ lanes: both, stored: { [LOCAL]: 2, [GPU]: 4 }, at: 900 }), rows(2, 2));
});
