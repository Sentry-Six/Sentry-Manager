// Why automatic conversion is not starting anything, in words, for the interface packs' Encoder
// pages (status.blocked and status.sources[root].heldFiles and .stoppedByOwner of getAuto /
// checkAutoNow).

import { errorWords } from './clipFailure.js';

const n = (x, w) => `${Number(x).toLocaleString('en-US')} ${w}${x === 1 ? '' : 's'}`;
const HOURS = 'Not converting now: it is outside the hours set for it';
const OFF_PEAK = 'Not converting now: it waits for off-peak electricity';

/**
 * What keeps this vehicle's clips from being converted now, or '' when nothing does.
 * root: the vehicle's footage folder in the settings; nameOf(root): the name of its vehicle.
 */
export function autoWhy(auto, root, nameOf = () => '') {
  const s = auto?.settings || {};
  const st = auto?.status || {};
  if (!s.enabled) return 'Automatic conversion is off';
  if (root && Array.isArray(s.configs) && !s.configs.some((c) => c.sourceRoot === root || c.config?.sourceRoot === root)) return 'Automatic conversion is off for this vehicle';
  // this vehicle's own job
  const own = st.active?.[root];
  if (own) {
    if (own.pausedForWindow) return s.window?.follow === 'off-peak' ? OFF_PEAK : HOURS;
    if (own.pausedForDevices) return 'Not converting now: another vehicle comes first on its devices';
    return '';
  }
  const b = st.blocked;
  if (b?.why === 'window') return HOURS;
  if (b?.why === 'off-peak') return OFF_PEAK;
  if (b?.why === 'benchmark') return 'Not converting now: a speed test is running';
  if (b?.why === 'busy') {
    const of = b.sourceRoot ? nameOf(b.sourceRoot) : '';
    const what = `${b.state === 'paused' ? 'a paused conversion' : 'another conversion'}${of ? ` of ${of}` : ''}`;
    return `Not converting now: ${what} has to finish or be cancelled first`;
  }
  // (only the vehicles it names have clips and no device)
  if (b?.why === 'devices' && b.sourceRoots?.includes(root)) return 'Not converting now: none of the devices chosen for it is available';
  const held = st.sources?.[root]?.heldFiles;
  if (Number.isSafeInteger(held) && held > 0) return `${n(held, 'clip')} held back while Sentry USB is copying`;
  if (st.sources?.[root]?.stoppedByOwner) return 'You cancelled its conversion: the clips from before stay as they are, only new ones convert by themselves. Check now converts the rest too';
  return '';
}

// a check's error codes that need words
const ERRORS = { SOURCE_READ_ONLY: 'this vehicle’s folder is read-only for this server, so its originals can’t be replaced. Give the server write access to it, or choose a separate folder.' };

/** What a press of Check now came to. */
export function checkedNow(auto, root, nameOf) {
  const st = auto?.status || {};
  const why = autoWhy(auto, root, nameOf);
  if (why) return `${why}.`;
  if (st.active?.[root]) return 'Its new clips are in the current conversion.';
  const mine = st.sources?.[root];
  // (a check that failed for another vehicle is not this one's)
  const error = mine ? mine.error : st.error;
  if (error) return `The check did not work: ${Object.hasOwn(ERRORS, error) ? ERRORS[error] : errorWords(error)}`;
  if (st.checking) return 'Checking for new clips…';
  if (st.pending?.[root] > 0) return `${n(st.pending[root], 'new clip')} waiting for the conversion that is running.`;
  return 'Checked: no new clips to convert.';
}

/**
 * Keeps a page's reason line true while the page is open: line() is its element (none: not now),
 * read() asks for the status again and answers the reason. Returns what stops it.
 */
export function keepWhy(line, read, every = 30_000) {
  const t = setInterval(async () => {
    if (!line() || globalThis.document?.visibilityState === 'hidden') return;
    try {
      const why = await read();
      const el = line();
      if (!el) return;
      el.textContent = why ? `${why}.` : '';
      el.hidden = !why;
    } catch { /* (asked again next time) */ }
  }, every);
  return () => clearInterval(t);
}
