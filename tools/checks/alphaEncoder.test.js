require('./webImports');
const { test } = require('node:test');
const assert = require('node:assert/strict');

// The pack shells register pointer listeners when their model imports the API client.
globalThis.document = new EventTarget();

for (const [name, model] of [
  ['Aurora', '../../examples/ui-packs/aurora/web/aurora/conv.js'],
  ['Daylight', '../../examples/ui-packs/daylight/web/dl/convert.js'],
]) {
  test(name + ' counts video clips in full and paged jobs', async () => {
    const { counts } = await import(model);
    const items = [
      { kind:'video', state:'completed', resultCode:'converted' },
      { kind:'video', state:'queued' },
      { kind:'video', state:'processing' },
      { kind:'asset', state:'skipped', relativePath:'event.json' },
      { kind:'asset', state:'completed', relativePath:'thumb.png' },
    ];
    const paged = { items:items.slice(4), itemsTruncated:true, itemCount:305,
      itemStateCounts:{completed:302, queued:1, skipped:1}, videoStateCounts:{completed:1, queued:1, active:1} };
    for (const snap of [{items}, paged]) {
      const c = counts(snap);
      assert.deepEqual([c.total, c.done, c.completed, c.queued, c.working ?? c.inFlight], [3, 1, 1, 1, 1]);
    }
    const zero = counts({state:'completed', counters:{files:0}, items:[{kind:'video',state:'failed'}, ...items.slice(3)]});
    assert.equal(zero.fraction, 0, 'a run with zero conversions does not display 100%');
    assert.equal(counts({state:'encoding',counters:{files:0},items:[{kind:'video',state:'skipped'}]}).fraction, 0);
  });
}

test('manual recovery explains both recorded names and missing evidence', async () => {
  const { recoveryText } = await import('../../web/converterStatus.js');
  const job = {state:'paused', recovery:{action:'manual-intervention'}, recoveryFiles:{
    relativePath:'SavedClips/generated.mp4', backup:'BACKUP-generated.mp4'}};
  assert.match(recoveryText(job), /needs attention.*SavedClips\/generated\.mp4.*BACKUP-generated\.mp4/);
  assert.doesNotMatch(recoveryText({...job, recoveryFiles:{}}), /BACKUP-|undefined|null/);
  assert.match(recoveryText({startupRecovering:true}), /recovering/i);
  assert.equal(recoveryText({state:'paused'}), '');
});

test('a full footage drive explains what happened to the original after reopening the job', async () => {
  const { clipFailureWhy } = await import('../../web/clipFailure.js');
  assert.deepEqual(clipFailureWhy({code:'footage-drive-full'}), {
    plain:'The footage drive is full. The original was kept.', detail:'',
  });
});
