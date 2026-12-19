'use strict';

// The sign-in pages (web/login.html and each interface's own) and Settings > Security
// (web/accessSettings.js): nothing on the page may keep a sign-in from working, put a password
// in the address, or lose security settings typed but not saved yet.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8');
const PACKS = fs.readdirSync(path.join(ROOT, 'examples/ui-packs')).map((p) => `examples/ui-packs/${p}/web`).filter((d) => fs.existsSync(path.join(ROOT, d, 'login.html')));
// the pages that run the shared web/login.js
const SHARED = ['web', ...PACKS.filter((d) => !fs.existsSync(path.join(ROOT, d, 'login.js')))];

/** web/login.js on a page that has just the ids of <html>; what it fetched and the submit handler. */
async function signInPage(html, me) {
  const fake = () => ({ hidden: true, textContent: '', listeners: {}, shown: null, replaceChildren(...x) { this.shown = x; }, addEventListener(t, f) { this.listeners[t] = f; } });
  const byId = {};
  for (const [, id] of html.matchAll(/\bid="([^"]+)"/g)) byId[id] = Object.assign(fake(), { mono: fake(), querySelector(s) { return s === '.mono' ? this.mono : null; } });
  const calls = [];
  const went = [];
  const context = vm.createContext({
    document: { getElementById: (id) => byId[id] || null, querySelector: () => fake(), createElement: () => fake() },
    location: { search: '', origin: 'https://nas.lan:9000', protocol: 'https:', replace: (to) => went.push(to) },
    URL, URLSearchParams,
    FormData: class { get(k) { return { username: 'kyle', password: 'correct horse' }[k] ?? null; } },
    fetch: async (url, opts) => {
      calls.push({ url, opts });
      return { ok: true, json: async () => (url === '/api/auth/me' ? me : { ok: true }) };
    }
  });
  await vm.runInContext(read('web/login.js'), context);
  await new Promise((r) => setImmediate(r));
  return { byId, calls, went };
}

test('the shared sign-in script signs in on every page that runs it, with the post-quantum certificate on', async () => {
  assert.ok(SHARED.includes('examples/ui-packs/sentry/web'), 'the default interface is one of them');
  const me = { user: null, needsSetup: false, fingerprint: 'AA:BB', pqFingerprint: 'CC:DD' };
  // (and on a page of someone's own without the post-quantum line)
  const pages = [...SHARED.map((d) => [d, read(`${d}/login.html`)]), ['a page without it', read('web/login.html').replace('id="pq-fingerprint"', '')]];
  for (const [name, html] of pages) {
    const { byId, calls, went } = await signInPage(html, me);
    assert.equal(byId.fingerprint.hidden, false, name);
    if (byId['pq-fingerprint']) assert.equal(byId['pq-fingerprint'].hidden, false, `${name}: both fingerprints are shown`);
    let stopped = false;
    await byId.form.listeners.submit({ target: byId.form, preventDefault() { stopped = true; } });
    assert.ok(stopped, name);
    const sent = calls.at(-1);
    assert.deepEqual([sent.url, sent.opts.method], ['/api/auth/login', 'POST'], name);
    assert.deepEqual(JSON.parse(sent.opts.body), { username: 'kyle', password: 'correct horse' });
    assert.deepEqual(went, ['/'], name);
  }
  for (const d of SHARED) assert.match(read(`${d}/login.html`), /id="pq-fingerprint"/, d);
});

test('every sign-in page keeps the password out of the address and the user name as typed', () => {
  for (const d of ['web', ...PACKS]) {
    const html = read(`${d}/login.html`);
    assert.match(html.match(/<form id="form"[^>]*>/)?.[0] || '', /method="post"/, `${d}: a form sent without its script`);
    assert.match(html.match(/<input[^>]*name="username"[^>]*>/)?.[0] || '', /autocapitalize="none"/, d);
  }
  assert.match(read('web/account.js').match(/<input name="username"[^>]*>/)[0], /autocapitalize="none"/);
});

test('Unban redraws only the ban list, not the settings being edited', async () => {
  const settings = {
    bans: { enabled: true, maxFailures: 10, windowMinutes: 60, banMinutes: 60, maxBanHours: 24, exemptHome: true },
    twoFactor: { outside: false, everyone: false }, homeOnly: { adminChanges: false, adminPages: false }, home: { tailscale: false, extra: [] }
  };
  const ban = { key: '203.0.113.7', at: Date.now(), until: Date.now() + 36e5, failures: 10, reason: 'wrong password', offences: 1 };
  const view = { settings, bans: [ban], watching: 0, you: { address: '192.168.1.5', home: true }, twoFactor: { yours: false, without: [] } };
  const { createAccessSettings } = await import(pathToFileURL(path.join(ROOT, 'web/accessSettings.js')).href);
  const was = { document: globalThis.document, fetch: globalThis.fetch };
  globalThis.document = { getElementById: () => ({}) };
  globalThis.fetch = async (url) => ({ ok: true, json: async () => (url.endsWith('/unban') ? { ...view, bans: [] } : view) });
  try {
    const list = { innerHTML: '' };
    const msg = { textContent: '', classList: { toggle() {} } };
    const on = {};
    let drawn = 0;
    let html = '';
    const el = {
      get innerHTML() { return html; },
      set innerHTML(v) { html = v; drawn++; },
      querySelector: (s) => ({ '[data-bans]': list, '[data-msg]': msg }[s] || null),
      addEventListener: (t, f) => { on[t] = f; }
    };
    createAccessSettings(el, { h24: () => true });
    while (!drawn) await new Promise((r) => setImmediate(r));
    assert.match(html, /<div data-bans><ul[\s\S]*data-unban="203\.0\.113\.7"/);
    const button = { dataset: { unban: '203.0.113.7' }, disabled: false };
    await on.click({ target: { closest: (s) => (s === '[data-unban]' ? button : null) } });
    assert.equal(drawn, 1, 'the form was not drawn again');
    assert.match(list.innerHTML, /No address is banned/);
    assert.match(msg.textContent, /can sign in again/);
  } finally {
    Object.assign(globalThis, was);
  }
});

test('a sign-in sent before the server answered is kept and sent, on every page with a script of its own', async () => {
  const own = PACKS.filter((d) => fs.existsSync(path.join(ROOT, d, 'login.js')) && !d.includes('daylight'));
  assert.equal(own.length, 3);
  for (const d of own) {
    const src = read(`${d}/login.js`);
    const asked = src.indexOf("await fetch('/api/auth/me'");
    const held = src.indexOf("addEventListener('submit', hold)");
    const real = src.indexOf("addEventListener('submit', async");
    const sent = src.indexOf('if (early) form.requestSubmit();');
    assert.ok(held > 0 && held < asked && asked < real && real < sent, d);
    assert.match(src, /const hold = \(e\) => \{ e\.preventDefault\(\); early = true; \};/, d);
  }
});

test('two-step sign-in is turned off only after a yes', () => {
  const src = read('web/account.js');
  const off = src.slice(src.indexOf("t.closest('[data-2fa-off]')"));
  const asked = off.indexOf('if (!confirm(');
  assert.ok(asked > 0 && asked < off.indexOf('/api/auth/2fa/disable'));
});
