'use strict';

// Settings > Help & feedback (web/reportsSettings.js): what is typed stays when the page is drawn
// again, until it is really sent.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const settled = async () => { for (let i = 0; i < 20; i++) await new Promise((r) => setImmediate(r)); };

/** The page on a pretend element: its parts are new each time it is drawn, as in a browser. */
async function pageOn(t, answers) {
  const { createReportsSettings } = await import(pathToFileURL(path.join(__dirname, '..', 'web/reportsSettings.js')).href);
  const was = { document: globalThis.document, fetch: globalThis.fetch };
  t.after(() => Object.assign(globalThis, was));
  globalThis.document = { getElementById: () => ({}) };
  const asked = [];
  globalThis.fetch = async (url, { method = 'GET', body } = {}) => {
    asked.push([url, body ? JSON.parse(body) : undefined]);
    const data = answers(method, url);
    return { ok: !data.error, status: data.error ? 403 : 200, json: async () => data };
  };
  let html = '';
  let parts = new Map();
  const heard = {};
  const el = {
    get innerHTML() { return html; },
    set innerHTML(x) { html = x; parts = new Map(); },
    addEventListener: (type, fn) => { heard[type] = fn; },
    querySelector(sel) {
      const name = /^\[([^\]]+)\]/.exec(sel)[1];
      if (!html.includes(name)) return null;
      if (!parts.has(name)) parts.set(name, { value: '', checked: name === 'data-attach', hidden: false, disabled: false, textContent: '', className: '', dataset: {}, parentElement: {}, focus() {} });
      return parts.get(name);
    }
  };
  createReportsSettings(el);
  await settled();
  const $ = (name) => el.querySelector(`[${name}]`);
  return {
    $, asked,
    async press(name, dataset = {}) { heard.click({ target: { closest: (s) => (s === `[${name}]` ? { dataset } : null) } }); await settled(); },
    async tick(k, checked) { heard.change({ target: { closest: () => ({ dataset: { k }, checked }) } }); await settled(); },
    async password() { heard.submit({ preventDefault() {}, target: { closest: () => ({ hidden: false, password: { value: 'x' } }) } }); await settled(); },
    write() { $('data-msg').value = 'A long message'; $('data-contact').value = 'Me'; $('data-note').value = 'A note'; $('data-attach').checked = false; },
    typed: () => [$('data-msg').value, $('data-contact').value, $('data-attach').checked, $('data-note').value]
  };
}

const status = (anonymous = false) => ({ configured: true, settings: { share: false, anonymous }, outbox: { count: 0 }, endpoint: 'x', kid: 'k', installCode: 'c' });
const ALL = ['A long message', 'Me', false, 'A note'];

test('a switch keeps what is typed, and an anonymous report carries no contact', async (t) => {
  const page = await pageOn(t, (method, url) => (url.endsWith('/preview') ? { previewId: 'p', payload: {} } : status(method === 'PUT')));
  page.write();
  await page.tick('anonymous', true);
  assert.deepEqual(page.typed(), ALL);
  assert.equal(page.$('data-msgcount').textContent, '14 / 5000');
  await page.press('data-preview', { preview: 'feedback' });
  assert.deepEqual(page.asked.at(-1)[1], { kind: 'feedback', message: 'A long message', contact: '', attach: false });
});

test('only what was sent is cleared; a refused report stays to be sent again', async (t) => {
  let result = 'dropped';
  let kind = 'feedback';
  let locked = false;
  const page = await pageOn(t, (method, url) => {
    if (url.endsWith('/preview')) return { previewId: 'p', payload: {} };
    if (url.endsWith('/confirm')) { locked = false; return {}; }
    if (url.endsWith('/send')) return locked ? { error: 'Confirm', code: 'CONFIRM_PASSWORD' } : { kind, result, message: 'Refused.', status: status() };
    return status();
  });
  const send = async () => { await page.press('data-preview', { preview: kind }); await page.press('data-send'); };
  page.write();
  await send();
  assert.deepEqual(page.typed(), ALL);
  assert.equal(page.$('data-result').textContent, 'Refused.');
  // through the password step, refused too
  locked = true;
  await send();
  await page.password();
  assert.deepEqual(page.typed(), ALL);
  result = 'sent';
  kind = 'support';
  await send();
  assert.deepEqual(page.typed(), ['A long message', 'Me', false, ''], 'sending diagnostics keeps the message');
  page.write();
  kind = 'feedback';
  locked = true;
  await send();
  await page.password();
  assert.deepEqual(page.typed(), ['', '', true, 'A note']);
});
