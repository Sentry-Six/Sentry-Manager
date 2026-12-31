'use strict';

// Small shared parts of the Viewer and Footage pages: the next clip loaded ahead at any speed, the
// words for an event and for a clip that cannot be played, and the place Back returns to.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const load = (rel) => import(pathToFileURL(path.join(ROOT, rel)).href);
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8').replace(/\r\n/g, '\n');
/** Puts these on globalThis for one test. */
function globals(t, more) {
  for (const [k, value] of Object.entries(more)) {
    const was = Object.getOwnPropertyDescriptor(globalThis, k);
    Object.defineProperty(globalThis, k, { value, configurable: true, writable: true });
    t.after(() => { if (was) Object.defineProperty(globalThis, k, was); else delete globalThis[k]; });
  }
}

test('the next clip is loaded in the last 12 real seconds, at any speed, and not in the first 3', async (t) => {
  const { clipAhead } = await load('web/camSync.js');
  const made = [];
  const el = () => ({ style: {}, setAttribute() {}, appendChild() {}, removeAttribute() {}, load() {}, remove() {} });
  globals(t, { document: { body: el(), createElement: (tag) => { const x = el(); if (tag === 'video') made.push(x); return x; } } });
  const startsAt = (rate, duration = 60) => {
    let tick = null;
    const m = { duration, currentTime: 0, playbackRate: rate, paused: false, addEventListener: (_, fn) => { tick = fn; }, removeEventListener() {} };
    let asked = 0;
    let at = null;
    clipAhead().follow(m, () => { asked += 1; return ['/next']; });
    for (let s = 0; s <= duration; s += 0.5) {
      m.currentTime = s;
      tick();
      if (asked && at === null) at = s;
    }
    assert.equal(asked, 1, `once at ${rate}x`);
    return at;
  };
  assert.deepEqual([startsAt(1), startsAt(4), startsAt(8), startsAt(0.5), startsAt(1, 5), startsAt(undefined)], [48, 12, 24, 54, 2.5, 48]);
  assert.equal(made.length, 6);
});

test('an event in plain words, with the camera that saw it only for a Sentry event', async () => {
  const { eventText, reasonText, eventCamera } = await load('web/eventWords.js');
  const seen = (camera, reason = 'sentry_aware_object_detection') => eventText({ reason, camera });
  assert.equal(seen('6'), 'Something moved near the car · seen by Right repeater');
  assert.equal(seen(7), 'Something moved near the car · seen by Rear');
  assert.equal(seen('99'), 'Something moved near the car');
  assert.equal(seen(undefined), 'Something moved near the car');
  assert.equal(seen(''), 'Something moved near the car');
  assert.equal(seen('0', 'user_interaction_honk'), 'Saved with the horn');
  assert.equal(seen('5', 'sentry_new_thing'), 'Sentry new thing · seen by Left repeater');
  assert.equal(eventText({ reason: 'sentry_aware_accel', camera: '6' }, { right_repeater: 'Right side' }), 'The car was bumped or moved · seen by Right side');
  assert.equal(eventText({ camera: '6' }), '');
  assert.equal(eventText(null), '');
  assert.equal(reasonText('toString'), 'ToString', 'only the reasons listed');
  // the same numbers as the built-in Viewer's highlighted camera
  const table = /cameraIndexToName = \{([\s\S]*?)\};/.exec(read('src/renderer/scripts/ui/eventMarkers.js'))[1];
  const pairs = [...table.matchAll(/'(\d+)': '(\w+)'/g)];
  assert.equal(pairs.length, 8);
  for (const [, n, camera] of pairs) assert.equal(eventCamera({ reason: 'sentry_aware_accel', camera: n }), camera);
  assert.match(read('web/eventMap.js'), /import \{ reasonText \} from '\/web\/eventWords\.js';/);
});

test('a clip that cannot be played: its format when that is why, and never a conversion that cannot help', async () => {
  const { cannotPlay } = await load('web/codecWords.js');
  for (const [codec, name] of [['h265', 'H.265'], ['HEVC', 'H.265'], ['av1', 'AV1']]) assert.match(cannotPlay(codec), new RegExp(`^This browser cannot play ${name.replace('.', '\\.')}\\.`));
  for (const codec of ['h264', '', undefined, null]) assert.doesNotMatch(cannotPlay(codec), /H\.26|AV1/);
  for (const codec of ['h264', 'h265', 'av1', undefined]) {
    assert.doesNotMatch(cannotPlay(codec), /convert/i);
    assert.match(cannotPlay(codec), /damaged/);
    assert.match(cannotPlay(codec), /download/);
  }
});

