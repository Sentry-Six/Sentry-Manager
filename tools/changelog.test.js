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


test('published history includes every successful build and both Viewer credits', () => {
  const data = JSON.parse(fs.readFileSync(path.join(__dirname, '../changelog.json')));
  const historical = [32,31,30,28,27,26,25,24,23,22,21,20,19,18,16,14,12,11,9,8,7,6,4,2,1];
  // Valid after a new release is added too. Failed runs in this historical range stay absent.
  assert.deepEqual(data.builds.filter(e => Number.isInteger(e.build) && e.build <= 32).map(e => e.build), historical);
  assert.ok(data.builds.some(e => e.changes.filter(c => /chufleco/i.test(c.text)).length === 2));
  assert.equal(new Set(data.builds.map(e => e.build)).size, data.builds.length);
  for (const e of data.builds) {
    if (e.build !== 'next') assert.match(e.date, /^\d{4}-\d{2}-\d{2}$/);
    assert.ok(e.build && e.title && e.changes.length);
    for (const c of e.changes) assert.ok(['new','improved','fixed','security'].includes(c.type) && c.text.trim());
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

test('the Image workflow carries Build 51 into the new format and stamps next only once', () => {
  const doc = { builds: [{build: 'next', title: 'Update', changes: [{type: 'new', text: 'Hourly playback.'}]}] };
  const release = stamp(doc, source(published(51)), 52, '2026-12-20');
  assert.deepEqual(release.builds.map(e => e.build), [52,51]);
  assert.equal(release.builds[1].changes[0].text, 'Play a full day.');
  assert.deepEqual(stamp(doc, release, 53, '2026-12-21'), release);
  assert.throws(() => stamp(doc, release, 50, '2026-12-21'));
  assert.equal(doc.builds[0].build, 'next');
});

test('Studio displays the installed Manager builds through the existing translated dialog', () => {
  const script = fs.readFileSync(path.join(__dirname, '../src/renderer/scripts/ui/settingsModal.js'), 'utf8');
  const body = script.slice(script.indexOf('function managerVersions('), script.indexOf('function renderFullChangelog('));
  const versions = new Function('t', body + 'return managerVersions;')((key, args) => args ? 'Build ' + args.number : key);
  const entry = { build: 52, date: '2026-12-21', title: 'Footage', changes: [{ type: 'new', text: 'Play one hour.' }] };
  assert.deepEqual(versions([entry]), [{ label: 'Build 52', title: entry.title, date: entry.date,
    changes: [{type: 'feature', description: 'Play one hour.'}] }]);
  assert.match(script, /renderFullChangelog\(managerVersions\(builds\)\)/);
  assert.doesNotMatch(script, /startChangelog/);
});
