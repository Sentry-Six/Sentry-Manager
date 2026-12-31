import { esc, sheet, act, scope } from '../core.js';
import { countText, ago } from '../format.js';
import { noteTone } from '../status.js';
import { icon } from '../icons.js';
import { alertLink } from '/web/alertLinks.js';
// where each alert is dealt with, in this interface
const PLACE = {
  encoder: () => '#/encoder',
  bin: () => '#/bin',
  vehicle: (id) => '#/settings/vehicle/' + encodeURIComponent(id),
  server: () => '#/health/server',
  health: () => '#/health',
  updates: () => '#/settings/updates',
  footage: () => '#/footage',
  account: () => '#/settings/account',
};
/** open: (vehicleId, href) shows that page for that vehicle (main.js openFor). */
export async function notifications(anchor, current = () => null, open = null) {
  const el = document.createElement('section');
  el.innerHTML = '<h2 tabindex="-1">Notifications</h2><div data-messages></div>';
  const messages = el.querySelector('[data-messages]');
  const close = sheet(el, { anchor, label: 'Notifications' });
  const flow = scope(() => [current()?.id], { alive: () => el.isConnected });
  const { api } = flow;
  flow.signal.addEventListener('abort', close, { once: true });
  // (dismissed for everyone, so by an admin only)
  const admin = await api('/api/auth/me').then((me) => me.role === 'admin', () => false);
  const linkHtml = (n) => {
    const to = alertLink(n, { admin });
    return to
      ? `<a class="btn" href="${esc(PLACE[to.target](to.vehicleId))}" data-go data-vehicle="${esc(to.vehicleId || '')}">${esc(to.label)}</a>`
      : '';
  };
  async function draw() {
    messages.innerHTML = '<p role="status">Loading notifications…</p>';
    let data;
    try {
      data = await api('/api/notifications');
    } catch (error) {
      if (!flow.alive()) return;
      messages.innerHTML = `<p role="alert">${esc(error.message)}</p><button data-retry>Try again</button>`;
      return;
    }
    if (!flow.alive()) return;
    messages.innerHTML =
      (data.notifications || [])
        .map(
          (n) =>
            `<article class="health-check note-row"><span class="attention-icon ${n.resolvedAt ? '' : noteTone(n)}">${icon(n.resolvedAt ? 'info' : noteTone(n) === 'bad' ? 'error' : noteTone(n) === 'warn' ? 'warning' : 'info')}</span><div><h3>${esc(countText(globalThis.SentryUnits?.text?.(n.title) || n.title))}</h3><p>${esc(countText(globalThis.SentryUnits?.text?.(n.message) || n.message || ''))}</p><p>${ago(n.createdAt)}${n.resolvedAt ? ' · Resolved' : ''}</p><div class="note-actions">${linkHtml(n)}${!n.resolvedAt && admin ? `<button data-dismiss="${esc(n.id)}">Dismiss</button>` : ''}</div></div></article>`,
        )
        .join('');
    if (!data.notifications?.length) messages.innerHTML = '<p>Nothing needs you right now.</p>';
    const ids = data.notifications.filter((n) => !n.readAt).map((n) => n.id);
    if (ids.length) await api('/api/notifications/read', { body: { ids } });
  }
  el.onclick = act(async (e) => {
    if (e.target.closest('[data-retry]')) {
      el.querySelector('h2').focus();
      await draw();
      return;
    }
    const go = e.target.closest('[data-go]');
    // (with Ctrl or a middle press the link opens in a tab of its own)
    if (go && open && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
      e.preventDefault();
      close();
      open(go.dataset.vehicle || null, go.getAttribute('href'));
      return;
    }
    const b = e.target.closest('[data-dismiss]');
    if (b && admin) {
      await api('/api/notifications/' + b.dataset.dismiss + '/dismiss', {
        body: {},
      });
      await draw();
    }
  });
  await draw();
  return close;
}
