'use strict';

// "Clips at once" on the CPU: every interface says, in the same words, when
// the server runs fewer CPU encodes at once than the setting and why
// (web/cpuLimits.js, and its copy on the Studio Encoder page); a clip killed
// for lack of memory reads in plain words everywhere (web/clipFailure.js and
// the Studio page).
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const load = (rel) => import(pathToFileURL(path.join(__dirname, '..', rel)).href);
const GIB = 1024 ** 3;

// the owner's server: 32 threads, Docker with 15 GB, no GPU
const OWNER = {
  devices: [{ id: 'cpu', kind: 'cpu', name: 'CPU' }],
  defaultDevice: null,
  defaultDevices: null,
  cpuLimits: {
    av1: { atOnce: 2, reason: 'memory', perEncodeBytes: 4.61 * GIB, memoryBytes: 15 * GIB, cpus: 32, usableCpus: 32 },
    h265: { atOnce: 9, reason: 'memory', perEncodeBytes: 1.15 * GIB, memoryBytes: 15 * GIB, cpus: 32, usableCpus: 32 },
  },
};

test('fewer AV1 clips at once than set on the CPU say so, with the memory each takes', async () => {
  const { cpuLimitLine } = await load('web/cpuLimits.js');
  assert.equal(cpuLimitLine(OWNER, { codec: 'av1', profileId: 'balanced', concurrency: 5 }),
    "AV1 on the CPU: at most 2 front-camera clips at once on this server (each uses about 4.6 GB of its 15 GB memory with 32 CPUs; other cameras' clips use less, so more of them run).");
  // the setting is not above the limit: nothing to say
  assert.equal(cpuLimitLine(OWNER, { codec: 'av1', profileId: 'balanced', concurrency: 2 }), '');
  assert.equal(cpuLimitLine(OWNER, { codec: 'h265', profileId: 'balanced', concurrency: 5 }), '');
  // Smallest is x265 on the CPU, whatever the codec field says
  assert.match(cpuLimitLine(OWNER, { codec: 'av1', profileId: 'smallest', concurrency: 12 }), /^H\.265 on the CPU: at most 9 front-camera clips at once/);
  // no answer, or an old server without cpuLimits
  assert.equal(cpuLimitLine(null, { codec: 'av1', concurrency: 5 }), '');
  assert.equal(cpuLimitLine({ devices: [] }, { codec: 'av1', concurrency: 5 }), '');
});

test('only when the CPU encodes the run: a GPU default or lanes without the CPU say nothing', async () => {
  const { cpuLimitLine } = await load('web/cpuLimits.js');
  const gpu = { ...OWNER, devices: [{ id: 'dri:renderD128', kind: 'dri' }, { id: 'cpu', kind: 'cpu' }] };
  assert.equal(cpuLimitLine(gpu, { codec: 'av1', concurrency: 5 }), '');
  const lanes = { ...gpu, defaultDevices: { h265: 'dri:renderD128', av1: 'cpu' } };
  assert.match(cpuLimitLine(lanes, { codec: 'av1', concurrency: 5 }), /at most 2 front-camera clips at once/);
  assert.equal(cpuLimitLine(lanes, { codec: 'av1', lanes: [{ device: 'dri:renderD128', concurrency: 5 }] }), '');
  assert.match(cpuLimitLine(lanes, { codec: 'av1', lanes: [{ device: 'dri:renderD128', concurrency: 2 }, { device: 'cpu', concurrency: 4 }] }), /at most 2 front-camera clips at once/);
});

test('after an out-of-memory kill, and when the CPUs are the limit', async () => {
  const { cpuLimitLine } = await load('web/cpuLimits.js');
  const after = { ...OWNER, cpuLimits: { av1: { ...OWNER.cpuLimits.av1, atOnce: 1, reason: 'after-out-of-memory' } } };
  assert.equal(cpuLimitLine(after, { codec: 'av1', concurrency: 2 }), 'AV1 on the CPU: at most 1 front-camera clip at once on this server: an encode ran out of memory, so fewer run until the server restarts.');
  const cpus = { ...OWNER, cpuLimits: { h265: { atOnce: 2, reason: 'cpus', perEncodeBytes: GIB / 2, memoryBytes: 64 * GIB, cpus: 4, usableCpus: 4 } } };
  assert.equal(cpuLimitLine(cpus, { codec: 'h265', concurrency: 3 }), 'H.265 on the CPU: at most 2 front-camera clips at once on this server, so each gets at least 2 of its 4 CPUs.');
  const none = { ...OWNER, cpuLimits: { av1: { ...OWNER.cpuLimits.av1, atOnce: 64, reason: 'none' } } };
  assert.equal(cpuLimitLine(none, { codec: 'av1', concurrency: 64 }), '');
});

test('the Studio page says the same', async () => {
  const { cpuLimitLine } = await load('web/cpuLimits.js');
  const studio = (await load('src/renderer/scripts/features/footageConverter.js')).cpuLimitLine;
  const answers = [OWNER, null, { ...OWNER, devices: [{ id: 'nvidia0', kind: 'nvidia' }] },
    { ...OWNER, cpuLimits: { av1: { ...OWNER.cpuLimits.av1, atOnce: 1, reason: 'after-out-of-memory' }, h265: { atOnce: 2, reason: 'cpus', perEncodeBytes: GIB, memoryBytes: 8 * GIB, cpus: 8, usableCpus: 4 } } }];
  const runs = [{ codec: 'av1', concurrency: 5 }, { codec: 'h265', concurrency: 3 }, { codec: 'av1', profileId: 'smallest', concurrency: 4 }, { codec: 'av1', concurrency: 1 },
    { codec: 'av1', lanes: [{ device: 'cpu', concurrency: 3 }] }, { codec: 'h265', lanes: [{ device: 'nvidia0', concurrency: 3 }] }];
  for (const a of answers) for (const r of runs) assert.equal(studio(a, r), cpuLimitLine(a, r), JSON.stringify(r));
});

test('a clip killed for lack of memory reads in plain words, the same on every page', async () => {
  const { clipFailureWhy } = await load('web/clipFailure.js');
  const { refusalWhy } = await load('src/renderer/scripts/features/footageConverter.js');
  for (const code of ['out-of-memory', 'encoder-killed']) {
    const why = clipFailureWhy({ code, retryable: true });
    assert.ok(why?.plain, code);
    assert.equal(why.detail, '');
    assert.deepEqual(refusalWhy({ code, retryable: true }), why, code);
  }
  assert.match(clipFailureWhy({ code: 'out-of-memory', retryable: true }).plain, /ran out of memory.*tried again 3 times.*Retry failed/);
  // other failures without a detail still show nothing more
  assert.equal(clipFailureWhy({ code: 'encoder-failed', retryable: false }), null);
  assert.equal(refusalWhy({ code: 'cancelled', retryable: false }), null);
});
