// What's new: the window that lists what changed in each build. It comes up
// once after an update (whatsNewOnce in web/changelog.js keeps the "once per
// account" rule), and Settings → Updates (Changelog) and the command palette
// open it with every build. A <dialog> of its own, in the look of the others.
import { esc, icon } from './core.js';

const shared = () => import('/web/changelog.js');
let dlg = null;
let opener = null;
let reads = 0;

function make() {
  dlg = document.createElement('dialog');
  dlg.className = 'dlg wn';
  dlg.setAttribute('aria-labelledby', 'wn-title');
  dlg.innerHTML = `<div class="wn-head"><h2 id="wn-title">What’s new</h2><button class="btn ghost icon" type="button" data-close aria-label="Close What’s new">${icon('x')}</button></div>
    <div class="wn-body" tabindex="0" role="region" aria-label="Changes"></div>
    <div class="wn-foot"><button class="btn primary" type="button" data-close>Close</button></div>`;
  document.body.append(dlg);
  dlg.addEventListener('click', (e) => {
    if (e.target === dlg || e.target.closest('[data-close]')) dlg.close();
  });
  // Tab and Shift+Tab go round the window's own buttons, never out of it
  dlg.addEventListener('keydown', (e) => {
    if (e.key !== 'Tab') return;
    const all = [...dlg.querySelectorAll('button, [href], [tabindex="0"]')].filter((x) => !x.disabled && x.offsetParent);
    if (!all.length) return;
    const first = all[0];
    const last = all[all.length - 1];
    if (e.shiftKey && (document.activeElement === first || !dlg.contains(document.activeElement))) { e.preventDefault(); last.focus(); }
    else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
  });
  // (Escape closes a <dialog> by itself) focus goes back to what opened it
  dlg.addEventListener('close', () => {
    reads++;
    if (opener && opener.isConnected) opener.focus({ preventScroll: true });
    opener = null;
  });
  return dlg;
}

function open(title) {
  if (!dlg) make();
  if (!dlg.open) {
    opener = document.activeElement && document.activeElement !== document.body ? document.activeElement : null;
    dlg.querySelector('#wn-title').textContent = title;
    dlg.showModal();
  }
  dlg.querySelector('.wn-head [data-close]').focus({ preventScroll: true });
  return dlg.querySelector('.wn-body');
}

// one build: "Build N" and its date, its title, then its changes by kind (New, Improved, Fixed, Security)
function buildHtml(b, m) {
  const date = m.changelogDate(b.date);
  return `<section class="wn-build"><h3><span class="wn-n">${esc(m.buildHeading(b))}</span>${date ? `<span class="wn-date">${esc(date)}</span>` : ''}</h3>
    ${b.title ? `<p class="wn-title">${esc(b.title)}</p>` : ''}
    ${m.groupChanges(b).map((g) => `<h4 class="wn-kind ${esc(g.type)}"><span aria-hidden="true">${esc(g.mark)}</span>${esc(g.label)}</h4>
      <ul class="wn-list">${g.items.map((t) => `<li>${esc(t)}</li>`).join('')}</ul>`).join('')}</section>`;
}

/** The window with these builds (newest first). */
export async function showBuilds(builds, { all = false } = {}) {
  const m = await shared();
  const body = open(all ? 'Changelog' : 'What’s new');
  body.innerHTML = builds.length ? builds.map((b) => buildHtml(b, m)).join('') : '<div class="empty"><p>No changes are listed yet.</p></div>';
  body.scrollTop = 0;
}

/** The window with every build, read now; a failed read says so, with Try again. */
export async function openChangelog() {
  const body = open('Changelog');
  body.innerHTML = '<div class="loading" role="status" aria-label="Loading the changelog"><i></i><i></i><i></i></div>';
  const mine = ++reads;
  try {
    const m = await shared();
    const { builds } = await m.loadChangelog();
    if (mine !== reads) return;
    await showBuilds(builds, { all: true });
  } catch (err) {
    if (mine !== reads) return;
    body.innerHTML = `<div class="empty" role="alert"><div class="empty-glyph" aria-hidden="true">!</div><p>${esc(err.message || 'The changelog could not be read.')}</p><button class="btn" type="button" data-retry>${icon('refresh')}Try again</button></div>`;
    body.querySelector('[data-retry]').onclick = openChangelog;
  }
}

/** After sign-in: the window once for builds this account has not been shown. */
export function whatsNewAfterSignIn() {
  shared().then((m) => m.whatsNewOnce((builds) => showBuilds(builds))).catch(() => {});
}
