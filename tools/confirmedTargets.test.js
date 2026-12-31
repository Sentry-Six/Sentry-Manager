'use strict';

// Run the built-in page handlers with the network, dialogs and DOM under test control.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const file = (p) => path.join(__dirname, '..', p);
const read = (p) => fs.readFileSync(file(p), 'utf8').replace(/\r\n/g, '\n');
const app = read('web/app.js').replace(/import\('\/(web\/\w+\.js)'\)/g, (_, p) => `import('${pathToFileURL(file(p))}')`);
function between(from, to) {
  const start = app.indexOf(from), end = app.indexOf(to, start + 1);
  assert.ok(start >= 0 && end > start, from);
  return app.slice(start, end);
}
const execute = (code, scope) => new Function(...Object.keys(scope), code)(...Object.values(scope));
const day = '2026-12-08';
const recording = (id, extra) => ({ id, category: 'Recent', day, cameras: [], bytes: 5, ...extra });
const crossing = { minutes: 3, bytes: 40, recordings: 1, can: { logs: 99 } };
const policy = { keepDays: { Recent: 30 }, revision: 11, binDays: 7 };

async function manager(rows = [recording('one')], route = 'footage') {
  const t = { requests: [], questions: [], notes: [], rows, summary: { recordings: rows.length, bytes: rows.length * 5, days: 1 } };
  const car = { id: 'a', name: 'Blue car', timezone: 'America/New_York' };
  const f = { vehicleId: 'a', category: 'Recent', date: '', offset: 0, open: new Set([day]), selected: new Set(rows.map(r => r.id)),
    expanded: new Set(), dayRecs: new Map(), pickedRecs: new Map(), data: { recordings: rows } };
  const state = { admin: true, route, vehicles: [car, { id: 'b', name: 'Red car' }], vehicleId: 'a', footage: f };
  const page = { querySelectorAll: () => [] };
  const fields = { 'dialog-form': { querySelector: () => ({ checked: t.withCan }) } };
  const $ = id => fields[id] || (page.innerHTML?.includes(`id="${id}"`) ? (fields[id] = { dataset: {} }) : null);
  const api = async (url, opts = {}) => {
    const { body } = opts;
    const { pathname, searchParams } = new URL(url, 'http://test');
    const action = pathname.split('/').pop();
    t.requests.push({ action, url, body: structuredClone(body) });
    await t.before?.(action, body, opts);
    if (action === 'days') return { days: [{ day, byCategory: { Recent: 1 }, recordings: 1 }], total: 1, dates: [day] };
    if (action === 'recordings') {
      const offset = Number(searchParams.get('offset'));
      return { total: t.rows.length, offset, recordings: t.rows.slice(offset, offset + 500) };
    }
    if (action === 'trash-days') return body.preview ? t.summary : t.part || { moved: ['part'], skipped: [] };
    if (action === 'trash-preview') return { recordings: t.count ?? body.ids.length, can: { logs: 2 } };
    if (action === 'trash') return t.out || { moved: body.ids, skipped: [], bytes: 5 };
    if (action === 'policy' || action === 'preview') return { policy: { ...policy }, preview: { recordings: 1, bytes: 5 } };
    if (action === 'run') return { lastResult: { moved: 1 } };
    throw Error('Unexpected request ' + url);
  };
  const scope = { page, $, state, api, head: () => '', pills: () => '', loadVehicles: async () => {}, render: () => {},
    toast: (text, bad) => t.notes.push({ text, bad }), FormData: class { get(k) { return fields.pol[k] || null; } },
    confirmDialog: async q => { t.questions.push(q.title + ' ' + q.body); return t.confirm ? t.confirm() : true; },
    days: { ...await import('../web/footageDays.js'), crossingChecked: () => t.crossing } };
  const code = between('  const esc = ', '  const icon = ') + between('  function bytes(', '  function took(')
    + between('  const current = ', '  /** Makes this vehicle') + between('  pages.footage = ', '  async function play(')
    + between('  const POLICY_TABS = ', '  pages.jobs = ');
  const handlers = execute(`let renderSeq = 1; const pages = {}; ${code}
    footDays = days; dayHoursLoad = Promise.resolve();
    return { pages, deleteDays, trash, redraw() { renderSeq++; } };`, scope);
  if (route === 'policies') await handlers.pages.policies('retention');
  return Object.assign(t, { state, f, page, $, ...handlers, run: () => $('pol-run').onclick(),
    moveDay: (through = false) => handlers.deleteDays(car, day, through),
    movePicked: () => handlers.trash(car, [...f.selected]),
    writes: () => t.requests.filter(r => r.body && !r.body.preview && !['trash-preview', 'preview'].includes(r.action)) });
}

