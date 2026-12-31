'use strict';

// Daylight's pages: the Recycle Bin restores several at once, an event opens where it happened, the
// next clip's driving data is there in time, and the Encoder's guide keeps to the chosen car.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const DL = path.join(__dirname, '..', 'examples/ui-packs/daylight/web/dl');
const read = (rel) => fs.readFileSync(path.join(DL, rel), 'utf8').replace(/\r\n/g, '\n');
const between = (src, from, to) => {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
};
const asModule = (code) => import(`data:text/javascript;base64,${Buffer.from(code).toString('base64')}`);

test('the Recycle Bin restores what is ticked, one refused item does not stop the rest, and the list is read once', async () => {
  const src = between(read('pages/bin.js'), '  const restorePicked = async () => {', '  const refresh = async');
  const run = async (answers, ticked) => {
    const posts = [];
    const told = [];
    let reads = 0;
    const page = { inert: false, querySelector: () => null };
    const restore = new Function('items', 'picked', 'view', 'api', 'enc', 'plural', 'toast', 'KEPT_SAFE', 'loadVehicles', 'refresh', `let working = false, asked = 0;\n${src}\nreturn restorePicked;`)(
      Object.keys(answers).map((id) => ({ id })), new Set(ticked), { firstElementChild: page },
      async (url, o) => {
        posts.push([url, o.body]);
        const a = answers[url.split('/')[3]];
        if (a instanceof Error) throw a;
        return a;
      },
      String, (n, w) => `${n} ${w}${n === 1 ? '' : 's'}`, (text, o) => told.push([text, o.kind]), ' Protected now.', async () => {}, () => { reads += 1; });
    await restore();
    return { posts, told, reads };
  };
  const good = await run({ a: { restored: 6 }, b: { restored: 6 }, c: { restored: 6 } }, ['a', 'c']);
  assert.deepEqual(good.posts, [['/api/bin/a/restore', {}], ['/api/bin/c/restore', {}]], 'only the ticked ones');
  assert.deepEqual(good.told, [['Restored 2 items. Everything is back in Footage.', 'good']]);
  assert.equal(good.reads, 1);
  const part = await run({ a: { restored: 5, conflicts: 1, protected: true }, b: new Error('the share is away'), c: { restored: 6 } }, ['a', 'b', 'c']);
  assert.equal(part.posts.length, 3);
  assert.equal(part.told.length, 1, 'one message');
  assert.match(part.told[0][0], /^Restored 11 files\. 1 file .* exists\. 1 item .*: the share is away\. Protected now\.$/);
  assert.equal(part.told[0][1], 'bad');
  assert.equal(part.reads, 1);
  // signed out: nothing more is asked
  const out = await run({ a: Object.assign(new Error('x'), { status: 401 }), b: { restored: 1 } }, ['a', 'b']);
  assert.deepEqual([out.posts.length, out.told.length], [1, 0]);
  assert.deepEqual((await run({ a: { restored: 1 } }, [])).posts, []);
});

test('the Recycle Bin asks for the short list and still reads the long one', () => {
  const src = read('pages/bin.js');
  assert.match(src, /\/api\/bin\?brief=1/);
  const [count, conflict] = new Function(`${between(src, 'const fileCount = ', '\n\n')}\nreturn [fileCount, conflict];`)();
  assert.deepEqual([count({ fileCount: 7 }), count({ files: [{}, {}] }), count({})], [7, 2, 0]);
  assert.deepEqual([conflict({ conflict: true }), conflict({ files: [{ conflict: true }] }), conflict({ files: [{}] }), conflict({})], [true, true, false, false]);
});

test('an event opens in the clip it happened in, a few seconds before it', async () => {
  const src = read('pages/viewer.js');
  const { eventSpot } = await asModule(`${between(src, '// ---------- which recording, and where in it', '// ---------- (end of the part the test reads)')}\nexport { eventSpot };`);
  const segs = [{ ts: '2026-12-12 08:00:10' }, { ts: '2026-12-12 08:01:10' }, { ts: '2026-12-12 08:02:12', lateS: 4 }];
  assert.deepEqual(eventSpot(segs, '2026-12-12 08:01:40'), { index: 1, t: 25 });
  assert.deepEqual(eventSpot(segs, '2026-12-12 08:01:12'), { index: 1, t: 0 }, 'never before the clip');
  // a clip named late began before its name
  assert.deepEqual(eventSpot(segs, '2026-12-12 08:02:30'), { index: 2, t: 17 });
  assert.equal(eventSpot(segs, '2026-12-12 09:00:00'), null);
  assert.equal(eventSpot(segs, null), null);
  assert.equal(eventSpot([], '2026-12-12 08:01:40'), null);
});

