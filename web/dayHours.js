// A day by the hour, shared by the Footage pages and the Viewers of every interface: the rows of
// GET /api/vehicles/:id/hours (a bar of the hour's 60 minutes, a picture, Play and Export), the
// Viewer's hour buttons, and which clips of a playlist are of an hour. An hour is a clock hour: a
// clip is in the one it starts in, and the night the clocks go back the repeated hour is one.
// A pack colours it with CSS variables, on :root or around the rows:
//
//   --dh-fg, --dh-muted, --dh-line, --dh-field, --dh-radius, --dh-font
//   --dh-have (minutes with footage), --dh-gap (the bar under them), --dh-accent (the chosen button)
//   --dh-accent-fg, --dh-sentry, --dh-saved, --dh-can, --dh-encoded (event marks and tags)
//
// Nothing here uses inline handlers or asks the server.

const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const two = (n) => String(n).padStart(2, '0');
const many = (n, one) => `${Number(n || 0).toLocaleString()} ${one}${n === 1 ? '' : 's'}`;

// ---------- hours and clips ----------

/** "3 PM", or "15:00" with a 24-hour clock. */
export function hourShort(hour, h24 = false) {
  const h = ((hour % 24) + 24) % 24;
  return h24 ? `${two(h)}:00` : `${h % 12 || 12} ${h < 12 ? 'AM' : 'PM'}`;
}
/** "3 PM – 4 PM", or "15:00 – 16:00". */
export const hourLabel = (hour, h24 = false) => `${hourShort(hour, h24)} – ${hourShort(hour + 1, h24)}`;
/** A minute of an hour as a time: "3:07 PM", or "15:07". */
export const minuteLabel = (hour, minute, h24 = false) => (h24 ? `${two(hour)}:${two(minute)}` : `${hour % 12 || 12}:${two(minute)} ${hour < 12 ? 'AM' : 'PM'}`);

/** The hour an address asks for (`hour=15`), or null. */
export function readHour(value) {
  return /^\d{1,2}$/.test(String(value ?? '')) && Number(value) < 24 ? Number(value) : null;
}

/** { day, hour } a clip starts in, by its key (or ts): YYYY-MM-DD_HH-MM-SS. null when it has none. */
export function hourOf(clip) {
  const m = /(\d{4}-\d{2}-\d{2})[ _T](\d{2})[:-]\d{2}[:-]\d{2}/.exec(String((typeof clip === 'string' ? clip : clip?.key ?? clip?.ts) ?? ''));
  return m && Number(m[2]) < 24 ? { day: m[1], hour: Number(m[2]) } : null;
}

/** Whether a clip is of that hour of that day (both passes of the hour the clocks went back over). */
export function inHour(clip, day, hour) {
  const at = hourOf(clip);
  return Boolean(at) && at.day === day && at.hour === hour;
}
/** The clips of one hour, in their order; hour null: all of them (the whole day, with the end of a drive past midnight). */
export const clipsOfHour = (clips, day, hour) => (hour === null || hour === undefined ? clips : clips.filter((c) => inHour(c, day, hour)));

/** The hours of a day that have clips in a playlist: [{ hour, clips }], earliest first. */
export function hoursIn(clips, day) {
  const by = new Map();
  for (const c of clips) {
    const at = hourOf(c);
    if (at && at.day === day) by.set(at.hour, (by.get(at.hour) || 0) + 1);
  }
  return [...by].sort((a, b) => a[0] - b[0]).map(([hour, n]) => ({ hour, clips: n }));
}

/**
 * Where an hour starts and ends in a playlist, as the Export panel's marks:
 * { start: { index, t }, end: { index, t } }, or null when it has no clip of that hour.
 * len(clip): its length in seconds when known.
 */
export function hourRange(clips, day, hour, len = (c) => c.len) {
  let first = -1;
  let last = -1;
  clips.forEach((c, i) => {
    if (hour !== null && hour !== undefined && !inHour(c, day, hour)) return;
    if (first < 0) first = i;
    last = i;
  });
  if (first < 0) return null;
  const s = Number(len(clips[last]));
  return { start: { index: first, t: 0 }, end: { index: last, t: s > 0 ? s : 60 } };
}

/**
 * The same moment in another list of clips (the day narrowed to an hour, or widened again):
 * { index, t }, or null when its clip is not in it.
 */
export function sameMoment(clips, clip, t = 0) {
  if (!clip) return null;
  const key = clip.key ?? clip.ts;
  const same = (c) => Boolean(c.clockBack) === Boolean(clip.clockBack);
  let index = clips.findIndex((c) => (c.key ?? c.ts) === key && same(c));
  if (index < 0) index = clips.findIndex((c) => same(c) && (c.keys?.includes(key) || clip.keys?.includes(c.key ?? c.ts)));
  return index < 0 ? null : { index, t };
}