for (const [change, switchView] of Object.entries({
  category: t => { t.f.category = 'Saved'; }, date: t => { t.f.date = '2026-12-07'; }, protection: t => { t.f.prot = '1'; },
  vehicle: t => { t.state.vehicleId = 'b'; }, role: t => { t.state.admin = false; }, page: t => t.redraw()
})) {
  test(`day move drops a preview after a change of ${change}`, async () => {
    const t = await manager();
    t.before = (action, body) => { if (action === 'trash-days' && body.preview) switchView(t); };
    await t.moveDay();
    assert.ok(t.requests.some(r => r.action === 'trash-days' && r.body.category === 'Recent'));
    assert.deepEqual([t.questions, t.writes()], [[], []]);
  });
}

test('the day question names the car, date and category and only the previewed IDs move', async () => {
  const t = await manager();
  t.withCan = true;
  t.confirm = () => { t.rows.push(recording('late')); return true; };
  await t.moveDay();
  assert.deepEqual(t.writes(), [{ action: 'trash', url: '/api/vehicles/a/trash', body: { ids: ['one'], withCan: true } }]);
  assert.deepEqual(t.requests.find(r => r.action === 'trash-preview').body, { ids: ['one'] });
  const query = new URL(t.requests.find(r => r.action === 'recordings').url, 'http://test').searchParams;
  assert.deepEqual([query.get('category'), query.get('date')], ['Recent', day]);
  for (const word of [/Blue car/, /2026/, /Recent/, /2 logs/]) assert.match(t.questions[0], word);
});

test('through a date reads every page, keeping protected, continuing and late arrivals out', async () => {
  const rows = Array.from({ length: 500 }, (_, i) => recording('r' + i));
  rows.push(recording('kept', { protected: true }), recording('continuing', { end: '2026-12-09 00:02:00' }),
    recording('late', { day: '1970-01-01', arrivedMs: Date.parse('2026-12-09T05:01:00Z') }),
    recording('earlier', { day: '1970-01-01', arrivedMs: Date.parse('2026-12-09T04:59:00Z') }));
  const t = await manager(rows);
  t.summary = { recordings: 501, protected: 1, continuing: 1, arrivedLater: 1, bytes: 2505, days: 2, crossing, can: { logs: 77 } };
  t.crossing = t.withCan = true;
  await t.moveDay(true);
  const reads = t.requests.filter(r => r.action === 'recordings').map(r => new URL(r.url, 'http://test').searchParams);
  assert.deepEqual(reads.map(q => [q.get('to'), q.get('category'), q.get('offset')]), [[day, 'Recent', '0'], [day, 'Recent', '500']]);
  const [whole, part] = t.writes();
  assert.deepEqual(whole.body, { ids: [...rows.slice(0, 500).map(r => r.id), 'earlier'], withCan: true });
  assert.deepEqual(part.body, { day, through: true, category: 'Recent', crossing: 'only', waitForResult: true });
  assert.match(t.questions[0], /whole recordings/i);
  assert.doesNotMatch(t.questions[0], /every log|77 logs|99 CAN logs/);
});

test('a move too large for the one MiB route stops before asking or moving anything', async () => {
  const t = await manager(Array.from({ length: 17000 }, (_, i) => recording(String(i).padStart(60, '0'))));
  await t.moveDay(true);
  assert.deepEqual([t.questions, t.writes()], [[], []]);
  assert.match(t.notes[0].text, /too many|fewer/i);
});

