'use strict';

// The original interface's own pages (web/app.js): the Recycle Bin puts several items back in one
// go, a move to it can be undone, an alert leads to the page where it is dealt with, and a share's
// problem comes with the server's advice.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const APP = fs.readFileSync(path.join(ROOT, 'web/app.js'), 'utf8').replace(/\r\n/g, '\n');
const CSS = fs.readFileSync(path.join(ROOT, 'web/shell.css'), 'utf8').replace(/\r\n/g, '\n');
const url = (rel) => pathToFileURL(path.join(ROOT, rel)).href;
/** The code from one mark to the next (the first kept, the second not), its imports from the files here. */
function between(from, to) {
  const a = APP.indexOf(from);
  const b = APP.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return APP.slice(a, b).replace(/import\('\/(web\/\w+\.js)'\)/g, (all, rel) => `import('${url(rel)}')`);
}
const tick = () => new Promise((done) => setTimeout(done, 5));
const plural = (n, w) => `${n} ${w}${n === 1 ? '' : 's'}`;

function bin(answers) {
  const t = { asked: [], told: [], draws: 0, reads: 0, caught: 0, state: { route: 'bin' }, held: { bin: false } };
  const code = between('  const binPicked = new Set();', '  pages.bin = async () => {');
  Object.assign(t, new Function('api', 'toast', 'state', 'held', 'loadVehicles', 'render', 'catchUp', 'plural', '$', 'page', `${code}; return { binPicked, restoreItems };`)(
    async (path_) => {
      const id = /\/api\/bin\/(\w+)\/restore/.exec(path_)[1];
      t.asked.push(id);
      assert.equal(t.held.bin, true, 'live updates wait');
      const a = answers[id];
      if (a instanceof Error) throw a;
      return a;
    }, (text, bad) => t.told.push([text, Boolean(bad)]), t.state, t.held, async () => { t.reads++; }, () => { t.draws++; }, () => { t.caught++; }, plural, () => null, {}));
  return t;
}

test('Restore selected puts each item back, reads the lists once and says the totals', async () => {
  const t = bin({ a: { restored: 6 }, b: { restored: 1, conflicts: 2 }, c: new Error('The share is away.'), d: { restored: 4, protected: true } });
  await t.restoreItems(['a', 'b', 'c', 'd']);
  assert.deepEqual(t.asked, ['a', 'b', 'c', 'd'], 'one refused does not stop the rest');
  assert.deepEqual([t.reads, t.draws, t.told.length, t.held.bin], [1, 1, 1, false]);
  assert.match(t.told[0][0], /^Restored 11 file\(s\); 2 could not be \(a file with that name exists\); 1 item could not be restored: The share is away\. What came back is protected/);
  assert.equal(t.told[0][1], true);
});

test('the words for one item stay, and a page opened meanwhile is not drawn over', async () => {
  const fine = bin({ a: { restored: 6 } });
  await fine.restoreItems(['a']);
  assert.deepEqual(fine.told, [['Restored.', false]]);
  const no = bin({ a: new Error('Not found.') });
  no.state.route = 'jobs';
  await no.restoreItems(['a']);
  assert.deepEqual(no.told, [['Not found.', true]]);
  assert.deepEqual([no.draws, no.caught], [0, 1]);
  const many = bin({ a: { restored: 6 }, b: { restored: 6 } });
  await many.restoreItems(['a', 'b']);
  assert.deepEqual(many.told, [['Restored 2 items.', false]]);
});

test('Run now keeps the confirmed rule and uses the revision returned by Save', async () => {
  const { policyResult } = await import('../web/binResults.js');
  const code = between("    $('pol-run').onclick = async () => {", '\n  };');
  for (const changed of [false, true]) {
    const button = {};
    const sent = [];
    const told = [];
    const preview = { keepDays: { Recent: 30 }, binDays: 7, revision: 11 };
    const api = async (url, { body }) => {
      sent.push([url, body]);
      if (url.endsWith('/preview')) return { policy: structuredClone(preview), preview: { recordings: 0 } };
      if (url.endsWith('/policy')) return { policy: { ...preview, binDays: changed ? 2 : 7, revision: changed ? 13 : 12 } };
      if (changed) throw new Error('The cleanup rule changed.');
      return { lastResult: { emptied: 2, failedDeletes: 1 } };
    };
    const scope = `let policyRequest = 0; const seq = 1, renderSeq = 1, policiesTab = 'retention',
      state = { admin: true, route: 'policies' }, current = () => v;`;
    new Function('$', 'v', 'changes', 'api', 'confirmDialog', 'policyResult', 'bytes', 'toast', 'render', scope + code)(
      () => button, { id: 'car', name: 'Car' }, () => ({ keepDays: { Recent: 30 } }), api, async () => true, policyResult, String,
      (...args) => told.push(args), () => {});
    await button.onclick();
    assert.deepEqual(sent[1], ['/api/vehicles/car/policy', { keepDays: { Recent: 30 } }]);
    assert.deepEqual(sent[2], ['/api/vehicles/car/policy/run', { expect: { ...preview, revision: changed ? 13 : 12 } }]);
    assert.match(told[0][0], changed ? /rule changed/ : /2 bin items permanently deleted.*1 failed/);
    assert.equal(told[0][1], true);
  }
});

