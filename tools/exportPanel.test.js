'use strict';

// The Viewer's Export panel (web/exportPanel.js): the start and the end can be
// fine-tuned a second or five at a time, across clips, and every interface
// pack shows where the player is now.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const load = (rel) => import(pathToFileURL(path.join(ROOT, rel)).href);
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8');

const CLIPS = [{ len: 60 }, { len: 59 }, { len: 60 }];

test('a nudge moves along the playlist, across clips, and stays inside it', async () => {
  const { moved } = await load('web/exportPanel.js');
  assert.deepEqual(moved(CLIPS, { index: 1, t: 10 }, 5), { index: 1, t: 15 });
  assert.deepEqual(moved(CLIPS, { index: 1, t: 2 }, -5), { index: 0, t: 57 }, 'back into the clip before');
  assert.deepEqual(moved(CLIPS, { index: 1, t: 57 }, 5), { index: 2, t: 3 }, 'on into the next clip (this one is 59 s)');
  assert.deepEqual(moved(CLIPS, { index: 0, t: 3 }, -5), { index: 0, t: 0 }, 'never before the first clip');
  assert.deepEqual(moved(CLIPS, { index: 2, t: 58 }, 5), { index: 2, t: 60 }, 'never past the last');
  assert.deepEqual(moved([], { index: 0, t: 3 }, 5), { index: 0, t: 3 });
});

test('nudges and the first 30 seconds stop at a gap in the footage instead of jumping hours', async () => {
  const { moved, follows } = await load('web/exportPanel.js');
  // a whole day: two clips back to back in the morning, then one in the evening
  const day = [
    { key: '2024-05-01_08-00-00', len: 60 },
    { key: '2024-05-01_08-01-00', len: 59.5 },
    { key: '2024-05-01_17-30-00', len: 60 }
  ];
  assert.equal(follows(day, 0), true, 'the next minute carries straight on');
  assert.equal(follows(day, 1), false, 'nine hours later is a gap');
  assert.equal(follows(day, 2), false, 'nothing after the last');
  assert.deepEqual(moved(day, { index: 0, t: 50 }, 30), { index: 1, t: 20 }, 'on into the next minute');
  assert.deepEqual(moved(day, { index: 1, t: 50 }, 30), { index: 1, t: 59.5 }, 'stops at the end of the drive, not 5:30 PM');
  assert.deepEqual(moved(day, { index: 2, t: 2 }, -5), { index: 2, t: 0 }, 'nor back over the gap');
  assert.deepEqual(moved(day, { index: 1, t: 2 }, -5), { index: 0, t: 57 }, 'back into the minute before');
  // a clip's time from a path-like key works too
  assert.equal(follows([{ key: 'RecentClips/2024-05-01_08-00-00-front.mp4', len: 60 }, { key: '2024-05-01 08:01:00', len: 60 }], 0), true);
});

test('a nudged stretch is the clips between, in playing order', async () => {
  const { moved, partsBetween } = await load('web/exportPanel.js');
  const start = moved(CLIPS, { index: 1, t: 1 }, -5);
  const parts = partsBetween(CLIPS, start, { index: 1, t: 20 });
  assert.deepEqual(parts.map((p) => [p.i, p.from, p.to]), [[0, 56, 60], [1, 0, 20]]);
});

