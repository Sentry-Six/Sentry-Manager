'use strict';

const { test, before } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { readFileSync } = require('node:fs');

let overviewStatus;
before(async () => {
  // (the browser pack has no package.json: its modules load as data URLs, format.js in
  // place of status.js's relative import)
  const s6 = (name) => readFileSync(path.resolve(__dirname, '../../examples/ui-packs/sentry-six/web/s6', name), 'utf8');
  const url = (text) => 'data:text/javascript;base64,' + Buffer.from(text).toString('base64');
  const status = s6('status.js').replace("from './format.js'", `from '${url(s6('format.js'))}'`);
  ({ overviewStatus } = await import(url(status)));
});

const vehicle = {
  id: 'car', name: 'Car', share: { healthy: true, writable: true },
  inventory: { lastDay: '2026-12-02' }, storage: {},
};
const now = new Date('2026-12-02T12:00:00');

test('a paused conversion is named in the headline when nothing else needs the person', () => {
  assert.equal(overviewStatus({ vehicle, now }).second, 'Nothing needs you right now.');
  assert.equal(overviewStatus({ vehicle, now, conversionPaused: true }).second, 'Its conversion is paused.');
});

test('a real problem still comes first', () => {
  const checks = [{ status: 'bad', vehicleId: 'car', id: 'x', title: 'Car: Disk is failing' }];
  assert.notEqual(overviewStatus({ vehicle, now, checks, conversionPaused: true }).second, 'Its conversion is paused.');
});
