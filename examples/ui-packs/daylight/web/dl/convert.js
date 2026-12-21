// Daylight: the converter, as data. One live stream (Server-Sent Events) is
// shared by every page that wants it; snapshots are merged as they arrive.

import { invoke, clientId } from './core.js';
import { errorWords } from '/web/clipFailure.js';

export const ACTIVE = new Set(['discovering', 'waiting', 'staging', 'encoding', 'writing-telemetry', 'verifying', 'copying', 'replacing', 'paused', 'paused_network']);
export const PAUSED = new Set(['paused', 'paused_network']);
export const STATE_WORDS = {
  discovering: 'Looking for clips to convert',
  waiting: 'Getting the next clip ready',
  staging: 'Copying clips to work on',
  encoding: 'Converting',
  'writing-telemetry': 'Putting the driving data back in',
  verifying: 'Checking each result',
  copying: 'Saving the checked copies',
  replacing: 'Swapping in the smaller files',
  paused: 'Paused',
  paused_network: 'Waiting for the connection to come back',
  completed: 'All done',
  cancelled: 'Stopped',
  failed: 'Stopped because of a problem'
};
export const CODEC_WORD = { h265: 'H.265', av1: 'AV1' };
export const PROFILE_WORD = { conservative: 'Light (about 5% smaller)', balanced: 'Balanced (about 20% smaller)', aggressive: 'Strong (about 50% smaller)', quality: 'Constant quality', custom: 'Custom bitrate', smallest: 'Smallest (CPU only)' };
export const GROUP_WORD = { RecentClips: 'Drives', SavedClips: 'Saved clips', SentryClips: 'Sentry events' };
export const GROUPS = ['RecentClips', 'SavedClips', 'SentryClips'];
export const ERROR_WORDS = {
  SOURCE_REQUIRED: 'Pick a vehicle first.',
  DESTINATION_REQUIRED: 'Choose where the copies should go.',
  GROUP_REQUIRED: 'Pick at least one kind of footage.',
  REPLACEMENT_CONFIRMATION_REQUIRED: 'Tick the box to confirm that the originals may be replaced.',
  REPLACEMENT_UNAVAILABLE: 'Replacing originals isn’t possible on this storage. Make copies instead.',
  SOURCE_READ_ONLY: 'This car’s folder is read-only for this server, so its originals can’t be replaced. Give the server write access to it, or make copies instead.',
  PATH_NOT_ALLOWED: 'That folder is outside the vehicle footage and the output folders.',
  PATH_OVERLAP: 'The copies can’t go inside the footage folder itself. Pick another folder.',
  PATH_UNAVAILABLE: 'That folder can’t be reached right now.',
  JOB_ACTIVE: 'Something is converting already. Wait for it to finish, or stop it first.',
  BENCHMARK_ACTIVE: 'A speed test is already running.',
  BENCHMARK_SOURCE_REQUIRED: 'There are no clips to test with yet.',
  INVALID_LANES: 'Those device settings can’t be used. Reload the page and set them again.',
  DEVICE_UNSUPPORTED: 'One of the GPUs can’t encode this format. Set it to Off or pick another format.',
  AUTO_CONFIG_REQUIRED: 'Automatic conversion needs a vehicle and settings first.',
  INVALID_AUTO_WINDOW: 'Pick different start and end hours.',
  CONVERTER_STARTING: 'The converter is still starting. Try again in a moment.',
  RECOVERY_REQUIRED: 'This job stopped in the middle of replacing a file. Resume it so it can finish safely.',
  INVALID_MANIFEST: 'This job’s record couldn’t be updated. Use Stop to set it aside.',
  CANCELLED: 'Cancelled.'
};
export const describe = (err) => {
  if (err?.code === 'CONVERTER_FAILED') return `The Encoder couldn't start: ${err.message?.replace(/\.$/, '') || 'Check the server log for details'}. Fix the problem, then restart the container.`;
  if (err?.code === 'DEVICE_UNSUPPORTED' && err.details?.device) return `${err.details.device} can’t encode ${CODEC_WORD[err.details.codec] || err.details.codec}. Set it to Off or pick another format.`;
  return ERROR_WORDS[err?.code] || (err?.code || !err?.message ? errorWords(err?.code) : err.message);
};

