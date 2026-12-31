'use strict';

// Horizon and Flux: one question at a time, the keys stay on their recording, and what a page
// reads or shows goes on after a failed read, a server restart or a long quiet spell.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const PACKS = path.join(__dirname, '../examples/ui-packs');
const read = (rel) => fs.readFileSync(path.join(PACKS, rel), 'utf8').replace(/\r\n/g, '\n');
const tick = () => new Promise((r) => setTimeout(r, 5));
/** The code of a file between two marks (the first kept, the second not). */
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}

for (const [name, file, ask, yes, to] of [
  ['horizon', 'horizon/web/hz/core.js', 'ask', 'yes', 'export async function askText'],
  ['flux', 'flux/web/flux/core.js', 'confirmDialog', 'ok', 'export async function promptDialog']
]) {
  test(`${name}: a second question waits for the answer to the first`, async () => {
    const heard = new Set();
    const form = { innerHTML: '', querySelector: () => null };
    const dlg = {
      open: false, returnValue: '', classList: { toggle() {} }, setAttribute() {}, removeAttribute() {},
      addEventListener(t, fn) { heard.add(fn); },
      removeEventListener(t, fn) { heard.delete(fn); },
      showModal() { assert.equal(this.open, false); this.open = true; },
      close(v) { this.open = false; this.returnValue = v; for (const fn of [...heard]) fn(); }
    };
    const pick = (s) => (s.endsWith('form') ? form : dlg);
    const code = between(read(file), '// The one window asks', to).replace(/export /g, '');
    const question = new Function('qs', '$', 'h', 'esc', `${code}; return ${ask};`)(pick, pick, String, String);
    // (what the window holds right after the answer: the ticks are read there)
    const run = async (title) => [await question({ title }), form.innerHTML.includes(title)];
    const first = run('This day and older?');
    const second = run('This day?');
    await tick();
    assert.match(form.innerHTML, /This day and older\?/);
    dlg.close('no');
    assert.deepEqual(await first, [false, true]);
    await tick();
    assert.equal(dlg.open, true);
    assert.match(form.innerHTML, /This day\?/);
    dlg.close(yes);
    assert.deepEqual(await second, [true, true]);
  });
}

for (const [name, file, fn, to] of [
  ['horizon', 'horizon/web/hz/pages/footage.js', 'trashDays', '    async function info(r) {'],
  ['flux', 'flux/web/flux/pages/footage.js', 'deleteDays', '    // ---------- table ----------']
]) {
  test(`${name}: a day delete pressed while another is being counted is ignored`, async () => {
    const counted = [];
    const sent = [];
    const asked = [];
    const api = async (url, { body } = {}) => {
      if (url === '/api/auth/me') return { role: 'admin' };
      if (url.includes('/recordings?')) {
        const through = new URLSearchParams(url.split('?')[1]).has('to');
        return { total: 1, recordings: [{ id: through ? 'older' : 'today', day: through ? '2026-11-30' : '2026-12-01', bytes: 1 }] };
      }
      if (body.preview) return new Promise((resolve) => counted.push(() => resolve({ recordings: 1, bytes: 1, days: 1 })));
      if (url.endsWith('/trash-preview')) return { recordings: 1 };
      sent.push(body.ids);
      return { moved: body.ids };
    };
    const none = () => '';
    const names = {
      api, v: { id: 'car' }, f: { cat: 'all', category: 'all' }, toast() {}, h: String, esc: String, size: String, bytes: String,
      count: (n, w) => `${n} ${w}`, plural: (n, w) => `${n} ${w}`, dayName: String, dayTitle: String, CAME_LATER: '', SPACE_LATER: '',
      crossingHtml: none, runsOnText: none, laterText: none, movingText: none, crossingChecked: () => false,
      app: { admin: true }, state: { admin: true }, here: () => true, car: () => ({ id: 'car' }), current: () => ({ id: 'car' }),
      byHour: () => false, hourly: () => false, lastDay: (r) => r.day, showMove: none,
      ask: async (q) => asked.push(q.title) > 0, confirmDialog: async (q) => asked.push(q.title) > 0,
      act: async (btn, go) => go(), busy: async (btn, go) => go()
    };
    const del = new Function(...Object.keys(names), `${between(read(file), 'const canWithHtml', 'async function followIndex')}${between(read(file), '    let asking = false;', to)}; return ${fn};`)(...Object.values(names));
    const first = del('2026-12-01', true);
    const second = del('2026-12-01', false);
    await tick();
    assert.equal(counted.length, 1);
    counted[0]();
    await Promise.all([first, second]);
    assert.equal(asked.length, 1);
    assert.deepEqual(sent, [['older']]);
    // and the next one is asked again
    const third = del('2026-12-01', false);
    await tick();
    counted[1]();
    await third;
    assert.deepEqual(sent, [['older'], ['today']]);
  });
}

