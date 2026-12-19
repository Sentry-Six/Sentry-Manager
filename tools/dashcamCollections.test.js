'use strict';

// A day's RecentClips timeline plays through the minutes the car moved into
// a SavedClips or SentryClips event folder (src/shared/dashcamCollections.mjs),
// with the same rules as SentryUSB's player.
// clip stamps carry no time zone: the gaps must come out the same on a server
// in a zone with daylight saving time
process.env.TZ = 'America/New_York';

const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const load = () => import(pathToFileURL(path.join(__dirname, '../src/shared/dashcamCollections.mjs')).href);

const recent = (key) => ({ id: `recent-${key}`, timestampKey: key, tag: 'RecentClips' });
const saved = (eventId, key) => ({ id: `saved-${eventId}-${key}`, timestampKey: key, tag: 'SavedClips', eventId });
const sentry = (eventId, key) => ({ id: `sentry-${eventId}-${key}`, timestampKey: key, tag: 'SentryClips', eventId });
const day = (...times) => times.map(t => `2025-03-14_${t}`);
const recentKeys = (result, d = '2025-03-14') =>
  result.collections.get(`recent:${d}`).groups.map(g => `${g.tag}:${g.timestampKey.slice(11)}`);

test('a saved clip\'s minutes play inside the day', async () => {
  const { buildDashcamCollections } = await load();
  const recents = day('10-00-30', '10-00-40', '10-01-41', '10-02-42', '10-03-43', '10-04-43', '10-05-44',
    '10-17-45', '10-18-48', '10-19-49').map(recent);
  const event = '2025-03-14_10-17-53';
  const meta = { timestamp: '2025-03-14T10:17:53', reason: 'user_interaction_dashcam_icon_tapped' };
  const saves = day('10-06-44', '10-07-44', '10-08-45', '10-09-46', '10-10-47', '10-11-47', '10-12-48',
    '10-13-49', '10-14-49', '10-15-50', '10-16-50').map(k => ({
    ...saved(event, k), eventMeta: meta, eventJsonFile: { path: 'e.json' }, eventPngFile: { path: 'e.png' }, eventMp4File: { path: 'e.mp4' }
  }));
  const result = buildDashcamCollections([...saves.slice().reverse(), ...recents]);
  assert.deepEqual(recentKeys(result), [
    'RecentClips:10-00-30', 'RecentClips:10-00-40', 'RecentClips:10-01-41', 'RecentClips:10-02-42',
    'RecentClips:10-03-43', 'RecentClips:10-04-43', 'RecentClips:10-05-44',
    'SavedClips:10-06-44', 'SavedClips:10-07-44', 'SavedClips:10-08-45', 'SavedClips:10-09-46',
    'SavedClips:10-10-47', 'SavedClips:10-11-47', 'SavedClips:10-12-48', 'SavedClips:10-13-49',
    'SavedClips:10-14-49', 'SavedClips:10-15-50', 'SavedClips:10-16-50',
    'RecentClips:10-17-45', 'RecentClips:10-18-48', 'RecentClips:10-19-49'
  ]);
  const coll = result.collections.get('recent:2025-03-14');
  assert.equal(coll.segmentStartsMs.length, 21);
  assert.deepEqual(coll.segmentStartsMs.slice(6, 9), [314_000, 374_000, 434_000]);
  // the event itself and the day's own RecentClips list are as before
  const eventGroups = result.collections.get(`saved:2025-03-14:${event}`).groups;
  assert.equal(eventGroups.length, 11);
  assert.ok(eventGroups.every(g => g.eventId === event && g.eventMeta?.reason === 'user_interaction_dashcam_icon_tapped'));
  assert.equal(result.dayData.get('2025-03-14').recent.length, 10);
  assert.ok(result.dayData.get('2025-03-14').recent.every(g => g.tag === 'RecentClips'));
  // in the day the minutes are plain footage: no event to jump to or pin
  const fills = coll.groups.filter(g => g.tag === 'SavedClips');
  assert.equal(fills.length, 11);
  for (const g of fills) {
    for (const key of ['eventId', 'eventMeta', 'eventJsonFile', 'eventPngFile', 'eventMp4File']) {
      assert.equal(key in g, false, key);
    }
    const own = eventGroups.find(e => e.id === g.id);
    assert.ok(own && own !== g && own.timestampKey === g.timestampKey);
  }
});