test('the Recycle Bin page asks for the short list and reads an older server\'s too', () => {
  const page = between('  pages.bin = async () => {', "      row.querySelector('[data-delete]').onclick");
  assert.match(page, /\/api\/bin\?brief=1/);
  assert.match(page, /i\.fileCount \?\? i\.files\?\.length \?\? 0/);
  assert.match(page, /i\.conflict \?\? \(i\.files \|\| \[\]\)\.some/);
  assert.match(page, /if \(!there\.has\(id\)\) binPicked\.delete\(id\)/, 'ticks of items that are gone go');
});

test('after a move the message says no space is free yet and has Undo; a refused one has none', async () => {
  const { previewMove } = await import('../web/footageDays.js');
  const code = `const renderSeq = 1, current = () => ({ id: 'car' });` + between('  let moveRequest = ', '  async function deleteDays(')
    + between('  async function trash(v, ids) {', '  async function play(v, id) {');
  const move = async (out) => {
    const told = [];
    let asked = '';
    const undone = [];
    const state = { admin: true, route: 'footage', footage: { selected: new Set(['a']) } };
    const trash = new Function('api', 'toast', 'confirmDialog', 'state', 'knownRecs', 'plural', 'bytes', 'canWithHtml', 'withCanChecked', 'loadVehicles', 'render', 'footDays', 'occupied', 'selecting', 'page', 'held', `${code}; return trash;`)(
      async (p) => (p.endsWith('/trash') ? out : { recordings: 1, can: null }), (text, bad, more = {}) => told.push([text, bad, more]), async (q) => { asked = q.body; return true; }, state,
      () => [{ id: 'a', bytes: 5 }], plural, String, () => '', () => false, async () => {}, () => {},
      { previewMove, UNDO_MS: 10000, undoMove: async (...a) => { undone.push(a.slice(0, 3)); return { ok: true, text: 'Put back where it was.' }; } }, () => false, () => false, {}, {});
    await trash({ id: 'car', name: 'Car' }, ['a']);
    return { told, asked, undone };
  };
  const r = await move({ moved: ['a'], items: ['bin-a'], skipped: [], bytes: 5, can: { removed: 2 } });
  assert.match(r.asked, /The space comes free when the Recycle Bin is emptied\./);
  const [text, bad, { action, ms }] = r.told[0];
  assert.match(text, /The space comes free when the Recycle Bin is emptied\..* Undo brings back only the footage\.$/);
  assert.deepEqual([bad, action.label, ms], [false, 'Undo', 10000]);
  await action.run();
  assert.deepEqual(r.undone, [['car', [{ id: 'a', bytes: 5 }], ['bin-a']]]);
  assert.equal(r.told[1][0], 'Put back where it was.');
  const none = await move({ moved: [], skipped: [{ id: 'a', reason: 'protected' }], bytes: 0 });
  assert.equal(none.told[0][2].action, undefined);
  assert.doesNotMatch(none.told[0][0], /space/);
});

test('a message with a button goes when it is pressed, and waits while the keyboard is on it', async () => {
  const el = () => ({ kids: [], gone: 0, append(x) { this.kids.push(x); }, remove() { this.gone++; }, contains(x) { return this.kids.includes(x); } });
  const doc = { activeElement: null, createElement: el };
  const box = el();
  const timers = [];
  const toast = new Function('document', '$', 'setTimeout', `${between('  function toast(msg', '  /** Confirm dialog;')}; return toast;`)(doc, () => box, (fn, ms) => timers.push([fn, ms]));
  let ran = 0;
  toast('Moved.', false, { action: { label: 'Undo', run: () => { ran++; } }, ms: 10000 });
  const [message] = box.kids;
  const [button] = message.kids;
  assert.deepEqual([message.textContent, button.textContent, timers[0][1]], ['Moved.', 'Undo', 10000]);
  doc.activeElement = button;
  timers.shift()[0]();
  assert.equal(message.gone, 0);
  doc.activeElement = null;
  timers.shift()[0]();
  assert.equal(message.gone, 1);
  button.onclick();
  assert.equal(ran, 1);
  toast('Plain.');
  toast('Bad.', true);
  assert.deepEqual(timers.map(([, ms]) => ms), [5000, 9000]);
});

