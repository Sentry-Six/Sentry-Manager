'use strict';

// web/dayHours.js: a day by the hour on the Footage pages and in the Viewers: which clips are of an
// hour, the bar of its 60 minutes, the buttons, and the view remembered in the browser.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const load = () => import(pathToFileURL(path.join(__dirname, '..', 'web/dayHours.js')).href);
const clip = (key, more = {}) => ({ key, len: 60, ...more });
const DAY = '2026-11-01';
const row = (more = {}) => ({
  hour: 15, map: `${'1'.repeat(10)}${'0'.repeat(20)}${'1'.repeat(30)}`, minutes: 40, bytes: 5, clips: 80, cameras: ['back', 'front'],
  events: [{ category: 'Sentry', minute: 34, reason: 'sentry_aware_object_detection' }], byCategory: { Recent: 1, Sentry: 2 },
  encoded: { clips: 80, encoded: 80, unknown: 0, codecs: ['h265'] }, recordings: ['a', 'b', 'c'], protected: 1, can: true,
  picture: { recording: 'a', at: '2026-11-01_15' }, ...more
});

test('an hour is named in the 12 and the 24 hour clock', async () => {
  const { hourLabel, hourShort, minuteLabel, readHour } = await load();
  assert.equal(hourLabel(15), '3 PM – 4 PM');
  assert.equal(hourLabel(15, true), '15:00 – 16:00');
  assert.equal(hourLabel(23), '11 PM – 12 AM');
  assert.equal(hourLabel(11), '11 AM – 12 PM');
  assert.equal(hourShort(0), '12 AM');
  assert.equal(minuteLabel(0, 5), '12:05 AM');
  assert.equal(minuteLabel(9, 5, true), '09:05');
  assert.deepEqual(['0', '07', '23', '24', '', null, undefined, '-1', 'x'].map(readHour), [0, 7, 23, null, null, null, null, null, null]);
});

test('the clips of an hour, not those of the same hour the day after, with both passes of a repeated one', async () => {
  const { clipsOfHour, hoursIn, hourRange, sameMoment } = await load();
  const clips = [clip(`${DAY}_00-59-30`), clip(`${DAY}_01-10-00`), clip(`${DAY}_01-10-30`, { clockBack: true, len: 40 }), clip(`${DAY}_23-59-00`), clip('2026-11-02_00-00-00')];
  assert.deepEqual(hoursIn(clips, DAY), [{ hour: 0, clips: 1 }, { hour: 1, clips: 2 }, { hour: 23, clips: 1 }]);
  assert.deepEqual(clipsOfHour(clips, DAY, 0).map((c) => c.key), [`${DAY}_00-59-30`]);
  assert.equal(clipsOfHour(clips, DAY, 1).length, 2);
  assert.equal(clipsOfHour(clips, DAY, null), clips);
  assert.deepEqual(hourRange(clips, DAY, 1), { start: { index: 1, t: 0 }, end: { index: 2, t: 40 } });
  assert.deepEqual(hourRange(clips, DAY, null), { start: { index: 0, t: 0 }, end: { index: 4, t: 60 } });
  assert.equal(hourRange(clips, DAY, 5), null);
  // the moment watched stays when the list gets shorter or longer, if it is in it
  assert.deepEqual(sameMoment(clipsOfHour(clips, DAY, 1), clips[2], 12), { index: 1, t: 12 });
  assert.equal(sameMoment(clipsOfHour(clips, DAY, 1), clips[3], 12), null);
  assert.deepEqual(sameMoment([clip('x', { keys: ['x', 'y'] })], { key: 'y' }, 3), { index: 0, t: 3 }, 'the other name of a minute kept twice');
  // (Daylight names a clip's time ts)
  assert.equal(clipsOfHour([{ ts: `${DAY}_01-00-00` }], DAY, 1).length, 1);
});

