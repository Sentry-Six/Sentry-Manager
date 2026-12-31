'use strict';

// The Sentry interface: what its Overview says about space, missing days and a job, and what its
// pages read again, send or keep.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const S6 = path.join(__dirname, '..', 'examples/ui-packs/sentry/web/s6');
const read = (rel) => fs.readFileSync(path.join(S6, rel), 'utf8').replace(/\r\n/g, '\n');
const load = (rel) => import(pathToFileURL(path.join(S6, rel)).href);
/** The code of a file from one mark to the next (the first kept, the second not). */
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}
const tick = () => new Promise((done) => setImmediate(done));

const now = new Date(2026, 11, 21, 12);
const ago = (n) => {
  const d = new Date(now);
  d.setDate(d.getDate() - n);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
};
const day = (n) => ({ day: ago(n), recordings: 2, byCategory: {} });
const car = (over = {}) => ({ id: 'car', name: 'Car', share: { healthy: true, writable: true }, inventory: { lastDay: ago(0) }, ...over });

test('overview: footage that could be read only in part is not called safe', async () => {
  const { overviewStatus } = await load('status.js');
  const out = overviewStatus({ vehicle: car({ scanPartial: '1 folder could not be read.' }), days: [day(0), day(1)], now });
  assert.equal(out.tone, 'warn');
  assert.equal(out.sub, '1 folder could not be read.');
  assert.doesNotMatch(out.first + out.second, /safe|Nothing needs you/);
  assert.match(overviewStatus({ vehicle: car(), days: [day(0), day(1)], now }).first, /safe/);
});

test('overview: days a cleanup rule or a person emptied are not missing', async () => {
  const { attentionItems } = await load('status.js');
  const missing = (vehicle, days, removedDays) => attentionItems({ vehicle, days, removedDays, now }).filter((x) => x.kind === 'missing').map((x) => x.title);
  const week = [0, 1, 2, 3, 4, 5, 6].map(day);
  const rule = (over) => car({ policy: { enabled: true, keepDays: { Recent: 7 }, maxGB: null, ...over } });
  assert.deepEqual(missing(car(), [...week, day(25)]), ['No footage on 18 recent days']);
  assert.deepEqual(missing(rule(), [...week, day(25)]), []);
  assert.deepEqual(missing(rule({ enabled: false }), [...week, day(25)]), ['No footage on 18 recent days']);
  const gap = week.filter((d) => d.day !== ago(3));
  assert.deepEqual(missing(rule(), [...gap, day(25)]), ['No footage on 1 recent day']);
  assert.deepEqual(missing(rule({ maxGB: 100 }), [...gap, day(25)]), []);
  assert.deepEqual(missing(car(), gap), ['No footage on 1 recent day']);
  assert.deepEqual(missing(car(), gap, [ago(3)]), []);
  // a clip named before the car set its clock does not make a new archive an old one
  assert.deepEqual(missing(car(), [...week, { day: '1970-01-01', recordings: 1, byCategory: {} }]), []);
});

test('overview: a share the cleanup rules keep from filling does not run out', async () => {
  const { spaceTone, overviewStatus } = await load('status.js');
  const storage = { free: 9, total: 100, perDay: 1, daysLeft: 10 };
  const checks = [{ id: 'space-car', status: 'warn' }];
  assert.equal(spaceTone({ id: 'car', storage }), 'bad');
  assert.equal(spaceTone({ id: 'car', storage: { ...storage, capped: true } }), 'ok');
  assert.match(overviewStatus({ vehicle: car({ storage }), checks, days: [day(0)], now }).second, /runs out in about 10 days/);
  assert.doesNotMatch(overviewStatus({ vehicle: car({ storage: { ...storage, capped: true } }), checks, days: [day(0)], now }).second, /runs out/);
});

