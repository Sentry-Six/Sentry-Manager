import { getDashcamProfile } from './dashcamProfiles.mjs';

function timestampKeyToEpochMs(timestampKey) {
  const match = String(timestampKey || '').match(
    /^(\d{4})-(\d{2})-(\d{2})_(\d{2})-(\d{2})-(\d{2})$/
  );
  if (!match) return null;
  const [, year, month, day, hour, minute, second] = match;
  return new Date(
    Number(year),
    Number(month) - 1,
    Number(day),
    Number(hour),
    Number(minute),
    Number(second),
    0
  ).getTime();
}

function collectionDeletion(day, options) {
  const explicit = options.deletionByDate?.get(day);
  if (explicit) {
    return {
      allowed: explicit.allowed === true,
      path: explicit.allowed === true ? explicit.path || null : null
    };
  }
  if (options.sourceKind === 'gmc-raw-flat') {
    return { allowed: false, path: null };
  }
  return undefined;
}

// When each clip of a list (in the order recorded) starts, in ms after the
// first. On the night the clocks go back the names alone do not say: from the
// first clip after the change on (clockBack) one more hour has passed. Those
// nights count the names without a time zone, as a browser in the car's own
// zone would count that hour a second time.
export function segmentStarts(groups) {
  const back = groups.some(group => group.clockBack);
  const read = back ? clipStampMs : timestampKeyToEpochMs;
  const start = read(groups[0]?.timestampKey) ?? 0;
  let hour = 0;
  return groups.map(group => {
    if (group.clockBack && !groups[0].clockBack) hour = 3600000;
    return Math.max(0, (read(group.timestampKey) ?? start) - start + hour);
  });
}

function buildCollection(id, day, clipType, groups, options) {
  const profile = getDashcamProfile(options.profileId);
  const startEpochMs = timestampKeyToEpochMs(groups[0]?.timestampKey) ?? 0;
  const segmentStartsMs = segmentStarts(groups);
  const endEpochMs = startEpochMs + (segmentStartsMs[groups.length - 1] ?? 0)
    + profile.defaultSegmentDurationSeconds * 1000;
  const deletion = collectionDeletion(day, options);

  const collection = {
    id,
    key: id,
    day,
    profileId: profile.id,
    clipType,
    tag: clipType === 'Custom'
      ? profile.customCollectionLabel
      : clipType,
    groups,
    meta: null,
    durationMs: Math.max(1, endEpochMs - startEpochMs),
    segmentStartsMs,
    anchorMs: 0,
    anchorGroupId: groups[0]?.id || null,
    sortEpoch: endEpochMs
  };

  if (deletion) collection.deletion = deletion;
  return collection;
}

// Saving a clip or a Sentry event makes the car move those minutes out of
// RecentClips into the event folder, which leaves a hole in the day's
// footage. As SentryUSB's player does, a hole between two RecentClips clips
// wider than one missing minute and at most 30 minutes is filled with the
// event clips of those minutes: one per minute, SavedClips before
// SentryClips. An event clip at most 30 s after a clip already there is the
// same footage under another path (Tesla stamps such twins 0-1 s apart), and
// so is one stamped up to 2 s before the next RecentClips clip.
const GAP_FILL_MIN_MS = 90 * 1000;
const GAP_FILL_MAX_MS = 30 * 60 * 1000;
const GAP_FILL_DUP_MS = 30 * 1000;
const GAP_FILL_TWIN_MS = 2 * 1000;

// a clip's wall-clock stamp counted as SentryUSB does, without a time zone:
// the gaps are the same on every server and across a daylight saving change;
// an impossible date or time (Feb 30, 25:00) is no stamp at all, as there
function clipStampMs(timestampKey) {
  const match = String(timestampKey || '').match(
    /^(\d{4})-(\d{2})-(\d{2})_(\d{2})-(\d{2})-(\d{2})$/
  );
  if (!match) return null;
  const [, year, month, day, hour, minute, second] = match.map(Number);
  const date = new Date(0);
  date.setUTCFullYear(year, month - 1, day);
  date.setUTCHours(hour, minute, second, 0);
  const same = date.getUTCFullYear() === year && date.getUTCMonth() === month - 1
    && date.getUTCDate() === day && date.getUTCHours() === hour
    && date.getUTCMinutes() === minute && date.getUTCSeconds() === second;
  return same ? date.getTime() : null;
}

// The day a clip is listed under: its own, but a Sentry or Saved event stays
// whole under the date of its folder (the day the Viewer reads the folder
// for), also when its first clips are from before midnight.
function dayOfGroup(group) {
  const type = String(group.tag || '').toLowerCase();
  if (group.eventId && (type === 'sentryclips' || type === 'savedclips')) {
    const match = String(group.eventId).match(/^(\d{4}-\d{2}-\d{2})_/);
    if (match && clipStampMs(`${match[1]}_00-00-00`) != null) return match[1];
  }
  return String(group.timestampKey || '').split('_')[0] || 'Unknown';
}

