'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');

const model = () => import('../examples/ui-packs/sentry-six/web/s6/bin.js');

test('held recordings never show a permanent deletion date', async () => {
  const { expiresIn } = await model();
  assert.equal(expiresIn({ held: true, trashedAt: 100 }, { enabled: true, binDays: 1 }, 100), null);
});

test('manual cleanup with expiry configured is described even when scheduling is off', async () => {
  const { binNote } = await model();
  assert.match(binNote({ enabled: false, binDays: 3 }), /3 days/);
  assert.match(binNote({ enabled: false, binDays: 3 }), /run/i);
});

test('a mixed restore reports file counts and the specific access failure', async () => {
  const { restoreResult } = await import('../web/binResults.js');
  const result = restoreResult([{ restored: 2, remaining: 1, failed: 1, accessErrors: 1, error: 'EACCES in event folder' }]);
  assert.match(result.text, /2 files/);
  assert.match(result.text, /1 remaining/);
  assert.match(result.text, /access/i);
  assert.match(result.text, /EACCES in event folder/);
});

test('footage and bin screens account for expiry in every interface', () => {
  const fs = require('node:fs');
  const path = require('node:path');
  const root = path.join(__dirname, '..');
  const pages = ['web/app.js'];
  for (const [pack,folder] of Object.entries({aurora:'aurora',daylight:'dl',flux:'flux',horizon:'hz','sentry-six':'s6'})) {
    for (const name of ['bin','footage']) pages.push(`examples/ui-packs/${pack}/web/${folder}/pages/${name}.js`);
  }
  for (const page of pages) {
    const source = fs.readFileSync(path.join(root,page),'utf8');
    assert.doesNotMatch(source,/nothing is deleted (?:for good )?until you empty|restore (?:it )?(?:from the Bin )?any time|waits? here until you restore|from there until you empty/i,page);
  }
});

test('watch-only bin renders suppress destructive controls on each draw', async () => {
  const { readOnlyBin } = await import('../web/binResults.js');
  const button = { hidden: false, disabled: false };
  readOnlyBin({ querySelectorAll: () => [button] });
  assert.equal(button.hidden, true);
  assert.equal(button.disabled, true);
});

test('a permanent delete reports how each removed file was verified', async () => {
  const { deleteVerification } = await import('../web/binResults.js');
  assert.match(deleteVerification([{ verification: { metadata: 2, sha256: 0 } }]), /2 files? (?:by|using) metadata/i);
  const mixed = deleteVerification([{ verification: { metadata: 0, sha256: 1 } }, { verification: { metadata: 1, sha256: 0 } }]);
  assert.match(mixed, /1 file (?:by|using) metadata/i);
  assert.match(mixed, /1 file (?:by|using) SHA-256/i);
  assert.equal(deleteVerification([]), '');
});

test('delete and empty explain when an open reader releases file space', async () => {
  const { deleteVerification, emptyResult } = await import('../web/binResults.js');
  const receipt = { bytes: 24, verification: { metadata: 1, sha256: 0 }, readerHeld: 1 };
  assert.match(deleteVerification([{}, receipt]), /space.*when.*reader.*close/i);
  assert.match(emptyResult({ ...receipt, deleted: 1, failed: 0, remaining: 0 }, String), /space.*when.*reader.*close/i);
  assert.doesNotMatch(deleteVerification([{ ...receipt, readerHeld: 0 }]), /reader/i);
});
