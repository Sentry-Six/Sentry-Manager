// Flux core: API client, formatting, dialogs, toasts, shared state.

import { watchPreview } from '/web/previewRequest.js';
export { footMinutes, trackLength } from './duration.js';

export const $ = (sel, root = document) => root.querySelector(sel);
export const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];
export const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
export const icon = (name, cls = 'ico') => `<svg class="${cls}" aria-hidden="true"><use href="#i-${name}"/></svg>`;
export const fin = (n) => typeof n === 'number' && Number.isFinite(n);
export const reducedMotion = () => matchMedia('(prefers-reduced-motion: reduce)').matches || document.documentElement.classList.contains('calm');

export const store = {
  get(k, d) {
    try { const v = localStorage.getItem(`flux:${k}`); return v === null ? d : JSON.parse(v); } catch { return d; }
  },
  set(k, v) {
    try { localStorage.setItem(`flux:${k}`, JSON.stringify(v)); } catch { /* private mode */ }
  }
};

// ---------- formatting ----------
const UNITS = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
export function bytes(n, digits = 1) {
  if (!fin(Number(n)) || n === null) return '—';
  let v = Number(n);
  let i = 0;
  while (Math.abs(v) >= 1024 && i < UNITS.length - 1) { v /= 1024; i++; }
  return `${i === 0 ? Math.round(v) : v.toFixed(v >= 100 ? 0 : digits)} ${UNITS[i]}`;
}
export function rate(bps) {
  if (!fin(bps)) return '—';
  return `${bytes(bps)}/s`;
}
export const pct = (n, d = 0) => (fin(n) ? `${n.toFixed(d)}%` : '—');
export const num = (n, d = 0) => (fin(n) ? n.toLocaleString(undefined, { maximumFractionDigits: d, minimumFractionDigits: d }) : '—');
export const plural = (n, w, ws = `${w}s`) => `${Number(n || 0).toLocaleString()} ${n === 1 ? w : ws}`;
export function dur(ms) {
  if (!fin(ms) || ms < 0) return '—';
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, '0')}s`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ${String(Math.floor((s % 3600) / 60)).padStart(2, '0')}m`;
  return `${Math.floor(s / 86400)}d ${Math.floor((s % 86400) / 3600)}h`;
}
export function clock(sec) {
  if (!fin(sec) || sec < 0) return '0:00';
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  const s = sec - h * 3600 - m * 60;
  return h ? `${h}:${String(m).padStart(2, '0')}:${s.toFixed(1).padStart(4, '0')}` : `${m}:${s.toFixed(1).padStart(4, '0')}`;
}
export function ago(ts) {
  if (!ts) return 'never';
  const s = Math.round((Date.now() - ts) / 1000);
  if (s < 5) return 'just now';
  if (s < 60) return `${s}s ago`;
  if (s < 3600) return `${Math.round(s / 60)}m ago`;
  if (s < 86400) return `${Math.round(s / 3600)}h ago`;
  return `${Math.round(s / 86400)}d ago`;
}
/** 12- or 24-hour clock, from appearance.clock24 in /api/settings. */
export const clockPref = { h24: false };
export const hourOpts = (o = {}) => ({ ...o, hour: clockPref.h24 ? '2-digit' : 'numeric', hour12: !clockPref.h24 });
export const tod = (t, secs = false) => new Date(t).toLocaleTimeString([], hourOpts(secs ? { minute: '2-digit', second: '2-digit' } : { minute: '2-digit' }));
/** A wall-clock time from car text ("2024-05-01 06:07:45", "…_06-07-45", "06:07:45") in the chosen clock. */
export function wall(s, secs = true) {
  const m = /(?:^|[ T_])(\d{1,2})[:-](\d{2})(?:[:-](\d{2}))?$/.exec(String(s || ''));
  if (!m) return String(s || '');
  const tail = `:${m[2]}${secs && m[3] ? `:${m[3]}` : ''}`;
  const hr = Number(m[1]);
  return clockPref.h24 ? `${String(hr).padStart(2, '0')}${tail}` : `${hr % 12 || 12}${tail} ${hr < 12 ? 'AM' : 'PM'}`;
}
export const wallDay = (s) => (s ? `${String(s).slice(0, 10)} ${wall(s)}` : '');
export const when = (ts) => (ts ? new Date(ts).toLocaleString(undefined, hourOpts({ year: 'numeric', month: 'short', day: '2-digit', minute: '2-digit', second: '2-digit' })) : '—');
export const isoish = (ts) => {
  if (!ts) return '—';
  const d = new Date(ts);
  const p = (n) => String(n).padStart(2, '0');
  return wallDay(`${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`);
};
export const watts = (w) => (fin(w) ? `${w >= 10 ? Math.round(w) : w.toFixed(1)} W` : '—');
export function energy(wh) {
  if (!fin(wh)) return '—';
  return wh < 1000 ? `${wh.toFixed(wh < 100 ? 1 : 0)} Wh` : `${(wh / 1000).toFixed(2)} kWh`;
}
export function money(v, cur = '$') {
  if (!fin(v)) return '—';
  const n = v >= 100 ? Math.round(v).toLocaleString() : v.toFixed(2);
  return /^[a-z]+$/i.test(cur) ? `${n} ${cur}` : `${cur}${n}`;
}
export const humanize = (s) => String(s || '').replace(/[_-]+/g, ' ').replace(/^\w/, (c) => c.toUpperCase());
export const dayTitle = (day) => {
  const d = new Date(`${day}T12:00:00`);
  return Number.isNaN(d.getTime()) ? day : d.toLocaleDateString(undefined, { weekday: 'short', month: 'short', day: 'numeric', year: 'numeric' });
};

