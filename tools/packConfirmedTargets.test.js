'use strict';

// Exercise the pack handlers with delayed API replies and the controls they use.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const dirs = { aurora: 'aurora', daylight: 'dl', flux: 'flux', horizon: 'hz', sentry: 's6' };
const read = file => fs.readFileSync(path.join(__dirname, '..', file), 'utf8').replace(/\r\n/g, '\n');
const pack = (name, file) => read(`examples/ui-packs/${name}/web/${dirs[name]}/${file}.js`);
function between(src, from, to) {
  const i = src.indexOf(from), j = src.indexOf(to, i + 1);
  assert.ok(i >= 0 && j > i, from + ' ... ' + to);
  return src.slice(i, j);
}
const run = (code, env) => new Function(...Object.keys(env), code.replace(/export /g, ''))(...Object.values(env));
const tick = () => new Promise(resolve => setImmediate(resolve));
const none = () => {};
const plural = (n, word) => n + ' ' + word + (n === 1 ? '' : 's');
const results = run(read('web/binResults.js') + '\nreturn { showMove, restoreItem, restoreResult };', {});
const scopeFor = (api, confirmDialog) => run(between(pack('sentry', 'core'), 'export function scope(', '\n}\n') + '\n} return scope;', {
  api, confirmDialog, window: new EventTarget(), location: { hash: '#/footage' }
});

test('horizon: a click on a dashboard alert chooses its car before opening Footage', async () => {
  const app = { vehicleId: 'a', vehicles: [{ id: 'a' }, { id: 'b' }], notes: [{ kind: 'archive', vehicleId: 'b', title: 'Missing clips' }] };
  const root = new EventTarget();
  const alert = run(read('web/alertLinks.js') +
    between(pack('horizon', 'core'), 'export function pickCar(', 'export async function loadCars') +
    pack('horizon', 'alertgo').replace(/^import .*$/gm, '') +
    '\nreturn { alertButton, wireAlertButtons };', { app, h: String, local: { set: none }, bus: { emit: none } });
  const page = pack('horizon', 'pages/dashboard');
  await run('return (async () => {' + between(page, '    function drawAttn()', '    // ---------- black box') +
    between(page, '    agoTimer = setInterval', '    await prefill();') + '})();', {
    ...alert, app, $: () => root, admin: true, age: String, h: String, unitText: String,
    setInterval: none, loadDays: none, drawCluster: none, drawCars: none
  });
  assert.match(root.innerHTML, /href="#\/footage"/);
  const id = /data-alert-car="([^"]+)"/.exec(root.innerHTML)[1];
  root.closest = sel => sel === '[data-alert-car]' ? { dataset: { alertCar: id } } : null;
  root.dispatchEvent(new Event('click'));
  assert.equal(app.vehicleId, 'b');
});

test('sentry: restoring a selection continues after a refusal and counts failed items', async () => {
  const called = [], told = [];
  const api = async url => {
    called.push(url);
    if (url.endsWith('/first/restore')) throw new Error('Drive offline');
    if (url.endsWith('/third/restore')) return { restored: 0, failed: 1, error: 'File unavailable' };
    return { restored: 2, remaining: 0 };
  };
  const restore = run(between(pack('sentry', 'pages/bin'), '  async function run(ids, action)', '  function draw()') + 'return run;', {
    ...results, api, admin: true, valid: () => true, scope: scopeFor(api), ctx: { scope: {} },
    selection: { generation: () => 1, clear: none }, items: [{ id: 'first' }, { id: 'second' }, { id: 'third' }],
    current: () => ({ id: 'a' }), cancel: none, reason: '', busy: false, stale: false, draw: none,
    toast: (text, bad) => told.push({ text, bad }), load: none, plural
  });
  await restore(['first', 'second', 'third'], 'restore');
  assert.deepEqual(called, ['/api/bin/first/restore', '/api/bin/second/restore', '/api/bin/third/restore']);
  assert.equal(told[0].bad, true);
  assert.match(told[0].text, /Restored 2 files/);
  assert.match(told[0].text, /2 (?:items )?failed/i);
  assert.match(told[0].text, /Drive offline/);
  assert.doesNotMatch(told[0].text, /stopped/i);
});

