// Words and small helpers the Footage and Recycle Bin pages of every interface share: a drive that
// runs past midnight, a drive (disk) that is not mounted, an item whose files are elsewhere, and
// Undo after a move to the Recycle Bin.

import { KEPT_SAFE } from './cleanupNotes.js';

const n = (x, one, many = `${one}s`) => `${(Number(x) || 0).toLocaleString()} ${Number(x) === 1 ? one : many}`;

/** The last day a recording has clips of: a drive can run past midnight, its `day` is the first. */
export function lastDay(r) {
  const end = String(r?.end || '').slice(0, 10);
  return /^\d{4}-\d\d-\d\d$/.test(end) && end > r.day ? end : r.day;
}

/** What "select this day" takes: never a recording that has clips of the next day too. */
export function ofOneDay(recs) {
  const list = recs.filter((r) => lastDay(r) === r.day);
  return { list, left: recs.length - list.length };
}

const CHANGED = 'The recordings changed. Refresh Footage and try again.';

/** Count the same IDs the move will send. Both routes accept at most 1 MiB, including the CAN choice. */
export async function previewMove(api, base, ids, active) {
  if (new TextEncoder().encode(JSON.stringify({ ids, withCan: true })).length > 1024 * 1024) {
    throw new Error('Too many recordings for one move. Choose fewer days or recordings.');
  }
  const preview = await api(`${base}/trash-preview`, { body: { ids }, previewWhile: active });
  if (preview.recordings !== ids.length) throw new Error(CHANGED);
  return preview.can;
}

/** The day preview counts whole recordings but does not name them. Match that count and size
 * against the inventory before asking. Only the minutes across midnight need the day route. */
