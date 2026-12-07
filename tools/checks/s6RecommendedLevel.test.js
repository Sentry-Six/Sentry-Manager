'use strict';

const { test, before } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { readFileSync } = require('node:fs');

let m;
before(async () => {
  const source = readFileSync(path.resolve(__dirname, '../../examples/ui-packs/sentry-six/web/s6/encoderModel.js'));
  m = await import('data:text/javascript;base64,' + source.toString('base64'));
});

const cpuOnly = { devices: [{ id: 'cpu', name: 'CPU', encoders: { h265: 'libx265' } }] };
const intel = { devices: [{ id: 'cpu', name: 'CPU', encoders: { h265: 'libx265' } }, { id: 'vaapi:renderD128', name: 'Intel UHD 630', encoders: { h265: 'hevc_vaapi' } }] };

test('a CPU-only server is recommended Smallest', () => {
  assert.equal(m.recommendedLevel(cpuOnly), 'high');
  assert.equal(m.recommendedLevel(undefined), 'med');
  assert.equal(m.recommendedLevel({ devices: [] }), 'med');
});

test('an unprobed local GPU keeps Smaller selected without naming the encoder', () => {
  const devices = intel.devices.map(device => ({ ...device, encoders: null }));
  const answer = { devices, defaultDevice: null, defaultDevices: null };
  assert.equal(m.recommendedLevel(answer), 'med');
  assert.equal(m.levelDevice(answer, 'med'), '');
  assert.equal(m.levelDevice(answer, 'std'), '');
});

test('a working GPU is recommended Smaller', () => {
  assert.equal(m.recommendedLevel(intel), 'med');
  assert.equal(m.levelDevice(intel, 'med'), 'Uses your Intel UHD 630');
  assert.equal(m.levelDevice(intel, 'high'), 'Uses the CPU');
});

test('a GPU without an HEVC encoder, or a remote node, does not count', () => {
  assert.equal(m.recommendedLevel({ devices: [{ id: 'gpu0', name: 'Old GPU', encoders: { h264: 'h264_nvenc' } }] }), 'high');
  assert.equal(m.recommendedLevel({ devices: [{ id: 'node:pi', name: 'Pi', encoders: { h265: 'hevc_v4l2m2m' } }] }), 'high');
});

test('the default device setting decides which GPU is meant', () => {
  const picked = { ...intel, defaultDevices: { h265: 'cpu' } };
  assert.equal(m.recommendedLevel(picked), 'high');
});

test('the recommended level is one of the guided levels', () => {
  const ids = m.LEVELS.map((l) => l.id);
  assert.ok(ids.includes(m.recommendedLevel(intel)) && ids.includes(m.recommendedLevel(cpuOnly)));
});
