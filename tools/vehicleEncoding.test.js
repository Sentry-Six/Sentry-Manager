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

test('a read-only folder is said in words', () => {
  assert.match(errorText({ code: 'SOURCE_READ_ONLY' }), /read-only/);
});