test('overview: a job that starts or ends draws it again, a job\'s own steps do not', async () => {
  const src = read('main.js');
  const code = between(src, 'const onOverview =', 'let eventsRetry');
  const draws = [];
  const sent = [];
  const location = { hash: '#/overview' };
  const { activeJobs } = await load('status.js');
  const state = { activeJobs: 0 };
  let jobs = [{ vehicleId: 'car', status: 'running' }, { vehicleId: 'car', status: 'done' }, { vehicleId: 'other', status: 'running' }];
  // (a redraw stores the number it shows, as the page does)
  const render = () => new Promise((done) => draws.push(() => { state.activeJobs = activeJobs(jobs, 'car'); done(); }));
  const onChanged = new Function('location', 'render', 'refresh', 'window', 'CustomEvent', 'offline', 'toast', 'api', 'current', 'state', 'activeJobs', `${code}; return onChanged;`)(
    location, render, async () => {}, { dispatchEvent: () => sent.push(1) }, class {}, () => false, () => {}, async () => ({ jobs }), () => ({ id: 'car' }), state, activeJobs);
  onChanged(['jobs', 'bin']);
  await tick();
  assert.deepEqual([draws.length, sent.length], [1, 1]);
  onChanged(['jobs']);
  onChanged(['jobs']);
  await tick();
  assert.equal(draws.length, 1);
  jobs = []; // it ended while the page was being drawn
  draws[0]();
  state.activeJobs = 1;
  await tick();
  assert.equal(draws.length, 2, 'what came meanwhile is one more');
  draws[1]();
  await tick();
  assert.equal(draws.length, 2);
  onChanged(['jobs']); // a step of a job: the same number
  await tick();
  assert.equal(draws.length, 2);
  location.hash = '#/footage';
  onChanged(['jobs']);
  assert.equal(draws.length, 2);
  assert.match(src, /heard\(\['inventory', 'notifications', 'vehicles', 'bin', 'jobs'\]\)/);
});