test('the recordings an hour is loaded from', async () => {
  const { recordingsOf, pictureUrl } = await load();
  const answer = { recordings: [{ id: 'a' }, { id: 'b' }], hours: [{ hour: 1, recordings: ['b'] }] };
  assert.deepEqual(recordingsOf(answer, 1), [{ id: 'b' }]);
  assert.deepEqual(recordingsOf(answer, 2), []);
  assert.equal(recordingsOf(answer).length, 2);
  assert.equal(pictureUrl('my car', row()), '/api/vehicles/my%20car/recordings/a/thumbnail?at=2026-11-01_15');
  assert.equal(pictureUrl('car', { picture: null }), '');
});

test('the bar shows the minutes with footage and the events, and says them', async () => {
  const { runs, hourBarHtml, barText } = await load();
  assert.deepEqual(runs(row().map), [[0, 10], [30, 60]]);
  assert.deepEqual(runs('0'.repeat(60)), []);
  const html = hourBarHtml(row());
  assert.match(html, /class="dh-have" x="0" y="3" width="100"/);
  assert.match(html, /class="dh-have" x="300" y="3" width="300"/);
  assert.match(html, /dh-e-sentry" x="340"/);
  assert.equal(barText(row()), 'Footage 3:00 PM to 3:10 PM, 3:30 PM to 4:00 PM. Sentry event at 3:34 PM (Object detection)');
  assert.match(barText(row({ minutes: 60, events: [] })), /^Footage for the whole hour$/);
});

test('a row has its links, tags and text, with nothing inline that the page forbids', async () => {
  const { hoursHtml, hourTags } = await load();
  assert.deepEqual(hourTags(row()).map((t) => t.text), ['2 Sentry', 'CAN', 'Converted', 'Partly protected']);
  assert.deepEqual(hourTags(row({ byCategory: { Recent: 1 }, encoded: { clips: 2, encoded: 1 }, can: undefined, protected: 0 })).map((t) => t.text), ['Partly converted']);
  const html = hoursHtml([row(), row({ hour: 16, minutes: 1, repeated: true })], { vehicleId: 'car', bytes: (n) => `${n} <B>`, play: (h) => `#/viewer?hour=${h}&day=x`, export: (h) => `#/viewer?hour=${h}&export=1` });
  assert.ok(html.indexOf('data-hour="16"') < html.indexOf('data-hour="15"'), 'the latest first');
  assert.match(html, /href="#\/viewer\?hour=15&amp;export=1" aria-label="Export 3 PM – 4 PM"/);
  assert.match(html, /5 &lt;B&gt;/);
  assert.match(html, /1 minute · /);
  assert.match(html, /The clocks went back/);
  assert.doesNotMatch(html, / on[a-z]+=|style=/);
});

test('the hour buttons and the switch: one listener, the view remembered', async (t) => {
  const { hourButtonsHtml, viewSwitchHtml, wireHours, dayView } = await load();
  const html = hourButtonsHtml([{ hour: 9 }, 7, 9], 9, true);
  assert.deepEqual([...html.matchAll(/data-dh-hour="(\d*)" aria-pressed="(\w+)"/g)].map((m) => [m[1], m[2]]), [['', 'false'], ['7', 'false'], ['9', 'true']]);
  assert.equal(hourButtonsHtml([]), '');
  const kept = new Map();
  const was = globalThis.localStorage;
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, writable: true, value: { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, v) } });
  t.after(() => Object.defineProperty(globalThis, 'localStorage', { configurable: true, writable: true, value: was }));
  assert.equal(dayView(), 'hours');
  assert.match(viewSwitchHtml(), /data-dh-view="hours" aria-pressed="true"/);
  const on = {};
  const root = { addEventListener: (k, fn) => { on[k] = fn; }, removeEventListener: (k) => { delete on[k]; }, contains: () => true };
  const got = [];
  const stop = wireHours(root, { onHour: (h) => got.push(h), onView: (v) => got.push(v) });
  const press = (dataset, pressed = 'false') => on.click({ target: { closest: () => ({ dataset, getAttribute: () => pressed }) } });
  press({ dhHour: '7' });
  press({ dhHour: '' });
  press({ dhHour: '9' }, 'true');
  press({ dhView: 'recordings' });
  assert.deepEqual(got, [7, null, 'recordings']);
  assert.equal(dayView(), 'recordings');
  stop();
  assert.deepEqual(Object.keys(on), []);
});
