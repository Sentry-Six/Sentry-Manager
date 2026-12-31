'use strict';

// The Recycle Bin, Policies and Footage pages of the interfaces: one vehicle's list is never
// emptied as another's, the words about automatic deletion are true, and no day is lost or
// listed twice.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const PACKS = 'examples/ui-packs';
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8').replace(/\r\n/g, '\n');
const notes = () => import(pathToFileURL(path.join(ROOT, 'web/cleanupNotes.js')).href);
const tick = () => new Promise((r) => setTimeout(r, 5));
function later() {
  const d = {};
  d.promise = new Promise((resolve, reject) => { d.resolve = resolve; d.reject = reject; });
  return d;
}
/** The code of a file between two marks (the first kept, the second not). */
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}

// ---------- the words ----------
test('the Recycle Bin note says what the cleanup policy deletes', async () => {
  const { binNote } = await notes();
  const on = { enabled: true, binDays: 7 };
  const car = binNote([{ name: 'Car A', policy: on }]);
  assert.equal(car.auto, true);
  assert.match(car.text, /7 days/);
  assert.doesNotMatch(car.text, /deleted by itself/);
  const both = binNote([{ name: 'Car A', policy: on }, { name: 'Car B', policy: { enabled: true, binDays: 1 } }, { name: 'Car C', policy: { enabled: true, binDays: null } }]);
  assert.match(both.text, /Car A after 7 days, Car B after 1 day\./);
  assert.doesNotMatch(both.text, /Car C/);
  for (const policy of [{ enabled: false, binDays: 7 }, { enabled: true, binDays: null }]) {
    const none = binNote([{ name: 'Car A', policy }]);
    assert.equal(none.auto, false);
    assert.match(none.text, /Nothing here is deleted by itself/);
  }
  // a policy that could not be read is never taken for "nothing is deleted"
  assert.equal(binNote([{ name: 'Car A', policy: null }]).auto, true);
  assert.equal(binNote([]).auto, false);
});

test('Run now says what it deletes for good', async () => {
  const { emptyLine, ranText } = await notes();
  assert.equal(emptyLine(null), '');
  assert.match(emptyLine(7), /older than 7 days will be deleted for good/);
  assert.equal(ranText(0, null), '0 recordings moved to the Recycle Bin.');
  assert.equal(ranText(1, 7), '1 recording moved to the Recycle Bin.');
  assert.match(ranText(0, 7), /older than 7 days/);
  // a run that left old items waiting does not say they were cleared
  assert.match(ranText(0, 7, true), /Nothing was deleted from the Recycle Bin yet/);
  assert.equal(ranText(2, 7, true), '2 recordings moved to the Recycle Bin.');
  // the run's own counts, from a server that sends them
  const failed = ranText(0, 7, undefined, { emptied: 0, binFailed: 1 });
  assert.match(failed, /1 old item in the Recycle Bin could not be deleted/);
  assert.doesNotMatch(failed, /were cleared|deleted from the Recycle Bin for good/);
  assert.equal(ranText(0, 7, undefined, { emptied: 3 }), '3 old items deleted from the Recycle Bin for good.');
  assert.match(ranText(2, 7, undefined, { emptied: 3, binFailed: 1 }), /^2 recordings moved .* 3 old items deleted .* 1 old item in the Recycle Bin could not/);
  assert.match(ranText(0, 7, undefined, { emptied: 0 }), /^Nothing to move/);
  assert.equal(ranText(0, 7, undefined, {}), ranText(0, 7), 'an older server');
});

