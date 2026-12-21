'use strict';

// The built-in Viewer's days (src/renderer/script.js, clipBrowser.js, segmentPreload.js and
// the web shim): the day picked last is the one shown, a delete names its day, a link finds
// its day, and a damaged front clip does not cost the whole minute.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const root = path.join(__dirname, '..');
const read = (p) => fs.readFileSync(path.join(root, p), 'utf8').replace(/\r\n/g, '\n');

// one function of a page script (those need a page to load whole), with what it uses
function pick(file, name, scope = {}) {
  const found = new RegExp(`^( *)(?:export )?((?:async )?function ${name}\\([\\s\\S]*?\\n)\\1\\}\\n`, 'm').exec(read(file));
  assert.ok(found, `${name} in ${file}`);
  return new Function(...Object.keys(scope), `${found[2]}}\nreturn ${name};`)(...Object.values(scope));
}

test('the day picked last is the one loaded, however slow the one before it is', async () => {
  const merged = [];
  const waiting = new Map();
  let covers = 0;
  const loadDay = pick('src/renderer/script.js', 'loadDateContentElectron', {
    dayLoadSeq: 0,
    folderStructure: { dateHandles: new Map([['2026-12-18', {}], ['2026-12-02', {}]]), root: { name: 'TeslaCam' } },
    notify: () => {}, t: (k) => k, formatDateDisplay: (d) => d, updateExportButtonState: () => {}, reportIgnoredDashcamFiles: () => {},
    showLoading: () => { covers += 1; }, hideLoading: () => { covers = 0; },
    gatherFilesForDateElectron: (date) => new Promise((resolve) => waiting.set(date, () => resolve([{ date }]))),
    buildTeslaCamIndex: async (files) => files[0].date,
    mergeIntoLibrary: (built, date) => { merged.push([built, date]); return true; },
    readsFailed: () => 0,
    setTimeout: () => {}
  });
  const newest = loadDay('2026-12-18');
  const wanted = loadDay('2026-12-02');
  waiting.get('2026-12-18')();
  await newest;
  assert.deepEqual(merged, []);
  assert.ok(covers > 0, 'the cover stays up for the day still loading');
  waiting.get('2026-12-02')();
  await wanted;
  assert.deepEqual(merged, [['2026-12-02', '2026-12-02']]);
  assert.equal(covers, 0);
  // and the other way round: the older load answers last
  merged.length = 0;
  const slow = loadDay('2026-12-18');
  const quick = loadDay('2026-12-02');
  waiting.get('2026-12-02')();
  await quick;
  waiting.get('2026-12-18')();
  await slow;
  assert.deepEqual(merged, [['2026-12-02', '2026-12-02']]);
});

test('deleting a day\'s clips names the day when the folder holds other days too', () => {
  const deletionDay = pick('src/renderer/scripts/core/clipBrowser.js', 'deletionDay');
  const day = '2025-03-01';
  assert.equal(deletionDay({ day, clipType: 'RecentClips' }, '/footage/car/TeslaCam/RecentClips'), day);
  assert.equal(deletionDay({ day, clipType: 'Custom' }, 'C:\\clips\\Honk'), day);
  assert.equal(deletionDay({ day, clipType: 'RecentClips' }, '/footage/car/TeslaCam/RecentClips/2025-03-01'), null);
  assert.equal(deletionDay({ day, eventId: '2025-03-01_08-00-00' }, '/footage/car/TeslaCam/SavedClips/2025-03-01_08-00-00'), null);
  assert.equal(deletionDay({ day, deletion: { allowed: true, path: '/gmc/x' } }, '/gmc/x'), null);
  assert.equal(deletionDay({ day }, null), null);
});

test('a link\'s day: the clip\'s own, the day named, or an event just after midnight', () => {
  const daysToTry = pick('web/electronApiShim.js', 'daysToTry');
  const listed = ['2026-12-31', '2026-12-13', '2026-12-12'];
  const none = () => false;
  const event13 = (d) => d === '2026-12-13';
  assert.deepEqual(daysToTry('2026-12-12', '', listed, none), ['2026-12-12']);
  // a drive from the 12th: its clip after midnight is listed under the 13th
  assert.deepEqual(daysToTry('2026-12-12', '2026-12-13_00-10-00', listed, none), ['2026-12-13', '2026-12-12']);
  // an event of 00:03 began on the 12th
  assert.deepEqual(daysToTry('2026-12-12', '2026-12-12_23-55-00', listed, event13), ['2026-12-12', '2026-12-13']);
  assert.deepEqual(daysToTry('2026-12-12', '', ['2026-12-13'], event13), ['2026-12-13']);
  // a day that is not there does not open one that has nothing to do with it
  assert.deepEqual(daysToTry('2026-12-12', '', ['2026-12-13'], none), []);
  assert.deepEqual(daysToTry('2026-12-30', '', listed, () => true), ['2026-12-31']);
  assert.deepEqual(daysToTry(null, '2026-12-12_10-00-00', listed, none), ['2026-12-12']);
  assert.deepEqual(daysToTry('2026-12-12', '', [], none), []);
});