test('the minutes alone cannot take new whole recordings and still name the car and date', async () => {
  const t = await manager([]);
  t.summary.crossing = crossing;
  t.crossing = true;
  await t.moveDay();
  assert.deepEqual(t.writes().map(r => r.body), [{ day, through: false, category: 'Recent', crossing: 'only', waitForResult: true }]);
  for (const word of [/Blue car/, /2026/, /Recent/]) assert.match(t.questions[0], word);
});

test('an empty day result says nothing moved', async () => {
  const t = await manager([]);
  t.summary.crossing = crossing;
  t.crossing = true;
  t.part = { started: false, recordings: 0 };
  await t.moveDay();
  assert.match(t.notes[0].text, /nothing (was )?moved/i);
});

test('a refused second move still reports the completed move, and a stopped first move stops there', async () => {
  for (const stopped of [false, true]) {
    const t = await manager();
    t.summary.crossing = crossing;
    t.crossing = true;
    if (stopped) t.out = { moved: ['one'], stopped: 'Busy drive' };
    t.before = (action, body) => { if (action === 'trash-days' && !body.preview) throw Error('Drive offline'); };
    await t.moveDay();
    assert.deepEqual(t.writes().map(r => r.action), stopped ? ['trash'] : ['trash', 'trash-days']);
    assert.match(t.notes[0].text, /1 moved/);
    assert.match(t.notes[0].text, stopped ? /Busy drive/ : /Drive offline/);
    assert.ok(t.notes[0].bad);
  }
});

test('protected ticks never enter the preview, total or move even if later unprotected', async () => {
  const rows = [recording('one'), recording('kept', { protected: true, bytes: 600 })];
  const t = await manager(rows);
  t.confirm = () => { rows[1].protected = false; return true; };
  await t.movePicked();
  assert.deepEqual(t.requests.map(r => r.body.ids), [['one'], ['one']]);
  for (const word of [/Blue car/, /1 recording\b/, /5 B\b/, /protected/i]) assert.match(t.questions[0], word);
});

for (const reason of ['selection', 'error', 'count']) {
  test(`a recording preview stops before asking after a change or error (${reason})`, async () => {
    const t = await manager();
    t.before = () => {
      if (reason === 'error') throw Error('Preview unavailable');
      if (reason === 'selection') t.f.selected.clear();
      if (reason === 'count') t.count = 0;
    };
    await t.movePicked();
    assert.deepEqual([t.questions, t.writes()], [[], []], reason);
    if (reason === 'error') assert.match(t.notes[0].text, /Preview unavailable/);
  });
}

test('a failed day ID preview stops the move and reports the server error', async () => {
  const t = await manager();
  t.before = action => { if (action === 'trash-preview') throw Error('Drive unavailable'); };
  await t.moveDay();
  assert.deepEqual([t.questions, t.writes()], [[], []]);
  assert.match(t.notes[0].text, /Drive unavailable/);
});

test('the day preview must match the inventory before any question', async () => {
  const t = await manager();
  t.summary.bytes = 7;
  await t.moveDay();
  assert.deepEqual([t.questions, t.writes()], [[], []]);
  assert.match(t.notes[0].text, /changed/i);
});

test('a change while a footage question is open cancels both kinds of move', async () => {
  for (const move of ['movePicked', 'moveDay']) {
    const t = await manager();
    t.confirm = () => { t.state.admin = false; return true; };
    await t[move]();
    assert.equal(t.questions.length, 1);
    assert.deepEqual(t.writes(), []);
  }
});

test('watch-only Footage keeps playback and offers no delete controls', async () => {
  const t = await manager();
  t.state.admin = false;
  await t.pages.footage();
  assert.match(t.page.innerHTML, /data-play-day/);
  assert.match(t.page.innerHTML, /data-play>/);
  assert.doesNotMatch(t.page.innerHTML, /sel-trash|data-trash|data-delete-day|data-delete-through/);
});

