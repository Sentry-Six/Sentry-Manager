'use strict';

// The interfaces' Jobs and Footage pages: a late answer never replaces a newer one, the words
// about the Recycle Bin are true, and a day moved to it leaves what runs past midnight.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8').replace(/\r\n/g, '\n');
const pack = (rel) => read(`examples/ui-packs/${rel}`);
const load = (rel) => import(pathToFileURL(path.join(ROOT, rel)).href);
/** The code of a file between two marks (the first kept, the second not). */
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}

for (const [name, file, from, to] of [
  ['flux', 'flux/web/flux/pages/jobs.js', '    let list = [];\n', '    el.innerHTML ='],
  ['horizon', 'horizon/web/hz/pages/jobs.js', '    let list = [];\n', '    el.innerHTML ='],
  ['daylight', 'daylight/web/dl/pages/jobs.js', '  let jobs = [];\n', '  await load();']
]) {
  test(`${name}: a late jobs answer never replaces the newer vehicle's list`, async () => {
    const src = pack(file);
    let code = between(src, from, to);
    if (name !== 'daylight') code += between(src, '    async function load() {', '    function draw() {');
    const held = [];
    const page = new Function('api', 'jobDownloads', `
      const car = () => null; const current = () => null; const scope = 'all'; const filter = null; const enc = String;
      const el = null; const draw = null; const liveDraw = () => {};
      ${code}
      return { load, shown: () => [${name === 'daylight' ? 'jobs' : 'list'}, downloads] };`
    )(async () => ({ jobs: held.length ? ['b'] : ['a'] }), (jobs) => new Promise((resolve) => held.push(() => resolve({ of: jobs[0] }))));
    const first = page.load();
    while (held.length < 1) await new Promise(setImmediate);
    const second = page.load();
    while (held.length < 2) await new Promise(setImmediate);
    held[1]();
    await second;
    held[0]();
    await first;
    assert.deepEqual(page.shown(), [['b'], { of: 'b' }]);
  });
}

test('aurora: a late jobs answer is not drawn', () => {
  assert.match(pack('aurora/web/aurora/pages/jobs.js'), /await jobDownloads\(jobs\);\n\s*if \(dead \|\| mine !== asked\) return;/);
});

test('no delete question promises that only the user empties the Recycle Bin', () => {
  const pages = ['flux/web/flux', 'horizon/web/hz', 'aurora/web/aurora', 'daylight/web/dl', 'sentry/web/s6'].map((d) => [d, pack(`${d}/pages/footage.js`)]);
  for (const [name, src] of [...pages, ['original', read('web/app.js')]]) {
    assert.doesNotMatch(src, /nothing is deleted(:| until| for good until)[^<]*(restore it|put it back|until you empty)/i, name);
    assert.match(src, /cleanup (policy|rule) does if it is set to/, name);
  }
});

test('sentry: a recording that runs past midnight goes by its last day', () => {
  const src = pack('sentry/web/s6/pages/footage.js');
  const lastDay = new Function(`${between(src, 'export function lastDay', 'const memories').replace('export ', '')}; return lastDay;`)();
  assert.equal(lastDay({ day: '2026-11-01', end: '2026-11-02 00:04:00' }), '2026-11-02');
  assert.equal(lastDay({ day: '2026-11-01', end: '2026-11-01 23:59:00' }), '2026-11-01');
  assert.equal(lastDay({ day: '2026-11-01', end: null }), '2026-11-01');
  // only the move goes by it: Protect still covers the whole day
  assert.match(src, /targets\(ids, day, through, explicit \|\| !!day, true\)/);
  assert.match(src, /targets\(ids, day, false, explicit \|\| !!day\)/);
});

test('sentry: "through this date" leaves what came later, from before the car set its clock', async () => {
  const src = pack('sentry/web/s6/pages/footage.js');
  const { dayKey, carNow } = await load('examples/ui-packs/sentry/web/s6/format.js');
  const cameLater = new Function('dayKey', 'carNow', `${between(src, 'function cameLater', 'const memories')}; return cameLater;`)(dayKey, carNow);
  const r = { day: '1970-01-01', arrivedMs: Date.UTC(2026, 11, 17, 3) };
  assert.equal(cameLater(r, '2026-06-01', 'UTC'), true);
  assert.equal(cameLater(r, '2026-12-17', 'UTC'), false);
  // by the car's own day
  assert.equal(cameLater(r, '2026-12-16', 'America/New_York'), false);
  assert.equal(cameLater(r, '2026-12-16', 'UTC'), true);
  // asked for by its own name, or named by its date
  assert.equal(cameLater(r, '1970-01-01', 'UTC'), false);
  assert.equal(cameLater({ day: '2026-01-01' }, '2026-06-01', 'UTC'), false);
});

test('the words for recordings that changed and for a skipped clip', async () => {
  const { missingText } = await load('web/cleanupNotes.js');
  assert.equal(missingText(undefined), '');
  assert.equal(missingText(0), '');
  assert.match(missingText(1), /^ 1 changed since .* stays as it was/);
  assert.match(missingText(3), /^ 3 changed since .* stay as they were/);
  const { resultText } = await load('web/clipFailure.js');
  assert.equal(resultText('already-in-destination'), 'already at the destination');
  assert.equal(resultText('some-other_code'), 'some other code');
});