test('a cleanup policy that has not run yet says when it first does, in every interface', async () => {
  const { firstRunText } = await notes();
  const p = { enabled: true, runAt: '03:30', lastRunAt: null, lastResult: null };
  assert.match(firstRunText(p), /first run .* 03:30\.$/);
  for (const x of [{ enabled: false }, { lastRunAt: 5 }, { lastResult: { error: 'x' } }]) assert.equal(firstRunText({ ...p, ...x }), '', JSON.stringify(x));
  for (const f of ['web/app.js', ...['horizon/web/hz/pages/policies', 'flux/web/flux/pages/policies', 'aurora/web/aurora/pages/policies', 'daylight/web/dl/pages/policies', 'sentry/web/s6/pages/settings/cleanup'].map((d) => `${PACKS}/${d}.js`)]) {
    assert.match(read(f), /did not run: [^\n]*: firstRunText\(/, f);
  }
});

test('Delete through this date says what came later and stays', async () => {
  const { laterText } = await notes();
  assert.equal(laterText(undefined), '');
  assert.match(laterText(1), /^ 1 recording from .* stays\.$/);
  assert.match(laterText(3), /^ 3 recordings from .* stay\.$/);
  for (const f of ['web/app.js', ...['horizon/web/hz', 'flux/web/flux', 'aurora/web/aurora', 'daylight/web/dl'].map((d) => `${PACKS}/${d}/pages/footage.js`)]) {
    assert.match(read(f), /arrivedLater \? CAME_LATER :/, f);
    assert.match(read(f), /laterText\(\w+\.arrivedLater\)/, f);
  }
});

test('a helper server gets a new address in place, in every interface', () => {
  for (const f of ['web/app.js', ...['horizon/web/hz/pages/nodes', 'flux/web/flux/pages/nodes', 'aurora/web/aurora/pages/nodes', 'daylight/web/dl/pages/nodes', 'sentry/web/s6/pages/settings/helpers'].map((d) => `${PACKS}/${d}.js`)]) {
    assert.match(read(f), />Change address<\/button>/, f);
    assert.match(read(f), /method: 'PUT',\s*body: \{ address \}/, f);
  }
});

test('every interface uses those words', () => {
  const bins = ['horizon/web/hz', 'flux/web/flux', 'aurora/web/aurora', 'daylight/web/dl'];
  for (const dir of bins) {
    const bin = read(`${PACKS}/${dir}/pages/bin.js`);
    assert.match(bin, /readBinNote\(/, dir);
    assert.doesNotMatch(bin, /deleted (by itself|automatically|on its own)/, dir);
    const policies = read(`${PACKS}/${dir}/pages/policies.js`);
    assert.match(policies, /emptyLine\(bin\)/, dir);
    assert.match(policies, /bin, out\.binWaits(, out)?\)/, dir);
    assert.match(policies, /binWaits \? BIN_WAITS/, dir);
    assert.match(policies, /recordings && !bin|!n && !bin/, `${dir}: a run that only empties the bin still runs`);
  }
  const app = read('web/app.js');
  assert.match(app, /readBinNote\(/);
  assert.match(app, /emptyLine\(bin\)/);
  assert.doesNotMatch(app, /Recycle Bin is deleted automatically/);
});

// ---------- Recycle Bin: whose list, whose deletion ----------
async function binPage(pack) {
  const part = () => ({ on: {}, addEventListener(t, f) { this.on[t] = f; }, style: {}, closest: () => part(), innerHTML: '', textContent: '', className: '', disabled: false, hidden: false, checked: false });
  const parts = new Map();
  const el = { innerHTML: '', querySelector(s) { if (!parts.has(s)) parts.set(s, part()); return parts.get(s); } };
  const cars = [{ id: 'a', name: 'Car A' }, { id: 'b', name: 'Car B' }];
  const t = { cur: cars[0], cars, posts: [], asked: [], answers: {}, el };
  const api = async (url, opts) => {
    if (opts?.body) { t.posts.push([url, opts.body]); await t.posted?.(); return { deleted: 1, bytes: 1, failed: 0 }; }
    if (/\/policy$/.test(url)) return { policy: { enabled: true, binDays: 7 } };
    const id = new URLSearchParams(url.split('?')[1]).get('vehicle');
    return t.answers[id] ? t.answers[id]() : { items: [{ id: `item-${id}`, label: `rec-${id}`, bytes: 1, files: [], reason: 'user' }] };
  };
  const text = (x) => String(x);
  const none = () => '';
  const confirm = async (q) => { t.asked.push(q.body); await t.during?.(); return !t.no; };
  const run = async (btn, fn) => fn();
  const kept = { get: (key, first) => first, set() {} };
  const core = {
    local: kept, store: kept, h: text, esc: text, ico: none, icon: none, api, app: { vehicles: cars, admin: true }, state: { vehicles: cars, admin: true }, car: () => t.cur, current: () => t.cur,
    size: text, bytes: text, count: (n, w) => `${n} ${w}`, plural: (n, w) => `${n} ${w}`, stampFull: none, isoish: none, toast() {},
    ask: confirm, confirmDialog: confirm, act: run, busy: run, segs: none, onSegs() {}, pill: none, loadCars: async () => {}, loadVehicles: async () => {},
    debounce: (f) => f, blank: (a, b = '') => a + b, paint(node, html) { node.innerHTML = html; }, liveDraw(region, draw) { draw(); }
  };
  const ui = { seg: none, wireSeg() {}, empty: (a, b = '') => a + b, chip: none };
  const key = `binPage_${pack}_${Math.random().toString(36).slice(2)}`;
  globalThis[key] = { '/web/binResults.js': { ...await import('../web/binResults.js'), describeRows() {} }, '../core.js': core, '../ui.js': ui, '/web/cleanupNotes.js': await notes(), '/web/footageDays.js': await import(pathToFileURL(path.join(ROOT, 'web/footageDays.js')).href) };
  const file = pack === 'horizon' ? `${PACKS}/horizon/web/hz/pages/bin.js` : `${PACKS}/flux/web/flux/pages/bin.js`;
  const src = read(file).replace(/^import (\{[^}]*\}) from '([^']+)';$/gm, (_, names, from) => `const ${names} = globalThis.${key}['${from}'];`);
  const page = (await import(`data:text/javascript;base64,${Buffer.from(src).toString('base64')}`)).default;
  t.m = await page.mount(el, { status() {} });
  t.pick = (i) => { t.cur = cars[i]; (t.m.onCar || t.m.onVehicle)(); };
  const [list, empty, note] = pack === 'horizon' ? ['#b-list', '#b-empty', '#b-note'] : ['#bin-table', '#bin-empty', '#bin-note'];
  t.list = () => el.querySelector(list).innerHTML;
  t.empty = el.querySelector(empty);
  t.note = () => el.querySelector(note).textContent;
  const [sub, del, restore, filter] = pack === 'horizon' ? ['#b-sub', '#b-del', '#b-restore', '#b-q'] : ['#bin-sub', '#bin-del-sel', '#bin-restore-sel', '#bin-text'];
  t.sub = () => el.querySelector(sub).textContent;
  t.del = el.querySelector(del);
  t.restore = el.querySelector(restore);
  t.filter = (value) => el.querySelector(filter).on.input({ target: { value } });
  t.tick = (id) => el.querySelector(list).on.click({ target: {
    id: '', checked: true, matches: () => true,
    closest: (s) => (s === 'li[data-id]' || s === 'tr[data-item]' ? { dataset: { id, item: id } } : null)
  } });
  return t;
}

