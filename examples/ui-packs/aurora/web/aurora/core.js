// Aurora core: the API client (password re-check, sign-out), formatting,
// dialogs, toasts and the state every window shares.

import { watchPreview } from '/web/previewRequest.js';
export { footMinutes, trackLength } from './duration.js';
import { trackLength } from './duration.js';
import { UNDO_MS } from '/web/footageDays.js';

export const $ = (sel, root = document) => root.querySelector(sel);
export const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];
export const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
export const icon = (name, cls = '') => `<svg class="ico${cls ? ` ${cls}` : ''}" aria-hidden="true"><use href="#i-${name}"/></svg>`;
export const fin = (n) => typeof n === 'number' && Number.isFinite(n);
export const motionOK = () => !matchMedia('(prefers-reduced-motion: reduce)').matches;

export const store = {
  get(k, d) {
    try {
      const v = localStorage.getItem(`aurora:${k}`);
      return v === null ? d : JSON.parse(v);
    } catch {
      return d;
    }
  },
  set(k, v) {
    try { localStorage.setItem(`aurora:${k}`, JSON.stringify(v)); } catch { /* private mode */ }
  }
};

// ---------- formatting ----------
const UNITS = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
export function bytes(n, digits = 1) {
  if (n === null || n === undefined || !Number.isFinite(Number(n))) return '—';
  let v = Number(n);
  let i = 0;
  while (Math.abs(v) >= 1024 && i < UNITS.length - 1) { v /= 1024; i++; }
  return `${i === 0 ? Math.round(v) : v.toFixed(v >= 100 ? 0 : digits)} ${UNITS[i]}`;
}
export const rate = (bps) => (fin(bps) ? `${bytes(bps)}/s` : '—');
export const pct = (n, d = 0) => (fin(n) ? `${n.toFixed(d)}%` : '—');
export const num = (n, d = 0) => (fin(n) ? n.toLocaleString(undefined, { maximumFractionDigits: d, minimumFractionDigits: d }) : '—');
export const plural = (n, w, ws = `${w}s`) => `${Number(n || 0).toLocaleString()} ${Number(n) === 1 ? w : ws}`;
export function dur(ms) {
  if (!fin(ms) || ms < 0) return '—';
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min ${String(s % 60).padStart(2, '0')} s`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ${String(Math.floor((s % 3600) / 60)).padStart(2, '0')} min`;
  return `${Math.floor(s / 86400)} d ${Math.floor((s % 86400) / 3600)} h`;
}
export function clock(sec) {
  if (!fin(sec) || sec < 0) return '0:00';
  return trackLength(sec);
}
export function ago(ts) {
  if (!ts) return 'never';
  const s = Math.round((Date.now() - ts) / 1000);
  if (s < 10) return 'just now';
  if (s < 60) return `${s} s ago`;
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  if (s < 86400) return `${Math.round(s / 3600)} h ago`;
  return `${Math.round(s / 86400)} d ago`;
}
/** 12- or 24-hour clock, from appearance.clock24 in /api/settings. */
export const clockPref = { h24: false };
export const hourOpts = (o = {}) => ({ ...o, hour: clockPref.h24 ? '2-digit' : 'numeric', hour12: !clockPref.h24 });
export const when = (ts) => (ts ? new Date(ts).toLocaleString(undefined, hourOpts({ month: 'short', day: 'numeric', minute: '2-digit' })) : '—');
export const whenFull = (ts) => (ts ? new Date(ts).toLocaleString(undefined, hourOpts({ year: 'numeric', month: 'short', day: 'numeric', minute: '2-digit', second: '2-digit' })) : '—');
/** A wall-clock time from car text ("2024-05-01 06:07:45", "…_06-07-45", "06:07:45") in the chosen clock. */
export function wall(s, secs = true) {
  const m = /(?:^|[ T_])(\d{1,2})[:-](\d{2})(?:[:-](\d{2}))?$/.exec(String(s || ''));
  if (!m) return String(s || '');
  const tail = `:${m[2]}${secs && m[3] ? `:${m[3]}` : ''}`;
  const hr = Number(m[1]);
  return clockPref.h24 ? `${String(hr).padStart(2, '0')}${tail}` : `${hr % 12 || 12}${tail} ${hr < 12 ? 'AM' : 'PM'}`;
}
/** An hour of the day (0–23) as "3 PM" or "15:00". */
export const hourName = (hr) => (clockPref.h24 ? `${String(hr).padStart(2, '0')}:00` : `${hr % 12 || 12} ${hr < 12 ? 'AM' : 'PM'}`);
export const watts = (w) => (fin(w) ? `${w >= 10 ? Math.round(w) : w.toFixed(1)} W` : '—');
export const energy = (wh) => (fin(wh) ? (wh < 1000 ? `${wh.toFixed(wh < 100 ? 1 : 0)} Wh` : `${(wh / 1000).toFixed(2)} kWh`) : '—');
export function money(v, cur = '$') {
  if (!fin(v)) return '—';
  const n = v >= 100 ? Math.round(v).toLocaleString() : v.toFixed(2);
  return /^[a-z]+$/i.test(cur) ? `${n} ${cur}` : `${cur}${n}`;
}
export const humanize = (s) => String(s || '').replace(/[_-]+/g, ' ').replace(/^\w/, (c) => c.toUpperCase());
const asDay = (day) => new Date(`${day}T12:00:00`);
export const dayTitle = (day) => {
  const d = asDay(day);
  return Number.isNaN(d.getTime()) ? day : d.toLocaleDateString(undefined, { weekday: 'long', month: 'long', day: 'numeric', year: 'numeric' });
};
export const dayParts = (day) => {
  const d = asDay(day);
  if (Number.isNaN(d.getTime())) return { wd: '', dd: day, mon: '' };
  return { wd: d.toLocaleDateString(undefined, { weekday: 'short' }), dd: String(d.getDate()), mon: d.toLocaleDateString(undefined, { month: 'short' }) };
};
export const timeOf = (stamp) => (stamp ? wall(stamp, false) : '');