test('a Sentry event fills a hole too; SavedClips wins a minute both have', async () => {
  const { buildDashcamCollections } = await load();
  const result = buildDashcamCollections([
    ...day('10-00-00', '10-01-00', '10-05-00').map(recent),
    sentry('2025-03-14_10-04-30', '2025-03-14_10-02-00'),
    sentry('2025-03-14_10-04-30', '2025-03-14_10-03-00'),
    saved('2025-03-14_10-06-00', '2025-03-14_10-02-00')
  ]);
  assert.deepEqual(recentKeys(result), [
    'RecentClips:10-00-00', 'RecentClips:10-01-00', 'SavedClips:10-02-00', 'SentryClips:10-03-00', 'RecentClips:10-05-00'
  ]);
});

test('twins and near duplicates are not added twice', async () => {
  const { buildDashcamCollections } = await load();
  const e = '2025-03-14_10-06-00';
  const result = buildDashcamCollections([
    ...day('10-00-00', '10-01-00', '10-05-00').map(recent),
    // 1 s and 30 s after a RecentClips clip: the same footage under the event path
    saved(e, '2025-03-14_10-01-01'),
    saved(e, '2025-03-14_10-01-30'),
    saved(e, '2025-03-14_10-02-00'),
    // 1 s and 30 s after a minute already filled, from another event folder
    sentry('2025-03-14_10-09-00', '2025-03-14_10-02-01'),
    sentry('2025-03-14_10-09-00', '2025-03-14_10-02-30'),
    // shortly BEFORE the next RecentClips clip: the event's last, cut-off minute
    saved(e, '2025-03-14_10-04-50')
  ]);
  assert.deepEqual(recentKeys(result), [
    'RecentClips:10-00-00', 'RecentClips:10-01-00', 'SavedClips:10-02-00', 'SavedClips:10-04-50', 'RecentClips:10-05-00'
  ]);
});

test('only holes wider than 90 s and at most 30 minutes, between two RecentClips clips', async () => {
  const { buildDashcamCollections } = await load();
  const e = '2025-03-14_23-59-00';
  const result = buildDashcamCollections([
    ...day('08-00-00', '08-01-30', '09-00-00', '09-30-00', '10-00-00', '10-31-00').map(recent),
    saved(e, '2025-03-14_07-59-00'), // before the day's first clip
    saved(e, '2025-03-14_08-00-45'), // in a 90 s gap: normal spacing, not a hole
    saved(e, '2025-03-14_09-15-00'), // in a hole of exactly 30 minutes
    saved(e, '2025-03-14_10-15-00'), // in a 31-minute gap: recording stopped
    saved(e, '2025-03-14_10-32-00') // after the day's last clip
  ]);
  assert.deepEqual(recentKeys(result), [
    'RecentClips:08-00-00', 'RecentClips:08-01-30', 'RecentClips:09-00-00', 'SavedClips:09-15-00',
    'RecentClips:09-30-00', 'RecentClips:10-00-00', 'RecentClips:10-31-00'
  ]);
});

test('a hole across midnight stays a hole; days without RecentClips get no timeline', async () => {
  const { buildDashcamCollections } = await load();
  const e = '2025-03-15_00-12-00';
  const result = buildDashcamCollections([
    recent('2025-03-14_23-55-00'),
    recent('2025-03-15_00-10-00'),
    saved(e, '2025-03-14_23-58-00'),
    saved(e, '2025-03-15_00-05-00'),
    saved('2025-03-16_12-00-00', '2025-03-16_11-58-00')
  ]);
  assert.deepEqual(recentKeys(result, '2025-03-14'), ['RecentClips:23-55-00']);
  assert.deepEqual(recentKeys(result, '2025-03-15'), ['RecentClips:00-10-00']);
  assert.equal(result.collections.has('recent:2025-03-16'), false);
  assert.equal(result.collections.get('saved:2025-03-16:2025-03-16_12-00-00').groups.length, 1);
});