for (const pack of ['horizon', 'flux']) {
  test(`${pack}: Empty never acts on a vehicle whose list is not shown`, async () => {
    const t = await binPage(pack);
    assert.match(t.list(), /rec-a/);
    assert.match(t.note(), /7 days/);
    const b = later();
    t.answers.b = () => b.promise;
    t.pick(1);
    // B is still loading: A's list is gone and there is nothing to empty
    assert.doesNotMatch(t.list(), /rec-a/);
    assert.equal(t.empty.disabled, true);
    await t.empty.onclick();
    b.reject(new Error('server restarting'));
    await tick();
    assert.match(t.list(), /server restarting[\s\S]*data-retry/);
    assert.equal(t.empty.disabled, true);
    await t.empty.onclick();
    assert.deepEqual(t.posts, []);
    // it answers now: what is asked and what is deleted are both B's
    delete t.answers.b;
    t.pick(1);
    await tick();
    assert.match(t.list(), /rec-b/);
    await t.empty.onclick();
    assert.match(t.asked.at(-1), /Car B/);
    assert.deepEqual(t.posts, [['/api/bin/empty', { confirm: true, vehicle: 'b', ids: ['item-b'] }]]);
  });

  test(`${pack}: Empty deletes only what its question counted`, async () => {
    const t = await binPage(pack);
    const item = (id) => ({ id, label: id, bytes: 1, files: [], reason: 'user' });
    t.during = async () => {
      t.answers.a = () => ({ items: [item('item-a'), item('item-new')] });
      t.m.onTopics(['bin']);
      await tick();
    };
    await t.empty.onclick();
    assert.match(t.list(), /item-new/);
    assert.deepEqual(t.posts, [['/api/bin/empty', { confirm: true, vehicle: 'a', ids: ['item-a'] }]]);
  });

  test(`${pack}: a late answer never replaces the newer list`, async () => {
    const t = await binPage(pack);
    const b = later();
    t.answers.b = () => b.promise;
    t.pick(1);
    t.pick(0);
    await tick();
    b.resolve({ items: [{ id: 'item-b', label: 'rec-b', bytes: 1, files: [], reason: 'user' }] });
    await tick();
    assert.match(t.list(), /rec-a/);
    assert.doesNotMatch(t.list(), /rec-b/);
  });
}

