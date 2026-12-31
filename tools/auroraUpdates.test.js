'use strict';

// Aurora: working time without pauses, a speed test's number on the right device, several items
// restored from the Recycle Bin, the day after a deleted one, the recording a clip is in, an
// alert's button, the next clip's driving data ahead of time, and a message with a button.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8').replace(/\r\n/g, '\n');
const aurora = (rel) => read(`examples/ui-packs/aurora/web/aurora/${rel}`);
const plain = (src) => src.replace(/^import .*$/gm, '').replace(/^export /gm, '');
const tick = () => new Promise((r) => setTimeout(r, 5));
/** The code of a file between two marks (the first kept, the second not). */
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}

test('pauses do not count as working time', () => {
  const { Pace, workingMs } = new Function('invoke', 'CLIENT_ID', 'errorWords', `${plain(aurora('conv.js'))}\nreturn { Pace, workingMs };`)(null, 'c', String);
  const H = 3600000;
  const now = Date.now();
  const job = { id: 'j', state: 'encoding', createdAt: now - 24 * H, updatedAt: now, pausedMs: 18 * H };
  assert.equal(workingMs(job, now), 6 * H);
  // (an older job has no pausedMs)
  assert.equal(workingMs({ ...job, pausedMs: undefined }, now), 24 * H);
  // paused now: the numbers stand still
  const paused = { ...job, state: 'paused', updatedAt: now - 2 * H };
  assert.equal(workingMs(paused, now), 4 * H);
  assert.equal(workingMs(paused, now + H), 4 * H);
  assert.equal(workingMs({ ...job, state: 'completed', updatedAt: now - H }, now), 5 * H);
  assert.equal(workingMs(null), 0);
  const items = [...Array(50).fill('completed'), ...Array(50).fill('queued')].map((state, i) => ({ id: String(i), kind: 'video', state }));
  const read1 = new Pace().read({ ...job, items, itemCount: 100, itemStateCounts: { queued: 50, completed: 50, skipped: 0, failed: 0, active: 0 } });
  assert.ok(Math.abs(read1.leftMs / H - 6) < 0.1, `about 6 h left, not 24: ${read1.leftMs / H}`);
  // A trimmed list can contain only sidecars. The totals for videos still determine the time.
  const trimmed = new Pace().read({ ...job, items: [{ id: 'event', kind: 'asset', state: 'completed' }],
    itemStateCounts: { queued: 50, completed: 51 }, videoStateCounts: { queued: 50, completed: 50 } });
  assert.ok(Math.abs(trimmed.leftMs / H - 6) < 0.1, 'use video totals even when the visible row is a sidecar');
});

test('a speed test\'s number goes to the device it measured', () => {
  const src = between(aurora('pages/encoder.js'), '    function benchDevice(use) {', '    // ---------- data ----------');
  const devices = [{ id: 'gpu0', kind: 'nvidia' }, { id: 'gpu1', kind: 'nvidia' }, { id: 'cpu', kind: 'cpu' }];
  const of = (use, answer = { defaultDevice: 'gpu0', defaultDevices: { h265: 'gpu0', av1: 'gpu1' } }) => new Function('devices', 'devAnswer', `${src}\nreturn benchDevice;`)(devices, answer)(use)?.id ?? null;
  assert.equal(of({ useDevice: 'gpu1', useCodec: 'h265' }), 'gpu1');
  assert.equal(of({ useDevice: '', useCodec: 'av1' }), 'gpu1');
  assert.equal(of({ useDevice: '', useCodec: 'h265' }, { defaultDevice: 'gpu0', defaultDevices: null }), 'gpu0');
  assert.equal(of({ useDevice: '', useCodec: 'h265', useCpu: '' }), 'cpu');
  assert.equal(of({ useDevice: 'gone', useCodec: 'h265' }), null, 'one that is not connected gets no number');
});