test('limits: just inside each rule is filled', async () => {
  const { buildDashcamCollections } = await load();
  const e = '2025-03-14_23-59-00';
  const result = buildDashcamCollections([
    ...day('08-00-00', '08-01-31', '09-00-00', '09-30-01', '10-00-00', '10-05-00').map(recent),
    saved(e, '2025-03-14_08-00-45'), // in a 91 s gap
    saved(e, '2025-03-14_09-15-00'), // in a gap of 30 minutes and 1 s: not filled
    saved(e, '2025-03-14_10-00-31'), // 31 s after a RecentClips clip
    saved(e, '2025-03-14_10-01-02') // 31 s after a filled minute
  ]);
  assert.deepEqual(recentKeys(result), [
    'RecentClips:08-00-00', 'SavedClips:08-00-45', 'RecentClips:08-01-31', 'RecentClips:09-00-00',
    'RecentClips:09-30-01', 'RecentClips:10-00-00', 'SavedClips:10-00-31', 'SavedClips:10-01-02', 'RecentClips:10-05-00'
  ]);
});

test('a minute in two events comes from the first event folder by name', async () => {
  const { buildDashcamCollections } = await load();
  const result = buildDashcamCollections([
    ...day('10-00-00', '10-01-00', '10-05-00').map(recent),
    saved('2025-03-14_10-20-00', '2025-03-14_10-02-00'),
    saved('2025-03-14_10-10-00', '2025-03-14_10-02-00'),
    sentry('2025-03-14_10-30-00', '2025-03-14_10-03-00'),
    sentry('2025-03-14_10-25-00', '2025-03-14_10-03-00')
  ]);
  const ids = result.collections.get('recent:2025-03-14').groups.map(g => g.id);
  assert.deepEqual(ids, [
    'recent-2025-03-14_10-00-00', 'recent-2025-03-14_10-01-00',
    'saved-2025-03-14_10-10-00-2025-03-14_10-02-00', 'sentry-2025-03-14_10-25-00-2025-03-14_10-03-00',
    'recent-2025-03-14_10-05-00'
  ]);
});

test('daylight saving changes do not move the gaps', async () => {
  const { buildDashcamCollections } = await load();
  // clocks go back: 01:55 to 02:05 is a 10-minute hole on the car's clock
  const back = buildDashcamCollections([
    recent('2025-11-02_01-50-00'), recent('2025-11-02_01-55-00'), recent('2025-11-02_02-05-00'),
    saved('2025-11-02_02-06-00', '2025-11-02_02-00-00')
  ]);
  assert.deepEqual(recentKeys(back, '2025-11-02'),
    ['RecentClips:01-50-00', 'RecentClips:01-55-00', 'SavedClips:02-00-00', 'RecentClips:02-05-00']);
  // clocks go forward: 02:10 is before the 03:00 to 03:20 hole, not in it
  const forward = buildDashcamCollections([
    recent('2025-03-09_03-00-00'), recent('2025-03-09_03-20-00'),
    saved('2025-03-09_03-21-00', '2025-03-09_02-10-00')
  ]);
  assert.deepEqual(recentKeys(forward, '2025-03-09'), ['RecentClips:03-00-00', 'RecentClips:03-20-00']);
});

test('the night the clocks go back: the hour recorded twice plays one pass after the other', async () => {
  const { buildDashcamCollections } = await load();
  const again = (key) => ({ ...recent(key), id: `again-${key}`, clockBack: true });
  const d = '2025-11-02';
  const night = buildDashcamCollections([
    again(`${d}_02-05-00`), recent(`${d}_01-50-00`), again(`${d}_01-10-00`), recent(`${d}_01-10-00`), again(`${d}_01-50-00`)
  ]).collections.get(`recent:${d}`);
  assert.deepEqual(night.groups.map(g => `${g.timestampKey.slice(11)}${g.clockBack ? ' again' : ''}`),
    ['01-10-00', '01-50-00', '01-10-00 again', '01-50-00 again', '02-05-00 again']);
  // the true minutes, also in a browser whose zone has the same change
  assert.deepEqual(night.segmentStartsMs.map(ms => ms / 60000), [0, 40, 60, 100, 115]);
  assert.equal(night.durationMs / 60000, 116);
  // only clips from after the change: nothing to add
  const late = buildDashcamCollections([again(`${d}_01-10-00`), again(`${d}_02-05-00`)]).collections.get(`recent:${d}`);
  assert.deepEqual(late.segmentStartsMs.map(ms => ms / 60000), [0, 55]);
});

