// Aurora shell: the sky, the floating dock, glass windows (one per page),
// live updates from /api/events, badges and keyboard shortcuts.

import { $, $$, esc, icon, api, state, loadVehicles, loadNotes, setVehicle, on, emit, toast, store, infoDialog, motionOK, selecting, liveDraw, clockPref, hourOpts } from './core.js';
import { createSky } from './sky.js';
import { hiddenRoute } from '/web/hiddenTabs.js';
import { comingBack } from '/web/footagePlace.js';


// Each page's code is fetched the first time it is opened (the first page needs
// only its own). What its window shows before then (the title bar: title,
// kicker, icon; no bar for chrome: false; wide) is copied here from the page's
// own export, which keeps it too: the topics it follows and whether it follows
// the vehicle come from the page once it is loaded.
const PAGES = {
  sky: { title: 'Sky', chrome: false, load: () => import('./pages/sky.js') },
  footage: { title: 'Footage', kicker: 'Filmstrip', icon: 'film', load: () => import('./pages/footage.js') },
  viewer: { title: 'Viewer', kicker: 'Cockpit', icon: 'cockpit', wide: true, load: () => import('./pages/viewer.js') },
  drives: { title: 'Drives', kicker: 'Trips', icon: 'route', load: () => import('./pages/drives.js') },
  encoder: { title: 'Encoder', kicker: 'Orbit', icon: 'orbit', load: () => import('./pages/encoder.js') },
  policies: { title: 'Policies', kicker: 'Retention', icon: 'shield', load: () => import('./pages/policies.js') },
  jobs: { title: 'Jobs', kicker: 'Timeline', icon: 'jobs', load: () => import('./pages/jobs.js') },
  bin: { title: 'Recycle Bin', kicker: 'Moved out of the way', icon: 'trash', load: () => import('./pages/bin.js') },
  alerts: { title: 'Notifications', kicker: 'Signals', icon: 'bell', load: () => import('./pages/alerts.js') },
  health: { title: 'Health', kicker: 'Vital signs', icon: 'check', load: () => import('./pages/health.js') },
  account: { title: 'Account', kicker: 'Keys', icon: 'key', load: () => import('./pages/account.js') },
  sentryusb: { title: 'Sentry USB', kicker: 'The Pi in the car', icon: 'usb', load: () => import('./pages/sentryusb.js') },
  settings: { title: 'Settings', kicker: 'Control room', icon: 'gear', load: () => import('./pages/settings.js') }
};
// [route, label, icon, key (g + key), primary on phones]
const DOCK = [
  ['sky', 'Sky', 'sky', 's', true],
  ['footage', 'Footage', 'film', 'f', true],
  ['viewer', 'Viewer', 'cockpit', 'v', true],
  ['encoder', 'Encoder', 'orbit', 'e', true],
  '|',
  ['sentryusb', 'Sentry USB', 'usb', 'y', false],
  ['jobs', 'Jobs', 'jobs', 'j', false],
  ['bin', 'Bin', 'trash', 'b', false],
  ['alerts', 'Alerts', 'bell', 'a', true],
  '|',
  ['policies', 'Policies', 'shield', 'p', false],
  ['health', 'Health', 'check', 'h', false],
  ['account', 'Account', 'key', 'u', false],
  ['settings', 'Settings', 'gear', ',', false]
];
// shortcuts to a sub-tab: [address, label, key (g + key)] (none now: Drives is hidden)
const SUB_KEYS = [['policies/per-car', 'Encoding per vehicle (Policies → Per car)', 'c'], ['settings/nodes', 'Nodes (Settings → Nodes)', 'n']];
const LONG = { vehicles: 'Encoding per vehicle', bin: 'Recycle Bin', alerts: 'Notifications', sky: 'Sky (home)' };

// ---------- the sky ----------
export const skyFx = createSky({ canvas: $('#sky'), stars: $('#stars'), shoot: $('#shoot') });
window.auroraSky = skyFx;

