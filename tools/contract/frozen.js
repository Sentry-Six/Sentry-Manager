#!/usr/bin/env node
'use strict';

// The whole API contract against the Node server's frozen answers: the Rust
// server on the contract's fixture archive (lean/tests/fixtures/contract/
// footage.tar.xz) with its own HTTPS and a password, then
//   - every recorded answer replayed (goldens/: every GET route of
//     docs/api-contract.json the way spec.js asks it, and one request for each
//     other route from allow.json), compared by compare.js;
//   - the live checks (live.js: the event streams, a real conversion, tokens,
//     pairing, random answers) compared with what the Node server answered
//     (live.json);
//   - the 196 routes of the contract: none may differ (but for the owner's
//     accepted differences, lean/PORT_PLAN.md "Known differences"), and every
//     route compared when the answers were frozen (routes.json) still is.
// Exits 0 when everything answers the same, 1 when anything differs, 2 when it
// cannot run.
//
//   node tools/contract/frozen.js [--bin lean/target/release/sentry-lean] [--dir DIR] [--settle 75] [--keep] [--json out.json]
//   node tools/contract/frozen.js --base https://127.0.0.1:PORT --ca DATA/tls/ca.crt
//        [--settle 75] [--other-machine] (a server started elsewhere, e.g. the image, on the
//         unpacked fixture archive: --unpack DIR unpacks it, prints the
//         environment the server needs, and exits)
//
// Plain Node (22 or newer), no packages; needs tar with xz. The Node answers
// were recorded on 2026-11-19 from the Node server (tools/contract/fixture.js
// over server/index.js, both since removed); lean/PORT_PLAN.md says how.
// Passwords only go over HTTPS (127.0.0.1, the server's own CA).

const fs = require('fs');
const os = require('os');
const path = require('path');
const https = require('https');
const net = require('net');
const { spawn, spawnSync } = require('child_process');

const REPO = path.join(__dirname, '..', '..');
const FROZEN = path.join(REPO, 'lean', 'tests', 'fixtures', 'contract');
const lib = require('./lib');
const { compare } = require('./compare');
const { script, compareLive } = require('./live');
const PASSWORD = process.env.SM_CONTRACT_PASSWORD || 'contract fixture password';

const arg = (name, def) => { const i = process.argv.indexOf(`--${name}`); return i === -1 ? def : process.argv[i + 1]; };
const flag = (name) => process.argv.includes(`--${name}`);

