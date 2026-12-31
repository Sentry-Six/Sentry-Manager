// One button on an open alert, to the page where it is dealt with (web/alertLinks.js says which;
// here are this interface's own addresses). Notifications and the Sky's Attention list draw it.
import { alertLink } from '/web/alertLinks.js';
import { esc, state, setVehicle, store } from './core.js';

const HREF = {
  encoder: () => '#/encoder',
  bin: () => '#/bin',
  vehicle: (id) => `#/settings/vehicles/${encodeURIComponent(id)}`,
  server: () => '#/sky?show=server',
  health: () => '#/health',
  updates: () => '#/settings/updates',
  footage: () => '#/footage',
  account: () => '#/account'
};

/** The button's HTML, '' without one. here: a target the page shows itself. */
export function alertButton(n, { admin = false, here = '' } = {}) {
  const to = alertLink(n, { admin });
  if (!to || to.target === here || !HREF[to.target]) return '';
  return `<a class="btn sm" href="${esc(HREF[to.target](to.vehicleId))}" data-alert-to="${esc(to.target)}" data-alert-car="${esc(to.vehicleId || '')}">${esc(to.label)}</a>`;
}

/** At a click: the alert's vehicle is the one the page it opens shows. */
export function pickAlertCar(e) {
  const a = e.target.closest?.('[data-alert-to]');
  const id = a?.dataset.alertCar;
  if (!id || !state.vehicles.some((v) => v.id === id)) return;
  // (the Recycle Bin keeps a vehicle of its own, unless it shows them all)
  if (a.dataset.alertTo === 'bin' && store.get('bin-scope', 'all') !== 'all') store.set('bin-scope', id);
  setVehicle(id);
}
