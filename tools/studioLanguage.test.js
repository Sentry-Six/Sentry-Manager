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

// The newer Encoder and Viewer messages, in every language.
const table = fs.readFileSync(path.join(__dirname, '../src/renderer/scripts/data/translations.js'), 'utf8');
const { translations } = vm.runInNewContext(`${table.replace(/^export /gm, '')}\n({ translations });`, {});
const page = fs.readFileSync(path.join(__dirname, '../src/renderer/scripts/features/footageConverter.js'), 'utf8');
const codeWords = vm.runInNewContext(page.match(/const CODE_WORDS = (\[\n[\s\S]*?\n\]);/)[1], {});

test('the newer messages are there in every language, with the same places to fill in', () => {
  const groups = {
    converter: ['autoDetail', 'saveForVehicle', 'savedForVehicle', 'errorSourceReadOnly', 'failedSourceReadOnly', ...codeWords.map(([key]) => key)],
    clipBrowser: ['deleteConfirmDay', 'deleteFinalConfirmDay'],
    notifications: ['someNotRead', 'shareAway', 'connectionLost', 'signedOut', 'manyFailed', 'cameraDamaged']
  };
  const places = text => (text.match(/\{\w+\}/g) || []).sort().join();
  for (const [group, keys] of Object.entries(groups)) for (const key of keys) {
    const english = translations.en.ui[group][key];
    assert.ok(english, `en ${group}.${key}`);
    for (const [lang, all] of Object.entries(translations)) {
      if (lang === 'en') continue;
      const text = all.ui[group][key];
      assert.ok(text && text !== english, `${lang} ${group}.${key}`);
      assert.equal(places(text), places(english), `${lang} ${group}.${key}`);
    }
  }
});

test('the Encoder page and the language table say the same for a failure code', () => {
  for (const [key, words] of codeWords) assert.equal(translations.en.ui.converter[key], words, key);
});
