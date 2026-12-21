// What's new: the window after an update, and the Changelog in Settings >
// Updates. The data and the "once per account" rule are the shared helper's
// (/web/changelog.js); this draws it as a glass dialog.
import { icon } from './icons.js';

const KIND_ICON = { new: 'wand_stars', improved: 'trending_up', fixed: 'check_circle', security: 'lock' };

function buildsHtml(cl, builds) {
  const esc = cl.escapeHtml;
  return builds
    .map((b) => {
      const date = cl.changelogDate(b.date);
      const groups = cl
        .groupChanges(b)
        .map(
          (g) => `<section class="wn-kind" data-kind="${esc(g.type)}">
            <h4>${icon(KIND_ICON[g.type] || 'info')}<span>${esc(g.label)}</span></h4>
            <ul>${g.items.map((t) => `<li>${esc(t)}</li>`).join('')}</ul></section>`,
        )
        .join('');
      return `<article class="wn-build">
        <h3>${esc(cl.buildHeading(b))}${date ? ` <time class="muted" datetime="${esc(b.date)}">${esc(date)}</time>` : ''}</h3>
        ${b.title ? `<p class="wn-title">${esc(b.title)}</p>` : ''}
        ${groups || '<p>No changes listed.</p>'}</article>`;
    })
    .join('');
}

/**
 * Opens the dialog. `builds` is a list to show, or null to read the whole
 * changelog (with a Try again when that fails). Focus goes back to what
 * was focused before when it closes.
 */
export async function openWhatsNew(builds = null) {
  const cl = await import('/web/changelog.js');
  const back = document.activeElement;
  const dlg = document.createElement('dialog');
  dlg.className = 'whatsnew';
  dlg.setAttribute('aria-labelledby', 'wn-heading');
  dlg.innerHTML = `<header><h2 id="wn-heading" tabindex="-1">What's new</h2>
    <button type="button" class="wn-close" aria-label="Close What's new">${icon('close')}</button></header>
    <div class="wn-body"></div>`;
  const body = dlg.querySelector('.wn-body');
  const close = dlg.querySelector('.wn-close');
  close.onclick = () => dlg.close();
  dlg.addEventListener('click', (e) => {
    if (e.target === dlg) dlg.close();
  });
  // Tab and Shift+Tab go round the dialog's own buttons and links
  dlg.addEventListener('keydown', (e) => {
    if (e.key !== 'Tab') return;
    const all = [...dlg.querySelectorAll('button, a[href], [tabindex="0"]')].filter((el) => !el.disabled);
    if (!all.length) return;
    const first = all[0],
      last = all[all.length - 1];
    if (e.shiftKey && (document.activeElement === first || !dlg.contains(document.activeElement))) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first.focus();
    }
  });
  dlg.addEventListener('close', () => {
    dlg.remove();
    if (back && back.isConnected && back !== document.body) back.focus();
  });
  const fill = async () => {
    if (builds) {
      body.innerHTML = buildsHtml(cl, builds);
      return;
    }
    body.innerHTML = '<p>Loading the changelog…</p>';
    try {
      const all = (await cl.loadChangelog()).builds;
      body.innerHTML = all.length ? buildsHtml(cl, all) : '<p>No changes are listed yet.</p>';
    } catch (e) {
      body.innerHTML = `<div class="note">${cl.escapeHtml(e.message || 'The changelog could not be read.')}</div>
        <div class="form-actions"><button type="button" class="btn" data-again>Try again</button></div>`;
      body.querySelector('[data-again]').onclick = () => {
        fill();
        close.focus();
      };
    }
  };
  document.body.append(dlg);
  dlg.showModal();
  close.focus();
  await fill();
}

/** After sign-in: the window once per update (the server keeps the rule). */
export function whatsNewAfterSignIn() {
  import('/web/changelog.js')
    .then((cl) => cl.whatsNewOnce((builds) => openWhatsNew(builds)))
    .catch(() => {});
}