function cleanup(name, changeAt) {
  const src = pack(name, name === 'sentry' ? 'pages/settings/cleanup' : 'pages/policies');
  const asked = [], sent = [], errors = [];
  const v = { id: 'a', name: 'Blue car' }, other = { id: 'b', name: 'Red car' };
  const cars = { admin: true, vehicles: [v, other] };
  let selected = v, alive = true;
  const current = () => selected;
  const change = step => {
    if (changeAt === step) selected = other;
    if (changeAt === 'leave-' + step) alive = false;
    if (changeAt === 'role-' + step) cars.admin = false;
  };
  const api = async (url, opts) => {
    if (url === '/api/auth/me') return { role: cars.admin ? 'admin' : 'watch' };
    if (url.endsWith('/preview')) {
      change('preview');
      return { preview: { recordings: 0 }, policy: { binDays: 5, revision: 1 } };
    }
    if (opts?.method === 'PUT') {
      sent.push(url);
      change('save');
      return { policy: { revision: 2 } };
    }
    if (url.endsWith('/run')) {
      sent.push([url, opts.body.expect]);
      return { moved: [] };
    }
    return {};
  };
  const confirmDialog = async q => { asked.push(q.body); change('question'); return true; };
  const button = { isConnected: true };
  const form = { isConnected: true, querySelector: () => button, dataset: { v: 'a' } };
  const body = { addEventListener(type, fn) { if (type === 'click') button.onclick = fn; } };
  const ctx = { alive: () => alive, scope: {} };
  const env = {
    api, v, ctx, body, form, el: form, view: form, $: key => key === '#pol' ? form : button,
    state: cars, app: cars, admin: true, here: ctx.alive, car: current, current, vehicle: current,
    typed: new Map(), savedNow: none, dead: false, id: v.id, url: '/api/vehicles/a/policy',
    busy: (_, fn) => fn(), act: (_, fn) => fn(), changes: () => ({}), read: () => ({}), noteSent: none,
    scope: scopeFor(api, confirmDialog), save: async () => (await api('/api/vehicles/a/policy', { method: 'PUT' })).policy,
    policy: { revision: 2 }, draw: none, load: none, render: none, asked: 0, running: null,
    confirmDialog, ask: confirmDialog, esc: String, enc: String, h: String, emptyLine: String, ranText: String,
    fail: e => errors.push(e), toast: (msg, kind) => { if (kind === 'bad' || kind === true) errors.push(msg); }
  };
  const code = {
    daylight: ["    view.querySelector('#run').onclick", '\n  };\n  draw();'],
    aurora: ["    body.addEventListener('click'", '    await load();'],
    flux: ["        form.querySelector('[data-run]').onclick", '\n      });\n    };'],
    horizon: ["        form.querySelector('[data-run]').onclick", '\n      });\n    }'],
    sentry: ["  $('pol-run').onclick", '\n  return () =>']
  };
  run(between(src, ...code[name]), env);
  return { asked, sent, errors, click: () => button.onclick({ currentTarget: button, target: { closest: () => button } }) };
}

for (const name of Object.keys(dirs)) {
  test(`${name}: Run now names the car even when only the bin has work`, async () => {
    const t = cleanup(name);
    await t.click();
    assert.deepEqual(t.errors, []);
    assert.match(t.asked[0], /Blue car/);
    assert.deepEqual(t.sent, ['/api/vehicles/a/policy', ['/api/vehicles/a/policy/run', { binDays: 5, revision: 2 }]]);
  });

  test(`${name}: Run now drops a stale preview, answer or save`, async () => {
    for (const when of ['preview', 'leave-preview', 'role-preview', 'question', 'save']) {
      const t = cleanup(name, when);
      await t.click();
      assert.deepEqual(t.errors, [], when);
      assert.equal(t.asked.length, when.endsWith('preview') ? 0 : 1, when);
      assert.deepEqual(t.sent, when === 'save' ? ['/api/vehicles/a/policy'] : [], when);
    }
  });
}

