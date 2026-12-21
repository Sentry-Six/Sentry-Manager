'use strict';

(async () => {
  const $ = (id) => document.getElementById(id);
  // Only ever continue to a page on this server: resolve against our origin
  // and refuse anything that ends up elsewhere (//host, /\host, tabs, ...).
  const safeNext = (() => {
    const raw = new URLSearchParams(location.search).get('next') || '/';
    try {
      const u = new URL(raw, location.origin);
      if (u.origin !== location.origin || !raw.startsWith('/') || /[\\\s]/.test(raw)) return '/';
      return u.pathname + u.search + u.hash;
    } catch {
      return '/';
    }
  })();
  const ready = fetch('/api/auth/me').then((r) => r.json()).catch(() => ({}));
  const optIn = () => ($('reports-row').hidden ? {} : { reports: { share: $('form').share.checked, anonymous: $('form').share.checked && $('form').anonymous.checked } });
  // first of all: nothing that goes wrong below may leave the form without its handler
  $('form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const f = new FormData(e.target);
    $('submit').disabled = true;
    const setup = (await ready).needsSetup;
    if (setup && f.get('password') !== f.get('confirm')) {
      $('submit').disabled = false;
      $('err').textContent = 'The passwords do not match.';
      return;
    }
    const res = await fetch(setup ? '/api/auth/setup' : '/api/auth/login', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'sentry-six-manager' },
      body: JSON.stringify({ username: f.get('username'), password: f.get('password'), ...(setup ? { code: f.get('code'), ...optIn() } : {}) })
    }).catch(() => null);
    $('submit').disabled = false;
    if (res && res.ok) return location.replace(safeNext);
    const data = res ? await res.json().catch(() => ({})) : {};
    $('err').textContent = data.error || 'Could not reach Sentry Manager.';
  });
  const me = await ready;
  if (me.user) return location.replace(safeNext);
  if (location.protocol !== 'https:') $('insecure').hidden = false;
  if (me.fingerprint) {
    // a line may break after each colon, never inside a byte
    const wrap = (fp) => fp.split(':').flatMap((part, n) => (n ? [':', document.createElement('wbr'), part] : [part]));
    $('fingerprint').querySelector('.mono').replaceChildren(...wrap(me.fingerprint));
    const pq = $('pq-fingerprint'); // (an interface's own sign-in page may not have it)
    if (me.pqFingerprint && pq) {
      pq.querySelector('.mono').replaceChildren(...wrap(me.pqFingerprint));
      pq.hidden = false;
    }
    $('fingerprint').hidden = false;
  }
  const setup = me.needsSetup;
  if (setup) {
    $('title').textContent = 'Create your account';
    $('lead').textContent = 'This is the first start. Enter the setup code from the container log, then choose the user name and password that protect this Sentry Manager.';
    $('confirm-row').hidden = false;
    $('code-row').hidden = false;
    $('submit').textContent = 'Create account';
    document.querySelector('[name=password]').autocomplete = 'new-password';
    document.querySelector('[name=password]').minLength = 8;
    document.querySelector('[name=code]').required = true;
    // the reporting opt-in: only when this build can report; off unless ticked,
    // "Send anonymously" only with sharing on
    if (me.reports?.configured) {
      const optin = $('form');
      $('reports-row').hidden = false;
      optin.share.addEventListener('change', () => {
        optin.anonymous.disabled = !optin.share.checked;
        if (!optin.share.checked) optin.anonymous.checked = false;
      });
    }
  }
})();