// the owner's accepted differences (PORT_PLAN.md "Known differences"): route, the answer's
// field, why, and for some the one answer and the one new value that are accepted ({ answer, now })
const QUIET = 'the server tells the open pages only of what changed (2026-12)';
const ACCEPTED = [
  ['GET /api/speeds/status', /^body\.readMode$/, 'readMode follows each server\'s own timing'],
  ['POST /api/speeds/index', /^body\.readMode$/, 'readMode follows each server\'s own timing'],
  ['GET /api/system', /^body\.nativeHelper$/, 'nativeHelper is true: renameat2 is called directly'],
  ['POST /api/nodes/worker/pair', /^body\.pairing\.code$/, 'a new random pairing code each time'],
  // accepted 2026-11-22: the owner asked for maxParallel (PORT_PLAN.md "Known differences")
  ['GET /api/can/logs/ping', /^body\.maxParallel$/, 'maxParallel is new (the CAN Bridge asked for it): Node never answered it'],
  ['POST /api/snapshots', /^body\.snapshots\.length$/, 'a copy made by hand is kept beside the daily one instead of replacing it'],
  // Node told every page of the vehicles and the notifications at each share check (30 s) and of
  // the Recycle Bin every minute, changed or not, and each page then loaded everything again. A
  // quiet minute brings nothing now. So 'notifications' is no longer taken for one that comes by
  // itself (live.js topicsAfter) and shows where an action brings it, as it always did: marking
  // notifications read, and the alert of the four clips the conversion could not convert.
  ['GET /api/events', /^\.length$/, `${QUIET}: nothing comes by itself`, { answer: 'background (62 s)', now: 0 }],
  ['GET /api/events', /^topics\.length$/, `${QUIET}: 'notifications' comes with this action`, { answer: 'notifications read', now: 1 }],
  ['GET /api/events', /^topics\.length$/, `${QUIET}: 'notifications' comes with 'jobs'`, { answer: 'conversion', now: 2 }],
  ['GET /api/vehicles/:id/recordings', /^body\.dayMinutes$/, 'dayMinutes is new (2026-12): the minutes with footage of the one day asked for, each once'],
  ['GET /api/ui-packs', /^body\.packs\[\d+\]\.bytes$/, 'the size of a built-in interface follows every change of its pages']
];
/** Whether a difference `d` in the answer `label` of `route` is an accepted one. */
function accepted(route, label, d, { normalized = false } = {}) {
  // machine() has already reconciled valid built-in asset sizes. Any remaining
  // size difference is an uploaded pack, a missing field or an invalid value.
  if (route === 'GET /api/ui-packs' && (normalized || ![d.golden, d.actual].every(validSize))) return false;
  return ACCEPTED.some(([k, re, , only]) => k === route && re.test(d.path) && (!only || (label === `${k} ${only.answer}` && d.actual === only.now)));
}
const validSize = (n) => Number.isSafeInteger(n) && n > 0;
// Routes added after the Node server: the Node answers cannot hold them, so each is checked here
// against what it must answer, with the reason it was added (docs/api-contract.md "Routes added
// since the Node server"). A failed check fails the run as a differing route does.
const ADDED = [
  ['GET /api/changelog', "What's new (2026-11): the changelog the image carries, read-only, for any signed-in account, and the builds this account has not been shown"],
  ['POST /api/changelog/seen', "What's new (2026-11): records, in the account's record, the newest build whose changes the account has seen"],
  ['GET /api/mqtt', 'Home Assistant (2026-12): the MQTT settings (the password only as passwordSet) and the connection state, admins only'],
  ['PUT /api/mqtt', 'Home Assistant (2026-12): saves the MQTT settings and connects or disconnects; a password left out is kept for the same broker, admins only'],
  ['POST /api/vehicles/:id/policy/preview', 'Run now (2026-12): what the cleanup rule as the page shows it would move, nothing saved, admins only'],
  ['GET /api/vehicles/:id/hours', 'Footage by the hour (2026-12): one entry per clock hour of a day with footage, for any signed-in account'],
  ['POST /api/studio/durations', "The Viewer's clip lengths (2026-12): the seconds of each clip asked for, from its header, or null, for any signed-in account"]
];