// Where a moment (epoch ms) is in a list of clips: the last clip that starts
// at or before it and the second into that clip. A moment in a gap between
// clips is the start of the next clip; one after the last clip's end is just
// before that end (a video at its very end starts over when played). null when
// no clip has a time. On the night the clocks go back the clock says a moment
// twice: an event is near the end of its clips, so the second time (an hour on,
// as in segmentStarts) is tried first, and the first only where that has no clip.
export function segmentAtTime(groups, timeMs, durationsSec = [], fallbackSec = 60) {
  if (!Number.isFinite(timeMs)) return null;
  const change = (groups || []).findIndex(group => group?.clockBack);
  if (change <= 0) {
    return placeInClips((groups || []).map(group => timestampKeyToEpochMs(group?.timestampKey)),
      timeMs, durationsSec, fallbackSec).at;
  }
  const starts = groups.map((group, i) => {
    const ms = clipStampMs(group?.timestampKey);
    return ms != null && i >= change ? ms + 3600000 : ms;
  });
  const clockMs = timeMs - new Date(timeMs).getTimezoneOffset() * 60000;
  const second = placeInClips(starts, clockMs + 3600000, durationsSec, fallbackSec);
  if (second.inside) return second.at;
  const first = placeInClips(starts, clockMs, durationsSec, fallbackSec);
  return first.inside ? first.at : second.at;
}

// segmentAtTime for clips whose start times only go up; inside: a clip has it
function placeInClips(starts, timeMs, durationsSec, fallbackSec) {
  let segIdx = -1;
  let startMs = 0;
  let timed = false;
  for (let i = 0; i < starts.length; i++) {
    const ms = starts[i];
    if (ms == null) continue;
    timed = true;
    if (ms > timeMs) break;
    segIdx = i;
    startMs = ms;
  }
  if (!timed) return { at: null, inside: false };
  if (segIdx < 0) return { at: { segIdx: 0, localSec: 0 }, inside: false };
  const known = Number(durationsSec?.[segIdx]);
  const length = known > 0 ? known : fallbackSec;
  const localSec = (timeMs - startMs) / 1000;
  if (localSec < length) return { at: { segIdx, localSec }, inside: true };
  if (segIdx + 1 < starts.length) return { at: { segIdx: segIdx + 1, localSec: 0 }, inside: false };
  return { at: { segIdx, localSec: Math.max(0, length - 1) }, inside: false };
}

// The order clips were recorded in: by name, but the clips from after the clocks
// went back (clockBack) follow all of that day's from before it, whose names come
// again (as inRecordedOrder in teslaCamIndex.js).
const byTimestampKey = (a, b) => {
  const [x, y] = [a, b].map(group => String(group.timestampKey || ''));
  if (Boolean(a.clockBack) !== Boolean(b.clockBack) && x.slice(0, 10) === y.slice(0, 10)) {
    return a.clockBack ? 1 : -1;
  }
  return x.localeCompare(y);
};

// events: the event clips of the same day by their own stamps, { saved, sentry }
function fillRecentHoles(recent, events) {
  const recentMs = [...new Set(recent
    .map(group => clipStampMs(group.timestampKey))
    .filter(ms => ms != null))].sort((a, b) => a - b);
  const holes = [];
  for (let i = 1; i < recentMs.length; i++) {
    const gap = recentMs[i] - recentMs[i - 1];
    if (gap > GAP_FILL_MIN_MS && gap <= GAP_FILL_MAX_MS) {
      holes.push([recentMs[i - 1], recentMs[i]]);
    }
  }
  if (!holes.length) return recent;

  // the first event clip of each minute stamp: SavedClips, then SentryClips,
  // each by event folder
  const picked = new Map();
  for (const byEvent of [events?.saved, events?.sentry]) {
    if (!byEvent) continue;
    for (const eventId of [...byEvent.keys()].sort()) {
      for (const group of [...byEvent.get(eventId)].sort(byTimestampKey)) {
        const ms = clipStampMs(group.timestampKey);
        if (ms != null && !picked.has(ms)) picked.set(ms, group);
      }
    }
  }
  const lastRecentAtOrBefore = ms => {
    let lo = 0;
    let hi = recentMs.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (recentMs[mid] <= ms) lo = mid + 1;
      else hi = mid;
    }
    return lo > 0 ? recentMs[lo - 1] : null;
  };

  const fills = [];
  let lastFilled = -Infinity;
  for (const ms of [...picked.keys()].sort((a, b) => a - b)) {
    if (!holes.some(([start, end]) => ms > start && ms < end - GAP_FILL_TWIN_MS)) continue;
    if (ms - lastRecentAtOrBefore(ms) <= GAP_FILL_DUP_MS) continue;
    if (ms - lastFilled <= GAP_FILL_DUP_MS) continue;
    // in the day these minutes are footage like the rest, not an event the
    // Viewer jumps to, marks or pins on the map: a copy without the event
    // (eventId above all: ingestSentryEventJson in script.js finds the open
    // day's groups by tag and eventId and would pin, mark and seek it to the
    // event); the tag stays, the folder the file is really in (Saved or Sentry
    // in the Export list), and so does the id, which nothing looks up in a day
    const fill = { ...picked.get(ms) };
    for (const key of ['eventId', 'eventMeta', 'eventJsonFile', 'eventPngFile', 'eventMp4File']) {
      delete fill[key];
    }
    fills.push(fill);
    lastFilled = ms;
  }
  return fills.length ? [...recent, ...fills].sort(byTimestampKey) : recent;
}

