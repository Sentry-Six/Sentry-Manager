'use strict';
// Daylight plays a day one recording at a time: each minute once, in order, and
// a link to a moment opens the recording that has it.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const js = fs.readFileSync(path.join(__dirname, '..', 'examples/ui-packs/daylight/web/dl/pages/viewer.js'), 'utf8');
// the page itself needs a browser: only its part that chooses is run here
const load = () => {
  const from = js.indexOf('// ---------- which recording, and where in it');
  const to = js.indexOf('// ---------- (end of the part the test reads)');
  assert.ok(from > 0 && to > from, 'the marked part is there');
  const code = `${js.slice(from, to)}\nexport { recordingsAt, nextToPlay, segAfter, leadCam };`;
  return import(`data:text/javascript;base64,${Buffer.from(code).toString('base64')}`);
};

const two = (n) => String(n).padStart(2, '0');
/** A recording of one clip a minute, from and to ('08:00') included, as the API lists it, with its clips. */
function rec(id, from, to, { event = false, second = 0 } = {}) {
  const min = (t) => Number(t.slice(0, 2)) * 60 + Number(t.slice(3));
  const segs = [];
  for (let m = min(from); m <= min(to); m++) segs.push({ ts: `2026-12-12 ${two(Math.floor(m / 60))}:${two(m % 60)}:${two(second)}` });
  return { id, eventId: event ? id : null, startKey: segs[0].ts.replace(' ', '_').replace(/:/g, '-'), end: segs.at(-1).ts, segs };
}
const day = (...recs) => recs.sort((a, b) => a.startKey.localeCompare(b.startKey));
/** The clips played from the day's first recording to the end: [recording, time]. */
function playDay({ nextToPlay, segAfter }, list) {
  const out = [];
  let r = list[0];
  let i = 0;
  while (r) {
    for (; i < r.segs.length; i++) out.push([r.id, r.segs[i].ts.slice(11, 16)]);
    const last = r.segs.at(-1).ts;
    r = nextToPlay(list, list.indexOf(r), last);
    if (r) i = segAfter(r.segs, last);
  }
  return out;
}

test('events inside a drive are not played again after it', async () => {
  const fns = await load();
  const list = day(rec('drive', '08:00', '09:00'), rec('saved', '08:20', '08:30', { event: true }), rec('sentry', '08:40', '08:50', { event: true }), rec('later', '10:00', '10:10'));
  const played = playDay(fns, list);
  assert.equal(played.length, 61 + 11);
  assert.deepEqual(played[60], ['drive', '09:00']);
  assert.deepEqual(played[61], ['later', '10:00']);
  const times = played.map(([, t]) => t);
  assert.deepEqual(times, [...new Set(times)].sort(), 'every minute once, in order');
});

test('a recording that overlaps in part goes on where the other ended', async () => {
  const fns = await load();
  const before = playDay(fns, day(rec('saved', '09:55', '10:05', { event: true }), rec('drive', '10:00', '11:00')));
  assert.deepEqual(before[11], ['drive', '10:06']);
  assert.equal(before.length, 66);
  const past = playDay(fns, day(rec('drive', '08:00', '09:00'), rec('saved', '08:55', '09:04', { event: true })));
  assert.deepEqual(past.slice(61), [['saved', '09:01'], ['saved', '09:02'], ['saved', '09:03'], ['saved', '09:04']]);
});

test('copies named a second apart count as the same minute', async () => {
  const fns = await load();
  const played = playDay(fns, day(rec('drive', '08:00', '08:10'), rec('saved', '08:05', '08:10', { event: true, second: 1 })));
  assert.equal(played.length, 11);
  assert.ok(played.every(([id]) => id === 'drive'));
});

test('a moment opens the recording that has it, the drive before an event', async () => {
  const { recordingsAt } = await load();
  const list = day(rec('drive', '10:00', '11:00'), rec('saved', '10:05', '10:15', { event: true }), rec('alone', '12:00', '12:09', { event: true }));
  const ids = (clip) => recordingsAt(list, clip).map((r) => r.id);
  assert.deepEqual(ids('2026-12-12_10-40-00'), ['drive']);
  assert.deepEqual(ids('2026-12-12_10-07-00'), ['drive', 'saved'], 'the event is looked in next');
  assert.deepEqual(ids('2026-12-12_12-03-00'), ['alone']);
  assert.deepEqual(ids('2026-12-12_11-30-00'), ['saved'], 'in none: the last one started before it');
  assert.deepEqual(ids('2026-12-12_09-00-00'), []);
});

test('another camera leads when the front file can not be played', async () => {
  const { leadCam } = await load();
  const present = ['left_pillar', 'front', 'back'];
  const cams = { left_pillar: 'l', front: 'f', back: 'b' };
  assert.equal(leadCam(cams, present, new Set()), 'front');
  assert.equal(leadCam(cams, present, new Set(['front'])), 'left_pillar');
  assert.equal(leadCam({ front: 'f', back: 'b' }, present, new Set(['front'])), 'back');
  assert.equal(leadCam(cams, present, new Set(present)), undefined, 'none left: the minute is skipped');
  assert.equal(leadCam(undefined, present, new Set()), undefined);
});

test('the page uses them', () => {
  assert.match(js, /const next = last \? nextToPlay\(playlist, pos, last\) : nextRec;/);
  assert.match(js, /&after=\$\{enc\(last\)\}/);
  assert.match(js, /if \(after\) st\.seg = segAfter\(segs, after\);/);
  assert.match(js, /const masterCam = \(\) => leadCam\(seg\(\)\?\.cams, present, cantLead\);/);
  assert.doesNotMatch(js, /recOf\(/);
});