test('a stale Footage control cannot invoke a move after the role changes', async () => {
  const t = await manager();
  t.state.admin = false;
  await t.moveDay();
  await t.movePicked();
  assert.deepEqual(t.requests, []);
});

for (const stage of ['preview', 'question', 'save', 'editing']) {
  test(`Run now rechecks the car and form after ${stage}`, async () => {
    const t = await manager([], 'policies');
    const switchCar = () => { t.state.vehicleId = 'b'; };
    t.before = action => {
      if (stage === 'preview' && action === 'preview' || stage === 'save' && action === 'policy') switchCar();
      if (stage === 'editing' && action === 'preview') { t.$('pol')['keep-Recent'] = '12'; t.$('pol').oninput(); }
    };
    t.confirm = () => { if (stage === 'question') switchCar(); return true; };
    await t.run();
    assert.ok(t.requests.some(r => r.action === 'preview'));
    assert.deepEqual(t.writes().map(r => r.action), stage === 'save' ? ['policy'] : []);
    if (stage === 'preview' || stage === 'editing') assert.deepEqual(t.questions, []);
    else assert.match(t.questions[0], /Blue car/);
  });
}

for (const when of ['before', 'during']) {
  test(`Run now drops a car switch ${when} password confirmation`, async () => {
    const calls = [];
    const t = await manager([], 'policies');
    const api = execute(between('  async function api(', '  /** Ask for the password') + 'return api;', {
      confirmPassword: async () => { calls.push('password'); t.state.vehicleId = 'b'; },
      fetch: async url => {
        calls.push(url);
        if (when === 'before') t.state.vehicleId = 'b';
        return { ok: false, status: 403, json: async () => ({ code: 'CONFIRM_PASSWORD', error: 'Password required.' }) };
      }
    });
    t.before = async (action, body, opts) => { if (action === 'run') await api('/api/vehicles/a/policy/run', opts); };
    await t.run();
    assert.deepEqual(calls, when === 'before' ? ['/api/vehicles/a/policy/run'] : ['/api/vehicles/a/policy/run', 'password']);
  });
}

function snapshots() {
  const calls = [], checks = [], handlers = {};
  const password = { value: '', focus() {}, setCustomValidity() {}, reportValidity() {} };
  const form = { dataset: {}, hidden: true, password, matches: s => s === '[data-confirm]',
    querySelector: s => s === 'input' ? password : {}, querySelectorAll: () => [] };
  const el = {
    querySelector: s => s === '[data-confirm]' ? form : { classList: { add() {} } },
    querySelectorAll: () => [],
    addEventListener(type, fn) { handlers[type] ||= fn; }
  };
  const fetch = async url => {
    if (url === '/api/auth/confirm') await new Promise(resolve => checks.push(resolve));
    if (url.endsWith('/restore') || url === '/api/snapshots') calls.push(url);
    return { ok: true, json: async () => ({ vehicles: [], snapshots: [], role: 'admin', rules: [] }) };
  };
  const health = execute(read('web/health.js').replace(/export /g, '') + '\nreturn createHealthPage;', {
    document: { getElementById: () => ({}) }, fetch, location: {}, setTimeout() {}, alert: assert.fail
  })(el, { h24: () => true });
  const click = (selector, name) => {
    const button = { dataset: { restore: name }, closest: () => ({ cells: [{ textContent: name }] }) };
    return handlers.click({ target: { closest: s => s === selector ? button : null } });
  };
  return { checks, calls, form, destroy: health.destroy, pick: name => click('[data-restore]', name),
    cancel: () => click('[data-cancel]'), make: () => click('[data-snap]'),
    submit() { password.value = 'test'; return handlers.submit({ preventDefault() {}, target: form }); } };
}

test('a pending snapshot password check locks the chosen name and blocks competing actions', async () => {
  const t = snapshots();
  await t.pick('A copy');
  const restore = t.submit();
  await t.pick('B');
  const again = t.submit();
  await t.make();
  assert.equal(t.form.dataset.name, 'A copy');
  assert.equal(t.checks.length, 1);
  t.checks[0]();
  await Promise.all([restore, again]);
  assert.deepEqual(t.calls.filter(s => s.endsWith('/restore')), ['/api/snapshots/A%20copy/restore']);
  assert.equal(t.calls.filter(s => s === '/api/snapshots').length, 1, 'only the initial list was requested');
});