test('horizon Footage: the keys stay on their recording when the list changes', () => {
  const code = between(read('horizon/web/hz/pages/footage.js'), "    let listOf = '';", '    /** Draws the list with draw');
  const f = { cur: 0, conv: 'all', q: '', day: '' };
  const document = { activeElement: null };
  const page = new Function('f', 'document', `
    let recs = []; let shown = []; const filtered = () => recs; const recQuery = () => f.day;
    ${code}
    return { draw(ids) { recs = ids.map((id) => ({ id })); relist(); listOf = listKey(); return shown[f.cur]?.id; } };`)(f, document);
  page.draw(['e', 'd', 'c', 'b', 'a']);
  f.cur = 3;
  assert.equal(page.draw(['f', 'e', 'd', 'c', 'b', 'a']), 'b');
  assert.equal(page.draw(['f', 'd', 'c', 'b', 'a']), 'b');
  // it is gone: the row that took its place, never past the end
  assert.equal(page.draw(['f', 'd']), 'd');
  // at the top it stays at the top, unless the reader is on that row
  f.cur = 0;
  assert.equal(page.draw(['g', 'f', 'd']), 'g');
  document.activeElement = { closest: () => ({}) };
  assert.equal(page.draw(['h', 'g', 'f', 'd']), 'g');
  // another day starts where it was put
  f.day = '2026-12-01';
  f.cur = 0;
  assert.equal(page.draw(['x', 'g']), 'x');
});

for (const [name, file, fn] of [['horizon', 'horizon/web/hz/pages/nodes.js', 'later'], ['flux', 'flux/web/flux/pages/nodes.js', 'schedule']]) {
  test(`${name} Nodes: a failed read is tried again`, async () => {
    const timers = [];
    let reads = 0;
    const src = read(file);
    const start = new Function('setTimeout', 'clearTimeout', 'document', 'draw', `
      let timer = null; const on = true; const seq = () => true; const alive = ${name === 'horizon' ? '() => true' : 'true'};
      ${between(src, `    function ${fn}(ms) {`, '    const once = ')}
      return ${fn};`)((go, ms) => timers.push([go, ms]), () => {}, { visibilityState: 'visible', querySelector: () => null }, async () => { reads++; throw new Error('restarting'); });
    start(2500);
    timers[0][0]();
    await tick();
    assert.deepEqual([reads, timers.length, timers[1][1]], [1, 2, 2500]);
    assert.doesNotMatch(src, /draw\(false\)(\.catch\(\(\) => \{\}\)|,)/);
  });
}

for (const [name, file, refresh] of [['horizon', 'horizon/web/hz/pages/encoder.js', 'refresh'], ['flux', 'flux/web/flux/pages/encoder.js', 'refreshCurrent']]) {
  test(`${name} Encoder: the job is read again on every new event stream`, async () => {
    const streams = [];
    const timers = [];
    class EventSource {
      static CLOSED = 2;
      constructor() { this.on = {}; this.readyState = 1; streams.push(this); }
      addEventListener(t, fn) { this.on[t] = fn; }
    }
    let reads = 0;
    const connect = new Function('EventSource', 'setTimeout', refresh, `
      let es = null; const alive = true; const me = 'me'; const CLIENT_ID = 'me'; const call = async () => ({}); const invoke = call;
      ${between(read(file), '    function connect() {', '    async function pollStats() {')}
      return connect;`)(EventSource, (go) => timers.push(go), () => { reads++; });
    connect();
    await streams[0].on.hello();
    const before = reads;
    streams[0].readyState = 2;
    streams[0].on.error();
    timers[0]();
    await streams[1].on.hello();
    assert.equal(reads, before + 1);
  });
}

for (const [name, file, ago, to] of [
  ['horizon', 'horizon/web/hz/pages/dashboard.js', 'since', '    function drawCluster() {'],
  ['flux', 'flux/web/flux/pages/overview.js', 'ago', '    function drawVehicles() {']
]) {
  test(`${name}: the age of the last scan goes on without an update`, () => {
    const src = read(file);
    let now = 60000;
    const spans = [];
    const el = { querySelectorAll: () => spans };
    const words = (at) => (at ? `${(now - at) / 60000} min` : 'never');
    const { age, drawAges } = new Function('el', 'h', 'esc', ago, `${between(src, '    const age = ', to)}; return { age, drawAges };`)(el, String, String, words);
    for (const at of [60000, null]) {
      const [, stamp, text] = /data-ago="(\d*)">([^<]*)</.exec(age(at));
      spans.push({ dataset: { ago: stamp }, textContent: text });
    }
    assert.deepEqual(spans.map((x) => x.textContent), ['0 min', 'never']);
    now += 600000;
    drawAges();
    assert.deepEqual(spans.map((x) => x.textContent), ['10 min', 'never']);
    assert.match(src, /agoTimer = setInterval\(.*drawAges\); \}, 30000\);/);
    assert.match(src, /clearInterval\(agoTimer\);/);
  });
}