test('every alert target has an address of a page there is', async () => {
  const { ALERT_TARGETS } = await import(url('web/alertLinks.js'));
  const href = new Function(`${between('  const ALERT_HREF = {', '  pages.notifications = async () => {')}; return ALERT_HREF;`)();
  for (const t of ALERT_TARGETS) {
    const page = /^#\/(\w+)/.exec(href[t]('car 1'))[1];
    assert.ok(APP.includes(`\n  pages.${page} = `), `${t}: ${page}`);
  }
  assert.equal(href.vehicle('a/b'), '#/settings/vehicle/a%2Fb');
});

test('a day of the footage check opens with its vehicle picked and no filter left', () => {
  const state = { vehicles: [{ id: 'a' }, { id: 'b' }], vehicleId: 'a', footage: { vehicleId: 'a', category: 'Saved', prot: '1', offset: 30, date: '', open: new Set(['2026-12-01']), selected: new Set(['x']) } };
  const location = {};
  const open = new Function('state', 'store', 'location', `${between('  const current = () => state.vehicles.find', '  /** Why a share cannot')}${between('  function openFootageDay(', '  // Settings | Nodes')}; return openFootageDay;`)(state, { set() {} }, location);
  open('b', '2026-12-20');
  const f = state.footage;
  assert.deepEqual([state.vehicleId, f.vehicleId, f.category, f.prot, f.date, f.offset, [...f.open], f.selected.size, location.hash], ['b', 'b', 'all', '', '2026-12-20', 0, ['2026-12-20'], 0, '#/footage']);
});

test('a share problem shows the server\'s reason and advice, each once', () => {
  const why = new Function(`${between('  const shareWhy = ', '  // ---------- shell ----------')}; return shareWhy;`)();
  assert.equal(why({ lastError: 'Mount failed: mount error(13)', hint: 'Check the password.' }), 'Mount failed: mount error(13) Check the password.');
  assert.equal(why({ lastError: 'Same.', hint: 'Same.' }), 'Same.');
  assert.equal(why({ lastError: null }), '');
  assert.equal(why(null), '');
  assert.match(APP, /esc\(shareWhy\(v\.share\) \|\| 'Unavailable'\)/);
});

test('the bar of ticked recordings stays in sight only while something is ticked', () => {
  assert.match(CSS, /\.selpanel\.picked[^{]*\{ position: sticky;/);
  assert.match(APP, /class="selpanel\$\{sel\.length \? ' picked' : ''\}"/);
  assert.match(APP, /className = `selpanel\$\{n \? ' picked' : ''\}`/);
});

test('a live update that comes while items are put back waits, and reads no vehicles', async () => {
  const code = between('  const held = {', '  // The Overview is one window') + between('  async function onChanged(topics) {', '\n  (async () => {');
  let draws = 0;
  let reads = 0;
  const p = new Function('document', 'draw', 'read', `
    let pressing = null; const page = {}; const $ = () => null; const state = { route: 'bin' }; let policiesTab = '';
    const selecting = () => false; const policyEdited = () => false; const drawMonitor = () => {}; const drawLogs = () => {};
    const loadVehicles = async () => { read(); }; const loadNotes = async () => {}; const api = async () => ({ jobs: [] }); const setBadge = () => {};
    const render = () => { held.page = false; draw(); };
    ${code}; return { held, onChanged };`)({ activeElement: null, addEventListener() {}, querySelector: () => null }, () => { draws++; }, () => { reads++; });
  p.held.bin = true;
  await p.onChanged(['bin']);
  await tick();
  assert.deepEqual([draws, reads, p.held.page], [0, 0, true]);
  p.held.bin = false;
  await p.onChanged(['bin']);
  assert.deepEqual([draws, reads], [1, 1]);
});

test('the Overview says why a share is read-only, and still that footage cannot be read', () => {
  const why = new Function(`${between('  const shareWhy = ', '  // ---------- shell ----------')}; return shareWhy;`)();
  const notes = new Function('v', 's', 'shareWhy', 'esc', `${between('    const why = !s.healthy', '    const inventory = ndTile(')}; return unread;`);
  const says = (share, more = {}) => notes({ share, ...more }, share, why, (x) => `<${x}>`);
  const locked = { healthy: true, writable: false, lastError: 'Not writable.', hint: 'Give write access.' };
  assert.match(says(locked), /<Not writable\. Give write access\.>/);
  assert.match(says(locked, { scanPartial: 'one folder' }), /<Not writable\.[\s\S]*Part of the footage[\s\S]*<one folder>/);
  assert.match(says(locked, { scanError: 'no drive' }), /<Not writable\.[\s\S]*<no drive>/);
  assert.equal(says({ ...locked, full: true }), '', 'a full share has its own short words');
  assert.equal(says({ healthy: false, lastError: 'Away.', hint: null }, { scanError: 'old' }), '<div class="note amber"><Away.></div>');
  assert.equal(says({ healthy: true, writable: true }), '');
});