for (const action of ['cancel', 'destroy']) {
  test(`snapshot ${action} invalidates an in-flight password check`, async () => {
    const t = snapshots();
    await t.pick('A');
    const first = t.submit();
    await t[action]();
    if (action === 'cancel') await t.pick('B');
    t.checks[0]();
    await first;
    assert.deepEqual(t.calls.filter(s => s.endsWith('/restore')), []);
    if (action === 'cancel') {
      const second = t.submit();
      t.checks[1]();
      await second;
      assert.ok(t.calls.includes('/api/snapshots/B/restore'));
    }
  });
}

async function viewer(role) {
  const t = { role, moves: [], modals: [] };
  const folder = '/footage/a/TeslaCam/RecentClips';
  const element = () => ({ dataset: {}, style: {}, isConnected: true, remove() { this.isConnected = false; },
    querySelector(s) { return s === '.clip-delete-btn' && this.innerHTML.includes('clip-delete-btn')
      ? (this.button ||= { dataset: { folderpath: folder } }) : null; } });
  const buttons = {};
  const document = { documentElement: element(), body: { appendChild(m) { t.modals.push(m); } },
    createElement: element, getElementById: id => id === 'deleteConfirmModal' ? t.modals.at(-1) : (buttons[id] ||= {}),
    querySelectorAll: () => [], addEventListener() {} };
  const window = { addEventListener() {} };
  const fetch = async (url, opts) => {
    if (url === '/api/studio/trashFolder') t.moves.push(JSON.parse(opts.body));
    return { ok: true, status: 200, json: async () => ({ role: t.role, vehicles: [{ id: 'a', name: 'Blue car' }], success: true }) };
  };
  execute(read('web/electronApiShim.js'), { document, window, fetch, location: { pathname: '/studio/index.html', search: '?vehicle=a' } });
  const code = read('src/renderer/scripts/core/clipBrowser.js').replace(/^import .*;$/gm, '').replace(/export /g, '');
  const browser = execute(code + '\nreturn { initClipBrowser, createClipItem };', {
    window, document, t: String, escapeHtml: String, collectionUsesFolder: () => false, notify() {}
  });
  browser.initClipBrowser({ dayFilter: { value: day } });
  await new Promise(resolve => setImmediate(resolve));
  const item = browser.createClipItem({ id: 'one', day, deletion: { allowed: true, path: folder } }, 'Recent', 'recent');
  return Object.assign(t, { item, click: () => item.button.onclick({ stopPropagation() {} }), confirm: () => buttons.confirmDeleteBtn.onclick() });
}

test('the web Viewer omits delete for a watch-only account', async () => {
  const t = await viewer('viewer');
  assert.doesNotMatch(t.item.innerHTML, /clip-delete-btn/);
});

test('the Viewer rechecks the role at the button and before moving a folder', async () => {
  const old = await viewer('admin');
  old.role = 'viewer';
  await old.click();
  assert.equal(old.modals.length, 0);
  const t = await viewer('admin');
  await t.click();
  await t.confirm();
  assert.equal(t.modals.length, 2);
  t.role = 'viewer';
  await t.confirm();
  assert.deepEqual(t.moves, []);
});

test('both Viewer questions name the car and an administrator can still move the clip', async () => {
  const t = await viewer('admin');
  await t.click();
  await t.confirm();
  await t.confirm();
  assert.deepEqual(t.moves, [{ path: '/footage/a/TeslaCam/RecentClips' }]);
  assert.equal(t.modals.length, 2);
  for (const modal of t.modals) assert.match(modal.innerHTML, /Blue car/);
});

test('a Viewer row replaced while access is checked cannot open a question', async () => {
  const t = await viewer('admin');
  const pending = t.click();
  t.item.remove();
  await pending;
  assert.equal(t.modals.length, 0);
});
