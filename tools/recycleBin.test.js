'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');

const model = () => import('../examples/ui-packs/sentry/web/s6/bin.js');

test('held recordings never show a permanent deletion date', async () => {
  const { expiresIn } = await model();
  assert.equal(expiresIn({ held: true, trashedAt: 100 }, { enabled: true, binDays: 1 }, 100), null);
});

test('manual cleanup with expiry configured is described even when scheduling is off', async () => {
  const { binNote } = await model();
  assert.match(binNote({ enabled: false, binDays: 3 }), /3 days/);
  assert.match(binNote({ enabled: false, binDays: 3 }), /run/i);
});

test('the Bin explains which actions need an administrator', async () => {
  const { binNote } = await model();
  for (const policy of [{}, { enabled: true, binDays: 7 }]) {
    assert.match(binNote(policy), /administrator/);
    assert.doesNotMatch(binNote(policy), /you can restore/i);
  }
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
  for (const [pack,folder] of Object.entries({aurora:'aurora',daylight:'dl',flux:'flux',horizon:'hz','sentry':'s6'})) {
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

test('the split receipt puts just the selected item back in one action and keeps a failed restore retryable', async t => {
  const { showMove } = await import('../web/binResults.js');
  const elements = [];
  const createElement = tag => {
    const element = {
      tag, children: [], append(...nodes) { this.children.push(...nodes); },
      setAttribute(name, value) { this[name] = value; }, showModal() {},
    };
    elements.push(element);
    return element;
  };
  globalThis.document = { createElement, body: createElement('body') };
  t.after(() => { delete globalThis.document; });
  const requests = [];
  t.mock.method(globalThis, 'fetch', async (url, options) => {
    requests.push([url, options]);
    if (requests.length === 1) return Response.json({ error: 'Folder is busy' }, { status: 409 });
    if (requests.length === 2) return Response.json({});
    return Response.json({ restored: 1, remaining: 0 });
  });
  const split = itemId => ({ itemId, locations: { footage: 7, bin: 1 }, message: '7 in Footage, 1 in the Recycle Bin.' });
  showMove({ partial: [split('first'), split('second item')] });
  const buttons = elements.filter(e => e.tag === 'button' && /put back in footage/i.test(e.textContent));
  assert.equal(buttons.length, 2);
  assert.equal(requests.length, 0);
  await buttons[1].onclick();
  assert.ok(elements.some(e => /Folder is busy/.test(e.textContent)));
  assert.equal(buttons[1].disabled, false);
  await buttons[1].onclick();
  assert.equal(buttons[1].disabled, false, 'an unconfirmed response must keep the bin item reachable');
  assert.ok(elements.some(e => /could not confirm/i.test(e.textContent)));
  await buttons[1].onclick();
  assert.ok(elements.some(e => /Restored 1 file, 0 remaining/.test(e.textContent)));
  assert.ok(buttons[1].disabled || buttons[1].hidden);
  assert.equal(requests.length, 3);
  for (const [url, options] of requests) {
    assert.equal(url, '/api/bin/second%20item/restore');
    assert.equal(options.method, 'POST');
    assert.equal(options.headers['X-Requested-With'], 'sentry-six-manager');
    assert.deepEqual(JSON.parse(options.body), {});
  }
});
