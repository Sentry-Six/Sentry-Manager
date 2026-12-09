'use strict';

const { test, before } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { readFileSync } = require('node:fs');

let folderCheckText;
before(async () => {
  const source = readFileSync(path.resolve(__dirname, '../../examples/ui-packs/sentry-six/web/s6/encoderModel.js'));
  ({ folderCheckText } = await import('data:text/javascript;base64,' + source.toString('base64')));
});

test('a quick check shows no timer', () => {
  assert.equal(folderCheckText(0), 'Checking the footage folders…');
  assert.equal(folderCheckText(2.9), 'Checking the footage folders…');
});

test('a slower check counts the seconds', () => {
  assert.equal(folderCheckText(12.4), 'Checking the footage folders… 12 s');
});

test('a long check says why and what happens next', () => {
  const t = folderCheckText(125);
  assert.match(t, /^Checking the footage folders… 2 min 5 s\./);
  assert.match(t, /network share/);
  assert.match(t, /button turns on when it finishes/);
});

test('bad input never shows a negative or NaN time', () => {
  assert.equal(folderCheckText(-5), 'Checking the footage folders…');
  assert.equal(folderCheckText(undefined), 'Checking the footage folders…');
});
