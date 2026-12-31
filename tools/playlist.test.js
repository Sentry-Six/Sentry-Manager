'use strict';
// A whole day's playlist (web/playlist.js): recordings overlap, and each minute is played once, in order.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');
const load = () => import(`data:text/javascript;base64,${fs.readFileSync(path.join(root, 'web/playlist.js')).toString('base64')}`);
const clip = (min, rec, cams = 4, eventAt = null) => ({
  key: `2026-12-12_20-${String(min).padStart(2, '0')}-00`, at: Date.UTC(2026, 11, 12, 20, min), rec, eventAt,
  files: Object.fromEntries(['front', 'back', 'left_repeater', 'right_repeater'].slice(0, cams).map((c) => [c, `${rec}/${min}-${c}`]))
});

test('a saved copy of minutes already in Recent does not play them again', async () => {
  const { inOrder } = await load();
  const recent = [8, 9, 10, 26].map((m) => clip(m, 'recent'));
  const at = Date.UTC(2026, 11, 12, 20, 9, 30);
  const saved = [6, 7, 8, 9].map((m) => clip(m, 'saved', 4, at));
  const out = inOrder([...recent, ...saved, clip(30, 'recent2')]);
  assert.deepEqual(out.map((c) => Number(c.key.slice(14, 16))), [6, 7, 8, 9, 10, 26, 30]);
  // the event stays marked, in its minute
  const marked = out.filter((c) => c.eventAt && c.eventAt >= c.at && c.eventAt < c.at + 60000);
  assert.deepEqual(marked.map((c) => c.key), ['2026-12-12_20-09-00']);
});

test('the night the clocks go back: the second pass of the hour plays after the first, and no clip is lost', async () => {
  const { inOrder, clipOrder } = await load();
  const again = (c) => ({ ...c, clockBack: true });
  const one = [clip(50, 'recent'), clip(51, 'recent'), clip(52, 'recent')];
  const two = [again({ ...clip(51, 'other'), files: { front: 'second/51-front' } }), again({ ...clip(5, 'recent'), key: '2026-12-12_21-05-00', at: Date.UTC(2026, 11, 12, 21, 5) })];
  const early = again(clip(10, 'recent')); // (its name is before every one of the first pass)
  const next = { ...clip(0, 'recent'), key: '2026-12-13_00-00-00', at: Date.UTC(2026, 11, 13) };
  const out = inOrder([...two, next, ...one, early]);
  assert.deepEqual(out.map((c) => `${c.key.slice(8, 16)}${c.clockBack ? ' again' : ''}`), ['12_20-50', '12_20-51', '12_20-52', '12_20-10 again', '12_20-51 again', '12_21-05 again', '13_00-00']);
  assert.equal(out[4].files.front, 'second/51-front', 'not a copy of the first pass');
  // Daylight's clips are named by ts
  assert.equal(clipOrder({ ts: '2026-11-01 01:10:00', clockBack: true }, { ts: '2026-11-01 01:50:00' }), 1);
  for (const f of ['aurora/web/aurora', 'flux/web/flux', 'horizon/web/hz', 'daylight/web/dl']) {
    const js = pack(`${f}/pages/viewer.js`);
    assert.match(js, /f\.clockBack/, f);
    assert.match(js, /\.sort\(clipOrder\)/, f);
  }
});

test('the copy with more cameras is played, under the name and event of the saved one', async () => {
  const { inOrder } = await load();
  const at = Date.UTC(2026, 11, 12, 20, 9, 30);
  for (const order of [0, 1]) {
    const two = [clip(9, 'recent', 4), clip(9, 'saved', 2, at)];
    const [c, ...rest] = inOrder(order ? two.reverse() : two);
    assert.equal(rest.length, 0);
    assert.equal(c.files.front, 'recent/9-front');
    assert.equal(Object.keys(c.files).length, 4);
    assert.equal(c.rec, 'saved');
    assert.equal(c.eventAt, at);
  }
});