/** The recordings to load for an hour of GET …/hours (all of the day's without one): its rows, { id, startKey, … }. */
export function recordingsOf(answer, hour = null) {
  const all = answer?.recordings || [];
  if (hour === null || hour === undefined) return all;
  const ids = new Set((answer?.hours || []).find((h) => h.hour === hour)?.recordings || []);
  return all.filter((r) => ids.has(r.id));
}

/** The address of a row's picture (a frame of that hour), '' without one. */
export const pictureUrl = (vehicleId, row) => (row?.picture ? `/api/vehicles/${encodeURIComponent(vehicleId)}/recordings/${encodeURIComponent(row.picture.recording)}/thumbnail?at=${encodeURIComponent(row.picture.at)}` : '');

// ---------- the view of a day, remembered in this browser ----------

const VIEW_KEY = 'sentry-footage-day-view';
/** 'hours' (at first) or 'recordings'. */
export function dayView() {
  try { return localStorage.getItem(VIEW_KEY) === 'recordings' ? 'recordings' : 'hours'; } catch { return 'hours'; }
}
export function setDayView(view) {
  try { localStorage.setItem(VIEW_KEY, view === 'recordings' ? 'recordings' : 'hours'); } catch { /* this time only */ }
}
/** The switch "By hour / By recording". button: the pack's own class for its buttons ('' for this file's look). */
export function viewSwitchHtml(view = dayView(), { button = '' } = {}) {
  const b = (k, text) => `<button type="button" class="dh-b ${esc(button)}" data-dh-view="${k}" aria-pressed="${view === k}">${text}</button>`;
  return `<div class="dh-switch" role="group" aria-label="Show this day">${b('hours', 'By hour')}${b('recordings', 'By recording')}</div>`;
}

// ---------- a row ----------

/** The stretches of minutes with footage in a row's map: [[from, to)]. */
export function runs(map) {
  const out = [];
  for (const m of String(map || '').matchAll(/1+/g)) out.push([m.index, m.index + m[0].length]);
  return out;
}

const KIND = { Sentry: 'sentry', Saved: 'saved' };
/** An event's reason in words ('' when it is not known). */
export function reasonText(reason) {
  const s = String(reason || '').replace(/^(sentry_aware|user_interaction|vehicle_auto)_/, '').replace(/_/g, ' ').trim();
  return s ? s[0].toUpperCase() + s.slice(1) : '';
}

/** What the bar shows, in words, for a screen reader. */
export function barText(row, h24 = false) {
  const at = (m) => minuteLabel(m === 60 ? (row.hour + 1) % 24 : row.hour, m % 60, h24);
  const all = runs(row.map);
  const parts = [row.minutes >= 60 ? 'Footage for the whole hour' : `Footage ${all.slice(0, 6).map(([a, b]) => `${at(a)} to ${at(b)}`).join(', ')}${all.length > 6 ? ` and ${all.length - 6} more stretches` : ''}`];
  for (const e of row.events || []) parts.push(`${e.category} event at ${at(e.minute)}${reasonText(e.reason) ? ` (${reasonText(e.reason)})` : ''}`);
  return parts.join('. ');
}

/** The bar of an hour's 60 minutes: where there is footage, and its Sentry and Saved events. */
export function hourBarHtml(row, h24 = false) {
  const text = barText(row, h24);
  // (drawn at 10 units a minute; an event is a mark over its minute, wide enough to see on a phone)
  const have = runs(row.map).map(([a, b]) => `<rect class="dh-have" x="${a * 10}" y="3" width="${(b - a) * 10}" height="10"/>`).join('');
  const quarters = [15, 30, 45].map((m) => `<rect class="dh-q" x="${m * 10 - 0.5}" y="3" width="1" height="10"/>`).join('');
  const events = (row.events || []).map((e) => `<rect class="dh-e dh-e-${KIND[e.category] || 'other'}" x="${Math.min(590, e.minute * 10)}" y="0" width="10" height="16"/>`).join('');
  return `<div class="dh-bar" title="${esc(text)}"><svg viewBox="0 0 600 16" preserveAspectRatio="none" role="img" aria-label="${esc(text)}"><rect class="dh-gap" x="0" y="3" width="600" height="10"/>${have}${quarters}${events}</svg>
    <div class="dh-ticks" aria-hidden="true">${[0, 15, 30, 45].map((m) => `<span>:${two(m)}</span>`).join('')}</div></div>`;
}