test('a front clip that does not load: another camera leads the minute', async () => {
  const { planSegment } = await import(pathToFileURL(path.join(root, 'src/renderer/scripts/core/segmentPreload.js')).href);
  const group = { filesByCamera: new Map([['front', 'front.mp4'], ['back', 'back.mp4'], ['left_repeater', 'left.mp4']]) };
  const view = { multiEnabled: true, slots: [{ slot: 'a', camera: 'left_pillar' }, { slot: 'b', camera: 'front' }, { slot: 'c', camera: 'back' }, { slot: 'd', camera: 'left_repeater' }] };
  assert.equal(planSegment(group, view).masterSlot, 'b');
  const bad = new Set(['front.mp4']);
  const plan = planSegment(group, { ...view, isBad: (e) => bad.has(e) });
  assert.equal(plan.masterSlot, 'c');
  assert.equal(plan.targets.find((t) => t.camera === 'front').entry, 'front.mp4', 'its place stays');
  bad.add('back.mp4');
  assert.equal(planSegment(group, { ...view, isBad: (e) => bad.has(e) }).masterSlot, 'd');
  // none left: as before
  assert.equal(planSegment(group, { ...view, isBad: () => true }).masterSlot, 'b');
  // the single view: another camera's file in place of the damaged one
  const one = (isBad) => planSegment(group, { multiEnabled: false, selectedCamera: 'back', isBad }).targets[0].entry;
  assert.equal(one(() => false), 'back.mp4');
  assert.equal(one((e) => e === 'back.mp4'), 'front.mp4');
  assert.equal(one(() => true), 'back.mp4');
});

test('the single view switches camera when its file is damaged, and gives up when all are', () => {
  const files = ['front', 'back'].map((camera) => ({ camera, url: `${camera}.mp4` }));
  const badFiles = new Set();
  const video = { loads: 0, load() { this.loads += 1; } };
  const lead = pick('src/renderer/script.js', 'leadWithAnotherCamera', {
    badFiles, nativeVideo: { master: video, currentSegmentIdx: 3 }, videoUrls: new Map(), videoBySlot: {}, console: { warn() {} }, onMasterLoaded() {},
    mediaSourceKey: (e) => e.camera, segmentVideoUrl: (e) => ({ url: e.url }),
    getSegmentPlan: () => ({ multi: false, targets: [{ slot: 'main', entry: files.find((e) => !badFiles.has(e.camera)) || files[0] }] })
  });
  const plan = { multi: false };
  assert.equal(lead(2, plan, video), false, 'another clip was picked');
  assert.deepEqual([lead(3, plan, video), video.src, video.loads], [true, 'back.mp4', 1]);
  assert.deepEqual([lead(3, plan, video), video.loads], [false, 1]);
});

test('the second pass of the hour repeated when the clocks go back is listed after the first', () => {
  const inRecordedOrder = pick('src/renderer/scripts/core/teslaCamIndex.js', 'inRecordedOrder');
  const g = (at, clockBack) => ({ timestampKey: `2026-11-01_${at}`, ...(clockBack ? { clockBack } : {}) });
  const list = [g('09-00-00', true), g('01-10-30', true), g('01-11-00'), g('00-30-00'), g('01-10-00'), { timestampKey: '2026-11-02_00-01-00' }];
  assert.deepEqual(list.sort(inRecordedOrder).map((x) => x.timestampKey.slice(8)), ['01_00-30-00', '01_01-10-00', '01_01-11-00', '01_01-10-30', '01_09-00-00', '02_00-01-00']);
});

test('accelerator presses are counted on cars that record the pedal as 0-1 and as 0-100', async () => {
  const { groupStoreDataIntoDrives } = await import(pathToFileURL(path.join(root, 'src/renderer/scripts/core/driveGrouper.js')).href);
  const pushes = (accel) => groupStoreDataIntoDrives({ Routes: [{
    File: '2026-11-03/2026-11-03_10-00-00-front.mp4', Points: accel.map((_, i) => [41 + i / 1000, -87]),
    AutopilotStates: accel.map(() => 1), AccelPositions: accel
  }] }).drives[0].accelPushCount;
  assert.equal(pushes([0, 0, 0.2, 0, 0, 0.5, 0, 0]), 2);
  assert.equal(pushes([0, 0, 0.8, 0, 0, 40, 0, 0]), 1, 'a foot resting on the pedal (0.8 %) is no press');
});
