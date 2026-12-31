// The playlist of a whole day, shared by the viewers that join its recordings.
// Recordings overlap: the car copies the minutes before an event into Saved or
// Sentry while Recent keeps them too. Joined one recording after another, the
// day jumps back and plays those minutes again, and so does its export.

/** What a copy of a clip holds: the video files, by camera. */
const VIDEO = ['files', 'cams', 'codecs', 'bytes'];

/** Whether the clip's recording has its event in this clip (or just after it). */
const marks = (c) => Number.isFinite(c.eventAt) && Number.isFinite(c.at) && c.eventAt >= c.at && c.eventAt < c.at + 90000;

/** About how much smaller a converted clip is than the same video in H.264. */
const DENSER = { h265: 2, hevc: 2, av1: 2.5 };

/** The cameras with video in them, their size as if in H.264 (a file of unknown size counts), and their codec ('' when not known for all). */
function worth(c) {
  const cams = Object.keys(c.files || c.cams || {}).filter((k) => c.bytes?.[k] !== 0);
  const codecs = cams.map((k) => c.codecs?.[k] || '');
  return {
    cams: cams.length,
    size: cams.reduce((n, k, i) => n + (c.bytes?.[k] || 0) * (DENSER[codecs[i]] || 1), 0),
    codec: codecs.includes('') ? '' : [...new Set(codecs)].sort().join()
  };
}

/** Whether the clip is of a Recent recording (each interface names the kind its own way). */
const isRecent = (c) => (c.category ?? c.cat ?? c.rec?.category) === 'Recent';

/** The copy to play: more cameras with video, then clearly more video (a copy cut short has less), then the first. */
function best(copies) {
  return copies.reduce((a, b) => {
    const [x, y] = [worth(a), worth(b)];
    if (x.cams === y.cams && x.codec && y.codec && x.codec !== y.codec && isRecent(a) !== isRecent(b)) {
      // sizes across codecs are only an estimate: the Recent copy is the complete minute, unless clearly less
      const [r, s] = isRecent(a) ? [x, y] : [y, x];
      return (r.size >= s.size * 0.7) === isRecent(a) ? a : b;
    }
    return y.cams > x.cams || (y.cams === x.cams && y.size > x.size * 1.1) ? b : a;
  });
}

/** The car stamps the two copies of a minute up to a second or so apart. */
const TWIN_MS = 2000;

/** A clip's recording: its id, or a recording with one. */
const recOf = (c) => c.rec?.id ?? c.rec;

/**
 * The order clips were recorded in, by key (or ts). The night the clocks go back an hour's names
 * come twice: the clips from after the change (clockBack, told by the server from the files' own
 * times) follow all of that day's from before it.
 */
export function clipOrder(a, b) {
  const [x, y] = [a, b].map((c) => String(c.key ?? c.ts ?? ''));
  if (Boolean(a.clockBack) !== Boolean(b.clockBack) && x.slice(0, 10) === y.slice(0, 10)) return a.clockBack ? 1 : -1;
  return x < y ? -1 : x > y ? 1 : 0;
}

/** Whether b holds copies of a's minute: started with it, and no recording is in both (its own clips are never copies). */
function twins(a, b) {
  if (!(Math.abs(b[0].at - a[0].at) <= TWIN_MS) || Boolean(a[0].clockBack) !== Boolean(b[0].clockBack)) return false;
  const recs = new Set(a.map(recOf));
  return !recs.has(undefined) && b.every((c) => recOf(c) !== undefined && !recs.has(recOf(c)));
}

/**
 * clips ({ key, at, rec, files or cams, bytes?, eventAt?, clockBack? }) in the order they
 * were recorded, each minute once. Two copies of a minute make one clip: the
 * video (and the start) of the better copy, and the recording (its name, kind
 * and event) of the copy with an event, with every event in that minute in
 * events. Copies stamped a second apart keep every name in keys (indexOfKey).
 * lateS (the seconds a clip began before its name, told by the server) is the played copy's.
 */
