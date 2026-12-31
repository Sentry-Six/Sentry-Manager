'use strict';

// The built-in Viewer (src/renderer): a clip the car named late shows the time it was recorded,
// export marks stay on the frame they were set on, an event without camera clips is not offered to
// play (web/app.js, the Sentry pack) nor opened first, and a clip opened paused skips empty pictures.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');
const read = (p) => fs.readFileSync(path.join(root, p), 'utf8').replace(/\r\n/g, '\n');
const SCRIPT = 'src/renderer/script.js';
const EXPORT = 'src/renderer/scripts/features/exportVideo.js';

// functions of a page script as text (those need a page to load whole)
function source(file, ...names) {
  return names.map((name) => {
    const found = new RegExp(`^( *)(?:export )?((?:async )?function ${name}\\([\\s\\S]*?\\n)\\1\\}\\n`, 'm').exec(read(file));
    assert.ok(found, `${name} in ${file}`);
    return `${found[2]}}\n`;
  }).join('');
}
const run = (text, scope) => new Function(...Object.keys(scope), text)(...Object.values(scope));

test('the running clock of a clip named late shows when it was recorded, also over midnight', () => {
  const el = { textContent: '' };
  const update = run(`${source('src/renderer/scripts/ui/timeDisplay.js', 'formatTimeWithPreference', 'updateRecordingTime')}return updateRecordingTime;`, {
    document: { getElementById: (id) => (id === 'recordingTimeText' ? el : null) }, window: { _timeFormat: '24h' }, console
  });
  const at = (key, second, lateS) => {
    const group = { filesByCamera: new Map([['front', { file: { name: `${key}-front.mp4` } }]]), ...(lateS ? { lateS } : {}) };
    update({ collection: { groups: [group] }, segIdx: 0, videoCurrentTime: second });
    return el.textContent;
  };
  assert.equal(at('2026-11-10_13-00-51', 4.7), '13:00:55');
  assert.equal(at('2026-11-10_13-00-51', 4.7, 25), '13:00:30');
  assert.equal(at('2026-11-11_00-00-10', 5, 30), '23:59:45');
  assert.equal(at('2026-11-10_23-59-50', 20), '00:00:10');
});

test('how late a clip is named goes from the folder\'s list to the clocks, the Export panel and the resume spot', () => {
  const src = read(SCRIPT);
  assert.equal(src.split('lateS: entry.lateS').length - 1, 2);
  assert.match(read('src/renderer/scripts/core/teslaCamIndex.js'), /\.\.\.\(file\.lateS \? \{ lateS: file\.lateS \} : \{\}\)/);
  assert.match(src, /timeAfter\(src, localSec, state\.collection\.active\.groups\?\.\[segIdx\]\?\.lateS\)/);
  assert.match(src, /clockBack: g\.clockBack,\n\s*lateS: g\.lateS,\n\s*cat: CLIP_KIND/);
  assert.match(src, /second: m\.currentTime \|\| 0, \.\.\.\(g\.lateS \? \{ lateS: g\.lateS \} : \{\}\)/);
  // (the Moments list, drawn again once the day is loaded)
  assert.match(read('web/electronApiShim.js'), /lateOf: \(clip\) => window\.sentryViewer\?\.lateOf\?\.\(clip\)/);
  assert.match(source(SCRIPT, 'mergeIntoLibrary'), /new Event\('clipsLoaded'\)/);
  const start = run(`${source('src/renderer/scripts/core/clipBrowser.js', 'parseTimestampKeyToEpochMs', 'groupStartMs')}return groupStartMs;`, {});
  const g = { timestampKey: '2026-11-10_13-00-51' };
  assert.equal(start(g) - start({ ...g, lateS: 25 }), 25000);
  assert.deepEqual([start(undefined), start({ timestampKey: 'x' })], [null, null]);
});