for (const name of ['aurora', 'daylight', 'flux', 'horizon']) {
  const core = pack(name, 'core');
  test(`${name}: a queued question is dropped if its page has changed`, async () => {
    const start = { aurora: 'let dlgBusy =', daylight: 'let dialogTurn =' }[name] || 'let dlgTurn =';
    const ask = name === 'horizon' ? 'ask' : 'confirmDialog';
    const stop = name === 'horizon' ? 'askText' : 'promptDialog';
    let active = true, opened = false;
    const dialog = () => { opened = true; throw new Error('Opened stale question'); };
    const question = run(between(core, start, 'export async function ' + stop) + 'return ' + ask + ';', {
      $: dialog, qs: dialog, esc: String, h: String, document: { querySelector: dialog, createElement: dialog }
    });
    const answer = question({ title: 'Run?', active: () => active });
    active = false;
    assert.equal(await answer.catch(() => null), false);
    assert.equal(opened, false);
  });

  test(`${name}: leaving during password confirmation cancels the retry`, async () => {
    let active = true, count = 0;
    const api = run(between(core, 'export async function api(', '\n}\n') + '\n} return api;', {
      confirmPassword: () => { active = false; }, XRW: {}, ApiError: Error,
      fetch: async () => ++count === 1
        ? { status: 403, json: async () => ({ code: 'CONFIRM_PASSWORD' }) }
        : { ok: true, json: async () => ({}) }
    });
    await api('/api/vehicles/a/policy/run', { body: {}, active: () => active }).catch(none);
    assert.equal(count, 1);
  });
}

const day = '2026-12-10';
const row = (id, time = '11:15:30', fields = {}) => ({
  id, day, start: day + ' ' + time, category: 'Saved', bytes: 10, cameras: [], clipCount: 1, ...fields
});
const list = () => [row('one'), row('two', '09:42:10'), row('kept', '08:00:00', { protected: true })];
const middle = { minutes: 3, recordings: 1, bytes: 12, can: { logs: 33 } };
const dayHelpers = run(read('web/footageDays.js').replace(/^import .*$/gm, '') +
  '\nreturn { lastDay, crossingHtml, runsOnText, movingText };', {});
