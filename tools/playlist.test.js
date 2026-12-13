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