/** The added routes' checks: { route: [problem...] }, empty lists when they answer as they must. */
async function checkAdded(server, password) {
  const out = Object.fromEntries(ADDED.map(([k]) => [k, []]));
  const fail = (k, why) => out[k].push(why);
  const json = (r) => { try { return JSON.parse(r.body.toString('utf8')); } catch { return null; } };
  const anon = lib.createClient({ base: server.base, ca: server.ca });
  const c = lib.createClient({ base: server.base, ca: server.ca });
  try {
    const r0 = await anon.request('GET', '/api/changelog');
    if (r0.status !== 401) fail('GET /api/changelog', `signed out: ${r0.status}, not 401`);
    await c.login('admin', password);
    const want = JSON.parse(fs.readFileSync(path.join(REPO, 'changelog.json'), 'utf8')).builds.filter((e) => Number.isSafeInteger(e.build));
    const r1 = await c.request('GET', '/api/changelog');
    const v1 = json(r1);
    if (r1.status !== 200 || !v1) fail('GET /api/changelog', `signed in: ${r1.status}`);
    else {
      const known = new Set(want.map((e) => e.build));
      // (an image's waiting entry carries its own build number: only the numbered entries are compared)
      const got = (v1.builds || []).filter((b) => known.has(b.build));
      const same = JSON.stringify(got) === JSON.stringify(want.map(({ build, date, title, changes }) => ({ build, date, title, changes })));
      if (!same) fail('GET /api/changelog', 'its builds are not changelog.json\'s');
      if (v1.seen !== null && !arg('base')) fail('GET /api/changelog', `a new account has seen ${v1.seen}`);
      if (!Array.isArray(v1.unseen)) fail('GET /api/changelog', 'no unseen list');
    }
    const newest = want[0]?.build;
    const bad = await c.request('POST', '/api/changelog/seen', { body: { build: 'x' } });
    if (bad.status !== 400) fail('POST /api/changelog/seen', `a build that is not one: ${bad.status}, not 400`);
    const r2 = await c.request('POST', '/api/changelog/seen', { body: { build: newest } });
    if (r2.status !== 200 || json(r2)?.seen !== newest) fail('POST /api/changelog/seen', `seen ${newest}: ${r2.status} ${r2.body}`);
    const r3 = await c.request('POST', '/api/changelog/seen', { body: { build: want[1]?.build } });
    if (json(r3)?.seen !== newest) fail('POST /api/changelog/seen', 'an older build moved it back');
    const v4 = json(await c.request('GET', '/api/changelog'));
    if (v4?.seen !== newest || (v4.unseen || []).length) fail('GET /api/changelog', `after seen ${newest}: seen ${v4?.seen}, unseen ${JSON.stringify(v4?.unseen)}`);
    // Home Assistant: off until set up, the password never sent back
    const m0 = await anon.request('GET', '/api/mqtt');
    if (m0.status !== 401) fail('GET /api/mqtt', `signed out: ${m0.status}, not 401`);
    const m1 = json(await c.request('GET', '/api/mqtt'));
    if (m1?.settings?.enabled !== false || m1?.status?.state !== 'off' || m1?.settings?.passwordSet !== false) fail('GET /api/mqtt', `not off at first: ${JSON.stringify(m1)}`);
    const m2r = await c.request('PUT', '/api/mqtt', { body: { host: 'broker.invalid', password: 'secret', controls: { vehicles: true } } });
    const m2 = json(m2r);
    if (m2r.status !== 200 || m2?.settings?.passwordSet !== true || 'password' in (m2?.settings || {}) || m2?.settings?.controls?.vehicles !== true || m2?.settings?.enabled !== false) fail('PUT /api/mqtt', `saved: ${m2r.status} ${m2r.body}`);
    if (m2r.body.toString('utf8').includes('secret')) fail('PUT /api/mqtt', 'the password came back');
    const m3 = await c.request('PUT', '/api/mqtt', { body: { port: 0 } });
    if (m3.status !== 400) fail('PUT /api/mqtt', `port 0: ${m3.status}, not 400`);
    const m4 = json(await c.request('PUT', '/api/mqtt', { body: { password: '', host: '', controls: { vehicles: false } } }));
    if (m4?.settings?.passwordSet !== false) fail('PUT /api/mqtt', 'an empty password did not clear it');
    // Run now's preview of a cleanup rule: answered, never saved
    const P = 'POST /api/vehicles/:id/policy/preview';
    const id = json(await c.request('GET', '/api/vehicles'))?.vehicles?.[0]?.id;
    const policy = `/api/vehicles/${id}/policy`;
    const before = json(await c.request('GET', policy))?.policy;
    const p0 = await anon.request('POST', `${policy}/preview`, { body: {} });
    if (p0.status !== 401) fail(P, `signed out: ${p0.status}, not 401`);
    const p1 = await c.request('POST', '/api/vehicles/no-such-car/policy/preview', { body: {} });
    if (p1.status !== 404) fail(P, `no such car: ${p1.status}, not 404`);
    const days = before?.keepDays?.Recent === 11 ? 12 : 11;
    const p2 = await c.request('POST', `${policy}/preview`, { body: { keepDays: { Recent: days } } });
    const v2 = json(p2);
    if (p2.status !== 200 || v2?.policy?.keepDays?.Recent !== days || typeof v2?.preview?.recordings !== 'number') fail(P, `asked: ${p2.status} ${p2.body}`);
    const after = json(await c.request('GET', policy))?.policy;
    if (!before || JSON.stringify(after) !== JSON.stringify(before)) fail(P, `the saved rule changed: ${JSON.stringify(after)}`);
    // a day by the hour: every clip of that day's recordings, in the hours they are named for
    const H = 'GET /api/vehicles/:id/hours';
    const car = `/api/vehicles/${id}`;
    const h0 = await anon.request('GET', `${car}/hours?date=2024-05-01`);
    if (h0.status !== 401) fail(H, `signed out: ${h0.status}, not 401`);
    const h1 = await c.request('GET', '/api/vehicles/no-such-car/hours?date=2024-05-01');
    if (h1.status !== 404) fail(H, `no such car: ${h1.status}, not 404`);
    const h2 = await c.request('GET', `${car}/hours`);
    if (h2.status !== 400) fail(H, `no day: ${h2.status}, not 400`);
    const day = json(await c.request('GET', `${car}/days`))?.days?.[0]?.day;
    const h3 = await c.request('GET', `${car}/hours?date=${day}`);
    const hours = json(h3)?.hours;
    if (h3.status !== 200 || !hours?.length) fail(H, `${day}: ${h3.status} ${h3.body}`);
    else if (hours.some((h) => h.map.length !== 60 || [...h.map].filter((m) => m === '1').length !== h.minutes || !h.minutes || !h.recordings.length || !h.picture)) fail(H, `${day}: ${JSON.stringify(hours)}`);
    // the lengths of clips: one entry for each path in the order asked, null for what is not a clip
    const D = 'POST /api/studio/durations';
    const durations = '/api/studio/durations';
    const d0 = await anon.request('POST', durations, { body: { paths: [] } });
    if (d0.status !== 401) fail(D, `signed out: ${d0.status}, not 401`);
    const d1 = await c.request('POST', durations, { body: { paths: Array(401).fill('/etc/hostname') } });
    if (d1.status !== 400) fail(D, `401 paths: ${d1.status}, not 400`);
    const rid = json(await c.request('GET', `${car}/recordings?date=${day}`))?.recordings?.[0]?.id;
    const rec = json(await c.request('GET', `${car}/recordings/${rid}`));
    const front = rec?.files?.map((f) => f.rel.split('/').pop()).find((n) => n.endsWith('-front.mp4'));
    if (!rec?.folderPath || !front) fail(D, `${day}: no front clip to ask for`);
    const d2 = await c.request('POST', durations, { body: { paths: ['/etc/hostname', `${rec?.folderPath}/${front}`] } });
    const lengths = json(d2)?.durations;
    if (d2.status !== 200 || lengths?.length !== 2 || lengths[0] !== null || !(lengths[1] === null || lengths[1] > 0)) fail(D, `asked: ${d2.status} ${d2.body}`);
  } catch (e) {
    for (const [k] of ADDED) if (!out[k].length) fail(k, `could not be asked: ${e.message}`);
  } finally {
    anon.close();
    c.close();
  }
  return out;
}

