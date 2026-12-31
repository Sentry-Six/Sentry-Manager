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

const SINCE = new Date(2026, 11, 15, 23, 25).getTime();
const job = (pause, state = 'paused') => ({ id: 'j', state, updatedAt: SINCE, ...(pause ? { pause } : {}) });

test('a paused job says since when and why', async () => {
  const { pausedLine } = await load();
  const line = pausedLine(job({ why: 'off-peak', since: SINCE }));
  assert.match(line, /^Paused since .*15.*25.*: waiting for off-peak electricity$/);
  assert.match(pausedLine(job({ why: 'off-peak', since: SINCE }), true), /23:25: waiting for off-peak electricity$/);
  assert.match(pausedLine(job({ why: 'share', since: SINCE }, 'paused_network')), /its share does not answer/);
  // not paused: nothing, also with a reason left over
  for (const state of ['encoding', 'completed', 'failed']) assert.equal(pausedLine(job({ why: 'owner', since: SINCE }, state)), '');
  assert.equal(pausedLine(null), '');
  assert.equal(pausedLine(undefined), '');
  // no time known
  assert.equal(pausedLine({ id: 'j', state: 'paused', pause: { why: 'benchmark' } }), 'Paused: a speed test is running');
  assert.equal(pausedLine({ id: 'j', state: 'paused' }), '');
});

test('an older server gives no reason, and none is made up', async () => {
  const { pausedLine } = await load();
  const plain = pausedLine(job());
  assert.match(plain, /^Paused since .*25/);
  for (const words of [/waiting/, /Resume/, /undefined/]) assert.doesNotMatch(plain, words);
  // nor for a reason of a newer server
  assert.equal(pausedLine(job({ why: 'something-new', since: SINCE })), plain);
  assert.equal(pausedLine(job({ why: 'constructor', since: SINCE })), plain);
});

test('every reason the server gives has words, and the ones that need somebody say to press Resume', async () => {
  const { pausedLine } = await load();
  const say = (why, code) => pausedLine({ id: 'j', state: 'paused', pause: { why, code } });
  for (const why of ['window', 'off-peak', 'devices', 'vehicle', 'benchmark', 'share', 'folders']) {
    assert.match(say(why), /^Paused: \S/, why);
    assert.doesNotMatch(say(why), /Resume/, why);
  }
  for (const why of ['owner', 'interrupted', 'recovering', 'resume-failed', 'auto-off', 'unknown']) assert.match(say(why), /^Paused: .*Press Resume/, why);
  assert.match(say('resume-failed', 'ENOSPC'), /could not go on \(not enough free space\)\. Press Resume/);
  assert.match(say('resume-failed', 'SOME_NEW_CODE'), /\(some new code\)/);
});

test('the reason follows the status while the page is open', async () => {
  const { pausedLine, freshPause } = await load();
  const paused = job({ why: 'window', since: SINCE });
  const status = (entry) => ({ status: entry ? { paused: { j: entry } } : {} });
  assert.equal(freshPause(paused, status({ why: 'window', since: SINCE, sourceRoot: ROOT, automatic: true })), false);
  assert.equal(freshPause(paused, status({ why: 'devices', since: SINCE, sourceRoot: ROOT, automatic: true })), true);
  assert.match(pausedLine(paused), /none of its devices is available/);
  // not known any more: only since when
  assert.equal(freshPause(paused, status()), true);
  assert.match(pausedLine(paused), /^Paused since /);
  assert.doesNotMatch(pausedLine(paused), /devices/);
  // no answer, no job, or a job that runs: left alone
  const running = job(null, 'encoding');
  assert.equal(freshPause(running, status({ why: 'window', since: SINCE })), false);
  assert.equal(running.pause, undefined);
  assert.equal(freshPause(null, status()), false);
  assert.equal(freshPause(job(), null), false);
});

