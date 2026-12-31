'use strict';
// The Viewer's picture: the camera shown large, the empty green picture some clips begin with
// (web/camSync.js), and the car-data bar's file and place in a page's own full screen (web/statDash.js).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8').replace(/\r\n/g, '\n');
const camSync = () => import(pathToFileURL(path.join(ROOT, 'web/camSync.js')).href);
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}
const run = (env, code) => new Function(...Object.keys(env), code)(...Object.values(env));

test('the camera shown large is one the clip has', async () => {
  const { biggest } = await camSync();
  const order = ['front', 'back', 'left_repeater', 'right_repeater'];
  assert.equal(biggest({ front: 'f', back: 'b' }, 'back', order), 'back');
  assert.equal(biggest({ front: 'f', back: 'b' }, 'left_repeater', order), 'front');
  assert.equal(biggest({ right_repeater: 'r', left_repeater: 'l' }, 'back', order), 'left_repeater');
  assert.equal(biggest({}, 'back', order), 'back');
  assert.equal(biggest(undefined, 'front'), 'front');
});

/** A paused camera whose picture is `colour(its time)`; a seek ends a little later. */
function camera(colour, more = {}) {
  const on = {};
  let at = 0;
  return {
    paused: true, readyState: 4, duration: 60, error: null, seeking: false, moves: 0, colour,
    getAttribute: () => '/api/media?path=x',
    addEventListener(type, fn) { (on[type] ||= new Set()).add(fn); },
    removeEventListener(type, fn) { on[type]?.delete(fn); },
    get currentTime() { return at; },
    set currentTime(t) {
      at = t;
      this.moves += 1;
      this.seeking = true;
      setImmediate(() => { this.seeking = false; for (const fn of [...(on.seeked || [])]) fn(); });
    },
    ...more
  };
}
function canvas(t, { broken = false } = {}) {
  const old = globalThis.document;
  t.after(() => { globalThis.document = old; });
  globalThis.document = {
    createElement: () => {
      let shown = [0, 0, 0];
      return {
        getContext: () => ({
          drawImage: (v) => { shown = v.colour(v.currentTime); },
          getImageData: (x, y, w, h) => {
            if (broken) throw new Error('not allowed');
            const data = new Uint8ClampedArray(w * h * 4);
            for (let i = 0; i < data.length; i += 4) data.set([...(typeof shown === 'function' ? shown(i / 4) : shown), 255], i);
            return { data };
          }
        })
      };
    }
  };
}
const GREEN = [0, 84, 0];
const ROAD = [90, 95, 100];

test('a clip opened paused on an empty green picture moves on to a real one, every camera together', async (t) => {
  const { skipEmpty } = await camSync();
  canvas(t);
  const main = camera((s) => (s < 0.15 ? GREEN : ROAD));
  const back = camera(() => ROAD);
  assert.equal(await skipEmpty([main, back, main, null]), 0.2);
  assert.deepEqual([main.currentTime, back.currentTime, main.moves, back.moves], [0.2, 0.2, 2, 2]);
  // never further than half a second
  const all = camera(() => [0, 135, 0]);
  assert.equal(await skipEmpty([all]), 0.5);
});

test('a real picture, a playing clip or a canvas that cannot be read: nothing moves', async (t) => {
  const { skipEmpty } = await camSync();
  canvas(t);
  const still = async (v, opts) => { const from = v.currentTime; assert.equal(await skipEmpty([v], opts), from); assert.equal(v.moves, 0); };
  await still(camera(() => ROAD));
  await still(camera(() => [0, 0, 0]));
  // grass at night: green, but not one flat green
  await still(camera(() => (i) => [5, 55 + (i % 12) * 6, 5]));
  await still(camera(() => GREEN, { paused: false }));
  await still(camera(() => GREEN, { readyState: 1 }));
  assert.equal(await skipEmpty([]), 0);
  // another clip opened meanwhile: left alone after that
  const left = camera(() => GREEN);
  await skipEmpty([left], { alive: () => false });
  assert.equal(left.moves, 1);
  canvas(t, { broken: true });
  await still(camera(() => GREEN));
});

test('the car-data bar reads a file the clip has, never a made-up front', () => {
  const src = read('web/statDash.js');
  const { frontPathOf } = run({}, `${between(src, 'function frontPathOf(', '// ---- saved dashboards')} return { frontPathOf };`);
  const v = (name, currentSrc = '') => ({ currentSrc, getAttribute: () => (name ? `/api/media?path=${encodeURIComponent(`/f/2026-12-01_10-00-00-${name}.mp4`)}` : null) });
  assert.equal(frontPathOf([v('back'), v('front'), v('back')]), '/f/2026-12-01_10-00-00-front.mp4');
  assert.equal(frontPathOf([v('left_repeater')]), '/f/2026-12-01_10-00-00-left_repeater.mp4');
  // a camera this clip lacks still names the clip before in currentSrc
  assert.equal(frontPathOf([v(null, '/api/media?path=%2Ff%2Fold-front.mp4'), v('left_repeater')]), '/f/2026-12-01_10-00-00-left_repeater.mp4');
  assert.equal(frontPathOf([v(null)]), null);
});

test('a page\'s own full screen (.theater) counts as full screen for the car-data boxes', () => {
  const src = read('web/statDash.js');
  let theater = null;
  const stage = { closest: (sel) => (sel === '.theater' ? theater : null) };
  const box = { contains: (n) => n === stage };
  const document = { documentElement: { contains: () => true }, body: { contains: () => true }, fullscreenElement: null };
  const { fsHost } = run({ globalThis: { document }, document, stage }, `${between(src, 'const fsHost = () => {', 'const floatHost')} return { fsHost };`);
  assert.equal(fsHost(), null);
  theater = box;
  assert.equal(fsHost(), box);
  document.fullscreenElement = document.documentElement; // the whole page full screen, the theater in it
  assert.equal(fsHost(), box);
  theater = null;
  assert.equal(fsHost(), null);
  document.fullscreenElement = stage;
  assert.equal(fsHost(), stage);

  // no event says a theater began or ended: the next layout notices, once
  let host = null;
  const seen = { moved: 0, placed: 0 };
  const { relayout } = run({
    alive: true, held: null, board: {}, loose: new Set(), screenKind: () => 'wide', draw() {}, fsHost: () => host, applyFloat() { seen.placed += 1; }, seen
  }, `let reflowRaf = 0; let kindDrawn = 'wide'; let hostDrawn = null;
    const onFullscreen = () => { seen.moved += 1; hostDrawn = fsHost(); };
    ${between(src, 'const relayout = () => {', 'const onResize')} return { relayout };`);
  relayout();
  assert.deepEqual(seen, { moved: 0, placed: 1 });
  host = box;
  relayout();
  relayout();
  assert.deepEqual(seen, { moved: 1, placed: 2 });
  host = null;
  relayout();
  relayout();
  assert.deepEqual(seen, { moved: 2, placed: 3 });
  assert.match(src, /function place\(\) \{\n\s*hostDrawn = fsHost\(\);/);
});