const createSelection = run(pack('sentry', 'selection') + '\nreturn createSelection;', {});
function footage(name, options = {}) {
  const src = pack(name, 'pages/footage');
  const v = { id: 'a', name: 'Blue car', timezone: 'America/New_York' };
  const recs = options.rows || list(), selected = new Set(), selection = createSelection();
  const f = { category: 'Saved', cat: 'Saved', prot: '', onlyProtected: '', protectedOnly: '', from: '', to: '',
    day, date: day, q: '', text: '', conv: 'all', sel: selected, selected, selection, dayRecs: new Map(), dayHours: new Map() };
  const sent = [], asked = [], told = [], previews = [], queries = [];
  const account = { admin: options.admin !== false };
  let vehicle = v, valid = true;
  const current = () => vehicle;
  const alive = () => valid;
  const toast = text => told.push(text);
  const api = async (url, { body } = {}) => {
    if (url === '/api/auth/me') return { role: account.admin ? 'admin' : 'watch' };
    assert.ok(url.startsWith('/api/vehicles/a/'), url);
    if (url.includes('/recordings?')) {
      const q = new URLSearchParams(url.split('?')[1]);
      queries.push(q);
      const at = Number(q.get('offset'));
      return { total: recs.length, recordings: recs.slice(at, at + 500) };
    }
    if (url.endsWith('/trash-preview') || body?.preview) {
      previews.push(body);
      if (options.refuse) throw new Error('Preview refused');
      if (options.change === 'vehicle') vehicle = { id: 'b', name: 'Red car' };
      if (options.change === 'page') valid = false;
      if (options.change === 'pager') f.offset = 30;
      if (options.change === 'selection mode') f.selecting = true;
      if (options.change === 'category') f.category = f.cat = 'Recent';
      if (options.change === 'role') account.admin = false;
      if (url.endsWith('/trash-preview')) return { recordings: body.ids.length, can: { logs: 4 } };
      const n = body.crossing === 'only' ? 0 : options.whole ?? 2;
      const changed = options.change === 'minutes' && asked.length;
      return { recordings: n, bytes: n * 10, days: 1, can: { logs: 99 }, crossing: changed ? { ...middle, minutes: 8 } : options.crossing };
    }
    sent.push([url, body]);
    return url.endsWith('/trash') ? options.result || { moved: body.ids } : { started: false };
  };
  const confirmDialog = async q => {
    asked.push(q.body);
    if (options.arrive) recs.unshift(row('new'));
    if (options.change === 'answer') vehicle = { id: 'b' };
    q.onConfirm?.({ elements: { withCan: { checked: options.can } }, querySelector: () => ({ checked: options.tick }) });
    return true;
  };
  const base = '/api/vehicles/a', scope = scopeFor(api, confirmDialog);
  const env = {
    ...results, ...dayHelpers, v, f, recs, selected, view$: f, filt: f, chosen: day, view: 'recordings',
    current, car: current, vehicle: current, state: account, app: account, admin: account.admin, ctx: { alive, scope: {} },
    api, base, confirmDialog, ask: confirmDialog, scope, valid: alive, here: alive, dead: false,
    document: { querySelector: () => ({ checked: options.can }) }, crossingChecked: () => options.tick,
    busy: (_, fn) => fn(), act: (_, fn) => fn(), fail: e => toast(e.message), toast, undo: none, draw: none,
    load: none, loadRecs: none, loadHours: none, loadDays: none, loadDay: none, loadVehicles: async () => {},
    dayBeside: none, recQuery: () => f.category, listKey: () => f.cat, byHour: () => false, hourly: () => false,
    h: String, esc: String, enc: encodeURIComponent, count: plural, plural, size: String, bytes: String,
    dayName: String, dayTitle: String, wallDay: String, timeLabel: String, timeOf: String, niceTime: String,
    CATS: [['Saved', 'Saved']], laterText: () => '', SPACE_LATER: 'Space later.', UNDO_MOST: 50,
    UNDO_MS: 1, OPEN_BIN: {}, RUNS_ON: 'Runs on.', CAME_LATER: 'Came later.'
  };
  let code = name === 'sentry' ? '' : between(src, 'const canWithHtml', 'async function followIndex');
  if (name === 'sentry') {
    Object.assign(env, run(pack('sentry', 'format') + '\nreturn { dayKey, carNow };', {}));
    code += between(src, 'export function lastDay', 'const memories') +
      between(src, '  const params = (extra)', '  async function records(day)') +
      between(src, '  let pendingAction;', '  // (Undo works after') +
      'return { days: (day, through) => move(null, day, through), trash: ids => move(ids, null, false, true) };';
  } else if (name === 'daylight') {
    code += between(src, 'export async function moveToBin', '// ---------- the calendar') +
      'return { days: (day, through) => trashDays(v, day, through, ctx.alive, admin), trash: ids => moveToBin(v, recs.filter(r => ids.includes(r.id)), { alive: ctx.alive, admin }) };';
  } else if (name === 'aurora') {
    code += between(src, '    async function trash(ids)', '    const offHours') +
      'return { days: (day, through) => trashDays(through), trash };';
  } else if (name === 'flux') {
    code += between(src, '    let asking = false;', '    // ---------- table') +
      between(src, '    async function trash(ids)', '    async function inspect') +
      'return { days: deleteDays, trash };';
  } else {
    delete env.undo;
    code += between(src, '    let asking = false;', '    async function info(r)') +
      'return { days: trashDays, trash };';
  }
  return { ...run(code, env), recs, sent, asked, told, previews, queries };
}

