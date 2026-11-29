'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { parseTotal, shortCount, badgeSvg, fetchPage } = require('./downloadsBadge');

test('the package page total is read exactly when GitHub gives it, else from the short form', () => {
  assert.equal(parseTotal('<span class="d-block">Total downloads</span>\n  <h3 title="12345">12.3K</h3>'), 12345);
  assert.equal(parseTotal('<span>Total downloads</span><h3 title="1,234">1.2K</h3>'), 1234);
  assert.equal(parseTotal('<span>Total downloads</span>\n<h3>2.5K</h3>'), 2500);
  assert.equal(parseTotal('<span>Total downloads</span><h3>87</h3>'), 87);
  assert.equal(parseTotal('<html>Sign in</html>'), null);
});

test('counts read like other badges, and the badge escapes its text', () => {
  assert.deepEqual([0, 999, 1000, 1234, 12345, 1234567].map(shortCount), ['0', '999', '1k', '1.2k', '12k', '1.2M']);
  const svg = badgeSvg('downloads', '1.2k');
  assert.match(svg, /^<svg [^>]*aria-label="downloads: 1.2k"/);
  assert.equal(badgeSvg('a<b', '1').includes('a<b'), false);
});

test('the package page is asked again after a server error, 429 or no answer, and not after any other answer', async () => {
  const page = (status, body = '') => ({ ok: status === 200, status, text: async () => body });
  const run = async (answers) => {
    const asked = [];
    const slept = [];
    const get = async () => { const a = answers[asked.length]; asked.push(a); if (a instanceof Error) throw a; return page(a, 'the page'); };
    const opts = { get, waits: [1, 2, 3], sleep: async (ms) => { slept.push(ms); } };
    try { return { body: await fetchPage('u', opts), asked: asked.length, slept }; } catch (err) { return { error: err.message, asked: asked.length, slept }; }
  };
  assert.deepEqual(await run([200]), { body: 'the page', asked: 1, slept: [] });
  assert.deepEqual(await run([502, 503, 200]), { body: 'the page', asked: 3, slept: [1, 2] });
  assert.deepEqual(await run([429, new Error('socket hang up'), 200]), { body: 'the page', asked: 3, slept: [1, 2] });
  const gaveUp = await run([502, 502, 502, 502]);
  assert.equal(gaveUp.asked, 4);
  assert.match(gaveUp.error, /^u: HTTP 502 \(after 4 tries\)$/);
  const final = await run([404]);
  assert.deepEqual([final.asked, final.slept], [1, []]);
  assert.match(final.error, /HTTP 404 \(is the package public\?\)/);
});

test('the badge CLI sums the readable packages and preserves the file when neither can be read', t => {
  const fs = require('node:fs');
  const path = require('node:path');
  const { spawnSync } = require('node:child_process');
  const dir = fs.mkdtempSync(path.join(require('node:os').tmpdir(), 'manager-downloads-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const out = path.join(dir, 'downloads.svg');
  const preload = path.join(dir, 'package-pages.cjs');
  fs.writeFileSync(preload, `const pages = JSON.parse(process.env.PACKAGE_PAGES);
global.fetch = async url => new Response(pages[url], { status: pages[url] == null ? 404 : 200 });
`);
  const current = 'https://github.com/Org/Manager/pkgs/container/manager';
  const previous = 'https://github.com/users/Previous/packages/container/package/manager';
  function run(orgPage, oldPage) {
    return spawnSync(process.execPath, ['--require', preload, require.resolve('./downloadsBadge'), 'Org', 'Manager', 'manager', out, previous], {
      encoding: 'utf8', env: { ...process.env, PACKAGE_PAGES: JSON.stringify({ [current]: orgPage, [previous]: oldPage }) }
    });
  }
  const page = n => `<span>Total downloads</span><h3 title="${n}">${n}</h3>`;
  function check(orgPage, oldPage, count) {
    const result = run(orgPage, oldPage);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(fs.readFileSync(out, 'utf8'), badgeSvg('downloads', String(count)));
  }
  check(page(11), page(326), 337);
  fs.utimesSync(out, 1000, 1000);
  check(page(11), page(326), 337);
  assert.equal(fs.statSync(out).mtimeMs, 1000000);
  check(null, page(326), 326);
  check(page(0), '<html>No count</html>', 0);
  const before = fs.readFileSync(out);
  const failure = run('<html>No count</html>', null);
  assert.notEqual(failure.status, 0);
  assert.deepEqual(fs.readFileSync(out), before);
});

test('a stalled package page has a bounded read so the other package can still supply the badge', async t => {
  const server = require('node:http').createServer((req, res) => {
    res.writeHead(200).flushHeaders();
    setTimeout(() => res.end('late body'), 150);
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(() => server.close());
  const url = `http://127.0.0.1:${server.address().port}/`;
  await assert.rejects(fetchPage(url, { waits: [], timeoutMs: 30 }), /after 1 tr/);
});