// ---------- toasts ----------
/** A short message. action: one button in it, { label, run }: the message stays UNDO_MS then. */
export function toast(msg, kind = 'ok', action = null) {
  const box = $('#toasts');
  if (!box) return;
  const el = document.createElement('div');
  el.className = `toast glass ${kind === true || kind === 'bad' ? 'bad' : kind}`;
  el.setAttribute('role', kind === 'bad' || kind === true ? 'alert' : 'status');
  el.innerHTML = `${icon(kind === 'bad' || kind === true ? 'warn' : 'check')}<span></span>`;
  el.querySelector('span').textContent = msg;
  const go = () => {
    // (the keyboard is on its button: it goes once it has left)
    if (el.isConnected && el.contains(document.activeElement)) { setTimeout(go, 1000); return; }
    el.classList.add('out');
    setTimeout(() => el.remove(), 350);
  };
  if (action) {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'btn sm';
    b.textContent = action.label;
    b.addEventListener('click', () => { el.remove(); action.run(); });
    el.append(b);
  }
  box.append(el);
  while (box.children.length > 4) box.firstElementChild.remove();
  setTimeout(go, action ? UNDO_MS : kind === 'bad' || kind === true ? 8000 : 4500);
}

// ---------- dialogs ----------
let dlgBusy = Promise.resolve();
/** Opens the shared glass dialog with `html`; resolves { value, form } when closed. */
export function openDialog(html, { onOpen, wide = false, kind = '', active } = {}) {
  const run = () => new Promise((resolve) => {
    if (active && !active()) return resolve({ value: null });
    const dlg = $('#dlg');
    const form = $('#dlg-form');
    dlg.classList.toggle('wide', wide);
    // a kind with a look of its own (What's new: data-kind="whatsnew")
    dlg.dataset.kind = kind;
    form.innerHTML = html;
    // named by its heading
    const h = form.querySelector('h2');
    if (h) {
      h.id ||= 'dlg-title';
      dlg.setAttribute('aria-labelledby', h.id);
    } else dlg.removeAttribute('aria-labelledby');
    dlg.returnValue = '';
    const done = () => {
      dlg.removeEventListener('close', done);
      resolve({ value: dlg.returnValue, form });
    };
    dlg.addEventListener('close', done);
    dlg.showModal();
    form.querySelector('[autofocus]')?.focus();
    onOpen?.(form, dlg);
  });
  const p = dlgBusy.then(run, run);
  // Keep the answered question's checkboxes in place until its caller has read them.
  const next = () => new Promise((resolve) => setTimeout(resolve, 0));
  dlgBusy = p.then(next, next);
  return p;
}

