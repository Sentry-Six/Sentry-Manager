'use strict';

// The Sentry interface: the first scan, a share's advice, where an alert leads, Undo after a move,
// and an Activity page that changes only the words of the conversion under way.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const S6 = path.join(ROOT, 'examples/ui-packs/sentry/web/s6');
const read = (rel) => fs.readFileSync(path.join(S6, rel), 'utf8').replace(/\r\n/g, '\n');
const load = (file) => import(pathToFileURL(file).href);
/** The code of a file from one mark to the next (the first kept, the second not). */
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}
const tick = () => new Promise((done) => setImmediate(done));
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
const car = (over = {}) => ({ id: 'car', name: 'Car', share: { healthy: true, writable: true }, inventory: null, scanning: false, ...over });

test('overview: the first scan is said, a failed one and an empty share keep their own words', async () => {
  const { overviewStatus } = await load(path.join(S6, 'status.js'));
  const first = overviewStatus({ vehicle: car({ scanning: true }) });
  assert.match(`${first.first} ${first.sub}`, /for the first time\. This can take a few minutes/);
  assert.match(overviewStatus({ vehicle: car() }).first, /for the first time/, 'it waits for its turn');
  assert.match(overviewStatus({ vehicle: car({ inventory: { recordings: 0, lastDay: null }, scanning: true }) }).first, /No footage has been found yet/);
  assert.match(overviewStatus({ vehicle: car({ scanning: true, scanError: 'Not mounted.' }) }).first, /can't be read/);
});

test('footage: why no day is shown', async () => {
  const status = await load(path.join(S6, 'status.js'));
  const why = (v, f = {}, d = {}) => new Function('v', 'f', 'driveGone', 'firstScan', 'FIRST_SCAN', 'FIRST_SCAN_MORE', `${between(read('pages/footage.js'), '  function noDays(d) {', '  // The days as last read')}; return noDays;`)(
    v, { category: 'all', prot: '', from: '', to: '', ...f }, () => false, status.firstScan, status.FIRST_SCAN, status.FIRST_SCAN_MORE)(d);
  const known = car({ inventory: { recordings: 0 } });
  assert.match(why(car({ scanning: true })), /for the first time/);
  assert.match(why(car()), /for the first time/);
  assert.equal(why(known), 'No footage has been found yet.');
  assert.equal(why(known, { prot: '1' }), 'No footage matches these filters.');
  assert.equal(why(car({ scanning: true }), {}, { error: 'The share is away.' }), 'The share is away.');
  assert.equal(why(car({ scanError: 'Not mounted.' })), 'Not mounted.');
});

test('a share that is away or read-only shows the server\'s advice once', async () => {
  const { overviewStatus } = await load(path.join(S6, 'status.js'));
  const share = { lastError: 'Mount failed: mount error(13)', hint: 'Permission denied: check the password.' };
  for (const more of [{ healthy: false }, { healthy: true, writable: false }]) {
    assert.equal(overviewStatus({ vehicle: car({ share: { ...share, ...more } }) }).sub, 'Mount failed: mount error(13). Permission denied: check the password.');
  }
  assert.equal(overviewStatus({ vehicle: car({ share: { ...share, healthy: true, writable: false, full: true } }) }).sub, '');
  assert.equal(overviewStatus({ vehicle: car({ share: { healthy: false } }) }).sub, 'The share has not been checked yet.');
  assert.match(read('pages/footage.js'), /esc\(shareTrouble\(v\.share\)\)/);
  assert.match(read('pages/settings.js'), /esc\(shareTrouble\(v\.share\)\)/);
});

test('notifications: an address for every target, and the page is opened for the alert\'s own car', async () => {
  const { ALERT_TARGETS } = await load(path.join(ROOT, 'web/alertLinks.js'));
  const src = read('pages/notifications.js');
  const PLACE = new Function(`${between(src, 'const PLACE = {', '/** open: ')}; return PLACE;`)();
  assert.deepEqual(Object.keys(PLACE).sort(), [...ALERT_TARGETS].sort());
  assert.equal(PLACE.vehicle('a/b'), '#/settings/vehicle/a%2Fb');
  const did = [];
  const location = { hash: '#/overview' };
  const openFor = new Function('location', 'selectVehicle', 'render', `${between(read('main.js'), 'export function openFor(', 'export const pages').replace('export ', '')}; return openFor;`)(
    location, (id) => { did.push(['car', id, location.hash]); return id === 'b'; }, (changed) => did.push(['draw', changed]));
  openFor('b', '#/encoder');
  assert.deepEqual([did.splice(0), location.hash], [[['car', 'b', '#/overview']], '#/encoder'], 'the car first; the new address draws the page');
  openFor('b', '#/encoder');
  assert.deepEqual(did.splice(0).at(-1), ['draw', true], 'the page is open already, for another car');
  openFor(null, '#/encoder');
  assert.equal(did.length, 1);
});

test('footage check: the day of a broken clip is a link for its own car, an unknown day is not', () => {
  const problemDay = new Function('esc', 'dayLabel', `${between(read('pages/health.js'), '    const problemDay =', '    // while a check runs')}; return problemDay;`)(esc, (d) => d || 'Date unknown');
  const html = problemDay({ id: 'b"' }, '2026-12-20');
  assert.match(html, /href="#\/footage\?from=2026-12-20&to=2026-12-20" data-open-day="b&#34;"/);
  assert.equal(problemDay({ id: 'b' }, null), 'Date unknown');
});

test('footage: Undo is offered for what can be taken back, else the Recycle Bin', () => {
  const src = read('pages/footage.js');
  const move = between(src, '    const moved = out.moved || [];', '  // (Undo works after');
  const says = (out, part = null) => {
    let said;
    new Function('out', 'part', 'toast', 'f', 'flow', 'car', 'putBack', 'draw', 'UNDO_MOST', 'UNDO_MS', 'OPEN_BIN', 'SPACE_LATER', 'plural', 'movingText', 'size', `return (async () => { ${move.slice(0, move.lastIndexOf('}'))} })();`)(
      out, part, (text, bad, action) => { said = { text, action: action?.label || null }; }, {}, { recs: [] }, 'car', () => {}, async () => {}, 50, 1, { label: 'Open Recycle Bin' }, 'SPACE.', (n, w) => `${n || 0} ${w}`, () => 'minutes', String);
    return said;
  };
  assert.deepEqual(says({ moved: ['a'] }), { text: '1 recording moved to the Recycle Bin. SPACE.', action: 'Undo' });
  assert.match(says({ moved: ['a'], can: { removed: 3 } }).text, /Undo brings back only the footage\. SPACE\.$/);
  assert.equal(says({ moved: ['a'] }, {}).action, 'Open Recycle Bin', 'a job still moves the rest');
  assert.equal(says({ moved: Array(51).fill('a') }).action, 'Open Recycle Bin');
  assert.deepEqual(says({ moved: [], skipped: ['a'] }), { text: '0 recording moved to the Recycle Bin. 1 skipped.', action: null });
});

test('a message with a button runs it once, and stays while the button has the focus', async () => {
  const later = [];
  const made = [];
  const node = () => { const n = { kids: [], append(x) { this.kids.push(x); }, remove() { this.gone = true; }, contains(x) { return this.kids.includes(x); } }; made.push(n); return n; };
  const document = { activeElement: null, createElement: node, getElementById: () => ({ append() {} }) };
  const toast = new Function('document', 'setTimeout', 'OFFLINE_TEXT', 'act', `${between(read('core.js'), 'export function toast(', 'export function confirmDialog').replace('export ', '')}; return toast;`)(
    document, (fn, ms) => later.push({ fn, ms }), '', (fn) => fn);
  let runs = 0;
  toast('Moved.', false, { label: 'Undo', ms: 10000, run: () => { runs++; } });
  const [el, button] = made;
  assert.deepEqual([button.textContent, later[0].ms], ['Undo', 10000]);
  document.activeElement = button;
  later.shift().fn();
  assert.ok(!el.gone);
  document.activeElement = null;
  later.shift().fn();
  assert.ok(el.gone);
  await button.onclick();
  assert.equal(runs, 1);
  toast('Saved.');
  assert.deepEqual([later[0].ms, made.length], [6000, 3], 'a plain message is as before');
});

test('footage: the days are read a few at a time, never more than 6 at once', async () => {
  const loop = between(read('pages/footage.js'), '    for (let i = 0; i < d.days.length; i += 6) {', '    if (!valid() || ticket !== drawSeq) return;\n    const pager');
  const held = [];
  let most = 0;
  const records = (day) => new Promise((done) => { held.push(() => done(day)); most = Math.max(most, held.length); });
  const days = Array.from({ length: 30 }, (_, i) => ({ day: `d${i}` }));
  let alive = true;
  let done = false;
  const go = () => new Function('d', 'f', 'records', 'hours', 'byHour', 'valid', `const ticket = 1, drawSeq = 1; return (async () => { ${loop} })();`)(
    { days }, { expanded: new Set(), selecting: true }, records, null, () => false, () => alive).then(() => { done = true; });
  const reading = go();
  let rounds = 0;
  while (!done && rounds < 40) {
    if (held.length) rounds++;
    held.splice(0).forEach((fn) => fn());
    await tick();
  }
  await reading;
  assert.deepEqual([rounds, most], [5, 6]);
  // a page that was left asks for no more
  go();
  alive = false;
  held.splice(0).forEach((fn) => fn());
  await tick();
  assert.equal(held.length, 0);
});

/** The Activity page's drawing, with a page of its own: writes counts how often a part was drawn anew. */
async function activity() {
  const format = await load(path.join(S6, 'format.js'));
  const jobs = await load(path.join(S6, 'jobs.js'));
  // the real memory of who pressed Pause, as the page uses it
  const pauses = new Function('ACTIVE', `const pauseAsked = new Set();
    ${between(read('convert.js'), 'export function notePause(', 'export const STATE_WORDS').replace(/export /g, '')}
    return { notePause, pausing };`)(new Set(['encoding', 'paused']));
  const writes = { head: 0, converting: 0, lists: 0 };
  const node = () => ({
    dataset: {}, hidden: false, textContent: '', kids: {}, html: '',
    get innerHTML() { return this.html; },
    set innerHTML(x) { this.html = x; this.kids = {}; if (this.name) writes[this.name]++; },
    querySelector(s) { return (this.kids[s] ||= Object.assign(node(), { name: { '[data-head]': 'head', '[data-converting]': 'converting', '[data-lists]': 'lists' }[s] })); }
  });
  const el = node();
  const document = { hidden: false };
  const sent = [];
  const timers = [];
  let now = 1e6;
  const src = read('pages/activity.js');
  const page = new Function('el', 'document', 'esc', 'format', 'jobPage', 'Date', 'setTimeout', 'clearTimeout', 'invoke', 'pauses', `
    const { plural, dayLabel, dayKey, timeLabel, duration, size } = format, { describeJob, jobProgress } = jobPage, { notePause, pausing } = pauses, STATE_WORDS = { paused: 'Paused' };
    const ACTIVE = new Set(['encoding', 'paused']), PAUSED = new Set(['paused']), counts = (s) => s.counts, hardwareLabel = () => '', icon = () => '';
    class Pace { read() { return { perMinute: null, leftMs: null }; } }
    const alive = () => true, act = (fn) => fn, api = null, admin = true, state = { h24: true }, v = { id: 'car', name: 'Car' };
    const confirmDialog = async () => true;
    let stopped = false, jobs = [], downloads = {}, speed = {}, snapshot = null, encoder = null, shown = true, loads = 0;
    const load = () => { loads++; };
    ${between(src, '  const pace = new Pace(),', '  async function load() {')}
    return { draw, press: el.onclick, loads: () => loads, jobs: (list) => { jobs = list; draw(); }, step: (s) => { snapshot = s; followed(); } };`)(
    el, document, esc, format, jobs, class extends Date { static now() { return now; } }, (fn) => timers.push(fn), () => { timers.length = 0; }, async (name) => sent.push(name), pauses);
  const snap = (done, over = {}) => ({ id: 'j', state: 'encoding', config: { vehicleId: 'car' }, createdAt: 1e6, counts: { total: 100, done }, ...over });
  const card = () => el.querySelector('[data-converting]');
  return { el, page, snap, writes, document, sent, timers, card, count: () => card().querySelector('[data-count]').textContent, later: (ms) => { now += ms; } };
}

test('activity: the steps of a conversion change its words only, at most once a second', async () => {
  const x = await activity();
  x.page.jobs(Array.from({ length: 200 }, (_, i) => ({ id: `${i}`, type: 'trash', status: 'done', startedAt: 1e6, finishedAt: 2e6 })));
  x.page.step(x.snap(0));
  const pause = x.card().querySelector('[data-command="pause"]');
  const before = { ...x.writes };
  for (let i = 1; i <= 20; i++) { x.later(20); x.page.step(x.snap(i)); }
  assert.equal(x.count(), '0 of 100 clips · 0%');
  assert.equal(x.timers.length, 1);
  x.later(1000);
  x.timers.shift()();
  assert.equal(x.count(), '20 of 100 clips · 20%', 'the newest one');
  assert.deepEqual(x.writes, before, 'nothing is drawn anew');
  assert.equal(x.card().querySelector('[data-command="pause"]'), pause);
  // paused: at once, on the same button
  x.page.step(x.snap(20, { state: 'paused' }));
  assert.deepEqual([pause.textContent, pause.dataset.command, x.writes.converting], ['Resume', 'resume', before.converting]);
  await x.page.press({ target: { closest: () => ({ hasAttribute: () => false, dataset: pause.dataset }) } });
  assert.deepEqual(x.sent, ['resume']);
});

test('activity: a hidden page draws nothing, and one that ended leaves for the history', async () => {
  const x = await activity();
  x.page.jobs([{ id: 'c', type: 'conversion', status: 'running', startedAt: 1e6 }]);
  x.page.step(x.snap(1));
  assert.doesNotMatch(x.el.querySelector('[data-lists]').innerHTML, /<article/, 'the card stands for its row');
  const before = { ...x.writes };
  x.document.hidden = true;
  x.later(5000);
  x.page.step(x.snap(9));
  x.page.step(x.snap(100, { state: 'completed' }));
  assert.deepEqual([x.writes, x.count(), x.timers.length], [before, '1 of 100 clips · 1%', 0]);
  x.document.hidden = false;
  x.page.step(x.snap(100, { state: 'completed' }));
  assert.equal(x.card().innerHTML, '');
  assert.match(x.el.querySelector('[data-lists]').innerHTML, /<article/);
  assert.equal(x.page.loads(), 1, 'the jobs are read again at once');
});

test('the bin is asked for without file paths, and the cleanup page says which clock and whether the rule is on', () => {
  assert.match(read('pages/bin.js'), /'\/api\/bin\?brief=1&vehicle='/);
  const cleanup = read('pages/settings/cleanup.js');
  assert.match(cleanup, /<p class="muted" data-server-clock hidden><\/p>/);
  assert.match(cleanup, /fillServerClock\(page, \{ h24:/);
  assert.match(cleanup, /preview\.recordings && !next\.off \? ' amber' : ''/);
  assert.match(read('pages/settings.js'), /h24: \(\) => state\.h24,\n\s*classes: \{/);
});

test('updates: the commands stand in the page as the shared block, none for a copy built from source', async () => {
  const bl = await load(path.join(ROOT, 'web/buildLabel.js'));
  const card = new Function('esc', 'when', `${between(read('pages/settings/forms.js'), '  function updatesCard(u, bl) {', '  function securityCard(')}; return updatesCard;`)(esc, String);
  for (const enabled of [true, false]) {
    assert.match(card({ enabled, image: 'ghcr.io/x/y', tag: 'latest' }, bl), /<\/p>\s*<div data-update-how>[\s\S]*data-update-copy[\s\S]*TrueNAS/);
    assert.doesNotMatch(card({ enabled }, bl), /docker/);
  }
  assert.match(read('pages/settings.js'), /bl\.wireUpdateHow\(box\);/);
});

test('the page makes room for the updated bar and tells it that the server is back', () => {
  const src = read('main.js');
  assert.match(src, /'sentry-health-bar', 'sentry-app-updated'\]/);
  assert.match(between(src, "events.addEventListener('open'", "events.addEventListener('error'"), /if \(eventsOpened\) \{[\s\S]*new Event\('sentry-live-again'\)\);\n\s*\}\n\s*eventsOpened = true;/);
});
