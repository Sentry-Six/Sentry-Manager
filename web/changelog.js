// Shared by Settings in the Manager shells and by the Studio Viewer's About button.
const symbols = new Map([['feature','✦'], ['improvement','↑'], ['fix','✓']]);
const english = {
  title: 'Changelog', whatsNew: "What's new", view: 'View changelog', close: 'Close',
  build: n => 'Build ' + n, feature: 'Feature', improvement: 'Improvement', fix: 'Fix', other: 'Change'
};
const positive = n => Number.isSafeInteger(n) && n > 0;
const esc = s => String(s ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;', '<':'&lt;', '>':'&gt;', '"':'&quot;', "'":'&#39;'})[c]);

export function history(local, newer) {
  const byBuild = new Map();
  for (const e of [...(Array.isArray(newer) ? newer : []), ...(Array.isArray(local) ? local : [])]) {
    if (positive(e?.build) && typeof e.title === 'string' && Array.isArray(e.changes) && e.changes.length) byBuild.set(e.build, e);
  }
  return [...byBuild.values()].sort((a,b) => b.build - a.build);
}

export function between(entries, after, through) {
  return entries.filter(e => e.build > after && e.build <= through);
}

export function recordVisit(storage, build, installed) {
  if (!positive(build)) return [];
  const key = 'manager.changelog.seenBuild';
  try {
    const last = Number(storage.getItem(key));
    if (positive(last) && last >= build) return [];
    storage.setItem(key, String(build));
    return positive(last) ? between(installed, last, build) : [];
  } catch {
    return []; // With storage disabled, a reload cannot be distinguished from a first visit.
  }
}

export async function readChangelog(get = fetch) {
  try {
    const r = await get('/api/changelog', {credentials:'same-origin', cache:'no-store'});
    if (r.ok) {
      const data = await r.json();
      if (Array.isArray(data?.versions)) return data;
    }
  } catch { /* Older servers and disconnected browsers have no notes. */ }
  return null;
}

export function renderEntries(entries, labels = english, locale = 'en') {
  const dates = new Intl.DateTimeFormat(locale, {dateStyle:'medium', timeZone:'UTC'});
  return entries.map(e => {
    const date = new Date(e.date + 'T00:00:00Z');
    const day = Number.isFinite(date.getTime()) ? dates.format(date) : e.date;
    const rows = e.changes.map(c => {
      const type = symbols.has(c?.type) ? c.type : 'other';
      return `<li><span class="release-badge release-${type}" role="img" aria-label="${esc(labels[type])}" title="${esc(labels[type])}">${symbols.get(type) || '•'}</span><span>${esc(c?.description)}</span></li>`;
    }).join('');
    return `<article class="release-entry"><div class="release-meta"><span class="release-version">${esc(labels.build(e.build))}</span><time datetime="${esc(e.date)}">${esc(day)}</time></div><h3>${esc(e.title)}</h3><ul>${rows}</ul></article>`;
  }).join('');
}

// Native modal, like Sentry Six's sheet: Escape, backdrop, focus return and an
// independently scrollable body. Sentry Six supplies its own sheet factory.
function basicSheet(content, {anchor}) {
  const dlg = document.createElement('dialog');
  const close = document.createElement('button');
  close.type = 'button';
  close.onclick = () => dlg.close();
  dlg.append(close, content);
  document.body.append(dlg);
  dlg.addEventListener('click', e => { if (e.target === dlg) dlg.close(); });
  dlg.addEventListener('close', () => { dlg.remove(); anchor?.focus(); }, {once:true});
  dlg.showModal();
}

export function startChangelog({sheet = basicSheet, labels = () => english, button} = {}) {
  let pending;
  const read = () => pending ||= readChangelog().finally(() => { pending = null; });
  const locale = () => document.documentElement.lang || 'en';
  function style() {
    if (document.querySelector('link[data-release-style]')) return;
    const link = document.createElement('link');
    link.rel = 'stylesheet';
    link.href = new URL('changelog.css', import.meta.url).href;
    link.dataset.releaseStyle = '';
    document.head.append(link);
  }
  function show(title, entries, anchor) {
    if (document.querySelector('dialog.release-sheet[open]')) return;
    const content = document.createElement('div');
    content.className = 'release-scroll';
    content.tabIndex = 0;
    content.innerHTML = renderEntries(entries, labels(), locale());
    sheet(content, {anchor});
    const dlg = content.parentElement;
    dlg.classList.add('release-sheet');
    dlg.setAttribute('aria-label', title);
    const header = document.createElement('header');
    const heading = document.createElement('h2');
    heading.textContent = title;
    const close = dlg.querySelector('button');
    close.classList.add('btn');
    close.textContent = labels().close;
    header.append(heading, close);
    dlg.prepend(header);
    close.focus({preventScroll:true});
    const leave = () => dlg.close();
    window.addEventListener('hashchange', leave, {once:true});
    dlg.addEventListener('close', () => window.removeEventListener('hashchange', leave), {once:true});
  }
  function connect(host, data) {
    if (!host.isConnected) return;
    const all = history(data?.versions, data?.newer);
    if (!all.length) return;
    style();
    const text = labels();
    const link = button || document.createElement('button');
    link.type = 'button';
    if (!button) {
      link.className = 'btn';
      link.textContent = text.view;
      if (host.hasAttribute('details')) {
        const current = all.filter(e => e.build === data.build);
        const newer = all.filter(e => positive(data.build) && e.build > data.build);
        host.className = 'card release-summary';
        host.innerHTML = `<h2>${esc(text.whatsNew)}</h2>`
          + (current.length ? '<h3 class="release-group">Installed</h3>' + renderEntries(current, text, locale()) : '')
          + (newer.length ? '<h3 class="release-group">Available updates</h3>' + renderEntries(newer, text, locale()) : '');
      }
      host.append(link);
    }
    link.hidden = false;
    link.onclick = () => show(labels().title, all, link);
  }

  if (button) read().then(data => connect(button, data));
  else if (!customElements.get('sentry-changelog')) {
    customElements.define('sentry-changelog', class extends HTMLElement {
      connectedCallback() {
        read().then(data => {
          if (this.isConnected) {
            this.replaceChildren();
            connect(this, data);
          }
        });
      }
    });
  }
  if (window.top === window) {
    read().then(data => {
      if (!data || !positive(data.build)) return;
      const visit = () => {
        let storage;
        try { storage = window.localStorage; } catch { return; }
        const unseen = recordVisit(storage, data.build, history(data.versions));
        if (unseen.length) {
          style();
          show(labels().whatsNew, unseen);
        }
      };
      // Serialize a simultaneous reload in two tabs when Web Locks are available.
      if (navigator.locks) navigator.locks.request('manager.changelog.visit', visit).catch(() => {});
      else visit();
    });
  }
}