/** A row's tags: [{ kind, text }], kind sentry, saved, can, encoded or protected. */
export function hourTags(row) {
  const out = [];
  const enc = row.encoded || {};
  for (const [cat, kind] of Object.entries(KIND)) if (row.byCategory?.[cat]) out.push({ kind, text: row.byCategory[cat] > 1 ? `${row.byCategory[cat]} ${cat}` : cat });
  if (row.can) out.push({ kind: 'can', text: 'CAN' });
  if (enc.clips > 0 && enc.encoded === enc.clips) out.push({ kind: 'encoded', text: 'Converted' });
  else if (enc.encoded > 0) out.push({ kind: 'encoded', text: 'Partly converted' });
  if (row.protected) out.push({ kind: 'protected', text: row.protected === row.recordings?.length ? 'Protected' : 'Partly protected' });
  return out;
}

/**
 * One hour as a row. o:
 *   vehicleId   for the picture
 *   h24         the 24-hour clock setting
 *   bytes       the pack's own size text: (n) => '2.1 GB'
 *   play        the Viewer's address with day and hour (a link); export: the same with export=1
 *   link        the pack's class for the two links ('' for this file's look)
 *   tag         (t) => html, the pack's own tags (default: this file's)
 *   more        html after the two links ('' at first)
 * A row's picture is `.dh-pic` (for web/scrub.js hoverFrames), its root `.dh-row[data-hour]`.
 */
export function hourRowHtml(row, { vehicleId, h24 = false, bytes = String, play = '', export: exp = '', link = '', tag = null, more = '' } = {}) {
  const label = hourLabel(row.hour, h24);
  const src = pictureUrl(vehicleId, row);
  const tags = hourTags(row).map(tag || ((t) => `<span class="dh-tag dh-tag-${t.kind}">${esc(t.text)}</span>`)).join('');
  const cams = row.cameras?.length || 0;
  return `<article class="dh-row" role="listitem" data-hour="${row.hour}" aria-label="${esc(label)}">
    <a class="dh-pic" href="${esc(play)}" tabindex="-1" aria-hidden="true">${src ? `<img class="dh-img" src="${esc(src)}" alt="" loading="lazy" decoding="async">` : ''}<span class="dh-nopic">No picture</span></a>
    <div class="dh-main">
      <div class="dh-top"><h3 class="dh-h">${esc(label)}</h3>${tags ? `<span class="dh-tags">${tags}</span>` : ''}</div>
      ${hourBarHtml(row, h24)}
      <p class="dh-meta">${many(row.minutes, 'minute')} · ${esc(bytes(row.bytes))}${cams ? ` · ${many(cams, 'camera')}` : ''}${row.repeated ? ' · The clocks went back, so this hour was recorded twice' : ''}</p>
    </div>
    <div class="dh-act"><a class="dh-b dh-go ${esc(link)}" data-dh-play href="${esc(play)}" aria-label="Play ${esc(label)}">Play</a><a class="dh-b ${esc(link)}" data-dh-export href="${esc(exp)}" aria-label="Export ${esc(label)}">Export</a>${more}</div>
  </article>`;
}

/** All rows of a day in a list. latestFirst: as the page orders its recordings; o: as hourRowHtml, play and export as (hour) => address. */
export function hoursHtml(rows, { latestFirst = true, play = () => '', export: exp = () => '', ...o } = {}) {
  const list = [...rows].sort((a, b) => (latestFirst ? b.hour - a.hour : a.hour - b.hour));
  return `<div class="dh-list" role="list">${list.map((r) => hourRowHtml(r, { ...o, play: play(r.hour), export: exp(r.hour) })).join('')}</div>`;
}

// ---------- the Viewer's hour buttons ----------

/** Buttons for the hours with footage, and "Whole day". hours: numbers, or rows with an hour; hour: the one loaded, null for the whole day. */
export function hourButtonsHtml(hours, hour = null, h24 = false, { button = '' } = {}) {
  const list = [...new Set(hours.map((h) => (typeof h === 'number' ? h : h.hour)))].sort((a, b) => a - b);
  if (!list.length) return '';
  const none = hour === null || hour === undefined;
  const b = (h, text, label, on) => `<button type="button" class="dh-b ${esc(button)}" data-dh-hour="${h}" aria-pressed="${on}" aria-label="${esc(label)}">${esc(text)}</button>`;
  return `<div class="dh-hours" role="group" aria-label="Hours of this day">${b('', 'Whole day', 'Whole day', none)}${list.map((h) => b(h, hourShort(h, h24), hourLabel(h, h24), h === hour)).join('')}</div>`;
}

/**
 * One listener for everything above inside root: onHour(hour or null) for an hour button,
 * onView('hours' or 'recordings') for the switch (remembered first). Returns a function that ends it.
 */