export async function confirmDialog({ title, body = '', ok = 'Confirm', danger = false, cancel = 'Cancel', active }) {
  const { value } = await openDialog(`<h2>${esc(title)}</h2><div class="dlg-body">${body}</div>
    <div class="dlg-actions"><button class="btn" value="cancel" type="submit">${esc(cancel)}</button><button class="btn ${danger ? 'danger' : 'primary'}" value="ok" type="submit">${esc(ok)}</button></div>`, { active });
  return value === 'ok';
}

export async function promptDialog({ title, label, value = '', ok = 'Save', type = 'text', body = '', maxlength = 200, autocomplete = 'off' }) {
  let input;
  const res = await openDialog(`<h2>${esc(title)}</h2>${body ? `<div class="dlg-body">${body}</div>` : ''}
    <label class="field dlg-field">${esc(label)}<input class="input" name="v" type="${esc(type)}" maxlength="${maxlength}" value="${esc(value)}" autocomplete="${esc(autocomplete)}" autocapitalize="off" spellcheck="false"></label>
    <div class="dlg-actions"><button class="btn" value="cancel" type="submit" formnovalidate>Cancel</button><button class="btn primary" value="ok" type="submit">${esc(ok)}</button></div>`, {
    onOpen: (form, dlg) => {
      input = form.querySelector('input[name=v]');
      input.focus();
      input.select();
      input.addEventListener('keydown', (e) => {
        if (e.key === 'Enter') { e.preventDefault(); dlg.close('ok'); }
      });
    }
  });
  return res.value === 'ok' ? input.value : null;
}

export function infoDialog(title, html, { wide = true } = {}) {
  return openDialog(`<h2>${esc(title)}</h2><div class="dlg-body">${html}</div><div class="dlg-actions"><button class="btn primary" value="ok" type="submit">Close</button></div>`, { wide });
}

let confirming = null;
/** Asks for the password and confirms it with the server; throws when cancelled. */
export function confirmPassword() {
  if (confirming) return confirming;
  confirming = (async () => {
    for (let i = 0; i < 3; i++) {
      const pw = await promptDialog({
        title: 'Confirm with your password', label: 'Password', type: 'password', ok: 'Confirm', autocomplete: 'current-password',
        body: `<p class="muted">${i ? 'That password was not right. Try again.' : 'This change affects where footage comes from or what code runs, so the server asks for your password again.'}</p>`
      });
      if (!pw) throw new ApiError('Not changed: the password was not confirmed.', 0);
      try {
        await api('/api/auth/confirm', { body: { password: pw } }, true);
        return;
      } catch (err) {
        if (err.status === 429) throw err;
      }
    }
    throw new ApiError('Not changed: the password was not confirmed.', 0);
  })();
  return confirming.finally(() => { confirming = null; });
}

// ---------- API ----------
export const CLIENT_ID = (crypto.randomUUID ? crypto.randomUUID() : `${Date.now()}${Math.random()}`.replace('.', '')).slice(0, 64);

export class ApiError extends Error {
  constructor(message, status, data) {
    super(message);
    this.status = status;
    this.data = data;
  }
}

let leaving = false;
export function signedOut() {
  if (leaving) return;
  leaving = true;
  location.href = `/login?next=${encodeURIComponent(location.pathname + location.hash)}`;
}