/** The export marks over a timeline: 12:59:21 (59 s), 13:00:51 (60 s, named late), 13:01:26 (60 s). */
function marks() {
  const page = {
    exportState: { startMarkerPct: null, endMarkerPct: null, startMark: null, endMark: null },
    state: { collection: { active: null } },
    nv: { currentSegmentIdx: 0, master: { currentTime: 0 } },
    bar: { value: 0 }
  };
  page.show = (clips) => {
    page.state.collection.active = { groups: clips.map(([id]) => ({ id, timestampKey: id })) };
    page.nv.segmentDurations = clips.map(([, len]) => len);
    page.nv.cumulativeStarts = [0];
    for (const [, len] of clips) page.nv.cumulativeStarts.push(page.nv.cumulativeStarts.at(-1) + len);
  };
  Object.assign(page, run(`${source(EXPORT, 'markNow', 'markAtPct', 'markToSec', 'placeExportMarks', 'setExportMarker', 'clearExportMarkers')}
    return { markAtPct, markToSec, placeExportMarks, setExportMarker, clearExportMarkers };`, {
    exportState: page.exportState, getState: () => page.state, getNativeVideo: () => page.nv, getProgressBar: () => page.bar,
    notify() {}, t: (k) => k, updateExportMarkers() {}, updateExportButtonState() {}
  }));
  page.mark = (type, index, second) => {
    page.nv.currentSegmentIdx = index;
    page.nv.master.currentTime = second;
    page.bar.value = ((page.nv.cumulativeStarts[index] + second) / page.nv.cumulativeStarts.at(-1)) * 100;
    page.setExportMarker(type);
  };
  return page;
}
const DAY = [['2026-11-10_12-59-21', 59], ['2026-11-10_13-00-51', 60], ['2026-11-10_13-01-26', 60]];

test('an export mark is the frame it was set on, also where two clips\' names overlap', () => {
  const p = marks();
  p.show(DAY);
  p.mark('start', 1, 10);
  // (by its name's time, 13:01:30, this would be second 39 of the clip before)
  p.mark('end', 2, 4);
  assert.deepEqual(p.exportState.endMark, { clip: DAY[2][0], second: 4 });
  assert.deepEqual([p.markToSec(p.exportState.startMark), p.markToSec(p.exportState.endMark)], [69, 123]);
  // the lengths get known: the marks stay with their frames
  p.show([DAY[0], [DAY[1][0], 55], DAY[2]]);
  p.placeExportMarks();
  assert.equal(p.markToSec(p.exportState.endMark), 118);
  assert.ok(Math.abs(p.exportState.endMarkerPct - (118 / 174) * 100) < 1e-9);
  // dragged: the frame under the marker
  assert.deepEqual(p.markAtPct(100), { clip: DAY[2][0], second: 60 });
  assert.deepEqual(p.markAtPct(0), { clip: DAY[0][0], second: 0 });
  assert.equal(p.markToSec({ clip: DAY[1][0], second: 58 }), 59 + 55, 'not past the end of its clip');
});

