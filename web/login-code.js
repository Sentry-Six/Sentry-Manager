'use strict';

// The two-step sign-in's code page (/login/code): the password was right,
// the code from the authenticator app (or a recovery code) finishes it.
(() => {
  const form = document.getElementById('code-form');
  const err = document.getElementById('err');
  const raw = new URLSearchParams(location.search).get('next') || '/';
  // only a path on this server (as login.js: "/\evil.com" and tabs count as another site)
  const next = (() => {
    try {
      const u = new URL(raw, location.origin);
      if (u.origin !== location.origin || !raw.startsWith('/') || raw.startsWith('//') || /[\\\s]/.test(raw) || u.pathname.startsWith('/login')) return '/';
      return u.pathname + u.search + u.hash;
    } catch {
      return '/';
    }
  })();
  // The number pad of a phone has no letters and no dash, which a recovery code needs: a button
  // under the form changes the field to one for a recovery code and back. (Made here: an
  // interface may have its own copy of the page.)
  const field = form.code;
  const name = document.querySelector('label[for="code"]');
  const swap = document.createElement('button');
  swap.type = 'button';
  swap.id = 'use-recovery';
  swap.style.cssText = 'width:auto;display:block;margin:14px auto 0;padding:8px 10px;border:0;background:none;color:inherit;font:inherit;text-decoration:underline;text-underline-offset:3px;cursor:pointer';
  let recovery = false;
  function draw() {
    swap.textContent = recovery ? 'Use the 6-digit code instead' : 'Use a recovery code instead';
    if (name) name.textContent = recovery ? 'Recovery code' : 'Code';
    const set = { inputmode: recovery ? 'text' : 'numeric', autocomplete: recovery ? 'off' : 'one-time-code', autocapitalize: 'none', autocorrect: 'off', spellcheck: 'false', placeholder: recovery ? 'xxxxx-xxxxx' : '' };
    for (const [k, v] of Object.entries(set)) field.setAttribute(k, v);
  }
  swap.addEventListener('click', () => {
    recovery = !recovery;
    draw();
    field.value = '';
    err.textContent = '';
    // (a phone changes its keyboard only when the field is entered again)
    field.blur();
    field.focus();
  });
  draw();
  form.after(swap);

  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    const button = form.querySelector('button[type=submit]');
    button.disabled = true;
    err.textContent = '';
    try {
      const res = await fetch('/api/auth/2fa/code', {
        method: 'POST', credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'sentry-six-manager' },
        body: JSON.stringify({ code: form.code.value.trim() })
      });
      const data = await res.json().catch(() => ({}));
      if (res.ok) { location.replace(next); return; }
      err.textContent = data.error || 'That did not work.';
      if (/sign in again/i.test(data.error || '')) setTimeout(() => location.replace(`/login?next=${encodeURIComponent(next)}`), 1500);
    } catch {
      err.textContent = 'The server did not answer. Try again.';
    }
    button.disabled = false;
    form.code.select();
  });
})();
