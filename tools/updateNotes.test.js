'use strict';

// Settings > Updates says what a newer build brings before it is installed
// (web/buildLabel.js comingHtml, from /api/updates latest.notes), in every interface.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const load = (rel) => import(pathToFileURL(path.join(__dirname, '..', rel)).href);

const notes = [
  { build: 176, date: '2026-12-06', title: 'Renamed <b>', changes: [{ type: 'fixed', text: 'A & B' }, { type: 'new', text: 'C' }] },
  { build: 175, date: '2026-12-05', title: 'Older', changes: [{ type: 'security', text: 'D' }] },
];

test('the newer builds are listed, escaped, newest first, new before fixed', async () => {
  const { comingHtml } = await load('web/buildLabel.js');
  const html = comingHtml({ updateAvailable: true, latest: { build: 176, notes } }, { details: 'arch' });
  assert.match(html, /^<details class="arch" data-coming><summary>What Builds 175–176 bring/);
  assert.match(html, /\(3 changes\)<\/summary>/);
  assert.ok(html.indexOf('Build 176') < html.indexOf('Build 175'));
  assert.ok(html.indexOf('<b>New:</b> C') < html.indexOf('<b>Fixed:</b> A &amp; B'));
  assert.ok(html.includes('Renamed &lt;b&gt;') && !html.includes('<b>Renamed'));
  const one = comingHtml({ updateAvailable: true, latest: { notes: [notes[0]] } });
  assert.match(one, /^<details data-coming><summary>What Build 176 brings \(2 changes\)/);
});

test('nothing is shown without an update or without notes', async () => {
  const { comingHtml } = await load('web/buildLabel.js');
  assert.equal(comingHtml({ updateAvailable: false, latest: { notes } }), '');
  assert.equal(comingHtml({ updateAvailable: true, latest: { notes: null } }), '');
  assert.equal(comingHtml({ updateAvailable: true, latest: { notes: [{ build: 176, changes: [] }] } }), '');
  assert.equal(comingHtml(null), '');
});

test('every interface shows it in Settings > Updates', () => {
  const files = ['web/app.js', 'examples/ui-packs/sentry/web/s6/pages/settings/forms.js', ...['aurora', 'daylight', 'flux', 'horizon'].map((p) => {
    const dir = path.join(__dirname, '..', 'examples/ui-packs', p, 'web');
    const sub = fs.readdirSync(dir).find((d) => fs.existsSync(path.join(dir, d, 'pages/settings.js')));
    return path.relative(path.join(__dirname, '..'), path.join(dir, sub, 'pages/settings.js'));
  })];
  for (const f of files) assert.match(fs.readFileSync(path.join(__dirname, '..', f), 'utf8'), /comingHtml\(u\b/, f);
});