test('an empty or cut-short copy is never played in place of a good one', async () => {
  const { inOrder } = await load();
  const at = Date.UTC(2026, 11, 12, 20, 9, 30);
  const sized = (c, n) => ({ ...c, bytes: Object.fromEntries(Object.keys(c.files).map((k) => [k, n])) });
  for (const bad of [0, 4e6]) for (const order of [0, 1]) {
    const two = [sized(clip(9, 'saved', 4, at), bad), sized(clip(9, 'recent', 4), 40e6)];
    const [c] = inOrder(order ? two.reverse() : two);
    assert.equal(c.files.front, 'recent/9-front', `${bad} bytes, order ${order}`);
    assert.equal(c.bytes.front, 40e6);
    assert.equal(c.eventAt, at);
  }
});

test('two events in one minute are both marked', async () => {
  const { inOrder, eventsOf } = await load();
  const [a, b] = [10, 40].map((s) => Date.UTC(2026, 11, 12, 20, 9, s));
  const [c] = inOrder([clip(9, 'sentry', 4, a), clip(9, 'recent'), clip(9, 'saved', 4, b)]);
  assert.deepEqual(eventsOf(c), [a, b]);
  assert.deepEqual(eventsOf(clip(9, 'saved', 4, a)), [a], 'a recording on its own');
  assert.deepEqual(eventsOf(clip(9, 'recent')), []);
});

