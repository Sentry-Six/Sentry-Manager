// The button under an alert that opens the page where it is dealt with
// (Notifications and the Dashboard; web/alertLinks.js says which page it is).
import { alertLink } from '/web/alertLinks.js';
import { h, pickCar } from './core.js';

const HREF = {
  encoder: () => '#/encoder',
  bin: () => '#/bin',
  vehicle: (id) => `#/settings/vehicles?edit=${encodeURIComponent(id)}`,
  server: () => '#/dashboard',
  health: () => '#/health',
  updates: () => '#/settings/updates',
  footage: () => '#/footage',
  account: () => '#/account'
};

/** The button's HTML, '' for an alert without a page. `here`: the target this page is itself. */
export function alertButton(n, admin, here = '') {
  const to = alertLink(n, { admin });
  if (!to || to.target === here || !HREF[to.target]) return '';
  return `<a class="btn sm" href="${h(HREF[to.target](to.vehicleId))}"${to.vehicleId ? ` data-alert-car="${h(to.vehicleId)}"` : ''}>${h(to.label)}</a>`;
}

/** The alert's own car is the chosen one before its page opens. Called once for a page's list. */
export function wireAlertButtons(root) {
  root.addEventListener('click', (e) => {
    const link = e.target.closest('[data-alert-car]');
    // (opened in another tab: this one keeps its car)
    if (link && !e.ctrlKey && !e.metaKey && !e.shiftKey) pickCar(link.dataset.alertCar);
  });
}
