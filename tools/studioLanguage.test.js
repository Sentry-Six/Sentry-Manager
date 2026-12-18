'use strict';

// Studio's language: the browser's own is only shown, never saved; one a person picks is.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const src = fs.readFileSync(path.join(__dirname, '../src/renderer/scripts/lib/i18n.js'), 'utf8')
  .replace(/^import .*$/m, '')
  .replace(/^export /gm, '');

function load(languages, saved) {
  const saves = [];
  const ctx = {
    translations: { en: {}, es: {}, fr: {} },
    navigator: { languages },
    document: { documentElement: {}, querySelectorAll: () => [] },
    window: { electronAPI: { getSetting: async () => saved, setSetting: async (key, value) => { saves.push([key, value]); return true; } } },
    console: { log() {}, warn() {}, error() {} }, fetch: async () => ({ ok: false })
  };
  vm.runInNewContext(`${src}\nthis.i18n = { initI18n, setLanguage, getCurrentLanguage };`, ctx);
  return { ...ctx.i18n, saves };
}

test('the browser\'s language is shown without being saved', async () => {
  const p = load(['es-MX', 'en'], undefined);
  await p.initI18n();
  assert.equal(p.getCurrentLanguage(), 'es');
  assert.deepEqual(p.saves, []);
});

test('a language a person picks is saved, and shown at the next open', async () => {
  const p = load(['en-US'], undefined);
  await p.initI18n();
  await p.setLanguage('fr');
  assert.deepEqual(p.saves, [['language', 'fr']]);
  const next = load(['en-US'], 'fr');
  await next.initI18n();
  assert.equal(next.getCurrentLanguage(), 'fr');
});
