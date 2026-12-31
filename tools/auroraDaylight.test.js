'use strict';

// Aurora and Daylight: Empty deletes only what its question counted, a change that came while a
// question was open is not lost, a cleanup rule changed on another device is not put back, and
// Daylight's calendar and Home tell the truth.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const ROOT = path.join(__dirname, '..');
const page = (rel) => fs.readFileSync(path.join(ROOT, 'examples/ui-packs', rel), 'utf8').replace(/\r\n/g, '\n');
const AURORA = 'aurora/web/aurora/pages';
const DAYLIGHT = 'daylight/web/dl/pages';
const tick = () => new Promise((r) => setTimeout(r, 5));
/** The code of a file between two marks (the first kept, the second not). */
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}

// ---------- the Recycle Bin ----------
/** Daylight's Recycle Bin page, with one vehicle and the items of t.served. */
async function daylightBin() {
  const results = await import('../web/binResults.js');
  const thing = (id) => ({ id, name: id, bytes: 1, files: [], label: id, startAt: id, category: 'Recent', reason: 'user', vehicleId: 'a' });
  const t = { served: [thing('x'), thing('y')], thing, posts: [], asked: [], on: {}, dialog: null };
  const part = () => ({ on: {}, addEventListener(e, f) { this.on[e] = f; } });
  let html = '';
  let parts = {};
  let rows = [];
  const view = {
    get innerHTML() { return html; },
    set innerHTML(x) {
      html = x;
      parts = { '#empty': x.includes('id="empty"') ? part() : null };
      rows = [...x.matchAll(/data-item="([^"]*)"/g)].map((m) => {
        const buttons = { '[data-restore]': part(), '[data-delete]': part() };
        return { dataset: { item: m[1] }, querySelector: (s) => buttons[s] };
      });
    },
    querySelector: (s) => parts[s] || null,
    querySelectorAll: (s) => (s === '[data-item]' ? rows : []),
    contains: () => false, addEventListener() {}, removeEventListener() {}
  };
  const cars = [{ id: 'a', name: 'Car A' }];
  const none = () => '';
  const deps = {
    api: async (url, opts) => {
      if (opts?.body) { t.posts.push([url, opts.body]); return { deleted: 1, bytes: 1, failed: 0 }; }
      if (url === '/api/auth/me') return { role: 'admin' };
      return { items: [...t.served] };
    },
    ...results, describeRows() {},
    // the question stays open until the test answers it
    confirmDialog: (q) => { t.asked.push(q.body); return new Promise((resolve) => { t.dialog = (yes) => { t.dialog = null; resolve(yes); }; }); },
    esc: String, enc: String, icon: none, bytes: String, plural: (n, w) => `${n} ${w}`, when: String, emptyState: (x) => x.title,
    toast() {}, fail() {}, busy: async (b, fn) => fn(), chip: none, CATEGORY: { Other: { word: 'Other' } }, liveDraw(region, draw) { draw(); },
    state: { vehicles: cars }, vehiclePicker: none, vehicleById: (id) => cars.find((v) => v.id === id), loadVehicles: async () => {},
    readBinNote: async () => ({ auto: false, text: '' }), KEPT_SAFE: '', movedWhen: none, filesElsewhere: () => false, offTheList: async () => false,
    document: { activeElement: null, querySelector: () => (t.dialog || t.window ? {} : null), addEventListener(e, f) { t.on[e] = f; }, removeEventListener() {} }
  };
  const src = page(`${DAYLIGHT}/bin.js`).replace(/^import .*$/gm, '').replace('export async function render', 'async function render');
  const render = new Function(...Object.keys(deps), `${src}\nreturn render;`)(...Object.values(deps));
  await render({ view, alive: () => true, cleanup() {}, on: (e, f) => { t.on[e] = f; } });
  t.html = () => html;
  t.empty = () => parts['#empty'].on.click({ currentTarget: null });
  t.remove = () => rows[0].querySelector('[data-delete]').onclick({ currentTarget: null });
  return t;
}