for (const name of Object.keys(dirs)) {
  test(`${name}: single and ticked moves name the car and time and leave protected IDs out`, async () => {
    const t = footage(name);
    await t.trash(['two', 'kept']);
    assert.deepEqual(t.sent.map(([, body]) => body.ids), [['two']]);
    assert.match(t.asked[0], /Blue car/);
    assert.match(t.asked[0], /09:42/);
  });

  test(`${name}: a failed recording preview stops the move and shows the refusal`, async () => {
    const t = footage(name, { refuse: true });
    // In Sentry the outer act() presents a rejected request.
    await t.trash(['one']).catch(e => t.told.push(e.message));
    assert.deepEqual(t.asked, []);
    assert.deepEqual(t.sent, []);
    assert.match(t.told.join(), /Preview refused/);
  });

  test(`${name}: watch-only handlers cannot preview or submit deletes`, async () => {
    const t = footage(name, { admin: false });
    await t.trash(['two']);
    await t.days(day, false);
    assert.deepEqual([t.asked, t.sent, t.previews], [[], [], []]);
  });

  test(`${name}: a changed vehicle, filter, page or role cancels a pending move`, async () => {
    const changes = ['category', 'vehicle', 'page', 'role', 'answer'];
    if (name === 'sentry') changes.push('pager', 'selection mode');
    for (const change of changes) {
      for (const action of [t => t.days(day, false), t => t.trash(['one'])]) {
        const t = footage(name, { change });
        await action(t);
        assert.equal(t.asked.length, change === 'answer' ? 1 : 0, change);
        assert.deepEqual(t.sent, [], change);
      }
    }
  });

  test(`${name}: a day moves only previewed recordings, with CAN limited to those IDs`, async () => {
    const t = footage(name, { arrive: true, can: true, crossing: middle });
    await t.days(day, false);
    assert.deepEqual(t.sent, [['/api/vehicles/a/trash', { ids: ['one', 'two'], withCan: true }]]);
    assert.match(t.asked[0], /Blue car/);
    assert.match(t.asked[0], /Saved/);
    assert.match(t.asked[0], /4 (?:CAN )?logs/);
    assert.doesNotMatch(t.asked[0], /99 logs|33 CAN logs/);
  });

  test(`${name}: through uses every page, the last clip and the arrival day on the car's clock`, async () => {
    const rows = Array.from({ length: 500 }, (_, i) => row('p' + i, undefined, { protected: true }));
    rows.push(row('first'), row('continues', '23:59:00', { end: '2026-12-11 00:01:00' }),
      row('in-time', '', { day: '1970-01-01', arrivedMs: Date.UTC(2026, 11, 11, 3) }),
      row('late', '', { day: '1970-01-01', arrivedMs: Date.UTC(2026, 11, 11, 6) }));
    const t = footage(name, { rows });
    await t.days(day, true);
    assert.deepEqual(t.sent.map(([, body]) => body.ids), [['first', 'in-time']]);
    assert.equal(t.queries[1].get('offset'), '500');
    assert.equal(t.queries[1].get('category'), 'Saved');
    assert.match(t.asked[0], /older|before/);
  });

  test(`${name}: an oversized day is refused before confirmation without falling back to a date move`, async () => {
    const t = footage(name, { rows: [row('å'.repeat(524288))], whole: 1 });
    await t.days(day, true);
    assert.equal(t.sent.length, 0);
    assert.equal(t.asked.length, 0);
    assert.match(t.told.join(), /fewer|smaller|too many/i);
  });

  test(`${name}: only checked minutes cross midnight, and an empty result says nothing moved`, async () => {
    const t = footage(name, { tick: true, rows: [], whole: 0, crossing: middle });
    await t.days(day, false);
    assert.deepEqual(t.sent, [['/api/vehicles/a/trash-days', { day, through: false, category: 'Saved', crossing: 'only', waitForResult: true }]]);
    assert.match(t.told.join(), /nothing was moved/i);
    assert.doesNotMatch(t.told.join(), /progress|Moving |could not confirm/i);
  });

  test(`${name}: a combined move reports the whole recordings and empty midnight result separately`, async () => {
    const t = footage(name, { tick: true, crossing: middle, can: true });
    await t.days(day, false);
    assert.deepEqual(t.sent, [
      ['/api/vehicles/a/trash', { ids: ['one', 'two'], withCan: true }],
      ['/api/vehicles/a/trash-days', { day, through: false, category: 'Saved', crossing: 'only', waitForResult: true }]
    ]);
    assert.match(t.told.join(), /2 .*moved/i);
    assert.match(t.told.join(), /nothing was moved across midnight/i);
  });

  test(`${name}: duplicate recording IDs from a changing list cancel the day move`, async () => {
    const t = footage(name, { rows: [row('one'), row('one')] });
    await t.days(day, false);
    assert.deepEqual(t.asked, []);
    assert.deepEqual(t.sent, []);
    assert.match(t.told.join(), /changed/i);
  });

  test(`${name}: a changed midnight preview leaves those minutes alone`, async () => {
    const t = footage(name, { tick: true, rows: [], whole: 0, crossing: middle, change: 'minutes' });
    await t.days(day, false);
    assert.deepEqual(t.sent, []);
    assert.match(t.told.join(), /changed/i);
  });

  test(`${name}: a partial move stops before minutes across midnight`, async () => {
    const t = footage(name, { tick: true, crossing: middle, result: { moved: ['one'], stopped: 'Drive offline' } });
    await t.days(day, false);
    assert.deepEqual(t.sent.map(([url]) => url), ['/api/vehicles/a/trash']);
    assert.match(t.told.join(), /Drive offline/);
  });
}

