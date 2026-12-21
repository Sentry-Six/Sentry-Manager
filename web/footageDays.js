// Words and small helpers the Footage and Recycle Bin pages of every interface share: a drive that
// runs past midnight, a drive (disk) that is not mounted, and an item whose files are elsewhere.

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

/** When an item was moved to the bin, as text; format: the interface's own date. */
export const movedWhen = (item, format) => (item.dateWrong ? 'on an unknown date (the server\'s clock was wrong)' : format(item.trashedAt));

/** The Footage filter's choices: every recording, the protected ones, those no star marks. */
export const PROTECTED = [['', 'Protected or not'], ['1', 'Protected only'], ['nostar', 'Protected without a star']];
export const PROTECTED_HELP = 'Without a star: protected by hand, or by a star that is no longer there. Unprotect what you no longer want to keep.';
export const protectedOptions = (now) => PROTECTED.map(([k, label]) => `<option value="${k}"${(now || '') === k ? ' selected' : ''}>${label}</option>`).join('');