for (const pack of ['horizon', 'flux']) {
  const item = (id, bytes = 1) => ({ id, label: id, bytes, fileCount: 2, conflict: id === 'c', reason: 'user' });
  const filled = async (ids) => {
    const t = await binPage(pack);
    t.reads = 0;
    t.answers.a = () => { t.reads++; return { items: ids.map((id, i) => item(id, i + 1)) }; };
    t.m.onTopics(['bin']);
    await tick();
    t.reads = 0;
    return t;
  };

  test(`${pack}: Delete selected forever sends the ticked items only, and names those the filter hides`, async () => {
    const t = await filled(['a', 'b', 'c', 'd', 'e']);
    assert.match(t.list(), /2 file/);
    assert.equal(t.list().match(/name (is )?taken/g).length, 1, 'the brief list says which has a conflict');
    // nothing ticked: no request, which without a list would mean the whole bin
    assert.equal(t.del.disabled, true);
    await t.del.onclick();
    assert.deepEqual([t.posts, t.asked], [[], []]);
    await t.tick('b');
    await t.tick('d');
    assert.equal(t.del.disabled, false);
    assert.match(t.sub(), /2 selected \(6\)/);
    t.no = true;
    await t.del.onclick();
    assert.match(t.asked[0], /2 item[^]*>6<[^]*Car A[^]*cannot be undone/);
    assert.doesNotMatch(t.asked[0], /not shown/);
    assert.deepEqual(t.posts, [], 'Cancel');
    t.no = false;
    t.filter('b');
    t.during = async () => {
      t.answers.a = () => ({ items: ['a', 'b', 'c', 'd', 'e', 'new'].map((id) => item(id)) });
      t.m.onTopics(['bin']);
      await tick();
    };
    await t.del.onclick();
    assert.match(t.asked[1], /1 of these is not shown now/);
    assert.deepEqual(t.posts, [['/api/bin/empty', { confirm: true, vehicle: 'a', ids: ['b', 'd'] }]]);
  });

  test(`${pack}: Restore selected reads the list once, after the last item`, async () => {
    const t = await filled(['a', 'b', 'c']);
    for (const id of ['a', 'b', 'c']) await t.tick(id);
    t.posted = async () => { t.m.onTopics(['bin']); await tick(); };
    await t.restore.onclick({ currentTarget: null });
    assert.deepEqual([t.posts.length, t.reads], [3, 1]);
    t.m.onTopics(['bin']);
    await tick();
    assert.equal(t.reads, 2, 'a later change is followed again');
  });

  test(`${pack}: an empty list says what other vehicles have`, async () => {
    const t = await filled([]);
    assert.match(t.list(), /The Recycle Bin is empty\./);
    t.cars[1].binItems = 12;
    t.m.onTopics(['bin']);
    await tick();
    assert.match(t.list(), /Nothing here for Car A\. 12 item of other vehicles\.[^]*data-every/);
    assert.match(read(`${PACKS}/${pack === 'horizon' ? 'horizon/web/hz' : 'flux/web/flux'}/pages/bin.js`), /\.set\('bin[.:]scope', x\)/);
  });
}

// ---------- the vehicle changed while a page loads ----------
test('a vehicle picked while the Viewer (Aurora: any of its pages) still loads is not ignored', () => {
  for (const [file, ev] of [[`${PACKS}/horizon/web/hz/main.js`, 'car'], [`${PACKS}/flux/web/flux/main.js`, 'vehicle']]) {
    const src = read(file).match(new RegExp(`bus\\.on\\('${ev}', \\(\\) => \\{\\n[\\s\\S]*?\\n\\}\\);`))[0];
    const fire = (mounted, id) => {
      const did = [];
      let fn;
      new Function('bus', 'mounted', 'mountedId', 'go', 'render', src)({ on: (_, f) => { fn = f; } }, mounted, id, (h) => did.push(h), () => did.push('render'));
      fn();
      return did;
    };
    assert.deepEqual(fire(null, 'viewer'), ['#/viewer'], file);
    assert.deepEqual(fire(null, 'footage'), ['render'], file);
    assert.deepEqual(fire({}, 'settings'), [], file);
  }
  const src = read(`${PACKS}/aurora/web/aurora/main.js`).match(/\non\('vehicle', \(\) => \{\n[\s\S]*?\n\}\);/)[0];
  const fire = (active, opening, params) => {
    const did = [];
    let fn;
    new Function('on', 'active', 'opening', 'parseHash', 'go', 'render', 'state', src)((_, f) => { fn = f; }, active, opening, () => ({ params }), (h) => did.push(h), () => did.push('render'), { route: 'footage' });
    fn();
    return did;
  };
  assert.deepEqual(fire(null, { vehicle: true }, []), ['render']);
  assert.deepEqual(fire(null, { vehicle: true }, ['2026-01-01']), ['#/footage']);
  assert.deepEqual(fire(null, {}, []), []);
  assert.deepEqual(fire(null, null, []), []);
  assert.deepEqual(fire({ page: {} }, null, []), []);
});

