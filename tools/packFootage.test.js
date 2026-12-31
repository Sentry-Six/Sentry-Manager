'use strict';

// Horizon and Flux, Footage and Jobs: the way back from the Viewer, a day picked by its date, the day
// after one that was deleted, what an empty list says, and the times of running jobs.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const PACKS = path.join(__dirname, '../examples/ui-packs');
const read = (rel) => fs.readFileSync(path.join(PACKS, rel), 'utf8').replace(/\r\n/g, '\n');
/** The code of a file between two marks (the first kept, the second not). */
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}
const tick = () => new Promise((done) => setImmediate(done));
const DIR = { horizon: 'horizon/web/hz', flux: 'flux/web/flux' };

for (const [name, dir] of Object.entries(DIR)) {
  const horizon = name === 'horizon';
  const src = read(`${dir}/pages/footage.js`);
  const core = read(`${dir}/core.js`);
  const page = (names, code, out) => new Function(...Object.keys(names), `${code}; return ${out};`)(...Object.values(names));
  const top = page({ hasClips: (r) => r.clipCount !== 0, noClips: (r) => r.clipCount === 0 },
    between(src, '// the first scan of a car', 'let last = null;'), '{ FIRST_SCAN, firstScan, nearestDay, withClip, plain }');

  test(`${name}: a picked date opens that day, else the last one before it`, () => {
    const dates = ['2026-12-20', '2026-12-18', '2026-11-09'];
    assert.equal(top.nearestDay('2026-12-18', dates), '2026-12-18');
    assert.equal(top.nearestDay('2026-12-19', dates), '2026-12-18');
    assert.equal(top.nearestDay('2027-01-05', dates), '2026-12-20');
    assert.equal(top.nearestDay('2026-10-01', dates), '2026-11-09', 'before the first: the first');
    // a year half typed, an emptied field, no footage at all
    for (const v of ['0002-12-18', '0202-12-18', '']) assert.equal(top.nearestDay(v, dates), '', v);
    assert.equal(top.nearestDay('2026-12-18', []), '');
    assert.match(src, /if \(document\.activeElement !== date\) date\.value/);
  });

  test(`${name}: "Show in Footage" finds the recording with the clip`, () => {
    const rec = (id, start, end, clipCount = 4) => ({ id, start: `2026-12-20 ${start}`, end: end && `2026-12-20 ${end}`, clipCount });
    const list = [rec('evening', '18:00:00', '18:30:00'), rec('event', '09:10:00', '09:20:00'), rec('drive', '09:00:00', '10:00:00'), rec('one', '08:00:00', null)];
    const find = (at) => top.withClip(list, `2026-12-20_${at}`)?.id;
    assert.equal(find('09:30:00'.replace(/:/g, '-')), 'drive');
    assert.equal(find('09-15-00'), 'event', 'the event, not the drive around it');
    assert.equal(find('10-00-00'), 'drive', 'its last clip');
    assert.equal(find('08-00-00'), 'one');
    assert.equal(find('12-00-00'), undefined);
    assert.equal(top.withClip(list, ''), undefined);
    // the remembered view and filters are not written by it
    assert.match(src, /visit \? 'all' : (local|store)\.get\('f[to][.:]cat'/);
    assert.doesNotMatch(src, /setDayView/);
  });

  test(`${name}: the row to come back to is current once it is in the list`, () => {
    const run = (o) => new Function('o', 'withClip', 'params', `
      let { recs, partial = false, backRow = '', want = '' } = o; const shown = recs; const f = { cur: 0, cursor: 0 };
      ${between(src, '    /** Once, when it is in the list', horizon ? '    function drawTracks() {' : '    /** live: not asked for')}
      return { marked, add(more) { recs.push(...more); partial = false; }, at: () => f.${horizon ? 'cur' : 'cursor'} };`)(o, top.withClip, new URLSearchParams(o.query));
    const recs = ['a', 'b', 'c'].map((id, i) => ({ id, start: `2026-12-20 1${i}:00:00`, end: `2026-12-20 1${i}:30:00` }));
    const back = run({ recs: [...recs], backRow: 'c' });
    assert.deepEqual([back.marked(), back.at()], ['', 2]);
    // the rest of a long list is waited for, and the clip only asked for once
    const at = run({ recs: recs.slice(0, 1), partial: true, want: '2026-12-20_11-10-00' });
    assert.equal(at.marked(), '');
    at.add(recs.slice(1));
    assert.deepEqual([at.marked(), at.at()], ['b', 1]);
    assert.equal(at.marked(), '');
    // the drive that was open in the Viewer, not the event inside it; gone from the list: by its time
    const both = [{ id: 'event', start: '2026-12-20 14:20:00', end: '2026-12-20 14:30:00' }, { id: 'drive', start: '2026-12-20 14:00:00', end: '2026-12-20 15:00:00' }];
    const asked = (query) => run({ recs: [...both], want: '2026-12-20_14-25-00', query }).marked();
    assert.deepEqual([asked('rec=drive'), asked('rec=gone'), asked('')], ['drive', 'event', 'event']);
    assert.equal(run({ recs: [...both], query: 'rec=drive' }).marked(), '', 'only with a clip to go to');
  });

  test(`${name}: Footage takes the filters, the search and the row back from the Viewer`, () => {
    assert.match(src, /prot: back\?\.prot \|\| ''/);
    assert.match(src, /(q|text): back\?\.q \|\| ''/);
    assert.match(src, /leaveFootage\(\{ \.\.\.now\(\), row: r\.id \}\);\n\s*go\(/);
    assert.match(src, /= watchLeaving\(/);
    assert.ok(src.indexOf('footageBack(v.id)') < src.indexOf('history.replaceState('));
  });

  test(`${name}: a date is opened after a pause in typing, not at each key`, () => {
    const id = horizon ? 'ft' : 'fo';
    const f = { day: '2026-12-20', date: '2026-12-20' };
    const on = {};
    const picked = [];
    const told = [];
    let wait = null;
    const debounce = (go, ms) => (...a) => { assert.ok(ms >= 500); wait = () => go(...a); };
    const env = {
      f, debounce, nearestDay: top.nearestDay, days: { dates: ['2026-12-20', '2026-12-18', '2026-11-11', '2026-11-09'] }, toast: (t) => told.push(t), dayName: String, dayTitle: String,
      $: () => ({ addEventListener: (type, fn) => { on[type] = fn; } }), drawDays() {}, loadDays: async () => {}, pickDay: (d) => { picked.push(d); f.day = f.date = d; }
    };
    const page = new Function(...Object.keys(env), `let alive = true; let seek = '';
      ${between(src, '    const goToDate = ', `    $('#${id}-date').addEventListener('blur'`)} return { leave() { alive = false; } };`)(...Object.values(env));
    const type = (value) => { const target = { value }; on.change({ target }); target.value = f.day; }; // (blur puts the open day back)
    type('2026-01-20');
    type('2026-11-20');
    assert.deepEqual([picked, told], [[], []]);
    wait();
    assert.deepEqual([picked, told.length], [['2026-11-11'], 1]);
    // another day was clicked meanwhile, or the page was left
    type('2026-11-09');
    f.day = f.date = '2026-12-18';
    wait();
    type('2026-11-09');
    page.leave();
    wait();
    assert.deepEqual(picked, ['2026-11-11']);
  });

  test(`${name}: "Index speeds" does not say all is read while older days wait for a conversion`, async () => {
    const says = async (answer) => {
      const told = [];
      const follow = page({ api: async () => ({ running: false, last: 0, ...answer }), toast: (t) => told.push(t) }, between(src, 'async function followIndex(', '\n}\n') + '\n}', 'followIndex');
      await follow({ innerHTML: '', dataset: {}, isConnected: true }, true);
      return told[0];
    };
    assert.equal(await says({}), 'Every clip is indexed already.');
    assert.equal(await says({ later: true }), 'Older days are read when the conversion ends.');
    assert.equal(await says({ last: 2, later: true }), 'Speeds indexed for 2 clips. Older days are read when the conversion ends.');
    assert.equal(await says({ failed: 1 }), '1 clip could not be read.');
  });

  const opened = (day, days) => {
    const picked = [];
    const told = [];
    const f = { day, date: day };
    const p = new Function('f', 'days', 'toast', 'picked', `
      let switched = false; let leaving = null; const v = { name: 'Car B' }; const dayName = String; const dayTitle = String;
      const pickDay = (d) => { picked.push(d); f.day = f.date = d; leaving = null; };
      ${between(src, '    /** After a change of car', '    /** The date field')}
      return { dayMissing, dayGone, car() { switched = true; }, moved(x) { leaving = x; }, waits: () => leaving };`)(f, days, (t) => told.push(t), picked);
    return { ...p, f, picked, told };
  };
  const listed = (all, more = {}) => ({ days: all.map((day) => ({ day })), total: all.length, dates: all, ...more });

  test(`${name}: after the open day went to the bin the next older one opens`, () => {
    const days = listed(['2026-12-05', '2026-12-04', '2026-12-03']);
    const p = opened('2026-12-04', days);
    assert.equal(p.dayGone(), false, 'nothing was moved here');
    p.moved({ day: '2026-12-04', through: false });
    assert.equal(p.dayGone(), false, 'still there: the job runs, or something in it is protected');
    days.error = 'no answer';
    days.days = [];
    assert.equal(p.dayGone(), false, 'a list that could not be read says nothing');
    delete days.error;
    days.days = [{ day: '2026-12-05' }, { day: '2026-12-03' }];
    assert.equal(p.dayGone(), true);
    assert.equal(p.dayGone(), false, 'once');
    assert.deepEqual(p.picked, ['2026-12-03']);
    // the oldest, or "and older": the next newer one; none left: all days
    for (const [through, left, want] of [[false, ['2026-12-06', '2026-12-05'], '2026-12-05'], [true, ['2026-12-06', '2026-12-05', '2026-12-01'], '2026-12-05'], [false, [], '']]) {
      const x = opened('2026-12-04', listed(left));
      x.moved({ day: '2026-12-04', through });
      x.dayGone();
      assert.deepEqual(x.picked, [want]);
    }
    // the next older one is not read yet
    const far = opened('2026-12-04', listed(['2026-12-05'], { total: 2, dates: ['2026-12-05', '2026-12-02'] }));
    far.moved({ day: '2026-12-04', through: false });
    far.dayGone();
    assert.deepEqual(far.picked, ['2026-12-02']);
    // another day was picked meanwhile
    const other = opened('2026-12-05', listed(['2026-12-05']));
    other.moved({ day: '2026-12-04', through: false });
    assert.equal(other.dayGone(), false);
    assert.equal(other.waits(), null);
  });

  test(`${name}: another car without the open day shows all its days, and says so once`, () => {
    const days = listed([]);
    const p = opened('2026-12-04', days);
    assert.equal(p.dayMissing(), false, 'the same car, or a plain link');
    p.car();
    assert.equal(p.dayMissing(), false, 'nothing read yet');
    days.dates = ['2026-12-05'];
    days.error = 'no answer';
    assert.equal(p.dayMissing(), false);
    delete days.error;
    assert.equal(p.dayMissing(), true);
    assert.equal(p.dayMissing(), false);
    assert.deepEqual([p.picked, p.told], [[''], ['Car B has no footage on 2026-12-04.']]);
    const has = opened('2026-12-05', days);
    has.car();
    assert.equal(has.dayMissing(), false);
    assert.deepEqual(has.picked, []);
  });

  test(`${name}: an empty list says why`, () => {
    const says = (f, info) => page({ f, h: String, esc: String, firstScan: top.firstScan, FIRST_SCAN: top.FIRST_SCAN },
      between(src, '    const EVERYTHING = ', '    const allOf = '), 'noneHtml')(info);
    const f = { cat: 'all', category: 'all', prot: '', conv: 'all', day: '', date: '' };
    assert.match(says(f, { scanning: true, scannedAt: null }), /for the first time.*by itself\.$/);
    assert.equal(says(f, { scanning: true, scannedAt: null, error: 'The share is away.' }), 'The share is away.');
    assert.equal(says(f, { scanning: true, scannedAt: 5 }), 'No recordings here yet.');
    assert.equal(says({ ...f, day: 'd', date: 'd' }, {}), 'No footage on this day.');
    assert.match(says({ ...f, cat: 'Saved', category: 'Saved', prot: '1' }, {}), /only Saved, protected footage is shown\. <button[^>]*data-everything>Show everything/);
  });

  test(`${name}: the search finds what the row shows`, () => {
    const wall = page({ clockPref: { h24: false } }, between(core, 'export function wall(', 'export const wallDay').replace('export ', ''), 'wall');
    const narrow = (t, secs) => wall(t, secs).replace(' ', '\u202f'); // (as some browsers write it)
    const f = { q: '', text: '', conv: 'all', sort: { key: 'start', dir: -1 } };
    const recs = [{ id: 'x', day: '2026-12-20', start: '2026-12-20 15:07:12', end: '2026-12-20 15:20:00', startKey: 'x', folder: 'RecentClips', category: 'Recent', type: 'recent_drive', cameras: ['front', 'right_repeater'] }];
    const filtered = page({
      f, recs, wall: narrow, wallDay: (t) => `${t.slice(0, 10)} ${narrow(t)}`, plain: top.plain, hasClips: () => true, noClips: () => false, placeText: () => '',
      words: (s) => s.replace('_', ' '), dayName: (d, long) => (long ? 'Sunday, December 20, 2026' : 'Sun, Dec 20'), dayTitle: () => 'Sun, Dec 20, 2026',
      CAM_NAME: { right_repeater: 'Right repeater' }, CAMERA_LABEL: { right_repeater: 'Right rep.' }, sortVal: (r, k) => r[k]
    }, between(src, '    const dayWords = new Map();', horizon ? '    function codec(r) {' : '    function codecCell(r) {'), 'filtered');
    const finds = (q) => { f.q = f.text = q; return filtered().length === 1; };
    for (const q of ['3:07 PM', '3:07:12 pm', '3:07\u00a0PM', 'Dec 20', 'sunday', '15:07', '2026-12-20', horizon ? 'right repeater' : 'right rep.', horizon ? 'recent drive' : 'right_repeater']) assert.equal(finds(q), true, q);
    for (const q of ['4:07 PM', '3:07 AM', 'Dec 21']) assert.equal(finds(q), false, q);
  });

  test(`${name}: a message with Undo stays 10 s and runs it once`, async () => {
    const timers = [];
    const made = [];
    const node = () => {
      const x = { kids: [], classes: [], append(k) { this.kids.push(k); }, setAttribute() {}, querySelector: () => ({}), matches: () => Boolean(x.held), remove() {}, classList: { add: (c) => x.classes.push(c) } };
      made.push(x);
      return x;
    };
    const box = node();
    const toast = page({
      qs: () => box, $: () => box, ico: String, icon: String, document: { createElement: node }, clearTimeout() {}, setTimeout: (go, ms) => timers.push([go, ms])
    }, between(core, 'export function toast(', '// ---------- dialogs').replace('export ', ''), 'toast');
    toast('plain');
    assert.ok(timers[0][1] < 5000);
    assert.equal(made[1].kids.length, 0);
    let runs = 0;
    toast('moved', 'ok', { label: 'Undo', run: () => { runs++; } });
    assert.equal(timers[1][1], 10000);
    const [, , el, button] = made;
    assert.equal(button.textContent, 'Undo');
    // (it waits while the button has the pointer or the keyboard)
    el.held = true;
    timers[1][0]();
    assert.deepEqual([el.classes, timers[2][1]], [[], 1000]);
    button.onclick();
    await tick();
    assert.deepEqual([runs, el.classes.length, button.disabled], [1, 1, true]);
  });

  test(`${name}: a move says that no space is free yet, and offers the way back`, () => {
    assert.equal(src.split('SPACE_LATER').length - 1, 5, 'the import, two questions and two messages');
    assert.match(src, /undoMove\(v\.id, list, \(?out\.items \|\| \[\]\)?, api\)/);
    assert.match(src, /label: 'Open Recycle Bin', run: \(\) => go\('#\/bin'\)/);
  });

  test(`${name} Jobs: only the time of a running job changes with each second`, () => {
    const jobs = read(`${dir}/pages/jobs.js`);
    const spans = [{ dataset: { since: '1000' }, textContent: '1' }, { dataset: { since: '5000' }, textContent: 'old' }];
    let writes = 0;
    for (const s of spans) {
      let text = s.textContent;
      Object.defineProperty(s, 'textContent', { get: () => text, set: (t) => { writes++; text = t; } });
    }
    const secs = (ms) => String(ms / 1000);
    page({ $: () => ({ querySelectorAll: () => spans }), span: secs, dur: secs, Date: { now: () => 2000 } },
      between(jobs, '    function tickTook() {', horizon ? '    async function clear() {' : '    async function clearJobs() {'), 'tickTook')();
    assert.deepEqual([spans.map((s) => s.textContent), writes], [['1', '-3'], 1]);
    assert.match(jobs, /setInterval\(\(\) => \{ if \(!document\.hidden\) liveDraw\(el, tickTook\); \}, 1000\)/);
    assert.match(jobs, /\.set\('jobs[.:]scope', x\)/);
  });

  test(`${name}: a live connection that is back asks for the server's build, and a page that did not load is reloaded`, () => {
    const main = read(`${dir}/main.js`);
    assert.match(main, /if \((es)?[oO]pened\) \{\n\s*heard\(ALL_TOPICS\);[^}]*'sentry-live-again'/);
    assert.match(main, /console\.warn\(err\);\n\s*\/\/ \(the browser keeps a module[^\n]*\n[^]{0,400}location\.reload\(\)/);
  });
}

test('flux: By recording after "Show in Footage" ends with its day, also once a filter let the clip go', () => {
  const src = read('flux/web/flux/pages/footage.js');
  const after = (visit, view, query) => new Function('visit', 'view', 'params', `
    const f = {}; const last = {}; const location = { hash: '' }; const history = { replaceState() {} }; let leaving = null; let want = ''; let backRow = '';
    const dayView = () => 'hours'; const toDayStart = () => {}; const $ = () => null; const drawDays = () => {}; const load = () => {};
    ${between(src, '    function pickDay(day) {', '    let asking = false;')} pickDay('2026-12-18'); return view;`)(visit, view, new URLSearchParams(query));
  assert.equal(after(true, 'recordings', 'day=2026-12-20&at=x'), 'hours');
  assert.equal(after(true, 'recordings', 'day=2026-12-20'), 'hours', 'at= went with a filter');
  assert.equal(after(false, 'recordings', ''), 'recordings');
});

test('horizon: Shift + click ticks every track in between', () => {
  const code = between(read('horizon/web/hz/pages/footage.js'), '        // Shift: every track', '        if (e.target.checked)');
  const shown = ['a', 'b', 'c', 'd', 'e'].map((id) => ({ id }));
  const f = { sel: new Set(), from: null, cur: 0 };
  let list = 'day';
  const click = (i, shiftKey) => {
    f.cur = i;
    new Function('e', 'f', 'r', 'shown', 'listKey', 'drawTracks', code)({ shiftKey }, f, shown[i], shown, () => list, () => {});
    return [...f.sel].sort().join('');
  };
  assert.equal(click(3, false), '', 'a plain click is left to the tick box');
  assert.equal(click(1, true), 'bcd', 'backwards too');
  f.sel.clear();
  list = 'another day';
  assert.equal(click(4, true), '');
});

test('horizon: the buttons for ticked tracks stay in sight', () => {
  const css = read('horizon/web/hz/app.css');
  assert.match(css, /\.playlist \{[^}]*overflow: clip;/);
  assert.match(css, /\.bulk \{[^}]*position: sticky; top: var\(--dash-h/);
});