test('several items are restored one by one, and one that fails does not stop the rest', async () => {
  const src = between(aurora('pages/bin.js'), '    async function restoreAll(ids) {', "    actions.addEventListener('change'");
  const answers = { a: { restored: 2 }, b: new Error('The share is away.'), c: { restored: 1, conflicts: 1, protected: true }, d: { restored: 3 } };
  const seen = { posts: [], says: [], loads: 0, during: [] };
  const box = { disabled: false };
  const body = { querySelectorAll: () => [box] };
  const actions = { querySelectorAll: () => [] };
  const page = new Function('body', 'actions', 'api', 'toast', 'seen', `
    let working = false, asked = 0, dead = false; const picked = new Set(['a', 'b', 'c', 'd']);
    const $ = () => null, drawPicked = () => {}, KEPT_SAFE = ' Kept safe.', plural = (n, w) => n + ' ' + w + (n === 1 ? '' : 's');
    const loadVehicles = async () => {}, show = async () => { seen.loads++; seen.during.push(working); };
    ${src}
    return { restoreAll, picked };`)(body, actions, async (url) => {
    const id = url.split('/')[3];
    seen.posts.push(id);
    if (answers[id] instanceof Error) throw answers[id];
    return answers[id];
  }, (text, kind) => seen.says.push([text, kind]), seen);
  await page.restoreAll(['a', 'b', 'c', 'd']);
  assert.deepEqual(seen.posts, ['a', 'b', 'c', 'd']);
  assert.deepEqual([...page.picked], ['b', 'c']);
  assert.deepEqual([seen.loads, seen.during, box.disabled], [1, [false], true]);
  assert.equal(seen.says.length, 1);
  assert.match(seen.says[0][0], /^Restored 2 items; 2 items not or only partly: 1 file could not be .*; The share is away\. Kept safe\.$/);
  assert.equal(seen.says[0][1], 'bad');
  // the list asks for counts, not for every file's path
  assert.match(aurora('pages/bin.js'), /\/api\/bin\?brief=1/);
});

test('after a day is deleted the day beside it opens, once it is gone', async () => {
  const src = between(aurora('pages/footage.js'), 'let daySeq = 0;', 'function drawStrip()');
  const beside = between(aurora('pages/footage.js'), '    function dayBeside(day, through) {', '    async function trash(ids) {');
  let all = ['2026-12-09', '2026-12-08', '2026-12-07', '2026-12-06'];
  const moved = [];
  const p = new Function('api', 'v', 'PAGE', 'q', 'drawStrip', 'history', `let days = [], total = 0, dates = [], meta = null, dead = false, chosen = '2026-12-08';
    ${src} ${beside}
    return { loadDays, dayBeside, get chosen() { return chosen; }, set chosen(d) { chosen = d; } };`)(
    async () => ({ days: all.map((day) => ({ day })), dates: all, total: all.length }), { id: 'a' }, 30, (x) => new URLSearchParams(x), () => {}, { replaceState: (_, __, to) => moved.push(to) });
  await p.loadDays();
  p.dayBeside('2026-12-08', false);
  await p.loadDays();
  assert.equal(p.chosen, '2026-12-08', 'still there while the job works');
  all = all.filter((d) => d !== '2026-12-08');
  await p.loadDays();
  assert.equal(p.chosen, '2026-12-07', 'the next older day');
  assert.deepEqual(moved, ['#/footage/2026-12-07']);
  // through this date: everything older goes too, so the next newer one
  p.dayBeside('2026-12-07', true);
  all = ['2026-12-09'];
  await p.loadDays();
  assert.equal(p.chosen, '2026-12-09');
  // another day chosen meanwhile stays
  all = ['2026-12-09', '2026-12-05', '2026-12-04'];
  await p.loadDays();
  p.dayBeside('2026-12-09', false);
  p.chosen = '2026-12-04';
  all = ['2026-12-05', '2026-12-04'];
  await p.loadDays();
  assert.equal(p.chosen, '2026-12-04');
});

test('the recording a clip is in', () => {
  const recordingAt = new Function(`${plain(between(aurora('pages/footage.js'), 'export function recordingAt(', 'const thumb = '))} return recordingAt;`)();
  const recs = [
    { id: 'drive', start: '2026-12-01 09:00:00', end: '2026-12-01 10:30:00' },
    { id: 'event', start: '2026-12-01 10:00:00', end: '2026-12-01 10:09:00' },
    { id: 'files', start: '2026-12-01 10:05:00', end: '2026-12-01 10:05:00', clipCount: 0 }
  ];
  assert.equal(recordingAt(recs, '2026-12-01_10-05-00').id, 'event');
  assert.equal(recordingAt(recs, '2026-12-01_10-30-00').id, 'drive');
  assert.equal(recordingAt(recs, '2026-12-01_10-31-00'), null);
  assert.equal(recordingAt(recs, 'nonsense'), null);
});

