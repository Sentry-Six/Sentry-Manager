'use strict';

// What the pages redraw, and when: a hidden tab only notes changes and catches up once, a long
// footage list shows its first page at once, a tick asks the server nothing, and the Encoder's
// clip table is left alone while only speeds change.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const ROOT = path.join(__dirname, '..');
const PACKS = 'examples/ui-packs';
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8').replace(/\r\n/g, '\n');
/** The code of a file from one mark to the next (the first kept, the second not). */
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}
const tick = () => new Promise((done) => setImmediate(done));

for (const [name, file, handler] of [
  ['original', 'web/app.js', 'onChanged'],
  ['horizon', `${PACKS}/horizon/web/hz/main.js`, 'onTopics'],
  ['flux', `${PACKS}/flux/web/flux/main.js`, 'onTopics'],
  ['aurora', `${PACKS}/aurora/web/aurora/main.js`, 'onTopics'],
  ['daylight', `${PACKS}/daylight/web/dl/app.js`, 'onTopics'],
  ['sentry', `${PACKS}/sentry/web/s6/main.js`, 'onChanged']
]) {
  test(`${name}: a hidden tab notes the changes and catches up once when shown`, async () => {
    const src = read(file);
    const code = src.slice(src.indexOf('const missed = new Set();'), src.search(new RegExp(`\\n *(async )?function ${handler}\\(`)));
    const doc = { hidden: true, on: {}, addEventListener(t, f) { this.on[t] = f; } };
    const runs = [];
    let notes = 0;
    let reloads = 0;
    const loadNotes = async () => { notes++; };
    const heard = new Function('document', 'window', 'CustomEvent', 'location', handler, 'loadNotes', 'api', 'showNotes', `${code}; return heard;`)(
      doc, { dispatchEvent() {} }, class {}, { reload() { reloads++; } }, (t) => runs.push(t), loadNotes, async () => { notes++; return {}; }, () => {});
    for (let i = 0; i < 20; i++) heard([i % 2 ? 'inventory' : 'vehicles']);
    await tick();
    assert.deepEqual([runs.length, notes], [0, 0]);
    heard(['notifications']);
    await tick();
    assert.deepEqual([runs.length, notes], [0, 1], 'the alerts stay live');
    doc.on.visibilitychange();
    assert.equal(runs.length, 0, 'still hidden');
    doc.hidden = false;
    doc.on.visibilitychange();
    assert.deepEqual(runs, [['vehicles', 'inventory', 'notifications']]);
    doc.on.visibilitychange();
    assert.equal(runs.length, 1, 'only once');
    heard(['bin']);
    assert.deepEqual(runs[1], ['bin'], 'in sight, at once');
    // every change goes through it, a reconnect's too, and a switched interface reloads hidden or not
    assert.equal(src.split(`${handler}(`).length - 1, 3, 'its definition, and the two calls above');
    if (['original', 'sentry'].includes(name)) {
      doc.hidden = true;
      heard(['interface']);
      assert.equal(reloads, 1);
    } else assert.match(src, /topics\.includes\('interface'\)\) (\{ location\.reload\(\); return; \}|\{\s*location\.reload\(\);\s*return;\s*\})\s[\s\S]*await heard\(topics\);/);
  });
}