// ---------- toasts ----------
/** A short message. action: { label, run } puts a button in it (Undo), and it stays 10 s then
 *  (UNDO_MS in web/footageDays.js), or for as long as the button has the pointer or the keyboard. */
export function toast(msg, kind = 'ok', action = null) {
  const box = $('#toasts');
  const el = document.createElement('div');
  el.className = `toast ${kind}`;
  el.innerHTML = `${icon(kind === 'bad' ? 'alert' : 'check')}<span></span>`;
  el.querySelector('span').textContent = msg;
  let timer = 0;
  const close = () => {
    el.classList.add('out');
    setTimeout(() => el.remove(), 300);
  };
  const end = () => {
    if (action && el.matches(':hover, :focus-within')) timer = setTimeout(end, 1000); else close();
  };
  if (action) {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'btn sm';
    b.textContent = action.label;
    b.onclick = () => {
      b.disabled = true; // (once)
      clearTimeout(timer);
      close();
      Promise.resolve().then(action.run).catch((err) => toast(err?.message || String(err), 'bad'));
    };
    el.append(b);
  }
  box.append(el);
  timer = setTimeout(end, action ? 10000 : kind === 'bad' ? 8000 : 4200);
}

// ---------- dialogs ----------
// The one window asks one question at a time: a new one waits for the open one's answer.
let dlgTurn = Promise.resolve();
function openDialog(html, { onOpen, wide = false, active } = {}) {
  const show = () => new Promise((resolve) => {
    if (active && !active()) return resolve({ value: null });
    const dlg = $('#dlg');
    const form = $('#dlg-form');
    dlg.classList.toggle('wide', wide);
    form.innerHTML = html;
    dlg.returnValue = '';
    const done = () => {
      dlg.removeEventListener('close', done);
      resolve({ value: dlg.returnValue, form });
    };
    dlg.addEventListener('close', done);
    dlg.showModal();
    onOpen?.(form, dlg);
  });
  const asked = dlgTurn.then(show);
  // (the pause lets the asker read the ticks of its question before the next one fills the window)
  const next = () => new Promise((r) => setTimeout(r, 0));
  dlgTurn = asked.then(next, next);
  return asked;
}

export async function confirmDialog({ title, body = '', ok = 'Confirm', danger = false, cancel = 'Cancel', active }) {
  const { value } = await openDialog(`<h2>${esc(title)}</h2><div class="dlg-body">${body}</div>
    <div class="dlg-actions"><button class="btn" value="cancel">${esc(cancel)}</button><button class="btn ${danger ? 'danger' : 'primary'}" value="ok" autofocus>${esc(ok)}</button></div>`, { active });
  return value === 'ok';
}