function table(name, { admin = true } = {}) {
  const src = pack(name, 'pages/footage'), flux = name === 'flux';
  const f = { cur: 0, cursor: 0, anchor: null, selected: new Set(), sel: new Set(), q: '', conv: 'all' };
  const events = {}, deleted = [], refreshes = [];
  const document = { activeElement: null };
  const box = { addEventListener: (type, fn) => { events[type] = fn; }, querySelector: () => null,
    querySelectorAll: () => [], children: [] };
  const refresh = () => refreshes.push(true);
  const target = id => ({
    dataset: { act: 'trash' },
    closest: selector => selector.includes('[data-id]') ? { dataset: { id, i: '0' } }
      : selector === '[data-act]' ? { dataset: { act: 'trash' } } : selector === '#fo-table' ? box : null
  });
  const keep = flux ? between(src, '    /** Draws the list again', '    /** Once, when it is in the list')
    : between(src, "    let listOf = '';", '    /** Once, when it is in the list');
  const clicks = flux ? between(src, '    function rowOf(', "    $('#fo-bulk').addEventListener")
    : between(src, '    function drawBulk()', "    $('#ft-bulk').addEventListener");
  const keys = between(src, '      onKey(e) {', flux ? '      commands: () =>' : '\n    };\n  }');
  const api = run(`
    let shown = list(), recs = shown.slice();
    const filtered = () => recs;
    ${keep}
    ${clicks}
    const keys = { ${keys} };
    return {
      press: () => keys.onKey({ target: document.activeElement || {}, key: 'Delete' }),
      redraw(rows) {
        recs = rows;
        ${flux ? 'keepRow(() => { shown = filtered(); });' : 'listOf = listKey(); relist(); keepRow(() => {});'}
      },
      remove: () => { recs.splice(1, 1); }
    };`, {
    list, f, document, $: () => box, recQuery: () => '', byHour: () => false, hourly: () => false,
    state: { admin }, app: { admin }, loadRecs: refresh, load: refresh, toast: none, trash: ids => deleted.push(ids)
  });
  return { ...api, deleted, refreshes, f, click: () => events.click({ target: target('two') }),
    focus: id => { document.activeElement = target(id); events.focusin?.({ target: document.activeElement }); },
    blur: () => { document.activeElement = null; } };
}

