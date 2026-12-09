'use strict';

const { test, before } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { readFileSync } = require('node:fs');

let binView;
before(async () => {
  const source = readFileSync(path.resolve(__dirname, '../../examples/ui-packs/sentry-six/web/s6/binView.js'));
  ({ binView } = await import('data:text/javascript;base64,' + source.toString('base64')));
});

test('an empty Recycle Bin shows only its message', () => {
  assert.deepEqual(binView({ count: 0 }), { empty: true, toolbar: false, summary: false, filters: false, noMatch: false });
});

test('items bring the toolbar, summary and filters', () => {
  const v = binView({ count: 3, visible: 3 });
  assert.equal(v.empty, false);
  assert.equal(v.toolbar && v.summary && v.filters, true);
  assert.equal(v.noMatch, false);
});

test('a filter with no matches says so instead of showing nothing', () => {
  assert.equal(binView({ count: 2, visible: 0, reason: 'policy' }).noMatch, true);
  assert.equal(binView({ count: 2, visible: 0, reason: '' }).noMatch, false);
});

test('an action in progress keeps the summary; once done an empty bin is just empty', () => {
  assert.equal(binView({ count: 0, busy: true }).summary, true);
  assert.equal(binView({ count: 0, busy: true }).filters, false);
  assert.equal(binView({ count: 0, busy: false }).empty, true);
});