test('the panel says where the player is and offers the nudges; Horizon draws the stretch and the time of day', () => {
  const xp = read('web/exportPanel.js');
  assert.match(xp, /Player now at/);
  assert.match(xp, /data-x="nudge"/);
  assert.match(xp, /onRange/);
  const hz = read('examples/ui-packs/horizon/web/hz/pages/viewer.js');
  assert.match(hz, /onRange: \(r\) =>/);
  assert.match(hz, /seek: \(\{ index, t \}\) =>/);
  assert.match(hz, /id="vw-xr"/);
  assert.match(read('examples/ui-packs/horizon/web/hz/app.css'), /\.tl-xr \{/);
});

// ---------- the panel itself, on a pretend page ----------

/** An element that remembers what it is given; its parts are made as they are asked for. */
function node() {
  const parts = new Map();
  const n = {
    hidden: false, disabled: false, dataset: {}, style: {}, options: [], value: '', innerHTML: '', textContent: '', on: {},
    classList: { toggle() {} }, setAttribute() {}, appendChild() {}, remove() {}, addEventListener(type, fn) { n.on[type] = fn; },
    querySelectorAll: () => [],
    querySelector(sel) {
      if (!parts.has(sel)) {
        const part = node();
        const x = /^\[data-x="([\w-]+)"\]$/.exec(sel)?.[1];
        part.click = (data = {}) => n.on.click({ target: { closest: () => ({ dataset: { x, ...data } }) } });
        parts.set(sel, part);
      }
      return parts.get(sel);
    }
  };
  return n;
}

/**
 * A page with one panel: answers(method, url, body) is the server (a throw is
 * a lost connection), later() runs the timers waiting now, and view holds the
 * playlist and the player's place.
 */
async function panelOn(t, answers, view = {}) {
  const { createExportPanel } = await load('web/exportPanel.js');
  const was = { document: globalThis.document, fetch: globalThis.fetch, setTimeout, clearTimeout, setInterval, clearInterval };
  let timers = new Map();
  const ticks = new Map();
  let ids = 0;
  const made = [];
  const asked = [];
  const toasts = [];
  globalThis.document = { getElementById: () => ({}), createElement: () => { const n = node(); made.push(n); return n; }, head: node(), body: node() };
  globalThis.setTimeout = (fn) => { timers.set(++ids, fn); return ids; };
  globalThis.clearTimeout = (id) => timers.delete(id);
  globalThis.setInterval = (fn) => { ticks.set(++ids, fn); return ids; };
  globalThis.clearInterval = (id) => ticks.delete(id);
  globalThis.fetch = async (url, { method, body }) => {
    if (url === '/api/settings') return { ok: true, status: 200, json: async () => ({}) };
    asked.push([method, url, body ? JSON.parse(body) : undefined]);
    const data = await answers(method, url);
    return { ok: !data.error, status: data.status || 200, json: async () => data };
  };
  const settled = async () => { for (let i = 0; i < 20; i++) await new Promise((r) => setImmediate(r)); };
  t.after(() => Object.assign(globalThis, was));
  Object.assign(view, { clips: view.clips || [], at: view.at || { index: 0, t: 0 } });
  const open = async () => {
    const panel = createExportPanel({ vehicleId: () => 'car', clips: () => view.clips, position: () => view.at, toast: (x) => toasts.push(x) });
    const el = made.at(-1);
    await panel.open();
    await settled();
    return { panel, el, $: (k) => el.querySelector(`[data-x="${k}"]`), click: async (k, data) => { await el.querySelector(`[data-x="${k}"]`).click(data); await settled(); } };
  };
  return {
    open, asked, toasts, settled, ticking: () => ticks.size,
    async later() { const now = timers; timers = new Map(); for (const fn of now.values()) fn(); await settled(); },
    async tick() { for (const fn of [...ticks.values()]) fn(); await settled(); }
  };
}

const at = (key, folder = 'RecentClips') => ({ key, len: 60, files: { front: `/cars/${folder}/${key}-front.mp4` } });
const DAY_A = [0, 1, 2, 3, 4].map((m) => at(`2026-11-03_10-0${m}-00`));
const DAY_B = [0, 1, 2, 3, 4].map((m) => at(`2026-11-04_15-0${m}-00`));
const exported = (state, more = {}) => ({ id: 'aa', state, seconds: 30, done: 0, progress: 0, bytes: 5e6, name: 'Sentry Car.mp4', title: 'Export Car: 10:00 to 10:30', notes: [], ...more });

test('an export goes on when its page is left: the next panel shows it, then its download', async (t) => {
  let state = 'running';
  const page = await panelOn(t, (method, url) => {
    if (method === 'POST') return exported('running');
    if (url === '/api/exports?vehicle=car') return { exports: [exported(state)] };
    return exported(state);
  }, { clips: DAY_A });
  const first = await page.open();
  await first.click('go');
  first.panel.destroy();
  const next = await page.open();
  assert.equal(next.$('others').hidden, false);
  assert.match(next.$('others').innerHTML, /Car: 10:00 to 10:30 · rendering 0%/);
  assert.equal(next.$('go').disabled, false, 'another export can still be asked for');
  state = 'done';
  await page.later();
  assert.match(next.$('others').innerHTML, /href="\/api\/exports\/aa\/file" download="Sentry Car\.mp4"/);
  assert.deepEqual(page.toasts, ['Your export is ready to download.']);
  next.panel.destroy();
});

test('a finished export of separate files has a link per camera; on the Jobs pages only while it is on the server', async (t) => {
  const { exportLinks, jobDownloads } = await load('web/exportPanel.js');
  const files = [{ camera: 'front', label: 'Front', name: 'a Front.mp4', bytes: 1e6 }, { camera: 'back', label: 'Rear', name: 'a "Rear".mp4', bytes: 2e6 }];
  const links = exportLinks(exported('done', { files }));
  assert.match(links, /file\?camera=front" download="a Front\.mp4"/);
  assert.match(links, /file\?camera=back" download="a &quot;Rear&quot;\.mp4">Download Rear <span>2\.0 MB/);
  assert.equal(exportLinks(exported('expired')), '');
  const page = await panelOn(t, () => ({ exports: [exported('done'), exported('expired', { id: 'bb' })] }));
  const job = (id, ex, more) => ({ id, type: 'export', status: 'done', result: { export: ex }, ...more });
  const downloads = await jobDownloads([job(1, 'aa'), job(2, 'bb'), job(3, 'gone'), job(4, 'aa', { status: 'failed' }), { id: 5, type: 'scan', status: 'done', result: null }]);
  assert.match(downloads[1], /exports\/aa\/file/);
  assert.deepEqual([2, 3, 4, 5].map((id) => downloads[id] || ''), ['', '', '', '']);
  page.asked.length = 0;
  assert.deepEqual(await jobDownloads([{ id: 5, type: 'scan', status: 'done', result: null }]), {});
  assert.equal(page.asked.length, 0, 'nothing is asked without a finished export');
  for (const rel of ['aurora/web/aurora', 'daylight/web/dl', 'flux/web/flux', 'horizon/web/hz']) assert.match(read(`examples/ui-packs/${rel}/pages/jobs.js`), /jobDownloads\(/);
  assert.match(read('web/app.js'), /jobDownloads\(jobs/);
});

test('marks stay on the footage they were made on, and never carry over to another day', async (t) => {
  const { placed } = await load('web/exportPanel.js');
  const mark = { index: 2, t: 5, clip: DAY_A[2] };
  assert.equal(placed(DAY_A, mark), mark);
  assert.equal(placed([at('2026-11-03_09-59-00'), ...DAY_A], mark).index, 3, 'a clip was added before it');
  assert.equal(placed(DAY_B, mark), null);
  assert.equal(placed(DAY_A.map((c) => at(c.key, 'SentryClips')), mark), null, "an event's copy is other footage");

  const view = { clips: DAY_A, at: { index: 2, t: 10 } };
  const page = await panelOn(t, (method) => (method === 'POST' ? exported('done') : { exports: [exported('done')] }), view);
  const { panel, $, click } = await page.open();
  await click('set-start');
  view.at = { index: 3, t: 20 };
  await click('set-end');
  view.clips = [at('2026-11-03_09-59-00'), ...DAY_A];
  await click('go');
  const sent = () => page.asked.filter(([method]) => method === 'POST').at(-1)[2].clips.map((c) => [c.key, c.from, c.to]);
  assert.deepEqual(sent(), [['2026-11-03_10-02-00', 10, 60], ['2026-11-03_10-03-00', 0, 20]]);
  // another day while the panel is open: the old marks go, the download stays
  view.clips = DAY_B;
  view.at = { index: 1, t: 0 };
  await page.tick();
  assert.equal($('start').textContent, '—');
  assert.equal($('go').disabled, true);
  assert.equal($('download').hidden, false);
  panel.reset();
  assert.equal($('download').hidden, false, 'nor does starting over drop it');
  panel.close();
  await panel.open();
  await click('go');
  assert.deepEqual(sent(), [['2026-11-04_15-01-00', 0, 30]], "the player's moment on the new day");
  panel.destroy();
});

test('a time of day as typed', async () => {
  const { readTime } = await load('web/exportPanel.js');
  const h = (a, b = 0, c = 0) => a * 3600 + b * 60 + c;
  const cases = { '15:20': h(15, 20), '3:20:05 pm': h(15, 20, 5), '3 PM': h(15), '12:00 am': 0, '12:30 p.m.': h(12, 30), 1520: h(15, 20), '07:05': h(7, 5), ' 3:20:00 PM ': h(15, 20) };
  for (const [text, want] of Object.entries(cases)) assert.equal(readTime(text), want, text);
  for (const text of ['', '15', '24:00', '13 PM', '3:60', 'noon', '3:20:99', null]) assert.ok(Number.isNaN(readTime(text)), String(text));
});

test('a time of day finds its clip, past midnight, in a gap and in the hour that comes twice', async () => {
  const { marksAt } = await load('web/exportPanel.js');
  const h = (a, b = 0, c = 0) => a * 3600 + b * 60 + c;
  const clips = (...keys) => keys.map((key) => ({ key, len: 60 }));
  const day = clips('2026-11-03_10-00-00', '2026-11-03_10-00-59', '2026-11-03_12-00-00');
  assert.deepEqual(marksAt(day, h(10, 0, 30)), { marks: [{ index: 0, t: 30 }], exact: true });
  assert.deepEqual(marksAt(day, h(10, 0, 59)), { marks: [{ index: 1, t: 0 }], exact: true }, 'two clips overlap by a second: the later');
  assert.deepEqual(marksAt(day, h(10, 10)), { marks: [{ index: 1, t: 60 }], exact: false });
  assert.deepEqual(marksAt(day, h(11, 50)), { marks: [{ index: 2, t: 0 }], exact: false });
  assert.deepEqual(marksAt(day, h(9)), { marks: [{ index: 0, t: 0 }], exact: false });
  // a drive past midnight, also where only its last clip runs over
  const night = clips('2026-11-03_23-59-30', '2026-11-04_00-00-30');
  assert.deepEqual(marksAt(night, h(0, 0, 10)), { marks: [{ index: 0, t: 40 }], exact: true });
  assert.deepEqual(marksAt(night, h(0, 1)), { marks: [{ index: 1, t: 30 }], exact: true });
  assert.deepEqual(marksAt(night.slice(0, 1), h(0, 0, 10)), { marks: [{ index: 0, t: 40 }], exact: true });
  // the same time on two days, and in the hour the clocks went back over
  assert.deepEqual(marksAt(clips('2026-11-03_08-00-00', '2026-11-04_08-00-00'), h(8, 0, 5)).marks, [{ index: 0, t: 5 }, { index: 1, t: 5 }]);
  const back = [...clips('2026-11-01_01-10-00'), { key: '2026-11-01_01-09-50', len: 60, clockBack: true }];
  assert.deepEqual(marksAt(back, h(1, 10, 5)), { marks: [{ index: 0, t: 5 }, { index: 1, t: 15 }], exact: true });
  assert.equal(marksAt([], 5), null);
  // the nearest is never looked for over midnight, on a day without footage
  const long = clips('2026-11-03_08-00-00', '2026-11-03_12-00-00', '2026-11-03_17-59-00');
  assert.deepEqual(marksAt(long, 0), { marks: [{ index: 0, t: 0 }], exact: false });
  assert.deepEqual(marksAt(long, h(20)), { marks: [{ index: 2, t: 60 }], exact: false });
  // but an end just past midnight is the end of the evening's last clip, not the first clip
  const evening = clips('2026-11-03_23-00-00', '2026-11-03_23-30-00', '2026-11-03_23-57-00');
  assert.deepEqual(marksAt(evening, 0, true), { marks: [{ index: 2, t: 60 }], exact: false });
  assert.deepEqual(marksAt(evening, h(22), true), { marks: [{ index: 0, t: 0 }], exact: false });
});

test('a clip the car named late has its time worked back, and the hole its name left is no gap', async (t) => {
  const { marksAt, follows, moved, outside } = await load('web/exportPanel.js');
  const h = (a, b = 0, c = 0) => a * 3600 + b * 60 + c;
  const clips = (late) => [{ ...at('2026-11-03_12-59-21'), len: 59 }, { ...at('2026-11-03_13-00-51'), ...(late ? { lateS: 25 } : {}) }, at('2026-11-03_13-01-26')];
  const [named, day] = [clips(false), clips(true)];
  assert.deepEqual([follows(named, 0), follows(day, 0), follows(day, 1)], [false, true, true]);
  assert.deepEqual(moved(day, { index: 0, t: 50 }, 30), { index: 1, t: 21 }, 'on into it');
  assert.deepEqual(marksAt(named, h(13, 0, 30)).exact, false);
  assert.deepEqual(marksAt(day, h(13, 0, 30)), { marks: [{ index: 1, t: 4 }], exact: true });
  assert.deepEqual(marksAt(day, h(13, 1, 30)), { marks: [{ index: 2, t: 4 }], exact: true });
  assert.deepEqual(marksAt([{ ...at('2026-11-04_00-00-20'), lateS: 30 }], h(23, 59, 55)), { marks: [{ index: 0, t: 5 }], exact: true }, 'back over midnight');
  // a clip of the day that began before midnight does not make the evening before one of its days
  const early = [{ ...at('2026-11-04_00-00-20'), lateS: 30 }, at('2026-11-04_17-59-00')];
  for (const past of [false, true]) assert.deepEqual(marksAt(early, h(22), past), { marks: [{ index: 1, t: 60 }], exact: false });
  assert.deepEqual(marksAt([at('2026-11-03_18-00-00'), { ...at('2026-11-04_00-00-20'), lateS: 30 }], h(0, 5)), { marks: [{ index: 1, t: 60 }], exact: false });
  assert.equal(outside(day.slice(1), h(13, 0, 30)), null);
  // a real hole before a late clip is still one
  assert.equal(follows([at('2026-11-03_12-50-00'), day[1]], 0), false);
  // the panel: the same times; what is sent stays the name and the second
  const page = await panelOn(t, (method) => (method === 'POST' ? exported('done') : { exports: [] }), { clips: day });
  const { panel, $, click } = await page.open();
  await panel.openWith({ index: 0, t: 0 }, { index: 1, t: 4 });
  assert.match($('end').textContent, /^1:00:30 PM · 2026-11-03/);
  assert.equal($('end-time').value, '1:00:30 PM');
  assert.match($('list').innerHTML, /1:00:26 PM/);
  assert.doesNotMatch($('sum').innerHTML, /gap/);
  await click('go');
  const sent = page.asked.filter(([method]) => method === 'POST').at(-1)[2].clips;
  assert.deepEqual(sent.map((c) => [c.key, c.from, c.to]), [['2026-11-03_12-59-21', 0, 59], ['2026-11-03_13-00-51', 0, 4]]);
  panel.destroy();
});

test('a typed time outside the footage that is open is not called a time without footage', async (t) => {
  const { outside } = await load('web/exportPanel.js');
  const h = (a, b = 0) => a * 3600 + b * 60;
  const hour = [at('2026-11-03_15-00-00'), at('2026-11-03_15-30-00'), at('2026-11-03_15-59-00')];
  assert.deepEqual(outside(hour, h(14, 50)), { first: { index: 0, t: 0 }, last: { index: 2, t: 60 } });
  assert.ok(outside(hour, h(16, 10)));
  assert.equal(outside(hour, h(15, 10)), null, 'a gap inside');
  assert.equal(outside([at('2026-11-03_23-00-00'), at('2026-11-04_01-00-00')], h(0, 30)), null, 'past midnight');
  assert.equal(outside([], 5), null);
  const page = await panelOn(t, () => ({ exports: [] }), { clips: hour });
  const { panel, $, click } = await page.open();
  const type = async (text) => { $('start-time').value = text; await click('type', { which: 'start' }); };
  await type('2:50 PM');
  assert.match($('note').innerHTML, /2:50 PM is outside the footage open here \(3:00:00 PM to 4:00:00 PM\)\. The nearest is 3:00:00 PM\./);
  assert.doesNotMatch($('note').innerHTML, /There is no footage/);
  await type('3:10 PM');
  assert.match($('note').innerHTML, /There is no footage at 3:10 PM/);
  panel.destroy();
});

test('an hour a few seconds over the most an export can be is cut to it; a longer stretch is not', async () => {
  const { fitted } = await load('web/exportPanel.js');
  const parts = (n, s) => Array.from({ length: n }, (_, i) => ({ i, from: 0, to: s }));
  const hour = fitted(parts(61, 60));
  assert.deepEqual([hour.parts.length, Math.round(hour.secs), hour.cut], [60, 3600, true]);
  assert.ok(hour.secs <= 3600);
  const some = fitted(parts(60, 60.5));
  assert.equal(some.cut, true);
  assert.ok(some.secs <= 3600 && some.secs > 3599.9);
  assert.equal(some.parts.at(-1).to.toFixed(2), '30.45');
  assert.deepEqual([fitted(parts(70, 60)).cut, fitted(parts(70, 60)).secs], [false, 4200]);
  assert.equal(fitted(parts(3, 60)).cut, false);
});

test('the start and the end typed, and an hour opened with both set', async (t) => {
  const twice = [at('2026-11-01_01-10-00'), at('2026-11-01_01-11-00'), { ...at('2026-11-01_01-10-30'), clockBack: true }, at('2026-11-01_03-00-00')];
  const view = { clips: twice };
  const page = await panelOn(t, (method) => (method === 'POST' ? exported('done') : { exports: [exported('done')] }), view);
  const { panel, $, click } = await page.open();
  const type = async (which, text) => { $(`${which}-time`).value = text; await click('type', { which }); };
  assert.equal($('start-time').value, '1:10:00 AM');
  await type('end', '1:11:20 am');
  assert.match($('end').textContent, /^1:11:20 AM/);
  assert.match($('note').innerHTML, /clocks went back, so this time is here twice: the first is used/);
  await click('other');
  assert.match($('note').innerHTML, /the second is used/);
  await click('go');
  const sent = () => page.asked.filter(([method]) => method === 'POST').at(-1)[2].clips.map((c) => [c.key, c.from, c.to]);
  assert.deepEqual(sent(), [['2026-11-01_01-10-00', 0, 60], ['2026-11-01_01-11-00', 0, 60], ['2026-11-01_01-10-30', 0, 50]]);
  // a gap: the nearest footage, said; the same box pressed again does not hide it
  await type('end', '2:30');
  assert.match($('note').innerHTML, /no footage at 2:30\. The nearest is 3:00:00 AM/);
  await click('type', { which: 'end' });
  assert.match($('note').innerHTML, /no footage at 2:30/);
  await type('end', 'later');
  assert.match($('err').textContent, /Type the end as a time of day, like 3:20 PM/);
  // an hour from the Footage page: all of what is loaded
  await panel.openWith();
  assert.match($('start').textContent, /^1:10:00 AM/);
  assert.match($('end').textContent, /^3:01:00 AM/);
  await panel.openWith({ index: 1, t: 5 }, { index: 1, t: 25 });
  assert.equal($('end-time').value, '1:11:25 AM');
  assert.equal($('err').hidden, true);
  panel.destroy();
});

test('a typed time that was refused is not exported as the stretch before it', async (t) => {
  const page = await panelOn(t, (method) => (method === 'POST' ? exported('done') : { exports: [] }), { clips: DAY_A });
  const { panel, $, click } = await page.open();
  const type = async (which, text) => { $(`${which}-time`).value = text; await click('type', { which }); };
  const posts = () => page.asked.filter(([method]) => method === 'POST');
  for (const which of ['start', 'end']) {
    const was = $(`${which}-time`).value;
    await type(which, 'later');
    await click('go');
    assert.equal(posts().length, 0);
    assert.equal($('err').hidden, false);
    assert.match($('err').textContent, new RegExp(`^Type the ${which} as a time of day`));
    assert.equal($(`${which}-time`).value, 'later', 'left there to correct');
    await type(which, was);
  }
  // a good time in the other box does not hide it
  const start = $('start-time').value;
  await type('start', 'later');
  await type('end', '10:01:10');
  assert.equal($('start-time').value, 'later');
  assert.match($('err').textContent, /^Type the start as a time of day/);
  await click('go');
  assert.equal(posts().length, 0);
  await type('start', start);
  await click('go');
  assert.equal($('err').hidden, true);
  assert.deepEqual(posts().at(-1)[2].clips.map((c) => [c.key, c.from, c.to]), [['2026-11-03_10-00-00', 0, 60], ['2026-11-03_10-01-00', 0, 10]]);
  panel.destroy();
});

test('a panel whose page is left while it opens starts nothing', async (t) => {
  const page = await panelOn(t, () => ({ exports: [] }), { clips: DAY_A });
  const { panel } = await page.open();
  assert.equal(page.ticking(), 1);
  panel.close();
  page.asked.length = 0;
  const opening = panel.open();
  panel.destroy();
  await opening;
  await page.settled();
  assert.equal(page.ticking(), 0);
  assert.equal(panel.isOpen(), false);
  assert.equal(page.asked.length, 0);
});

test('a cancel that comes too late shows the finished video, and one that fails keeps following', async (t) => {
  let late = false;
  const page = await panelOn(t, (method, url) => {
    if (method === 'DELETE') {
      if (late) return { ok: false };
      throw new Error('Failed to fetch');
    }
    if (url === '/api/exports?vehicle=car') return { exports: [] };
    return exported(late ? 'done' : 'running');
  }, { clips: DAY_A });
  const { panel, $, click } = await page.open();
  await click('go');
  await click('cancel');
  assert.equal($('err').textContent, 'Failed to fetch');
  assert.match($('state').textContent, /^Rendering/);
  assert.equal($('cancel').hidden, false);
  late = true;
  await click('cancel');
  assert.match($('state').textContent, /^Ready/);
  assert.equal($('download').hidden, false);
  panel.destroy();
});

/** Something on globalThis for one test. */
function put(t, name, value) {
  const was = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  t.after(() => { if (was) Object.defineProperty(globalThis, name, was); else delete globalThis[name]; });
}

test('the camera chosen last is chosen again, and clips without it do not change the choice', async (t) => {
  const kept = new Map();
  put(t, 'localStorage', { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, v) });
  const both = DAY_A.map((c) => ({ ...c, files: { ...c.files, back: c.files.front.replace('front', 'back') } }));
  const view = { clips: both };
  const page = await panelOn(t, () => ({ exports: [] }), view);
  // (the list of a pretend page has the options its html names)
  const camera = ($) => {
    const sel = $('camera');
    Object.defineProperty(sel, 'options', { get: () => [...sel.innerHTML.matchAll(/value="(\w+)"/g)].map((m) => ({ value: m[1] })) });
    return sel;
  };
  const first = await page.open();
  const sel = camera(first.$);
  first.panel.reset();
  await first.click('set-start');
  assert.equal(sel.value, 'grid');
  first.el.on.change({ target: { value: 'back', dataset: {}, matches: (s) => s.includes('"camera"') } });
  assert.deepEqual([sel.value, kept.get('sentry-export-camera')], ['back', 'back']);
  first.panel.destroy();
  view.clips = DAY_A;
  const next = await page.open();
  const again = camera(next.$);
  await next.click('set-start');
  assert.equal(again.value, 'grid', 'these clips have no rear camera');
  assert.equal(kept.get('sentry-export-camera'), 'back');
  view.clips = both;
  await page.tick();
  await next.click('set-start');
  assert.equal(again.value, 'back');
  next.panel.destroy();
});

test('on a phone the panel opens small, and whole when there is something to read or to press', async (t) => {
  put(t, 'matchMedia', () => ({ matches: true }));
  const page = await panelOn(t, (method) => (method === 'POST' ? exported('done') : { exports: [exported('done')] }), { clips: DAY_A });
  const { panel, $, click } = await page.open();
  const again = async () => { panel.close(); await panel.open(); await page.settled(); };
  await again();
  assert.equal($('size').textContent, 'Larger');
  assert.match($('hint').textContent, /ready to download: press Larger/);
  await click('size');
  assert.equal($('size').textContent, 'Smaller');
  await again();
  panel.close();
  await panel.openWith();
  assert.equal($('size').textContent, 'Smaller', 'its marks are set: Export is shown');
  await again();
  assert.equal($('size').textContent, 'Larger');
  await click('size');
  await click('go');
  await again();
  assert.equal($('size').textContent, 'Smaller', 'a finished export has its download');
  panel.destroy();
});

test('the keys that move the video get out of the panel from a button, and no others', async (t) => {
  const page = await panelOn(t, () => ({ exports: [] }), { clips: DAY_A });
  const { panel, el } = await page.open();
  const out = (key, button) => {
    let stopped = false;
    el.on.keydown({ key, target: { closest: (s) => (button && s.includes('button') ? {} : null) }, preventDefault() {}, stopPropagation() { stopped = true; } });
    return !stopped;
  };
  assert.deepEqual(['ArrowLeft', 'ArrowRight', ',', '.'].map((k) => out(k, true)), [true, true, true, true]);
  assert.deepEqual(['e', ' ', 'Enter', 'ArrowUp'].map((k) => out(k, true)), [false, false, false, false]);
  assert.deepEqual(['ArrowLeft', '.', '1'].map((k) => out(k, false)), [false, false, false], 'typed in a box or a list');
  panel.destroy();
});

test('the small panel keeps clear of the player controls on a phone held sideways too', () => {
  const src = read('web/exportPanel.js');
  // (the same screens as those it opens small on)
  assert.match(src, /@media \(max-width:600px\),\(max-height:480px\)\{\.xp\.xp-small\{bottom:var\(--xp-low,8px\)/);
  assert.match(src, /matchMedia\?\.\('\(max-width:600px\), \(max-height:480px\)'\)/);
  // (the Viewer inside Original and Sentry: above its 60px bar)
  assert.match(read('web/studioEmbed.css'), /\.xp \{ --xp-low: 84px;/);
});
