// Tesla dashcam telemetry for the heads-up display. GET /api/telemetry?path=
// returns { frames: [[timestampMs, base64 SeiMetadata], ...] }; this decodes the
// protobuf records (see dashcam.proto: gear, speed, pedals, blinkers, autopilot,
// GPS, heading, acceleration).
import { pedalScale } from '/web/pedalScale.js';

const GEAR = ['P', 'D', 'R', 'N'];
const PILOT = ['off', 'FSD', 'Autosteer', 'TACC'];
const KEYS = { 1: 'version', 2: 'gear', 3: 'frame', 4: 'speed', 5: 'pedal', 6: 'steer', 7: 'left', 8: 'right', 9: 'brake', 10: 'pilot', 11: 'lat', 12: 'lon', 13: 'heading', 14: 'ax', 15: 'ay', 16: 'az' };

function bytesOf(b64) {
  const s = atob(b64);
  const out = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
  return out;
}

/** One record as a plain object. */
export function decode(b64) {
  const buf = bytesOf(b64);
  const dv = new DataView(buf.buffer);
  const r = {};
  let p = 0;
  const vint = () => {
    let n = 0;
    let mul = 1;
    for (;;) {
      if (p >= buf.length) throw new RangeError('short');
      const b = buf[p++];
      n += (b & 0x7f) * mul;
      if (!(b & 0x80)) return n;
      mul *= 128;
      if (mul > 2 ** 63) throw new RangeError('long');
    }
  };
  try {
    while (p < buf.length) {
      const tag = vint();
      const field = Math.floor(tag / 8);
      const type = tag % 8;
      let val;
      if (type === 0) val = vint();
      else if (type === 1) { val = dv.getFloat64(p, true); p += 8; }
      else if (type === 5) { val = dv.getFloat32(p, true); p += 4; }
      else if (type === 2) { p += vint(); continue; }
      else break;
      const k = KEYS[field];
      if (k) r[k] = val;
    }
  } catch { /* keep what was read */ }
  r.gear = GEAR[r.gear ?? 0] ?? String(r.gear);
  r.pilot = PILOT[r.pilot ?? 0] ?? String(r.pilot);
  r.left = Boolean(r.left);
  r.right = Boolean(r.right);
  r.brake = Boolean(r.brake);
  return r;
}

const memo = new Map();
/** { t: [ms], r: [records], pedal } for a clip, or null when it has none (pedal: a pedal reading in percent).
 * Fails when it could not be read: that is not remembered, so the next call asks again. */
export function load(path) {
  if (memo.has(path)) return memo.get(path);
  const job = fetch(`/api/telemetry?path=${encodeURIComponent(path)}`, { credentials: 'same-origin' })
    .then((res) => { if (!res.ok) throw new Error(`telemetry: ${res.status}`); return res.json(); })
    .then((data) => {
      const fr = Array.isArray(data?.frames) ? data.frames : [];
      if (!fr.length) return null;
      const r = fr.map((x) => decode(x[1]));
      return { t: fr.map((x) => Number(x[0])), r, pedal: pedalScale(r.map((x) => x.pedal), path) };
    });
  job.catch(() => { if (memo.get(path) === job) memo.delete(path); });
  memo.set(path, job);
  if (memo.size > 30) memo.delete(memo.keys().next().value);
  return job;
}

// (a few points a second draw the same line on the map)
const few = (list) => list.filter((_, n) => n % 8 === 0 || n === list.length - 1);
/** The records for a clip's line on the map (every 8th and the last), or null when it has none.
 * Only those are decoded, and they are not remembered: a whole day's would push out the clips being played. */
export async function route(path) {
  if (memo.has(path)) {
    const tel = await memo.get(path);
    return tel && few(tel.r);
  }
  // (every=8: the server sends only those, and says so; an older one sends every record)
  const res = await fetch(`/api/telemetry?path=${encodeURIComponent(path)}&every=8`, { credentials: 'same-origin' });
  if (!res.ok) throw new Error(`telemetry: ${res.status}`);
  const data = await res.json();
  const frames = Array.isArray(data?.frames) ? data.frames : [];
  return frames.length ? (data.every === 8 ? frames : few(frames)).map((f) => decode(f[1])) : null;
}

// A parked car records nothing: a record further away than this is not of this picture.
const STALE_MS = 3000;
/** The record shown at media time ms; null where the car recorded none. */
export function at(tel, ms) {
  if (!tel) return null;
  let lo = 0;
  let hi = tel.t.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (tel.t[mid] <= ms) lo = mid; else hi = mid - 1;
  }
  return Math.abs(tel.t[lo] - ms) > STALE_MS ? null : tel.r[lo];
}

/** Frames per second from the record spacing. */
export function rate(tel) {
  if (!tel || tel.t.length < 3) return null;
  const gaps = [];
  for (let i = 1; i < Math.min(tel.t.length, 120); i++) gaps.push(tel.t[i] - tel.t[i - 1]);
  gaps.sort((a, b) => a - b);
  const g = gaps[gaps.length >> 1];
  return g > 0 ? 1000 / g : null;
}
