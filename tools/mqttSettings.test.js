'use strict';

// Settings → Home Assistant (web/mqttSettings.js): the same panel in every interface, admins
// only, with the connection's state in plain words.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const load = (rel) => import(pathToFileURL(path.join(ROOT, rel)).href);
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8');

test('the connection state reads in plain words', async () => {
  const { stateText } = await load('web/mqttSettings.js');
  assert.deepEqual(stateText({ state: 'off' }, true), ['', 'Off.']);
  assert.deepEqual(stateText({ state: 'connected' }, false), ['', 'Off.'], 'turned off wins');
  assert.deepEqual(stateText({ state: 'connected', entities: 1, devices: 1 }, true), ['ok', 'Connected: 1 entity on 1 device in Home Assistant.']);
  assert.deepEqual(stateText({ state: 'connected', entities: 40, devices: 3 }, true), ['ok', 'Connected: 40 entities on 3 devices in Home Assistant.']);
  assert.equal(stateText({ state: 'error', error: 'the broker refused the user name or password' }, true)[1], 'Not connected: the broker refused the user name or password. Trying again by itself.');
  assert.equal(stateText({ state: 'connecting' }, true)[0], 'wait');
});

test('every interface has the Home Assistant settings, for admins only', () => {
  const packs = {
    aurora: 'examples/ui-packs/aurora/web/aurora/pages/settings.js',
    daylight: 'examples/ui-packs/daylight/web/dl/pages/settings.js',
    flux: 'examples/ui-packs/flux/web/flux/pages/settings.js',
    horizon: 'examples/ui-packs/horizon/web/hz/pages/settings.js',
  };
  for (const [name, f] of Object.entries(packs)) {
    const t = read(f);
    assert.match(t, /createMqttSettings\(/, name);
    assert.match(t, /'homeassistant', 'Home Assistant'/, `${name}: in the section list`);
    assert.match(t, /k !== 'homeassistant'|(?:ADMIN_ONLY = |!)\[[^\]]*'homeassistant'/, `${name}: hidden from watch-only accounts`);
  }
  // the Sentry interface shows its whole settings list to admins only; the built-in page asks /api/mqtt, which refuses others
  assert.match(read('examples/ui-packs/sentry/web/s6/pages/settings.js'), /key === 'homeassistant'[\s\S]*createMqttSettings\(/);
  assert.match(read('web/app.js'), /api\('\/api\/mqtt'\)\.catch\(\(\) => null\)[\s\S]*mq && \['homeassistant', 'Home Assistant'\]/);
  assert.match(read('lean/src/core/accounts.rs'), /r"\^\/api\/mqtt"/, 'viewers cannot read it');
});

test('the password is never put back in the form', () => {
  const t = read('web/mqttSettings.js');
  assert.match(t, /name="password" type="password" value=""/);
  assert.doesNotMatch(t, /s\.password\b/);
});
