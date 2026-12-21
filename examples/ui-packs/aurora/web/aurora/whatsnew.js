// What's new, in the shared glass dialog: the builds this account has not seen
// (after sign-in, once per update) or every build (Settings > Updates >
// Changelog). The data and the once-per-account rule are web/changelog.js.

import { $, esc, icon, openDialog } from './core.js';

// each kind of change as a chip in the sky's colours, its name spoken as text
const CHIP = { new: 'green', improved: 'teal', fixed: 'violet', security: 'amber' };
let lib = null;
const changelog = () => (lib ||= import('/web/changelog.js'));

function buildsHtml(cl, builds) {
  if (!builds.length) return '<p class="muted">Nothing is listed yet.</p>';
  return `<ol class="wn-builds">${builds.map((b) => {
    const date = cl.changelogDate(b.date);
    return `<li class="wn-build"><h3>${esc(cl.buildHeading(b))}${date ? ` <span class="wn-date">· ${esc(date)}</span>` : ''}</h3>
      ${b.title ? `<p class="wn-title">${esc(b.title)}</p>` : ''}
      ${cl.groupChanges(b).map((g) => `<h4 class="wn-kind"><span class="chip ${CHIP[g.type] || ''}"><span aria-hidden="true">${esc(g.mark)}</span> ${esc(g.label)}</span></h4>
        <ul class="wn-list">${g.items.map((t) => `<li>${esc(t)}</li>`).join('')}</ul>`).join('')}</li>`;
  }).join('')}</ol>`;
}

// Tab and Shift+Tab go round the dialog's own controls
function keepFocus(e) {
  if (e.key !== 'Tab') return;
  const list = [...e.currentTarget.querySelectorAll('button:not([disabled]), a[href], [tabindex="0"]')].filter((el) => el.offsetParent);
  if (!list.length) return;
  const first = list[0];
  const last = list[list.length - 1];
  if (e.shiftKey && (document.activeElement === first || !e.currentTarget.contains(document.activeElement))) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
}

/**
 * Opens What's new with `builds`, or with every build when `all` (read here,
 * with a Try again when the read fails). Focus goes back to what opened it.
 */
export async function showWhatsNew(builds, { all = false } = {}) {
  const opener = document.activeElement;
  const cl = await changelog();
  const fill = async (body, form) => {
    body.innerHTML = '<p class="muted">Reading the changelog…</p>';
    try {
      body.innerHTML = buildsHtml(cl, (await cl.loadChangelog()).builds);
    } catch (err) {
      body.innerHTML = `<div class="wn-error" role="alert"><p>${esc(err.message || 'The changelog could not be read.')}</p><button class="btn" type="button" data-wn-retry>${icon('refresh')} Try again</button></div>`;
      body.querySelector('[data-wn-retry]').addEventListener('click', () => {
        form.querySelector('#wn-title').focus();
        fill(body, form);
      });
    }
  };
  const dlg = $('#dlg');
  await openDialog(`<div class="wn-head"><div><p class="win-kicker">${icon('sparkle')}<span>${all ? 'Changelog' : 'Since you last looked'}</span></p><h2 id="wn-title" tabindex="-1">What’s new</h2></div>
      <button class="btn ghost icon wn-close" type="submit" value="cancel" aria-label="Close" title="Close">${icon('x')}</button></div>
    <div class="wn-body" data-wn-body tabindex="0" role="region" aria-label="Changes">${all ? '' : buildsHtml(cl, builds || [])}</div>
    <div class="dlg-actions"><button class="btn primary" value="ok" type="submit">Done</button></div>`, {
    kind: 'whatsnew',
    onOpen(form) {
      dlg.addEventListener('keydown', keepFocus);
      form.querySelector('.wn-close').focus();
      if (all) fill(form.querySelector('[data-wn-body]'), form);
    }
  });
  dlg.removeEventListener('keydown', keepFocus);
  if (opener?.isConnected && opener !== document.body) opener.focus();
}
