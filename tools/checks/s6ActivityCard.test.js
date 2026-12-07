'use strict';

const { test, before } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { readFileSync } = require('node:fs');

let activityCard;
before(async () => {
  const source = readFileSync(path.resolve(__dirname, '../../examples/ui-packs/sentry-six/web/s6/activityCard.js'));
  ({ activityCard } = await import('data:text/javascript;base64,' + source.toString('base64')));
});

test('idle only when no job runs and nothing is being indexed', () => {
  assert.deepEqual(activityCard([], { running: false }), { busy: false, title: 'Idle', lines: ['Nothing is running right now'] });
});

test('speed indexing alone is running, not idle', () => {
  const c = activityCard([], { running: true, done: 214, total: 18567 });
  assert.equal(c.title, 'Running');
  assert.deepEqual(c.lines, ['Indexing speed data · 214 of 18,567 clips']);
});

test('jobs and indexing are both listed', () => {
  const c = activityCard([{}, {}], { running: true });
  assert.deepEqual(c.lines, ['2 active jobs', 'Indexing speed data']);
});

test('a failed status read counts as not indexing', () => {
  assert.equal(activityCard([{}], {}).lines[0], '1 active job');
  assert.equal(activityCard([], undefined).title, 'Idle');
});

test('a parked conversion shows Paused while a running speed index still shows Running', () => {
  const jobs = [{type: 'conversion', status: 'running'}];
  const paused = job => job.type === 'conversion';
  assert.equal(activityCard(jobs, {}, paused).title, 'Paused');
  const withIndex = activityCard(jobs, {running: true}, paused);
  assert.equal(withIndex.title, 'Running');
  assert.deepEqual(withIndex.lines, ['1 paused job', 'Indexing speed data']);
});
