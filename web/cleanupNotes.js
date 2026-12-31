// What a vehicle's cleanup policy does to its Recycle Bin, in the same words in every
// interface: the note on the Recycle Bin page and the question before "Run now". A policy
// that is on and has "Empty the Recycle Bin after" set deletes old items for good by itself.

const days = (n) => `${Number(n)} day${Number(n) === 1 ? '' : 's'}`;
const emptiesAfter = (policy) => (policy?.enabled && Number(policy.binDays) > 0 ? Number(policy.binDays) : 0);

const KEPT = 'Nothing here is deleted by itself. Restore puts recordings back exactly where they were; only Delete forever and Empty free the space.';

/**
 * The Recycle Bin page's note, as plain text (escape it), from [{ name, policy }] of the vehicles
 * shown; policy null when it could not be read. auto: items may be deleted without being asked.
 */
export function binNote(list) {
  const auto = list.filter((x) => emptiesAfter(x.policy));
  const unread = list.filter((x) => !x.policy);
  if (!auto.length && !unread.length) return { auto: false, text: KEPT };
  const words = [];
  if (auto.length && list.length === 1) words.push(`The cleanup policy deletes items for good ${days(auto[0].policy.binDays)} after they arrive here.`);
  else if (auto.length) words.push(`The cleanup policies delete items for good some time after they arrive here: ${auto.map((x) => `${x.name} after ${days(x.policy.binDays)}`).join(', ')}.`);
  if (unread.length) words.push(`The cleanup policy${list.length > 1 ? ` of ${unread.map((x) => x.name).join(', ')}` : ''} could not be read, so it may delete old items here for good.`);
  words.push('Restore what you want to keep before then: it goes back exactly where it was.');
  return { auto: true, text: words.join(' ') };
}

/** binNote for these vehicles, with their policies read by the interface's own api(). */
export async function readBinNote(vehicles, api) {
  return binNote(await Promise.all(vehicles.map(async (v) => {
    try {
      return { name: v.name, policy: (await api(`/api/vehicles/${encodeURIComponent(v.id)}/policy`)).policy || null };
    } catch {
      return { name: v.name, policy: null };
    }
  })));
}

/** The "Run now" question's line about what that run deletes for good ('' when it deletes nothing). */
export function emptyLine(binDays) {
  return Number(binDays) > 0 ? `<p>Items already in the Recycle Bin older than ${days(binDays)} will be deleted for good. This cannot be undone.</p>` : '';
}

/** After Protect: how many recordings the server no longer knew by that id ('' for none). */
export function missingText(missing) {
  const n = Number(missing) || 0;
  if (n <= 0) return '';
  return ` ${n.toLocaleString()} changed since the page was loaded and ${n === 1 ? 'stays as it was' : 'stay as they were'}: refresh and try again.`;
}

/** After a restore the server answered with protected: true. */
export const KEPT_SAFE = ' What came back is protected now, so cleanup leaves it alone.';

/** Why a cleanup left old items in the Recycle Bin (its lastResult.binWaits), after its last run. */
export const BIN_WAITS = ' Old items in the Recycle Bin wait: the server was off for days or its date jumped, so they are deleted once it has run for a day.';

/** A policy that is on and has not run yet: when it first does, as plain text ('' for any other). */
export function firstRunText(policy) {
  if (!policy?.enabled || policy.lastRunAt || policy.lastResult?.error) return '';
  return `It has not run yet: the first run is the next time the server's clock reaches ${policy.runAt}.`;
}

/** "Delete through this date" with nothing to move but recordings that came later (arrivedLater). */
export const CAME_LATER = 'What is there came after that day, from before the car set its clock, so it stays.';

/** How many recordings "Delete through this date" leaves for that ('' for none). */
export function laterText(later) {
  const n = Number(later) || 0;
  if (n <= 0) return '';
  return ` ${n.toLocaleString()} recording${n === 1 ? '' : 's'} from before the car set its clock came after that day and stay${n === 1 ? 's' : ''}.`;
}

/**
 * What a run did, for the message after it (waits: the run's binWaits; bin: the run's answer, whose
 * emptied and binFailed count the old Recycle Bin items deleted and not deleted; an older server
 * sends neither).
 */
export function ranText(moved, binDays, waits, bin = null) {
  const n = Number(moved) || 0;
  const emptied = Number(bin?.emptied) || 0;
  const failed = Number(bin?.binFailed) || 0;
  const items = (x) => `${x.toLocaleString()} old item${x === 1 ? '' : 's'}`;
  if (emptied || failed) {
    const words = n ? [`${n.toLocaleString()} recording${n === 1 ? '' : 's'} moved to the Recycle Bin.`] : [];
    if (emptied) words.push(`${items(emptied)} deleted from the Recycle Bin for good.`);
    if (failed) words.push(`${items(failed)} in the Recycle Bin could not be deleted: the server log says why.`);
    return words.join(' ');
  }
  if (!n && waits) return 'Nothing was deleted from the Recycle Bin yet: the server was off for days or its date jumped, so old items wait until it has run for a day.';
  if (!n && Number(binDays) > 0 && Number.isFinite(bin?.emptied)) return `Nothing to move, and nothing in the Recycle Bin older than ${days(binDays)}.`;
  if (!n && Number(binDays) > 0) return `Items older than ${days(binDays)} were cleared from the Recycle Bin.`;
  return `${n.toLocaleString()} recording${n === 1 ? '' : 's'} moved to the Recycle Bin.`;
}

/** For the questions before footage is moved to the Recycle Bin, and the message after: no space is free yet. Plain text. */
export const SPACE_LATER = 'The space comes free when the Recycle Bin is emptied.';

/**
 * The opening words before "120 recordings (300 GB) to the Recycle Bin." from a policy's preview.
 * `policy`: the saved one the preview belongs to; `on`: the page's own words for a rule that is
 * on. Off, only "Run now" moves anything. { off, text }: off: not a warning (no amber).
 */
export function nextRunWords(policy, on = 'With the saved settings the next run moves') {
  if (policy?.enabled) return { off: false, text: on };
  return { off: true, text: 'This rule is off, so nothing is moved by itself. Turned on, it would move' };
}