test('every viewer that joins a day uses it', () => {
  for (const f of ['aurora/web/aurora', 'flux/web/flux', 'horizon/web/hz']) {
    const js = fs.readFileSync(path.join(root, 'examples/ui-packs', f, 'pages/viewer.js'), 'utf8');
    assert.match(js, /= inOrder\(recs\.flatMap\(/, f);
  }
});

// a clip stamped at second s of minute min
const stamped = (min, s, rec, eventAt = null) => ({
  ...clip(min, rec, 4, eventAt), key: `2026-12-12_20-${String(min).padStart(2, '0')}-${String(s).padStart(2, '0')}`, at: Date.UTC(2026, 11, 12, 20, min, s)
});

test('copies stamped a second apart are played once, and either name finds the clip', async () => {
  const { inOrder, indexOfKey, eventsOf } = await load();
  const at = Date.UTC(2026, 11, 12, 20, 9, 30);
  const out = inOrder([8, 9, 10].flatMap((m) => [stamped(m, 12, 'recent'), stamped(m, 13, 'saved', at)]));
  assert.deepEqual(out.map((c) => c.key), ['2026-12-12_20-08-12', '2026-12-12_20-09-12', '2026-12-12_20-10-12']);
  assert.deepEqual(out[1].keys, ['2026-12-12_20-09-12', '2026-12-12_20-09-13']);
  assert.equal(out[1].files.front, 'recent/9-front');
  assert.equal(out[1].rec, 'saved');
  assert.deepEqual(eventsOf(out[1]), [at]);
  for (const s of ['12', '13']) assert.equal(indexOfKey(out, `2026-12-12_20-09-${s}`), 1, s);
  assert.equal(indexOfKey(out, '2026-12-12_20-09-14'), -1);
  // an event in the second before the copy that plays stays marked, at its start
  const early = { ...stamped(9, 12, 'saved', stamped(9, 12, 'x').at), files: { front: 'saved/9-front' } };
  const [c, ...rest] = inOrder([early, stamped(9, 13, 'recent')]);
  assert.equal(rest.length, 0);
  assert.equal(c.key, '2026-12-12_20-09-13');
  assert.deepEqual(eventsOf(c), [c.at]);
});

test('clips of one recording are never taken for copies, nor are clips further apart', async () => {
  const { inOrder } = await load();
  assert.equal(inOrder([stamped(9, 12, 'saved'), stamped(9, 13, 'saved')]).length, 2);
  // (Aurora's clips carry the recording itself)
  assert.equal(inOrder([stamped(9, 12, { id: 'a' }), stamped(9, 13, { id: 'a' })]).length, 2);
  assert.equal(inOrder([stamped(9, 12, { id: 'a' }), stamped(9, 13, { id: 'b' })]).length, 1);
  assert.equal(inOrder([stamped(9, 12, 'recent'), stamped(9, 22, 'saved')]).length, 2);
  // two short clips of one recording, the second with a copy in another
  assert.deepEqual(inOrder([stamped(9, 12, 'a'), stamped(9, 13, 'a'), stamped(9, 13, 'b')]).map((c) => c.key.slice(-2)), ['12', '13']);
});

// ---------- parts of the pages, run as they are written ----------
const pack = (f) => fs.readFileSync(path.join(root, 'examples/ui-packs', f), 'utf8');
const part = (src, from, to) => {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} … ${to}`);
  return src.slice(a, b);
};
const tick = () => new Promise((done) => setImmediate(done));
// an api whose answers wait until the test gives them
const heldApi = () => {
  const asked = [];
  const api = (url) => new Promise((resolve, reject) => asked.push({ url, resolve, reject }));
  return { api, asked };
};

for (const [name, file] of [['flux', 'flux/web/flux/pages/footage.js'], ['horizon', 'horizon/web/hz/pages/footage.js']]) {
  const open = () => {
    const { api, asked } = heldApi();
    const f = { cat: 'all', category: 'all', day: '', date: '', prot: false };
    f.sel = f.selected = new Set();
    const page = new Function('api', 'f', `
      const v = { id: 'car' }; let recs = []; let total = 0; let meta = {}; let alive = true;
      const el = {}; const $ = () => ({}); const esc = String; const plural = String; const dayTitle = String; const ago = String;
      const drawHead = () => {}; const drawTracks = () => {}; const drawTable = () => {}; const liveDraw = (region, draw) => draw();
      ${part(pack(file), '    function recQuery() {', '    // ---------- days')}
      return { loadRecs, shown: () => ({ ids: recs.map((r) => r.id), total }) };`)(api, f);
    return { f, asked, page };
  };
  const rows = (tag, n, total = n) => ({ recordings: Array.from({ length: n }, (_, i) => ({ id: `${tag}${i}` })), total });

  test(`${name} Footage: a late page of All days is not mixed into the chosen day`, async () => {
    const { f, asked, page } = open();
    page.loadRecs();
    asked[0].resolve(rows('all', 500, 1200));
    await tick();
    assert.match(asked[1].url, /offset=500/);
    f.day = f.date = '2026-12-12';
    page.loadRecs();
    asked[2].resolve(rows('day', 20));
    await tick();
    asked[1].resolve(rows('more', 500, 1200));
    await tick();
    assert.deepEqual(page.shown(), { ids: rows('day', 20).recordings.map((r) => r.id), total: 20 });
    assert.equal(asked.length, 3, 'the old list is not fetched on');
  });

  test(`${name} Footage: a late first answer or a late failure does not replace the chosen day`, async () => {
    for (const fails of [false, true]) {
      const { f, asked, page } = open();
      page.loadRecs();
      f.day = f.date = '2026-12-12';
      page.loadRecs();
      asked[1].resolve(rows('day', 2));
      await tick();
      if (fails) asked[0].reject(new Error('late')); else asked[0].resolve(rows('all', 3));
      await tick();
      assert.deepEqual(page.shown(), { ids: ['day0', 'day1'], total: 2 });
    }
  });

  test(`${name} Footage: every page of a long list is there`, async () => {
    const { asked, page } = open();
    page.loadRecs();
    asked[0].resolve(rows('a', 500, 700));
    await tick();
    asked[1].resolve(rows('b', 200, 700));
    await tick();
    assert.equal(page.shown().ids.length, 700);
    assert.equal(page.shown().total, 700);
  });
}

test('the built-in Footage page does not draw over the page opened after it', async () => {
  const js = fs.readFileSync(path.join(root, 'web/app.js'), 'utf8');
  const body = part(js, 'pages.footage = async () => {', '    const sel = [...f.selected];').replace("import('/web/footageDays.js')", 'Promise.resolve({})');
  for (const then of ['answer', 'fail', 'stay']) {
    const { api, asked } = heldApi();
    const page = { innerHTML: 'before' };
    const app = new Function('api', 'page', `
      const pages = {}; let footDays = null; let renderSeq = 1; const DAYS_PER_PAGE = 30; const esc = String; const head = () => ''; const pills = () => ''; const hoursOfDays = async () => new Map();
      const current = () => ({ id: 'car' }); const state = { footage: { open: new Set(['d']), vehicleId: 'car', category: 'all', offset: 0 } };
      ${body} page.innerHTML = 'footage'; };
      return { open: () => pages.footage(), leave() { renderSeq++; page.innerHTML = 'policies'; } };`)(api, page);
    const drawn = app.open();
    if (then !== 'stay') app.leave();
    if (then === 'fail') asked[0].reject(new Error('late')); else asked[0].resolve({ days: [{ day: 'd' }] });
    await tick();
    asked[1]?.resolve({ recordings: [] });
    await drawn;
    assert.equal(page.innerHTML, then === 'stay' ? 'footage' : 'policies', then);
  }
});

for (const [name, file, names] of [['flux', 'flux/web/flux/pages/viewer.js', 'GRID_ORDER'], ['horizon', 'horizon/web/hz/pages/viewer.js', 'CAMS']]) {
  test(`${name} Viewer: a damaged front clip leaves the minute to another camera`, () => {
    const cams = ['front', 'back', 'left_repeater'];
    const tiles = Object.fromEntries(cams.map((c) => [c, { video: { cam: c, error: null } }]));
    const files = Object.fromEntries(cams.map((c) => [c, c]));
    const st = { main: 'front', i: 0, idx: 0, clips: [{ files }], segs: [{ files }] };
    const master = new Function(names, 'tiles', 'st', `${part(pack(file), '    const camsIn', '    const active')} return master;`)(cams, tiles, st);
    assert.equal(master().cam, 'front');
    tiles.front.video.error = { code: 4 };
    assert.equal(master().cam, 'back');
    // every file damaged: the front again, whose error skips the clip
    for (const c of cams) tiles[c].video.error = { code: 4 };
    assert.equal(master().cam, 'front');
    st.i = st.idx = 5;
    assert.equal(master(), null);
  });
}

test('aurora Viewer: with a damaged front clip the next camera starts the clip and its preview goes', async () => {
  class Video extends EventTarget {
    constructor() { super(); Object.assign(this, { dataset: {}, readyState: 0, currentTime: 0, duration: NaN }); }
    removeAttribute() {}
    load() {}
  }
  const vids = { front: new Video(), back: new Video() };
  const did = { released: 0, played: 0 };
  const page = new Function('vids', 'did', `
    const document = { hidden: false, pictureInPictureElement: null };
    const CAMS = ['front', 'back']; const NAMES = {}; const opts = { speed: 1 }; const dead = false; let playing = true; let index = 0; let master = null; const focus = null;
    const clips = [{ key: 'a', cams: { front: 'f', back: 'b' } }]; const durations = [60];
    const camEl = () => ({ classList: { add() {}, remove() {} } }); const note = () => {}; const media = String; const wall = String; const toast = () => {};
    const fin = (n) => typeof n === 'number' && Number.isFinite(n);
    const scrubber = { warm() {}, show() {}, release() { did.released++; } }; const ahead = { follow() {}, clear() {} };
    const readyTogether = () => Promise.resolve(); const title = () => {}; const loadTelemetry = () => {}; const paint = () => {}; const play = () => { did.played++; };
    ${part(pack('aurora/web/aurora/pages/viewer.js'), '    function pickMaster() {', '    function play() {')}
    function now() { return pendingAt ?? (master ? vids[master].currentTime || 0 : 0); }
    return { loadClip, failed: () => masterFailed(), length: () => durations[0] };`)(vids, did);
  page.loadClip(0, 12, true);
  vids.front.dataset.bad = '1';
  page.failed();
  assert.equal(did.released, 0, 'the previews stay until a camera is there');
  Object.assign(vids.back, { readyState: 1, duration: 48 });
  vids.back.dispatchEvent(new Event('loadedmetadata'));
  await tick();
  assert.deepEqual(did, { released: 1, played: 1 });
  assert.equal(vids.back.currentTime, 12);
  assert.equal(page.length(), 48);
});

test('a converted Recent copy plays before a cut-short event copy in H.264, and a cut-short one does not', async () => {
  const { inOrder } = await load();
  const at = Date.UTC(2026, 11, 12, 20, 9, 30);
  const copy = (rec, mb, codec, eventAt = null) => {
    const c = clip(9, rec, 4, eventAt);
    const each = (x) => Object.fromEntries(Object.keys(c.files).map((k) => [k, x]));
    return { ...c, category: rec === 'recent' ? 'Recent' : 'Sentry', bytes: each(mb * 1e6), codecs: each(codec) };
  };
  for (const [recent, event, plays] of [
    [[25, 'h265'], [40, 'h264'], 'recent'],
    [[16, 'h265'], [40, 'h264'], 'recent'], // converted to much less than half
    [[14, 'av1'], [40, 'h264'], 'recent'],
    [[4, 'h265'], [70, 'h264'], 'sentry'],
    [[40, 'h264'], [70, 'h264'], 'sentry'],
    [[70, 'h264'], [33, 'h265'], 'recent']
  ]) {
    for (const order of [0, 1]) {
      const two = [copy('recent', ...recent), copy('sentry', ...event, at)];
      const [c, ...rest] = inOrder(order ? two.reverse() : two);
      assert.equal(rest.length, 0);
      assert.equal(c.files.front, `${plays}/9-front`, `${recent} / ${event}, order ${order}`);
      assert.equal(c.eventAt, at);
    }
  }
});

test('every viewer that joins a day passes the codecs and says what did not load', () => {
  for (const f of ['aurora/web/aurora', 'flux/web/flux', 'horizon/web/hz']) {
    const js = pack(`${f}/pages/viewer.js`);
    assert.match(js, /codecs\[m\[2\]\.toLowerCase\(\)\] = f\.codec/, f);
    assert.match(js, /await wholeDay\(/, f);
    assert.match(js, /if \(got\.missing && .*toast\(missingText\(got\.missing, got\.of\), 'bad'\)/, f);
  }
});

test('a recording of the day that fails once is asked again; one that keeps failing is counted', async () => {
  const { wholeDay, missingText } = await load();
  const rows = ['a', 'b', 'c'].map((id, i) => ({ id, startKey: `2026-12-12_0${i}-00-00` }));
  const day = async ({ fails = {}, again = rows, status = 0, atOnce }) => {
    const left = { ...fails };
    let listed = 0;
    const get = async (r) => { if (left[r.id] > 0) { left[r.id] -= 1; throw Object.assign(new Error('no'), { status }); } return { id: r.id }; };
    const out = await wholeDay(rows, get, async () => { listed += 1; return again; }, { waitMs: 0, atOnce });
    return { ids: out.recs.map((r) => r.id).join(''), of: out.of, missing: out.missing, listed };
  };
  assert.deepEqual(await day({}), { ids: 'abc', of: 3, missing: 0, listed: 0 });
  assert.deepEqual(await day({ fails: { b: 1 }, atOnce: 2 }), { ids: 'abc', of: 3, missing: 0, listed: 0 });
  assert.deepEqual(await day({ fails: { b: 9 } }), { ids: 'ac', of: 3, missing: 1, listed: 0 });
  // not found: the day is listed again, with its new id, or without it
  const moved = [rows[0], { id: 'x', startKey: rows[1].startKey }, rows[2]];
  assert.deepEqual(await day({ fails: { b: 9 }, status: 404, again: moved }), { ids: 'axc', of: 3, missing: 0, listed: 1 });
  assert.deepEqual(await day({ fails: { b: 9 }, status: 404, again: [rows[0], rows[2]] }), { ids: 'ac', of: 2, missing: 0, listed: 1 });
  await assert.rejects(day({ fails: { a: 9, b: 9, c: 9 } }), /no/);
  assert.match(missingText(1, 3), /^1 of 3 recordings could not be loaded/);
});

test('how late a clip is named stays with the copy that plays', async () => {
  const { inOrder, lateOf } = await load();
  const at = Date.UTC(2026, 11, 12, 20, 9, 30);
  const late = { ...clip(9, 'recent', 4), lateS: 25 };
  for (const order of [0, 1]) {
    // the Recent copy plays under the saved one's name and event
    let two = [late, clip(9, 'saved', 2, at)];
    let [c] = inOrder(order ? two.reverse() : two);
    assert.deepEqual([c.rec, c.files.front, c.lateS], ['saved', 'recent/9-front', 25]);
    // the saved copy plays: not late
    two = [{ ...late, files: { front: 'recent/9-front' } }, clip(9, 'saved', 4, at)];
    [c] = inOrder(order ? two.reverse() : two);
    assert.deepEqual([c.files.front, 'lateS' in c], ['saved/9-front', false]);
  }
  const all = inOrder([clip(8, 'recent'), late]);
  assert.deepEqual([lateOf(all, late.key), lateOf(all, all[0].key), lateOf(all, 'elsewhere')], [25, 0, 0]);
});
