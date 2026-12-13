// The playlist of a whole day, shared by the viewers that join its recordings.
// Recordings overlap: the car copies the minutes before an event into Saved or
// Sentry while Recent keeps them too. Joined one recording after another, the
// day jumps back and plays those minutes again, and so does its export.

const camsOf = (c) => Object.keys(c.files || c.cams || {}).length;

/** Whether the clip's recording has an event in this clip. */
const marks = (c) => Number.isFinite(c.eventAt) && Number.isFinite(c.at) && c.eventAt >= c.at && c.eventAt < c.at + 90000;

/**
 * clips ({ key, at, files or cams, eventAt? }) in the order they were
 * recorded, each minute once. Of two copies the one with more cameras is
 * played; of equal ones the copy whose event is in it, then the first. The
 * copy played keeps the event of the one left out (eventAt).
 */
export function inOrder(clips) {
  const by = new Map();
  for (const c of clips) {
    const had = by.get(c.key);
    if (!had) { by.set(c.key, c); continue; }
    const better = camsOf(c) - camsOf(had) || Number(marks(c)) - Number(marks(had));
    const [keep, drop] = better > 0 ? [c, had] : [had, c];
    by.set(c.key, marks(drop) && !marks(keep) ? { ...keep, eventAt: drop.eventAt } : keep);
  }
  return [...by.values()].sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
}