// ---------- dock ----------
const dock = $('#dock');
const more = $('#more');
const narrowMq = matchMedia('(max-width: 699px)');
const badges = { alerts: '', jobs: '', bin: '', encoder: '' };

function dockItem([route, label, ico]) {
  return `<a class="dock-item" href="#/${route}" data-route="${route}" aria-label="${esc(LONG[route] || label)}">
    <span class="dock-ico">${icon(ico)}<span class="badge" data-badge="${route}" hidden></span></span>
    <span class="dock-label">${esc(label)}</span></a>`;
}
function renderDock() {
  const narrow = narrowMq.matches;
  const items = DOCK.filter((d) => d !== '|' && (!narrow || d[4]));
  let html = '';
  if (narrow) {
    html = items.map(dockItem).join('') + `<button class="dock-item" type="button" id="more-btn" aria-expanded="false" aria-controls="more" aria-label="More pages">
      <span class="dock-ico">${icon('grid')}<span class="badge" data-badge="more" hidden></span></span><span class="dock-label">More</span></button>`;
  } else {
    html = DOCK.map((d) => (d === '|' ? '<span class="dock-sep" aria-hidden="true"></span>' : dockItem(d))).join('');
  }
  dock.innerHTML = html;
  more.innerHTML = `<p class="more-title">More places</p><div class="more-grid">${DOCK.filter((d) => d !== '|' && !d[4]).map(([route, label, ico]) => `<a class="more-tile" href="#/${route}" data-route="${route}">
    <span class="more-ico">${icon(ico)}<span class="badge" data-badge="${route}" hidden></span></span><span>${esc(LONG[route] || label)}</span></a>`).join('')}</div>`;
  $('#more-btn')?.addEventListener('click', () => toggleMore());
  markDock();
  paintBadges();
}
function toggleMore(force) {
  const open = force ?? more.hidden;
  more.hidden = !open;
  $('#more-btn')?.setAttribute('aria-expanded', String(open));
  if (open) more.querySelector('a')?.focus({ preventScroll: true });
}
document.addEventListener('pointerdown', (e) => {
  if (!more.hidden && !more.contains(e.target) && !e.target.closest('#more-btn')) toggleMore(false);
});
narrowMq.addEventListener('change', () => { toggleMore(false); renderDock(); });

function markDock() {
  for (const a of $$('[data-route]', document)) {
    const on = a.dataset.route === state.route;
    a.classList.toggle('on', on);
    if (on) a.setAttribute('aria-current', 'page');
    else a.removeAttribute('aria-current');
  }
  const btn = $('#more-btn');
  if (btn) btn.classList.toggle('on', DOCK.some((d) => d !== '|' && !d[4] && d[0] === state.route));
}
function setBadge(route, text) {
  badges[route] = text || '';
  paintBadges();
}
function paintBadges() {
  for (const el of $$('[data-badge]')) {
    const key = el.dataset.badge;
    const text = key === 'more' ? (['jobs', 'bin'].some((k) => badges[k]) ? '•' : '') : badges[key];
    el.hidden = !text;
    el.textContent = text || '';
    el.classList.toggle('dot', text === '•');
  }
}
on('notes', (list) => {
  // the open ones not read yet (Notifications > Mark read clears them)
  const n = list.filter((x) => !x.readAt).length;
  setBadge('alerts', n ? String(n > 99 ? '99+' : n) : '');
});
on('vehicles', (list) => {
  const n = list.reduce((s, v) => s + (v.binItems || 0), 0);
  setBadge('bin', n ? String(n) : '');
});
on('jobs-running', ({ running, converting }) => {
  setBadge('jobs', running ? String(running) : '');
  setBadge('encoder', converting ? '•' : '');
});
async function refreshJobsBadge() {
  try {
    const { jobs: list } = await api('/api/jobs?limit=50');
    const running = list.filter((j) => j.status === 'running');
    emit('jobs-running', { running: running.length, converting: running.some((j) => j.type === 'conversion') });
  } catch { /* the next update tries again */ }
}

