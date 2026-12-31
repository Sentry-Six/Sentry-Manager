'use strict';

// Settings → Health, the page the interfaces share (web/health.js): the days its log search
// sends, and a footage check that is followed to its end.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const SRC = fs.readFileSync(path.join(__dirname, '..', 'web/health.js'), 'utf8').replace(/\r\n/g, '\n');
/** The code from one mark to the next (the first kept, the second not). */
function between(from, to) {
  const a = SRC.indexOf(from);
  const b = SRC.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return SRC.slice(a, b);
}
const tick = () => new Promise((done) => setImmediate(done));

test('a stalled Health read times out even during the body, while writes keep running', async () => {
  const timers = new Set();
  const set = (fn, ms) => { assert.ok(ms > 0 && ms <= 15000); timers.add(fn); return fn; };
  const signals = [];
  const fetch = async (_, { signal }) => {
    signals.push(signal);
    return { ok: true, json: () => signal
      ? new Promise((_, reject) => signal.addEventListener('abort', () => reject(new Error('stalled body'))))
      : Promise.resolve({ ok: true }) };
  };
  const api = new Function('fetch', 'setTimeout', 'clearTimeout', `${between('const H =', 'const size =')} return api;`)(fetch, set, (f) => timers.delete(f));
  const read = api('/api/vehicles/a/integrity');
  await tick();
  assert.equal(timers.size, 1);
  for (const fn of timers) fn();
  await assert.rejects(read, /too long/);
  assert.equal(timers.size, 0);
  assert.deepEqual(await api('/api/snapshots/example/restore', { method: 'POST' }), { ok: true });
  assert.equal(signals[1], undefined);
});

test('logs: the days are sent as exact times of this device', () => {
  const code = between('const instant =', '/** What a vehicle') + between('  function logQuery(', '  async function searchLogs()');
  const query = (form) => new Function('FormData', '$', `${code}; return logQuery(true);`)(class { get(k) { return form[k]; } }, () => null);
  const q = new URL(query({ from: '2026-12-15', to: '2026-12-21' }), 'http://x').searchParams;
  assert.equal(q.get('from'), new Date(2026, 11, 15).toISOString());
  assert.equal(q.get('to'), new Date(2026, 11, 21, 23, 59, 59, 999).toISOString());
  const none = new URL(query({ from: '', to: 'soon' }), 'http://x').searchParams;
  assert.deepEqual([none.get('from'), none.get('to')], ['', '']);
});

test('footage check: one read that failed does not end the progress', async () => {
  const answers = [{ running: true, done: 10, total: 100 }, null, { checked: 100, files: 100 }];
  const timers = [];
  const box = {};
  const code = between('  const polls = new Map();', "  el.addEventListener('click', async (e) => {\n    const b = e.target.closest('[data-check]');");
  const draw = new Function('api', 'setTimeout', '$', `
    const alive = true; const esc = String; const footageCheckText = () => 'all fine'; const vehicles = [{ id: 'a', name: 'A' }];
    ${code}; return drawIntegrity;`)(async () => {
    const r = answers.shift();
    if (!r) throw new Error('no answer');
    return r;
  }, (f) => timers.push(f), () => box);
  await draw();
  assert.match(box.innerHTML, /10 of 100 files/);
  for (const shown of [/Could not be read/, /all fine/]) {
    assert.equal(timers.length, 1);
    timers.shift()();
    await tick();
    assert.match(box.innerHTML, shown);
  }
  assert.equal(timers.length, 0);
});
