// Back from the Viewer to the place in Footage it was opened from: the same Protected filter and
// search, and the hour or recording pressed in sight again, with the keyboard on it.
//
// It is kept in the Footage page's own entry of the browser's history. So only Back finds it (or a
// swipe back): Footage opened from the menu is a new entry, and starts at the top without filters.
//
//   import { watchLeaving, leaveFootage, footageBack, comingBack } from '/web/footagePlace.js';
//
//   // when the page is made, before anything rewrites the address:
//   const back = footageBack(v.id);                   // null when it is not a return
//   const f = { prot: back?.prot || '', q: back?.q || '', ... };
//   // links to the Viewer (hour rows, Play day): one listener on the page
//   const now = () => ({ vehicle: v.id, day: f.day, prot: f.prot, q: f.q });
//   watchLeaving(host, now);
//   // the Viewer opened by code: just before go(...)
//   leaveFootage({ ...now(), row: r.id });
//   // after each draw of the hours or the recordings (it acts once, when the row is there):
//   back?.show(host);
//
// A router that jumps to the top on a page change asks comingBack() before it makes the page, and
// leaves the jump out when it is true.

const KEY = 'footagePlace';
// a list that takes longer than this to come: the page is in use by then, and is not moved
const WAIT_MS = 30000;
const ROWS = '.dh-row[data-hour], [data-id]';

/**
 * Call it just before Footage is left for the Viewer. vehicle: the car's id; day, prot (the
 * Protected filter) and q (the search) as the page has them; row: the recording's id, or hour: the
 * hour pressed (neither for a whole day); more: anything else the page wants back (plain data).
 */
export function leaveFootage({ vehicle, day = '', prot = '', q = '', row = '', hour = null, more = null } = {}) {
  const place = { vehicle: String(vehicle ?? ''), day: day || '', prot: prot || '', q: q || '', row: String(row || ''), hour: hour === null || hour === '' || hour === undefined ? null : Number(hour), more };
  try { history.replaceState({ ...history.state, [KEY]: place }, ''); } catch { /* it opens at the top */ }
}

/**
 * Remembers the place at each click on a link to the Viewer inside root, with the row it is in
 * (an hour's .dh-row, or a recording's [data-id]). now(): what leaveFootage() takes but the row.
 * Returns a function that stops it.
 */
export function watchLeaving(root, now) {
  const click = (e) => {
    const a = e.target.closest?.('a[href^="#/viewer"]');
    // (opened in a tab of its own: this page stays)
    if (!a || e.defaultPrevented || e.button || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
    const at = a.closest(ROWS)?.dataset || {};
    leaveFootage({ ...now(), row: at.id || '', hour: at.hour ?? null });
  };
  root.addEventListener('click', click);
  return () => root.removeEventListener('click', click);
}

/** Whether the page being opened is Footage gone back to (its place not taken yet). */
export function comingBack() {
  try { return Boolean(history.state?.[KEY]); } catch { return false; }
}

const rowOf = (root, place) => [...root.querySelectorAll(ROWS)].find((r) => (place.row ? r.dataset.id === place.row
  : place.hour !== null && r.dataset.hour !== undefined && Number(r.dataset.hour) === place.hour));

/**
 * The place left for the Viewer, once: { day, prot, q, row, hour, more, show(root) }. null when
 * this is not a return, or another car is chosen now. show(root) brings the row into sight and
 * puts the keyboard on it; call it after every draw until then: it acts once, never after the
 * person has moved the page or pressed something, and does nothing when the row is gone.
 * It returns whether it did.
 */
export function footageBack(vehicle) {
  let place = null;
  try {
    const { [KEY]: kept, ...rest } = history.state || {};
    if (!kept) return null;
    history.replaceState(Object.keys(rest).length ? rest : null, '');
    place = kept;
  } catch { return null; }
  if (place.vehicle !== String(vehicle ?? '')) return null;

  const HANDS = ['wheel', 'touchmove', 'pointerdown', 'keydown'];
  let over = !place.row && place.hour === null;
  const stop = () => {
    over = true;
    clearTimeout(timer);
    for (const type of HANDS) window.removeEventListener(type, stop, true);
  };
  const timer = over ? 0 : setTimeout(() => stop(), WAIT_MS);
  if (!over) for (const type of HANDS) window.addEventListener(type, stop, { capture: true, passive: true });

  function show(root) {
    if (over) return false;
    const row = rowOf(root, place);
    if (!row) return false;
    const see = () => row.scrollIntoView({ block: 'center', behavior: 'instant' });
    see();
    // the keyboard on the row, or on its first button
    const at = row.hasAttribute('tabindex') ? row : row.querySelector('a[href]:not([tabindex="-1"]), button:not([disabled])');
    if (!document.activeElement || document.activeElement === document.body) at?.focus({ preventScroll: true });
    // rows out of sight have a guessed height until they are drawn: once more when they are
    requestAnimationFrame(() => requestAnimationFrame(() => {
      if (!over && row.isConnected) see();
      stop();
    }));
    return true;
  }
  return { day: place.day, prot: place.prot, q: place.q, row: place.row, hour: place.hour, more: place.more ?? null, show };
}