for (const [name, file] of [['flux', 'flux/web/flux/pages/footage.js'], ['horizon', 'horizon/web/hz/pages/footage.js']]) {
  const open = (over = {}) => {
    const asked = [];
    const api = (url) => new Promise((resolve, reject) => asked.push({ url, resolve, reject }));
    const f = { cat: 'all', category: 'all', day: '', date: '', prot: '', conv: 'all', q: '', text: '', sort: { key: 'start', dir: -1 }, ...over };
    f.sel = f.selected = new Set(over.picked || []);
    const page = new Function('api', 'f', `
      const v = { id: 'car' }; let recs = []; let total = 0; let meta = {}; let alive = true; const drawn = [];
      const el = {}; const nodes = {}; const $ = (s) => (nodes[s] ||= {}); const esc = String; const plural = String; const dayTitle = String; const ago = String;
      let shown = []; const drawBulk = () => {}; const drawHead = () => {}; const draws = () => drawn.push([recs.length, partial]); const drawTracks = draws; const drawTable = draws;
      const keepRow = (draw) => draw(); const liveDraw = (region, draw) => draw();
      ${between(read(`${PACKS}/${file}`), '    function recQuery() {', '    // ---------- days')}
      return { loadRecs, drawn, nodes, state: () => [recs.length, partial] };`)(api, f);
    return { f, asked, page };
  };
  const rows = (n, total) => ({ recordings: Array.from({ length: n }, (_, i) => ({ id: `${n}-${i}` })), total });

  test(`${name} Footage: the first page of a long list is shown before the rest`, async () => {
    const { asked, page } = open();
    page.loadRecs();
    asked[0].resolve(rows(500, 1200));
    await tick();
    assert.deepEqual(page.drawn, [[500, true]]);
    asked[1].resolve(rows(499, 1200));
    await tick();
    assert.equal(page.drawn.length, 1);
    asked[2].resolve(rows(201, 1200));
    await tick();
    assert.deepEqual(page.drawn, [[500, true], [1200, false]]);
    // read again after an action: the whole list stays until the new one is complete
    page.loadRecs();
    asked[3].resolve(rows(500, 700));
    await tick();
    assert.equal(page.drawn.length, 2);
    asked[4].resolve(rows(200, 700));
    await tick();
    assert.deepEqual(page.drawn[2], [700, false]);
  });

  test(`${name} Footage: a rest that cannot be read is said, not awaited for ever`, async () => {
    const { asked, page } = open();
    page.loadRecs();
    asked[0].resolve(rows(500, 1200));
    await tick();
    page.nodes['#fo-foot'] = { textContent: 'loading the rest' };
    asked[1].reject(new Error('no answer'));
    await tick();
    assert.deepEqual(page.state(), [0, false]);
    if (name === 'flux') {
      assert.equal(page.nodes['#fo-foot'].textContent, '');
      assert.match(page.nodes['#fo-table'].innerHTML, /no answer/);
    } else assert.deepEqual(page.drawn[1], [0, false]);
  });

  test(`${name} Footage: a day picked meanwhile gets nothing of the long list`, async () => {
    const { f, asked, page } = open();
    page.loadRecs();
    asked[0].resolve(rows(500, 1200));
    await tick();
    f.day = f.date = '2026-12-12';
    asked[1].resolve(rows(499, 1200));
    await tick();
    assert.deepEqual([page.drawn.length, asked.length], [1, 2]);
  });

  test(`${name} Footage: a search, the codec filter or a selection waits for every recording`, async () => {
    for (const over of [{ q: 'front', text: 'front' }, { conv: 'no' }, { picked: ['x'] }]) {
      const { asked, page } = open(over);
      page.loadRecs();
      asked[0].resolve(rows(500, 700));
      await tick();
      assert.deepEqual(page.drawn, []);
      asked[1].resolve(rows(200, 700));
      await tick();
      assert.deepEqual(page.drawn, [[700, false]]);
    }
  });
}

test('horizon: a list that only goes on is added to, any other is drawn anew', () => {
  const { paint, paintOn } = new Function(`${between(read(`${PACKS}/horizon/web/hz/core.js`), 'const painted = new WeakMap();', '// ---------- small shared').replace(/export /g, '')}; return { paint, paintOn };`)();
  const did = [];
  const node = { set innerHTML(x) { did.push(['all', x]); }, insertAdjacentHTML(at, x) { did.push([at, x]); } };
  paint(node, '<li>1</li>');
  paintOn(node, '<li>1</li><li>2</li>');
  paintOn(node, '<li>1</li><li>2</li>');
  paintOn(node, '<li>0</li>');
  assert.deepEqual(did, [['all', '<li>1</li>'], ['beforeend', '<li>2</li>'], ['all', '<li>0</li>']]);
});