/** How long a read may take before it gives up. */
export const READ_TIMEOUT = 20000;
/** A JSON call. opts: { method, body, timeoutMs } */
export async function api(path, opts = {}, retried = false) {
  const init = { credentials: 'same-origin', headers: { 'X-Requested-With': 'sentry-six-manager' } };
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
    throw ctrl?.signal.aborted ? late() : new ApiError('Can’t reach the server. Reload the page; if the browser warns about the certificate, install the certificate authority (Settings → Security).', 0);
  }
  // the answer's body is under the same clock
  const data = await res.json().catch(() => ({}));
  clearTimeout(timer);
  preview?.finish();
  if (res.status === 401 && !path.startsWith('/api/auth/')) {
    signedOut();
    throw new ApiError('Signed out.', 401);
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

/** A raw-body upload (interface packs), with the password re-check. */
export async function upload(path, body, headers = {}) {
  const send = () => fetch(path, { method: 'POST', credentials: 'same-origin', body, headers: { 'X-Requested-With': 'sentry-six-manager', ...headers } });
  let res;
  try {
    res = await send();
  } catch {
    throw new ApiError('Can’t reach the server.', 0);
  }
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
/** The converter: always resolves to its envelope { ok, value | error }. */
export async function invoke(name, payload, timeoutMs = QUICK_CONV.test(name) ? 30000 : 0) {
  const ctrl = timeoutMs ? new AbortController() : null;
  const timer = ctrl ? setTimeout(() => ctrl.abort(), timeoutMs) : null;
  try {
    const res = await fetch(`/api/converter/invoke/${name}`, {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'sentry-six-manager', 'X-Client-Id': CLIENT_ID },
      body: payload === undefined ? '' : JSON.stringify(payload),
      ...(ctrl ? { signal: ctrl.signal } : {})
    });
    if (res.status === 401) {
      signedOut();
      return { ok: false, error: { code: 'SIGNED_OUT' } };
    }
    const data = await res.json().catch(() => null);
    if (ctrl?.signal.aborted) return { ok: false, error: { code: 'TIMEOUT' } };
    if (!res.ok || !data) return { ok: false, error: { code: data?.error ? String(data.error) : `HTTP_${res.status}` } };
    return data;
  } catch {
    return { ok: false, error: { code: ctrl?.signal.aborted ? 'TIMEOUT' : 'NETWORK_ERROR' } };
  } finally {
    clearTimeout(timer);
  }
}

// ---------- shared state ----------
export const bus = new EventTarget();
export const emit = (type, detail) => bus.dispatchEvent(new CustomEvent(type, { detail }));
export function on(type, fn) {
  const h = (e) => fn(e.detail);
  bus.addEventListener(type, h);
  return () => bus.removeEventListener(type, h);
}

export const state = {
  vehicles: [],
  vehicleId: store.get('vehicle', null),
  notes: [],
  power: null,
  system: null,
  route: 'sky'
};
export const current = () => state.vehicles.find((v) => v.id === state.vehicleId) || state.vehicles[0] || null;
export const footageRoot = (v) => (v ? v.studioRoot || v.root : null);

export async function loadVehicles() {
  const { vehicles, footageDays } = await api('/api/vehicles');
  state.vehicles = vehicles;
  state.footageDays = footageDays;
  if (!vehicles.some((v) => v.id === state.vehicleId)) state.vehicleId = vehicles[0]?.id || null;
  emit('vehicles', vehicles);
  return vehicles;
}
export function setVehicle(id) {
  if (!state.vehicles.some((v) => v.id === id) || id === state.vehicleId) return;
  state.vehicleId = id;
  store.set('vehicle', id);
  emit('vehicle', id);
}
export async function loadNotes() {
  const { notifications } = await api('/api/notifications?open=1');
  state.notes = notifications;
  emit('notes', notifications);
  return notifications;
}

/** A <select> of the vehicles for a window's title bar ('' with fewer than two). */
export function vehiclePicker(id = 'veh-pick') {
  if (state.vehicles.length < 2) return '';
  const cur = current();
  return `<label class="veh-pick"><span class="sr-only">Vehicle</span>${icon('car')}<select class="input" id="${id}" data-vehicle-pick>${state.vehicles.map((v) => `<option value="${esc(v.id)}"${v.id === cur?.id ? ' selected' : ''}>${esc(v.name)}</option>`).join('')}</select></label>`;
}

/** Ring gauge SVG: value 0..1. */
export function ring(value, { size = 120, stroke = 10, cls = '', label = '' } = {}) {
  const r = (size - stroke) / 2;
  const c = 2 * Math.PI * r;
  const v = Math.max(0, Math.min(1, fin(value) ? value : 0));
  return `<svg class="ring ${cls}" viewBox="0 0 ${size} ${size}" width="${size}" height="${size}" role="img" aria-label="${esc(label)}">
    <circle class="ring-track" cx="${size / 2}" cy="${size / 2}" r="${r}" stroke-width="${stroke}"/>
    <circle class="ring-fill" cx="${size / 2}" cy="${size / 2}" r="${r}" stroke-width="${stroke}" stroke-dasharray="${c.toFixed(2)}" stroke-dashoffset="${(c * (1 - v)).toFixed(2)}" transform="rotate(-90 ${size / 2} ${size / 2})"/>
  </svg>`;
}

/** A small meter bar 0..100. */
export const meter = (v, cls = '') => `<span class="meter ${cls}" aria-hidden="true"><i style="width:${Math.max(0, Math.min(100, fin(v) ? v : 0)).toFixed(1)}%"></i></span>`;

export const empty = (title, text = '', extra = '') => `<div class="empty"><div class="empty-orb">${icon('sparkle')}</div><h3>${esc(title)}</h3>${text ? `<p class="muted">${text}</p>` : ''}${extra}</div>`;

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
