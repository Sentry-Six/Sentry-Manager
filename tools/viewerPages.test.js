'use strict';

// The Viewers of Horizon and Flux around the player: a moment picked plays and comes into view, a
// swipe over the timeline leaves the video alone, the days and events beside the open one, the next
// clip's driving data asked for ahead, and what is said while the footage is looked through for the first time.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const ROOT = path.join(__dirname, '..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8').replace(/\r\n/g, '\n');
const PAGE = { horizon: read('examples/ui-packs/horizon/web/hz/pages/viewer.js'), flux: read('examples/ui-packs/flux/web/flux/pages/viewer.js') };
const NAMES = Object.keys(PAGE);
/** The code of a file between two marks (the first kept, the second not). */
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}
const run = (env, code) => new Function(...Object.keys(env), code)(...Object.values(env));
const settle = async () => { for (let i = 0; i < 10; i++) await new Promise(setImmediate); };
const none = () => {};
const node = () => ({ classList: { toggle: none }, setAttribute: none });

for (const name of NAMES) {
  const src = PAGE[name];
  const flux = name === 'flux';

  test(`${name}: the next clip's driving data is asked for before it starts`, async () => {
    const asked = [];
    let fails = '';
    const clips = ['a', 'b', 'c'].map((key) => ({ key, files: { back: `${key}-back`, front: `${key}-front` } }));
    delete clips[2].files.front;
    const st = { clips, segs: clips, i: 0, idx: 0 };
    const get = async (p) => { asked.push(p); if (p === fails) throw new Error('500'); return { r: [{}], recs: [{}], times: [0] }; };
    const env = {
      st, loadTel: get, telemetryFor: get, telRate: () => 36, fpsOf: () => 36, alive: true, $: node, stage: node(), map: { addRoute: none },
      drawHud: none, drawTelemetry: none, chart: { set: none }, fin: Number.isFinite
    };
    const load = run(env, `${between(src, '    const routed = new Set();', flux ? '    function drawTelemetry() {' : '    // the rest of the playlist')} return loadTelemetry;`);
    await load(clips[0]);
    assert.deepEqual(asked, ['a-front', 'b-front']);
    st.i = st.idx = 1;
    await load(clips[1]);
    assert.deepEqual(asked.splice(0), ['a-front', 'b-front', 'b-front', 'c-back']);
    // the last clip has no next one
    st.i = st.idx = 2;
    await load(clips[2]);
    assert.deepEqual(asked.splice(0), ['c-back']);
    // another clip opened meanwhile, or this one's could not be read: nothing more is asked for
    st.i = st.idx = 1;
    await load(clips[0]);
    st.i = st.idx = 0;
    fails = 'a-front';
    await load(clips[0]);
    assert.deepEqual(asked.splice(0), ['a-front', 'a-front']);
    // the next one's fails: the clip on screen has its own all the same
    fails = 'b-front';
    await load(clips[0]);
    await settle();
    assert.ok(st.tel);
    // and in the last seconds of a clip, for one whose list changed meanwhile
    assert.match(src, /ahead\.follow\(m, \(\) => \{[^}]*telAhead\(\);/);
  });

  test(`${name}: the day and the event before and after the one open`, () => {
    const { daysBeside, eventsBeside } = run({}, `${between(src, 'const daysBeside = ', '/** Whether the car')} return { daysBeside, eventsBeside };`);
    const dates = ['2026-12-18', '2026-12-13', '2026-12-12'];
    assert.deepEqual(daysBeside(dates, '2026-12-13'), { prev: '2026-12-12', next: '2026-12-18' });
    assert.deepEqual(daysBeside(dates, '2026-12-18'), { prev: '2026-12-13', next: null });
    assert.deepEqual(daysBeside(dates, '2026-12-12'), { prev: null, next: '2026-12-13' });
    // a day that is only the end of a drive from the evening before is not listed
    assert.deepEqual(daysBeside(dates, '2026-12-14'), { prev: '2026-12-13', next: '2026-12-18' });
    assert.deepEqual(daysBeside(null, '2026-12-14'), { prev: null, next: null });
    const ev = (id, at, clipCount = 3) => ({ id, startKey: `2026-12-12_${at}`, eventAt: `2026-12-12 ${at.replace(/-/g, ':')}`, clipCount });
    const list = [ev('third', '05-00-00'), { id: 'drive', startKey: '2026-12-12_02-30-00', eventAt: null, clipCount: 9 }, ev('first', '02-10-00'), ev('empty', '03-00-00', 0), ev('second', '03-58-00')];
    const ids = (id) => { const b = eventsBeside(list, id); return b && [b.prev?.id ?? null, b.next?.id ?? null]; };
    assert.deepEqual(ids('first'), [null, 'second'], 'past the drive and the event without clips');
    assert.deepEqual(ids('second'), ['first', 'third']);
    assert.deepEqual(ids('third'), ['second', null]);
    assert.deepEqual(ids('empty'), ['first', 'second']);
    assert.equal(ids('drive'), null);
    assert.equal(ids('gone'), null);
  });

  test(`${name}: a moment picked plays from three seconds before, and one outside the open recording opens its day there`, () => {
    const did = [];
    const clips = [{ key: 'a' }, { key: 'b' }];
    const st = { clips, segs: clips, i: 0, idx: 0, playing: false, day: null, hour: null };
    const master = { error: null };
    const env = {
      st, indexOfKey: (list, key) => list.findIndex((c) => c.key === key), hourOf: (key) => ({ day: 'D', hour: Number(key) }), master: () => master,
      seek: (t) => did.push(['seek', t]), seekLocal: (t) => did.push(['seek', t]), play: () => did.push(['play']),
      open: (...a) => did.push(['open', ...a]), loadSeg: (...a) => did.push(['open', ...a]),
      showHour: (h, m) => did.push(['hour', h, m.t]), openHour: (h, m) => did.push(['hour', h, m.t]), go: (x) => did.push(['go', x]),
      stageInSight: () => did.push(['view']), pendingAt: null, openDay: null, hour: null, momentsDay: 'D'
    };
    const page = run(env, `${between(src, '    function playFrom(i, t) {', '    /** On a phone')}
      return { set(o) { ({ openDay = openDay, hour = hour, pendingAt = pendingAt } = o); st.day = openDay; st.hour = hour; }, ...({ ${between(src, '      onPick: (m) => {', '      now: ()')} }) };`);
    const pick = (clip, second) => { did.length = 0; page.onPick({ clip, second }); return did.map((x) => x.join(' ')); };
    assert.deepEqual(pick('a', 10), ['seek 7', 'play', 'view'], 'a paused video plays');
    st.playing = true;
    assert.deepEqual(pick('a', 1), ['seek 0', 'view']);
    st.playing = false;
    assert.deepEqual(pick('b', 10), ['open 1 7 true', 'view']);
    page.set({ pendingAt: 4 });
    assert.deepEqual(pick('a', 10), ['open 0 7 true', 'view'], 'still loading: opened to play');
    assert.deepEqual(pick('x', 10), ['go #/viewer?day=D&at=x~10']);
    page.set({ openDay: 'D', hour: 3 });
    assert.deepEqual(pick('5', 10), ['hour 5 7', 'view']);
    // the whole day is open and has no such clip: the page is not opened again and again
    page.set({ openDay: 'D', hour: null });
    assert.deepEqual(pick('x', 9), []);
  });

  test(`${name}: what is picked in a list comes into view, but not with full screen or a popped out camera`, () => {
    let moved = 0;
    const document = { fullscreenElement: null, pictureInPictureElement: null };
    const stage = { scrollIntoView(o) { assert.deepEqual(o, { block: 'nearest' }); moved += 1; } };
    const show = run({ document, stage, $: () => ({ classList: { contains: () => false } }) }, `${between(src, '    function stageInSight() {', flux ? '    function drawHead() {' : '    function drawTime() {')} return stageInSight;`);
    show();
    assert.equal(moved, 1);
    document.pictureInPictureElement = {};
    show();
    document.pictureInPictureElement = null;
    document.fullscreenElement = {};
    show();
    assert.equal(moved, 1);
    const css = read(flux ? 'examples/ui-packs/flux/web/flux.css' : 'examples/ui-packs/horizon/web/hz/app.css');
    assert.match(css, flux ? /\.stage \{ scroll-margin: / : /\.vw-stage \{ scroll-margin: /);
  });

  test(`${name}: a swipe over the timeline puts the video back, a tap or a drag still seeks`, () => {
    const css = read(flux ? 'examples/ui-packs/flux/web/flux.css' : 'examples/ui-packs/horizon/web/hz/app.css');
    assert.match(css, flux ? /\.timeline \{[^}]*touch-action: pan-y;/ : /\.tl \{[^}]*touch-action: pan-y;/);
    const did = [];
    const on = {};
    const clips = [{ key: 'a', files: {} }, { key: 'b', files: {} }];
    const st = { clips, segs: clips, i: 0, idx: 0, playing: false };
    let at = 25;
    const tiles = {};
    const seek = (t) => { at = t; did.push(`seek ${t}`); };
    const env = {
      st, lenOf: () => 60, durOf: () => 60, pics: () => [], CAMS: [], GRID_ORDER: [], tiles, active: () => [], activeVideos: () => [], here: () => at,
      scrubber: { show: none, seek: (_, t) => { at = t; }, release: () => did.push('release') },
      frame: none, drawHead: none, drawFrame: none, seek, seekLocal: seek, open: (i) => did.push(`open ${i}`), loadSeg: (i) => did.push(`open ${i}`),
      posAt: (e) => e.x, tl: { setPointerCapture: none, addEventListener: (type, fn) => { on[type] = fn; } }
    };
    run(env, `let scrub = false; let scrubbing = false; let scrubTo = null; let scrubFrom = null;
      ${between(src, '    function scrubAt(sec) {', '    // the frame')}`);
    const drag = (...xs) => { did.length = 0; at = 25; on.pointerdown({ x: xs[0], pointerId: 1 }); for (const x of xs.slice(1)) on.pointermove({ x }); };
    drag(40);
    on.pointercancel();
    assert.deepEqual([did, at], [['seek 25', 'release'], 25], 'back to where it was');
    drag(90);
    on.pointercancel();
    assert.deepEqual(did, ['release'], 'only previews of another clip were shown: no seek, no other clip');
    on.pointerup();
    assert.deepEqual(did, ['release'], 'the drag is over');
    drag(40);
    on.pointerup();
    assert.deepEqual(did, ['seek 40', 'release']);
    drag(40, 90);
    on.pointerup();
    assert.deepEqual(did, ['open 1', 'release']);
    // the next clip came on during the drag: it is not sent to the other one's second
    drag(40);
    st.i = st.idx = 1;
    on.pointercancel();
    assert.deepEqual(did, ['release']);
  });

  test(`${name}: "Pick up where you left off" asks on a day only for that day, and never at a chosen moment`, () => {
    const text = /offerResume: (.+)\n/.exec(src)[1];
    const of = (query) => run({ params: new URLSearchParams(query) }, `return ${text};`);
    assert.equal(of(''), true);
    assert.equal(of('day=2026-12-01'), '2026-12-01');
    for (const q of ['day=2026-12-01&hour=08', 'day=2026-12-01&at=x~5', 'rec=r1', 'day=2026-12-01&export=1']) assert.equal(of(q), false, q);
  });

  test(`${name}: during the first look through the footage it says so, and opens by itself once there is some`, () => {
    const firstScan = run({}, `${between(src, 'const firstScan = ', '\n')} return firstScan;`);
    assert.equal(firstScan({ inventory: null, share: { healthy: true } }), true);
    assert.equal(firstScan({ inventory: null, share: { healthy: false } }), false, 'a share that is away says so elsewhere');
    assert.equal(firstScan({ inventory: null, scanError: 'x', share: { healthy: true } }), false);
    assert.equal(firstScan({ inventory: { recordings: 0 }, share: { healthy: true } }), false);
    assert.equal(firstScan(null), false);
    let opened = 0;
    let car = { inventory: null };
    const told = (waiting, st, query = '') => {
      opened = 0;
      run({ st: { clips: [], segs: [], day: null, ...st }, waiting, openDay: st.day ?? null, firstScan, carNow: () => car, params: new URLSearchParams(query), go: () => { opened += 1; }, location: { hash: '#/viewer' } },
        `${between(src, '    function onTopics() {', '    function unmount() {')} onTopics();`);
      return opened;
    };
    assert.equal(told(true, {}), 0, 'not over yet');
    car = { inventory: { lastDay: null } };
    assert.equal(told(true, {}), 1, 'over: the page says what there is');
    assert.equal(told(false, {}), 0, 'an empty share is not opened again and again');
    car = { inventory: { lastDay: '2026-12-12' } };
    assert.equal(told(false, {}), 1);
    assert.equal(told(false, { day: '2026-12-01' }), 0);
    assert.equal(told(false, {}, 'rec=r1'), 0);
    assert.equal(told(true, { clips: [{}], segs: [{}] }), 0, 'never while something is open');
  });

  test(`${name}: plain words for an event and for a clip that cannot be played, and a link to the recording in Footage`, () => {
    assert.match(src, /eventText\(d\.event, CAM/);
    assert.match(src, /cannotPlay\(/);
    assert.doesNotMatch(src, /Convert it to|no decoder/);
    const c = { key: '2026-12-13_00-05-00', rec: 'r1' };
    let href = '';
    const draw = (st, details, shownDay, query = '') => run({ params: new URLSearchParams(query), st: { i: 0, idx: 0, clips: st, segs: st }, details, shownDay, $: () => ({ setAttribute: (_, x) => { href = x; } }) },
      `${between(src, '    function drawLink() {', '    function drawPick(')} drawLink();`);
    draw([c], new Map([['r1', { day: '2026-12-12' }]]), '2026-12-13');
    assert.equal(href, '#/footage?day=2026-12-12&at=2026-12-13_00-05-00', 'a drive past midnight is listed the evening before');
    draw([c], new Map([['r1', { day: '2026-12-12' }]]), '2026-12-13', 'rec=r1');
    assert.equal(href, '#/footage?day=2026-12-12&at=2026-12-13_00-05-00&rec=r1', 'one opened by itself is named');
    draw([], new Map(), '2026-12-13');
    assert.equal(href, '#/footage?day=2026-12-13');
    draw([], new Map(), null);
    assert.equal(href, '#/footage');
  });
}

test('horizon pauses behind other tabs unless a camera is popped out', () => {
  assert.match(PAGE.horizon, /const stopHide = pauseWhenHidden\(\(\) => \{ if \(st\.playing\) pause\(\); \}\);/);
  assert.match(PAGE.horizon, /\n\s*stopHide\(\);/);
  assert.doesNotMatch(PAGE.horizon, /visibilitychange/);
});

test('flux: Pop out and Fullscreen on an iPhone take the camera that is large, or says it is not available', () => {
  const said = [];
  const video = () => ({ error: null, opened: 0, getAttribute: () => 'x', webkitEnterFullscreen() { this.opened += 1; } });
  const tiles = { front: { video: video() }, back: { video: video() } };
  const st = { layout: 'grid', segs: [{}], idx: 0 };
  const button = {};
  const $ = (s) => (s === '#vw-full' ? button : {}); // (a box without requestFullscreen)
  run({ $, st, tiles, document: {}, bigIn: () => 'back', master: () => tiles.front.video, toast: (x) => said.push(x) }, `${between(PAGE.flux, '    function shown() {', '    const activeVideos')}${between(PAGE.flux, "    $('#vw-full').onclick = () => {", "    $('#vw-tele-btn')")}`);
  button.onclick();
  assert.deepEqual([tiles.front.video.opened, tiles.back.video.opened], [1, 0]);
  st.layout = 'focus';
  button.onclick();
  assert.deepEqual([tiles.front.video.opened, tiles.back.video.opened, said.length], [1, 1, 0]);
  delete tiles.back.video.webkitEnterFullscreen;
  button.onclick();
  assert.match(said[0], /not available/);
  assert.match(PAGE.flux, /attachViewerExtras\(\{[^}]*main: \(\) => shown\(\)/);
});