export async function promptDialog({ title, label, value = '', ok = 'Save', type = 'text', body = '', maxlength = 200 }) {
  let input;
  const { value: v } = await openDialog(`<h2>${esc(title)}</h2>${body ? `<div class="dlg-body">${body}</div>` : ''}
    <label class="field" style="margin-top:12px">${esc(label)}<input class="input" name="v" type="${esc(type)}" maxlength="${maxlength}" value="${esc(value)}" autocomplete="${type === 'password' ? 'current-password' : 'off'}"></label>
    <div class="dlg-actions"><button class="btn" value="cancel" formnovalidate>Cancel</button><button class="btn primary" value="ok">${esc(ok)}</button></div>`, {
    onOpen: (form, dlg) => {
      input = form.querySelector('input[name=v]');
      input.focus();
      input.select();
      input.addEventListener('keydown', (e) => {
        if (e.key === 'Enter') { e.preventDefault(); dlg.close('ok'); }
      });
    }
  });
  return v === 'ok' ? input.value : null;
}

export function infoDialog(title, html, wide = true) {
  return openDialog(`<h2>${esc(title)}</h2><div class="dlg-body">${html}</div><div class="dlg-actions"><button class="btn primary" value="ok">Close</button></div>`, { wide });
}

let confirming = null;
async function confirmPassword() {
  if (confirming) return confirming;
  confirming = (async () => {
    for (let i = 0; i < 3; i++) {
      const pw = await promptDialog({
        title: 'Confirm with your password', label: 'Password', type: 'password', ok: 'Confirm',
        body: `<p class="muted">${i ? 'That password was not right. Try again.' : 'This change affects where footage comes from or what code runs, so the server asks for your password again.'}</p>`
      });
      if (pw === null || pw === '') throw new Error('Not changed: the password was not confirmed.');
      try {
        await api('/api/auth/confirm', { body: { password: pw } }, true);
        return;
      } catch (err) {
        if (/Too many/i.test(err.message)) throw err;
      }
    }
    throw new Error('Not changed: the password was not confirmed.');
  })();
  try { return await confirming; } finally { confirming = null; }
}

// ---------- API ----------
export const CLIENT_ID = (crypto.randomUUID ? crypto.randomUUID() : String(Math.random()).slice(2)).slice(0, 64);

export class ApiError extends Error {
  constructor(message, status, data) {
    super(message);
    this.status = status;
    this.data = data;
  }
}

export function signedOut() {
  location.href = `/login?next=${encodeURIComponent(location.pathname + location.hash)}`;
}

/** How long a read may take before it gives up. */
export const READ_TIMEOUT = 20000;
/** JSON API call. opts: { method, body, timeoutMs, headers } */
export async function api(path, opts = {}, retried = false) {
  const init = { credentials: 'same-origin', headers: { 'X-Requested-With': 'sentry-six-manager', ...(opts.headers || {}) } };
  init.method = opts.method || (opts.body !== undefined ? 'POST' : 'GET');
  if (opts.body !== undefined) {
    init.headers['Content-Type'] = 'application/json';
    init.body = JSON.stringify(opts.body);
  }
  // a read gives up after 20 s; a change waits (some run long, and one given
  // up on could still happen on the server). timeoutMs 0 waits for ever.
  const preview = opts.previewWhile && watchPreview(opts.previewWhile);
  const ms = preview ? 0 : opts.timeoutMs ?? (init.method === 'GET' ? READ_TIMEOUT : 0);
  const ctrl = ms ? new AbortController() : null;
  const timer = ctrl ? setTimeout(() => ctrl.abort(), ms) : null;
  if (ctrl) init.signal = ctrl.signal;
  if (preview) init.signal = preview.signal;
  const late = () => new ApiError('The server took too long to answer.', 0);
  let res;
  try {
    res = await fetch(path, init);
  } catch {
    clearTimeout(timer);
    preview?.finish();
    throw ctrl?.signal.aborted ? late() : new ApiError('Can\'t reach the server. If the browser warns about the certificate, reload the page.', 0);
  }
  // the answer's body is under the same clock
  const data = await res.json().catch(() => ({}));
  clearTimeout(timer);
  preview?.finish();
  if (res.status === 401 && !path.startsWith('/api/auth/')) {
    signedOut();
    throw new ApiError('Signed out', 401);
  }
  if (ctrl?.signal.aborted) throw late();
  if (res.status === 403 && data.code === 'CONFIRM_PASSWORD' && !retried) {
    await confirmPassword();
    if (opts.active && !opts.active()) throw new Error('The page changed. Please try again.');
    return api(path, opts, true);
  }
  if (!res.ok) throw new ApiError(data.error || `${res.status} ${res.statusText}`, res.status, data);
  return data;
}

