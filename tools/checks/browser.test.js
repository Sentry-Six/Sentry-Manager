'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { countProblems } = require('./browser');

test('a passing interface cannot clear another interface’s failure', async () => {
  const failed = await countProblems(['sentry', 'horizon'], async (name) => name === 'sentry' ? 1 : 0);
  assert.equal(failed, 1);
});

test('both browser workers contribute all their problems', async () => {
  const failed = await countProblems(['sentry', 'original', 'flux'], async (name) => name === 'original' ? 2 : 1);
  assert.equal(failed, 4);
});