test('original: a tick changes the boxes, the count and the buttons in place', () => {
  const src = read('web/app.js');
  const code = between(src, '    const showPicked = () => {', "    $('sel-clear').onclick");
  const parts = {};
  const $ = (id) => (parts[id] ||= { disabled: null });
  const count = {};
  const box = () => ({ checked: null });
  const rec = (id) => ({ dataset: { id }, box: box(), on: null, classList: { toggle(c, on) { this.on = on; } }, querySelector() { return this.box; } });
  const day = { dataset: { day: 'd' }, box: box(), querySelector() { return this.box; } };
  const recs = [rec('a'), rec('b')];
  const page = { querySelector: () => count, querySelectorAll: (s) => (s === '.day' ? [day] : recs) };
  const list = [{ id: 'a', protected: false }, { id: 'b', protected: true }];
  const f = { selected: new Set(['a']), data: { recordings: list }, dayRecs: new Map([['d', list]]), pickedRecs: new Map(), view: 'all||' };
  const known = between(src, '  function knownRecs(f, ids) {', '  async function protect(');
  const show = new Function('page', '$', 'f', 'footDays', `${known}${code}; return showPicked;`)(page, $, f, { ofOneDay: (l) => ({ list: l, left: 0 }) });
  show();
  assert.equal(count.textContent, '1 selected');
  assert.deepEqual([$('sel-trash').disabled, $('sel-unprotect').disabled, day.box.checked], [false, true, false]);
  assert.deepEqual(recs.map((r) => r.box.checked), [true, false]);
  f.selected.add('b');
  show();
  assert.deepEqual([$('sel-unprotect').disabled, day.box.checked, recs[1].classList.on], [false, true, true]);
  f.selected.clear();
  show();
  assert.deepEqual([count.textContent, $('sel-clear').disabled, day.box.checked], ['0 selected', true, false]);
  // a closed day (read only for its tick) keeps the tick, and its protected recordings count
  f.dayRecs.clear();
  f.data = { recordings: [] };
  f.pickedRecs.set('all||d', list);
  for (const r of list) f.selected.add(r.id);
  show();
  assert.deepEqual([day.box.checked, $('sel-unprotect').disabled], [true, false]);
  // under another filter it was not read: no tick
  f.view = 'Sentry||';
  show();
  assert.equal(day.box.checked, false);
  // and no tick, clear or Files loads the page again
  const wired = between(src, "    $('sel-clear').onclick", '    for (const id of f.expanded) loadFiles(v, id);');
  assert.doesNotMatch(wired, /f\.selected\.(add|delete|clear)\([^)]*\); render\(\)|f\.expanded\.(add|delete)\(id\); render\(\)/);
});

test('original: an update that comes while a window is open or a field is filled in is drawn afterwards', async () => {
  const src = read('web/app.js');
  const code = between(src, '  const held = {', '  // The Overview is one window') + between(src, '  async function onChanged(topics) {', '\n  (async () => {');
  const on = {};
  const doc = { dialog: null, activeElement: null, addEventListener(t, f) { (on[t] ||= []).push(f); }, querySelector() { return this.dialog; } };
  let draws = 0;
  const changed = new Function('document', 'draw', `
    let pressing = null; const page = {}; const $ = () => null; const state = { route: 'bin' }; let policiesTab = '';
    const selecting = () => false; const policyEdited = () => false; const drawMonitor = () => {}; const drawLogs = () => {};
    const loadVehicles = async () => {}; const loadNotes = async () => {}; const api = async () => ({ jobs: [] }); const setBadge = () => {};
    const render = () => { held.page = false; draw(); };
    ${code}; return onChanged;`)(doc, () => { draws++; });
  const fire = async (type) => { for (const f of on[type]) f({}); await new Promise((done) => setTimeout(done, 5)); };
  doc.dialog = {};
  await changed(['bin']);
  await fire('selectionchange');
  assert.equal(draws, 0, 'the window is open');
  doc.dialog = null;
  await fire('close');
  assert.equal(draws, 1);
  await fire('close');
  assert.equal(draws, 1, 'only once');
  doc.activeElement = { matches: () => true };
  await changed(['bin']);
  await fire('focusout');
  assert.equal(draws, 1, 'on to the next field');
  doc.activeElement = null;
  await fire('focusout');
  assert.equal(draws, 2);
  await changed(['jobs']);
  await fire('close');
  assert.equal(draws, 2, 'not a change of this page');
});