const AREAS = [
  ['core', /^(GET|POST|PUT|PATCH|DELETE) \/(api\/(auth|accounts|security|logs|jobs|events|changelog)|healthz)/],
  ['converter', / \/api\/converter\//],
  ['nodes', / \/(api\/nodes|node\/v1)/],
  ['can', / \/api\/(can\/|sentryusb|vehicles\/:id\/sentry-usb)/],
  ['ops', / \/(metrics|api\/(notification|notifications|health|snapshots|metrics|stats|system|support-bundle|reports|settings\/power|vehicles\/:id\/savings-by-month|updates))/],
  ['ui', / \/api\/(ui-packs|exports|vehicles\/:id\/exports|dashboards|settings$|settings\/appearance)/],
  ['viewer', / \/api\/(telemetry|scrub|speeds|places|settings\/work-limits|studio|media|vehicles\/:id\/(speeds|moments|driving|event-map|drives|archive-gaps))/],
  ['footage', / \/api\/(vehicles|bin|stars)/]
];
/**
 * What belongs to the machine the answers come from, not to the server: taken
 * out of both the frozen answer and this one before they are compared. The
 * disk's free space (its figures, and the low-space check, banner and
 * notification it raises on a nearly full disk: the answers were recorded on
 * one), the ffmpeg build, the host's own facts (HOST_FACTS), and with --other-machine (the image: the answers
 * were recorded from a server run by hand as root, on loopback, from a
 * checkout) what the container changes: the "Share set-up" note about an
 * unmounted share, the share's mount and file system, who the app runs as
 * (uid 1000 under the supervisor), the client's address (Docker's gateway)
 * and the build's branch and time.
 */
const CONTAINER_KEYS = [
  ['mounted', ['mounted', 'fsType', 'source', 'renameOverwrite', 'warning']], // a share's status (its note about an unmounted share)
  ['builtAt', ['branch', 'builtAt', 'image', 'sha', 'tag']], // the build (BUILD_INFO.json)
  ['runningAsRoot', ['runningAsRoot', 'supervised', 'uid']], // who the app runs as
  ['banKey', ['address', 'banKey']], // the client's address
  ['lastSeenAt', ['address']] // a main's address, as the worker saw it
];
const containerDrop = (o) => new Set(CONTAINER_KEYS.filter(([has]) => has in o).flatMap(([, keys]) => keys));
/**
 * The host's own facts, on any machine but the one that recorded the answers
 * (CI's runner, a developer's PC): who runs the server, the memory it has and
 * its CPU's name. Each is kept as its type, so a missing field or one of
 * another type still differs. (Route, the field's path, `*` for each item.)
 */
const HOST_FACTS = [
  ['GET /api/security', ['body', 'runningAsRoot']],
  ['GET /api/system', ['body', 'security', 'runningAsRoot']],
  ['GET /api/system', ['body', 'security', 'uid']],
  ['GET /api/settings/work-limits', ['body', 'resources', 'memoryBytes']],
  ['GET /node/v1/info', ['body', 'hardware', 'devices', '*', 'name']]
];
const typeOf = (x) => `<${x === null ? 'null' : Array.isArray(x) ? 'array' : typeof x}>`;
function hostFacts(v, route) {
  const rules = HOST_FACTS.filter(([r]) => r === route);
  if (!rules.length || !v || typeof v !== 'object') return v;
  const out = structuredClone(v);
  const put = (o, [k, ...rest]) => {
    if (!o || typeof o !== 'object') return;
    if (k === '*') { if (Array.isArray(o)) o.forEach((x) => put(x, rest)); return; }
    if (!(k in o)) return;
    if (rest.length) put(o[k], rest); else o[k] = typeOf(o[k]);
  };
  for (const [, at] of rules) put(out, at);
  return out;
}
function machine(v, route, other = flag('other-machine')) {
  let answer = hostFacts(v, route);
  // Built-in pack bytes follow the shipped UI assets (like original.zip).
  // Keep every other field, uploaded pack sizes, and missing/invalid sizes exact.
  if (route === 'GET /api/ui-packs' && Array.isArray(answer?.body?.packs)) {
    answer = structuredClone(answer);
    for (const pack of answer.body.packs) {
      if (pack?.builtin === true && validSize(pack.bytes)) pack.bytes = '<asset-bytes>';
    }
  }
  return machineOf(answer, route, other);
}
/**
 * The day the answers were recorded, and the day they are compared on: the
 * server names its log, snapshot and support bundle after today (UTC: the
 * server runs with TZ=UTC), so both read as <today>. Yesterday too, for a
 * run that crosses midnight. The fixture's footage is from 2024, so no
 * footage day is touched.
 * The archive's event files were made that day: their times read as <time>, as
 * in the answers (there they were recent, and lib.js names a recent time so).
 */
const RECORDED_DAY = '2026-11-19';
const utcDay = (ms) => new Date(ms).toISOString().slice(0, 10);
const TODAY = new RegExp([...new Set([RECORDED_DAY, utcDay(Date.now()), utcDay(Date.now() - 864e5)])].join('|'), 'g');
function machineOf(v, route, other) {
  const space = (x) => x && typeof x === 'object' && (/^space-/.test(x.id || '') || /^(health:space-|space:)/.test(x.dedupeKey || '') || /Free space on the share/.test(`${x.label || ''} ${x.title || ''}`) || (other && /^warning-/.test(x.id || '')));
  if (typeof v === 'string') {
    return v.replace(/\d+(\.\d+)? [KMGT]?B free( of \d+(\.\d+)? [KMGT]?B)?/g, '<space> free').replace(/\b(ffmpeg|ffprobe) version \S+/g, '$1 version <version>').replace(TODAY, '<today>');
  }
  if (typeof v === 'number' && v > 1e12 && v < 1e14 && utcDay(v) === RECORDED_DAY) return '<time>';
  if (Array.isArray(v)) return v.filter((x) => !space(x)).map((x) => machineOf(x, route, other));
  if (v && typeof v === 'object') {
    const drop = other ? containerDrop(v) : new Set();
    return Object.fromEntries(Object.entries(v).filter(([k]) => !drop.has(k)).map(([k, x]) => [k, machineOf(x, route, other)]));
  }
  return v;
}

const areaOf = (key) => (AREAS.find(([, re]) => re.test(key)) || ['other'])[0];

const freePort = () => new Promise((resolve) => {
  const s = net.createServer().listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => resolve(port)); });
});

