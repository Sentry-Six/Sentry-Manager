'use strict';
require('./checks/webImports');

// Use the pages' real event handlers with local modules, DOM controls and network replies.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const file = p => path.join(__dirname, '..', p);
const read = p => fs.readFileSync(file(p), 'utf8').replace(/\r\n/g, '\n');
const app = read('web/app.js');
const dirs = { aurora: 'aurora', daylight: 'dl', flux: 'flux', horizon: 'hz', sentry: 's6' };
const pack = (name, page) => read(`examples/ui-packs/${name}/web/${dirs[name]}/${page}.js`);
function between(src, from, to) {
  const i = src.indexOf(from), j = src.indexOf(to, i + 1);
  assert.ok(i >= 0 && j > i, from);
  return src.slice(i, j);
}
const run = (code, env) => new Function(...Object.keys(env), code.replace(/^import .*;$/gm, '').replace(/export /g, ''))(...Object.values(env));
const tick = () => new Promise(resolve => setImmediate(resolve));
const noop = () => {};
const day = '2026-12-08';
const car = { id: 'a', name: 'Blue', timezone: 'UTC' };
const recording = { id: 'one', day, category: 'Recent', cameras: [], bytes: 5, clipCount: 1, files: [] };

// Delay the network or the response body until the browser aborts it or the test replies.
async function stalled(t, name, bodyOnly = false) {
  const calls = [];
  let sent = Promise.withResolvers();
  const previous = { window: globalThis.window, document: globalThis.document, location: globalThis.location };
  t.after(() => Object.assign(globalThis, previous));
  globalThis.document = new EventTarget();
  globalThis.window = new EventTarget();
  globalThis.location = { hash: '#/footage' };
  const core = name === 'original'
    ? run(between(app, '  async function api(', '  /** Ask for the password') + 'return { api };', {})
    : await import(`../examples/ui-packs/${name}/web/${dirs[name]}/core.js`);
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  t.mock.method(globalThis, 'fetch', (url, { signal, body }) => {
    const { promise, resolve, reject } = Promise.withResolvers();
    signal?.addEventListener('abort', () => reject(signal.reason));
    const call = { url, signal, body: body && JSON.parse(body), reply: data => resolve(Response.json(data)) };
    calls.push(call);
    sent.resolve(call);
    sent = Promise.withResolvers();
    return bodyOnly ? Promise.resolve({ ok: true, status: 200, json: () => promise }) : promise;
  });
  const started = (index = 0) => calls[index] ?? sent.promise;
  return { ...core, calls, started };
}

test('Original cancels a job count on navigation but lets a confirmed clear finish once', async t => {
  const { api, calls, started } = await stalled(t, 'original');
  const code = between(app, '  async function clearJobs(v)', '  // the items ticked in the Recycle Bin');
  const { clearJobs, leave } = run('let renderSeq = 1;' + code + 'return { clearJobs, leave() { renderSeq++; } };', {
    api, state: { vehicles: [car] }, current: () => car, toast: noop, confirmDialog: async () => true, plural: String, render: noop
  });
  const first = clearJobs(car);
  const preview = await started();
  leave();
  t.mock.timers.tick(500);
  assert.ok(preview.signal?.aborted, 'leaving the page cancelled the count');
  await first;
  const next = clearJobs(car);
  (await started(1)).reply({ jobs: 1 });
  const clear = await started(2);
  assert.deepEqual(clear.body, { vehicle: 'a', confirm: true });
  leave();
  t.mock.timers.tick(60000);
  assert.ok(!clear.signal?.aborted);
  clear.reply({ cleared: 1 });
  await next;
  assert.equal(calls.length, 3);
});

test('Help & feedback releases Review after a stalled preview without sending the report', async t => {
  const { calls, started } = await stalled(t, 'original');
  const { createReportsSettings } = await import('../web/reportsSettings.js');
  document.getElementById = () => ({});
  const fields = {};
  const el = {
    addEventListener(type, fn) { this[type] = fn; },
    querySelector(key) { return this.innerHTML ? (fields[key] ||= { value: '' }) : null; }
  };
  const page = createReportsSettings(el);
  (await started()).reply({ configured: true, settings: {}, outbox: { count: 0 } });
  await tick();
  const button = el.querySelector('[data-preview="support"]');
  const review = () => el.click({ target: { closest: s => s === '[data-preview]' ? { dataset: { preview: 'support' } } : null } });
  review();
  const preview = await started(1);
  assert.ok(button.disabled);
  t.mock.timers.tick(30000);
  await tick();
  assert.ok(preview.signal?.aborted);
  assert.equal(button.disabled, false);
  assert.match(fields['[data-result]'].textContent, /took too long|timed out/i);
  review();
  const next = await started(2);
  page.destroy();
  t.mock.timers.tick(500);
  await tick();
  assert.ok(next.signal.aborted);
  assert.deepEqual(calls.map(c => c.url), ['/api/reports', '/api/reports/preview', '/api/reports/preview']);
});

