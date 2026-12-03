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
