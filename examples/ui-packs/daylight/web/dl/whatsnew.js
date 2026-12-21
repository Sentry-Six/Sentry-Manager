// Daylight: the "What's new" window. Once after an update (app.js), and any
// time from Settings → Updates → Changelog. The data and the "once per
// account" rule are shared by every interface (web/changelog.js).

import { esc, icon, modal } from './core.js';

const KIND = { new: ['teal', 'sparkle'], improved: ['violet', 'bolt'], fixed: ['good', 'check'], security: ['amber', 'shield'] };

let cl = null;
const helper = () => (cl ||= import('/web/changelog.js'));

function listHtml(m, builds) {
  if (!builds.length) return '<p class="muted">Nothing has been written down yet.</p>';
  return builds.map((b) => {
    const date = m.changelogDate(b.date);
    const groups = m.groupChanges(b).map((g) => {
      const [tone, ic] = KIND[g.type] || ['slate', 'info'];
      return `<li class="news-group"><h4 class="chip chip-${tone}">${icon(ic)}${esc(g.label)}</h4>
        <ul>${g.items.map((t) => `<li>${esc(t)}</li>`).join('')}</ul></li>`;
    }).join('');
    return `<section class="news-build">
      <h3>${esc(m.buildHeading(b))}${date ? ` <span class="muted small">· ${esc(date)}</span>` : ''}</h3>
      ${b.title ? `<p class="news-title">${esc(b.title)}</p>` : ''}
      ${groups ? `<ul class="news-groups">${groups}</ul>` : ''}
    </section>`;
  }).join('');
}

/** Opens the window. builds: the ones to list (newest first), or null to read them all here. */
async function open(builds, all) {
  const m = await helper();
  await modal({
    title: all ? 'Changelog' : 'What’s new',
    body: builds ? listHtml(m, builds) : '<div class="loading"><span class="spin"></span><span>Reading the changelog…</span></div>',
    buttons: [{ label: all ? 'Close' : 'Got it', value: 'ok', kind: 'primary' }],
    onOpen: (dlg) => {
      dlg.classList.add('dlg-news');
      // Tab goes round inside the window instead of out to the browser's own bar
      const trap = (e) => {
        if (e.key !== 'Tab') return;
        const all = [...dlg.querySelectorAll('button, [href], .dlg-body')].filter((x) => x.offsetParent !== null && (x.tagName === 'BUTTON' || x.tagName === 'A' || x.scrollHeight > x.clientHeight));
        const first = all[0], last = all[all.length - 1];
        if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
        else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
      };
      dlg.addEventListener('keydown', trap);
      dlg.addEventListener('close', () => { dlg.classList.remove('dlg-news'); dlg.removeEventListener('keydown', trap); }, { once: true });
      const body = dlg.querySelector('.dlg-body');
      if (!all) body.insertAdjacentHTML('afterbegin', '<p class="muted">Sentry Manager was updated. Here is what changed.</p>');
      if (builds) return;
      const load = async () => {
        body.innerHTML = '<div class="loading"><span class="spin"></span><span>Reading the changelog…</span></div>';
        try {
          body.innerHTML = listHtml(m, (await m.loadChangelog()).builds);
        } catch (err) {
          body.innerHTML = `<div class="note note-bad" role="alert">${icon('alert')}<span>${esc(err.message || 'The changelog could not be read.')}</span></div>
            <div><button class="btn" type="button" data-retry>Try again</button></div>`;
          body.querySelector('[data-retry]').addEventListener('click', load);
        }
      };
      load();
    }
  });
}

/** After sign-in: shows the builds this account has not seen, once per update. */
export function whatsNewAfterUpdate() {
  helper().then((m) => m.whatsNewOnce((builds) => { open(builds, false); })).catch(() => {});
}

/** The Changelog link: every build, any time. */
export const openChangelog = () => open(null, true);