// ---------- days ----------
/** The dates cover the whole vehicle. Only the rows and total are filtered. */
function dayServer(n, filter = (all) => all) {
  const all = Array.from({ length: n }, (_, i) => new Date(Date.UTC(2026, 0, 1) - i * 864e5).toISOString().slice(0, 10));
  const offsets = [];
  const api = async (url) => {
    const q = new URLSearchParams(url.split('?')[1]);
    const from = Number(q.get('offset') || 0);
    offsets.push(from);
    const rows = filter(all, q);
    await tick();
    return { total: rows.length, dates: all, days: rows.slice(from, from + Math.min(100, Number(q.get('limit')))).map((day) => ({ day, bytes: 1 })) };
  };
  return { all, api, offsets };
}

function auroraDays(n, start = null) {
  const s = dayServer(n);
  const src = between(read(`${PACKS}/aurora/web/aurora/pages/footage.js`), 'let daySeq = 0;', 'function drawStrip()');
  const p = new Function('api', 'v', 'PAGE', 'q', 'drawStrip', 'chosen', `let days = [], total = 0, dates = [], meta = null, dead = false;
    ${src}
    return { loadDays, get days() { return days.map((d) => d.day); }, get chosen() { return chosen; }, set chosen(d) { chosen = d; } };`)(s.api, { id: 'a' }, 30, (x) => new URLSearchParams(x), () => {}, start);
  return { ...s, p };
}

test('aurora: an old day opened by its address stays the chosen one', async () => {
  const { all, p } = auroraDays(130, '');
  p.chosen = all[44];
  await p.loadDays();
  assert.equal(p.chosen, all[44]);
  assert.ok(p.days.includes(all[44]));
  // gone for good: the newest day then
  p.chosen = '2020-01-01';
  await p.loadDays();
  assert.equal(p.chosen, all[0]);
});

test('aurora: a refresh keeps more than 100 days and the chosen one', async () => {
  const { all, p } = auroraDays(130);
  await p.loadDays();
  for (let i = 0; i < 3; i++) await p.loadDays(true);
  p.chosen = all[109];
  await p.loadDays();
  assert.deepEqual(p.days, all.slice(0, 120));
  assert.equal(p.chosen, all[109]);
});

test('aurora: Older days pressed twice, or during a refresh, lists every day once', async () => {
  const { all, p } = auroraDays(120);
  await p.loadDays();
  await Promise.all([p.loadDays(true), p.loadDays(true)]);
  assert.deepEqual(p.days, all.slice(0, 60));
  await Promise.all([p.loadDays(), p.loadDays(true)]);
  assert.deepEqual(p.days, all.slice(0, 90));
  await Promise.all([p.loadDays(true), p.loadDays()]);
  assert.equal(new Set(p.days).size, p.days.length);
});