test('driving data is asked for once a clip, and a failed read again', async (t) => {
  const { telemetryFor } = await asModule(read('telemetry.js'));
  const asked = [];
  let ok = false;
  const was = globalThis.fetch;
  t.after(() => { globalThis.fetch = was; });
  globalThis.fetch = async (url) => { asked.push(String(url)); return { ok, status: ok ? 200 : 503, json: async () => ({ v: 1, frames: [] }) }; };
  await assert.rejects(telemetryFor('/f/a b.mp4'), /503/);
  ok = true;
  assert.deepEqual(await telemetryFor('/f/a b.mp4'), []);
  await telemetryFor('/f/a b.mp4');
  assert.deepEqual(asked, ['/api/telemetry?path=%2Ff%2Fa%20b.mp4', '/api/telemetry?path=%2Ff%2Fa%20b.mp4']);
  // only the newest few are kept
  for (let i = 0; i < 8; i++) await telemetryFor(`/f/${i}`);
  await telemetryFor('/f/a b.mp4');
  assert.equal(asked.length, 11);
});

test('the next clip\'s driving data is asked for while this one plays, one clip ahead', async () => {
  const code = between(read('pages/viewer.js'), '  const teleFile = ', '\n  }\n');
  const asked = [];
  let answer;
  const st = { seg: 0, tele: null, teleFor: null };
  const segs = [{ cams: { front: '/1' } }, { cams: { back: '/2' } }, { cams: { front: '/3' } }];
  const load = new Function('st', 'segs', 'seg', 'present', 'telemetryFor', 'drawDash', 'at', 'master', 'ctx', 'pedalScale', 'map', `${code}\n  }\nreturn loadTelemetry;`)(
    st, segs, () => segs[st.seg], ['back'], (p) => { asked.push(p); return p === '/2' ? Promise.reject(new Error('away')) : new Promise((r) => { answer = r; }); },
    () => {}, () => null, () => null, { alive: () => true }, () => null, null);
  const first = load();
  assert.deepEqual(asked, ['/1'], 'not before this clip\'s own has come');
  answer([]);
  await first;
  assert.deepEqual(asked, ['/1', '/2'], 'one ahead, and its failure is no error');
  // this clip was left while it was read: the next one asks for itself
  st.seg = 2;
  const last = load();
  answer([]);
  await last;
  assert.deepEqual(asked, ['/1', '/2', '/3'], 'nothing follows the last clip');
});

test('the Encoder\'s guide is for the car chosen at the top, never with another car\'s folder', () => {
  const code = between(read('pages/encoder.js'), '  const id = vehicle()?.id;\n  if (ch.vehicleId', '  let step = 1;');
  const guide = new Function('ch', 'vehicle', `${code}\nreturn ch;`);
  const car = () => ({ id: 'b' });
  assert.deepEqual(guide({ vehicleId: 'a', destination: '/out/a' }, car), { vehicleId: 'b', destination: '' });
  assert.deepEqual(guide({ vehicleId: 'b', destination: '/out/b' }, car), { vehicleId: 'b', destination: '/out/b' });
  assert.deepEqual(guide({ destination: '/out' }, car), { vehicleId: 'b', destination: '/out' });
});

test('a share that cannot be reached says what went wrong and what to do, each once', () => {
  const src = read('state.js');
  const code = between(src, 'export function shareHealth', '\n}\n').replace('export ', '');
  const health = new Function('v', `${code}\n}\nreturn shareHealth(v);`);
  const away = (share) => health({ share: { healthy: false, ...share } }).detail;
  assert.equal(away({ lastError: 'Permission denied', hint: 'Check the password.' }), 'Permission denied. Check the password.');
  assert.equal(away({ lastError: 'Permission denied.' }), 'Permission denied.');
  assert.equal(away({ hint: 'Check the password.' }), 'Check the password.');
  assert.equal(away({ lastError: 'Same.', hint: 'Same.' }), 'Same.');
  assert.match(health({ share: { healthy: true, writable: false, lastError: 'Not writable', hint: 'Give it write access.' } }).detail, /^Not writable\. Give it write access\.$/);
});

test('every place an alert can lead to has an address here', async () => {
  const src = read('pages/notifications.js');
  const PLACE = new Function(`${between(src, 'const ofCar = ', 'const TONE')}\nreturn PLACE;`)();
  const { ALERT_TARGETS } = await asModule(fs.readFileSync(path.join(__dirname, '..', 'web/alertLinks.js'), 'utf8'));
  for (const target of ALERT_TARGETS) assert.match(PLACE[target]('car 1'), /^#\/[a-z]/, target);
  assert.equal(PLACE.bin('car 1'), '#/bin?vehicle=car%201');
  assert.equal(PLACE.bin(null), '#/bin');
});

test('Back from the Viewer is not sent to the top of the page, and the bars above it all count', () => {
  const app = read('app.js');
  assert.ok(app.indexOf('const back = comingBack();') < app.indexOf('mod.render('), 'asked before the page is made');
  assert.match(app, /if \(!back\) window\.scrollTo\(/);
  assert.match(app, /'sentry-health-bar', 'sentry-app-updated'/);
  assert.match(app, /new Event\('sentry-live-again'\)/);
  const footage = read('pages/footage.js');
  assert.match(footage, /undoMove\(v\.id, recs, out\.items \|\| \[\], api\)/);
  assert.match(footage, /leaveFootage\(\{ vehicle: v\.id, day, row: r\.id \}\); go\(/);
});