for (const name of ['horizon', 'flux']) {
  test(`${name} releases the day question after timeout and cancels a new count on filter change`, async t => {
    const { api, calls, started } = await stalled(t, name, name === 'flux');
    const src = pack(name, 'pages/footage');
    const code = between(src, 'const canWithHtml', 'async function followIndex') +
      between(src, '    let asking = false;', name === 'flux' ? '    // ---------- table' : '    async function info(r)');
    const f = { category: 'Saved', cat: 'Saved', date: day, day, conv: 'all' }, notes = [];
    const move = run(code + (name === 'flux' ? 'return deleteDays;' : 'return trashDays;'), {
      f, api, v: car, current: () => car, car: () => car, state: { admin: true }, app: { admin: true },
      here: () => true, hourly: () => false, byHour: () => false, toast: text => notes.push(text)
    });
    const first = move(day, false);
    const count = await started();
    assert.equal(count.body.preview, true);
    t.mock.timers.tick(29999);
    assert.ok(!count.signal?.aborted);
    t.mock.timers.tick(1);
    assert.ok(count.signal?.aborted, 'stalled day count was aborted');
    await first;
    assert.match(notes[0], /took too long|timed out/i);
    const next = move(day, false);
    const recount = await started(1);
    f.prot = '1';
    t.mock.timers.tick(500);
    assert.ok(recount.signal.aborted, 'no need to wait for the timeout after changing the filter');
    await next;
    assert.match(notes[1], /cancel|chang/i);
    assert.equal(calls.length, 2);
  });
}

for (const name of ['aurora', 'daylight', 'sentry', 'original']) {
  test(`${name} stops waiting for a cleanup preview and accepts another click`, async t => {
    const { api, busy, calls, started } = await stalled(t, name);
    const src = name === 'original' ? app : pack(name, name === 'sentry' ? 'pages/settings/cleanup' : 'pages/policies');
    const markers = {
      aurora: ["    body.addEventListener('click'", '    await load();'],
      daylight: ["    view.querySelector('#run').onclick", '\n  };\n  draw();'],
      sentry: ["  $('pol-run').onclick", '\n  return () =>'],
      original: ["    $('pol-run').onclick", '\n  };']
    };
    const button = { isConnected: true };
    const notes = [], toast = text => notes.push(text);
    let selected = car;
    const current = () => selected;
    const scope = run(between(pack('sentry', 'core'), 'export function scope(', '\n}\n') + '\n} return scope;', { api, toast });
    run(between(src, ...markers[name]), {
      v: car, admin: true, state: { admin: true, route: 'policies' }, ctx: { alive: () => true, scope: {} },
      current, vehicle: current, api, busy, scope, toast, fail: e => toast(e.message), enc: String,
      changes: () => ({}), read: () => ({}), dead: false, running: null, url: '/api/vehicles/a/policy',
      policyRequest: 0, seq: 1, renderSeq: 1, policiesTab: 'retention', $: () => button,
      view: { querySelector: () => button }, body: { addEventListener: (_, fn) => { button.onclick = fn; } }
    });
    const click = () => button.onclick({ currentTarget: button, target: { closest: () => button } });
    const first = click();
    const count = await started();
    assert.match(count.url, /\/policy\/preview$/);
    if (name === 'daylight') assert.ok(button.disabled);
    t.mock.timers.tick(30000);
    assert.ok(count.signal?.aborted, 'cleanup preview was aborted');
    await first;
    assert.ok(!button.disabled);
    assert.match(notes[0], /took too long|timed out/i);
    const next = click();
    const other = await started(1);
    selected = { id: 'b' };
    t.mock.timers.tick(500);
    assert.ok(other.signal.aborted, 'a car switch aborted the preview');
    await next;
    assert.ok(!button.disabled);
    assert.equal(calls.length, 2);
  });
}

