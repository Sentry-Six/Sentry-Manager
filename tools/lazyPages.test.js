'use strict';

// Flux and Aurora fetch each page's code the first time it is opened. Every
// page they route to is a file that is there, and Aurora's copy of each
// page's title bar (drawn before the page's code arrives) says what the page's
// own export says.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const PACKS = path.join(__dirname, '..', 'examples', 'ui-packs');
const read = (...p) => fs.readFileSync(path.join(PACKS, ...p), 'utf8');

// the plain fields of an object literal's first lines: title: 'x', wide: true, ...
function fields(src) {
  const out = {};
  for (const m of src.matchAll(/\b(title|kicker|icon|chrome|wide): ('(?:[^'\\]|\\.)*'|true|false)/g)) {
    if (!(m[1] in out)) out[m[1]] = m[2] === 'true' ? true : m[2] === 'false' ? false : m[2].slice(1, -1);
  }
  return out;
}

for (const [pack, dir] of [['flux', 'flux/web/flux'], ['aurora', 'aurora/web/aurora']]) {
  test(`${pack}: no page is imported up front, each one it routes to is there`, () => {
    const main = read(dir, 'main.js');
    assert.doesNotMatch(main, /^import [^;]* from '\.\/pages\//m);
    const pages = [...main.matchAll(/import\('\.\/pages\/([\w-]+)\.js'\)/g)].map((m) => m[1]);
    assert.ok(pages.length >= 12, `${pages.length} pages`);
    for (const p of pages) assert.ok(fs.existsSync(path.join(PACKS, dir, 'pages', `${p}.js`)), `${p}.js`);
  });
}

test('aurora: the title bar drawn before a page loads is the page\'s own', () => {
  const main = read('aurora/web/aurora/main.js');
  const rows = [...main.matchAll(/^  (\w+): \{(.*), load: \(\) => import\('\.\/pages\/([\w-]+)\.js'\) \},?$/gm)];
  assert.ok(rows.length >= 12);
  for (const [, , meta, file] of rows) {
    const src = read('aurora/web/aurora/pages', `${file}.js`);
    const head = src.slice(src.indexOf('export default {'));
    // its plain fields come before its first method
    const own = fields(head.slice(0, head.search(/\n  (async )?\w+\(/)));
    assert.deepEqual(fields(meta), own, file);
  }
});