test('original: Empty Recycle Bin sends the items its question counted', () => {
  const click = between(read('web/app.js'), "$('bin-empty').onclick = async () => {", '  // Nodes: other servers');
  assert.ok(click.indexOf('const ids = items.map((i) => i.id);') < click.indexOf('await '));
  assert.match(click, /'\/api\/bin\/empty', \{ body: \{ confirm: true, vehicle: v\?\.id \|\| null, ids \} \}/);
});

test('original: only what was changed in the cleanup rule is sent, and Run now runs the rule it asked about', () => {
  const src = read('web/app.js');
  let form = { enabled: true, runAt: '03:30', keepDays: { Recent: '30', Saved: null }, binDays: null, maxGB: null };
  const changes = new Function('read', `${between(src, '    const loaded = read();', '    form.onsubmit = async (e) => {')} return changes;`)(() => form);
  assert.deepEqual(changes(), {});
  form = { ...form, binDays: '7', keepDays: { ...form.keepDays, Recent: null } };
  assert.deepEqual(changes(), { binDays: '7', keepDays: { Recent: null } });
  const page = between(src, '    form.onsubmit = async (e) => {', '  pages.jobs = async');
  assert.doesNotMatch(page, /read\(\)/);
  assert.match(page, /expect: p\.policy/);
  assert.match(page, /ranText\(out\.moved\.length, bin, out\.binWaits, out\)/);
});

test('sentry: a tick asks nothing, and only the filters and changes read the days again', () => {
  const src = read(`${PACKS}/sentry/web/s6/pages/footage.js`);
  const picked = between(src, '      } else if (x.dataset.rec) {', '      } else if (x.dataset.prot');
  assert.match(picked, /showPicked\(\);\n\s*return;/);
  assert.match(src, /const kept = keep && daysRead\?\.asked === asked \? daysRead\.d : null;\n\s*if \(!kept\) daysRead = null;/);
  assert.match(between(src, '  const changed = () => {', "window.addEventListener('s6:changed'"), /\n    draw\(\)\./);
});

for (const [name, file, from, to] of [
  ['horizon', 'horizon/web/hz/pages/encoder.js', '    function drawItems() {', "    onSegs(el, 'ist'"],
  ['flux', 'flux/web/flux/pages/encoder.js', "    let itemsNow = '';", "    wireSeg(el, 'ist'"]
]) {
  test(`${name}: the clip table is written only when a clip in it changed`, () => {
    let writes = 0;
    const table = { set innerHTML(x) { writes++; this.html = x; } };
    const snap = { items: [{ relativePath: 'a/b.mp4', state: 'processing' }, { relativePath: 'a/c.mp4', state: 'queued' }], itemCount: 2 };
    const state = { label: 'Encoding' };
    const label = (i) => [i.state === 'processing' ? state.label : i.state, ''];
    const src = read(`${PACKS}/${file}`);
    const setHtml = name === 'horizon' ? between(src, '    const drawn = new WeakMap();', '    // ---------- helpers') : '';
    const draw = new Function('$', 'snap', 'flt', 'tableF', 'itemLabel', 'itemState', `
      const h = String, esc = String, size = String, bytes = String, pc = String, pct = String, pill = String, chip = String, whyBox = () => '', clipFailureWhy = () => null, problem = '';
      ${setHtml}${between(src, from, to)}; return drawItems;`)((s) => (/items$/.test(s) ? table : {}), snap, { q: '', state: 'all' }, { text: '', state: 'all' }, label, label);
    for (let i = 0; i < 20; i++) draw();
    assert.equal(writes, 1);
    state.label = 'Waiting on the node';
    draw();
    assert.equal(writes, 2);
    snap.items[0].state = 'completed';
    draw();
    assert.equal(writes, 3);
    assert.match(table.html, /completed/);
  });
}

test('aurora: the clip table and its scroll are left alone when nothing in it changed', () => {
  assert.match(read(`${PACKS}/aurora/web/aurora/pages/encoder.js`), /if \(html !== clipsNow\) \{\n\s*clipsNow = html;[\s\S]{0,120}box\.scrollTop;\n\s*box\.innerHTML = html;\n\s*box\.scrollTop = top;\n\s*\}/);
});
