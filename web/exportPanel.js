// The Viewer's Export panel, shared by the built-in Viewer and the interface
// packs: mark a start and an end at the playhead or type them as a time of day, see the clips that stretch
// covers, pick all cameras or one, and render one MP4 on the server
// (server/exporter.js), then download it. It floats over the page, so the
// player stays usable while it is open. A pack colours it with CSS variables:
//
//   --xp-bg, --xp-fg, --xp-muted, --xp-line, --xp-field
//   --xp-accent, --xp-accent-fg, --xp-radius, --xp-font
//   --xp-low    how far above the bottom of a phone's screen the panel made smaller sits (8px):
//               for a page whose player controls are down there
//
// On a small screen it opens small (the player's time and the two Set buttons), so the player
// under it stays usable; Larger shows all of it.
//
//   const xp = createExportPanel({
//     vehicleId: () => id,
//     clips: () => [{ key, files: { front: path, ... }, len, cat, clockBack, lateS }],  // playing order (lateS: whole seconds the clip starts before its name)
//     position: () => ({ index, t }),   // the clip on screen and seconds into it
//     units: () => 'mph' | 'kmh',
//     seek: ({ index, t }) => ...,      // optional: show that moment (paused); adds "Go to"
//     onRange: (r) => ...,              // optional: { start, end } in playing order, or null
//   });
//   button.onclick = () => xp.toggle();
//   xp.openWith(start, end);          // open with these marks, { index, t } each (all of the playlist without them)

const CAMS = ['front', 'back', 'left_repeater', 'right_repeater', 'left_pillar', 'right_pillar'];
const CAM_NAME = { front: 'Front', back: 'Rear', left_repeater: 'Left repeater', right_repeater: 'Right repeater', left_pillar: 'Left pillar', right_pillar: 'Right pillar' };
const MAX_SECONDS = 60 * 60;
// a whole hour of footage is a little over the most an export can be (clips overlap by a second): so much is cut off its end
const OVER_SECONDS = 2 * 60;
// "Each camera, separate files" renders the stretch once per camera: up to this much video in all
const MAX_EACH_SECONDS = 3 * 60 * 60;

const CSS = `
.xp{position:fixed;inset:auto 16px 16px auto;z-index:2147483000;width:min(400px,calc(100vw - 32px));max-height:min(80vh,680px);
  margin:0;padding:0;display:flex;flex-direction:column;overflow:hidden;
  background:var(--xp-bg,#141922);color:var(--xp-fg,#e8ecf2);border:1px solid var(--xp-line,rgba(255,255,255,.14));
  border-radius:var(--xp-radius,14px);box-shadow:0 18px 50px rgba(0,0,0,.45);font:14px/1.4 var(--xp-font,system-ui,-apple-system,"Segoe UI",Roboto,sans-serif)}
.xp[hidden]{display:none}
.xp *{box-sizing:border-box}
.xp-h{display:flex;align-items:center;justify-content:space-between;gap:8px;padding:12px 14px;border-bottom:1px solid var(--xp-line,rgba(255,255,255,.14))}
.xp-h b{font-size:15px}
.xp-b{padding:12px 14px;overflow:auto;display:grid;gap:12px;grid-auto-rows:max-content}
.xp-row{display:grid;grid-template-columns:auto 1fr auto;gap:8px;align-items:center}
.xp-k{color:var(--xp-muted,#9aa4b2);font-size:12.5px;min-width:42px}
.xp-v{font-variant-numeric:tabular-nums;font-weight:600;min-width:0;overflow-wrap:anywhere}
.xp button,.xp select,.xp a.xp-btn{font:inherit;font-size:13px;min-height:36px;padding:6px 12px;border-radius:calc(var(--xp-radius,14px) * .6);
  border:1px solid var(--xp-line,rgba(255,255,255,.18));background:var(--xp-field,rgba(255,255,255,.06));color:inherit;cursor:pointer;text-decoration:none;display:inline-flex;align-items:center;justify-content:center;gap:6px}
.xp button:disabled{opacity:.5;cursor:not-allowed}
.xp button:focus-visible,.xp select:focus-visible,.xp a:focus-visible{outline:2px solid var(--xp-accent,#5ee9a0);outline-offset:2px}
.xp .xp-go,.xp a.xp-go{background:var(--xp-accent,#5ee9a0);color:var(--xp-accent-fg,#06120c);border-color:transparent;font-weight:700}
.xp-hb{display:flex;gap:8px;align-items:center}
.xp .xp-x{min-height:32px;width:32px;padding:0}
.xp .xp-size{min-height:32px}
@media (pointer:coarse){.xp .xp-x{min-height:40px;width:40px}.xp .xp-size{min-height:40px}}
.xp-sel{display:grid;grid-template-columns:1fr 1fr;gap:8px}
.xp-sel label{display:grid;gap:4px;font-size:12.5px;color:var(--xp-muted,#9aa4b2)}
.xp-sel select{width:100%;color:var(--xp-fg,#e8ecf2)}
.xp-priv{display:flex;gap:8px;align-items:flex-start;font-size:12.5px;line-height:1.35;color:var(--xp-muted,#9aa4b2);cursor:pointer}
.xp-priv input{margin:2px 0 0;flex:none}
.xp-sel option{color:#111;background:#fff}
.xp-sum{font-size:12.5px;color:var(--xp-muted,#9aa4b2)}
.xp-sum b{color:var(--xp-fg,#e8ecf2)}
.xp-list{list-style:none;margin:0;padding:0;display:grid;gap:4px;max-height:220px;overflow:auto;border:1px solid var(--xp-line,rgba(255,255,255,.14));border-radius:calc(var(--xp-radius,14px) * .6);padding:6px}
.xp-list li{display:grid;grid-template-columns:auto 1fr auto;gap:8px;align-items:center;font-size:12.5px;padding:4px 6px;border-radius:6px}
.xp-list li:nth-child(odd){background:var(--xp-field,rgba(255,255,255,.04))}
.xp-list .n{color:var(--xp-muted,#9aa4b2);font-variant-numeric:tabular-nums}
.xp-list .t{font-variant-numeric:tabular-nums;font-weight:600}
.xp-list .p{color:var(--xp-muted,#9aa4b2);font-variant-numeric:tabular-nums;text-align:right}
.xp-bar{height:8px;border-radius:99px;background:var(--xp-field,rgba(255,255,255,.08));overflow:hidden}
.xp-bar i{display:block;height:100%;width:0;background:var(--xp-accent,#5ee9a0);transition:width .4s}
.xp-err{color:#ff8f8f;font-size:13px}
.xp-f{display:flex;gap:8px;justify-content:flex-end;flex-wrap:wrap;padding:12px 14px;border-top:1px solid var(--xp-line,rgba(255,255,255,.14))}
.xp [hidden]{display:none!important}
@media (max-width:600px){.xp{inset:auto 8px 8px 8px;width:auto}}
/* (also on a phone held sideways, which is wider than that) */
@media (max-width:600px),(max-height:480px){.xp.xp-small{bottom:var(--xp-low,8px);max-height:calc(100vh - var(--xp-low,8px) - 8px)}}
.xp-hint{display:none;margin:0;font-size:12.5px}
.xp-small .xp-h{padding:6px 10px}
.xp-small .xp-b{padding:8px 10px;gap:6px}
.xp-small .xp-f,.xp-small .xp-nudge,.xp-small .xp-type,.xp-small .xp-b>:not(.xp-now):not(.xp-mark):not(.xp-hint){display:none!important}
.xp-small .xp-hint{display:block}
.xp-mark{display:grid;gap:6px}
.xp-nudge{display:flex;gap:6px;flex-wrap:wrap;padding-left:50px}
.xp .xp-nudge button{min-height:30px;padding:3px 9px;font-size:12.5px;font-variant-numeric:tabular-nums}
.xp-type{display:flex;gap:8px;align-items:center;flex-wrap:wrap;padding-left:50px}
.xp-type label{display:flex;gap:8px;align-items:center;font-size:12.5px;color:var(--xp-muted,#9aa4b2)}
.xp .xp-type input{font:inherit;font-size:16px;width:132px;min-height:36px;padding:5px 9px;color:var(--xp-fg,#e8ecf2);background:var(--xp-field,rgba(255,255,255,.06));
  border:1px solid var(--xp-line,rgba(255,255,255,.18));border-radius:calc(var(--xp-radius,14px) * .6);font-variant-numeric:tabular-nums}
.xp .xp-type input:focus-visible{outline:2px solid var(--xp-accent,#5ee9a0);outline-offset:2px}
.xp-note{margin:0;font-size:12.5px;color:var(--xp-fg,#e8ecf2);display:flex;gap:8px;align-items:center;flex-wrap:wrap}
.xp-now{font-size:12.5px;color:var(--xp-muted,#9aa4b2);font-variant-numeric:tabular-nums}
.xp-now b{color:var(--xp-fg,#e8ecf2)}
.xp-files{display:grid;gap:6px}
.xp .xp-files a.xp-btn{justify-content:space-between}
.xp-files a span{color:var(--xp-muted,#9aa4b2);font-variant-numeric:tabular-nums}
.xp-others{display:grid;gap:8px;border-top:1px solid var(--xp-line,rgba(255,255,255,.14));padding-top:10px}
.xp-other{display:grid;gap:6px;font-size:12.5px}
.xp .xp-again{background:var(--xp-field,rgba(255,255,255,.06));color:inherit;border-color:var(--xp-line,rgba(255,255,255,.18));font-weight:400}
`;