const up = (base) => new Promise((resolve) => {
  // (the health check alone skips verification: it sends no password)
  const req = https.get(`${base}/healthz`, { rejectUnauthorized: false }, (res) => { res.resume(); resolve(res.statusCode === 200); });
  req.on('error', () => resolve(false));
  req.setTimeout(1000, () => { req.destroy(); resolve(false); });
});

/** The fixture archive, unpacked into <dir>. The car's own file times (2024) are kept. The times
 * the archive was made at (its folders and event.json files, November 2026) are moved forward to
 * now, keeping their order, as they were when the answers were recorded: they are the server's
 * "recent" times, never compared, and they must not age past the 30-day window. */
function unpack(dir) {
  fs.mkdirSync(dir, { recursive: true });
  const r = spawnSync('tar', ['-xJf', path.join(FROZEN, 'footage.tar.xz'), '-C', dir], { stdio: 'inherit' });
  if (r.status !== 0) throw new Error('unpacking footage.tar.xz failed (tar with xz is needed)');
  const made = [];
  const walk = (p) => {
    const st = fs.lstatSync(p);
    if (st.mtimeMs >= Date.UTC(2025, 0, 1)) made.push([p, st.mtimeMs]);
    if (st.isDirectory()) for (const name of fs.readdirSync(p)) walk(path.join(p, name));
  };
  walk(dir);
  if (!made.length) return;
  const shift = Date.now() - 60_000 - Math.max(...made.map(([, ms]) => ms));
  if (shift <= 0) return;
  // (deepest first: a folder's own time is set after the files in it)
  for (const [p, ms] of made.reverse()) fs.utimesSync(p, new Date(ms + shift), new Date(ms + shift));
}