async function original(admin, request) {
  const footage = { vehicleId: car.id, category: 'Recent', date: '', offset: 0, open: new Set([day]),
    selected: new Set(), expanded: new Set(), pickedRecs: new Map() };
  const state = { admin, route: 'footage', footage };
  const controls = {}, notes = [], questions = [];
  const control = key => controls[key] ||= { dataset: {}, addEventListener(type, fn) { this['on' + type] = fn; } };
  const row = { dataset: { id: recording.id }, classList: { toggle: noop }, querySelector: control };
  const page = { querySelector: control, querySelectorAll: s => s === '.rec' ? [row] : [] };
  const api = async (url, opts) => {
    if (url.includes('/days?')) return { days: [{ day, byCategory: { Recent: 1 }, recordings: 1 }], total: 1, dates: [day] };
    if (url.includes('/recordings?')) return { total: 1, recordings: [recording] };
    if (url.endsWith('/speeds/status')) return {};
    return request(url, opts);
  };
  const code = between(app, '  const esc = ', '  const icon = ') + between(app, '  function bytes(', '  function took(')
    + between(app, '  pages.footage = ', '  async function play(');
  const handlers = run(`const pages = {}, renderSeq = 1; ${code}
    footDays = days; dayHoursLoad = Promise.resolve(); return { pages, deleteDays };`, {
    state, api, page, $: id => page.innerHTML?.includes(`id="${id}"`) && id !== 'usb-status' ? control(id) : null,
    current: () => car, head: () => '', pills: () => '',
    toast: (text, bad) => notes.push({ text, bad }), confirmDialog: async q => { questions.push(q); return true; },
    days: { ...await import('../web/footageDays.js'), crossingChecked: () => true }
  });
  return { ...handlers, controls, page, questions, notes, state };
}

test('Original recounts the checked midnight minutes and reports any whole recordings already moved', async () => {
  const crossing = { recordings: 1, minutes: 3, bytes: 12 };
  for (const now of [{ ...crossing, minutes: 4 }, { ...crossing, bytes: 20 }, { ...crossing, recordings: 2 }, null]) {
    const calls = [];
    const t = await original(true, async (url, { body }) => {
      calls.push([url.split('/').pop(), body]);
      if (body.preview) return body.crossing === 'only' ? { crossing: now } : { recordings: 1, bytes: 5, crossing };
      if (url.endsWith('/trash-preview')) return { recordings: 1 };
      return { moved: body.ids || ['part'] };
    });
    await t.deleteDays(car, day, false);
    assert.match(t.questions[0].body, /3 minutes/);
    assert.deepEqual(calls.slice(2), [
      ['trash', { ids: ['one'] }],
      ['trash-days', { day, through: false, category: 'Recent', crossing: 'only', waitForResult: true, preview: true }]
    ]);
    assert.match(t.notes[0].text, /1 moved/i);
    assert.match(t.notes[0].text, /midnight.*changed/i);
    assert.ok(t.notes[0].bad);
  }
});

function viewer(answer) {
  const parent = new EventTarget();
  const window = Object.assign(new EventTarget(), { parent });
  const location = { pathname: '/studio/index.html', search: '?vehicle=a', origin: 'https://manager' };
  const element = () => ({ dataset: {}, style: {}, querySelector: () => null, querySelectorAll: () => [] });
  const document = { documentElement: element(), createElement: element, addEventListener: noop, querySelectorAll: () => [] };
  const fetch = async url => url === '/api/auth/me' ? answer() : { ok: true, json: async () => ({ vehicles: [car] }) };
  run(read('web/electronApiShim.js'), { window, document, location, fetch });
  const browser = run(read('src/renderer/scripts/core/clipBrowser.js') + '\nreturn { initClipBrowser, renderClipList };',
    { window, document, escapeHtml: String, t: String });
  const clipList = { ...element(), appendChild(item) { this.innerHTML = item.innerHTML; } };
  const library = {
    dayData: new Map([[day, { recent: [recording], sentry: new Map(), saved: new Map() }]]),
    dayCollections: new Map([['recent:' + day, { id: 'one', day, deletion: { allowed: true, path: '/clips' } }]])
  };
  browser.initClipBrowser({ clipList, dayFilter: { value: day }, getLibrary: () => library });
  browser.renderClipList();
  return {
    clipList,
    reconnect: () => parent.dispatchEvent(new Event('sentry-live-again')),
    shown: () => window.dispatchEvent(Object.assign(new Event('message'), { origin: location.origin, source: parent, data: { type: 'shown' } }))
  };
}

