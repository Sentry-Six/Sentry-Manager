'use strict';

// web/footageDays.js: drives past midnight, a drive (disk) gone for good and items whose files are
// elsewhere, in the same words in every interface.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const read = (f) => fs.readFileSync(path.join(ROOT, f), 'utf8');
const load = () => import(pathToFileURL(path.join(ROOT, 'web/footageDays.js')).href);
const PACKS = ['aurora/web/aurora', 'daylight/web/dl', 'flux/web/flux', 'horizon/web/hz', 'sentry/web/s6'].map((d) => `examples/ui-packs/${d}`);
const FOOTAGE = ['web/app.js', ...PACKS.map((d) => `${d}/pages/footage.js`)];
const BINS = ['web/app.js', ...PACKS.map((d) => `${d}/pages/bin.js`)];
const size = (n) => `${n} B`;

test('a day is selected without the drive that runs on into the next day', async () => {
  const { ofOneDay, leftText } = await load();
  const a = { id: 'a', day: '2026-11-01', end: '2026-11-01 23:00:00' };
  const b = { id: 'b', day: '2026-11-01', end: '2026-11-02 00:04:00' };
  assert.deepEqual(ofOneDay([a, b, { id: 'c', day: '2026-11-01', end: null }]).list.map((r) => r.id), ['a', 'c']);
  assert.equal(ofOneDay([a, b]).left, 1);
  assert.equal(leftText(0), '');
  assert.match(leftText(1), /^1 recording of that day runs on/);
  assert.match(leftText(2), /^2 recordings of that day run on/);
  for (const f of FOOTAGE) assert.match(read(f), /ofOneDay\(/, f);
});

test('the minutes past midnight are asked about, with their count, and only moved when ticked', async () => {
  const { crossingHtml, movingText, runsOnText } = await load();
  assert.equal(crossingHtml({ recordings: 2 }, false, size), '');
  const crossing = { recordings: 1, minutes: 3, bytes: 12, can: { logs: 9 } };
  const also = crossingHtml({ recordings: 2, can: { logs: 4 }, crossing }, false, size);
  assert.match(also, /Also move the 3 minutes \(12 B\) of that day in 1 drive that runs past midnight/);
  assert.match(also, /9 CAN logs in all/);
  assert.doesNotMatch(also, / checked/);
  assert.match(crossingHtml({ recordings: 0, crossing }, true, size), / checked> Move the 3 minutes/);
  assert.equal(movingText({ recordings: 2, bytes: 5 }, size), '2 recordings (5 B)');
  assert.equal(movingText({ recordings: 0, bytes: 0, crossing }, size), '3 minutes (12 B) of 1 drive past midnight');
  // what stays is said too, without the drives the box is about
  assert.equal(runsOnText({ continuing: 1 }), ' 1 recording that runs on into the next day stays.');
  assert.equal(runsOnText({ continuing: 1, crossing }), '');
  assert.equal(runsOnText({ continuing: 3, crossing: { ...crossing, staying: 2 } }), ' 2 recordings that run on into the next day stay.');
  assert.equal(runsOnText({}), '');
  for (const f of FOOTAGE) {
    assert.match(read(f), /crossingHtml\(/, f);
    assert.match(read(f), /runsOnText\(/, f);
    assert.match(read(f), /crossing: (true|'only')/, f);
  }
});

test('every interface has the Protected filter, for the days too, and the gone-drive button', async () => {
  const { driveGone, protectedOptions } = await load();
  assert.equal(driveGone('The drive mounted at TeslaCam is not mounted. If it is unplugged'), true);
  assert.equal(driveGone('The share does not answer'), false);
  assert.equal(driveGone(null), false);
  assert.match(protectedOptions('nostar'), /value="nostar" selected/);
  for (const f of FOOTAGE) {
    assert.match(read(f), /sayDriveGone\(/, f);
    assert.match(read(f), /protected: |set\('protected'/, f);
  }
  // the words the server says it with
  assert.match(read('lean/src/app.rs'), /is not mounted\. If it is unplugged/);
});

test('an item whose files are elsewhere can come off the list, only after a question', async () => {
  const { filesElsewhere, offTheList, movedWhen } = await load();
  const words = /"(This item's files are not in[^"]*)"/.exec(read('lean/src/footage/bin.rs'))[1].replace('{vehicle}', 'Car');
  assert.equal(filesElsewhere(new Error(words)), true);
  assert.equal(filesElsewhere(new Error('This item is still being moved to the Recycle Bin.')), false);
  const sent = [];
  const api = async (url, o) => { sent.push([url, o.body]); };
  assert.equal(await offTheList('x', 'x', api, async () => false), false);
  assert.deepEqual(sent, []);
  assert.equal(await offTheList('x', 'x', api, async () => true), true);
  assert.deepEqual(sent, [['/api/bin/x/delete', { confirm: true, listOnly: true }]]);
  assert.equal(movedWhen({ trashedAt: 5 }, String), '5');
  assert.match(movedWhen({ trashedAt: 5, dateWrong: true }, String), /unknown date/);
  for (const f of BINS) assert.match(read(f), /offTheList\(/, f);
});

test('the size of All days is the server\'s sum', () => {
  for (const d of ['flux/web/flux', 'horizon/web/hz']) assert.match(read(`examples/ui-packs/${d}/pages/footage.js`), /sum: '1'/, d);
});

test('Undo puts back the very bin items the move made, and says what stayed', async () => {
  const { undoMove } = await load();
  const recs = [{ id: 'a', category: 'Recent', start: '2026-11-01 08:00:00' }, { id: 'b', category: 'Sentry', start: '2026-11-01 09:00:00' }, { id: 'c', category: 'Saved', start: null }];
  const items = [
    { id: 'old', label: 'Recent 2026-11-01 08:00:00', trashedAt: 1 }, { id: 'new', label: 'Recent 2026-11-01 08:00:00', trashedAt: 9 },
    { id: 'ev', label: 'Sentry 2026-11-01 09:00:00', trashedAt: 9 }, { id: 'kept', label: 'Saved', trashedAt: 9 }
  ];
  const asked = [];
  const server = (restore) => async (url, o) => {
    if (!o) return { items };
    const id = url.split('/')[3];
    asked.push(id);
    return restore(id);
  };
  assert.deepEqual(await undoMove('car', recs, ['new', 'ev'], server(() => ({ restored: 2 }))), { ok: true, text: 'Put back where it was.' });
  assert.deepEqual(asked.splice(0).sort(), ['ev', 'new'], 'not the older one, not the one that did not move');
  const part = await undoMove('car', recs, ['new', 'ev'], server((id) => {
    if (id === 'ev') throw new Error('the share is away');
    return { restored: 2, conflicts: 1, protected: true };
  }));
  assert.equal(part.ok, false);
  assert.match(part.text, /^Put back 2 files\. 1 file could not be, because .*1 recording could not be restored: the share is away\. The rest is still in the Recycle Bin\. What came back is protected now/);
  asked.length = 0;
  // two of one name moved one after the other: the one asked for, not the newest
  await undoMove('car', recs, ['new2'], async (url, o) => (o ? (asked.push(url.split('/')[3]), { restored: 1 }) : { items: [...items, { ...items[1], id: 'new2', trashedAt: 8 }] }));
  assert.deepEqual(asked, ['new2']);
  // it is gone from the bin: an older one of its name stays there
  asked.length = 0;
  assert.match((await undoMove('car', recs, ['gone'], server(() => ({ restored: 1 })))).text, /not in the Recycle Bin any more/);
  assert.deepEqual(asked, []);
  assert.match((await undoMove('car', recs, ['a'], async () => ({ items: [] }))).text, /not in the Recycle Bin any more/);
  assert.match((await undoMove('car', recs, ['a'], async () => { throw new Error('no answer'); })).text, /no answer\. It is still in the Recycle Bin/);
  assert.equal(await undoMove('car', recs, ['a'], async () => { throw Object.assign(new Error('x'), { status: 401 }); }), null);
  assert.equal(await undoMove('car', recs, ['a'], async () => { throw new Error('Signed out'); }), null, 'the classic pages\' words for it');
  assert.match((await undoMove('car', recs, ['a'], async () => { throw new Error('No answer.'); })).text, /: No answer\. It is/);
  // one of the two was deleted for good meanwhile
  assert.deepEqual(await undoMove('car', recs, ['new', 'ev'], async (url, o) => (o ? { restored: 2 } : { items: items.slice(0, 2) })), { ok: false, text: 'Put back 2 files. 1 recording was not in the Recycle Bin any more.' });
});
