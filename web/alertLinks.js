// Where an alert is dealt with, the same in every interface: from a notification of
// /api/notifications to the words of one button and a target. Each interface turns the
// target into its own address (and picks the vehicle first when there is one).
//
//   const to = alertLink(n, { admin: me.role === 'admin' });
//   if (to) html += `<a class="btn" href="${esc(HREF[to.target](to.vehicleId))}">${esc(to.label)}</a>`;

/** The targets an interface needs an address for. */
export const ALERT_TARGETS = ['encoder', 'bin', 'vehicle', 'server', 'health', 'updates', 'footage', 'account'];

const LINKS = {
  conversion: ['encoder', 'Open the Encoder'],
  storage: ['bin', 'Open the Recycle Bin'],
  share: ['vehicle', 'Open the vehicle\'s settings'],
  server: ['server', 'See the server\'s numbers'],
  health: ['health', 'Open Health'],
  update: ['updates', 'Open Updates'],
  archive: ['footage', 'Open Footage'],
  security: ['account', 'Open Account']
};
// what a watch-only account can open and use
const FOR_ALL = ['server', 'footage', 'account'];

/**
 * { label, target, vehicleId } for an open alert, else null: a kind without a page, one that is
 * over, or a page this account cannot use. vehicleId is null for an alert of no single vehicle.
 */
export function alertLink(n, { admin = false } = {}) {
  if (!n || n.resolvedAt || !Object.hasOwn(LINKS, n.kind)) return null;
  let [target, label] = LINKS[n.kind];
  // (a full share is a "share" alert too, but room is made in the Recycle Bin)
  if (n.kind === 'share' && String(n.dedupeKey || '').startsWith('readonly:') && /: share is full$/.test(String(n.title || ''))) [target, label] = LINKS.storage;
  const vehicleId = n.vehicleId || null;
  if (target === 'vehicle' && !vehicleId) return null;
  if (!admin && !FOR_ALL.includes(target)) return null;
  return { label, target, vehicleId };
}