/** The CAN Bridge device port the answers were recorded with (CAN_PORT; GET /api/can/settings shows it). */
function canPort() {
  const g = fs.readdirSync(path.join(FROZEN, 'goldens')).find((f) => /^api_can_settings\./.test(f));
  return JSON.parse(fs.readFileSync(path.join(FROZEN, 'goldens', g), 'utf8')).response.body.port.port;
}

async function startLean(bin, dir, settleMs) {
  unpack(path.join(dir, 'footage'));
  const port = await freePort();
  const child = spawn(bin, [], {
    env: {
      ...process.env, PORT: String(port), HOST: '127.0.0.1', DATA_PATH: path.join(dir, 'data'), FOOTAGE_PATH: path.join(dir, 'footage'),
      VEHICLE_NAME: 'Contract Car', RUN_DIR: path.join(dir, 'run'), UI_PASSWORD: PASSWORD, TZ: 'UTC', LOG_LEVEL: 'warn', TLS_MODE: 'auto',
      CAN_PORT: String(canPort()), APP_ROOT: REPO
    },
    stdio: ['ignore', 'ignore', fs.openSync(path.join(dir, 'lean.log'), 'a')]
  });
  const base = `https://127.0.0.1:${port}`;
  for (let i = 0; i < 300 && !(await up(base)); i++) {
    if (child.exitCode !== null) throw new Error(`the server exited (${child.exitCode}), see ${dir}/lean.log`);
    await new Promise((r) => setTimeout(r, 100));
  }
  // what a server does by itself a minute after it starts (the health
  // self-check, the first database snapshot, the CAN index pass) is done
  // before anything is compared, as it was when the answers were recorded
  if (settleMs) await new Promise((r) => setTimeout(r, settleMs));
  return { base, ca: path.join(dir, 'data', 'tls', 'ca.crt'), child };
}

