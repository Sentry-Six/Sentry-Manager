// The playlist of a whole day, shared by the viewers that join its recordings.
// Recordings overlap: the car copies the minutes before an event into Saved or
// Sentry while Recent keeps them too. Joined one recording after another, the
// day jumps back and plays those minutes again, and so does its export.

/** What a copy of a clip holds: the video files, by camera. */
const VIDEO = ['files', 'cams', 'codecs', 'bytes'];

/** Whether the clip's recording has its event in this clip (or just after it). */
const marks = (c) => Number.isFinite(c.eventAt) && Number.isFinite(c.at) && c.eventAt >= c.at && c.eventAt < c.at + 90000;

/** The cameras with video in them, and their size (a file of unknown size counts). */
function worth(c) {
  const cams = Object.keys(c.files || c.cams || {}).filter((k) => c.bytes?.[k] !== 0);
  return { cams: cams.length, size: cams.reduce((n, k) => n + (c.bytes?.[k] || 0), 0) };
}

/** The copy to play: more cameras with video, then clearly more video (a copy cut short has less), then the first. */
function best(copies) {
  return copies.reduce((a, b) => {
    const [x, y] = [worth(a), worth(b)];
    return y.cams > x.cams || (y.cams === x.cams && y.size > x.size * 1.1) ? b : a;
  });
}

/**
 * clips ({ key, at, files or cams, bytes?, eventAt? }) in the order they were
 * recorded, each minute once. Two copies of a minute make one clip: the video
 * of the better copy, and the recording (its name, kind and event) of the copy
 * with an event, with every event in that minute in events.
 */
export function inOrder(clips) {
  const by = new Map();
  for (const c of clips) by.set(c.key, [...(by.get(c.key) || []), c]);
  const out = [...by.values()].map((copies) => {
    if (copies.length === 1) return copies[0];
    const marked = copies.filter(marks);
    const play = best(copies);
    const clip = { ...(marked[0] || copies.find((c) => Number.isFinite(c.eventAt)) || play) };
    for (const k of VIDEO) if (k in play) clip[k] = play[k];
    clip.events = [...new Set(marked.map((c) => c.eventAt))];
    return clip;
  });
  return out.sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
}

/** Every event of a clip (inOrder), or its recording's. */
export const eventsOf = (c) => (c.events?.length ? c.events : c.eventAt ? [c.eventAt] : []);
