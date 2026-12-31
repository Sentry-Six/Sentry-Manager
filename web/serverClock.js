// The server's clock in one line, for the hours that run on it (automatic conversion, the
// cleanup time): "Server time (UTC), now 8:14 PM." and, when it is not this device's time,
// how far apart they are and how to set it. The time zone is GET /api/system's `timezone`.
//
//   <p class="hint" data-server-clock hidden></p>   under the hour fields, then after drawing:
//   fillServerClock(el, { h24: () => clockPref.h24 });
//
// A classic script loads it with import('/web/serverClock.js').

/** How many minutes a time zone is ahead of UTC at that moment; null for a zone this browser does not know. */
export function zoneOffset(zone, at = Date.now()) {
  try {
    const parts = new Intl.DateTimeFormat('en-US', { timeZone: zone, hourCycle: 'h23', year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', second: 'numeric' }).formatToParts(at);
    const n = Object.fromEntries(parts.map((p) => [p.type, Number(p.value)]));
    const wall = Date.UTC(n.year, n.month - 1, n.day, n.hour % 24, n.minute, n.second);
    const minutes = Math.round((wall - at) / 60000);
    return Number.isFinite(minutes) ? minutes : null;
  } catch {
    return null;
  }
}

function apart(minutes) {
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  return [h ? `${h} hour${h === 1 ? '' : 's'}` : '', m ? `${m} minutes` : ''].filter(Boolean).join(' ');
}

/**
 * The line, as plain text ('' without a zone). `at`: the moment; `mine`: this device's zone
 * (both for tests). The offsets are compared, not the names: two names of one time say nothing.
 */
export function serverClockText(zone, { h24 = false, at = Date.now(), mine = null } = {}) {
  if (!zone) return '';
  const theirs = zoneOffset(zone, at);
  if (theirs === null) return `Server time (${zone}).`;
  const here = mine || Intl.DateTimeFormat().resolvedOptions().timeZone;
  const time = new Date(at).toLocaleTimeString('en-US', { timeZone: zone, ...(h24 ? { hour: '2-digit', hourCycle: 'h23' } : { hour: 'numeric', hour12: true }), minute: '2-digit' });
  const line = `Server time (${zone}), now ${time}.`;
  const own = mine ? zoneOffset(mine, at) : -new Date(at).getTimezoneOffset();
  if (own === null || own === theirs) return line;
  // (Compose keeps TZ in .env; a TrueNAS app has it in its own settings)
  return `${line} That is ${apart(Math.abs(theirs - own))} ${theirs > own ? 'ahead of' : 'behind'} this device. To change it, set TZ=${here || 'America/Chicago'} in .env and run docker compose up -d (TrueNAS: change TZ in the app's own settings).`;
}

let asked = null; // { at, zone: a promise }: several forms on one page ask once
/** The server's time zone ('' when it is not known). */
export function serverZone() {
  if (!asked || Date.now() - asked.at > 60000) {
    const zone = fetch('/api/system', { credentials: 'same-origin', headers: { 'X-Requested-With': 'sentry-six-manager' } })
      .then((r) => (r.ok ? r.json() : null))
      .then((d) => {
        if (typeof d?.timezone !== 'string') asked = null;
        return typeof d?.timezone === 'string' ? d.timezone : '';
      })
      .catch(() => { asked = null; return ''; });
    asked = { at: Date.now(), zone };
  }
  return asked.zone;
}

// element -> its newest filling: a page may fill one element again without drawing it anew
const filled = new WeakMap();

/**
 * Writes the line into every [data-server-clock] in `root` and keeps its time right while it is
 * on the page (one that is drawn again is filled again by its page). They stay hidden when the
 * zone cannot be read. `h24`: true, false or a function.
 */
export async function fillServerClock(root, { h24 = false } = {}) {
  const spots = [...(root?.querySelectorAll?.('[data-server-clock]') || [])];
  if (!spots.length) return;
  const turn = {};
  for (const p of spots) filled.set(p, turn);
  const zone = await serverZone();
  if (!zone) return;
  const draw = () => {
    const shown = spots.filter((p) => p.isConnected && filled.get(p) === turn);
    if (!shown.length) return;
    const text = serverClockText(zone, { h24: typeof h24 === 'function' ? Boolean(h24()) : h24 });
    for (const p of shown) {
      if (p.textContent !== text) p.textContent = text;
      p.hidden = false;
    }
    setTimeout(draw, 20000);
  };
  draw();
}