for (const [pack, file] of [['horizon', `${PACKS}/horizon/web/hz/pages/footage.js`], ['flux', `${PACKS}/flux/web/flux/pages/footage.js`]]) {
  function open(api, f) {
    const src = between(read(file), 'let dayWant = 100;', 'function recQuery()');
    return new Function('api', 'v', 'f', 'el', '$', 'drawDays', 'liveDraw', `let days = { days: [] }, alive = true;
      ${src}
      return { loadDays, older() { dayWant = days.days.length + 100; return loadDays(); }, get days() { return days.days.map((d) => d.day); } };`)(api, { id: 'a' }, f, {}, () => ({}), () => {}, (r, d) => d());
  }

  test(`${pack}: days past the newest 100 can be reached`, async () => {
    const { all, api } = dayServer(250);
    const f = { cat: 'all', category: 'all' };
    const p = open(api, f);
    await p.loadDays();
    assert.deepEqual(p.days, all.slice(0, 100));
    await p.older();
    assert.deepEqual(p.days, all.slice(0, 200));
    await p.loadDays(true);
    assert.deepEqual(p.days, all.slice(0, 200), 'a live update keeps them');
    await p.older();
    assert.deepEqual(p.days, all);
    f.cat = f.category = 'Saved';
    await p.loadDays();
    assert.deepEqual(p.days, all.slice(0, 100), 'Older days only carries over for the same category');
    assert.match(read(file), /data-older/);
  });

  test(`${pack}: an old day on the first filtered page takes one request, including on refresh`, async () => {
    const { all, api, offsets } = dayServer(2200, (dates, q) => q.get('category') === 'Saved' ? dates.slice(1000) : dates);
    const f = { cat: 'Saved', category: 'Saved', day: all[1005], date: all[1005], prot: '' };
    const p = open(api, f);
    const requests = async (live) => {
      offsets.length = 0;
      await p.loadDays(live);
      return offsets.length;
    };
    const first = await requests();
    const refresh = await requests(true);
    const shown = p.days;
    // Pick All days, then clear the category. No old day needs finding now.
    f.day = f.date = '';
    f.cat = f.category = 'all';
    const cleared = await requests();
    const again = await requests(true);
    assert.deepEqual([first, refresh, cleared, again], [1, 1, 1, 1]);
    assert.deepEqual(shown, all.slice(1000, 1100));
    assert.deepEqual(p.days, all.slice(0, 100));
  });

  test(`${pack}: Back from the Viewer finds the open day on the third filtered page`, async () => {
    const { all, api, offsets } = dayServer(2200, (dates, q) => q.get('category') === 'Saved' ? dates.slice(800) : dates);
    const p = open(api, { cat: 'Saved', category: 'Saved', day: all[1005], date: all[1005], prot: '' });
    await p.loadDays();
    assert.deepEqual(offsets, [0, 100, 200]);
    assert.deepEqual(p.days, all.slice(800, 1100));
  });

  test(`${pack}: a filter that skips the open day stops once past it and resets Older days`, async () => {
    const { all, api, offsets } = dayServer(350, (dates, q) => q.has('protected') ? dates.slice(106) : dates);
    const f = { cat: 'all', category: 'all', day: '', date: '', prot: '' };
    const p = open(api, f);
    await p.loadDays();
    await p.older();
    f.day = f.date = all[105];
    f.prot = '1';
    offsets.length = 0;
    await p.loadDays();
    assert.deepEqual(offsets, [0]);
    assert.deepEqual(p.days, all.slice(106, 206));
  });

  test(`${pack}: a missing date or a page with no new days ends the search`, async () => {
    const { all, api, offsets } = dayServer(400);
    const f = { cat: 'all', category: 'all', day: '2000-01-01', date: '2000-01-01', prot: '' };
    const p = open(async (url) => {
      const page = await api(url);
      if (offsets.length === 2) page.days = all.slice(0, 100).map((day) => ({ day, bytes: 1 }));
      return page;
    }, f);
    await p.loadDays();
    assert.deepEqual(offsets, [0]);
    offsets.length = 0;
    f.day = f.date = all[320];
    await p.loadDays();
    assert.deepEqual(offsets, [0, 100]);
    assert.deepEqual(p.days, all.slice(0, 100));
  });
}

// ---------- the built-in interface ----------
test('original: a late answer is never drawn over the page opened since', () => {
  const app = read('web/app.js');
  for (const name of ['policies', 'jobs', 'bin', 'notifications']) {
    const from = app.indexOf(`  pages.${name} = async (`);
    const body = app.slice(from, app.indexOf('\n  };\n', from));
    const draw = body.indexOf(name === 'policies' ? 'page.innerHTML = html;' : 'page.innerHTML = head(');
    const before = body.slice(0, draw);
    assert.ok(from > 0 && draw > 0, name);
    assert.ok(before.indexOf('const seq = renderSeq;') < before.indexOf('await '), name);
    assert.ok(before.lastIndexOf('if (seq !== renderSeq) return;') > before.lastIndexOf('await '), name);
  }
});
