import { plural } from './format.js';
export function binNote(policy) {
  return policy?.enabled && Number(policy.binDays) > 0
    ? `Cleanup can delete items for good ${plural(policy.binDays, 'day')} after they arrive here. An administrator can restore them before then.`
    : Number(policy?.binDays) > 0
      ? `Scheduling is off. Running cleanup manually permanently deletes eligible items after ${plural(policy.binDays, 'day')}.`
      : 'Automatic expiry is off. An administrator can restore these files or delete them permanently.';
}
export function expiresIn(item, policy, now = Date.now()) {
  return !item.held && policy?.enabled && Number(policy.binDays) > 0 && Number.isFinite(Number(item.trashedAt))
    ? Math.max(
        0,
        Math.ceil((Number(item.trashedAt) + policy.binDays * 86400000 - Number(now)) / 86400000),
      )
    : null;
}