/** A raw-body upload (UI packs), with the password retry. */
export async function upload(path, body, headers) {
  const send = () => fetch(path, { method: 'POST', credentials: 'same-origin', body, headers: { 'X-Requested-With': 'sentry-six-manager', ...headers } });
  let res = await send();
  let data = await res.json().catch(() => ({}));
  if (res.status === 403 && data.code === 'CONFIRM_PASSWORD') {
    await confirmPassword();
    res = await send();
    data = await res.json().catch(() => ({}));
  }
  if (res.status === 401) signedOut();
  if (!res.ok) throw new ApiError(data.error || `Upload failed (${res.status}).`, res.status, data);
  return data;
}

/** Converter calls that only read give up after 30 s; the rest (start, a
 *  benchmark, a check) can take long and wait. */
const QUICK_CONV = /^(get|devices$|subscribeProgress$|unsubscribeProgress$)/;
/** Converter invoke: always resolves to the IPC envelope { ok, value | error }. */
export async function invoke(name, payload, timeoutMs = QUICK_CONV.test(name) ? 30000 : 0) {
  const ctrl = timeoutMs ? new AbortController() : null;
  const timer = ctrl ? setTimeout(() => ctrl.abort(), timeoutMs) : null;
  try {
    const res = await fetch(`/api/converter/invoke/${name}`, {
      method: 'POST', credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'sentry-six-manager', 'X-Client-Id': CLIENT_ID },
      body: payload === undefined ? '' : JSON.stringify(payload),
      ...(ctrl ? { signal: ctrl.signal } : {})
    });
    if (res.status === 401) { signedOut(); return { ok: false, error: { code: 'SIGNED_OUT' } }; }
    const data = await res.json().catch(() => null);
    if (ctrl?.signal.aborted) return { ok: false, error: { code: 'TIMEOUT' } };
    if (!res.ok || !data) return { ok: false, error: { code: data?.error || `HTTP_${res.status}` } };
    return data;
  } catch {
    return { ok: false, error: { code: ctrl?.signal.aborted ? 'TIMEOUT' : 'NETWORK_ERROR' } };
  } finally {
    clearTimeout(timer);
  }
}

// ---------- shared state + bus ----------
export const state = {
  vehicles: [],
  vehicleId: store.get('vehicle', null),
  notes: [],
  power: null,
  system: null
};
export const current = () => state.vehicles.find((v) => v.id === state.vehicleId) || state.vehicles[0] || null;
export const sourceOf = (v) => (v ? v.studioRoot || v.root : null);

const listeners = new Map();
export const bus = {
  on(evt, fn) {
    if (!listeners.has(evt)) listeners.set(evt, new Set());
    listeners.get(evt).add(fn);
    return () => listeners.get(evt)?.delete(fn);
  },
  emit(evt, data) {
    for (const fn of [...(listeners.get(evt) || [])]) {
      try { fn(data); } catch (err) { console.warn(err); }
    }
  }
};

export function setVehicle(id) {
  if (!state.vehicles.some((v) => v.id === id)) return;
  state.vehicleId = id;
  store.set('vehicle', id);
  bus.emit('vehicle', id);
}

export async function loadVehicles() {
  const { vehicles, footageDays } = await api('/api/vehicles');
  state.vehicles = vehicles;
  state.footageDays = footageDays;
  if (!state.vehicles.some((v) => v.id === state.vehicleId)) state.vehicleId = vehicles[0]?.id || null;
  bus.emit('vehicles', vehicles);
  return vehicles;
}

export async function loadNotes() {
  const { notifications } = await api('/api/notifications');
  state.notes = notifications;
  bus.emit('notes', notifications);
  return notifications;
}

