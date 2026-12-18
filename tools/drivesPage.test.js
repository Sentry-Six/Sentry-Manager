'use strict';
// The Drives page (web/drives.js): what it says of drives without a distance and of drives from two sources.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');
const asUrl = (text) => `data:text/javascript;base64,${Buffer.from(text).toString('base64')}`;
const load = () => {
  const duration = asUrl(fs.readFileSync(path.join(root, 'web/duration.js'), 'utf8'));
  const page = fs.readFileSync(path.join(root, 'web/drives.js'), 'utf8').replace("'/web/duration.js'", `'${duration}'`).replace("import '/web/units.js';", '');
  return import(asUrl(page));
};

/** The page's HTML once it has the API's answer. */
async function html(answer) {
  globalThis.SentryUnits = { metric: () => false, set() {} };
  globalThis.document = { getElementById: () => ({}) };
  globalThis.fetch = async () => ({ ok: true, json: async () => ({ more: false, next: null, driveData: null, reading: false, scanning: false, indexing: false, ...answer }) });
  const { createDrivesPage } = await load();
  const box = { innerHTML: '', addEventListener() {} };
  const page = createDrivesPage({ innerHTML: '', firstChild: box }, { vehicleId: 'v1' });
  for (let i = 0; i < 50 && (!box.innerHTML || box.innerHTML.includes('Loading…')); i += 1) await new Promise((r) => { setImmediate(r); });
  page.destroy();
  return box.innerHTML;
}
const drive = (h, more) => ({ id: `2026-03-01_${h}-00-00`, date: '2026-03-01', start: `2026-03-01 ${h}:00:00`, end: `2026-03-01 ${h}:10:00`, seconds: 600, distance: null, from: null, to: null, open: { clip: `2026-03-01_${h}-00-00` }, ...more });

test('clips without driving data are not said to be unread', async () => {
  const none = await html({ source: 'clips', drives: [drive('08', { noData: true })] });
  assert.match(none, /no driving data/);
  assert.doesNotMatch(none, /not read yet/);
  const unread = await html({ source: 'clips', drives: [drive('08')] });
  assert.match(unread, /distance not read yet/);
  assert.doesNotMatch(unread, /no driving data/);
});

test('trips since Sentry USB\'s drive data are said to be from the clips', async () => {
  const usb = drive('08', { distance: 5000, autopilot: null, tags: [], route: [] });
  const both = await html({ source: 'sentry-usb', drives: [drive('12', { distance: 900, source: 'clips' }), usb] });
  assert.match(both, /Trips since its last drive are from your clips/);
  assert.equal((both.match(/class="sv-drive"/g) || []).length, 2);
  assert.doesNotMatch(await html({ source: 'sentry-usb', drives: [usb] }), /from your clips/);
});
