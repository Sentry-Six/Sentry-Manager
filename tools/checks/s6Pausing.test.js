'use strict';
require('./webImports');

// A Pause lets the clips in progress finish: the page that asked says "Pausing" until the job is
// paused, through a wait for the connection too, and forgets it once the job is paused or over.
const { test, before } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { readFileSync } = require('node:fs');

let notePause, pausing;
before(async () => {
  // (the pack's core.js needs a browser: a stand-in for the two names convert.js takes from it)
  const s6 = (name) => readFileSync(path.resolve(__dirname, '../../examples/ui-packs/sentry/web/s6', name), 'utf8');
  const url = (text) => 'data:text/javascript;base64,' + Buffer.from(text).toString('base64');
  const core = url('export const scope = {}; export const clientId = () => "test";');
  ({ notePause, pausing } = await import(url(s6('convert.js').replace("from './core.js'", `from '${core}'`))));
});

test('Pausing lasts until the job is paused, a wait for the connection included', () => {
  assert.equal(pausing({ id: 'a', state: 'encoding' }), false, 'not asked');
  notePause('a');
  assert.equal(pausing({ id: 'a', state: 'encoding' }), true);
  assert.equal(pausing({ id: 'a', state: 'paused_network' }), true, 'the pause takes hold once the share is back');
  assert.equal(pausing({ id: 'a', state: 'verifying' }), true);
  assert.equal(pausing({ id: 'a', state: 'paused' }), false);
  assert.equal(pausing({ id: 'a', state: 'encoding' }), false, 'forgotten once paused: a later run is not "Pausing"');
});

test('a resumed, stopped or finished job is not Pausing', () => {
  notePause('b');
  notePause('b', false);
  assert.equal(pausing({ id: 'b', state: 'encoding' }), false);
  notePause('c');
  assert.equal(pausing({ id: 'c', state: 'cancelled' }), false);
  assert.equal(pausing({ id: 'c', state: 'encoding' }), false);
});