/** Disables the button while fn runs; toasts errors. */
export async function busy(btn, fn) {
  if (btn) btn.disabled = true;
  try {
    return await fn();
  } catch (err) {
    if (err?.message !== 'Signed out') toast(err.message || String(err), 'bad');
    return undefined;
  } finally {
    if (btn && btn.isConnected) btn.disabled = false;
  }
}

/** Pretty, escaped, colourised JSON. */
export function jsonHtml(value) {
  const text = JSON.stringify(value, null, 2) ?? 'undefined';
  return esc(text).replace(/(&quot;(?:[^&]|&(?!quot;))*?&quot;)(\s*:)?|\b(true|false|null)\b|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)/g, (m, str, colon, lit, n) => {
    if (str) return colon ? `<span class="j-key">${str}</span>${colon}` : `<span class="j-str">${str}</span>`;
    if (lit) return `<span class="j-lit">${lit}</span>`;
    return `<span class="j-num">${n}</span>`;
  });
}

/** Debounce. */
export function debounce(fn, ms) {
  let t = null;
  return (...a) => {
    clearTimeout(t);
    t = setTimeout(() => fn(...a), ms);
  };
}

export const CATEGORY_COLORS = { Recent: 'cyan', Sentry: 'amber', Saved: 'green', Other: 'muted' };
export const CAMERAS = ['front', 'back', 'left_repeater', 'right_repeater', 'left_pillar', 'right_pillar'];
export const CAMERA_LABEL = { front: 'Front', back: 'Back', left_repeater: 'Left rep.', right_repeater: 'Right rep.', left_pillar: 'Left pillar', right_pillar: 'Right pillar' };
export const CAMERA_SHORT = { front: 'F', back: 'B', left_repeater: 'LR', right_repeater: 'RR', left_pillar: 'LP', right_pillar: 'RP' };

// ---------- live redraws and a highlight ----------
// Text the reader is highlighting (or about to, with the button down) inside
// a region: redrawing that region would take the highlight away before it
// can be copied. Live updates of it wait until the highlight is gone (mouse,
// Shift + arrows or Ctrl A alike), then catch up at once with the newest draw.
// A region is an element, a selector, a function returning one, or a list.
let pressing = null;
const heldDraws = new Map();
const regionNodes = (region) => (Array.isArray(region) ? region : [region])
  .map((x) => (typeof x === 'function' ? x() : typeof x === 'string' ? document.querySelector(x) : x))
  .filter(Boolean);
/** True while the reader is highlighting text inside `region` (or pressing to start). */
export function selecting(region) {
  const nodes = regionNodes(region);
  if (!nodes.length) return false;
  if (pressing && nodes.some((n) => n.contains(pressing))) return true;
  const sel = document.getSelection?.();
  if (!sel || sel.isCollapsed || !sel.rangeCount) return false;
  const range = sel.getRangeAt(0);
  return nodes.some((n) => n.contains(range.commonAncestorContainer) || range.intersectsNode?.(n) === true);
}
function runDraw(draw) {
  try {
    const out = draw();
    if (out && typeof out.catch === 'function') out.catch((err) => console.warn(err));
  } catch (err) { console.warn(err); }
}
/**
 * A live (timer, poll or server event) redraw of `region`: drawn now, or held
 * while the reader highlights text in it and drawn once the highlight is gone.
 * Held draws of the same `key` (the draw itself unless given) keep the newest.
 */
export function liveDraw(region, draw, key = draw) {
  if (selecting(region)) {
    heldDraws.set(key, { region, draw });
    return false;
  }
  heldDraws.delete(key);
  runDraw(draw);
  return true;
}
function catchUp() {
  for (const [key, h] of [...heldDraws]) {
    const nodes = regionNodes(h.region);
    if (!nodes.some((n) => n.isConnected)) { heldDraws.delete(key); continue; }
    if (selecting(h.region)) continue;
    heldDraws.delete(key);
    runDraw(h.draw);
  }
}
document.addEventListener('pointerdown', (e) => { pressing = e.button === 0 ? e.target : null; }, true);
document.addEventListener('pointerup', () => { pressing = null; setTimeout(catchUp, 0); }, true);
document.addEventListener('pointercancel', () => { pressing = null; setTimeout(catchUp, 0); }, true);
document.addEventListener('selectionchange', () => { if (!pressing) catchUp(); });