test('collectionUsesFolder: files inside the folder, whatever the separators', async () => {
  const { collectionUsesFolder } = await load();
  const group = (...paths) => ({ filesByCamera: new Map(paths.map((p, i) => [`cam${i}`, { file: { path: p } }])) });
  const day = { groups: [group('/f/RecentClips/2025-03-14/a-front.mp4'), group('/f/SavedClips/E1/b-front.mp4', '/f/SavedClips/E1/b-back.mp4')] };
  assert.equal(collectionUsesFolder(day, '/f/SavedClips/E1'), true);
  assert.equal(collectionUsesFolder(day, '/f/SavedClips/E1/'), true);
  assert.equal(collectionUsesFolder(day, '/f/SavedClips/E'), false);
  assert.equal(collectionUsesFolder(day, '/f/SentryClips/E1'), false);
  const windows = { groups: [group('C:\\cam\\SavedClips\\E1\\b-front.mp4')] };
  assert.equal(collectionUsesFolder(windows, 'C:\\cam\\SavedClips\\E1'), true);
  assert.equal(collectionUsesFolder(null, '/f/SavedClips/E1'), false);
  assert.equal(collectionUsesFolder(day, ''), false);
  assert.equal(collectionUsesFolder({ groups: [{}] }, '/f'), false);
});

test('impossible stamps are no clip times: they neither make nor fill a hole', async () => {
  const { buildDashcamCollections } = await load();
  const e = '2025-03-14_23-59-00';
  const result = buildDashcamCollections([
    ...day('10-00-00', '10-05-00').map(recent),
    recent('2025-03-14_10-02-61'), // no 61st second: does not split the hole
    saved(e, '2025-03-14_10-02-60'), // no 60th second
    saved(e, '2025-03-14_10-03-00'),
    ...day('11-00-00', '11-05-00').map(recent),
    saved(e, '2025-03-14_11-60-00') // no 60th minute (would be 12:00 if rolled over)
  ]);
  assert.deepEqual(recentKeys(result), [
    'RecentClips:10-00-00', 'RecentClips:10-02-61', 'SavedClips:10-03-00', 'RecentClips:10-05-00',
    'RecentClips:11-00-00', 'RecentClips:11-05-00'
  ]);
  const feb = buildDashcamCollections([
    recent('2025-02-28_23-50-00'), recent('2025-02-28_23-58-00'),
    saved('2025-03-01_00-00-00', '2025-02-28_23-54-00'),
    saved('2025-03-01_00-00-00', '2025-02-30_00-01-00') // February 30th
  ]);
  assert.deepEqual(recentKeys(feb, '2025-02-28'), ['RecentClips:23-50-00', 'SavedClips:23-54-00', 'RecentClips:23-58-00']);
  assert.equal(feb.collections.get('recent:2025-02-30'), undefined);
});

test('an event just after midnight stays whole, under the date of its folder', async () => {
  const { buildDashcamCollections } = await load();
  const e = '2026-11-11_00-05-00';
  const before = ['23-55-00', '23-56-00', '23-57-00', '23-58-00', '23-59-00'].map(t => `2026-11-10_${t}`);
  const after = ['00-00-00', '00-01-00', '00-02-00', '00-03-00', '00-04-00'].map(t => `2026-11-11_${t}`);
  const all = [...before, ...after];
  for (const [make, kind] of [[sentry, 'sentry'], [saved, 'saved']]) {
    const result = buildDashcamCollections([...all].reverse().map(k => make(e, k)));
    assert.deepEqual([...result.collections.keys()], [`${kind}:2026-11-11:${e}`]);
    const coll = result.collections.get(`${kind}:2026-11-11:${e}`);
    assert.equal(coll.day, '2026-11-11');
    assert.deepEqual(coll.groups.map(g => g.timestampKey), all);
    assert.equal(coll.durationMs, 10 * 60_000);
    assert.deepEqual(result.allDates, ['2026-11-11']);
    assert.deepEqual([...result.dayData.keys()], ['2026-11-11']);
  }
  // every clip before midnight: still on the day its folder is listed under
  const early = buildDashcamCollections([sentry('2026-11-11_00-00-30', '2026-11-10_23-59-00')]);
  assert.deepEqual(early.allDates, ['2026-11-11']);
  // RecentClips split by their own date; an event folder without a real date by its clips
  const other = buildDashcamCollections([recent('2026-11-10_23-59-00'), recent('2026-11-11_00-00-00'), saved('mine', '2026-11-10_12-00-00')]);
  assert.deepEqual([...other.collections.keys()].sort(), ['recent:2026-11-10', 'recent:2026-11-11', 'saved:2026-11-10:mine']);
});