for (const event of ['shown', 'reconnect']) {
  test(`Viewer recovers after a failed role check on ${event} and keeps delete hidden until confirmed`, async () => {
    let role;
    const t = viewer(async () => {
      if (!role && event === 'shown') throw Error('Offline');
      return { ok: !!role, status: role ? 200 : 503, json: async () => ({ role }) };
    });
    await tick();
    assert.doesNotMatch(t.clipList.innerHTML, /clip-delete-btn/);
    role = 'admin';
    t[event]();
    assert.doesNotMatch(t.clipList.innerHTML, /clip-delete-btn/);
    await tick();
    assert.match(t.clipList.innerHTML, /clip-delete-btn/);
  });
}

test('Original watch-only selection and recording rows omit protection and speed indexing handlers', async () => {
  for (const admin of [true, false]) {
    const t = await original(admin);
    await t.pages.footage();
    t.controls['input[type=checkbox]'].onchange({ target: { checked: true } });
    assert.equal(t.state.footage.selected.size, 1);
    assert.match(t.page.innerHTML, /data-play>/);
    for (const key of ['sel-protect', 'sel-unprotect', 'speed-index', '[data-protect]']) {
      assert.equal(t.page.innerHTML.includes(key.replace(/[\[\]]/g, '')), admin, key);
      assert.equal(!!t.controls[key]?.onclick, admin, key);
    }
  }
});

for (const name of ['horizon', 'flux']) {
  test(`${name} recording details keep Play but omit watch-only Protect and Move to Bin handlers`, async () => {
    const flux = name === 'flux';
    const handler = flux ? 'inspect' : 'info';
    const code = between(pack(name, 'pages/footage'), '    async function ' + handler + '(', '    // ---------- filters');
    for (const admin of [true, false]) {
      const controls = {};
      const body = { querySelectorAll: () => [], querySelector: key =>
        controls[key] ||= { addEventListener(type, fn) { this['on' + type] = fn; } } };
      const open = run(code + 'return ' + handler + ';', {
        api: async () => recording, v: car, state: { admin }, app: { admin }, drawer: () => ({ body }),
        sheet: (_, html, opts) => { body.innerHTML = html; opts.onOpen(body, {}); },
        wallDay: String, h: String, esc: String, ico: String, icon: String, count: String, bytes: String,
        size: String, words: String, jsonHtml: String, hasClips: () => true, noClips: () => false
      });
      await open(recording);
      for (const action of ['play', 'prot', 'trash']) {
        const attr = flux ? 'data-i-' + action : `data-i="${action === 'prot' ? 'protect' : action}"`;
        const visible = action === 'play' || admin;
        assert.equal(body.innerHTML.includes(attr), visible, attr);
        assert.equal(!!controls[`[${attr}]`]?.onclick, visible, attr);
      }
    }
  });
}

test('horizon: the totals above Footage follow the days when those answer after the recordings', () => {
  const src = require('node:fs').readFileSync(require('node:path').join(__dirname, '../examples/ui-packs/horizon/web/hz/pages/footage.js'), 'utf8').replace(/\r\n/g, '\n');
  const cut = (from, to) => { const a = src.indexOf(from); const b = src.indexOf(to, a); assert.ok(a >= 0 && b > a, from); return src.slice(a, b); };
  const sum = { textContent: 'before' };
  const page = new Function('$', `
    let days = { recordings: 0, total: 0 }, recDrawn = 0;
    const v = { name: 'Car', timezone: 'UTC' }, meta = {}, since = String, firstScan = () => false, count = (n, w) => n + ' ' + w;
    ${cut('    function drawSum() {', '    function drawHead() {')}
    return { recordings() { recDrawn = 1; drawSum(); }, days(x) { days = x; drawSum(); } };`)(() => sum);
  page.days({ recordings: 3, total: 1 });
  assert.equal(sum.textContent, 'before', 'waits for the recordings');
  page.recordings();
  page.days({ recordings: 16, total: 7 });
  assert.match(sum.textContent, /16 recording on 7 day/);
  assert.match(cut('    function drawDays() {', "      // (the server's sum of every day"), /drawSum\(\);/, 'the days draw it');
  assert.match(cut('    function drawHead() {', "      status(`${count(total"), /drawSum\(\);/, 'and so does the header');
});