test('Show in Footage marks the recording that was watched, not an event inside it', () => {
  const footage = aurora('pages/footage.js');
  const recordingAt = new Function(`${plain(between(footage, 'export function recordingAt(', 'const thumb = '))} return recordingAt;`)();
  const recs = [{ id: 'drive 1', start: '2026-12-01 10:00:00', end: '2026-12-01 10:40:00' }, { id: 'event', start: '2026-12-01 10:20:00', end: '2026-12-01 10:30:00' }];
  const href = /if \(c\) foot\.href = (.*);\n/.exec(aurora('pages/viewer.js'))[1];
  const link = (rec) => new Function('c', 'rec', 'day', `return ${href};`)({ key: '2026-12-01_10-22-00' }, rec, '2026-12-01');
  const pick = /const r = (at && shown === 'recordings' .*);\n/.exec(footage)[1];
  const marked = (hash) => {
    const query = new URLSearchParams(hash.split('?')[1]);
    return new Function('at', 'atRec', 'shown', 'recs', 'recordingAt', `return ${pick};`)(query.get('at') || '', query.get('rec') || '', 'recordings', recs, recordingAt)?.id;
  };
  assert.equal(marked(link({ id: 'drive 1', day: '2026-12-01' })), 'drive 1');
  assert.equal(marked(link({ id: 'deleted', day: '2026-12-01' })), 'event', 'gone meanwhile: the one with that clip');
  assert.equal(marked(link(null)), 'event');
});

test('a filter picked on a day opened with every kind of footage is there again on Back', () => {
  const start = /let filt = (.*);\n/.exec(aurora('pages/footage.js'))[1];
  const keep = { category: 'Sentry', protectedOnly: false };
  const filt = (query, back = null) => new Function('back', 'at', 'ctx', 'keep', `return ${start};`)(back, new URLSearchParams(query).get('at') || '', { query: new URLSearchParams(query) }, keep).category;
  assert.equal(filt('all=1'), 'all');
  assert.equal(filt('at=x'), 'all');
  assert.equal(filt(''), 'Sentry');
  assert.equal(filt('all=1', { more: { all: false } }), 'Sentry');
  assert.equal(filt('all=1', { more: { all: true } }), 'all');
  assert.equal(filt('', { more: { all: false } }), 'Sentry');
});