/** A browser with one history entry at a time: go(state) is another page's, frames run at once when told. */
function browser(t) {
  const heard = new Map();
  const frames = [];
  const w = {
    history: { state: null, replaceState(s) { this.state = structuredClone(s); } },
    window: { addEventListener: (k, fn) => heard.set(k, fn), removeEventListener: (k, fn) => { if (heard.get(k) === fn) heard.delete(k); } },
    document: { body: {}, activeElement: null },
    requestAnimationFrame: (fn) => { frames.push(fn); return 0; }
  };
  globals(t, w);
  return { ...w, touch: (k) => heard.get(k)?.(), listening: () => heard.size, draw() { while (frames.length) frames.shift()(); } };
}
function row(dataset) {
  return {
    dataset, isConnected: true, seen: 0, focused: 0,
    hasAttribute: (n) => n === 'tabindex', focus() { this.focused += 1; }, scrollIntoView() { this.seen += 1; }
  };
}
const pageOf = (...rows) => ({ querySelectorAll: () => rows });

test('Back from the Viewer finds the filters and the row once; the menu does not', async (t) => {
  const { leaveFootage, footageBack, comingBack } = await load('web/footagePlace.js');
  const b = browser(t);
  assert.equal(footageBack('car'), null, 'opened from the menu');
  b.history.state = { theirs: 1 };
  leaveFootage({ vehicle: 'car', day: '2026-12-01', prot: '1', q: 'home', row: 'r2' });
  assert.equal(b.history.state.theirs, 1);
  assert.equal(comingBack(), true);
  const back = footageBack('car');
  assert.deepEqual([back.day, back.prot, back.q, back.row, back.hour, back.more], ['2026-12-01', '1', 'home', 'r2', null, null]);
  assert.equal(comingBack(), false);
  assert.deepEqual(b.history.state, { theirs: 1 }, 'taken once, the rest stays');
  const [r1, r2] = [row({ id: 'r1' }), row({ id: 'r2' })];
  assert.equal(back.show(pageOf(r1)), false, 'not in the list yet');
  assert.equal(back.show(pageOf(r1, r2)), true);
  b.draw();
  assert.ok(r2.seen > 0 && r2.focused === 1 && !r1.seen);
  const times = r2.seen;
  assert.equal(back.show(pageOf(r1, r2)), false, 'a live update after it moves nothing');
  assert.equal(r2.seen, times);
  assert.equal(b.listening(), 0);
});

test('an hour is found too; another car, or a page already moved by hand, is left alone', async (t) => {
  const { leaveFootage, footageBack } = await load('web/footagePlace.js');
  const b = browser(t);
  leaveFootage({ vehicle: 'car', hour: '08' });
  const hour = footageBack('car');
  const eight = row({ hour: '8' });
  assert.equal(hour.show(pageOf(row({ id: '8' }), eight)), true);
  b.draw();
  assert.ok(eight.seen);
  leaveFootage({ vehicle: 'car', row: 'r1' });
  assert.equal(footageBack('other'), null);
  assert.equal(b.history.state, null);
  leaveFootage({ vehicle: 'car', row: 'r1' });
  const moved = footageBack('car');
  b.touch('wheel');
  const r1 = row({ id: 'r1' });
  assert.equal(moved.show(pageOf(r1)), false);
  assert.equal(r1.seen, 0);
  // Play day: the filters only
  leaveFootage({ vehicle: 'car', prot: '1' });
  const day = footageBack('car');
  assert.equal(day.prot, '1');
  assert.equal(day.show(pageOf(row({ hour: '0' }))), false);
});

test('a link to the Viewer remembers the row it is in; one opened in a new tab does not', async (t) => {
  const { watchLeaving, footageBack, comingBack } = await load('web/footagePlace.js');
  const b = browser(t);
  let click = null;
  const root = { addEventListener: (_, fn) => { click = fn; }, removeEventListener: () => { click = null; } };
  const stop = watchLeaving(root, () => ({ vehicle: 'car', q: 'x' }));
  const link = { closest: (s) => (s.startsWith('.dh-row') ? { dataset: { hour: '15' } } : null) };
  const on = (more) => click({ button: 0, target: { closest: (s) => (s.startsWith('a[href^="#/viewer"]') ? link : null) }, ...more });
  on({ ctrlKey: true });
  assert.equal(comingBack(), false);
  on({});
  const back = footageBack('car');
  assert.deepEqual([back.hour, back.q, back.row], [15, 'x', '']);
  b.touch('keydown');
  stop();
  assert.equal(click, null);
});
