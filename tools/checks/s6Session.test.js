'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

test('an expired session preserves the current Sentry Six route through sign-in', async (t) => {
  const { api } = await import('../../examples/ui-packs/sentry-six/web/s6/core.js');
  const location = { pathname: '/', search: '?display=compact', hash: '#/settings/system', href: '' };
  const original = Object.getOwnPropertyDescriptor(globalThis, 'location');
  Object.defineProperty(globalThis, 'location', { configurable: true, value: location });
  t.after(() => {
    if (original) Object.defineProperty(globalThis, 'location', original);
    else delete globalThis.location;
  });
  t.mock.method(globalThis, 'fetch', async () => Response.json({ error: 'Sign in again.' }, { status: 401 }));

  await assert.rejects(api('/api/notifications'), { status: 401 });
  const login = new URL(location.href, 'https://fixture.invalid');
  assert.equal(login.pathname, '/login');
  assert.equal(login.searchParams.get('next'), '/?display=compact#/settings/system');
});