test('an alert\'s button goes to its page, for its vehicle', async () => {
  const { alertLink, ALERT_TARGETS } = await import(pathToFileURL(path.join(ROOT, 'web/alertLinks.js')).href);
  const kept = { 'bin-scope': 'one' };
  const chosen = [];
  const { alertButton, pickAlertCar, HREF } = new Function('alertLink', 'esc', 'state', 'setVehicle', 'store', `${plain(aurora('alertButton.js'))}\nreturn { alertButton, pickAlertCar, HREF };`)(
    alertLink, (s) => String(s).replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;'), { vehicles: [{ id: 'one' }, { id: 'two' }] }, (id) => chosen.push(id), { get: (k, d) => kept[k] ?? d, set: (k, x) => { kept[k] = x; } });
  for (const t of ALERT_TARGETS) assert.match(HREF[t]('x'), /^#\//, t);
  const html = alertButton({ kind: 'share', vehicleId: 'two"<' }, { admin: true });
  assert.match(html, /href="#\/settings\/vehicles\/two%22%3C"/);
  assert.match(html, /data-alert-car="two&quot;&lt;"/);
  assert.equal(alertButton({ kind: 'conversion' }), '', 'not for an account that can only watch');
  assert.equal(alertButton({ kind: 'server' }, { admin: true, here: 'server' }), '');
  assert.equal(alertButton({ kind: 'something new' }, { admin: true }), '');
  const press = (alertTo, alertCar) => pickAlertCar({ target: { closest: () => ({ dataset: { alertTo, alertCar } }) } });
  press('bin', 'two');
  press('footage', 'gone');
  press('updates', '');
  assert.deepEqual([chosen, kept['bin-scope']], [['two'], 'two']);
});

test('the next clip\'s driving data is asked for before it starts, and a failure is ignored', async () => {
  const src = aurora('pages/viewer.js');
  const asked = [];
  const p = new Function('tele', 'map', `
    ${between(src, 'const dataPath = ', 'const media = ')}
    let dead = false, telem = null, telemFor = null, index = 0; const routed = new Set(), paintHud = () => {};
    const clips = [{ key: 'a', cams: { front: 'a-front' } }, { key: 'b', cams: { back: 'b-back' } }, { key: 'c', cams: { front: 'c-front' } }];
    ${between(src, '    function dataAhead(next) {', '    const routed = new Set();')}
    return { loadTelemetry, open: (i) => { index = i; return loadTelemetry(); }, get telem() { return telem; } };`)(
    { load: async (x) => { asked.push(x); if (x === 'b-back' && asked.length === 2) throw new Error('503'); return { rec: x }; } }, { addRoute() {} });
  await p.loadTelemetry();
  await tick();
  assert.deepEqual(asked, ['a-front', 'b-back']);
  assert.deepEqual(p.telem, { rec: 'a-front' });
  await p.open(1);
  assert.deepEqual(p.telem, { rec: 'b-back' });
  // the last clip has none after it
  asked.length = 0;
  await p.open(2);
  assert.deepEqual(asked, ['c-front']);
  // again in the last seconds, with the next clip's videos
  assert.match(src, /ahead\.follow\(vids\[master\], \(\) => \{ const next = clips\[index \+ 1\]; dataAhead\(next\);/);
});

test('a message can carry one button', async () => {
  const src = between(aurora('core.js'), 'export function toast(', '// ---------- dialogs ----------').replace('export ', '');
  const node = (tag) => ({
    tag, kids: [], on: {}, gone: false, isConnected: true, classList: { add() {} }, setAttribute() {}, contains: () => false,
    text: { textContent: '' }, querySelector() { return this.text; }, append(x) { this.kids.push(x); }, remove() { this.gone = true; this.isConnected = false; },
    addEventListener(type, f) { this.on[type] = f; }, get children() { return this.kids; }, get firstElementChild() { return this.kids[0]; }
  });
  const box = node('div');
  const waits = [];
  const toast = new Function('$', 'document', 'icon', 'setTimeout', 'UNDO_MS', `${src}\nreturn toast;`)(() => box, { createElement: node, activeElement: null }, () => '', (_, ms) => waits.push(ms), 10000);
  let ran = 0;
  toast('Moved.', 'ok', { label: 'Undo', run: () => { ran++; } });
  toast('Plain.');
  const [made, plainOne] = box.kids;
  assert.equal(made.kids[0].textContent, 'Undo');
  assert.equal(made.kids[0].type, 'button');
  made.kids[0].on.click();
  assert.deepEqual([ran, made.gone, plainOne.kids.length], [1, true, 0]);
  assert.deepEqual(waits, [10000, 4500]);
});

test('Play in Footage plays, the speed stays, and only a day in the address offers to go on', () => {
  const viewer = aurora('pages/viewer.js');
  const footage = aurora('pages/footage.js');
  assert.match(footage, /play: \(h\) => `\$\{open\(h\)\}&autoplay=1`, export: \(h\) => `\$\{open\(h\)\}&export=1`/);
  assert.match(aurora('pages/sky.js'), /href="#\/viewer\?autoplay=1">\$\{icon\('play'\)\} Play latest/);
  assert.match(viewer, /store\.set\('speed', s\)/);
  const offer = /offerResume: (.*)\n/.exec(viewer)[1];
  const says = (params, query = '') => new Function('params', 'query', `return ${offer};`)(params, new URLSearchParams(query));
  assert.equal(says([]), true);
  assert.equal(says(['car', 'day', '2026-12-01'], 'autoplay=1'), '2026-12-01');
  assert.equal(says(['car', 'day', '2026-12-01'], 'hour=15'), false);
  assert.equal(says(['car', 'day', '2026-12-01'], 'at=x~1'), false);
  assert.equal(says(['car', 'some-recording']), false);
});
