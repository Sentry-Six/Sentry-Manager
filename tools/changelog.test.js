'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const entry = (version, build) => ({
  version, build, date: '2026-11-29', title: 'Clip playback',
  changes: [{ type: 'feature', description: 'Play a full day.' }]
});
const source = (...versions) => ({ versions });
const published = build => entry(String(build), build);
const stamp = (...args) => require('./stampChangelog.js').stamp(...args);
const model = () => import('../web/changelog.js');

test('published history includes every successful build and both Viewer credits', () => {
  const data = JSON.parse(fs.readFileSync(path.join(__dirname, '../changelog.json')));
  const historical = [32,31,30,28,27,26,25,24,23,22,21,20,19,18,16,14,12,11,9,8,7,6,4,2,1];
  // Valid after a new release is added too. Failed runs in this historical range stay absent.
  assert.deepEqual(data.versions.filter(e => Number.isInteger(e.build) && e.build <= 32).map(e => e.build), historical);
  assert.ok(data.versions.some(e => e.changes.filter(c => /chufleco/i.test(c.description)).length === 2));
  assert.equal(new Set(data.versions.map(e => e.version)).size, data.versions.length);
  for (const e of data.versions) {
    assert.match(e.date, /^\d{4}-\d{2}-\d{2}$/);
    assert.ok(e.version && e.title && e.changes.length);
    for (const c of e.changes) assert.ok(['feature','improvement','fix'].includes(c.type) && c.description.trim());
  }
});

test('first publication stamps the actual run and UTC date, retaining gaps and existing entries', () => {
  const draft = source(entry('winter', 'next'), published(28));
  const first = stamp(draft, source(), 33, '2026-11-30');
  assert.deepEqual(first.versions, [{ ...draft.versions[0], build: 33, date: '2026-11-30' }, published(28)]);
  assert.equal(draft.versions[0].build, 'next');
  assert.deepEqual(stamp(draft, first, 35, '2026-12-01'), first);
  assert.deepEqual(stamp(first, first, 36, '2026-12-02'), first);
  const later = stamp(source(entry('spring', 'next'), published(28)), first, 38, '2027-03-01');
  assert.deepEqual(later.versions.map(e => e.build), [38,33,28]);
  assert.deepEqual(later.versions[1], first.versions[0]);
});

test('stamping refuses misplaced drafts, duplicate IDs or numbers and backwards publication', () => {
  const { stamp } = require('./stampChangelog.js');
  const old = published(29);
  for (const versions of [[old, entry('future','next')], [old, old], [old, entry('other',29)], [old,published(32)]]) {
    assert.throws(() => stamp(source(...versions), source(), 35, '2026-11-30'));
  }
  assert.throws(() => stamp(source(entry('new','next')), source(published(36)), 35, '2026-11-30'));
});

test('the stamping CLI uses the published OCI config and leaves the file intact on bad registry data', t => {
  const { spawnSync } = require('node:child_process');
  const dir = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'manager-notes-'));
  t.after(() => fs.rmSync(dir, {recursive:true, force:true}));
  const file = path.join(dir, 'changelog.json');
  const config = path.join(dir, 'config.json');
  const draft = source(entry('winter','next'), published(28));
  const previous = stamp(draft, source(), 33, '2026-11-30');
  const cli = label => {
    fs.writeFileSync(config, JSON.stringify({config:{Labels:{'io.sentry-six.changelog':label, 'org.opencontainers.image.version':'build-33'}}}));
    return spawnSync(process.execPath, [require.resolve('./stampChangelog.js'),file,config,'35','2026-12-01'], {encoding:'utf8'});
  };
  fs.writeFileSync(file, JSON.stringify(draft));
  assert.notEqual(cli('{invalid').status, 0);
  assert.deepEqual(JSON.parse(fs.readFileSync(file)), draft);
  const run = cli(JSON.stringify(previous));
  assert.equal(run.status, 0, run.stderr);
  assert.deepEqual(JSON.parse(fs.readFileSync(file)), previous);
});

test('history sorts by numeric build and only includes published, unseen builds through the installed one', async () => {
  const { history, between } = await model();
  const local = [published(7), published(12), entry('future','next')];
  const remote = [published(19), published(14), published(7)];
  const all = history(local, remote);
  assert.deepEqual(all.map(e => e.build), [19,14,12,7]);
  assert.deepEqual(between(all, 7, 14).map(e => e.build), [14,12]);
  assert.deepEqual(between(all, 14, 14), []);
  assert.deepEqual(history(local, null).map(e => e.build), [12,7]);
});

test('first visit, reload, rollback, an empty update and a skipped build share one browser high-water mark', async () => {
  const { recordVisit } = await model();
  const bag = new Map();
  const storage = {getItem: k => bag.get(k) ?? null, setItem: (k,v) => bag.set(k,v)};
  const entries = [published(19), published(14), published(12), published(7)];
  const visit = n => recordVisit(storage, n, entries).map(e => e.build);
  assert.deepEqual(visit(null), []);
  assert.equal(bag.size, 0);
  assert.deepEqual(visit(7), []);
  assert.deepEqual(visit(7), []);
  assert.deepEqual(visit(10), []);
  assert.deepEqual(visit(16), [14,12]);
  assert.deepEqual(visit(7), []);
  assert.deepEqual(visit(16), []);
  assert.deepEqual(visit(19), [19]);
  assert.deepEqual(recordVisit({getItem() {throw Error('storage unavailable');}}, 19, entries), []);
});

test('badges have a fixed vocabulary and every field from a release is rendered as text', async () => {
  const { renderEntries } = await model();
  const hostile = '<img src=x onerror=x>&"';
  const e = entry(hostile, 7);
  e.title = hostile;
  e.changes = ['feature','improvement','fix','constructor',hostile].map(type => ({type, description: hostile}));
  const html = renderEntries([e]);
  for (const glyph of ['✦','↑','✓','•']) assert.ok(html.includes(glyph));
  assert.ok(!html.includes('<img') && !html.includes('class="constructor"'));
  assert.equal(html.split('&lt;img').length - 1, 6);
});

test('unavailable or incompatible servers hide the entry without raising a UI error', async () => {
  const { readChangelog } = await model();
  for (const get of [async () => {throw Error('offline');}, async () => ({ok:false}), async () => ({ok:true,json: async () => ({})})])
    assert.equal(await readChangelog(get), null);
  const data = {build: 7, versions:[published(7)], newer:[]};
  assert.deepEqual(await readChangelog(async () => ({ok:true,json: async () => data})), data);
});
