'use strict';

const { test, before } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { readFileSync } = require('node:fs');

let m, carDataBlock;
before(async () => {
  globalThis.SentryCarModels = {
    MODELS: { 3: 'Model 3', Y: 'Model Y' },
    GENERATIONS: { Y: [{ id: 'y2020', label: '2020-2024' }] },
    normalizeCar: (c) => ({ model: c?.model || 'auto', generation: c?.generation || 'auto' }),
  };
  const source = readFileSync(path.resolve(__dirname, '../../web/carModelField.js'), 'utf8').replace(/^import .*$/m, '');
  m = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));
  const block = readFileSync(path.resolve(__dirname, '../../examples/ui-packs/sentry-six/web/s6/carData.js'));
  ({ carDataBlock } = await import('data:text/javascript;base64,' + block.toString('base64')));
});

test('with CAN Bridge uploads off the form shows nothing about CAN', () => {
  assert.deepEqual(carDataBlock({ enabled: false, map: {} }, 'car'), { show: false, status: '' });
  assert.equal(carDataBlock(null, 'car').show, false);
});

test('uploads on: the block says whether a bridge is linked to this car', () => {
  assert.equal(carDataBlock({ enabled: true, map: { k1: 'car' } }, 'car').status, 'Linked to a CAN Bridge.');
  assert.equal(carDataBlock({ enabled: true, map: { k1: 'car', k2: 'car' } }, 'car').status, 'Linked to 2 CAN Bridges.');
  assert.match(carDataBlock({ enabled: true, map: { k1: 'other' } }, 'car').status, /No CAN Bridge is linked to this car yet/);
  assert.match(carDataBlock({ enabled: true, map: {} }, null).status, /after saving/);
});

test('the car fields name only the Screenmate CAN Bridge as the source', () => {
  const html = m.carModelFields({ car: { setting: { model: 'Y', generation: 'y2020' } } });
  assert.match(html, /Screenmate CAN Bridge/);
  assert.doesNotMatch(html, /Sentry USB/);
  assert.match(html, /<option value="Y" selected>/);
});
