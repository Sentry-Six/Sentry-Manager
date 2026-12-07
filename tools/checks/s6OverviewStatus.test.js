'use strict';

const { test, before } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { readFileSync } = require('node:fs');

let overviewStatus;
before(async () => {
  // The browser pack has no package.json: load status.js and its one import
  // (format.js) as data URLs, the way the other s6 checks load their modules.
  const dir = path.resolve(__dirname, '../../examples/ui-packs/sentry-six/web/s6');
  const url = (src) => 'data:text/javascript;base64,' + Buffer.from(src).toString('base64');
  const format = url(readFileSync(path.join(dir, 'format.js'), 'utf8'));
  const status = readFileSync(path.join(dir, 'status.js'), 'utf8').replace("from './format.js'", `from '${format}'`);
  ({ overviewStatus } = await import(url(status)));
});

const now = new Date('2026-12-06T12:00:00');
const vehicle = {
  id: 'car',
  name: 'Car',
  share: { healthy: true, writable: true },
  inventory: { lastDay: '2026-12-06', recordings: 3, days: 1 },
};
const today = [{ day: '2026-12-06', byCategory: { Recent: 3 } }];

test('nothing to report is clear', () => {
  const s = overviewStatus({ vehicle, days: today, now });
  assert.equal(s.clear, true);
  assert.equal(s.second, 'Nothing needs you right now.');
});

test('a failing health check is not clear', () => {
  const s = overviewStatus({ vehicle, days: today, now, checks: [{ id: 'x', status: 'warn', label: 'Something is off' }] });
  assert.equal(s.clear, false);
});

test('a warning worded like the all-clear is still not clear', () => {
  const s = overviewStatus({ vehicle, days: today, now, checks: [{ id: 'x', status: 'warn', label: 'Nothing needs you right now' }] });
  assert.equal(s.second, 'Nothing needs you right now.');
  assert.equal(s.clear, false);
});

test('an info notice is clear, a warning notice is not', () => {
  const info = overviewStatus({ vehicle, days: today, now, notes: [{ kind: 'update', level: 'info', title: 'An update is available' }] });
  assert.equal(info.clear, true);
  const warn = overviewStatus({ vehicle, days: today, now, notes: [{ kind: 'update', level: 'warning', title: 'Something to look at' }] });
  assert.equal(warn.clear, false);
});

test('days with gaps are not clear', () => {
  const s = overviewStatus({ vehicle, days: [today[0], { day: '2026-11-30', byCategory: { Recent: 1 } }], now });
  assert.equal(s.clear, false);
});

test('no car is never reported clear', () => {
  assert.equal(overviewStatus({ now }).clear, false);
});

test('a paused conversion is named in the headline when nothing else needs the person', () => {
  assert.equal(overviewStatus({ vehicle, now }).second, 'Nothing needs you right now.');
  assert.equal(overviewStatus({ vehicle, now, conversionPaused: true }).second, 'Its conversion is paused.');
});

test('a real problem still comes first', () => {
  const checks = [{ status: 'bad', vehicleId: 'car', id: 'x', title: 'Car: Disk is failing' }];
  assert.notEqual(overviewStatus({ vehicle, now, checks, conversionPaused: true }).second, 'Its conversion is paused.');
});