test('a vehicle whose own job is paused says why its clips are not converted', async () => {
  const { autoWhy } = await load();
  const of = (why, flags) => autoWhy(auto({ active: { [ROOT]: { jobId: 'j', ...flags } }, paused: { j: { why } } }), ROOT);
  assert.equal(of('devices', { pausedForDevices: true }), 'Not converting now: none of its devices is available');
  assert.match(of('vehicle', { pausedForDevices: true }), /another vehicle comes first/);
  assert.match(of('interrupted'), /Press Resume/);
  // an older server: from its flags alone
  assert.match(autoWhy(auto({ active: { [ROOT]: { jobId: 'j', pausedForDevices: true } } }), ROOT), /another vehicle comes first/);
});

test('the Studio Encoder writes the times of automatic conversion in the chosen clock', async () => {
  const { createFootageConverterController } = await import(pathToFileURL(path.join(__dirname, '../src/renderer/scripts/features/footageConverter.js')).href);
  const at = (h, m) => new Date(2026, 11, 15, h, m).getTime();
  for (const [h24, want] of [[true, /15:15.*00:05/], [false, /3:15\sPM.*12:05\sAM/]]) {
    const status = { textContent: '' };
    const root = { querySelector: (sel) => (sel === '#converterAutoStatus' ? status : null), querySelectorAll: () => [], getElementById: () => null };
    const api = {
      getConverterAuto: async () => ({ ok: true, value: { settings: { enabled: true, configs: [{ sourceRoot: '' }] }, status: { sources: { '': { lastNewFiles: 0, lastCheckAt: at(15, 15) } }, nextCheckAt: at(0, 5) } } }),
      getConverterCapabilities: async () => ({ ok: true, value: {} }),
      getConverterDevices: async () => ({ ok: true, value: {} }),
      getCurrentConverterJob: async () => ({ ok: true, value: null })
    };
    // (the words arrive after the line was drawn)
    const pauseWords = new Promise((done) => setTimeout(() => done({ line: () => '', fresh: () => false, h24 }), 20));
    const c = createFootageConverterController({ api, root, storage: null, autoPollMs: 0, getLocale: () => 'en-US', pauseWords });
    await c.init();
    try {
      await new Promise((done) => setTimeout(done, 60));
      assert.match(status.textContent, want);
    } finally {
      c.destroy();
    }
  }
});

test('the Studio Encoder shows the line from the shared words and hides it once the job runs', async () => {
  const words = await load();
  const { createFootageConverterController } = await import(pathToFileURL(path.join(__dirname, '../src/renderer/scripts/features/footageConverter.js')).href);
  const line = { textContent: '', hidden: true };
  const root = { querySelector: (sel) => (sel === '#converterPausedLine' ? line : null), querySelectorAll: () => [], getElementById: () => null };
  let send;
  let why = 'window';
  const snapshot = { ...job({ why: 'window', since: SINCE }), revision: 1, items: [] };
  const api = {
    getConverterAuto: async () => ({ ok: true, value: { status: { paused: { j: { why, since: SINCE } } } } }),
    getConverterCapabilities: async () => ({ ok: true, value: {} }),
    getConverterDevices: async () => ({ ok: true, value: {} }),
    getCurrentConverterJob: async () => ({ ok: true, value: snapshot }),
    onConverterProgress: (fn) => { send = fn; return () => {}; }
  };
  const c = createFootageConverterController({ api, root, storage: null, autoPollMs: 20, pauseWords: Promise.resolve({ line: words.pausedLine, fresh: words.freshPause }) });
  await c.init();
  try {
    const until = async (re) => { for (let i = 0; i < 100 && !re.test(line.textContent); i += 1) await new Promise((r) => setTimeout(r, 10)); };
    await until(/outside the hours/);
    assert.match(line.textContent, /^Paused since .*outside the hours/);
    assert.equal(line.hidden, false);
    why = 'interrupted';
    await until(/Press Resume/);
    assert.match(line.textContent, /Press Resume/);
    send({ jobId: 'j', revision: 2, snapshot: { id: 'j', state: 'encoding', revision: 2, items: [] } });
    assert.equal(line.textContent, '');
    assert.equal(line.hidden, true);
  } finally {
    c.destroy();
  }
});