for (const name of ['flux', 'horizon']) {
  test(`${name}: Delete uses the focused button's recording and follows it past a new row`, () => {
    const t = table(name);
    t.focus('two');
    t.press();
    assert.deepEqual(t.deleted, [['two']]);
    t.redraw([row('new'), ...list()]);
    assert.equal(name === 'flux' ? t.f.cursor : t.f.cur, 2);
    t.blur();
    t.press();
    assert.deepEqual(t.deleted, [['two'], ['two']]);
  });

  test(`${name}: a missing focused recording never deletes the row that took its place`, () => {
    const t = table(name);
    t.focus('two');
    t.remove();
    t.press();
    t.redraw([row('one'), row('new')]);
    t.blur();
    t.press();
    assert.deepEqual(t.deleted, []);
  });

  test(`${name}: stale row clicks refresh instead of using a missing recording`, () => {
    const t = table(name);
    t.remove();
    t.click();
    assert.deepEqual(t.deleted, []);
    assert.equal(t.refreshes.length, 1);
  });

  test(`${name}: watch-only shortcuts cannot delete`, () => {
    const t = table(name, { admin: false });
    t.focus('two');
    t.press();
    assert.deepEqual(t.deleted, []);
  });
}

for (const name of ['aurora', 'daylight', 'flux', 'horizon']) {
  test(`${name}: watch-only rows keep playback and have no delete button`, () => {
    const src = pack(name, 'pages/footage');
    const env = {
      v: {}, f: { day, date: day, sel: new Set(), selected: new Set(), cur: 0, cursor: 0 }, shown: list(),
      h: String, esc: String, icon: String, ico: String, wall: String, wallDay: String, timeOf: String, niceTime: String,
      size: String, bytes: String, count: plural, plural, dayName: String, footMinutes: String, dur: String, trackLength: String,
      CAT_CHIP: {}, CATEGORY: { Saved: {} }, CAT_TONE: {}, CAMS: [], chip: String, pill: String, words: String,
      hasClips: () => true, noClips: () => false, encodedChip: none, codec: none, codecCell: none, camsCell: none, placeText: none
    };
    const code = {
      aurora: ['function card(', '\n}\n', '\n} return card(v, shown[0], false, false, admin);'],
      daylight: ['function recCard(', '\n}\n', '\n} return recCard(v, shown[0], false, false, admin);'],
      flux: ['      const rows = shown.map(', "      const html = head", 'return rows;'],
      horizon: ['      const html = shown.map(', '      keepRow(()', 'return html;']
    }[name];
    const render = admin => run(between(src, code[0], code[1]) + code[2], { ...env, admin, state: { admin }, app: { admin } });
    const trash = /data-(?:trash|act="trash")/;
    assert.match(render(true), trash);
    assert.match(render(false), /data-(?:play|act="play")/);
    assert.doesNotMatch(render(false), trash);
  });
}

test('daylight: the Viewer also hides Move to Recycle Bin from watch-only accounts', () => {
  const actions = between(pack('daylight', 'pages/viewer'), '    <div class="actions">', '    ${details(\'Keyboard shortcuts\'');
  const buttons = admin => run('return `' + actions + '`;', { rec: row('one'), icon: String, hour: null, st: {}, admin });
  assert.match(buttons(true), /id="trash"/);
  assert.doesNotMatch(buttons(false), /id="trash"/);
});

for (const name of ['aurora', 'daylight']) {
  test(`${name}: changing cars at the password question also cancels the policy save`, async () => {
    let current = { id: 'a' }, calls = 0;
    const api = run(between(pack(name, 'core'), 'export async function api(', '\n}\n') + '\n} return api;', {
      XRW: {}, ApiError: Error, confirmPassword: () => { current = { id: 'b' }; },
      fetch: async () => ++calls === 1
        ? { status: 403, json: async () => ({ code: 'CONFIRM_PASSWORD' }) }
        : { ok: true, json: async () => ({ policy: {} }) }
    });
    const end = name === 'aurora' ? "    body.addEventListener('submit'" : '  const wire =';
    const save = run(between(pack(name, 'pages/policies'), 'const save = async', end) + 'return save;', {
      api, v: current, url: '/api/vehicles/a/policy', enc: String, current: () => current, vehicle: () => current,
      ctx: { alive: () => true }, dead: false, was: { keepDays: {} }, asked: 0, fill: none, note: none, changes: () => ({})
    });
    await save({ binDays: 2 }).catch(none);
    assert.equal(calls, 1);
  });
}