/** Counts of a snapshot, whether its item list is complete or trimmed. */
export function counts(s) {
  const items = (s?.items || []).filter(i => i.kind === 'video');
  const byState = s?.videoStateCounts;
  const n = state => byState ? byState[state === 'processing' ? 'active' : state] || 0 : items.filter(i => i.state === state).length;
  const total = byState ? Object.values(byState).reduce((sum, count) => sum + count, 0) : items.length;
  const completed = n('completed'), skipped = n('skipped'), failed = n('failed');
  const done = completed + skipped + failed;
  const noneConverted = (s?.counters?.files ?? completed) === 0 && (done === total || !ACTIVE.has(s?.state));
  const fraction = total && !noneConverted ? done / total : 0;
  return { total, completed, skipped, failed, queued:n('queued'), inFlight:n('processing'), done, fraction, failedItems: items.filter(i => i.state === 'failed'), keptItems: items.filter(i => i.state === 'completed' && i.offTarget) };
}

export function workingMs(s, at = Date.now()) {
  if (!s || !Number.isFinite(s.createdAt)) return 0;
  const stopped = !ACTIVE.has(s.state) || PAUSED.has(s.state);
  const end = stopped ? (Number.isFinite(s.updatedAt) ? s.updatedAt : s.createdAt) : at;
  return Math.max(0, end - s.createdAt - (Number.isFinite(s.pausedMs) ? s.pausedMs : 0));
}

/** Files per minute and the time left, from recent progress. */
export class Pace {
  constructor() { this.samples = []; this.jobId = null; }
  read(s) {
    if (!s) return { perMinute: null, leftMs: null };
    if (s.id !== this.jobId) { this.jobId = s.id; this.samples = []; }
    const c = counts(s);
    const finished = c.completed + c.failed;
    const remaining = c.queued + c.inFlight;
    const now = Date.now();
    if (PAUSED.has(s.state)) this.samples = [];
    if (!this.samples.length || this.samples[this.samples.length - 1].done !== finished) this.samples.push({ t: now, done: finished });
    while (this.samples.length > 2 && now - this.samples[1].t > 120000) this.samples.shift();
    let perMinute = null;
    const first = this.samples[0];
    if (this.samples.length > 1 && now - first.t >= 15000 && finished > first.done) perMinute = (finished - first.done) / ((now - first.t) / 60000);
    else if (finished > 0 && workingMs(s, now) >= 15000) perMinute = finished / (workingMs(s, now) / 60000);
    if (!ACTIVE.has(s.state) && finished > 0 && workingMs(s, now) > 0) perMinute = finished / (workingMs(s, now) / 60000);
    if (!perMinute || !Number.isFinite(perMinute)) return { perMinute: null, leftMs: null };
    return { perMinute, leftMs: ACTIVE.has(s.state) && remaining > 0 ? (remaining / perMinute) * 60000 : null };
  }
}

// ---------- the shared live stream ----------
// why what converts cannot be shown ('' when it can): never drawn as "nothing converts"
export const NOT_SHOWN = 'Only an admin can see the Encoder, and from outside only when the rules in Settings → Security allow it.';
const live = { known: false, problem: '', again: null, source: null, snap: null, revision: -1, nodeWaiting: null, listeners: new Set(), bench: new Set(), subscribed: false, retry: 1000 };

function deliver() {
  for (const fn of [...live.listeners]) {
    try { fn(live.snap, live.nodeWaiting, live.problem); } catch (err) { console.warn(err); }
  }
}