// ---------- windows ----------
const stage = $('#stage');
let active = null; // { route, ctl, win }
let opening = null; // the page still loading its content (active is null until it is done)
let pending = new Set();
let seq = 0;

// pages that moved inside another as its sub-tab: their old addresses open them there
const MOVED = { driving: 'drives/driving', map: 'drives/map', vehicles: 'policies/per-car', nodes: 'settings/nodes' };
function parseHash() {
  const was = /^#\/?([\w-]+)\/?(\?.*)?$/.exec(location.hash);
  if (was && MOVED[was[1]]) history.replaceState(null, '', `#/${MOVED[was[1]]}${was[2] || ''}`);
  // hidden for now (web/hiddenTabs.js): the Sky instead
  if (hiddenRoute(location.hash.replace(/^#\/?/, '').split(/[/?]/)[0])) history.replaceState(null, '', '#/sky');
  const raw = location.hash.replace(/^#\/?/, '');
  const [path, qs = ''] = raw.split('?');
  const parts = path.split('/').filter(Boolean).map((p) => {
    try { return decodeURIComponent(p); } catch { return p; }
  });
  const route = PAGES[parts[0]] ? parts[0] : 'sky';
  return { route, params: PAGES[parts[0]] ? parts.slice(1) : [], query: new URLSearchParams(qs) };
}

export function go(hash) {
  if (location.hash === hash) render();
  else location.hash = hash;
}
window.auroraGo = go;

async function render() {
  const my = ++seq;
  const { route, params, query } = parseHash();
  const page = PAGES[route];
  toggleMore(false);
  // a question asked by the page being left is answered "cancel"
  const dlg = $('#dlg');
  if (dlg.open) dlg.close('cancel');
  // a window whose page was still loading when another was asked for goes too
  for (const w of stage.querySelectorAll(':scope > .win')) if (w !== active?.win) w.remove();
  if (active) {
    try { active.ctl?.destroy?.(); } catch (err) { console.warn(err); }
    const old = active.win;
    active = null;
    if (motionOK() && old.isConnected) {
      old.style.width = `${old.getBoundingClientRect().width}px`;
      old.classList.add('leaving');
      setTimeout(() => old.remove(), 160);
    } else old.remove();
  }
  pending = new Set();
  opening = null;
  state.route = route;
  document.body.dataset.route = route;
  document.title = `${page.title} · Sentry Manager`;
  $('#where').textContent = page.title;
  markDock();
  skyFx.hold('video', false);

  const win = document.createElement('section');
  win.className = `win${page.chrome === false ? ' bare' : ' glass'}${page.wide ? ' wide' : ''} entering`;
  win.setAttribute('aria-labelledby', `title-${route}`);
  win.innerHTML = page.chrome === false
    ? `<h1 class="sr-only" id="title-${route}">${esc(page.title)}</h1><div class="win-body"></div>`
    : `<header class="win-head"><div class="win-titles"><p class="win-kicker">${icon(page.icon || 'sky')}<span>${esc(page.kicker || 'Sentry Manager')}</span></p><h1 id="title-${route}">${esc(page.title)}</h1><p class="win-sub muted" data-sub></p></div><div class="win-actions" data-actions></div></header><div class="win-body"></div>`;
  stage.append(win);
  requestAnimationFrame(() => requestAnimationFrame(() => win.classList.remove('entering')));
  const ctx = {
    win,
    body: win.querySelector('.win-body'),
    actions: win.querySelector('[data-actions]'),
    params,
    query,
    alive: () => my === seq,
    sub(text) {
      const el = win.querySelector('[data-sub]');
      if (el) el.textContent = text || '';
    },
    go
  };
  let mod = null;
  try {
    mod = (await page.load()).default;
  } catch (err) {
    console.warn(err);
    // (the browser keeps a module that failed to load as failed: only a reload fetches it again)
    if (my === seq) ctx.body.innerHTML = `<div class="empty"><h3>This page couldn’t load</h3><p class="muted">${esc(err.message)}</p><button class="btn" type="button" data-retry>Reload the page</button></div>`;
    ctx.body.querySelector('[data-retry]')?.addEventListener('click', () => location.reload());
  }
  let ctl = null;
  if (mod && my === seq) {
    opening = mod;
    try {
      ctl = await mod.mount(ctx);
    } catch (err) {
      if (my === seq) ctx.body.innerHTML = `<div class="empty"><h3>Something went wrong</h3><p class="muted">${esc(err.message)}</p><button class="btn" type="button" data-retry>Try again</button></div>`;
      ctx.body.querySelector('[data-retry]')?.addEventListener('click', () => render());
    }
  }
  if (my !== seq) {
    try { ctl?.destroy?.(); } catch { /* gone */ }
    win.remove();
    return;
  }
  opening = null;
  active = { route, ctl, win, page: mod || page };
}

window.addEventListener('hashchange', () => {
  // (back from the Viewer, Footage goes to the hour or recording that was pressed; asked first,
  // the page takes that place from the history when it is made)
  const back = comingBack();
  render();
  if (!back) window.scrollTo({ top: 0, behavior: 'instant' });
});

// the title-bar vehicle pickers, wherever they are
document.addEventListener('change', (e) => {
  if (e.target.matches('[data-vehicle-pick]')) {
    setVehicle(e.target.value);
  }
});
on('vehicle', () => {
  // (a page still loading the other vehicle's footage starts again too)
  if (!(active?.page || opening)?.vehicle) return;
  // a day or a recording of the other vehicle means nothing for this one
  if (parseHash().params.length) go(`#/${state.route}`);
  else render();
});

// ---------- live updates ----------
const live = $('#live');
function setLive(ok) {
  live.classList.toggle('on', ok);
  const t = ok ? 'Live updates on' : 'Live updates reconnecting';
  live.title = t;
  live.setAttribute('aria-label', t);
}
function busy() {
  const a = document.activeElement;
  return Boolean(document.querySelector('dialog[open]')) || Boolean(a && a.matches('input:not([type=checkbox]):not([type=radio]):not([type=range]), select, textarea') && stage.contains(a));
}
function deliver(topics) {
  if (!active?.ctl?.refresh) return;
  const want = active.page.topics || [];
  const hit = topics.filter((t) => want.includes(t));
  if (!hit.length) return;
  if (busy()) {
    hit.forEach((t) => pending.add(t));
    return;
  }
  // text highlighted in the window: the update waits for the highlight to go
  if (selecting(active.win)) {
    hit.forEach((t) => pending.add(t));
    liveDraw(active.win, flushPending, 'aurora:topics');
    return;
  }
  active.ctl.refresh(hit);
}
function flushPending() {
  if (!pending.size || busy() || !active?.ctl?.refresh) return;
  const list = [...pending];
  pending.clear();
  active.ctl.refresh(list);
}
document.addEventListener('focusout', () => {
  setTimeout(() => {
    if (pending.size && !busy() && active?.ctl?.refresh && !selecting(active.win)) {
      const list = [...pending];
      pending.clear();
      active.ctl.refresh(list);
    }
  }, 50);
});
let retry = 1000;
// the server keeps no replay: every stream after the first (the browser's own
// reconnect, or the one below) catches up once on what was missed meanwhile
let helloSeen = false;
const ALL_TOPICS = ['vehicles', 'inventory', 'notifications', 'bin', 'jobs'];
// Behind another tab a change is only noted: nobody sees the redraw, and a conversion sends one
// for every clip. Shown again, the window catches up on all of them in one go. The alerts' count
// stays live.
const missed = new Set();
async function heard(topics) {
  // every topic for the shared Viewer parts too (web/viewerExtras.js: "Car data in the Viewer")
  window.dispatchEvent(new CustomEvent('sentry:changed', { detail: { topics } }));
  if (!document.hidden) {
    await onTopics(topics);
    return;
  }
  for (const t of topics) missed.add(t);
  if (topics.includes('notifications')) await loadNotes().catch(() => {});
}
document.addEventListener('visibilitychange', () => {
  if (document.hidden || !missed.size) return;
  const topics = [...missed];
  missed.clear(); // (before the redraw: what changes meanwhile is a change of its own)
  onTopics(topics);
});
async function onTopics(topics) {
  if (topics.some((t) => ['vehicles', 'inventory', 'bin'].includes(t))) await loadVehicles().catch(() => {});
  if (topics.includes('notifications')) await loadNotes().catch(() => {});
  if (topics.includes('jobs')) refreshJobsBadge();
  deliver(topics);
}
function connect() {
  const es = new EventSource('/api/events');
  es.addEventListener('hello', () => {
    setLive(true);
    retry = 1000;
    if (helloSeen) {
      heard(ALL_TOPICS);
      // (the server may be a newer one now: web/critical.js looks, and says when this page is the old one)
      window.dispatchEvent(new Event('sentry-live-again'));
    }
    helloSeen = true;
  });
  es.addEventListener('changed', async (e) => {
    let topics = [];
    try { ({ topics } = JSON.parse(e.data)); } catch { return; }
    if (topics.includes('interface')) {
      location.reload();
      return;
    }
    await heard(topics);
  });
  es.addEventListener('error', () => {
    setLive(false);
    if (es.readyState === EventSource.CLOSED) {
      setTimeout(connect, retry);
      retry = Math.min(retry * 2, 30000);
      // still signed in?
      fetch('/api/auth/me', { credentials: 'same-origin' }).then((r) => r.json()).then((me) => {
        if (!me.user) location.href = `/login?next=${encodeURIComponent(location.pathname + location.hash)}`;
      }).catch(() => {});
    }
  });
}

// ---------- top bar ----------
function tick() {
  const el = $('#clock');
  const d = new Date();
  el.textContent = d.toLocaleTimeString(undefined, hourOpts({ minute: '2-digit' }));
  el.dateTime = d.toISOString();
}
setInterval(tick, 30000);
on('clock', tick);
$('#signout').addEventListener('click', async () => {
  await api('/api/auth/logout', { body: {} }).catch(() => {});
  location.href = '/login';
});

// ---------- the server's bars at the top of the page ----------
// web/critical.js may show a red critical-update bar (fixed at the top) and an
// amber startup-check bar (in the page, it scrolls away), and after an update a
// bar that offers a reload. The fixed top bar moves down under them (--bars-top)
// instead of hiding behind them.
let barsRaf = 0;
function fitUnderBars() {
  barsRaf = 0;
  let y = 0;
  for (const id of ['sentry-critical-update', 'sentry-health-bar', 'sentry-app-updated']) {
    const el = document.getElementById(id);
    if (el) y = Math.max(y, el.getBoundingClientRect().bottom);
  }
  document.documentElement.style.setProperty('--bars-top', `${Math.max(0, Math.round(y))}px`);
}
const fitUnderBarsSoon = () => { if (!barsRaf) barsRaf = requestAnimationFrame(fitUnderBars); };
new MutationObserver(fitUnderBarsSoon).observe(document.body, { childList: true });
addEventListener('scroll', fitUnderBarsSoon, { passive: true });
addEventListener('resize', fitUnderBarsSoon);
fitUnderBars();

// ---------- keyboard ----------
let chord = 0;
document.addEventListener('keydown', (e) => {
  if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey) return;
  if (e.target.closest?.('input, select, textarea, [contenteditable]') || document.querySelector('dialog[open]')) return;
  if (e.key === 'Escape' && !more.hidden) {
    toggleMore(false);
    return;
  }
  if (chord && Date.now() - chord < 1200) {
    chord = 0;
    const hit = DOCK.find((d) => d !== '|' && d[3] === e.key.toLowerCase()) || SUB_KEYS.find((d) => d[2] === e.key.toLowerCase());
    if (hit) {
      e.preventDefault();
      go(`#/${hit[0]}`);
    }
    return;
  }
  if (e.key === 'g' && state.route !== 'viewer') {
    chord = Date.now();
    return;
  }
  if (e.key === '?') {
    e.preventDefault();
    infoDialog('Keyboard shortcuts', `<table class="keys"><tbody>
      ${DOCK.filter((d) => d !== '|').map(([route, label, , key]) => `<tr><td><kbd>g</kbd> <kbd>${esc(key)}</kbd></td><td>${esc(LONG[route] || label)}</td></tr>`).join('')}
      ${SUB_KEYS.map(([, label, key]) => `<tr><td><kbd>g</kbd> <kbd>${esc(key)}</kbd></td><td>${esc(label)}</td></tr>`).join('')}
      <tr><td><kbd>?</kbd></td><td>This list</td></tr>
      <tr><td colspan="2" class="muted small">Viewer: <kbd>Space</kbd> play/pause · <kbd>←</kbd> <kbd>→</kbd> 5 s · <kbd>,</kbd> <kbd>.</kbd> one frame · <kbd>[</kbd> <kbd>]</kbd> previous/next clip · <kbd>-</kbd> <kbd>+</kbd> speed · <kbd>1</kbd>–<kbd>6</kbd> focus a camera, <kbd>0</kbd> all · <kbd>t</kbd> telemetry · <kbd>m</kbd> mirror the rear view · <kbd>f</kbd> full screen</td></tr>
      <tr><td colspan="2" class="muted small">Footage: <kbd>←</kbd> <kbd>→</kbd> move along the filmstrip of days.</td></tr>
    </tbody></table>`);
  }
});

// thumbnails that fail show the sky instead (no inline handlers: CSP)
document.addEventListener('error', (e) => {
  const img = e.target;
  if (img instanceof HTMLImageElement && img.classList.contains('thumb-img')) img.classList.add('broken');
}, true);

// ---------- start ----------
renderDock();
(async () => {
  // at the same time, each under the reads' time limit, so the first page never waits long
  const settings = api('/api/settings').then((s) => {
    state.power = s.power || null;
    clockPref.h24 = Boolean(s.appearance?.clock24);
  }, (err) => {
    if (err.status !== 401) toast(err.message, 'bad');
  });
  await Promise.all([settings, loadVehicles().catch(() => {}), loadNotes().catch(() => {})]);
  tick();
  refreshJobsBadge();
  await render();
  connect();
  // after an update, once: what changed since this account last looked (./whatsnew.js)
  import('/web/changelog.js').then((m) => m.whatsNewOnce((builds) => import('./whatsnew.js').then((w) => w.showWhatsNew(builds)))).catch(() => {});
})();

// remembered between visits: nothing else to restore
store.set('lastVisit', Date.now());

// Footage thumbnails flip through their recording under the mouse (web/scrub.js)
import('/web/scrub.js').then((m) => m.hoverFrames(document.body, '.frame-pic, .rec-pic, .dh-pic')).catch(() => {});
// saved by converting, month by month, wherever a page puts a placeholder (web/savingsChart.js)
import('/web/savingsChart.js').then((m) => m.watchSavingsCharts(document.body)).catch(() => {});
// the hidden Nerd settings: tap Version seven times on the Settings page (web/nerd.js)
import('/web/nerd.js').then((m) => m.watchNerdUnlock(document.body)).catch(() => {});
