'use strict';
const { test } = require('node:test');
const assert = require('node:assert');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const load = () => import(pathToFileURL(path.join(__dirname, '..', 'web', 'autoStatus.js')).href);
const ROOT = '/cars/a';
const auto = (status = {}, enabled = true) => ({ settings: { enabled, configs: [{ sourceRoot: ROOT }] }, status: { sources: {}, ...status } });

test('Check now says what keeps clips from converting', async () => {
  const { autoWhy, checkedNow } = await load();
  const name = (r) => (r === '/cars/b' ? 'Truck' : '');
  assert.equal(autoWhy(auto(), ROOT), '');
  assert.equal(checkedNow(auto(), ROOT), 'Checked: no new clips to convert.');
  assert.equal(checkedNow(auto({ active: { [ROOT]: { jobId: 'j' } } }), ROOT), 'Its new clips are in the current conversion.');
  assert.match(checkedNow(auto({ active: { [ROOT]: { jobId: 'j', pausedForWindow: true } }, blocked: { why: 'window' } }), ROOT), /outside the hours/);
  assert.match(checkedNow(auto({ active: { '/cars/b': { jobId: 'j' } }, sources: { [ROOT]: { heldFiles: 1 } } }), ROOT), /^1 clip held back/);
  assert.equal(checkedNow(auto({ error: 'EACCES', sources: { [ROOT]: { error: null } } }), ROOT), 'Checked: no new clips to convert.');
  assert.equal(checkedNow(auto({ sources: { [ROOT]: { heldFiles: 4276 } } }), ROOT), '4,276 clips held back while Sentry USB is copying.');
  assert.match(autoWhy(auto({ blocked: { why: 'window' } }), ROOT), /outside the hours/);
  assert.match(autoWhy(auto({ blocked: { why: 'off-peak' } }), ROOT), /off-peak/);
  assert.match(autoWhy(auto({ blocked: { why: 'benchmark' } }), ROOT), /speed test/);
  assert.match(autoWhy(auto({ blocked: { why: 'devices', sourceRoots: [ROOT] } }), ROOT), /devices/);
  assert.equal(autoWhy(auto({ blocked: { why: 'devices', sourceRoots: ['/cars/b'] } }), ROOT), '');
  assert.match(autoWhy(auto({ blocked: { why: 'busy', sourceRoot: '/cars/b', state: 'paused' } }), ROOT, name), /a paused conversion of Truck has to finish/);
  assert.match(autoWhy(auto({ sources: { [ROOT]: { stoppedByOwner: true } } }), ROOT), /You cancelled its conversion.*Check now/);
  assert.match(autoWhy(auto({}, false), ROOT), /is off/);
  assert.match(autoWhy(auto(), '/cars/b'), /off for this vehicle/);
  assert.equal(checkedNow(auto({ sources: { [ROOT]: { error: 'EACCES' } } }), ROOT), 'The check did not work: This server has no permission to use the folder.');
  assert.match(checkedNow(auto({ sources: { [ROOT]: { error: 'SOURCE_READ_ONLY' } } }), ROOT), /folder is read-only for this server/);
});