test('another hour or day: the marks move to their frames, or are cleared', () => {
  const p = marks();
  p.show(DAY);
  p.mark('start', 1, 10);
  p.mark('end', 2, 4);
  p.show(DAY.slice(1));
  p.placeExportMarks();
  assert.deepEqual([p.markToSec(p.exportState.startMark), p.markToSec(p.exportState.endMark)], [10, 64]);
  assert.ok(Math.abs(p.exportState.startMarkerPct - (10 / 120) * 100) < 1e-9);
  // the same minutes from an event's folder
  p.show(DAY.slice(1).map(([id, len]) => [`SentryClips/e/${id}`, len]));
  p.placeExportMarks();
  assert.deepEqual([p.markToSec(p.exportState.startMark), p.markToSec(p.exportState.endMark)], [10, 64]);
  p.show(DAY.slice(0, 2)); // (the clip of the end is not in it)
  p.placeExportMarks();
  assert.deepEqual(p.exportState, { startMarkerPct: null, endMarkerPct: null, startMark: null, endMark: null });
  // no marks: nothing to do
  p.placeExportMarks();
  assert.match(read(SCRIPT), /webExport\?\.reset\(\);\n\s*\/\/ the timeline's own markers[^\n]*\n\s*placeExportMarks\(\);/);
  for (const f of [SCRIPT, EXPORT, 'src/renderer/scripts/ui/advancedEditor/exportBridge.js']) assert.doesNotMatch(read(f), /WallMs|WallClock|wallMsTo/, f);
});

test('a newest day with only an event without camera clips: the day before opens instead', async () => {
  const told = [];
  const merged = [];
  const dayFilter = { value: '' };
  const days = { '2026-12-18': [], '2026-12-17': [{ id: 'a' }], '2026-12-16': [{ id: 'b' }] };
  const structure = { root: { name: 'TeslaCam' }, dateHandles: new Map(Object.keys(days).map((d) => [d, {}])) };
  const { openFirstDay } = run(`${source(SCRIPT, 'openFirstDay', 'loadDateContentElectron')}return { openFirstDay };`, {
    dayFilter, folderStructure: structure, dayLoadSeq: 0, dayLoading: 0,
    updateDayFilterMarker() {}, showLoading() {}, hideLoading() {}, readsFailed: () => 0, updateExportButtonState() {}, setTimeout() {},
    gatherFilesForDateElectron: async (date) => [{ date }],
    buildTeslaCamIndex: async ([f]) => ({ groups: days[f.date] }),
    mergeIntoLibrary: (built, date) => { merged.push(date); return true; },
    reportIgnoredDashcamFiles() {}, formatDateDisplay: String, t: (k, x) => `${k.split('.').pop()} ${x?.date || ''}`, notify: (text) => told.push(text)
  });
  await openFirstDay(Object.keys(days), structure);
  assert.deepEqual([merged, dayFilter.value, told], [['2026-12-18', '2026-12-17'], '2026-12-17', ['loadedFilesForDate 2026-12-17']]);
  // the day a link names: that one only, and it says so
  told.length = 0;
  await openFirstDay(['2026-12-18'], structure);
  assert.deepEqual([dayFilter.value, told], ['2026-12-18', ['noClipsFoundForDate 2026-12-18']]);
});

test('Footage: an event without camera clips has no Play, and says why', () => {
  const rec = { id: 'r1', category: 'Saved', start: '2026-12-18 08:00:00', end: '2026-12-18 08:00:00', day: '2026-12-18', folder: 'x', fileCount: 2, bytes: 5, minutes: 0, cameras: [] };
  const original = run(`${source('web/app.js', 'recCard')}return recCard;`, {
    state: { footage: { selected: new Set(), expanded: new Set() } }, esc: String, clockText: String, bytes: String, plural: (n, w) => `${n} ${w}`,
    placeText: () => '', recEncodedChip: () => '', filesList: () => '', CAN_TAG_TITLE: ''
  });
  const sentry = run(`${source('examples/ui-packs/sentry/web/s6/pages/footage.js', 'recording')}return recording;`, {
    f: { selecting: false, selection: new Set() }, state: { h24: true }, base: '/api/vehicles/v', esc: String, icon: () => '', size: String,
    timeLabel: String, timeRange: String, duration: (m) => `${m} min`
  });
  for (const [draw, play] of [[(r) => original({ id: 'v' }, r), 'data-play>'], [sentry, 'data-play-rec=']]) {
    const none = draw({ ...rec, clipCount: 0 });
    assert.ok(!none.includes(play) && none.includes('No camera clips'), none);
    // with clips, or from a server that does not count them, it is offered
    for (const more of [{ clipCount: 3 }, {}]) {
      const html = draw({ ...rec, ...more });
      assert.ok(html.includes(play) && !html.includes('No camera clips'), html);
    }
  }
  assert.match(read('web/app.js'), /if \(playIt\) playIt\.onclick = /);
});

test('a clip opened without playing is moved past its empty pictures (web/camSync.js)', () => {
  const src = read(SCRIPT);
  assert.match(src, /if \(go\) setTimeout\([^\n]+\n\s*else skipEmptyStart\(opened\);/);
  const skip = source(SCRIPT, 'skipEmptyStart');
  assert.match(skip, /\[nativeVideo\.master, \.\.\.scrubVideos\(\)\]/);
  assert.ok(skip.indexOf('await readyTogether(videos)') < skip.indexOf('await skipEmpty(videos, { alive })'));
});