test('overview: the times go on by themselves until the page is left', () => {
  const src = read('pages/overview.js');
  assert.equal(src.split('${agoHtml(inv.scannedAt)}').length - 1, 2);
  assert.match(src, /setInterval\(\(\) => \{\n\s*el\.querySelectorAll\('\[data-ago\]'\)[\s\S]*return \(\) => clearInterval\(clock\);/);
});

test('footage: the index tags are read again once the index is done', async () => {
  const src = read('pages/footage.js');
  const status = { running: true, done: 4, total: 10, finishedAt: 1 };
  const tag = { textContent: 'Indexing 40%' };
  let asked = 0;
  let fails = false;
  const api = async (url) => {
    if (url.startsWith('/api/speeds')) return { ...status };
    asked++;
    if (fails) throw new Error('no answer');
    return { days: [{ day: 'd', speedIndex: { clips: 10, indexed: 10 } }] };
  };
  const look = new Function('api', 'document', 'el', `
    const base = ''; const valid = () => true; let lastPass; let tagsAt = Date.now();
    const daysRead = { asked: '', d: { days: [{ day: 'd', speedIndex: { clips: 10, indexed: 4 } }] } };
    ${between(src, 'const unindexed =', 'const memories')}
    ${between(src, '  async function indexStatus() {', '  const visible = ')}
    return indexStatus;`)(api, { querySelectorAll: () => [] }, { querySelector: () => tag });
  await look();
  assert.equal(asked, 0);
  Object.assign(status, { running: false, finishedAt: 2 });
  fails = true;
  await look();
  assert.deepEqual([asked, tag.textContent], [1, 'Indexing 40%']);
  fails = false;
  await look();
  assert.deepEqual([asked, tag.textContent], [2, '✓ Indexed']);
  await look();
  assert.equal(asked, 2);
});

test('footage: older days that wait for the conversion are said, not left out', async () => {
  const src = read('pages/footage.js');
  const chip = {};
  const look = (status) => new Function('api', 'document', `
    const valid = () => true; let lastPass; let tagsAt = 0; const daysRead = null;
    const indexTags = async () => {};
    ${between(src, '  async function indexStatus() {', '  /** The index tags of the days shown')}
    return indexStatus();`)(async () => status, { querySelectorAll: () => [chip] });
  await look({ running: false, later: true, finishedAt: 1 });
  assert.equal(chip.hidden, false);
  assert.match(chip.textContent, /Older days/);
  await look({ running: true, later: true, done: 1, total: 4 });
  assert.equal(chip.textContent, 'Indexing speed data · 25%');
  await look({ running: false, finishedAt: 2 });
  assert.deepEqual([chip.hidden, chip.textContent], [true, '']);
});

test('footage check: a read that failed is tried again, and said once', async () => {
  const src = read('pages/health.js');
  const answers = [{ running: true, done: 10, total: 100 }, null, null, { checked: 100 }];
  const told = [];
  const timers = [];
  const el = {};
  const page = new Function('api', 'toast', 'setTimeout', 'clearTimeout', 'ctx', 'el', `
    let timer; const alive = () => true; const admin = false; const back = ''; const act = (f) => f;
    const esc = String; const plural = (n, w) => n + ' ' + w; const footageCheckText = () => 'all fine'; const dayLabel = String;
    return (async () => { ${between(src, '    let told = false;', "  } else if (ctx.sub === 'logs') {")} })();`);
  await page(async () => {
    const r = answers.shift();
    if (!r) throw new Error('no answer');
    return r;
  }, (t) => told.push(t), (f) => timers.push(f), () => {}, { state: { vehicles: [{ id: 'a', name: 'A' }] } }, el);
  assert.match(el.innerHTML, /10 of 100 file checked/);
  for (let i = 0; i < 3; i++) {
    assert.equal(timers.length, 1);
    timers.shift()();
    await tick();
  }
  assert.deepEqual(told, ['no answer']);
  assert.match(el.innerHTML, /all fine/);
  assert.equal(timers.length, 0);
});

test('logs: the days are sent as exact times of this device', () => {
  const code = between(read('pages/health.js'), '    const instant =', '    async function search()');
  const query = (from, to) => new Function('el', 'from', 'to', `${code}; return query();`)({ querySelector: () => ({ value: '' }) }, from, to);
  const q = query('2026-12-15', '2026-12-21');
  assert.equal(q.get('from'), new Date(2026, 11, 15).toISOString());
  assert.equal(q.get('to'), new Date(2026, 11, 21, 23, 59, 59, 999).toISOString());
  assert.equal(query('', '').get('to'), '');
});

test('bin: the progress bar counts past 999, and Empty names its items before it asks', () => {
  const src = read('pages/bin.js');
  assert.match(src, /max="\$\{progress\.total\}"/);
  const empty = between(src, '  async function empty() {', '  async function run(');
  assert.ok(empty.indexOf('const ids = items.map((i) => i.id);') < empty.indexOf('confirmDialog('));
});

test('cleanup: only what was changed on this page is sent', () => {
  const code = between(read('pages/settings/cleanup.js'), '  const loaded = read(),', '  let running = null;');
  let form = { enabled: true, runAt: '03:30', keepDays: { Recent: '30', Saved: null }, binDays: null, maxGB: null };
  const { changes, noteSent } = new Function('read', `${code}; return { changes, noteSent };`)(() => form);
  assert.deepEqual(changes(), {});
  form = { ...form, runAt: '04:00' };
  assert.deepEqual(changes(), { runAt: '04:00' });
  form = { ...form, keepDays: { ...form.keepDays, Recent: null } };
  assert.deepEqual(changes(), { runAt: '04:00', keepDays: { Recent: null } });
  // sent once and set back: that is a change too
  noteSent(changes());
  form = { ...form, runAt: '03:30', keepDays: { Recent: '30', Saved: null } };
  assert.deepEqual(changes(), { runAt: '03:30', keepDays: { Recent: '30' } });
});