async function main() {
  if (arg('unpack')) {
    unpack(path.resolve(arg('unpack')));
    // what a server started elsewhere needs to answer as the recorded one
    console.log(JSON.stringify({ footage: path.resolve(arg('unpack')), env: { VEHICLE_NAME: 'Contract Car', TZ: 'UTC', CAN_PORT: String(canPort()), UI_PASSWORD: '<SM_CONTRACT_PASSWORD>' } }));
    return 0;
  }
  const dir = path.resolve(arg('dir', null) || fs.mkdtempSync(path.join(os.tmpdir(), 'sm-frozen-')));
  fs.mkdirSync(dir, { recursive: true });
  process.env.SM_PASSWORD = PASSWORD;
  let server;
  if (arg('base')) {
    server = { base: arg('base'), ca: path.resolve(arg('ca')), child: null };
    if (!server.base.startsWith('https://')) throw new Error('--base must be https:// (a password is sent)');
    // (--settle N: the seconds the server still needs to settle, counted from now)
    if (arg('settle')) await new Promise((r) => setTimeout(r, Number(arg('settle')) * 1000));
  } else {
    const bin = path.resolve(arg('bin', process.env.LEAN_BIN || path.join(REPO, 'lean', 'target', 'release', 'sentry-lean')));
    server = await startLean(bin, dir, Number(arg('settle', 75)) * 1000);
  }
  const stop = () => { if (server.child && server.child.exitCode === null && server.child.signalCode === null) server.child.kill('SIGTERM'); };
  process.on('exit', stop);
  try {
    const goldens = path.join(FROZEN, 'goldens');
    const report = await compare({ base: server.base, ca: server.ca, goldens, 'allow-mutating': true, max: 4, machine, 'no-verdict': true });
    // the routes goldens cannot hold (live streams, tokens, random answers)
    const frozenLive = JSON.parse(fs.readFileSync(path.join(FROZEN, 'live.json'), 'utf8'));
    const now = await script(server, PASSWORD);
    if (arg('json')) fs.writeFileSync(`${arg('json')}.live.json`, JSON.stringify(now, null, 2));
    const live = compareLive(frozenLive.answers, now, machine);
    for (const [route, r] of Object.entries(live.byRoute)) {
      const into = (report.byRoute[route] ||= { same: 0, different: 0, answers: [] });
      into.same += r.same;
      into.different += r.different;
      into.answers.push(...r.answers);
      console.log(`${r.different ? 'DIFF ' : 'ok   '} ${route} (live: ${r.same + r.different} answers)`);
      for (const a of r.answers) {
        console.log(`      ${a.label}`);
        for (const d of a.diffs.slice(0, 6)) console.log(`        ${d.path}: node ${lib.brief(d.golden)}, now ${lib.brief(d.actual)}`);
      }
    }
    // differences the owner accepted: counted apart, so that anything else still shows
    for (const [route, r] of Object.entries(report.byRoute)) {
      const left = [];
      for (const a of r.answers) {
        const rest = a.diffs.filter((d) => !accepted(route, a.label, d, { normalized: true }));
        if (rest.length) left.push({ ...a, diffs: rest });
        else { r.accepted = (r.accepted || 0) + 1; r.different--; r.same++; }
      }
      r.answers = left;
    }
    const added = await checkAdded(server, PASSWORD);
    console.log('\nroutes added since the Node server:');
    for (const [k, why] of ADDED) {
      console.log(`${added[k].length ? 'DIFF ' : 'ok   '} ${k} (${why})`);
      for (const p of added[k]) console.log(`      ${p}`);
    }
    const addedFailed = ADDED.filter(([k]) => added[k].length).length;
    const contract = JSON.parse(fs.readFileSync(path.join(REPO, 'docs', 'api-contract.json'), 'utf8'));
    const index = JSON.parse(fs.readFileSync(path.join(goldens, 'index.json'), 'utf8'));
    const rows = contract.routes.map((r) => {
      const key = `${r.method} ${r.path}`;
      const got = report.byRoute[key];
      const state = got ? (got.different ? 'different' : got.accepted ? 'accepted' : 'same') : 'not compared';
      return { key, area: areaOf(key), state, why: got ? undefined : index.routes[key]?.skipped || 'no request recorded', answers: got?.answers };
    });
    const count = (s) => rows.filter((r) => r.state === s).length;
    console.log(`\n${rows.length} routes: ${count('same')} answer the same, ${count('accepted')} the same but for an accepted difference, ${count('different')} differ, ${count('not compared')} not compared`);
    const by = {};
    for (const r of rows) ((by[r.area] ||= { same: 0, accepted: [], different: [], 'not compared': [] }), r.state === 'same' ? by[r.area].same++ : by[r.area][r.state].push(r.key));
    for (const [a, v] of Object.entries(by)) {
      console.log(`\n${a}: ${v.same} same, ${v.accepted.length} accepted, ${v.different.length} differ, ${v['not compared'].length} not compared`);
      for (const k of v.accepted) console.log(`  accepted difference: ${k} (${ACCEPTED.filter(([r]) => r === k).map(([, , why]) => why).join('; ')})`);
      for (const k of v.different) console.log(`  differs: ${k}`);
      for (const k of v['not compared']) console.log(`  not compared: ${k}`);
    }
    // every route compared when the answers were frozen still is
    const was = JSON.parse(fs.readFileSync(path.join(FROZEN, 'routes.json'), 'utf8')).routes;
    const lost = rows.filter((r) => r.state === 'not compared' && was[r.key] && was[r.key] !== 'not compared').map((r) => r.key);
    const gone = Object.keys(was).filter((k) => !rows.some((r) => r.key === k));
    for (const k of lost) console.log(`  no longer compared: ${k}`);
    for (const k of gone) console.log(`  not in docs/api-contract.json any more: ${k}`);
    if (arg('json')) fs.writeFileSync(arg('json'), JSON.stringify({ rows, report }, null, 2));
    const failed = count('different') + lost.length + gone.length + addedFailed;
    console.log(`\n${failed ? 'FAIL' : 'PASS'}: ${failed ? `${count('different')} routes differ, ${lost.length + gone.length} no longer compared, ${addedFailed} added routes wrong` : 'every compared route answers as the Node server did'}`);
    return failed ? 1 : 0;
  } finally {
    // Shutdown can still write files: wait for exit before removing the folder.
    const child = server.child;
    if (child && child.exitCode === null && child.signalCode === null) {
      await new Promise((resolve) => {
        const timer = setTimeout(() => child.kill('SIGKILL'), 10000);
        child.once('exit', () => { clearTimeout(timer); resolve(); });
        stop();
      });
    }
    if (!flag('keep') && !arg('dir') && !arg('base')) {
      try { fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 }); }
      // A leftover temp folder must not change the comparison's verdict.
      catch (err) { console.warn(`Warning: could not remove ${dir} (${err.code || err.message})`); }
    }
  }
}

if (require.main === module) {
  main().then((code) => process.exit(code), (err) => {
    console.error(err.stack || err.message);
    process.exit(2);
  });
}

module.exports = { ACCEPTED, accepted, AREAS, areaOf, unpack, machine };