for (const button of ['empty', 'remove']) {
  test(`daylight: a Recycle Bin change that comes while the "${button}" question is open shows after Cancel`, async () => {
    const t = await daylightBin();
    assert.match(t.html(), /2 item/);
    const asked = t[button]();
    t.served.push(t.thing('z'));
    t.on.topics(['bin']);
    await tick();
    assert.match(t.html(), /2 item/, 'nothing moves behind the question');
    t.dialog(false);
    await asked;
    await tick();
    assert.match(t.html(), /3 item/);
    assert.deepEqual(t.posts, []);
    t.empty();
    assert.match(t.asked.at(-1), /3 item/);
  });
}

test('daylight: a Recycle Bin change that comes while another window is open shows once it closes', async () => {
  const t = await daylightBin();
  t.window = true;
  t.served.push(t.thing('z'));
  t.on.topics(['bin']);
  await tick();
  assert.match(t.html(), /2 item/);
  t.window = false;
  t.on.close();
  await tick();
  assert.match(t.html(), /3 item/);
});

test('daylight: Empty deletes only the items its question counted', async () => {
  const t = await daylightBin();
  const asked = t.empty();
  t.served.push(t.thing('z'));
  t.on.topics(['bin']);
  t.dialog(true);
  await asked;
  assert.deepEqual(t.posts, [['/api/bin/empty', { confirm: true, vehicle: null, ids: ['x', 'y'] }]]);
});

test('aurora: Empty deletes only the items its question counted', async () => {
  const { emptyResult } = await import('../web/binResults.js');
  const handler = between(page(`${AURORA}/bin.js`), "    $('#b-empty', actions).addEventListener('click'", "    body.addEventListener('click'");
  const posts = [];
  let click;
  const setItems = new Function('$', 'actions', 'confirmDialog', 'api', 'emptyResult', `
    const admin = true, working = false;
    let items = [{ id: 'x' }, { id: 'y' }]; const scope = 'all';
    const plural = String, bytes = String, esc = String, name = String, toast = () => {}, loadVehicles = async () => {}, load = () => {};
    ${handler}
    return (x) => { items = x; };`)(() => ({ addEventListener: (_, f) => { click = f; } }), {}, async () => {
    setItems([{ id: 'x' }, { id: 'y' }, { id: 'z' }]); // (read again while the question is open)
    return true;
  }, async (url, o) => { posts.push([url, o.body]); return {}; }, emptyResult);
  await click();
  assert.deepEqual(posts, [['/api/bin/empty', { confirm: true, vehicle: null, ids: ['x', 'y'] }]]);
});

// ---------- the cleanup rule ----------
const RULE = { enabled: true, runAt: '03:30', keepDays: { Recent: 30, Sentry: null, Saved: null, Other: null }, binDays: 7, maxGB: null };

test('daylight: only what was changed in the cleanup rules is sent', async () => {
  const src = page(`${DAYLIGHT}/policies.js`);
  let form = structuredClone(RULE);
  const p = new Function('read', `${between(src, '  let was = {};', '  const save = async')} was = read(); return changes;`)(() => structuredClone(form));
  assert.deepEqual(p(), {});
  form.runAt = '04:00';
  assert.deepEqual(p(), { runAt: '04:00' });
  form = { ...structuredClone(RULE), enabled: false };
  form.keepDays.Recent = null;
  assert.deepEqual(p(), { enabled: false, keepDays: { Recent: null } });
  // saved for Run now, then set back before the page is drawn again: the set-back is sent
  form = structuredClone(RULE);
  const q = new Function('read', 'api', 'enc', 'v', `let policy, preview; ${between(src, '  let was = {};', '  const wire = ')} was = read(); return { changes, save };`)(
    () => structuredClone(form), async () => ({ policy: {}, preview: {} }), String, { id: 'car' });
  form.keepDays.Sentry = 30;
  await q.save(q.changes());
  assert.deepEqual(q.changes(), {});
  form.keepDays.Sentry = null;
  assert.deepEqual(q.changes(), { keepDays: { Sentry: null } });
  assert.match(src, /await save\(changes\(\)\)/);
  assert.match(src, /const wanted = changes\(\);/);
  assert.match(src, /expect: would\.policy/);
});

