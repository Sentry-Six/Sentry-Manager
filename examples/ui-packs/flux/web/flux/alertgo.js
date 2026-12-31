// The button under an alert that opens the page where it is dealt with
// (Notifications and the Overview; web/alertLinks.js says which page it is).
import { alertLink } from '/web/alertLinks.js';
import { esc, setVehicle } from './core.js';

const HREF = {
  encoder: () => '#/encoder',
  bin: () => '#/bin',
  vehicle: (id) => `#/settings/vehicles?edit=${encodeURIComponent(id)}`,
  server: () => '#/overview',
  health: () => '#/health',
  updates: () => '#/settings/updates',
  footage: () => '#/footage',
  account: () => '#/account'
};

/** The button's HTML, '' for an alert without a page. `here`: the target this page is itself. */
export function alertButton(n, admin, here = '') {
  const to = alertLink(n, { admin });
  if (!to || to.target === here || !HREF[to.target]) return '';
  return `<a class="btn sm" href="${esc(HREF[to.target](to.vehicleId))}"${to.vehicleId ? ` data-alert-car="${esc(to.vehicleId)}"` : ''}>${esc(to.label)}</a>`;
}

/** The alert's own vehicle is the chosen one before its page opens. Called once for a page's list. */
export function wireAlertButtons(root) {
  root.addEventListener('click', (e) => {
    const link = e.target.closest('[data-alert-car]');
    // (opened in another tab: this one keeps its vehicle)
    if (link && !e.ctrlKey && !e.metaKey && !e.shiftKey) setVehicle(link.dataset.alertCar);
  });
}