export async function previewDayMove(api, base, target, timeZone, active) {
  const { day, through, category } = target;
  const preview = await api(`${base}/trash-days`, { body: { ...target, preview: true, crossing: true }, previewWhile: active });
  if (!active()) return;
  if (!Number.isSafeInteger(preview.recordings) || preview.recordings < 0) throw new Error(CHANGED);
  if (!preview.recordings) return { ...preview, ids: [], can: null };
  const total = preview.recordings + (preview.protected || 0) + (preview.continuing || 0) + (preview.arrivedLater || 0);
  const ids = [];
  let bytes = 0, clock;
  for (let offset = 0; offset < total;) {
    const query = new URLSearchParams({ category, [through ? 'to' : 'date']: day, limit: 500, offset });
    const page = await api(`${base}/recordings?${query}`, { previewWhile: active });
    if (!active()) return;
    if (page.error) throw new Error(page.error);
    if (page.total !== total || !page.recordings?.length) throw new Error(CHANGED);
    offset += page.recordings.length;
    for (const r of page.recordings) {
      if ((through ? r.day > day : r.day !== day) || (category !== 'all' && r.category !== category)) throw new Error(CHANGED);
      if (r.protected || lastDay(r) > day) continue;
      // A date from before the car set its clock goes by arrival in the vehicle's time zone.
      if (through && day >= '2018-10-01' && r.arrivedMs) {
        clock ||= new Intl.DateTimeFormat('en', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit' });
        const at = Object.fromEntries(clock.formatToParts(r.arrivedMs).map(p => [p.type, p.value]));
        if (`${at.year}-${at.month}-${at.day}` > day) continue;
      }
      ids.push(r.id);
      bytes += r.bytes;
    }
  }
  if (ids.length !== preview.recordings || new Set(ids).size !== ids.length || bytes !== preview.bytes) throw new Error(CHANGED);
  const can = await previewMove(api, base, ids, active);
  // The day route may count unrelated CAN logs through the date. Only offer the ID route's count.
  const crossing = preview.crossing && { ...preview.crossing, can: null };
  return { ...preview, ids, can, crossing };
}

/** Why `left` recordings of a day were not selected with it ('' for none). */
export function leftText(left) {
  if (!left) return '';
  return `${n(left, 'recording')} of that day run${left === 1 ? 's' : ''} on into the next day, so ${left === 1 ? 'it is' : 'they are'} not selected. Select ${left === 1 ? 'it' : 'them'} yourself to take all of it, or use Delete this day for the minutes of that day.`;
}

/**
 * The box in "Delete this day" / "Delete through this date" for the minutes of that day in drives
 * that run past midnight (preview.crossing), '' when there are none. bytes: the interface's own.
 * Unticked, unless nothing else of the day can move: then the question is about them alone.
 * box, note: the interface's classes.
 */
export function crossingHtml(preview, through, bytes, { box = 'check', note = 'muted small' } = {}) {
  const c = preview?.crossing;
  if (!c) return '';
  const alone = !preview.recordings;
  const more = !alone && c.can?.logs > (preview.can?.logs || 0) ? ` With the CAN data ticked too, ${n(c.can.logs, 'CAN log')} in all.` : '';
  return `<label class="${box} can-with"><input type="checkbox" data-crossing${alone ? ' checked' : ''}> ${alone ? 'Move' : 'Also move'} the ${n(c.minutes, 'minute')} (${bytes(c.bytes)}) of ${through ? 'that day and older' : 'that day'} in ${n(c.recordings, 'drive')} that run${c.recordings === 1 ? 's' : ''} past midnight</label>
      <p class="${note} can-with-note">The rest of ${c.recordings === 1 ? 'that drive stays' : 'those drives stays'} where it is.${more}</p>`;
}
export const crossingChecked = () => Boolean(document.querySelector('[data-crossing]')?.checked);

/** The recordings that stay because they run on into the next day, as a sentence ('' for none). The
 *  drives crossingHtml asks about are not among them: an event that runs past midnight is. */
export function runsOnText(preview) {
  const left = (preview.crossing ? preview.crossing.staying : preview.continuing) || 0;
  return left ? ` ${n(left, 'recording')} that run${left === 1 ? 's' : ''} on into the next day stay${left === 1 ? 's' : ''}.` : '';
}

/** What is being moved, for the message after it: "3 recordings (2 GB) and 4 minutes of …". */
export function movingText(out, bytes) {
  const c = out.crossing;
  const parts = [];
  if (out.recordings || !c) parts.push(`${n(out.recordings, 'recording')} (${bytes(out.bytes)})`);
  if (c) parts.push(`${n(c.minutes, 'minute')} (${bytes(c.bytes)}) of ${n(c.recordings, 'drive')} past midnight`);
  return parts.join(' and ');
}

/**
 * Draws a scrolling list of days anew (draw) and keeps it where it was: the row just pressed (day),
 * else the first one in sight, stays in its place, and so does the keyboard focus. The first time
 * it is drawn the chosen day is brought into sight. Rows are [data-day]; only the list scrolls.
 */
export function keepPlace(list, day, draw) {
  const rows = () => [...list.querySelectorAll('[data-day]')];
  const box = list.getBoundingClientRect();
  const had = rows();
  const seen = had.map((r) => ({ day: r.dataset.day, at: r.getBoundingClientRect() }))
    .filter(({ at }) => at.bottom > box.top && at.top < box.bottom && at.right > box.left && at.left < box.right);
  const mark = seen.find((x) => x.day === day) || seen[0];
  const focused = had.find((r) => r === document.activeElement)?.dataset.day;
  const { scrollTop, scrollLeft } = list;
  draw();
  const row = (d) => rows().find((r) => r.dataset.day === d);
  if (!had.length) {
    const r = day && row(day)?.getBoundingClientRect();
    if (r) {
      const now = list.getBoundingClientRect();
      list.scrollTop += r.top - now.top - (list.clientHeight - r.height) / 2;
      list.scrollLeft += r.left - now.left - (list.clientWidth - r.width) / 2;
    }
    return;
  }
  list.scrollTop = scrollTop;
  list.scrollLeft = scrollLeft;
  const r = mark && row(mark.day)?.getBoundingClientRect();
  if (r) {
    const now = list.getBoundingClientRect();
    list.scrollTop += (r.top - now.top) - (mark.at.top - box.top);
    list.scrollLeft += (r.left - now.left) - (mark.at.left - box.left);
  }
  if (focused !== undefined && document.activeElement === document.body) row(focused)?.focus({ preventScroll: true });
}

/**
 * Another day was picked in a list that stays in sight beside it (pane, position: sticky): a page
 * scrolled down in the day before goes to the start of the new one, where the pane has not moved.
 * The box around both needs a min-height of the window below the pane's top, so that a short day
 * (or one still loading) cannot pull the page, and the pane with it, up.
 */
export function toDayStart(pane) {
  const css = getComputedStyle(pane);
  if (css.position !== 'sticky') return;
  const start = Math.ceil(pane.parentElement.getBoundingClientRect().top + window.scrollY - (parseFloat(css.top) || 0));
  if (window.scrollY > start) window.scrollTo({ top: start, behavior: 'instant' });
}

/** Scans wait for a drive the footage was on: someone can say it is not coming back. */
export const driveGone = (error) => /^The drive .* is not mounted\./.test(error || '');
export const DRIVE_GONE = {
  button: 'This drive is gone for good',
  title: 'Is this drive gone for good?',
  body: '<p>The footage list stops waiting for it: its recordings leave the list and new ones show again. Nothing is deleted from any drive, and if it is plugged in again its recordings come back.</p>',
  ok: 'It is gone for good'
};
/** Asks, then tells the server; whether it was said. ask: the interface's own question. */
export async function sayDriveGone(vehicleId, api, ask) {
  if (!(await ask(DRIVE_GONE))) return false;
  await api(`/api/vehicles/${encodeURIComponent(vehicleId)}/scan`, { body: { driveGone: true } });
  return true;
}

/** Delete refused because the item's files are not in this Recycle Bin (footage/bin.rs not_here). */
export const filesElsewhere = (err) => /files are not in the Recycle Bin of .* current folder/.test(err?.message || '');
/** Then: take its row off the list, if asked to. Whether it was. label: as HTML. */
export async function offTheList(id, label, api, ask) {
  if (!(await ask({
    title: 'Remove it from the list?',
    body: `<p>The files of <b>${label}</b> are not in the Recycle Bin of the vehicle's current folder or share, so there is nothing here to delete or restore.</p><p>Removing it takes only this line off the list. No file is deleted: if the files are still in an earlier folder or share, they stay there, and setting the vehicle back to it lists them again.</p>`,
    ok: 'Remove from the list'
  }))) return false;
  await api(`/api/bin/${encodeURIComponent(id)}/delete`, { body: { confirm: true, listOnly: true } });
  return true;
}

// a server's reason inside a longer line: without its own full stop
const reason = (err) => String(err?.message || err || 'unknown error').replace(/\.\s*$/, '');
// (the classic pages' api() gives the ended sign-in no number, only these words)
const signedOut = (err) => err?.status === 401 || err?.message === 'Signed out';

/** How long the message with Undo stays (a plain one goes sooner). */
export const UNDO_MS = 10000;
/**
 * Undo after "Move to the Recycle Bin": puts back what was just moved. recs: the recordings asked
 * for; ids: the bin items they became (the answer's `items`); api: the interface's own.
 * Never throws: { ok, text } to say, ok false when something stayed in the bin; null when
 * the sign-in ended (the page goes to it). Read the lists again after it.
 *
 *   toast(text, { action: { label: 'Undo', run: async () => {
 *     const back = await undoMove(v.id, recs, out.items || [], api);
 *     if (back) { toast(back.text, ...); if (alive) reload(); }
 *   } } })
 */
export async function undoMove(vehicleId, recs, ids, api) {
  // by id, never by name: two events that begin with the same clip have the same name in the bin
  let restored = 0, conflicts = 0, missing = 0, failed = 0, error = '', refused = 0, why = '', safe = '';
  let mine;
  try {
    const { items } = await api(`/api/bin?vehicle=${encodeURIComponent(vehicleId)}&brief=1`);
    mine = items.filter((i) => ids.includes(i.id));
  } catch (err) {
    return signedOut(err) ? null : { ok: false, text: `Undo did not work: ${reason(err)}. It is still in the Recycle Bin.` };
  }
  if (!mine.length) return { ok: false, text: 'It is not in the Recycle Bin any more.' };
  for (const i of mine) {
    // each item on its own: one refused does not hide the ones that worked
    try {
      const r = await api(`/api/bin/${encodeURIComponent(i.id)}/restore`, { body: {} });
      restored += Number(r?.restored) || 0;
      conflicts += Number(r?.conflicts) || 0;
      missing += Number(r?.missing) || 0;
      failed += Number(r?.failed) || 0;
      if (r?.failed && !error) error = r.error || '';
      if (r?.protected) safe = KEPT_SAFE;
    } catch (err) {
      if (signedOut(err)) return null;
      refused += 1;
      why ||= reason(err);
    }
  }
  const stayed = [
    conflicts ? `${n(conflicts, 'file')} could not be, because a file with that name exists` : '',
    missing ? `${n(missing, 'file')} ${missing === 1 ? 'was' : 'were'} not found in the Recycle Bin` : '',
    failed ? `${n(failed, 'file')} could not be moved back: ${reason(error)}` : '',
    refused ? `${n(refused, 'recording')} could not be restored: ${why}` : ''
  ].filter(Boolean).join('. ');
  // (deleted for good, or put back on another page, since the move)
  const lost = ids.length - mine.length;
  const lostText = lost ? ` ${n(lost, 'recording')} ${lost === 1 ? 'was' : 'were'} not in the Recycle Bin any more.` : '';
  if (stayed) return { ok: false, text: `Put back ${n(restored, 'file')}. ${stayed}. The rest is still in the Recycle Bin.${lostText}${safe}` };
  if (lost) return { ok: false, text: `Put back ${n(restored, 'file')}.${lostText}${safe}` };
  return { ok: true, text: `Put back where it was.${safe}` };
}

/** When an item was moved to the bin, as text; format: the interface's own date. */
export const movedWhen = (item, format) => (item.dateWrong ? 'on an unknown date (the server\'s clock was wrong)' : format(item.trashedAt));

/** The Footage filter's choices: every recording, the protected ones, those no star marks. */
export const PROTECTED = [['', 'Protected or not'], ['1', 'Protected only'], ['nostar', 'Protected without a star']];
export const PROTECTED_HELP = 'Without a star: protected by hand, or by a star that is no longer there. Unprotect what you no longer want to keep.';
export const protectedOptions = (now) => PROTECTED.map(([k, label]) => `<option value="${k}"${(now || '') === k ? ' selected' : ''}>${label}</option>`).join('');