const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const fin = (n) => typeof n === 'number' && Number.isFinite(n);
/** "YYYY-MM-DD_HH-MM-SS" from a clip key or "YYYY-MM-DD HH:MM:SS". */
function keyOf(k) {
  const m = /(\d{4}-\d{2}-\d{2})[ _T](\d{2})[:-](\d{2})[:-](\d{2})/.exec(String(k || ''));
  return m ? `${m[1]}_${m[2]}-${m[3]}-${m[4]}` : null;
}
/** How many whole seconds before its name a clip starts (the car names some up to a minute late); 0 for the others. */
const lateOf = (c) => (fin(c?.lateS) && c.lateS > 0 ? c.lateS : 0);
/** The date and time of day `sec` seconds into a clip. */
function wall(clip, sec, h24) {
  const m = /^(\d{4})-(\d{2})-(\d{2})_(\d{2})-(\d{2})-(\d{2})$/.exec(clip?.key || '');
  if (!m) return '';
  const t = new Date(Date.UTC(+m[1], m[2] - 1, +m[3], +m[4], +m[5], +m[6]) + (Math.floor(sec) - lateOf(clip)) * 1000);
  const two = (n) => String(n).padStart(2, '0');
  const h = t.getUTCHours();
  const clock = h24 ? `${two(h)}:${two(t.getUTCMinutes())}:${two(t.getUTCSeconds())}` : `${h % 12 || 12}:${two(t.getUTCMinutes())}:${two(t.getUTCSeconds())} ${h < 12 ? 'AM' : 'PM'}`;
  return { date: `${t.getUTCFullYear()}-${two(t.getUTCMonth() + 1)}-${two(t.getUTCDate())}`, clock };
}
const mmss = (s) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, '0')}`;
/** A length in words (rounded before it is split, so never "60 min" or "60 s"). */
export function len(sec) {
  const s = Math.round(sec);
  const m = Math.round(s / 60);
  if (s >= 3600) return `${Math.floor(m / 60)} h ${m % 60} min`;
  return s >= 60 ? `${Math.floor(s / 60)} min ${s % 60} s` : `${s} s`;
}
const lenOf = (c) => (fin(c?.len) && c.len > 0 ? c.len : 60);

const ACTIVE = ['waiting', 'running'];
const READY = 'Your export is ready to download.';

/** The download links of a finished export (one per camera for separate files); '' for any other. */
export function exportLinks(x, cls = 'btn') {
  if (x?.state !== 'done') return '';
  const link = (query, name, text, size) => `<a class="${cls}" href="/api/exports/${encodeURIComponent(x.id)}/file${query}" download="${esc(name)}">Download ${esc(text)} <span>${(size / 1e6).toFixed(1)} MB</span></a>`;
  if (Array.isArray(x.files) && x.files.length) return x.files.map((f) => link(`?camera=${encodeURIComponent(f.camera)}`, f.name, f.label || CAM_NAME[f.camera] || f.camera, f.bytes)).join(' ');
  return link('', x.name || 'export.mp4', 'video', x.bytes);
}

/** For the Jobs pages: the download links of the export jobs whose video is still on the server, by job id. */
export async function jobDownloads(jobs, cls = 'btn') {
  const made = jobs.filter((j) => j.type === 'export' && j.status === 'done' && j.result?.export);
  if (!made.length) return {};
  try {
    const { exports } = await call('GET', '/api/exports');
    const links = new Map(exports.map((x) => [x.id, exportLinks(x, cls)]));
    return Object.fromEntries(made.map((j) => [j.id, links.get(j.result.export) || '']));
  } catch { return {}; /* the list shows without them */ }
}

function addCss() {
  if (document.getElementById('xp-css')) return;
  const style = document.createElement('style');
  style.id = 'xp-css';
  style.textContent = CSS;
  document.head.appendChild(style);
}

async function call(method, url, body) {
  const res = await fetch(url, {
    method, credentials: 'same-origin',
    headers: { 'X-Requested-With': 'sentry-six-manager', ...(body ? { 'Content-Type': 'application/json' } : {}) },
    body: body ? JSON.stringify(body) : undefined
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw Object.assign(new Error(data.error || `The server answered ${res.status}.`), { status: res.status });
  return data;
}

let clock24 = null;
async function useClock24() {
  if (clock24 === null) {
    clock24 = false;
    try { clock24 = Boolean((await call('GET', '/api/settings')).appearance?.clock24); } catch { /* 12-hour */ }
  }
  return clock24;
}

/**
 * The parts of each clip from start to end, in playing order.
 * start/end: { index, t }; clips: the playlist.
 */
export function partsBetween(clips, start, end) {
  let a = start;
  let b = end;
  if (b.index < a.index || (b.index === a.index && b.t < a.t)) [a, b] = [b, a];
  const out = [];
  for (let i = a.index; i <= b.index; i++) {
    const c = clips[i];
    if (!c) continue;
    const from = i === a.index ? Math.max(0, a.t) : 0;
    const to = i === b.index ? Math.min(lenOf(c), b.t) : lenOf(c);
    if (to - from >= 0.5) out.push({ i, clip: c, from, to });
  }
  return out;
}

/** A clip key's time as a number (ms; the camera's clock read as UTC), NaN when it has none. */
function keyMs(key) {
  const m = /^(\d{4})-(\d{2})-(\d{2})_(\d{2})-(\d{2})-(\d{2})$/.exec(keyOf(key) || '');
  return m ? Date.UTC(+m[1], m[2] - 1, +m[3], +m[4], +m[5], +m[6]) : NaN;
}
/** When a clip starts (ms, as keyMs): its name, or before it when that is late. */
const startMs = (c) => keyMs(c.key) - lateOf(c) * 1000;
// the start worked out for a late clip can be some seconds off: so much before it is no gap
const LATE_GAP_MS = 10000;
/**
 * Whether clip i+1 carries straight on from clip i (starts within a few
 * seconds of its end), not after a gap in the footage. Unknown times count
 * as following.
 */
export function follows(clips, i) {
  const a = clips[i];
  const b = clips[i + 1];
  if (!a || !b) return false;
  // (an hour passed that the names do not show where the clocks went back between the two)
  const gap = startMs(b) - startMs(a) - lenOf(a) * 1000 + (b.clockBack && !a.clockBack ? 3600000 : 0);
  return !Number.isFinite(gap) || gap <= (lateOf(b) ? LATE_GAP_MS : 5000);
}

/**
 * p moved by d seconds along the playlist: across clips that follow one
 * another, but never over a gap in the footage (a playlist of a whole day
 * joins drives hours apart), and never out of it.
 */
export function moved(clips, p, d) {
  if (!clips.length) return p;
  let index = Math.min(Math.max(0, p.index), clips.length - 1);
  let t = p.t + d;
  while (t < 0 && index > 0 && follows(clips, index - 1)) { index -= 1; t += lenOf(clips[index]); }
  while (t > lenOf(clips[index]) && index < clips.length - 1 && follows(clips, index)) { t -= lenOf(clips[index]); index += 1; }
  return { index, t: Math.min(Math.max(0, t), lenOf(clips[index])) };
}

/**
 * A time of day as typed, in seconds from midnight: "15:20", "3:20:05 pm", "3 PM", "1520". NaN when
 * it is none. Without AM or PM a 24-hour time.
 */
export function readTime(text) {
  const m = /^\s*(\d{1,2})(?:[:.]?(\d{2})(?:[:.]?(\d{2}))?)?\s*(?:([ap])\.?\s*m?\.?)?\s*$/i.exec(String(text || ''));
  if (!m) return NaN;
  let h = Number(m[1]);
  const half = m[4]?.toLowerCase();
  if (half && (h < 1 || h > 12)) return NaN;
  if (half) h = (h % 12) + (half === 'p' ? 12 : 0);
  if (!half && m[2] === undefined) return NaN; // ("15" alone could be anything)
  const [min, s] = [Number(m[2] || 0), Number(m[3] || 0)];
  return h < 24 && min < 60 && s < 60 ? h * 3600 + min * 60 + s : NaN;
}

const DAY_MS = 86400000;
/**
 * Where a time of day is in the playlist: { marks: [{ index, t }], exact }, in playing order. Two
 * or more marks when the playlist has that time more than once: it runs past midnight into the same
 * time of the next day, or the clocks went back (clockBack). In a gap, exact is false and the one
 * mark is the nearest footage. null for an empty playlist.
 */
export function marksAt(clips, seconds, past = false) {
  const found = new Map(); // the day and the pass it is in -> its mark
  let near = null;
  const days = new Set();
  const at = clips.map(startMs);
  for (const ms of at) if (Number.isFinite(ms)) days.add(Math.floor(ms / DAY_MS));
  // (a drive's last clip can run over midnight with no clip named for the day after; the nearest
  // footage is looked for only on the days that have clips, and for an end, past: true, also there)
  // (by their names: a clip named late can start before midnight, on a day that is not in the list)
  const named = new Set(clips.map((c) => Math.floor(keyMs(c.key) / DAY_MS)).filter(Number.isFinite));
  for (const d of named) days.add(d).add(d + 1);
  clips.forEach((c, index) => {
    if (!Number.isFinite(at[index])) return;
    const own = Math.floor(at[index] / DAY_MS);
    for (const day of days) {
      const t = (day * DAY_MS + seconds * 1000 - at[index]) / 1000;
      const off = t < 0 ? -t : Math.max(0, t - lenOf(c));
      if (off === 0) {
        // (clips overlap by a second, or touch: the later one, which has started)
        const k = `${day} ${c.clockBack && own === day ? 'again' : ''}`;
        const had = found.get(k);
        if (!had || at[index] >= at[had.index]) found.set(k, { index, t });
      } else if ((named.has(day) || (past && named.has(day - 1))) && (!near || off < near.off)) near = { off, index, t: t < 0 ? 0 : lenOf(c) };
    }
  });
  if (found.size) return { marks: [...found.values()].sort((a, b) => a.index - b.index || a.t - b.t), exact: true };
  return near && { marks: [{ index: near.index, t: near.t }], exact: false };
}

/**
 * The playlist's first and last moment, { first, last } ({ index, t } each), when a time of day is
 * before the one or after the other: footage of it may be in another hour or recording. null when
 * it lies between them on some day.
 */
export function outside(clips, seconds) {
  let first = null;
  let last = null;
  clips.forEach((c, index) => {
    const ms = startMs(c);
    if (!Number.isFinite(ms)) return;
    const to = ms + lenOf(c) * 1000;
    if (!first || ms < first.ms) first = { ms, index };
    if (!last || to > last.ms) last = { ms: to, index };
  });
  if (!first) return null;
  for (let day = Math.floor(first.ms / DAY_MS); day * DAY_MS <= last.ms; day++) {
    const at = day * DAY_MS + seconds * 1000;
    if (at >= first.ms && at <= last.ms) return null;
  }
  return { first: { index: first.index, t: 0 }, last: { index: last.index, t: lenOf(clips[last.index]) } };
}

/** The parts of an export, cut to the 60 minutes it can be when they are only a little over. */
export function fitted(parts) {
  const secs = parts.reduce((n, p) => n + (p.to - p.from), 0);
  let over = secs - MAX_SECONDS;
  if (over <= 0 || over > OVER_SECONDS) return { parts, secs, cut: false };
  over += 0.05; // (the server adds them up rounded)
  const out = [...parts];
  while (out.length && over > 0) {
    const p = out.pop();
    const left = p.to - p.from - over;
    over = -left;
    if (left >= 0.5) out.push({ ...p, to: p.from + left });
  }
  return { parts: out, secs: out.reduce((n, p) => n + (p.to - p.from), 0), cut: true };
}

/** Whether two entries are the same clip: its time, and (where files are known) a file of it. */
function sameClip(a, b) {
  if (!a || !b || a.key !== b.key) return false;
  const had = Object.values(a.files || {});
  const has = Object.values(b.files || {});
  return !had.length || !has.length || had.some((p) => has.includes(p));
}
/**
 * A mark { index, t, clip } in this playlist: the same one while its clip is
 * still there, moved when the clip is elsewhere in the list, null when it is gone.
 */
export function placed(clips, mark) {
  if (sameClip(mark.clip, clips[mark.index])) return mark;
  const index = clips.findIndex((c) => sameClip(mark.clip, c));
  return index < 0 ? null : { ...mark, index };
}

export function createExportPanel({ vehicleId, clips, position, units = () => 'mph', toast = null, seek = null, onRange = null }) {
  addCss();
  function nudges(which) {
    const name = which === 'start' ? 'the start' : 'the end';
    const b = (d) => `<button type="button" data-x="nudge" data-which="${which}" data-d="${d}" aria-label="Move ${name} ${Math.abs(d)} second${Math.abs(d) === 1 ? '' : 's'} ${d < 0 ? 'earlier' : 'later'}">${d < 0 ? '−' : '+'}${Math.abs(d)} s</button>`;
    return `${b(-5)}${b(-1)}${b(1)}${b(5)}${seek ? `<button type="button" data-x="goto" data-which="${which}" aria-label="Show ${name} in the player">Go to</button>` : ''}`;
  }
  const typed = (which) => `<div class="xp-type"><label>or type a time <input type="text" data-x="${which}-time" autocomplete="off" spellcheck="false" autocapitalize="off" enterkeyhint="done" aria-label="${which === 'start' ? 'Start' : 'End'}, as a time of day"></label><button type="button" data-x="type" data-which="${which}" aria-label="Use the time typed as the ${which}">Set</button></div>`;
  // a floating panel, not a <dialog>: the pages' keyboard shortcuts pause
  // while a dialog is open, and the player should stay usable beside this
  const el = document.createElement('section');
  el.className = 'xp';
  el.hidden = true;
  el.setAttribute('role', 'dialog');
  el.setAttribute('aria-modal', 'false');
  el.setAttribute('aria-label', 'Export video');
  el.innerHTML = `
    <div class="xp-h"><b>Export video</b><span class="xp-hb"><button type="button" class="xp-size" data-x="size" aria-expanded="true">Smaller</button><button type="button" class="xp-x" data-x="close" aria-label="Close">✕</button></span></div>
    <div class="xp-b">
      <p class="xp-sum" style="margin:0">Play or scrub to the moment, then set the start and the end here, or type them; the times are the time of day on the video's clock. Fine-tune them by a second or five. The cameras are rendered into one video on the server, with the date, time and speed.</p>
      <p class="xp-now" data-x="now" aria-live="off" style="margin:0"></p>
      <div class="xp-mark">
        <div class="xp-row"><span class="xp-k">Start</span><span class="xp-v" data-x="start">—</span><button type="button" data-x="set-start">Set start here</button></div>
        <div class="xp-nudge" data-x="nudge-start">${nudges('start')}</div>
        ${typed('start')}
      </div>
      <div class="xp-mark">
        <div class="xp-row"><span class="xp-k">End</span><span class="xp-v" data-x="end">—</span><button type="button" data-x="set-end">Set end here</button></div>
        <div class="xp-nudge" data-x="nudge-end">${nudges('end')}</div>
        ${typed('end')}
      </div>
      <p class="xp-hint" data-x="hint" hidden></p>
      <p class="xp-note" role="status" data-x="note" hidden></p>
      <p class="xp-sum" data-x="sum" style="margin:0"></p>
      <ol class="xp-list" data-x="list" aria-label="Clips in this export"></ol>
      <div class="xp-sel">
        <label>Cameras<select data-x="camera"></select></label>
        <label>Speed in<select data-x="units"><option value="mph">mph</option><option value="kmh">km/h</option></select></label>
      </div>
      <label class="xp-priv"><input type="checkbox" data-x="privacy"> Privacy: leave out the speed, the car's name and the file's hidden details (the date and time stay)</label>
      <div data-x="run" hidden>
        <p class="xp-sum" data-x="state" style="margin:0 0 6px"></p>
        <div class="xp-bar" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-label="Export progress"><i data-x="bar"></i></div>
      </div>
      <div class="xp-files" data-x="files" hidden></div>
      <p class="xp-err" data-x="err" role="alert" hidden></p>
      <div class="xp-others" data-x="others" hidden></div>
    </div>
    <div class="xp-f">
      <button type="button" data-x="cancel" hidden>Cancel export</button>
      <a class="xp-btn xp-go" data-x="download" hidden download>Download video</a>
      <button type="button" class="xp-go" data-x="go">Export video</button>
    </div>`;
  document.body.appendChild(el);
  const $ = (k) => el.querySelector(`[data-x="${k}"]`);
  let start = null;
  let end = null;
  let job = null;
  let poll = 0;
  let turn = 0;
  // the other exports on the server (made before this page was opened, or in another tab)
  let others = [];
  let othersPoll = 0;
  let othersTurn = 0;
  let othersHtml = '';
  let h24 = false;
  // the camera chosen last, remembered in this browser (all of them in one video at first)
  let wanted = 'grid';
  try { wanted = localStorage.getItem('sentry-export-camera') || 'grid'; } catch { /* the grid */ }
  // small: only the player's time and the two Set buttons, so a phone's player stays usable
  let small = false;
  function setSmall(on) {
    small = on;
    el.classList.toggle('xp-small', on);
    $('size').textContent = on ? 'Larger' : 'Smaller';
    $('size').setAttribute('aria-expanded', String(!on));
  }
  const smallScreen = () => Boolean(globalThis.matchMedia?.('(max-width:600px), (max-height:480px)').matches);

  const list = () => (clips() || []).map((c) => ({ ...c, key: keyOf(c.key) })).filter((c) => c.key);
  const here = () => {
    const p = position() || {};
    return { index: Math.max(0, p.index | 0), t: fin(p.t) ? p.t : 0 };
  };
  // a mark keeps the clip it was made on: the playlist under it can change
  const mark = (all, p) => ({ index: p.index, t: p.t, clip: all[p.index] });
  /** Marks whose clips moved in the list move along; when one is gone both are cleared. Whether they changed. */
  function settle(all) {
    if (!all.length || (!start && !end)) return false;
    const a = start && placed(all, start);
    const b = end && placed(all, end);
    if (a === start && b === end) return false;
    const lost = (start && !a) || (end && !b);
    start = lost ? null : a;
    end = lost ? null : b;
    return true;
  }
  function label(p, all) {
    const c = all[p.index];
    if (!c) return '—';
    const w = wall(c, p.t, h24);
    return `${w.clock} · ${w.date}`;
  }
  // ---------- a start or an end typed as a time of day ----------
  // the last one typed and where else in the playlist that time is (its day, or the hour the
  // clocks went back over): "Use the other one" goes through them
  let choice = null; // { which, marks, at }
  function note(text, other = false) {
    $('note').innerHTML = text ? `<span>${esc(text)}</span>${other ? '<button type="button" data-x="other">Use the other one</button>' : ''}` : '';
    $('note').hidden = !text;
    if (!other) choice = null;
  }
  const clockOf = (p, all) => wall(all[p.index], p.t, h24).clock;
  /** Put a typed mark in place, the other end kept sensible; what there is to say about it. */
  function putTyped(which, p, all) {
    const before = (a, b) => a.index < b.index || (a.index === b.index && a.t < b.t);
    if (which === 'start') {
      start = mark(all, p);
      if (!end || !before(start, end)) end = mark(all, moved(all, start, 30));
      return '';
    }
    end = mark(all, p);
    if (!start) start = mark(all, moved(all, end, -30));
    if (!before(end, start)) return '';
    [start, end] = [end, start];
    return 'That end is before the start, so the two were swapped.';
  }
  const shown = { start: '', end: '' }; // what the boxes were given: nothing to do while one still says it
  /** Whether a box holds something typed that is no time of day. */
  function refused(which) {
    const { value } = $(`${which}-time`);
    return value !== shown[which] && Boolean(String(value || '').trim()) && !Number.isFinite(readTime(value));
  }
  const sayRefused = (which) => err(`Type the ${which} as a time of day, like ${h24 ? '15:20 or 15:20:30' : '3:20 PM or 3:20:30 PM'}.`);
  /** Draws what was typed in one box; a refused time in the other stays there, and is still said. */
  function drawSet(which) {
    const other = which === 'start' ? 'end' : 'start';
    const wrong = refused(other) ? $(`${other}-time`).value : null;
    draw(true);
    if (wrong === null) return;
    $(`${other}-time`).value = wrong;
    sayRefused(other);
  }
  function setTyped(which) {
    const box = $(`${which}-time`);
    if (box.value === shown[which]) return;
    const all = list();
    settle(all);
    const text = String(box.value || '').trim();
    const secs = readTime(text);
    if (!text) { drawSet(which); return; }
    if (refused(which)) { note(''); sayRefused(which); return; }
    const got = marksAt(all, secs, which === 'end');
    if (!got) return;
    err('');
    // the same time twice: the end goes after the start; the start where the player is nearest
    const from = which === 'end' ? start : null;
    const now = here().index;
    let at = 0;
    if (got.marks.length > 1) {
      at = from ? got.marks.findIndex((m) => m.index > from.index || (m.index === from.index && m.t > from.t))
        : got.marks.reduce((best, m, i) => (Math.abs(m.index - now) < Math.abs(got.marks[best].index - now) ? i : best), 0);
      if (at < 0) at = got.marks.length - 1;
    }
    const said = [];
    if (!got.exact) {
      // (only what is open here is known: another hour or recording may have that time)
      const open = outside(all, secs);
      const nearest = `The nearest is ${clockOf(got.marks[0], all)}.`;
      said.push(open
        ? `${text} is outside the footage open here (${clockOf(open.first, all)} to ${clockOf(open.last, all)}). ${nearest} For other times open the whole day, or the recording of that time.`
        : `There is no footage at ${text}. ${nearest}`);
    }
    said.push(putTyped(which, got.marks[at], all));
    const twice = got.marks.length > 1 && !said[0];
    if (twice) {
      choice = { which, marks: got.marks.map((m) => mark(all, m)), at };
      said.push(twiceText(choice, all));
    }
    note(said.filter(Boolean).join(' '), twice);
    drawSet(which);
  }
  /** Which of two or more moments of the same clock time is used. */
  function twiceText({ marks, at }, all) {
    const m = marks[at];
    const days = new Set(marks.map((x) => wall(all[x.index], x.t, h24).date));
    if (days.size === marks.length) return `This time is here on ${marks.length} days: the one on ${wall(all[m.index], m.t, h24).date} is used.`;
    return `The clocks went back, so this time is here ${marks.length === 2 ? 'twice' : `${marks.length} times`}: the ${['first', 'second', 'third'][at] || `${at + 1}th`} is used.`;
  }
  function useOther() {
    if (!choice) return;
    const all = list();
    const marks = choice.marks.map((m) => placed(all, m));
    if (marks.some((m) => !m)) { note(''); return; }
    const next = { ...choice, marks, at: (choice.at + 1) % marks.length };
    const swapped = putTyped(next.which, marks[next.at], all);
    choice = next;
    note([swapped, twiceText(next, all)].filter(Boolean).join(' '), !swapped);
    draw(true);
  }
  /** The marks' times in the boxes, unless one is being typed in. */
  function drawTyped(all, force = false) {
    for (const [which, p] of [['start', start], ['end', end]]) {
      const box = $(`${which}-time`);
      if (!force && document.activeElement === box) continue;
      shown[which] = p && all[p.index] ? clockOf(p, all) : '';
      box.value = shown[which];
      box.placeholder = h24 ? '15:20:00' : '3:20:00 PM';
    }
  }
  // where the player is now: what "Set start here" would take
  let nowTimer = 0;
  function drawNow() {
    const all = list();
    const p = here();
    $('now').innerHTML = all[p.index] ? `Player now at <b>${esc(label(p, all))}</b>` : '';
  }
  function draw(typedNow = false) {
    const all = list();
    settle(all);
    drawTyped(all, typedNow);
    $('start').textContent = start ? label(start, all) : '—';
    $('end').textContent = end ? label(end, all) : '—';
    drawNow();
    const { parts, secs, cut } = fitted(start && end ? partsBetween(all, start, end) : []);
    if (onRange) {
      // (only while the panel is open: an export followed after closing it draws nothing)
      if (!start || !end || el.hidden) onRange(null);
      else {
        const later = end.index > start.index || (end.index === start.index && end.t >= start.t);
        onRange(later ? { start, end } : { start: end, end: start });
      }
    }
    // the cameras these clips have
    const have = CAMS.filter((cam) => parts.some((p) => p.clip.files?.[cam]));
    const sel = $('camera');
    sel.innerHTML = `<option value="grid">All cameras in one video (grid)</option>${have.length > 1 ? '<option value="each">Each camera, separate files</option>' : ''}${have.map((c) => `<option value="${c}">${CAM_NAME[c]} only</option>`).join('')}`;
    // (clips without that camera: the grid this time, and the choice stays for the next ones)
    sel.value = [...sel.options].some((o) => o.value === wanted) ? wanted : 'grid';
    const eachTooLong = sel.value === 'each' && secs * have.length > MAX_EACH_SECONDS;
    // a stretch set over a gap in the footage says so: the video jumps there
    const gaps = [];
    for (let k = 0; k + 1 < parts.length; k++) {
      const a = parts[k];
      if (!follows(all, a.i)) {
        const w1 = wall(a.clip, a.to, h24);
        const w2 = wall(parts[k + 1].clip, parts[k + 1].from, h24);
        gaps.push(`${w1.clock} → ${w2.date === w1.date ? '' : `${w2.date} `}${w2.clock}`);
      }
    }
    $('sum').innerHTML = parts.length
      ? `<b>${len(secs)}</b> from <b>${parts.length}</b> clip${parts.length === 1 ? '' : 's'}${gaps.length ? ` — it skips ${gaps.length === 1 ? 'a gap' : `${gaps.length} gaps`} in the footage (${esc(gaps.slice(0, 3).join(', '))}${gaps.length > 3 ? ', …' : ''})` : ''}${cut ? ', cut to the 60 minutes an export can be' : ''}${secs > MAX_SECONDS ? ' — too long: an export can be up to 60 minutes' : eachTooLong ? ` — too long for each camera on its own: up to ${Math.floor(MAX_EACH_SECONDS / have.length / 60)} minutes for ${have.length} cameras` : ''}`
      : 'Set a start and an end to see the clips it covers.';
    $('list').hidden = !parts.length;
    $('list').innerHTML = parts.map((p, k) => {
      const w = wall(p.clip, 0, h24);
      const cams = CAMS.filter((c) => p.clip.files?.[c]).length;
      const whole = p.from < 0.5 && p.to >= lenOf(p.clip) - 0.5;
      return `<li><span class="n">${k + 1}</span><span><span class="t">${esc(w.clock)}</span> ${p.clip.cat ? `· ${esc(p.clip.cat)} ` : ''}· ${cams} camera${cams === 1 ? '' : 's'}</span><span class="p">${whole ? 'whole clip' : `${mmss(p.from)}–${mmss(p.to)}`}</span></li>`;
    }).join('');
    const busy = job && ACTIVE.includes(job.state);
    $('go').disabled = busy || !parts.length || secs > MAX_SECONDS || eachTooLong;
    // once a video is ready, Download is the main button
    const ready = job?.state === 'done';
    $('go').classList.toggle('xp-again', ready);
    $('go').textContent = ready ? 'Export again' : 'Export video';
    $('set-start').disabled = busy;
    $('set-end').disabled = busy;
    for (const b of el.querySelectorAll('[data-x="type"],[data-x="other"],[data-x="start-time"],[data-x="end-time"]')) b.disabled = busy;
    for (const b of el.querySelectorAll('[data-x="nudge"],[data-x="goto"]')) b.disabled = busy || !(b.dataset.which === 'start' ? start : end);
  }
  function showJob() {
    const run = $('run');
    if (!job) { run.hidden = true; $('cancel').hidden = true; $('download').hidden = true; $('files').hidden = true; return; }
    run.hidden = false;
    const pct = Math.round((job.progress || 0) * 100);
    $('bar').style.width = `${pct}%`;
    el.querySelector('[role=progressbar]').setAttribute('aria-valuenow', String(pct));
    const words = {
      waiting: 'Waiting for the export before it…',
      running: `Rendering… ${pct}% (${mmss(job.done || 0)} of ${mmss(job.seconds || 0)})`,
      done: `Ready: ${len(job.seconds)}${job.files?.length ? `, ${job.files.length} videos, one per camera` : ''}, ${(job.bytes / 1e6).toFixed(1)} MB. It is kept on the server for a day.${job.notes?.length ? ` Note: ${job.notes.join('; ')}.` : ''}`,
      failed: `The export failed: ${job.error || 'unknown error'}`,
      cancelled: 'Cancelled.',
      expired: 'This export was removed after a day.'
    };
    $('state').textContent = words[job.state] || job.state;
    $('cancel').hidden = !ACTIVE.includes(job.state);
    const dl = $('download');
    const each = job.state === 'done' && Array.isArray(job.files) && job.files.length > 0;
    dl.hidden = job.state !== 'done' || each;
    if (job.state === 'done' && !each) {
      dl.href = `/api/exports/${encodeURIComponent(job.id)}/file`;
      dl.setAttribute('download', job.name || 'export.mp4');
    }
    // one download per camera
    const files = $('files');
    files.hidden = !each;
    files.innerHTML = each ? exportLinks(job, 'xp-btn') : '';
    draw();
  }
  let dead = false;
  async function follow() {
    clearTimeout(poll);
    if (dead || !job || !ACTIVE.includes(job.state)) return;
    const mine = ++turn;
    try {
      const now = await call('GET', `/api/exports/${encodeURIComponent(job.id)}`);
      if (mine !== turn) return; // asked again meanwhile: that answer counts
      job = now;
    } catch (e) {
      if (mine !== turn) return;
      // the server restarted (only finished exports are kept over that): this one is gone
      if (e.status === 404) job = { ...job, state: 'failed', error: 'the server restarted while it was being made. Start it again.' };
    }
    if (dead) return;
    showJob();
    if (!ACTIVE.includes(job.state)) setSmall(false); // how it ended, and its download, are seen
    if (job.state === 'done') toast?.(READY);
    poll = setTimeout(follow, 1500);
  }
  // what else is on the server: an export goes on when its page is left, so its video is offered here
  function showOthers() {
    const rows = others.filter((x) => x.id !== job?.id && (x.state === 'done' || ACTIVE.includes(x.state)));
    const html = rows.length ? `<span class="xp-k">Other exports on the server</span>${rows.map((x) => `<div class="xp-other"><span>${esc(String(x.title || 'Export').replace(/^Export (?=.)/, ''))}${x.state === 'done' ? '' : ` · ${x.state === 'waiting' ? 'waiting' : `rendering ${Math.round((x.progress || 0) * 100)}%`}`}</span>${x.state === 'done'
      ? `<div class="xp-files">${exportLinks(x, 'xp-btn')}</div>`
      : `<button type="button" data-x="cancel-other" data-id="${esc(x.id)}">Cancel this export</button>`}</div>`).join('')}` : '';
    $('others').hidden = !rows.length;
    const ready = rows.filter((x) => x.state === 'done').length;
    $('hint').textContent = ready ? `${ready === 1 ? 'An export is' : `${ready} exports are`} ready to download: press Larger.` : '';
    $('hint').hidden = !ready;
    // (drawn again only when it changed: a link in use stays)
    if (html !== othersHtml) $('others').innerHTML = html;
    othersHtml = html;
  }
  async function loadOthers() {
    clearTimeout(othersPoll);
    if (dead) return;
    const mine = ++othersTurn;
    const vid = vehicleId();
    try {
      const got = (await call('GET', `/api/exports${vid ? `?vehicle=${encodeURIComponent(vid)}` : ''}`)).exports || [];
      if (dead || mine !== othersTurn) return;
      if (got.some((x) => x.id !== job?.id && x.state === 'done' && others.some((o) => o.id === x.id && ACTIVE.includes(o.state)))) toast?.(READY);
      others = got;
      // this panel's own video, removed since: no dead link
      // (a list asked for before it finished still says running: that is no removal)
      const own = got.find((x) => x.id === job?.id);
      if (job?.state === 'done' && (!own || own.state === 'expired')) {
        job = { ...job, state: 'expired' };
        showJob();
      }
    } catch { /* asked again below, or when the panel is opened again */ }
    if (dead || mine !== othersTurn) return;
    showOthers();
    if (others.some((x) => x.id !== job?.id && ACTIVE.includes(x.state))) othersPoll = setTimeout(loadOthers, 3000);
  }
  function err(text) {
    $('err').textContent = text || '';
    $('err').hidden = !text;
    if (text) setSmall(false);
  }

  el.addEventListener('click', async (e) => {
    const k = e.target.closest('[data-x]')?.dataset.x;
    const all = list();
    const changed = settle(all);
    if (k === 'close') close();
    else if (k === 'size') setSmall(!small);
    else if (k === 'set-start') {
      start = mark(all, here());
      if (!end || partsBetween(all, start, end).length === 0) {
        // a first start: end 30 seconds on (not past a gap in the footage), so the list shows at once
        end = mark(all, moved(all, start, 30));
      }
      note('');
      err('');
      draw();
    } else if (k === 'nudge') {
      const b = e.target.closest('[data-x]');
      const d = Number(b.dataset.d) || 0;
      if (b.dataset.which === 'start' && start) start = mark(all, moved(all, start, d));
      else if (b.dataset.which === 'end' && end) end = mark(all, moved(all, end, d));
      note('');
      err('');
      draw();
    } else if (k === 'type') {
      setTyped(e.target.closest('[data-x]').dataset.which);
    } else if (k === 'other') {
      useOther();
    } else if (k === 'goto' && seek) {
      const p = e.target.closest('[data-x]').dataset.which === 'start' ? start : end;
      if (p) { seek({ index: p.index, t: p.t }); setTimeout(drawNow, 300); }
    } else if (k === 'set-end') {
      end = mark(all, here());
      if (!start) start = mark(all, moved(all, end, -30));
      note('');
      err('');
      draw();
    } else if (k === 'go') {
      // (a typed time that could not be read: said again, never the stretch from before it)
      const wrong = ['start', 'end'].find(refused);
      if (wrong) { setTyped(wrong); return; }
      const { parts } = fitted(start && end ? partsBetween(all, start, end) : []);
      if (!parts.length) {
        err(changed ? 'The footage on screen changed: set the start and the end again.' : 'Set a start and an end first.');
        draw();
        return;
      }
      err('');
      $('go').disabled = true;
      try {
        const vid = vehicleId();
        job = await call('POST', vid ? `/api/vehicles/${encodeURIComponent(vid)}/exports` : '/api/exports', {
          camera: $('camera').value, units: $('units').value, privacy: $('privacy').checked,
          clips: parts.map((p) => ({ key: p.clip.key, files: p.clip.files, from: Number(p.from.toFixed(3)), to: Number(p.to.toFixed(3)) }))
        });
        showJob();
        follow();
        loadOthers(); // (the export before this one is still there to download)
      } catch (ex) {
        err(ex.message);
        draw();
      }
    } else if (k === 'cancel' && job) {
      $('cancel').disabled = true;
      err('');
      try { await call('DELETE', `/api/exports/${encodeURIComponent(job.id)}`); } catch (ex) { err(ex.message); }
      $('cancel').disabled = false;
      // the server says how it ended: it may have been finished already, or not be reachable
      await follow();
    } else if (k === 'cancel-other') {
      const b = e.target.closest('[data-x]');
      b.disabled = true;
      err('');
      try { await call('DELETE', `/api/exports/${encodeURIComponent(b.dataset.id)}`); } catch (ex) { err(ex.message); }
      b.disabled = false;
      await loadOthers();
    }
  });
  el.addEventListener('change', (e) => {
    // (a time typed and left with Tab counts too)
    const which = /^(start|end)-time$/.exec(e.target.dataset?.x || '')?.[1];
    if (which) { setTyped(which); return; }
    if (e.target.matches('[data-x="camera"]')) {
      wanted = e.target.value;
      try { localStorage.setItem('sentry-export-camera', wanted); } catch { /* this time only */ }
      draw();
    }
    if (e.target.matches('[data-x="privacy"]')) { try { localStorage.setItem('sentry-export-privacy', e.target.checked ? '1' : '0'); } catch { /* this time only */ } }
  });
  el.addEventListener('keydown', (e) => {
    const which = e.key === 'Enter' && /^(start|end)-time$/.exec(e.target?.dataset?.x || '')?.[1];
    if (which) { e.preventDefault(); e.stopPropagation(); setTyped(which); }
    else if (e.key === 'Escape') { e.stopPropagation(); close(); }
    // (after a press on Set start here the focus stays on that button: the keys that move the
    // video still do. Space and Enter are the button's, and no letter gets out: e would close this)
    else if (['ArrowLeft', 'ArrowRight', ',', '.'].includes(e.key) && e.target?.closest?.('button, a')) return;
    // keys typed in the panel are the panel's, not the player's shortcuts
    else if (!e.ctrlKey && !e.metaKey) e.stopPropagation();
  });

  async function open(whole = false) {
    h24 = await useClock24();
    if (dead) return; // (the page was left meanwhile)
    $('units').value = units() === 'kmh' ? 'kmh' : 'mph';
    // the privacy choice is remembered in this browser (off at first)
    try { $('privacy').checked = localStorage.getItem('sentry-export-privacy') === '1'; } catch { /* off */ }
    // (all of it when an export of this panel runs or is ready, or an error is to be read)
    setSmall(!whole && smallScreen() && !job && $('err').hidden);
    el.hidden = false;
    settle(list());
    if (!start) {
      // a first look: from here, 30 seconds on
      el.querySelector('[data-x="set-start"]').click();
    }
    draw();
    showJob();
    clearInterval(nowTimer);
    // (the playlist can change while the panel is open: the marks and the list follow)
    nowTimer = setInterval(() => { if (settle(list())) draw(); else drawNow(); }, 250);
    loadOthers();
  }
  function close() {
    el.hidden = true;
    clearInterval(nowTimer);
    onRange?.(null);
  }
  /**
   * Open with a start and an end ({ index, t } each, in the playlist now): all of the playlist when
   * they are left out, as for an hour opened from the Footage page. Call it once the clips are in.
   */
  async function openWith(from = null, to = null) {
    const all = list();
    if (all.length) {
      const inside = (p) => ({ index: Math.min(all.length - 1, Math.max(0, p.index | 0)), t: Math.max(0, Number(p.t) || 0) });
      start = mark(all, inside(from || { index: 0, t: 0 }));
      end = mark(all, inside(to || { index: all.length - 1, t: lenOf(all[all.length - 1]) }));
      note('');
      err('');
    }
    // (its marks are set already: what is left is the Export button)
    await open(true);
  }
  return {
    open: () => open(),
    openWith,
    close,
    toggle() { return el.hidden ? open() : close(); },
    isOpen: () => !el.hidden,
    /** The playlist changed (another day or recording): start over. An export being made or ready to download stays. */
    reset() { start = null; end = null; note(''); if (job && job.state !== 'done' && !ACTIVE.includes(job.state)) job = null; draw(); showJob(); },
    destroy() { dead = true; clearTimeout(poll); clearTimeout(othersPoll); clearInterval(nowTimer); el.remove(); }
  };
}