test('an event copy stamped just before the next Recent clip is that clip', async () => {
  const { buildDashcamCollections } = await load();
  const e = '2025-03-14_10-30-00';
  const result = buildDashcamCollections([
    ...day('10-00-00', '10-01-00', '10-05-00', '10-09-00').map(recent),
    saved(e, '2025-03-14_10-02-00'),
    saved(e, '2025-03-14_10-04-59'), // 1 s before: the same minute
    saved(e, '2025-03-14_10-08-58') // 2 s before
  ]);
  assert.deepEqual(recentKeys(result), [
    'RecentClips:10-00-00', 'RecentClips:10-01-00', 'SavedClips:10-02-00', 'RecentClips:10-05-00', 'RecentClips:10-09-00'
  ]);
});

test('segmentAtTime: a moment in clips with minutes missing between them', async () => {
  const { segmentAtTime } = await load();
  const groups = day('10-00-00', '10-01-00', '10-05-00', '10-06-00').map(recent);
  const at = (h, m, s) => new Date(2025, 2, 14, h, m, s).getTime();
  assert.deepEqual(segmentAtTime(groups, at(10, 6, 15)), { segIdx: 3, localSec: 15 });
  assert.deepEqual(segmentAtTime(groups, at(10, 1, 20), [60, 60, 60, 60]), { segIdx: 1, localSec: 20 });
  // in the gap: where the footage goes on (a video at its very end would start over)
  assert.deepEqual(segmentAtTime(groups, at(10, 3, 0)), { segIdx: 2, localSec: 0 });
  // short clips: still the right clip
  assert.deepEqual(segmentAtTime(groups, at(10, 6, 15), [30, 30, 30, 30]), { segIdx: 3, localSec: 15 });
  assert.deepEqual(segmentAtTime(groups, at(10, 0, 45), [30, 30, 30, 30]), { segIdx: 1, localSec: 0 });
  // outside the footage
  assert.deepEqual(segmentAtTime(groups, at(9, 0, 0)), { segIdx: 0, localSec: 0 });
  assert.deepEqual(segmentAtTime(groups, at(11, 0, 0)), { segIdx: 3, localSec: 59 });
  assert.equal(segmentAtTime(groups, NaN), null);
  assert.equal(segmentAtTime([], at(10, 0, 0)), null);
  assert.equal(segmentAtTime([{ timestampKey: 'x' }], at(10, 0, 0)), null);
});

test('segmentAtTime: an event on the night the clocks go back', async () => {
  const { segmentAtTime } = await load();
  const at = (time) => Date.parse(`2025-11-02T${time}`);
  const first = (time) => recent(`2025-11-02_${time}`);
  const again = (time) => ({ ...first(time), clockBack: true });
  // 01:57 to 01:59, then 01:00 to 01:02 in the second pass
  const groups = [...['01-57-00', '01-58-00', '01-59-00'].map(first), ...['01-00-00', '01-01-00', '01-02-00'].map(again)];
  assert.deepEqual(segmentAtTime(groups, at('01:01:45')), { segIdx: 4, localSec: 45 });
  // just before the second pass began, by its own clock: the end of the first
  assert.deepEqual(segmentAtTime(groups, at('01:00:05') - 15000), { segIdx: 2, localSec: 50 });
  // an event of the first pass
  assert.deepEqual(segmentAtTime(groups, at('01:58:10')), { segIdx: 1, localSec: 10 });
  // the second pass running on past 02:00
  const on = [...['00-59-00', '01-00-00'].map(first), ...['01-58-00', '01-59-00', '02-00-00', '02-01-00'].map(again)];
  assert.deepEqual(segmentAtTime(on, at('02:01:20')), { segIdx: 5, localSec: 20 });
  assert.deepEqual(segmentAtTime(on, at('02:00:05') - 15000), { segIdx: 3, localSec: 50 });
  // only clips from after the change
  assert.deepEqual(segmentAtTime(['02-05-00', '02-06-00'].map(again), at('02:06:30')), { segIdx: 1, localSec: 30 });
});