export function inOrder(clips) {
  const by = new Map();
  for (const c of clips) {
    const k = `${c.key}${c.clockBack ? ' again' : ''}`;
    by.set(k, [...(by.get(k) || []), c]);
  }
  const groups = [];
  for (const copies of [...by.values()].sort((a, b) => clipOrder(a[0], b[0]))) {
    const last = groups[groups.length - 1];
    if (last && twins(last, copies)) last.push(...copies);
    else groups.push([...copies]);
  }
  const out = groups.map((copies) => {
    if (copies.length === 1) return copies[0];
    const marked = copies.filter(marks);
    const play = best(copies);
    const clip = { ...(marked[0] || copies.find((c) => Number.isFinite(c.eventAt)) || play) };
    for (const k of VIDEO) if (k in play) clip[k] = play[k];
    // (how late its name is goes with the video that plays, also when that is not at all)
    if (play.lateS) clip.lateS = play.lateS; else delete clip.lateS;
    clip.events = [...new Set(marked.map((c) => c.eventAt))];
    const keys = [...new Set(copies.map((c) => c.key))];
    if (keys.length > 1) {
      // the clock runs with the video that plays; an event in the second before it is at its start
      Object.assign(clip, { key: play.key, at: play.at, keys });
      clip.events = [...new Set(clip.events.map((t) => Math.max(t, play.at)))];
    }
    return clip;
  });
  return out.sort(clipOrder);
}

/** Where the clip named key is in the playlist, also by the name of a copy that is not played; -1 when it is not there. */
export function indexOfKey(clips, key) {
  const i = clips.findIndex((c) => c.key === key);
  return i >= 0 ? i : clips.findIndex((c) => c.keys?.includes(key));
}

/** How many seconds before its name the clip named key began; 0 when its name is right or it is not in the playlist. */
export const lateOf = (clips, key) => clips[indexOfKey(clips, key)]?.lateS || 0;

/**
 * The details of a day's recordings: rows as listed, get(row) asks for one. What fails is asked
 * once more; after a "not found" (moved, or a new id since the list was read) the day is listed
 * again with list(). Returns { recs, of, missing }, and throws when none could be read.
 */
export async function wholeDay(rows, get, list, { atOnce = Infinity, waitMs = 1000 } = {}) {
  const recs = [];
  let error = null;
  let gone = false;
  const ask = async (asked) => {
    const failed = [];
    let i = 0;
    await Promise.all(Array.from({ length: Math.min(atOnce, asked.length) }, async () => {
      while (i < asked.length) {
        const row = asked[i++];
        try { recs.push([row, await get(row)]); } catch (err) { failed.push(row); error = err; gone ||= err?.status === 404; }
      }
    }));
    return failed;
  };
  let failed = await ask(rows);
  if (failed.length) {
    await new Promise((done) => { setTimeout(done, waitMs); });
    if (gone) {
      const now = await list().catch(() => null);
      const have = new Set(recs.map(([row]) => row.id));
      if (now) failed = now.filter((row) => !have.has(row.id));
    }
    failed = await ask(failed);
  }
  if (failed.length && !recs.length) throw error;
  const at = (row) => String(row.startKey || row.start || '');
  recs.sort(([a], [b]) => (at(a) < at(b) ? -1 : at(a) > at(b) ? 1 : 0));
  return { recs: recs.map(([, rec]) => rec), of: recs.length + failed.length, missing: failed.length };
}
/** What to say when some recordings of the day are not in the playlist. */
export const missingText = (missing, of) => `${missing} of ${of} recordings could not be loaded, so footage is missing here. Reload the page to try again.`;

/** Every event of a clip (inOrder), or its recording's. */
export const eventsOf = (c) => (c.events?.length ? c.events : c.eventAt ? [c.eventAt] : []);