/** Take a snapshot (full or progress-only) into the shared state. */
export function applySnapshot(next) {
  live.known = true;
  live.problem = '';
  if (!next) {
    // no job (or the last one was put away)
    live.snap = null;
    deliver();
    return;
  }
  if (!next.state) {
    // progress only: the current job's live numbers
    if (live.snap && next.id === live.snap.id && next.progress) {
      live.snap = { ...live.snap, progress: next.progress };
      if (Number.isSafeInteger(next.progress.waitingOnNode)) live.nodeWaiting = { jobId: next.id, count: next.progress.waitingOnNode, encoding: next.progress.encodingNow ?? null };
    }
  } else if (!live.snap || next.id !== live.snap.id || (next.revision ?? 0) >= (live.snap.revision ?? 0)) {
    // a newer job, or a newer version of this one (a finished old job never replaces a running one)
    if (live.snap && next.id !== live.snap.id && ACTIVE.has(live.snap.state) && !ACTIVE.has(next.state) && (next.updatedAt || 0) < (live.snap.updatedAt || 0)) return;
    live.snap = { ...next, progress: next.progress ?? (live.snap?.id === next.id ? live.snap.progress : undefined) };
  }
  deliver();
}

async function readCurrent() {
  try {
    applySnapshot(await invoke('getCurrent'));
  } catch (err) {
    if (live.known) return;
    live.problem = err?.status === 403 ? NOT_SHOWN : describe(err);
    deliver();
    // (a server that was starting or away: asked again; a refusal stays one)
    clearTimeout(live.again);
    if (err?.status !== 403) live.again = setTimeout(() => { if (!live.known && live.listeners.size) readCurrent(); }, 5000);
  }
}

function openStream() {
  if (live.source) return;
  const es = new EventSource(`/api/converter/events?client=${encodeURIComponent(clientId)}`);
  live.source = es;
  es.addEventListener('hello', async () => {
    live.retry = 1000;
    try {
      await invoke('subscribeProgress');
      live.subscribed = true;
      applySnapshot(await invoke('getCurrent'));
    } catch { /* the converter is starting: the next hello catches up */ }
  });
  es.addEventListener('converter:progress', (e) => {
    try { applySnapshot(JSON.parse(e.data).snapshot); } catch { /* ignore */ }
  });
  es.addEventListener('converter:benchmarkProgress', (e) => {
    let p;
    try { p = JSON.parse(e.data); } catch { return; }
    for (const fn of [...live.bench]) fn(p);
  });
  es.addEventListener('error', () => {
    if (es.readyState !== EventSource.CLOSED) return;
    live.source = null;
    live.subscribed = false;
    // (asked again when the wait is over: the page that followed may have been left meanwhile)
    if (live.listeners.size || live.bench.size) setTimeout(() => { if (live.listeners.size || live.bench.size) openStream(); }, live.retry);
    live.retry = Math.min(live.retry * 2, 30000);
  });
}

function closeStreamIfIdle() {
  if (live.listeners.size || live.bench.size || !live.source) return;
  live.source.close();
  live.source = null;
  if (live.subscribed) invoke('unsubscribeProgress').catch(() => {});
  live.subscribed = false;
}

/** Follow the converter; fn(snapshot, nodeWaiting, problem) on every change (problem: why there is
 *  no job to show). Returns stop(). */
export function follow(fn) {
  live.listeners.add(fn);
  openStream();
  if (live.known) fn(live.snap, live.nodeWaiting, '');
  else readCurrent();
  return () => {
    live.listeners.delete(fn);
    setTimeout(closeStreamIfIdle, 0);
  };
}
export function onBenchmark(fn) {
  live.bench.add(fn);
  openStream();
  return () => {
    live.bench.delete(fn);
    setTimeout(closeStreamIfIdle, 0);
  };
}
/** Waits until the stream is open (the benchmark's progress needs it). */
export function streamReady() {
  openStream();
  return new Promise((resolve) => {
    if (live.subscribed) return resolve();
    const t0 = Date.now();
    const check = () => (live.subscribed || Date.now() - t0 > 4000 ? resolve() : setTimeout(check, 100));
    check();
  });
}
export const currentSnapshot = () => live.snap;
