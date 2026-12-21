import { plural } from './format.js';
export function binNote(policy) {
  return policy?.enabled && Number(policy.binDays) > 0
    ? `Your cleanup rule deletes items for good ${plural(policy.binDays, 'day')} after they arrive here. Restore them before then.`
    : Number(policy?.binDays) > 0
      ? `Scheduling is off. Running cleanup manually permanently deletes eligible items after ${plural(policy.binDays, 'day')}.`
      : 'Automatic expiry is off. You can restore these files or delete them permanently.';
}
export function expiresIn(item, policy, now = Date.now()) {
  return !item.held && policy?.enabled && Number(policy.binDays) > 0 && Number.isFinite(Number(item.trashedAt))
    ? Math.max(
        0,
        Math.ceil((Number(item.trashedAt) + policy.binDays * 86400000 - Number(now)) / 86400000),
      )
    : null;
}