test('aurora: a cleanup rule changed on another device is not put back, and shows in the form', async () => {
  const src = page(`${AURORA}/policies.js`);
  assert.match(src, /const wanted = changes\(\);/);
  assert.match(src, /expect: would\.policy/);
  const f = { enabled: { checked: false }, runAt: { value: '' }, binDays: { value: '' }, maxGB: { value: '' } };
  for (const c of Object.keys(RULE.keepDays)) f[`keep-${c}`] = { value: '' };
  const num = (x) => (x.value === '' ? null : Number(x.value));
  const read = () => ({ enabled: f.enabled.checked, runAt: f.runAt.value, keepDays: Object.fromEntries(Object.keys(RULE.keepDays).map((c) => [c, num(f[`keep-${c}`])])), binDays: num(f.binDays), maxGB: num(f.maxGB) });
  const server = { policy: structuredClone(RULE) };
  const puts = [];
  const api = async (_, o) => {
    if (o?.body) {
      puts.push(o.body);
      server.policy = { ...server.policy, ...o.body, keepDays: { ...server.policy.keepDays, ...o.body.keepDays } };
    }
    return { policy: structuredClone(server.policy), preview: {} };
  };
  const p = new Function('api', 'read', '$', `let dead = false; const url = '', body = null, draw = () => {}, note = () => {};
    ${between(src, '    let was = {};', "    body.addEventListener('submit'")}
    return { fill, load, save, changes };`)(api, read, () => ({ elements: f }));
  p.fill(server.policy, {});
  assert.deepEqual(p.changes(), {});
  // the phone turns it off and keeps Recent forever; here only the time was changed
  server.policy = { ...server.policy, enabled: false, keepDays: { ...server.policy.keepDays, Recent: null } };
  f.runAt.value = '04:00';
  await p.save(p.changes());
  assert.deepEqual(puts, [{ runAt: '04:00' }]);
  assert.equal(server.policy.enabled, false);
  assert.deepEqual([f.enabled.checked, f['keep-Recent'].value, f.runAt.value], [false, '', '04:00']);
  assert.deepEqual(p.changes(), {});
  // a live update fills the other fields and keeps what is not saved yet
  f.binDays.value = '20';
  server.policy.maxGB = 500;
  await p.load(false);
  assert.equal(f.maxGB.value, 500);
  assert.deepEqual(p.changes(), { binDays: 20 });
});

// ---------- Daylight's calendar and Home ----------
test('daylight: today in the calendar is the car\'s day', () => {
  const carToday = new Function(`${between(page(`${DAYLIGHT}/footage.js`), 'function carToday(', 'function calendar(')} return carToday;`)();
  const at = new Date('2026-12-22T06:00:00Z');
  assert.equal(carToday('America/Los_Angeles', at), '2026-12-21');
  assert.equal(carToday('America/New_York', at), '2026-12-22');
  assert.equal(carToday('Nowhere/Else', at), carToday(undefined, at));
});

test('daylight home: footage read only in part is not called good', () => {
  const src = between(page(`${DAYLIGHT}/home.js`), 'function safeCard(', 'function spaceCard(');
  const safe = (car) => new Function('state', `const card = (x) => x, esc = String, plural = String, ago = String, icon = String, vehicle = () => null, shareHealth = () => ({ ok: true });
    ${src} return safeCard();`)({ vehicles: [{ id: 'a', name: 'Car', ...car }], openNotes: [] });
  assert.equal(safe({}).tone, 'good');
  const part = safe({ scanPartial: '1 folder could not be read' });
  assert.equal(part.tone, 'warn');
  assert.match(part.a, /^Part of Car/);
  assert.equal(part.detail, '1 folder could not be read');
  assert.equal(safe({ scanPartial: 'x', scanError: 'gone' }).tone, 'bad');
});

// ---------- Aurora's Nodes page ----------
test('aurora: the Nodes page asks again by itself after a failed read', async () => {
  const src = between(page(`${AURORA}/nodes.js`), '    async function draw() {', '      const running = ');
  const waits = [];
  const body = { innerHTML: '' };
  const draw = new Function('load', 'body', 'follow', 'setTimeout', 'clearTimeout', `const dead = false, esc = String; let timer = 0;
    ${src} }
    return draw;`)(async () => { throw new Error('restarting'); }, body, 'follow', (fn) => waits.push(fn), () => {});
  await draw();
  assert.match(body.innerHTML, /restarting/);
  assert.deepEqual(waits, ['follow']);
});