// Whether a collection plays files from inside a folder: a day's RecentClips
// timeline also plays the minutes the car moved into Saved and Sentry events.
export function collectionUsesFolder(collection, folderPath) {
  if (!collection?.groups?.length || !folderPath) return false;
  const norm = path => String(path || '').replace(/\\/g, '/');
  const inside = norm(folderPath).replace(/\/+$/, '') + '/';
  return collection.groups.some(group =>
    [...(group.filesByCamera?.values() || [])]
      .some(entry => norm(entry?.file?.path).startsWith(inside))
  );
}

export function buildDashcamCollections(groups, options = {}) {
  const normalizedOptions = {
    ...options,
    profileId: options.profileId || groups?.[0]?.profileId || 'tesla'
  };
  const byDay = new Map();
  const allDates = new Set();
  // event clips by the day of their own stamps, for the holes in that day
  const eventClips = new Map();
  const addEventClip = (kind, group) => {
    const clipDay = String(group.timestampKey || '').split('_')[0];
    if (!eventClips.has(clipDay)) {
      eventClips.set(clipDay, { saved: new Map(), sentry: new Map() });
    }
    const byEvent = eventClips.get(clipDay)[kind];
    if (!byEvent.has(group.eventId)) byEvent.set(group.eventId, []);
    byEvent.get(group.eventId).push(group);
  };

  for (const group of groups || []) {
    const day = dayOfGroup(group);
    const type = String(group.tag || '').toLowerCase();
    allDates.add(day);

    if (!byDay.has(day)) {
      byDay.set(day, {
        recent: [],
        sentry: new Map(),
        saved: new Map(),
        custom: []
      });
    }
    const dayData = byDay.get(day);

    if (type === 'recentclips') {
      dayData.recent.push(group);
    } else if (type === 'sentryclips' && group.eventId) {
      if (!dayData.sentry.has(group.eventId)) {
        dayData.sentry.set(group.eventId, []);
      }
      dayData.sentry.get(group.eventId).push(group);
      addEventClip('sentry', group);
    } else if (type === 'savedclips' && group.eventId) {
      if (!dayData.saved.has(group.eventId)) {
        dayData.saved.set(group.eventId, []);
      }
      dayData.saved.get(group.eventId).push(group);
      addEventClip('saved', group);
    } else {
      dayData.custom.push(group);
    }
  }

  const collections = new Map();
  const sortGroups = list => list.sort(byTimestampKey);

  for (const [day, dayData] of byDay) {
    if (dayData.recent.length) {
      const id = `recent:${day}`;
      collections.set(id, buildCollection(
        id,
        day,
        'RecentClips',
        fillRecentHoles(sortGroups(dayData.recent), eventClips.get(day)),
        normalizedOptions
      ));
    }

    for (const [eventId, eventGroups] of dayData.sentry) {
      const id = `sentry:${day}:${eventId}`;
      const collection = buildCollection(
        id,
        day,
        'SentryClips',
        sortGroups(eventGroups),
        normalizedOptions
      );
      collection.eventId = eventId;
      collection.eventTime = eventId.split('_')[1]?.replace(/-/g, ':') || '';
      collections.set(id, collection);
    }

    for (const [eventId, eventGroups] of dayData.saved) {
      const id = `saved:${day}:${eventId}`;
      const collection = buildCollection(
        id,
        day,
        'SavedClips',
        sortGroups(eventGroups),
        normalizedOptions
      );
      collection.eventId = eventId;
      collection.eventTime = eventId.split('_')[1]?.replace(/-/g, ':') || '';
      collections.set(id, collection);
    }

    if (dayData.custom.length) {
      const id = `custom:${day}`;
      const collection = buildCollection(
        id,
        day,
        'Custom',
        sortGroups(dayData.custom),
        normalizedOptions
      );
      collection.isCustomStructure = true;
      collections.set(id, collection);
    }
  }

  return {
    collections,
    allDates: Array.from(allDates).sort().reverse(),
    dayData: byDay
  };
}