export function wireHours(root, { onHour = null, onView = null } = {}) {
  const click = (e) => {
    const b = e.target.closest?.('[data-dh-hour],[data-dh-view]');
    if (!b || !root.contains(b) || b.disabled) return;
    if (b.dataset.dhView !== undefined) {
      if (b.getAttribute('aria-pressed') === 'true') return;
      setDayView(b.dataset.dhView);
      onView?.(b.dataset.dhView);
    } else if (b.getAttribute('aria-pressed') !== 'true') onHour?.(readHour(b.dataset.dhHour));
  };
  // (a picture that cannot be made: said, not a torn image)
  const failed = (e) => { if (e.target.classList?.contains('dh-img')) e.target.remove(); };
  root.addEventListener('click', click);
  root.addEventListener('error', failed, true);
  return () => {
    root.removeEventListener('click', click);
    root.removeEventListener('error', failed, true);
  };
}

const CSS = `
.dh-list{display:grid;gap:10px}
.dh-row{display:grid;grid-template-columns:128px minmax(0,1fr) auto;gap:6px 14px;align-items:center;padding:10px;color:var(--dh-fg,inherit);
  background:var(--dh-field,rgba(127,127,127,.08));border:1px solid var(--dh-line,rgba(127,127,127,.25));border-radius:var(--dh-radius,12px);font-family:var(--dh-font,inherit)}
.dh-pic{position:relative;display:grid;place-items:center;aspect-ratio:4/3;overflow:hidden;border-radius:calc(var(--dh-radius,12px) * .6);
  background:var(--dh-gap,rgba(127,127,127,.22));text-decoration:none}
.dh-img{position:absolute;inset:0;width:100%;height:100%;object-fit:cover}
.dh-nopic{font-size:12px;color:var(--dh-muted,inherit)}
.dh-main{min-width:0;display:grid;gap:6px}
.dh-top{display:flex;flex-wrap:wrap;gap:4px 10px;align-items:center}
.dh-h{margin:0;font-size:16px;font-weight:700;line-height:1.25;font-variant-numeric:tabular-nums}
.dh-tags{display:flex;flex-wrap:wrap;gap:4px}
.dh-tag{font-size:11.5px;font-weight:600;line-height:1;padding:4px 7px;border-radius:99px;border:1px solid currentColor}
.dh-tag-sentry{color:var(--dh-sentry,#e5484d)}.dh-tag-saved{color:var(--dh-saved,#d9900a)}
.dh-tag-can{color:var(--dh-can,#2f9e62)}.dh-tag-encoded{color:var(--dh-encoded,#5b7fd9)}.dh-tag-protected{color:var(--dh-muted,inherit)}
.dh-bar svg{display:block;width:100%;height:18px}
.dh-gap{fill:var(--dh-gap,rgba(127,127,127,.22))}.dh-have{fill:var(--dh-have,#3f9d8f)}.dh-q{fill:var(--dh-line,rgba(127,127,127,.5))}
.dh-e{fill:var(--dh-muted,#888)}.dh-e-sentry{fill:var(--dh-sentry,#e5484d)}.dh-e-saved{fill:var(--dh-saved,#d9900a)}
.dh-ticks{display:grid;grid-template-columns:repeat(4,1fr);font-size:10.5px;line-height:1.3;color:var(--dh-muted,inherit);font-variant-numeric:tabular-nums}
.dh-meta{margin:0;font-size:13px;color:var(--dh-muted,inherit);font-variant-numeric:tabular-nums}
.dh-act{display:flex;gap:8px;flex-wrap:wrap;justify-content:flex-end}
.dh-b{display:inline-flex;align-items:center;justify-content:center;min-height:40px;padding:6px 14px;font:inherit;font-size:13.5px;font-weight:600;white-space:nowrap;cursor:pointer;text-decoration:none;
  color:inherit;background:transparent;border:1px solid var(--dh-line,rgba(127,127,127,.4));border-radius:calc(var(--dh-radius,12px) * .7)}
.dh-b:focus-visible,.dh-pic:focus-visible{outline:2px solid var(--dh-accent,#3f9d8f);outline-offset:2px}
.dh-go,.dh-b[aria-pressed="true"]{background:var(--dh-accent,#1f7a6d);color:var(--dh-accent-fg,#fff);border-color:transparent}
.dh-switch{display:inline-flex;gap:6px}
.dh-hours{display:flex;gap:6px;overflow-x:auto;padding:3px;scrollbar-width:thin;overscroll-behavior-x:contain}
.dh-hours .dh-b{flex:none;padding:6px 12px;font-variant-numeric:tabular-nums}
@media (max-width:640px){
  .dh-row{grid-template-columns:88px minmax(0,1fr)}
  .dh-act{grid-column:1/-1}
  .dh-act .dh-b{flex:1;min-height:44px}
}`;
/** This file's styles, once on a page, ahead of the pack's own (which win at the same weight). */
export function addHoursCss() {
  if (document.getElementById('dh-css')) return;
  const style = document.createElement('style');
  style.id = 'dh-css';
  style.textContent = CSS;
  document.head.prepend(style);
}
