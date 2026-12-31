'use strict';

(() => {
    const $ = (id) => document.getElementById(id);
  // AbortSignal.timeout is missing on older phones (before Safari 16, Chromium 103)
  const timeoutSignal = (ms) => {
    if (typeof AbortSignal.timeout === 'function') return AbortSignal.timeout(ms);
    const c = new AbortController();
    setTimeout(() => c.abort(new DOMException('The operation timed out.', 'TimeoutError')), ms);
    return c.signal;
  };
  const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  const icon = (name) => `<svg class="i" aria-hidden="true"><use href="#i-${name}"/></svg>`;
  const store = {
    get(k, d) { try { const v = localStorage.getItem(`sm:${k}`); return v === null ? d : JSON.parse(v); } catch { return d; } },
    set(k, v) { try { localStorage.setItem(`sm:${k}`, JSON.stringify(v)); } catch { /* private mode */ } }
  };

  function bytes(n) {
    if (n === null || n === undefined || !Number.isFinite(Number(n))) return '—';
    const u = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];
    let v = Number(n);
    let i = 0;
    while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
    return `${v.toFixed(i === 0 ? 0 : 1)} ${u[i]}`;
  }
  const plural = (n, w) => `${Number(n || 0).toLocaleString()} ${w}${n === 1 ? '' : 's'}`;
  // 12-hour clock unless Settings say 24-hour (the topbar's "24-hour clock")
  const clockPref = { h24: false };
  const when = (ts) => (ts ? new Date(ts).toLocaleString(undefined, { hour12: !clockPref.h24 }) : '—');
  // "2026-10-29 15:10:02" (a recording's wall-clock time) on that clock
  const clockText = (str) => String(str || '').replace(/(\d{1,2}):(\d{2})(:\d{2})?$/, (all, hh, mm, ss = '') => {
    if (clockPref.h24) return all;
    const h = Number(hh);
    return `${h % 12 || 12}:${mm}${ss} ${h < 12 ? 'AM' : 'PM'}`;
  });
  // how long a job took: 42 s, 12 m 5 s, 8 h 0 m
  function took(ms) {
    const s = Math.max(0, Math.round(ms / 1000));
    if (s < 60) return `${s} s`;
    if (s < 3600) return `${Math.floor(s / 60)} m ${s % 60} s`;
    return `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} m`;
  }
  function ago(ts) {
    if (!ts) return 'never';
    const s = Math.round((Date.now() - ts) / 1000);
    if (s < 60) return 'just now';
    if (s < 3600) return `${Math.round(s / 60)} min ago`;
    if (s < 86400) return `${Math.round(s / 3600)} h ago`;
    return new Date(ts).toLocaleDateString();
  }
  const humanize = (s) => String(s || '').replace(/_/g, ' ').replace(/^\w/, (c) => c.toUpperCase());

  async function api(path, opts = {}, retried = false) {
    const init = { credentials: 'same-origin', headers: { 'X-Requested-With': 'sentry-six-manager' } };
    if (opts.method) init.method = opts.method;
    if (opts.body !== undefined) {
      init.method = init.method || 'POST';
      init.headers['Content-Type'] = 'application/json';
      init.body = JSON.stringify(opts.body);
    }
    // requests repeated on a timer give up instead of piling up behind a stuck one
    const preview = opts.previewWhile && (await import('/web/previewRequest.js')).watchPreview(opts.previewWhile);
    const ctrl = !preview && opts.timeoutMs ? new AbortController() : null;
    const timer = ctrl ? setTimeout(() => ctrl.abort(), opts.timeoutMs) : null;
    if (ctrl) init.signal = ctrl.signal;
    if (preview) init.signal = preview.signal;
    let res;
    try {
      res = await fetch(path, init);
    } catch {
      clearTimeout(timer);
      preview?.finish();
      if (ctrl?.signal.aborted) throw new Error('The server took too long to answer.');
      // the server is down, or its certificate changed and the browser no longer accepts it
      throw new Error('Can\'t reach Sentry Manager. Reload the page; if the browser warns about the certificate, install the certificate authority (Settings → Security) so it trusts the page for good.');
    }
    if (res.status === 401 && !path.startsWith('/api/auth/')) {
      preview?.finish();
      location.href = `/login?next=${encodeURIComponent(location.pathname + location.hash)}`;
      throw new Error('Signed out');
    }
    const data = await res.json().catch(() => ({}));
    clearTimeout(timer);
    preview?.finish();
    if (ctrl?.signal.aborted) throw new Error('The server took too long to answer.');
    if (res.status === 403 && data.code === 'CONFIRM_PASSWORD' && !retried) {
      // changes that could hand someone the shares or the server need the password again
      if (opts.stillCurrent && !opts.stillCurrent()) throw new Error('The page changed. Try again.');
      await confirmPassword();
      if (opts.stillCurrent && !opts.stillCurrent()) throw new Error('The page changed. Try again.');
      return api(path, opts, true);
    }
    if (!res.ok) throw new Error(data.error || res.statusText);
    return data;
  }

  /** Ask for the password and confirm it with the server; throws if cancelled. */
  async function confirmPassword() {
    for (let attempt = 0; attempt < 3; attempt++) {
      const password = await passwordDialog(attempt ? 'That password was not right. Try again.' : 'This change affects where footage comes from or what code runs, so Sentry Manager asks for your password again.');
      if (password === null) throw new Error('Not changed: the password was not confirmed.');
      try {
        await api('/api/auth/confirm', { body: { password } }, true);
        return;
      } catch (err) {
        // only a wrong password asks again; anything else (too many tries,
        // the server unreachable) says what it is
        if (!/not right/.test(err.message)) throw err;
      }
    }
    throw new Error('Not changed: the password was not confirmed.');
  }

  function passwordDialog(message) {
    return new Promise((resolve) => {
      const dlg = $('dialog');
      $('dialog-form').innerHTML = `<h2>Confirm with your password</h2><p>${esc(message)}</p>
        <label class="field" style="margin-top:14px">Password<input class="input" type="password" name="confirm-password" autocomplete="current-password"></label>
        <div class="form-actions"><button class="btn" value="cancel">Cancel</button><button class="btn solid" value="ok">Confirm</button></div>`;
      const input = $('dialog-form').querySelector('[name=confirm-password]');
      // Enter confirms: on its own the form's first button (Cancel) took it,
      // so a right password typed and sent with Enter was "not confirmed"
      input.onkeydown = (e) => { if (e.key === 'Enter') { e.preventDefault(); dlg.close('ok'); } };
      dlg.onclose = () => resolve(dlg.returnValue === 'ok' && input.value ? input.value : null);
      dlg.returnValue = '';
      dlg.showModal();
      input.focus();
    });
  }

  /** action: { label, run }, one button in the message (Undo); ms: how long it stays. */
  function toast(msg, bad = false, { action = null, ms = bad ? 9000 : 5000 } = {}) {
    const el = document.createElement('div');
    el.className = `toast${bad ? ' bad' : ''}`;
    el.textContent = msg;
    if (action) {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = 'btn sm';
      b.textContent = action.label;
      b.onclick = () => { el.remove(); action.run(); };
      el.append(b);
    }
    $('toasts').append(el);
    // (with the keyboard on its button it waits until that moves on)
    const away = () => { if (el.contains(document.activeElement)) setTimeout(away, 1000); else el.remove(); };
    setTimeout(away, ms);
  }

  /** Confirm dialog; resolves true/false. */
  function confirmDialog({ title, body, ok = 'Confirm', danger = false }) {
    return new Promise((resolve) => {
      const dlg = $('dialog');
      $('dialog-form').innerHTML = `<h2>${esc(title)}</h2>${body}<div class="form-actions"><button class="btn" value="cancel">Cancel</button><button class="btn ${danger ? 'danger' : 'solid'}" value="ok">${esc(ok)}</button></div>`;
      dlg.onclose = () => resolve(dlg.returnValue === 'ok');
      dlg.returnValue = '';
      dlg.showModal();
    });
  }

  const state = {
    route: 'overview',
    admin: false,
    vehicles: [],
    vehicleId: store.get('vehicle', null),
    notes: [],
    // open: the days the reader opened (none opens by itself)
    // pickedRecs: the recordings read so far, by filter (view) and day: a closed day keeps its tick
    footage: { category: 'all', date: '', offset: 0, data: null, selected: new Set(), expanded: new Set(), open: new Set(), vehicleId: null, dayRecs: new Map(), pickedRecs: new Map(), view: '' },
    system: null
  };
  const current = () => state.vehicles.find((v) => v.id === state.vehicleId) || state.vehicles[0] || null;
  /** Makes this vehicle the one shown, for a link to something of it (none, or not known: as it is). */
  function pickVehicle(id) {
    if (!id || id === current()?.id || !state.vehicles.some((v) => v.id === id)) return;
    state.vehicleId = id;
    store.set('vehicle', id);
    state.footage.offset = 0;
    state.footage.selected.clear();
  }
  /** Why a share cannot be used and what to do about it, as the server says them; '' for neither. */
  const shareWhy = (s) => [...new Set([s?.lastError, s?.hint].filter(Boolean))].join(' ');

  // ---------- shell ----------
  // thumbnails that fail to load show their category instead (no inline handlers: CSP)
  document.addEventListener('error', (e) => {
    const img = e.target;
    if (img instanceof HTMLImageElement && img.dataset.fallback !== undefined) img.replaceWith(Object.assign(document.createElement('span'), { textContent: img.dataset.fallback }));
  }, true);
  const app = $('app');
  if (store.get('collapsed', false)) app.classList.add('collapsed');
  function labelSidebarButton() {
    const collapsed = app.classList.contains('collapsed');
    $('collapse').setAttribute('aria-expanded', String(!collapsed));
    $('collapse').setAttribute('aria-label', collapsed ? 'Expand sidebar' : 'Collapse sidebar');
  }
  labelSidebarButton();
  $('collapse').addEventListener('click', () => {
    app.classList.toggle('collapsed');
    app.classList.remove('auto-collapsed');
    store.set('collapsed', app.classList.contains('collapsed'));
    labelSidebarButton();
    setTimeout(() => fitFrames(), 50);
  });
  $('reduce-effects').addEventListener('change', async (e) => {
    const on = e.target.checked;
    document.documentElement.classList.toggle('reduce-effects', on);
    // one save at a time, so a failed one puts back the value the server has
    e.target.disabled = true;
    try {
      await api('/api/settings/appearance', { method: 'PUT', body: { reduceEffects: on } });
    } catch (err) {
      // not saved: back as it was
      e.target.checked = !on;
      document.documentElement.classList.toggle('reduce-effects', !on);
      toast(err.message, true);
    } finally {
      e.target.disabled = false;
    }
  });
  $('clock-24').addEventListener('change', async (e) => {
    const on = e.target.checked;
    // applied once saved (the Viewer, Encoder and exports read the saved setting); one save
    // at a time, so a failed one puts back the value the server has
    e.target.disabled = true;
    try {
      await api('/api/settings/appearance', { method: 'PUT', body: { clock24: on } });
    } catch (err) {
      e.target.checked = !on;
      toast(err.message, true);
      return;
    } finally {
      e.target.disabled = false;
    }
    clockPref.h24 = on;
    // the Viewer and Encoder read it when they load
    for (const f of Object.values(frames)) f?.remove?.();
    for (const k of Object.keys(frames)) delete frames[k];
    render();
  });

  function setBadge(id, text, cls = '') {
    const b = $(id);
    b.hidden = !text;
    b.textContent = text || '';
    b.className = `count ${cls}`;
  }

  async function loadVehicles() {
    const { vehicles, footageDays } = await api('/api/vehicles', { timeoutMs: 15000 });
    state.vehicles = vehicles;
    state.footageDays = footageDays;
    if (!current() && vehicles.length) state.vehicleId = vehicles[0].id;
    else if (current()) state.vehicleId = current().id;
    const binItems = vehicles.reduce((n, v) => n + v.binItems, 0);
    setBadge('badge-bin', binItems ? String(binItems) : '');
  }

  async function loadNotes() {
    const { notifications } = await api('/api/notifications?open=1', { timeoutMs: 15000 });
    state.notes = notifications;
    setBadge('badge-notes', notifications.length ? String(notifications.length) : '', 'alert');
  }

  function pills() {
    if (!state.vehicles.length) {
      return `<div class="pills"><a class="pill add" href="#/settings">${icon('plus')} Add your first vehicle</a></div>`;
    }
    return `<div class="pills" role="tablist" aria-label="Vehicles">${state.vehicles.map((v) => {
      const s = v.share;
      const dot = !s ? '' : s.healthy ? (s.writable === false ? 'warn' : 'ok') : 'bad';
      const n = v.inventory ? plural(v.inventory.recordings, 'recording') : v.scanning ? 'scanning…' : 'not scanned yet';
      return `<button class="pill${v.id === current()?.id ? ' active' : ''}" role="tab" aria-selected="${v.id === current()?.id}" data-vehicle="${esc(v.id)}">
        <span class="row"><span class="dot ${dot}"></span>${esc(v.name)}</span><span class="sub">${esc(n)}</span></button>`;
    }).join('')}</div>`;
  }

  function head(eyebrow, title, extra = '') {
    return `<div class="page-head"><div>${eyebrow ? `<p class="eyebrow">${esc(eyebrow)}</p>` : ''}<h1>${esc(title)}</h1></div>
      <div class="head-actions">${extra}<button class="btn" data-action="signout">Sign out</button></div></div>`;
  }

  const page = $('page');
  page.addEventListener('click', async (e) => {
    const pill = e.target.closest('[data-vehicle]');
    if (pill) {
      state.vehicleId = pill.dataset.vehicle;
      store.set('vehicle', state.vehicleId);
      state.footage.offset = 0;
      state.footage.selected.clear();
      return render();
    }
    // a Logs link while the address already is #/overview/logs: no hashchange
    if (e.target.closest('a[href="#/overview/logs"]') && location.hash === '#/overview/logs') {
      e.preventDefault();
      $('ov-logs')?.scrollIntoView({ block: 'start' });
      return undefined;
    }
    const act = e.target.closest('[data-action]');
    if (act && act.dataset.action === 'signout') {
      await api('/api/auth/logout', { body: {} }).catch(() => {});
      location.href = '/login';
    }
  });

  // ---------- pages ----------
  const pages = {};

  /**
   * Redraws part of the page without moving it. Safari (WebKit) shifts the
   * scroll position when the content under it is replaced, even by the same
   * content, so the Overview jumped at every poll and every live update;
   * the position is put back before anything is painted.
   */
  function keepScroll(draw) {
    const se = document.scrollingElement;
    const top = se ? se.scrollTop : 0;
    draw();
    if (se && se.scrollTop !== top) se.scrollTop = top;
  }

  // a node change being saved (the Nodes page)
  let nodeSaving = false;

  // Text the reader is highlighting (or about to, with the button down) inside
  // `el`: redrawing it would take the highlight away before it can be copied.
  // Live updates wait until the highlight is gone, then catch up at once.
  let pressing = null;
  function selecting(el) {
    if (!el) return false;
    if (pressing && el.contains(pressing)) return true;
    const sel = document.getSelection?.();
    if (!sel || sel.isCollapsed || !sel.rangeCount) return false;
    const range = sel.getRangeAt(0);
    return el.contains(range.commonAncestorContainer) || range.intersectsNode?.(el) === true;
  }
  // (bin: recordings are being put back one by one; the page is drawn once, at the end)
  const held = { monitor: false, logs: false, page: false, bin: false };
  // what a poll redraws in Overview > Server: the head's line and chips, and
  // the tiles (a highlight in the vehicle tiles or the logs holds no numbers)
  const monitorSelecting = (root) => Boolean(root) && (selecting(root.querySelector('.nd-head')) || selecting(root.querySelector('.nd-body')));
  // a window is open, or the reader fills in a field: a redraw of the page would get in the way
  // (a switch the page keeps itself, data-kept, is redrawn as it is)
  const occupied = () => held.bin || policyEdited() || Boolean(document.querySelector('dialog[open]')) || Boolean(document.activeElement?.matches('input:not([data-kept]), select, textarea'));
  function catchUp() {
    if (held.monitor && !monitorSelecting($('nd-server'))) {
      held.monitor = false;
      drawMonitor();
    }
    if (held.logs && !selecting($('log-list'))) {
      held.logs = false;
      drawLogs();
    }
    if (held.page && !selecting(page) && !occupied()) {
      held.page = false;
      render();
    }
  }
  document.addEventListener('pointerdown', (e) => { pressing = e.button === 0 ? e.target : null; }, true);
  document.addEventListener('pointerup', () => { pressing = null; setTimeout(catchUp, 0); }, true);
  document.addEventListener('pointercancel', () => { pressing = null; setTimeout(catchUp, 0); }, true);
  document.addEventListener('selectionchange', () => { if (!pressing) catchUp(); });
  // a window closed (close does not bubble) or a field left: what changed meanwhile is drawn now
  document.addEventListener('close', () => { setTimeout(catchUp, 0); }, true);
  document.addEventListener('focusout', () => { setTimeout(catchUp, 0); });

  // The Overview is one window, the Server section: the selected vehicle's
  // archive and free space at its top (with Nerd stats off too), then what
  // the server is doing. Viewer, Footage, Encoder and the alerts
  // (Notifications) are tabs of their own.
  pages.overview = async () => {
    // (a live update redraws it all: the reader stays where they were)
    keepScroll(() => {
      page.innerHTML = head('Your archive workspace', 'Overview') + pills() + serverSection();
      mountOverview();
    });
    revealLogs();
  };

  /** Wires the Server section, drawn by the page or anew by the Nerd stats switch. */
  function mountOverview() {
    const v = current();
    const refresh = $('refresh-inv');
    if (refresh && v) refresh.onclick = () => api(`/api/vehicles/${v.id}/scan`, { body: {} }).then(() => toast('Refreshing the inventory…'), (err) => toast(err.message, true));
    mountMonitor();
    mountLogs();
  }

  // ---------- Overview > Server ("nerd stats") ----------
  // What the server is doing, from GET /api/stats every 2 s while the
  // Overview is on screen and the tab is visible, behind a switch this
  // browser remembers. Only tiles the server has numbers for are drawn.
  // Names, models and labels come from the machine, so all of it goes
  // through esc().

  // ---- server monitor: drawing (no DOM here; test/screens.test.js runs it) ----
  const fin = (n) => typeof n === 'number' && Number.isFinite(n);
  const clampPct = (n) => Math.max(0, Math.min(100, Math.round((fin(n) ? n : 0) * 10) / 10));
  const SIZE_UNITS = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  const sizeUnit = (b) => {
    let i = 0;
    for (let v = Math.abs(b); v >= 1024 && i < SIZE_UNITS.length - 1; v /= 1024) i++;
    return i;
  };
  const sizeNum = (b, i) => {
    const v = b / 1024 ** i;
    return v >= 100 || i === 0 ? String(Math.round(v)) : v.toFixed(1).replace(/\.0$/, '');
  };
  // like the mockup: 18.2 GB, 640 MB, "112 of 476 GB", "1.1 / 6 GB"
  const size = (b) => (fin(b) ? `${sizeNum(b, sizeUnit(b))} ${SIZE_UNITS[sizeUnit(b)]}` : '—');
  const sizeOf = (used, total, sep = ' of ') => `${sizeNum(used, sizeUnit(total))}${sep}${sizeNum(total, sizeUnit(total))} ${SIZE_UNITS[sizeUnit(total)]}`;
  const rate = (bps) => {
    if (!fin(bps)) return '—';
    if (bps > 0 && bps < 1024 ** 2) return `${Math.max(1, Math.round(bps / 1024))} KB/s`;
    const i = Math.max(2, sizeUnit(bps));
    return `${sizeNum(bps, i)} ${SIZE_UNITS[i]}/s`;
  };
  const pct = (n) => `${Math.round(n)}%`;
  const watts = (w) => `${w >= 10 ? Math.round(w) : w.toFixed(1).replace(/\.0$/, '')} W`;
  // in the one unit choice (web/units.js): °F with miles, °C with kilometres
  // a server's words with a temperature in them ("CPU at 92 °C") in the chosen unit
  const unitText = (t) => (globalThis.SentryUnits ? SentryUnits.inText(t) : t);
  const temp = (c) => (globalThis.SentryUnits ? SentryUnits.tempText(c) : `${Math.round(c)} °C`);
  const clock = (mhz) => (mhz >= 1000 ? `${Number((mhz / 1000).toFixed(2))} GHz` : `${Math.round(mhz)} MHz`);
  // "12.4 Wh" below 100 Wh, so a run's first minutes visibly count up; "412 Wh"; then "5.2 kWh"
  const energyText = (wh) => {
    if (Math.round(wh * 10) / 10 < 100) return `${(Math.round(wh * 10) / 10).toFixed(1)} Wh`;
    if (Math.round(wh) < 1000) return `${Math.round(wh)} Wh`;
    const k = wh / 1000;
    return `${Math.round(k * 10) / 10 < 100 ? k.toFixed(1) : Math.round(k).toLocaleString()} kWh`;
  };
  // $0.14 but 1.20 kr
  const inCurrency = (n, cur) => {
    const c = String(cur || '$');
    return /^[a-z]+$/i.test(c) ? `${n} ${c}` : `${c}${n}`;
  };
  /** "≈ $0.14"; costs come summed by the server (time-of-use plans), never kWh × one price. */
  const money = (v, cur) => `≈ ${inCurrency(v >= 100 ? Math.round(v).toLocaleString() : v.toFixed(2), cur)}`;
  const span = (s) => {
    const d = Math.floor(s / 86400);
    const h = Math.floor((s % 86400) / 3600);
    const m = Math.floor((s % 3600) / 60);
    return d ? `${d} d ${h} h` : h ? `${h} h ${m} m` : m ? `${m} m` : `${Math.max(0, Math.round(s))} s`;
  };
  const answer = (ms) => (ms < 1 ? 'under 1 ms' : ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1).replace(/\.0$/, '')} s`);
  const linkSpeed = (mbps) => (!fin(mbps) || mbps <= 0 ? '' : mbps >= 1000 ? `${Number((mbps / 1000).toFixed(1))} Gbit/s` : `${Math.round(mbps)} Mbit/s`);
  const cpuName = (m) => String(m || '').replace(/\((R|TM)\)/gi, '').replace(/\s+CPU\s+@.*$/i, '').replace(/\s+with\s+Radeon.*$/i, '').replace(/\s+/g, ' ').trim();

  /**
   * A sparkline, 0 at the bottom; null points are gaps (no sample then).
   * `also` adds more lines ([points, color]) on the same scale, drawn over it.
   */
  function spark(points, color, floor, also = []) {
    const clean = (list) => (Array.isArray(list) ? list : []).map((p) => (fin(p) ? Math.max(0, p) : null));
    const series = [[clean(points), color], ...also.map(([p, c]) => [clean(p), c])].filter(([vals]) => vals.filter((v) => v !== null).length > 1);
    if (!series.length) return '';
    const w = 220;
    const h = 40;
    const top = Math.max(floor, ...series.flatMap(([vals]) => vals.filter((v) => v !== null)).map((v) => v * 1.15));
    const lines = series.flatMap(([vals, c]) => {
      const x = (i) => ((i / (vals.length - 1)) * w).toFixed(1);
      const segs = [];
      let seg = [];
      vals.forEach((v, i) => {
        if (v === null) {
          if (seg.length) segs.push(seg);
          seg = [];
        } else {
          seg.push([x(i), (h - 3 - (v / top) * (h - 6)).toFixed(1)]);
        }
      });
      if (seg.length) segs.push(seg);
      return segs.filter((s) => s.length > 1).map((s) => {
        const pts = s.map((p) => p.join(',')).join(' ');
        return `<polyline points="${s[0][0]},${h} ${pts} ${s[s.length - 1][0]},${h}" fill="${c}" opacity="0.08" stroke="none"/><polyline points="${pts}" fill="none" stroke="${c}" stroke-width="2" vector-effect="non-scaling-stroke"/>`;
      });
    });
    return `<svg class="nd-spark" viewBox="0 0 ${w} ${h}" preserveAspectRatio="none" aria-hidden="true">${lines.join('')}</svg>`;
  }
  const sparkBlock = (svg, day) => (svg && day ? `${svg}<div class="nd-axis"><span>24 h ago</span><span>now</span></div>` : svg);
  // a tile's sparkline keeps its room while it has fewer than two points
  const sparkOrRoom = (svg) => svg || '<svg class="nd-spark" viewBox="0 0 220 40" aria-hidden="true"></svg>';
  const ndBar = (value, hot = false, bad = false) => `<div class="nd-bar${bad ? ' bad' : hot ? ' hot' : ''}"><span style="width:${clampPct(value)}%"></span></div>`;
  const ndBig = (value, label) => `<div class="nd-big"><b>${value}</b>${label ? `<span class="muted small">${label}</span>` : ''}</div>`;
  /** key/value rows; values are HTML already escaped by the caller, rows without a value are left out */
  const ndKv = (rows, cls = '') => {
    const r = rows.filter((row) => row && row[1]);
    return r.length ? `<dl class="nd-kv${cls}">${r.map(([k, v, hot]) => `<dt>${esc(k)}</dt><dd${hot ? ' class="nd-warn"' : ''}>${v}</dd>`).join('')}</dl>` : '';
  };
  /**
   * A tile's rows, steady while the page is open: a row the tile has shown
   * keeps its place, with '—' (or the row's own placeholder, row[3]), while
   * the server has no value for it or leaves it out for a moment, so the
   * page does not jump with every poll. `seen` (the caller's, kept between
   * polls) maps a tile to the rows it has shown, in order; rows that never
   * had a value are left out as before. A label that comes twice (two NVMe
   * drives are both "NVMe") is two rows, told apart by their order.
   */
  function steady(seen, tile, rows) {
    const list = rows.filter((row) => row && row[0]);
    if (!seen) return list;
    // "2:NVMe" is the second row called NVMe
    const times = new Map();
    const keyed = list.map((row) => {
      times.set(row[0], (times.get(row[0]) || 0) + 1);
      return [`${times.get(row[0])}:${row[0]}`, row];
    });
    const order = [...(seen.get(tile) || [])];
    let at = -1;
    for (const [key, row] of keyed) {
      const i = order.indexOf(key);
      if (i >= 0) at = i;
      else if (row[1]) order.splice(++at, 0, key);
    }
    seen.set(tile, order);
    const now = new Map(keyed);
    return order.map((key) => {
      const row = now.get(key);
      return row && row[1] ? row : [key.slice(key.indexOf(':') + 1), row?.[3] ?? '—'];
    });
  }
  const ndTile = (title, sub, body, wide = false) => `<div class="nd-tile${wide ? ' nd-wide' : ''}"><div class="nd-title"><span>${esc(title)}</span>${sub ? `<span class="muted" title="${esc(sub)}">${esc(sub)}</span>` : ''}</div>${body}</div>`;
  const moreButton = (key, shown, total, open) => (total > shown || open ? `<button type="button" class="nd-more" data-nd-more="${key}">${open ? 'Show fewer' : `Show all ${total}`}</button>` : '');

  function cpuTile(cpu, points, day, seen = null) {
    if (!cpu || !fin(cpu.usage)) return '';
    const counts = fin(cpu.cores) ? (fin(cpu.threads) && cpu.threads !== cpu.cores ? `${cpu.cores} cores / ${cpu.threads} threads` : plural(cpu.cores, 'core')) : '';
    const per = (Array.isArray(cpu.perCore) ? cpu.perCore : []).filter(fin);
    // one bar per thread; big machines get rows of 16 (or 32) thinner bars
    const cols = per.length <= 16 ? per.length : per.length <= 64 ? 16 : 32;
    const cores = per.length > 1 ? `<div class="nd-cores${per.length > 16 ? ' dense' : ''}" style="--cols:${cols}">${per.map((c, i) => `<i style="--v:${clampPct(c)}%" title="CPU ${i}: ${pct(c)}"></i>`).join('')}</div>` : '';
    const app = cpu.app || {};
    const appText = fin(app.usage) ? `${pct(app.usage)}${app.ffmpegCount > 0 && fin(app.ffmpegUsage) ? ` (ffmpeg ×${app.ffmpegCount}: ${pct(app.ffmpegUsage)})` : ''}` : '';
    // two or more sockets: "2 × <model>" (the counts are totals) and a short line per socket
    const multi = fin(cpu.sockets) && cpu.sockets > 1;
    const name = multi ? (cpuName(cpu.model) ? `${cpu.sockets} × ${cpuName(cpu.model)}` : `${cpu.sockets} CPUs`) : cpuName(cpu.model);
    const socketLines = (multi && Array.isArray(cpu.perSocket) ? cpu.perSocket : []).map((s, i) => {
      if (!s) return '';
      const bits = [
        fin(s.usage) && pct(s.usage),
        fin(s.tempC) && (s.tempC >= 90 ? `<span class="nd-warn">${temp(s.tempC)}</span>` : temp(s.tempC)),
        fin(s.powerW) && watts(s.powerW)
      ].filter(Boolean);
      const own = fin(s.cores) ? (fin(s.threads) && s.threads !== s.cores ? `${s.cores} cores / ${s.threads} threads` : plural(s.cores, 'core')) : '';
      // numbered from 1 by the kernel's physical id, as the Sensors tile names the packages
      const n = Number.isInteger(s.socket) && s.socket >= 0 && s.socket < 1024 ? s.socket + 1 : i + 1;
      return bits.length ? `<div${own ? ` title="${esc(own)}"` : ''}><span>CPU ${n}</span>${bits.map((b) => `<span>${b}</span>`).join('')}</div>` : '';
    }).join('');
    return ndTile('CPU', [name, counts].filter(Boolean).join(' · '), ndBig(pct(cpu.usage), 'whole server')
      + sparkBlock(sparkOrRoom(spark(points, 'var(--accent)', 10)), day) + cores
      + (socketLines ? `<div class="nd-sockets">${socketLines}</div>` : '')
      + ndKv(steady(seen, 'cpu', [
        ['Clock', fin(cpu.freqMHz) ? clock(cpu.freqMHz) : ''],
        ['Temp', fin(cpu.tempC) ? temp(cpu.tempC) : '', cpu.tempC >= 90],
        ['Load', Array.isArray(cpu.load) && cpu.load.some(fin) ? cpu.load.map((l) => (fin(l) ? l.toFixed(1) : '—')).join(' · ') : ''],
        ['This app', appText],
        ['Throttling', cpu.throttling ? 'yes: too hot, running slower' : '', true, 'no']
      ])));
  }

  // these drivers report the video engine and render use whenever this app
  // has a client open; their rows stay in place (with '—') in between
  const VIDEO_VENDORS = new Set(['amd', 'intel', 'nvidia']);
  const reportsVideo = (g) => Boolean(g) && VIDEO_VENDORS.has(g.vendor);
  // AMD and NVIDIA drivers report the whole GPU's use (anything on the server,
  // not only conversions): their tile leads with it, 0 % when idle. Intel only
  // tells this app's own share, so its tile leads with the video engine.
  const OVERALL_VENDORS = new Set(['amd', 'nvidia']);
  const reportsOverall = (g) => Boolean(g) && OVERALL_VENDORS.has(g.vendor);
  // what a GPU's tile needs to be drawn again while a sample leaves it out
  const GPU_NAMES = ['id', 'name', 'vendor', 'driver', 'node', 'vramTotalB', 'integrated'];

  // (`g.held`: a GPU the page has shown that this sample left out, drawn with '—')
  function gpuTile(g, points, day, seen = null, key = 'gpu') {
    const steadyRows = reportsVideo(g);
    if (!g || (!steadyRows && !g.held && !['busy', 'video', 'vramUsedB', 'clockMHz', 'tempC', 'powerW'].some((k) => fin(g[k])))) return '';
    const dash = (n) => (fin(n) ? pct(n) : '—');
    const big = reportsOverall(g) ? ndBig(fin(g.busy) ? pct(g.busy) : g.held ? '—' : '0%', 'in use')
      : steadyRows ? ndBig(dash(g.video), 'video engine')
      : fin(g.video) ? ndBig(pct(g.video), 'video engine') : fin(g.busy) ? ndBig(pct(g.busy), 'busy') : g.held ? ndBig('—', 'busy') : '';
    const vram = fin(g.vramTotalB) && g.vramTotalB > 0;
    const rows = [
      (steadyRows || fin(g.busy)) && `<div><span>Render / 3D</span>${ndBar(g.busy, g.busy >= 90)}<b>${dash(g.busy)}</b></div>`,
      (steadyRows || fin(g.video)) && `<div><span>Video</span>${ndBar(g.video, g.video >= 90)}<b>${dash(g.video)}</b></div>`,
      vram && `<div><span>VRAM</span>${ndBar(fin(g.vramUsedB) ? (g.vramUsedB / g.vramTotalB) * 100 : 0)}<b>${fin(g.vramUsedB) ? sizeOf(g.vramUsedB, g.vramTotalB, ' / ') : '—'}</b></div>`
    ].filter(Boolean);
    return ndTile('GPU', [g.name, g.driver, g.node].filter(Boolean).join(' · '), big
      + sparkBlock(points ? sparkOrRoom(spark(points, 'var(--info)', 10)) : '', day)
      + (rows.length ? `<div class="nd-rows">${rows.join('')}</div>` : '')
      + ndKv(steady(seen, key, [
        ['Clock', fin(g.clockMHz) ? clock(g.clockMHz) : ''],
        ['Temp', fin(g.tempC) ? temp(g.tempC) : '', g.tempC >= 90],
        // a built-in GPU's reading is the whole chip's, CPU included
        ['Power', fin(g.powerW) ? `${watts(g.powerW)}${g.integrated ? ' · whole chip' : ''}` : ''],
        ['Clients', g.clients > 0 ? `${g.clients} × ffmpeg` : '', false, g.clients === 0 ? 'none' : '—']
      ])));
  }

  /**
   * Nodes' power with this server's (/api/stats power.combined and
   * power.nodes): the total of every server that reports, then a line per
   * server with its CPU and GPU watts. '' with no nodes.
   */
  function serversPower(p, energy) {
    const c = p?.combined;
    if (!c || !Array.isArray(p.nodes) || !p.nodes.length) return '';
    const split = (cpu, gpu) => [fin(cpu) && `CPU ${Math.round(cpu)}`, fin(gpu) && `GPU ${Math.round(gpu)}`].filter(Boolean).join(' · ');
    const line = (total, cpu, gpu, na) => esc([fin(total) ? watts(total) : '', split(cpu, gpu)].filter(Boolean).join(' · ') || 'not measured');
    const rows = [['This server', line(p.totalW, p.cpuW, p.gpuW, p.cpuUnavailable)]];
    for (const n of p.nodes) rows.push([n.name, !n.online ? '<span class="muted">offline</span>' : fin(n.totalW) || CPU_NA_SHORT[n.cpuUnavailable] ? line(n.totalW, n.cpuW, n.gpuW, n.cpuUnavailable) : '<span class="muted">unknown</span>']);
    const reporting = fin(c.reporting) && fin(c.servers) && c.reporting < c.servers ? ` (${c.reporting} of ${c.servers} reporting)` : ` (${plural(c.servers || p.nodes.length + 1, 'server')})`;
    return `<div class="nd-servers">${ndBig(fin(c.totalW) ? watts(c.totalW) : '—', esc(`all servers${reporting}`))}`
      + ndKv([...rows, ['All servers today', energy(c.todayWh, c.todayCost)], ['All servers this week', energy(c.weekWh, c.weekCost)]], ' nd-kv-servers') + '</div>';
  }

  // why a server's CPU watts are missing (/api/stats power.cpuUnavailable)
  const CPU_NA = {
    windows: 'CPU watts aren\'t available on Docker Desktop for Windows (Windows doesn\'t share them with Docker). NVIDIA GPU watts show when the card reports them.',
    vm: 'CPU watts aren\'t available inside a virtual machine.'
  };
  const CPU_NA_SHORT = { windows: 'CPU n/a (Windows)', vm: 'CPU n/a (VM)' };

  function powerTile(p, enc, price, currency, seen = null) {
    if (!p) return '';
    // A built-in GPU (an APU such as the Ryzen 8700G's 780M) is part of the
    // CPU chip: its reading and the CPU package's are the same power, so the
    // chip is one figure, and only other GPUs are added to it. Once shown,
    // it stays one figure while a sample has no reading.
    if (fin(p.chipW) && seen) seen.set('power-whole-chip', true);
    const chip = fin(p.chipW) || Boolean(seen?.get('power-whole-chip'));
    const partW = chip ? { 'Whole chip': p.chipW, GPU: p.discreteW } : { 'CPU package': p.cpuW, GPU: p.gpuW };
    const parts = Object.entries(partW).filter(([, w]) => fin(w));
    // a part seen before keeps its bar while its reading is missing for a moment
    const bars = steady(seen, chip ? 'power-chip' : 'power-parts', Object.entries(partW).map(([name, w]) => [name, fin(w) ? watts(w) : ''])).filter((row) => row[1]);
    const total = fin(p.totalW) ? p.totalW : parts.length ? parts.reduce((n, [, w]) => n + w, 0) : null;
    // no power reading at all (and nothing measured earlier this week): no tile
    const energy = (wh, c) => (fin(wh) ? esc(`${energyText(wh)}${fin(c) ? ` · ${money(c, currency)}` : ''}`) : '');
    // with nodes: every server's power together first, then this server's own
    const all = serversPower(p, energy);
    const why = CPU_NA[p.cpuUnavailable] || '';
    if (!all && !why && !fin(total) && !p.cpuSource && !p.gpuSource && !(p.todayWh > 0) && !(p.weekWh > 0)) return '';
    const label = chip ? (fin(p.discreteW) || bars.length === 2 ? 'whole chip + GPU' : 'whole chip (CPU + built-in GPU)')
      : parts.length === 2 ? 'CPU + GPU' : parts.length ? (parts[0][0] === 'GPU' ? 'GPU (CPU not measured)' : 'CPU package') : '';
    const priceNow = fin(price?.now) ? `${esc(inCurrency(price.now.toFixed(price.now < 1 ? 3 : 2).replace(/(\.\d\d)0$/, '$1'), price.currency || currency))} per kWh${price.rate ? ` · ${esc(price.rate)}` : ''}` : '';
    return ndTile('Power', 'measured, not estimated', all + (fin(total) ? ndBig(watts(total), all ? `this server · ${label}` : label) : bars.length ? ndBig('—', all ? `this server · ${label}` : label) : '')
      + (bars.length ? `<div class="nd-rows">${bars.map(([name, text]) => `<div><span>${name}</span>${ndBar(fin(partW[name]) && total > 0 ? (partW[name] / total) * 100 : 0)}<b>${text}</b></div>`).join('')}</div>` : '')
      + ndKv(steady(seen, 'power', [
        ['Today', energy(p.todayWh, p.todayCost)],
        ['This week', energy(p.weekWh, p.weekCost)],
        ['Converting', enc?.running && fin(enc.run?.wh) ? `${energyText(enc.run.wh)} this run${enc.run.nodeWh > 0 ? ` (${energyText(enc.run.nodeWh)} on nodes)` : ''}` : ''],
        ['Price now', priceNow]
      ])) + (why ? `<p class="muted small nd-note">${esc(why)}</p>` : ''));
  }

  function memoryTile(m, seen = null) {
    if (!m || !fin(m.totalB) || !fin(m.usedB) || m.totalB <= 0) return '';
    const used = (m.usedB / m.totalB) * 100;
    return ndTile('Memory', size(m.totalB), ndBig(size(m.usedB), `used (${pct(used)})`) + ndBar(used, used >= 95)
      + ndKv(steady(seen, 'memory', [
        ['This app', fin(m.appB) ? size(m.appB) : ''],
        ['Cache', fin(m.cacheB) ? size(m.cacheB) : ''],
        ['Swap', fin(m.swapTotalB) ? (m.swapTotalB > 0 ? sizeOf(m.swapUsedB || 0, m.swapTotalB, ' / ') : 'none') : '']
      ])));
  }

  const DISK_KIND = { nvme: 'NVMe', ssd: 'SSD', hdd: 'hard disk' };
  // the temperatures the server's alerts use
  const diskHot = (d) => fin(d.tempC) && d.tempC >= (d.kind === 'hdd' ? 55 : 70);
  const DISKS_SHOWN = 8;

  // how long ago, by the server's clock (`at`, the sample's time)
  const sinceText = (ts, at) => (ts > 0 ? (at - ts < 1000 ? 'just now' : `${span((at - ts) / 1000)} ago`) : '');

  function storageTile(fss, disks, all, at = Date.now()) {
    const rows = [];
    for (const f of Array.isArray(fss) ? fss : []) {
      if (!f) continue;
      const known = fin(f.totalB) && f.totalB > 0 && fin(f.usedB);
      const used = known ? (f.usedB / f.totalB) * 100 : 0;
      const bits = [known ? sizeOf(f.usedB, f.totalB) : ''];
      const down = f.mounted === false || f.reachable === false;
      // a share that is not mounted: its folder is on this server's disk, not the share
      if (f.mounted === false) bits.push('<span class="nd-bad">not connected</span>');
      else if (f.reachable === false) bits.push('<span class="nd-bad">not reachable</span>');
      else if (fin(f.latencyMs)) bits.push(f.latencyMs > 2000 ? `<span class="nd-warn">answers in ${answer(f.latencyMs)}</span>` : `answers in ${answer(f.latencyMs)}`);
      if (down && f.answeredAt > 0) bits.push(`last answered ${sinceText(f.answeredAt, at)}`);
      // the heartbeat: when it was last checked, and how often
      const beat = [f.checkedAt > 0 && `checked ${sinceText(f.checkedAt, at)}`, fin(f.checkEveryMs) && f.checkEveryMs > 0 && `every ${span(f.checkEveryMs / 1000)}`].filter(Boolean).join(' · ');
      rows.push(`<div class="nd-disk"><div><b>${esc(f.label || f.path)}</b><span class="muted small">${esc(f.path || '')}</span></div>${known ? ndBar(used, used >= 90) : ''}<span class="small">${bits.filter(Boolean).join(' · ')}</span>${beat ? `<span class="small muted nd-beat">${esc(beat)}</span>` : ''}</div>`);
    }
    const list = (Array.isArray(disks) ? disks : []).filter((d) => d && d.name);
    for (const d of all ? list : list.slice(0, DISKS_SHOWN)) {
      const bits = [`read ${rate(d.readBps)}`, `write ${rate(d.writeBps)}`];
      if (fin(d.tempC)) bits.push(diskHot(d) ? `<span class="nd-warn">${temp(d.tempC)}</span>` : temp(d.tempC));
      rows.push(`<div class="nd-disk"><div><b>${esc(d.name)}</b><span class="muted small">${esc([d.model, DISK_KIND[d.kind]].filter(Boolean).join(' · '))}</span></div><span class="small">${bits.join(' · ')}</span></div>`);
    }
    if (!rows.length) return '';
    return ndTile('Storage', 'disks and shares', `<div class="nd-disks">${rows.join('')}</div>${moreButton('disks', DISKS_SHOWN, list.length, all)}`, true);
  }

  // download in blue, upload in purple, on one scale
  function networkTile(net, points, day) {
    const ifs = (Array.isArray(net?.interfaces) ? net.interfaces : []).filter((i) => i && (fin(i.rxBps) || fin(i.txBps)));
    if (!ifs.length) return '';
    const sum = (k) => ifs.reduce((n, i) => n + (fin(i[k]) ? i[k] : 0), 0);
    const one = ifs.length === 1 ? ifs[0] : null;
    return ndTile('Network', one ? [one.name, linkSpeed(one.speedMbps)].filter(Boolean).join(' · ') : `${ifs.length} interfaces`,
      ndBig(`<span class="nd-down">↓</span> ${rate(sum('rxBps'))}`, `<span class="nd-up">↑ ${rate(sum('txBps'))}</span>`)
      + sparkBlock(spark(points?.rx, 'var(--info)', 64 * 1024, [[points?.tx, 'var(--upload)']]), day)
      + ndKv(one ? [] : ifs.map((i) => [[i.name, linkSpeed(i.speedMbps)].filter(Boolean).join(' · '), `↓ ${rate(i.rxBps)} · ↑ ${rate(i.txBps)}`]))
      // a list of its own, so long interface names never narrow its values;
      // the data used is always shown (0 B too) so the tile keeps its height
      // between polls, and a narrow tile wraps it at the dot only
      + ndKv([
        ['Counted for', net.scope === 'host' ? 'the whole server' : 'this container'],
        ...[['Today', net.today], ['This week', net.week], ['This month', net.month]]
          .map(([k, u]) => [k, [['↓', u?.rxB], ['↑', u?.txB]].map(([arrow, b]) => `${arrow} ${size(b)}`.replace(/ /g, '\u00a0')).join(' · ')])
      ]));
  }

  // hwmon names, in words (anything else shows as the server reports it);
  // with several CPU sockets the packages go by the CPU tile's numbers
  function sensorName(s, multiSocket = false) {
    const chip = String(s.chip || '');
    const label = String(s.label || '');
    let m;
    if (chip === 'coretemp' && (m = /^Package id (\d+)$/.exec(label))) {
      if (multiSocket) return `CPU ${Number(m[1]) + 1} package`;
      return m[1] === '0' ? 'CPU package' : `CPU package ${m[1]}`;
    }
    if (chip === 'k10temp' && /^T(ctl|die)$/.test(label)) return `CPU (${label})`;
    if (chip === 'k10temp' && (m = /^Tccd(\d+)$/.exec(label))) return `CPU die ${m[1]}`;
    if (/^cpu[-_]thermal$/.test(chip) || /^cpu[-_]thermal$/.test(label)) return 'CPU';
    if (chip === 'nvme') return label === 'Composite' || !label ? 'NVMe' : `NVMe ${label.toLowerCase()}`;
    if (/^(amdgpu|i915|xe|nouveau|radeon)$/.test(chip)) {
      if (s.kind === 'fan') return 'GPU fan';
      return { edge: 'GPU', pkg: 'GPU', junction: 'GPU hotspot', mem: 'GPU memory', vram: 'GPU memory' }[label] || `GPU ${label}`;
    }
    if ((m = /^fan(\d+)$/.exec(label))) return `Fan ${m[1]}`;
    if ((m = /^temp(\d+)$/.exec(label))) return `${chip} ${m[1]}`;
    return label || chip || 'Sensor';
  }
  const sensorHot = (s, name) => s.kind === 'temp' && s.value >= (s.chip === 'drivetemp' ? 55 : s.chip === 'nvme' ? 70 : /^(CPU|GPU)/.test(name) ? 90 : 85);
  const SENSORS_SHOWN = 10;

  function sensorsTile(sensors, all, sockets = 1, seen = null) {
    const rows = [];
    const coreMax = new Map(); // "Core 0" … "Core 11" of a chip: one "Core max" row
    // the packages go by the CPU tile's numbers when there is one per socket
    // (a CPU with several dies per socket has more: they keep their numbers)
    const packages = new Set((Array.isArray(sensors) ? sensors : []).filter((s) => s && s.chip === 'coretemp' && /^Package id \d+$/.test(s.label || '')).map((s) => s.label));
    const multiSocket = packages.size > 1 && packages.size === sockets;
    for (const s of Array.isArray(sensors) ? sensors : []) {
      if (!s) continue;
      // a sensor without a reading this time keeps its row once it has shown one
      if (!fin(s.value)) {
        if (!(s.kind === 'temp' && /^Core \d+$/.test(s.label || ''))) rows.push({ ...s, name: sensorName(s, multiSocket), value: null });
        continue;
      }
      if (s.kind === 'temp' && /^Core \d+$/.test(s.label || '')) {
        const row = coreMax.get(s.chip);
        if (row) row.value = Math.max(row.value, s.value);
        else {
          const fresh = { name: 'Core max', kind: 'temp', chip: s.chip, value: s.value };
          coreMax.set(s.chip, fresh);
          rows.push(fresh);
        }
        continue;
      }
      rows.push({ ...s, name: sensorName(s, multiSocket) });
    }
    const list = steady(seen, 'sensors', rows.map((s) => [s.name,
      !fin(s.value) ? '' : s.kind === 'fan' ? `${Math.round(s.value).toLocaleString()} rpm` : temp(s.value), fin(s.value) && sensorHot(s, s.name)])).filter((row) => row[1]);
    if (!list.length) return '';
    const shown = all ? list : list.slice(0, SENSORS_SHOWN);
    return ndTile('Sensors', 'every one the server reports', ndKv(shown, ' nd-sensors')
      + moreButton('sensors', SENSORS_SHOWN, list.length, all));
  }

  // the server sends its 8 busiest; the table keeps room for 8 rows
  const PROCESS_ROWS = 8;

  function processTile(procs, enc, hasGpu = false, seen = null) {
    const top = (Array.isArray(procs?.top) ? procs.top : []).filter((p) => p && p.name);
    if (!top.length) return '';
    // the same program several times (ffmpeg ×4) is one row
    const groups = new Map();
    for (const p of top) {
      const g = groups.get(p.name) || { name: p.name, n: 0, cpu: 0, memB: 0, gpu: null };
      g.n++;
      g.cpu += fin(p.cpu) ? p.cpu : 0;
      g.memB += fin(p.memB) ? p.memB : 0;
      if (fin(p.gpuVideo)) g.gpu = (g.gpu || 0) + p.gpuVideo;
      groups.set(p.name, g);
    }
    // Busy programs come first, by bands of 5 %; inside a band the rows keep
    // their places from the last poll (`seen`), so the list does not reshuffle
    // while most programs sit near 0 %. A row changes band only once it is a
    // point past the band's edge.
    const before = seen?.get('procs') || new Map(); // name -> { band, at }
    const bandOf = (g) => {
      const was = before.get(g.name)?.band;
      if (was !== undefined && g.cpu >= was * 5 - 1 && g.cpu < (was + 1) * 5 + 1) return was;
      return Math.floor(g.cpu / 5);
    };
    const rows = [...groups.values()].map((g) => ({ ...g, band: bandOf(g), at: before.get(g.name)?.at ?? Infinity }))
      .sort((a, b) => b.band - a.band || a.at - b.at || b.cpu - a.cpu || b.memB - a.memB);
    if (seen) seen.set('procs', new Map(rows.map((r, i) => [r.name, { band: r.band, at: i }])));
    // with a GPU, its column stays while no process uses it
    const gpuCol = hasGpu || rows.some((r) => r.gpu !== null);
    // rows come and go (ffprobe, a mount): empty ones keep the table's height;
    // past PROCESS_ROWS the list scrolls inside the tile
    const pad = `<tr class="nd-pad" aria-hidden="true"><td>&nbsp;</td><td></td><td></td>${gpuCol ? '<td></td>' : ''}</tr>`.repeat(Math.max(0, PROCESS_ROWS - rows.length));
    // The server names an ffmpeg that encodes by its encoder (ffmpeg ·
    // hevc_vaapi); the others (checks, probes, thumbnails) stay "ffmpeg".
    // One line each, so a row is as tall with ffmpeg ×3 as with one ffmpeg:
    // a long name ends in … before its count (its title has it all)
    const name = (r) => r.name;
    const nameCell = (r) => `<td title="${esc(`${name(r)}${r.n > 1 ? ` ×${r.n}` : ''}`)}"><span class="nd-pname"><span>${esc(name(r))}</span>${r.n > 1 ? `<span>×${r.n}</span>` : ''}</span></td>`;
    return ndTile('Top processes', procs.scope === 'host' ? 'whole server' : 'this container',
      `<div class="nd-procs-box" tabindex="0" aria-label="Processes, ${rows.length > PROCESS_ROWS ? 'scroll for more' : 'all shown'}"><table class="nd-procs"><thead><tr><th>Process</th><th>CPU</th><th>Memory</th>${gpuCol ? '<th>GPU</th>' : ''}</tr></thead><tbody>${rows.map((r) => `<tr>${nameCell(r)}<td>${pct(r.cpu)}</td><td>${size(r.memB)}</td>${gpuCol ? `<td>${r.gpu !== null ? `${pct(r.gpu)} video` : '—'}</td>` : ''}</tr>`).join('')}${pad}</tbody></table></div>`, true);
  }

  function hostLine(h) {
    if (!h) return '';
    return [h.hostname, h.os, h.kernel && `kernel ${h.kernel}`, fin(h.uptimeS) && `up ${span(h.uptimeS)}`,
      fin(h.appUptimeS) && `app up ${span(h.appUptimeS)}`, h.version && (/^Build \d/.test(h.version) ? h.version : `version ${h.version}`)].filter(Boolean).map((part) => `<span class="nd-nb">${esc(part)}</span>`).join(' · ');
  }

  function alertChip(alerts) {
    const n = Array.isArray(alerts) ? alerts.length : 0;
    if (!n) return '';
    const bad = alerts.some((a) => a.level === 'error');
    return `<span class="chip ${bad ? 'red' : 'amber'}"><span class="cdot"></span>${bad ? plural(n, 'problem') : plural(n, 'warning')}</span>`;
  }

  /**
   * The top of the Server section: the selected vehicle's last discovered
   * inventory and the free space last observed on its share, in two tiles
   * with their buttons. Drawn with the page (not with every poll), so they
   * show with Nerd stats off too; each keeps its rows, so a live update does
   * not change its height. Only a share with a problem gets a chip.
   */
  /** Space saved by conversions (a vehicle's `saved`, or all of theirs together). */
  const savedTotal = (list) => list.reduce((t, v) => ({ bytes: t.bytes + (v.saved?.bytes || 0), clips: t.clips + (v.saved?.clips || 0) }), { bytes: 0, clips: 0 });
  // (counted as this app's conversions replace clips: not the H.265/AV1 clips on the share now)
  const savedText = (sv) => (sv?.bytes > 0 ? `${size(sv.bytes)} · ${plural(sv.clips, 'clip')} replaced` : 'none yet');

  function fullInText(st) {
    if (!st || !fin(st.free)) return '—';
    if (st.capped) return 'never <span class="muted small">policies delete old footage</span>';
    const d = st.daysLeft;
    if (!fin(d)) return '— <span class="muted small">no new footage lately</span>';
    const t = d < 1 ? 'under a day' : d < 60 ? `${d} day${d === 1 ? '' : 's'}` : d < 730 ? `${Math.round(d / 30.4)} months` : `${Math.round(d / 365)} years`;
    const tone = d < 7 ? 'red' : d < 30 ? 'amber' : '';
    return `${tone ? `<span class="chip ${tone}">${t}</span>` : t} <span class="muted small">at ${size(st.perDay)} a day</span>`;
  }
  function vehicleTiles(v, at = Date.now(), all = [v], allDays = null, admin = false) {
    if (!v) {
      return `<div class="nd-grid nd-vgrid">${ndTile('Vehicles', 'none yet', admin ? '<p class="nd-note">Each vehicle has its own footage share (SMB) or folder. Add one in Settings to start.</p><div class="nd-actions"><a class="btn sm solid" href="#/settings">Open settings</a></div>' : '<p class="nd-note">Recordings will appear after an administrator adds a vehicle.</p>')}</div>`;
    }
    const s = v.share || {};
    const inv = v.inventory;
    const known = fin(s.totalBytes) && s.totalBytes > 0 && fin(s.freeBytes);
    const used = known ? (1 - s.freeBytes / s.totalBytes) * 100 : null;
    const problem = !s.healthy ? '<span class="chip red">Share unavailable</span>' : v.scanError ? '<span class="chip red">Footage not readable</span>' : s.writable === false ? `<span class="chip amber">${s.full ? 'Share full' : 'Read-only share'}</span>` : '';
    const scanned = v.scanning ? 'scanning…' : inv ? sinceText(inv.scannedAt, at) || '—' : 'not yet';
    // (the folder answers, but the footage is not there: its drive is not mounted)
    // (a share that cannot be used, or not written to: why, and what to do)
    const why = !s.healthy || (s.writable === false && !s.full) ? shareWhy(s) : '';
    // (a share that is only read-only can have footage that is not readable too: both are said)
    const unread = (why ? `<div class="note amber">${esc(why)}</div>` : '') + (!s.healthy ? '' : v.scanError ? `<div class="note amber">${esc(v.scanError)}</div>` : v.scanPartial ? `<div class="note amber">Part of the footage can’t be read. ${esc(v.scanPartial)}</div>` : '');
    const inventory = ndTile('Inventory', 'last discovered', unread + ndBig(inv && fin(inv.bytes) ? size(inv.bytes) : '—', 'all categories')
      + ndKv([
        ['Recordings', inv ? Number(inv.recordings || 0).toLocaleString() : '—'],
        ['Saved by conversions', savedText(v.saved)],
        ...(all.length > 1 ? [['Saved, all vehicles', savedText(savedTotal(all))]] : []),
        // days with any footage, and since when
        ['Days of footage', inv && fin(inv.days) ? `${inv.days.toLocaleString()}${inv.firstDay ? ` <span class="muted small">since ${esc(new Date(`${inv.firstDay}T12:00:00`).toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' }))}</span>` : ''}` : '—'],
        ...(all.length > 1 && fin(allDays) ? [['All vehicles, days', allDays.toLocaleString()]] : []),
        ['Scanned', esc(scanned)],
        ['Time zone', esc(v.timezone || '—')]
      ])
      // saved by converting, month by month (web/savingsChart.js fills it)
      + `<div data-savings-chart="${esc(v.id)}" style="margin-top:12px"></div>`
      + (admin ? '<div class="nd-actions"><button type="button" class="btn sm" id="refresh-inv">Refresh inventory</button></div>' : ''));
    const free = ndTile('Free space', `last observed on ${v.name}`, `<div class="nd-big"><b>${fin(s.freeBytes) ? size(s.freeBytes) : '—'}</b><span class="muted small">free</span>${problem}</div>`
      // (no capacity known: an empty meter keeps the tile's height)
      + ndBar(used ?? 0, used > 85, used > 95)
      + ndKv([
        ['Capacity', known ? size(s.totalBytes) : 'unknown'],
        ['Used', known ? pct(used) : '—'],
        ['Recycle Bin', fin(v.binBytes) && v.binBytes > 0 ? size(v.binBytes) : 'empty'],
        // days until full at the footage added lately (as web/fullIn.js words it)
        ['Full in', fullInText(v.storage)]
      ])
      + `<div class="nd-actions"><a class="btn sm" href="#/settings/vehicle/${esc(v.id)}">Vehicle settings</a></div>`);
    return `<div class="nd-grid nd-vgrid">${inventory}${free}</div>`;
  }

  /** Everything under the section's head: alerts, tiles, and what optional compose lines would add. */
  /**
   * `seen` (optional, kept by the caller while the page is open) keeps rows
   * that come and go in place; see steady().
   */
  function serverBody(s, { range = '15m', hist = null, currency = '$', more = {}, seen = null } = {}) {
    const day = range === '24h' && hist?.series ? hist.series : null;
    const usable = (pts) => Array.isArray(pts) && pts.filter(fin).length > 1;
    const pts = {
      cpu: day ? day.cpu : s.sparks?.cpu,
      gpu: day ? (usable(day.gpuVideo) ? day.gpuVideo : day.gpuBusy) : s.sparks?.gpuVideo,
      gpuBusy: day ? day.gpuBusy : s.sparks?.gpuBusy,
      rx: day ? day.rxBps : s.sparks?.rxBps,
      tx: day ? day.txBps : s.sparks?.txBps
    };
    // A GPU the page has shown keeps its tile, in its place, while a sample
    // leaves it out (its reading failed for a moment), so the tiles after it
    // stay put. `seen` holds their names (no numbers) by key.
    const sampled = (Array.isArray(s.gpus) ? s.gpus : []).filter(Boolean);
    const gpuKey = (g, i) => `gpu:${g.id || g.node || i}`;
    const shown = seen ? seen.get('gpus') || new Map() : null;
    const here = new Map(sampled.map((g, i) => [gpuKey(g, i), g]));
    const list = shown
      ? [...[...shown].map(([k, g]) => [k, here.get(k) || { ...g, held: true }]), ...[...here].filter(([k]) => !shown.has(k))]
      : [...here];
    // one sparkline series for the GPUs: on the first that can report its
    // video engine (it stays there while the engine's use is unknown), else
    // on the first that encodes
    const sparkOn = list.map(([, g]) => g).find(reportsVideo) || list.map(([, g]) => g).find((g) => fin(g.video)) || null;
    const gpus = list.map(([k, g]) => {
      // the sparkline follows the tile's big number: whole-GPU use or the video engine
      const html = gpuTile(g, g === sparkOn ? (reportsOverall(g) ? pts.gpuBusy : pts.gpu) : null, Boolean(day), seen, k);
      if (html && shown && !g.held) shown.set(k, Object.fromEntries(GPU_NAMES.filter((n) => g[n] !== undefined).map((n) => [n, g[n]])));
      return html;
    }).join('');
    if (shown) seen.set('gpus', shown);
    const tiles = [
      cpuTile(s.cpu, pts.cpu, Boolean(day), seen), gpus, powerTile(s.power, s.encoder, s.price, currency, seen), memoryTile(s.memory, seen),
      storageTile(s.filesystems, s.disks, more.disks, fin(s.at) ? s.at : Date.now()), networkTile(s.network, { rx: pts.rx, tx: pts.tx }, Boolean(day)),
      sensorsTile(s.sensors, more.sensors, Number(s.cpu?.sockets) || 1, seen), processTile(s.processes, s.encoder, list.length > 0, seen)
    ].join('');
    // (Logs: the last tile of the same section)
    const alerts = (Array.isArray(s.alerts) ? s.alerts : []).filter((a) => a && a.message).map((a) => `<div class="nd-alert${a.level === 'error' ? ' bad' : ''}"><b>${a.level === 'error' ? 'Problem' : 'Warning'}</b>${esc(unitText(a.message))} · <a href="#/overview/logs">Logs</a></div>`).join('');
    const unlock = (Array.isArray(s.unlock) ? s.unlock : []).filter((u) => u && u.adds);
    const foot = unlock.length
      ? `<p>Shown only when the server provides it. More with one optional line each in <code>docker-compose.yml</code>:</p>
        <ul>${unlock.map((u) => `<li>${esc(u.adds)}${u.compose ? `: <code>${esc(u.compose)}</code>` : ''}</li>`).join('')}</ul><p>Every number stays on this server.</p>`
      : '<p>Shown only when the server provides it. Every number stays on this server.</p>';
    return `${alerts}${tiles ? `<div class="nd-grid">${tiles}</div>` : '<p class="muted nd-none">The server has no numbers to show here.</p>'}<div class="muted small nd-foot">${foot}</div>`;
  }
  // ---- server monitor: end of drawing ----

  const monitor = {
    snap: null, error: null, timer: null, gen: 0, active: false,
    range: store.get('statsRange', '15m') === '24h' ? '24h' : '15m', hist: null, histAt: 0, more: {},
    // while the page stays open: the rows each tile has shown (steady()) and
    // the tallest the tiles have been, so a poll never makes the page jump
    seen: new Map(), tallest: 0, procScroll: 0
  };
  /** Back to the tiles' own height (a new visit, another range, a fold, a resize). */
  function releaseMonitorHeight({ rows = false } = {}) {
    monitor.tallest = 0;
    if (rows) {
      monitor.seen = new Map();
      monitor.procScroll = 0;
    }
    const body = $('nd-server')?.querySelector('.nd-body');
    if (body) body.style.minHeight = '';
  }
  const nerdStats = () => store.get('nerdStats', true) !== false;

  function serverSection() {
    const on = nerdStats();
    return `<section class="card nd-server" id="nd-server" aria-labelledby="nd-title">
      <div class="nd-head"><div><h2 id="nd-title">Server</h2><p class="muted small nd-sub">${on ? '' : 'Nerd stats are off. Turn them on to see what the server is doing: CPU, GPU, power, disks, network and temperatures.'}</p></div>
        <div class="nd-head-right"><span class="nd-chipbox"></span>
          ${on ? `<div class="seg nd-range" role="group" aria-label="Graphs over"><button type="button" data-range="15m">15 min</button><button type="button" data-range="24h">24 h</button></div>
          <a class="btn sm" href="/api/stats/export.csv?range=24h" download title="The last 24 hours as a spreadsheet">CSV</a>` : ''}
          <label class="check small"><input type="checkbox" id="nd-toggle" data-kept${on ? ' checked' : ''}> Nerd stats</label></div></div>
      ${vehicleTiles(current(), Date.now(), state.vehicles, state.footageDays, state.admin)}
      ${on ? '<div class="nd-body"></div>' : ''}
      ${state.admin ? logsPart() : ''}</section>`;
  }

  function drawMonitor() {
    const root = $('nd-server');
    const body = root?.querySelector('.nd-body');
    if (!body) return;
    // the reader is highlighting something in it: the numbers wait
    if (monitorSelecting(root)) {
      held.monitor = true;
      return;
    }
    const s = monitor.snap;
    root.querySelectorAll('[data-range]').forEach((b) => {
      b.classList.toggle('on', b.dataset.range === monitor.range);
      b.setAttribute('aria-pressed', String(b.dataset.range === monitor.range));
    });
    // With numbers on screen, the line always holds room for "Not updating
    // right now" (hidden until a poll fails), so one failed poll does not
    // push the tiles down and back up.
    const host = s ? hostLine(s.host) : '';
    const sub = s
      ? `${host}<span class="nd-nb nd-stale${monitor.error ? '' : ' off'}"${monitor.error ? '' : ' aria-hidden="true"'}>${host ? ' · ' : ''}<span class="nd-warn">Not updating right now</span></span>`
      : monitor.error ? `<span class="nd-warn">Can't show the server's numbers: ${esc(monitor.error)}</span>` : 'Loading…';
    keepScroll(() => {
      root.querySelector('.nd-sub').innerHTML = sub;
      root.querySelector('.nd-chipbox').innerHTML = s ? alertChip(s.alerts) : '';
      body.innerHTML = s ? serverBody(s, {
        range: monitor.range, hist: monitor.hist, more: monitor.more, seen: monitor.seen,
        currency: s.price?.currency || state.power?.currency || '$'
      }) : '';
      // the process list: 8 rows and half of the ninth (there is more below),
      // and it stays where the reader scrolled it
      const procs = body.querySelector('.nd-procs-box');
      if (procs) {
        const head = procs.querySelector('thead')?.getBoundingClientRect().height || 0;
        const row = procs.querySelector('tbody tr')?.getBoundingClientRect().height || 0;
        if (head && row) procs.style.maxHeight = `${Math.ceil(head + row * (PROCESS_ROWS + 0.5))}px`;
        if (monitor.procScroll) procs.scrollTop = monitor.procScroll;
      }
      // Rebuilt on every poll: a tile that grows for a moment would make the
      // page jump back up when it shrinks again (at the bottom of the page the
      // browser has to scroll). The tiles never get shorter while the page is
      // open; leaving it, another range, a fold or a resize lets them.
      if (s) {
        monitor.tallest = Math.max(monitor.tallest, body.offsetHeight);
        body.style.minHeight = `${monitor.tallest}px`;
      }
    });
    // (the tiles above the logs have arrived: they stay in view)
    if (s) revealLogs();
  }

  /** Polls while wanted; a new Overview render draws the last sample at once. */
  function mountMonitor() {
    const root = $('nd-server');
    if (!root) return;
    $('nd-toggle').onchange = (e) => {
      store.set('nerdStats', e.target.checked);
      releaseMonitorHeight({ rows: true });
      root.outerHTML = serverSection();
      mountOverview();
      $('nd-toggle')?.focus({ preventScroll: true });
    };
    root.querySelectorAll('[data-range]').forEach((b) => {
      b.onclick = () => {
        monitor.range = b.dataset.range;
        store.set('statsRange', monitor.range);
        monitor.histAt = 0;
        releaseMonitorHeight();
        drawMonitor();
        stopMonitor();
        startMonitor();
      };
    });
    root.addEventListener('scroll', (e) => {
      if (e.target.classList?.contains('nd-procs-box')) monitor.procScroll = e.target.scrollTop;
    }, true);
    root.addEventListener('click', (e) => {
      const more = e.target.closest('[data-nd-more]');
      if (!more) return;
      monitor.more[more.dataset.ndMore] = !monitor.more[more.dataset.ndMore];
      releaseMonitorHeight();
      drawMonitor();
    });
    drawMonitor();
    if (nerdStats()) startMonitor();
    else stopMonitor();
  }

  const monitorWanted = () => state.route === 'overview' && nerdStats() && document.visibilityState === 'visible' && Boolean($('nd-server'));
  function stopMonitor() {
    monitor.gen++;
    monitor.active = false;
    clearTimeout(monitor.timer);
    monitor.timer = null;
  }
  function startMonitor() {
    if (!monitorWanted()) return stopMonitor();
    if (monitor.active) return undefined; // already polling: the next sample lands in the new section
    monitor.active = true;
    return pollMonitor(++monitor.gen);
  }
  async function pollMonitor(gen) {
    try {
      // the 24 h graphs change once a minute
      const day = monitor.range === '24h' && Date.now() - monitor.histAt > 60000;
      const [snap, hist] = await Promise.all([
        api('/api/stats', { timeoutMs: 10000 }),
        day ? api('/api/stats/history?range=24h', { timeoutMs: 15000 }).catch(() => null) : null
      ]);
      if (gen !== monitor.gen) return;
      monitor.snap = snap;
      monitor.error = null;
      if (hist) Object.assign(monitor, { hist, histAt: Date.now() });
    } catch (err) {
      if (gen !== monitor.gen) return;
      monitor.error = err.message;
    }
    drawMonitor();
    if (gen === monitor.gen && monitorWanted()) monitor.timer = setTimeout(() => pollMonitor(gen), 2000);
    else if (gen === monitor.gen) monitor.active = false;
  }
  // a hidden tab asks nothing; it catches up when shown again
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') startMonitor();
    else stopMonitor();
  });
  // another width lays the tiles out anew (a phone turned, a window resized)
  let monitorWidth = innerWidth;
  window.addEventListener('resize', () => {
    if (innerWidth === monitorWidth) return;
    monitorWidth = innerWidth;
    releaseMonitorHeight();
    releaseLogsHeight();
    if (monitor.snap) drawMonitor();
  });

  // ---------- Overview > Logs ----------
  // The warnings and errors (or everything) the server keeps, newest first,
  // as the last tile of the Server section. The lines are asked for after
  // the page has shown, again whenever the page is redrawn and with Refresh;
  // until they arrive the last ones stay, so a redraw never empties the box.
  // While the page is open the box never gets shorter (a refresh with fewer
  // lines would make the page jump), keeps where the reader scrolled it, and
  // waits while they highlight in it. Every line from the server is escaped.
  // The box is not a live region: it is replaced by live updates too, and a
  // screen reader would read out up to 300 lines nobody asked for. A short
  // status says what arrived, only after Refresh or Everything.
  const logs = { all: false, html: '', gen: 0, tallest: 0, scroll: 0, drawn: null };
  const logLine = (l) => `<div class="logline ${esc(l.level)}"><span class="logwhen">${esc(when(l.at))}</span><span class="loglevel">${esc(l.level)}</span><span class="logscope">${esc(l.scope)}</span><span class="logmsg">${esc(l.message)}</span></div>`;

  function logsPart() {
    return `<div class="nd-tile nd-logs" id="ov-logs" role="region" aria-label="Logs">
      <div class="nd-title"><span>Logs</span><span class="muted">newest first</span></div>
      <div class="nd-logs-bar"><p class="muted small">Warnings and errors from the server, the converter and the container. Kept in the data folder (<code>logs/manager.log</code>), so nothing needs a shell on the server.</p>
        <div class="nd-logs-actions"><label class="check small"><input type="checkbox" id="log-all" data-kept${logs.all ? ' checked' : ''}> Everything</label>
          <button type="button" class="btn sm" id="log-refresh">Refresh</button><a class="btn sm" href="/api/logs/download" download>Download</a><button type="button" class="btn sm" id="log-clear">Clear</button></div></div>
      <p class="sr-only" id="log-status" role="status"></p>
      <div class="logbox" id="log-list"${logs.tallest ? ` style="min-height:${logs.tallest}px"` : ''}>${logs.html || '<p class="muted small">Loading…</p>'}</div>
      <details class="log-archive" id="log-archive"${logs.archiveOpen ? ' open' : ''}><summary>Cleared logs</summary><div id="log-archive-list"><p class="muted small">Loading…</p></div></details></div>`;
  }

  /** Back to the box's own height (a new visit, the other list, a resize). */
  function releaseLogsHeight({ scroll = false } = {}) {
    logs.tallest = 0;
    if (scroll) logs.scroll = 0;
    const box = $('log-list');
    if (box) box.style.minHeight = '';
  }

  function mountLogs() {
    const box = $('log-list');
    if (!box) return;
    logs.drawn = { box, html: logs.html };
    if (logs.scroll) box.scrollTop = logs.scroll;
    box.addEventListener('scroll', () => { logs.scroll = box.scrollTop; }, { passive: true });
    $('log-all').onchange = (e) => {
      logs.all = e.target.checked;
      releaseLogsHeight({ scroll: true });
      loadLogs({ tell: true });
    };
    $('log-refresh').onclick = () => loadLogs({ tell: true });
    $('log-clear').onclick = async () => {
      const ok = await confirmDialog({
        title: 'Clear the logs?',
        body: '<p>The logs start empty. Nothing is deleted: the current lines move to <code>logs/archive/</code> in the data folder, and you can download them under Cleared logs.</p>',
        ok: 'Clear logs'
      });
      if (!ok) return;
      try {
        await api('/api/logs/clear', { method: 'POST' });
        toast('Logs cleared. The earlier lines are under Cleared logs.');
      } catch (err) {
        toast(err.message, true);
      }
      releaseLogsHeight({ scroll: true });
      loadLogs({ tell: true });
      loadLogArchive();
    };
    $('log-archive').ontoggle = (e) => {
      logs.archiveOpen = e.target.open;
      if (e.target.open) loadLogArchive();
    };
    loadLogArchive();
    // the lines come after the page has shown
    requestAnimationFrame(() => setTimeout(loadLogs, 0));
  }

  async function loadLogArchive() {
    const list = $('log-archive-list');
    if (!list) return;
    let html;
    try {
      const { archives = [] } = await api('/api/logs/archive', { timeoutMs: 15000 });
      html = archives.length
        ? `<ul>${archives.map((a) => `<li><a href="/api/logs/archive/${encodeURIComponent(a.name)}" download>${esc(when(a.at))}</a> <span class="muted small">${bytes(a.bytes)}</span></li>`).join('')}</ul>`
        : '<p class="muted small">None yet. Clear moves the logs here instead of deleting them.</p>';
    } catch (err) {
      html = `<p class="muted small">Could not list them: ${esc(err.message)}</p>`;
    }
    const now = $('log-archive-list');
    if (now) now.innerHTML = html;
  }

  /** `tell`: the reader asked (Refresh, Everything), so the status says what arrived. */
  async function loadLogs({ tell = false } = {}) {
    const gen = ++logs.gen;
    const all = logs.all;
    let html;
    let said;
    try {
      const out = await api(`/api/logs?level=${all ? 'all' : 'problems'}`, { timeoutMs: 15000 });
      const lines = Array.isArray(out.lines) ? out.lines : [];
      const empty = all ? 'Nothing logged yet.' : 'No warnings or errors. Tick Everything to see all activity.';
      html = lines.length ? lines.map(logLine).join('') : `<p class="muted small">${empty}</p>`;
      said = lines.length ? `${plural(lines.length, 'line')}${all ? '' : ' of warnings and errors'}, newest first.` : empty;
    } catch (err) {
      html = `<p class="muted small">Could not load the log: ${esc(err.message)}</p>`;
      said = 'Could not load the log.';
    }
    if (gen !== logs.gen) return;
    logs.html = html;
    drawLogs();
    if (tell) sayLogs(said);
  }

  /** The status line, emptied first so the same words are read out again. */
  function sayLogs(text) {
    const status = $('log-status');
    if (!status) return;
    status.textContent = '';
    setTimeout(() => { if (status.isConnected) status.textContent = text; }, 100);
  }

  function drawLogs() {
    const box = $('log-list');
    if (!box || state.route !== 'overview') return;
    if (logs.drawn?.box !== box || logs.drawn.html !== logs.html) {
      // the reader is highlighting a line: the new ones wait
      if (selecting(box)) {
        held.logs = true;
        return;
      }
      keepScroll(() => {
        box.innerHTML = logs.html;
        box.scrollTop = logs.scroll;
        logs.tallest = Math.max(logs.tallest, box.offsetHeight);
        box.style.minHeight = `${logs.tallest}px`;
      });
      logs.drawn = { box, html: logs.html };
    }
    revealLogs();
  }

  // #/overview/logs (the alerts' Logs links; old #/settings/logs links land
  // here too): the Overview with its Logs in view, kept there while the
  // tiles above them arrive, until the reader scrolls or a few seconds pass.
  const LOGS_HASH = /^#\/?(overview|settings)\/logs\/?$/;
  let revealUntil = 0;
  function revealLogs() {
    if (Date.now() > revealUntil || state.route !== 'overview') return;
    $('ov-logs')?.scrollIntoView({ block: 'start' });
  }
  for (const type of ['wheel', 'touchstart', 'keydown', 'pointerdown']) {
    addEventListener(type, () => { revealUntil = 0; }, { capture: true, passive: true });
  }

  // Footage, one card per capture day (newest first, all closed): a
  // thumbnail, what the day holds, how much of it is encoded, and actions
  // for the whole day. A day the reader opens lists its recordings and stays
  // open (live updates, filters, paging, coming back to the page) until they
  // close it or pick another vehicle; picking a date in the filter opens it.
  // An open day shows its hours at first, or its recordings (web/dayHours.js).
  pages.footage = async () => {
    const v = current();
    const f = state.footage;
    let html = head('Your archive workspace', 'Footage') + pills();
    f.usb?.destroy();
    f.usb = null;
    if (!v) {
      page.innerHTML = `${html}<div class="empty">Add a vehicle in Settings first.</div>`;
      return;
    }
    if (f.vehicleId !== v.id) Object.assign(f, { vehicleId: v.id, open: new Set(), offset: 0, pickedRecs: new Map() });
    const q = new URLSearchParams({ category: f.category, offset: String(f.offset), limit: String(DAYS_PER_PAGE) });
    if (f.date) q.set('date', f.date);
    if (f.prot) q.set('protected', f.prot);
    const seq = renderSeq;
    let data;
    try {
      [data, footDays] = await Promise.all([api(`/api/vehicles/${v.id}/days?${q}`), import('/web/footageDays.js')]);
      if (seq !== renderSeq) return; // another page or vehicle was opened meanwhile
    } catch (err) {
      if (seq !== renderSeq) return;
      page.innerHTML = `${html}<div class="empty">${esc(err.message)}</div>`;
      return;
    }
    // the recordings of the open days
    const recQ = (day) => new URLSearchParams({ category: f.category, date: day, limit: '500', ...(f.prot ? { protected: f.prot } : {}) });
    // (a day whose recordings could not be read says so: null, never an empty day)
    const loaded = await Promise.all(data.days.filter((d) => f.open.has(d.day))
      .map((d) => api(`/api/vehicles/${v.id}/recordings?${recQ(d.day)}`).then((x) => [d.day, x.recordings], () => [d.day, null])));
    if (seq !== renderSeq) return;
    f.dayRecs = new Map(loaded);
    f.data = { recordings: loaded.flatMap(([, list]) => list || []) };
    // (the recordings are there beside the hours: ticking the day selects those)
    const byHour = await hoursOfDays(v, data.days.map((d) => d.day).filter((day) => f.open.has(day)));
    if (seq !== renderSeq) return;
    // a day that changes to its hours: recordings ticked one by one do not stay selected out of sight
    // (a whole day does, its own box says so)
    for (const day of byHour.keys()) {
      if (f.dayHours?.has(day)) continue;
      const recs = f.dayRecs.get(day) || [];
      const whole = footDays.ofOneDay(recs).list;
      const keep = new Set(whole.every((r) => f.selected.has(r.id)) ? whole.map((r) => r.id) : []);
      for (const r of recs) if (!keep.has(r.id)) f.selected.delete(r.id);
    }
    f.dayHours = byHour;
    const sel = [...f.selected];
    const view = `${f.category}|${f.prot || ''}|`;
    f.view = view;
    for (const [day, list] of loaded) if (list) f.pickedRecs.set(view + day, list);
    const selRecs = knownRecs(f, sel);
    html += `<div class="filters">
        <label class="field">Category<select class="input" id="f-cat">
          ${['all', 'Recent', 'Sentry', 'Saved', 'Other'].map((c) => `<option value="${c}"${f.category === c ? ' selected' : ''}>${c === 'all' ? 'All categories' : `${c}`}</option>`).join('')}</select></label>
        <label class="field">Capture date<input class="input" type="date" id="f-date" value="${esc(f.date)}"${data.dates.length ? ` min="${data.dates[data.dates.length - 1]}" max="${data.dates[0]}"` : ''}></label>
        <label class="field" title="${esc(footDays.PROTECTED_HELP)}">Protected<select class="input" id="f-prot">${footDays.protectedOptions(f.prot)}</select></label>
        ${f.date ? '<button class="btn ghost" id="f-clear">Clear date</button>' : ''}
      </div>
      <div id="usb-status" hidden></div>
      <p class="hint">${plural(data.total, 'day')} · ${plural(data.recordings, 'recording')}${data.scanning ? ' · scanning…' : ''} · capture times use the vehicle timezone${data.scannedAt ? ` · inventory ${ago(data.scannedAt)}` : ''}</p>
      <div class="selpanel${sel.length ? ' picked' : ''}"><div class="row">
        <b class="count">${sel.length} selected</b>
        ${state.admin ? `<button class="btn" id="sel-trash"${sel.length ? '' : ' disabled'}>Move to trash</button>
        <button class="btn green" id="sel-protect"${sel.length ? '' : ' disabled'}>Protect</button>
        <button class="btn" id="sel-unprotect"${selRecs.some((r) => r.protected) ? '' : ' disabled'}>Unprotect</button>` : ''}
        <button class="btn" id="sel-clear"${sel.length ? '' : ' disabled'}>Clear selection</button>
        <button class="btn green" id="sel-review" type="button">Review conversion</button>
        ${state.admin ? `<button class="btn" id="speed-index" type="button" title="Read every clip's speed now, for the Viewer's speed graph">Index speeds</button>` : ''}
      </div></div>`;
    // scans wait for a drive the footage was on: someone can say it is not coming back
    if (footDays.driveGone(data.error)) {
      html += `<div class="note amber" style="margin:0 0 20px">${data.days.length ? `${esc(data.error)} ` : ''}<button class="btn" id="drive-gone" type="button">${footDays.DRIVE_GONE.button}</button></div>`;
    }
    if (!data.days.length) {
      html += `<div class="empty">${data.error ? esc(data.error) : data.scanning ? 'Scanning the share…' : 'No recordings match. Try another category or date, or refresh the inventory.'}</div>`;
    } else {
      html += `<div class="days">${data.days.map((d) => dayCard(v, d)).join('')}</div>`;
      if (data.total > data.offset + data.days.length || data.offset > 0) {
        html += `<div class="form-actions" style="justify-content:center">
          <button class="btn" id="pg-prev"${data.offset ? '' : ' disabled'}>Newer days</button>
          <span class="muted" style="align-self:center">days ${data.offset + 1}–${data.offset + data.days.length} of ${data.total}</span>
          <button class="btn" id="pg-next"${data.total > data.offset + data.days.length ? '' : ' disabled'}>Older days</button></div>`;
      }
    }
    page.innerHTML = html;
    mountUsb(v);

    $('f-cat').onchange = (e) => { f.category = e.target.value; f.offset = 0; render(); };
    $('f-date').onchange = (e) => { f.date = e.target.value; f.offset = 0; if (f.date) f.open.add(f.date); render(); };
    $('f-prot').onchange = (e) => { f.prot = e.target.value; f.offset = 0; f.selected.clear(); render(); };
    if ($('f-clear')) $('f-clear').onclick = () => { f.date = ''; f.offset = 0; render(); };
    if ($('pg-prev')) $('pg-prev').onclick = () => { f.offset = Math.max(0, f.offset - DAYS_PER_PAGE); render(); };
    if ($('pg-next')) $('pg-next').onclick = () => { f.offset += DAYS_PER_PAGE; render(); };
    if ($('drive-gone')) {
      $('drive-gone').onclick = async () => {
        footDays.sayDriveGone(v.id, api, confirmDialog).then((said) => said && toast('Refreshing the inventory…'), (err) => toast(err.message, true));
      };
    }
    // Ticking changes only what the page keeps itself: the boxes, the count and the buttons, as
    // dayCard, recCard and the panel above draw them. Nothing is asked of the server for it.
    const showPicked = () => {
      const n = f.selected.size;
      page.querySelector('.selpanel .count').textContent = `${n} selected`;
      // (it stays in sight while something is ticked)
      page.querySelector('.selpanel').className = `selpanel${n ? ' picked' : ''}`;
      for (const id of ['sel-trash', 'sel-protect', 'sel-clear']) if ($(id)) $(id).disabled = !n;
      if ($('sel-unprotect')) $('sel-unprotect').disabled = !knownRecs(f, [...f.selected]).some((r) => r.protected);
      page.querySelectorAll('.day').forEach((el) => {
        const whole = footDays.ofOneDay(f.dayRecs.get(el.dataset.day) || f.pickedRecs.get(f.view + el.dataset.day) || []).list;
        el.querySelector('[data-select-day]').checked = whole.length > 0 && whole.every((r) => f.selected.has(r.id));
      });
      page.querySelectorAll('.rec').forEach((el) => {
        const on = f.selected.has(el.dataset.id);
        el.classList.toggle('selected', on);
        el.querySelector('.rec-top > input').checked = on;
      });
    };
    $('sel-clear').onclick = () => { f.selected.clear(); showPicked(); };
    if (state.admin) {
      $('sel-trash').onclick = () => seq === renderSeq && trash(v, [...f.selected]);
      $('sel-protect').onclick = () => protect(v, [...f.selected], true);
      $('sel-unprotect').onclick = () => protect(v, [...f.selected], false);
      $('speed-index').onclick = (e) => followIndex(e.currentTarget, true);
      followIndex($('speed-index'), false);
    }
    $('sel-review').onclick = () => reviewConversion(v);
    page.querySelectorAll('.day').forEach((el) => {
      const day = el.dataset.day;
      const toggle = () => { if (f.open.has(day)) f.open.delete(day); else f.open.add(day); render(); };
      el.querySelector('[data-toggle]').onclick = toggle;
      const gap = el.querySelector('[data-gap]');
      if (gap) gap.onclick = toggle; // the tag opens the day, which says what looks missing
      el.querySelector('[data-play-day]').onclick = () => openStudio('viewer', { date: day });
      el.querySelector('[data-delete-day]')?.addEventListener('click', () => seq === renderSeq && deleteDays(v, day, false));
      el.querySelector('[data-delete-through]')?.addEventListener('click', () => seq === renderSeq && deleteDays(v, day, true));
      el.querySelector('[data-select-day]').onchange = async (e) => {
        const on = e.target.checked;
        try {
          // (unticked: what the tick selected; ticked: read now)
          const all = f.dayRecs.get(day) || (!on && f.pickedRecs.get(view + day)) || (await api(`/api/vehicles/${v.id}/recordings?${recQ(day)}`)).recordings;
          if (current()?.id !== v.id) return; // (another car was picked while the day was read)
          f.pickedRecs.set(view + day, all);
          // (never clips of the next day with it)
          const { list, left } = footDays.ofOneDay(all);
          if (on) {
            list.forEach((r) => f.selected.add(r.id));
            if (left) toast(footDays.leftText(left));
          } else all.forEach((r) => f.selected.delete(r.id));
        } catch (err) {
          toast(err.message, true);
        }
        if (seq === renderSeq) showPicked();
        else if (state.route === 'footage') render(); // (drawn anew while the day was read)
      };
      const again = el.querySelector('[data-day-retry]');
      if (again) again.onclick = () => render();
    });
    page.querySelectorAll('.rec').forEach((el) => {
      const id = el.dataset.id;
      el.querySelector('input[type=checkbox]').onchange = (e) => { if (e.target.checked) f.selected.add(id); else f.selected.delete(id); showPicked(); };
      const playIt = el.querySelector('[data-play]'); // (none on an event without camera clips)
      if (playIt) playIt.onclick = () => play(v, id);
      el.querySelector('[data-files]').onclick = (e) => {
        const show = !f.expanded.has(id);
        if (show) f.expanded.add(id); else f.expanded.delete(id);
        e.currentTarget.textContent = show ? 'Hide files' : 'Show files';
        document.getElementById(`files-${id}`)?.remove();
        if (!show) return;
        el.insertAdjacentHTML('beforeend', filesList(id));
        loadFiles(v, id);
      };
      if (state.admin) {
        el.querySelector('[data-protect]').onclick = (e) => protect(v, [id], e.currentTarget.dataset.protect !== 'on');
        el.querySelector('[data-trash]')?.addEventListener('click', () => seq === renderSeq && trash(v, [id]));
      }
    });
    for (const id of f.expanded) loadFiles(v, id);
  };

  /** The Sentry USB line (web/sentryUsb.js): what the Pi in the car last archived, under the filters. */
  const USB_TAG = { ok: 'green', busy: 'blue', wait: 'slate', bad: 'amber', stale: '' };
  function mountUsb(v) {
    const el = $('usb-status');
    if (!el) return;
    const f = state.footage;
    import('/web/sentryUsb.js').then((m) => {
      if (!el.isConnected) return;
      f.usb?.destroy();
      f.usb = m.mountSentryUsb(el, v, { tagClass: (tone) => `chip ${USB_TAG[tone] || ''}`, h24: () => clockPref.h24 });
    }, () => {});
  }

  let footDays = null; // web/footageDays.js, once the Footage page has loaded it
  let dayHours = null; // web/dayHours.js, the same
  let dayHoursLoad = null;
  const isDay = (day) => /^\d{4}-\d\d-\d\d$/.test(day);
  /** The open days by the hour: day -> GET …/hours, null for one that could not be read. Empty in the recordings view. */
  async function hoursOfDays(v, days) {
    dayHoursLoad ||= import('/web/dayHours.js').then((m) => {
      m.addHoursCss();
      m.wireHours(page, { onView: dayViewPicked });
      dayHours = m;
    }, () => { dayHoursLoad = null; }); // (without it: the recordings, and asked for again next time)
    await dayHoursLoad;
    if (dayHours?.dayView() !== 'hours') return new Map();
    const f = state.footage;
    const q = (day) => new URLSearchParams({ date: day, ...(f.category === 'all' ? {} : { category: f.category }), ...(f.prot ? { protected: f.prot } : {}) });
    return new Map(await Promise.all(days.filter(isDay).map((day) => api(`/api/vehicles/${v.id}/hours?${q(day)}`).then((x) => [day, x], () => [day, null]))));
  }
  /** "By hour" or "By recording" picked: the page again, the focus back on the switch of that day. */
  async function dayViewPicked(view) {
    const day = document.activeElement?.closest?.('.day')?.dataset.day;
    await render();
    if (day) page.querySelector(`.day[data-day="${CSS.escape(day)}"] [data-dh-view="${view}"]`)?.focus({ preventScroll: true });
  }
  const HOUR_CHIP = { sentry: 'amber', saved: 'green', can: 'can', encoded: 'blue', protected: 'green' };
  /** What an open day shows: its hours or its recordings, under the switch between them. */
  function dayBody(v, d, recs, failed) {
    const unread = (what) => `<p class="muted">The ${what} of this day could not be read. <button class="btn sm" type="button" data-day-retry>Try again</button></p>`;
    const byHour = state.footage.dayHours;
    const head = dayHours && isDay(d.day) ? `<div class="day-view">${dayHours.viewSwitchHtml()}${byHour.has(d.day) ? '<span class="muted small">To see individual recordings, pick By recording.</span>' : ''}</div>` : '';
    if (!byHour.has(d.day)) return `${head}${failed ? unread('recordings') : recs.map((r) => recCard(v, r)).join('') || '<p class="muted">No recordings.</p>'}`;
    const hours = byHour.get(d.day);
    if (!hours) return `${head}${unread('hours')}`;
    if (!hours.hours.length) return `${head}<p class="muted">No footage by the hour on this day.</p>`;
    const viewer = (hour, more = {}) => `#/viewer?${new URLSearchParams({ vehicle: v.id, day: d.day, hour: String(hour).padStart(2, '0'), ...more })}`;
    return `${head}${dayHours.hoursHtml(hours.hours, {
      vehicleId: v.id, h24: clockPref.h24, bytes, play: (h) => viewer(h), export: (h) => viewer(h, { export: '1' }),
      tag: (t) => `<span class="chip ${HOUR_CHIP[t.kind] || ''}">${esc(t.text)}</span>`
    })}`;
  }
  const DAYS_PER_PAGE = 30;
  const CODEC_NAMES = { h265: 'H.265', av1: 'AV1', h264: 'H.264' };
  // footMinutes of web/duration.js (app.js is not a module; test/duration.test.js checks the two agree)
  const minutesText = (min) => {
    const m = Math.max(0, Math.round(Number(min) || 0));
    const days = Math.floor(m / 1440);
    const hours = Math.floor((m % 1440) / 60);
    const mins = m % 60;
    const parts = [];
    if (days) parts.push(`${days} ${days === 1 ? 'day' : 'days'}`);
    if (hours) parts.push(`${hours} h`);
    if (mins || !parts.length) parts.push(`${mins} min`);
    return parts.join(' ');
  };
  const dayTitle = (day) => new Date(`${day}T12:00:00`).toLocaleDateString(undefined, { weekday: 'long', year: 'numeric', month: 'short', day: 'numeric' });

  /** "Index speeds": start the speed graph's index now; the button shows how far it is. */
  async function followIndex(b, start) {
    if (!b || b.dataset.following) return;
    b.dataset.following = '1';
    const label = b.textContent;
    try {
      let s = start ? await api('/api/speeds/index', { body: {} }) : await api('/api/speeds/status');
      const was = s.running;
      while (s.running && b.isConnected) {
        b.disabled = true;
        b.textContent = s.total ? `Indexing ${s.done.toLocaleString()} / ${s.total.toLocaleString()}` : 'Indexing…';
        await new Promise((r) => setTimeout(r, 3000));
        s = await api('/api/speeds/status');
      }
      if (b.isConnected && (start || was)) toast(`${s.last ? `Speeds indexed for ${s.last.toLocaleString()} clip${s.last === 1 ? '' : 's'}.` : s.failed || s.later ? '' : 'Every clip is indexed already.'}${s.failed ? ` ${s.failed.toLocaleString()} clip${s.failed === 1 ? '' : 's'} could not be read.` : ''}${s.later ? ' Older days are read when the conversion ends.' : ''}`.trim());
    } catch (err) {
      if (start) toast(err.message, true);
    } finally {
      b.textContent = label;
      b.disabled = false;
      delete b.dataset.following;
    }
  }

  /** The blue "Encoded" badge of a day: every recording, or how many of them. */
  function dayEncodedChip(d) {
    if (!d.encodedRecordings) return '';
    const label = d.encodedRecordings === d.recordings ? 'Encoded' : `Encoded ${d.encodedRecordings}/${d.recordings}`;
    return `<span class="chip blue" title="${esc(`${d.encoded} of ${d.clips} clips are H.265 or AV1`)}"><span class="cdot"></span>${label}</span>`;
  }

  /** A recording's place tag: at the saved place it started and ended at, else from one and/or to one. */
  const placeText = (r) => (r.place ? `at ${r.place}` : r.from && r.to ? `${r.from} → ${r.to}` : r.from ? `from ${r.from}` : r.to ? `to ${r.to}` : '');
  /** The green "CAN" tag (the Nerd panel's green): CAN Bridge data covers the recording, or this many of the day's. */
  const CAN_TAG_TITLE = 'CAN Bridge data for this footage (car data in the Viewer)';
  function dayCanChip(d) {
    if (!(d.canRecordings > 0)) return '';
    const label = d.canRecordings === d.recordings ? 'CAN' : `CAN ${d.canRecordings}/${d.recordings}`;
    return `<span class="chip can" title="${esc(`CAN Bridge data for ${plural(d.canRecordings, 'recording')} of this day (car data in the Viewer)`)}">${label}</span>`;
  }

  /** The purple "Indexed" badge: the day's speeds are read for the Viewer's speed graph. */
  function dayIndexedChip(d) {
    const x = d.speedIndex;
    if (!x?.indexed) return '';
    const label = x.indexed >= x.clips ? 'Indexed' : `Indexed ${x.indexed}/${x.clips}`;
    return `<span class="chip violet" title="${esc(`Speed read from ${x.indexed} of ${x.clips} front-camera clips for the Viewer's speed graph`)}"><span class="cdot"></span>${label}</span>`;
  }

  /** The amber "Partly archived?" badge: footage the car recorded that is not on the share yet (server/archiveGap.js).
   *  A button: it opens the day, where the evidence and what to check are shown (no hover needed). */
  const ARCHIVE_ADVICE = 'Check the Sentry USB: its Logs page, its archive settings and its Wi-Fi to the NAS. Clips it recycles before copying them are lost.';
  // "Car didn't record": the car was in Sentry Mode for hours with no footage, though it usually
  // records then (state 'car', or a note on top of another state). Nothing is missing from the
  // share, so it is neutral, not amber: the thing to check is the car.
  const CAR_LABEL = 'Car didn\'t record';
  function dayArchiveChip(d, open) {
    const a = d.archive;
    if (!a) return '';
    // (missing minutes where the Pi took no snapshot in time: "Pi missed snapshots")
    // (Sentry USB's list of what the car wrote: clips it had and didn't keep, "Pi missed";
    // driving minutes the car never wrote, "Car didn't record")
    const cf = a.carFiles || {};
    const carMin = cf.carMissed ? ` ~${cf.carMissed} min` : '';
    const label = a.state === 'car' ? `${CAR_LABEL}${carMin}` : a.state === 'filling' ? 'Still arriving' : a.state === 'waiting' ? 'Waiting for Sentry USB' : cf.piMissed ? `Pi missed ~${cf.piMissed} min` : `${a.missedSnapshots?.length ? 'Pi missed snapshots' : 'Partly archived?'}${a.missingMinutes ? ` ~${a.missingMinutes} min missing` : ''}`;
    const tone = a.state === 'partial' ? ' amber' : a.state === 'waiting' || a.state === 'car' ? ' wait' : '';
    const car = a.state !== 'car' && (a.sentryQuiet || cf.carMissed) ? `<span class="chip slate" title="${esc(a.sentryQuiet?.note || '')}"><span class="cdot"></span>${CAR_LABEL}${carMin}</span>` : '';
    return `<button type="button" class="chip gap${tone}" data-gap aria-expanded="${open}" aria-controls="gap-${esc(d.day)}" title="${esc(a.summary)}"><span class="cdot"></span>${esc(label)}</button>${car}`;
  }
  /** The evidence in words, in the opened day. */
  function dayArchiveNote(d) {
    const a = d.archive;
    if (!a) return '';
    return `<p class="note gap-note${a.state === 'partial' ? ' amber' : a.state === 'waiting' || a.state === 'car' ? ' wait' : ''}" id="gap-${esc(d.day)}">${esc(a.summary)}${a.state === 'partial' ? ` ${esc(a.advice || ARCHIVE_ADVICE)}` : ''}</p>`;
  }

  /**
   * What Sentry USB's list says the car wrote that day (server/archiveGap.js carFilesPass), in
   * the opened day: the car's counts beside the share's, and the minutes it marks, in words.
   * Unknown minutes are only counted, never shown as a problem; parked time is never marked.
   */
  const CF_KIND = { pi: 'Pi missed', car: 'Car didn\'t record', unknown: 'Unknown', waiting: 'On its way' };
  function dayCarFilesNote(d) {
    const c = d.carFiles;
    if (!c) return '';
    const counts = [c.piMissed ? `Pi missed ${c.piMissed} min` : '', c.carMissed ? `Car didn't record ${c.carMissed} min` : '', c.unknown ? `Unknown ${c.unknown} min` : '', c.waiting ? `On its way ${c.waiting} min` : '', c.deleted ? `Deleted in Manager ${c.deleted} min` : ''].filter(Boolean);
    const cover = c.coverage === 'none' ? ' Sentry USB\'s list doesn\'t cover this day (it starts with Sentry USB test.27), so it can\'t tell what the car wrote.' : c.coverage === 'partial' ? ' The list covers only part of this day.' : '';
    const kept = c.notArchived ? ` ${c.notArchived.toLocaleString()} file${c.notArchived === 1 ? '' : 's'} the car wrote ${c.notArchived === 1 ? 'is' : 'are'} of a kind this share doesn't get.` : '';
    // (all here is said only of a day the list covers whole)
    const sum = counts.length ? `${counts.join(' · ')}.` : c.coverage === 'full' && !c.notArchived ? 'Every clip the car wrote is here.' : '';
    const runs = (c.runs || []).map((r) => `<li class="cf-run ${esc(r.kind)}"><span class="cf-when">${esc(r.when)}</span> <span class="chip ${r.kind === 'pi' ? 'amber' : 'slate'}">${esc(CF_KIND[r.kind] || r.kind)}</span> <span class="cf-why">${esc(r.why)}</span></li>`).join('');
    return `<div class="note carfiles-note" id="cf-${esc(d.day)}">
      <dl class="cf-counts"><dt>The car wrote</dt><dd>${esc(c.carText)}</dd><dt>On the share</dt><dd>${esc(c.shareText)}</dd></dl>
      <p class="cf-sum">${esc(`${sum}${kept}${cover}`.trim())}</p>
      ${runs ? `<ul class="cf-runs">${runs}</ul>` : ''}
    </div>`;
  }

  function dayCard(v, d) {
    const f = state.footage;
    const open = f.open.has(d.day);
    const failed = f.dayRecs.get(d.day) === null;
    const recs = f.dayRecs.get(d.day) || [];
    const whole = footDays.ofOneDay(f.dayRecs.get(d.day) || f.pickedRecs.get(f.view + d.day) || []).list;
    const allSelected = whole.length > 0 && whole.every((r) => f.selected.has(r.id));
    const cat = (name, chip, word) => (d.byCategory[name] ? `<span class="chip ${chip}">${plural(d.byCategory[name], word)}</span>` : '');
    const thumb = d.thumbId
      ? `<img loading="lazy" alt="" data-fallback="${esc(d.day)}" src="/api/vehicles/${encodeURIComponent(v.id)}/recordings/${encodeURIComponent(d.thumbId)}/thumbnail">`
      : '';
    return `<article class="day${open ? ' open' : ''}" data-day="${esc(d.day)}">
      <div class="day-top">
        <input type="checkbox" id="pick-${esc(d.day)}" data-kept data-select-day aria-label="Select every recording of ${esc(d.day)}"${allSelected ? ' checked' : ''}>
        <div class="day-thumb">${thumb}<span class="count">${plural(d.recordings, 'recording')}</span></div>
        <div class="day-info">
          <span class="date">${esc(dayTitle(d.day))}</span>
          <span class="row">${cat('Recent', '', 'drive')}${cat('Sentry', 'amber', 'Sentry event')}${cat('Saved', 'green', 'Saved event')}${cat('Other', '', 'other')}${dayArchiveChip(d, open)}${dayEncodedChip(d)}${dayIndexedChip(d)}${dayCanChip(d)}${d.protected ? `<span class="chip green">${d.protected} protected</span>` : ''}</span>
          <span class="meta">${minutesText(d.minutes)}${d.cameras ? ` · ${plural(d.cameras, 'camera')}` : ''} · ${bytes(d.bytes)}${d.unknown ? ' · checking which clips are encoded…' : ''}</span>
        </div>
        <div class="day-actions">
          <button class="btn solid" data-play-day>Play day</button>
          ${state.admin && !f.prot ? `<button class="btn" data-delete-day>Delete this day</button>
          <button class="btn" data-delete-through>Delete through this date</button>` : ''}
        </div>
      </div>
      <button class="day-toggle" type="button" data-toggle aria-expanded="${open}">${open ? `▾ Hide ${f.dayHours.has(d.day) ? 'hours' : 'recordings'}` : `▸ Show ${plural(d.recordings, 'recording')}${dayHours?.dayView() === 'hours' && isDay(d.day) ? ' by the hour' : ''}`}</button>
      ${open ? dayArchiveNote(d) : ''}
      ${open ? dayCarFilesNote(d) : ''}
      ${open ? `<div class="recs">${dayBody(v, d, recs, failed)}</div>` : ''}
    </article>`;
  }

  // "Also delete its CAN data" in a footage delete confirmation: only when a CAN Bridge key is mapped
  // to the car (can: the server's count, null otherwise); unticked; its logs go for good, now
  function canWithHtml(can, wholeOnly = false) {
    if (!can) return '';
    const n = can.logs || 0;
    return `<label class="check can-with"${can.skip ? ' aria-disabled="true"' : ''}><input type="checkbox" data-with-can${can.skip ? ' disabled' : ''}> Also delete CAN data${wholeOnly ? ' for the whole recordings only' : ' for these recordings'} (${plural(n, 'log')})</label>
      <p class="muted small can-with-note">${can.skip ? `Not possible right now: ${esc(can.skip)}.` : 'The CAN logs are deleted for good now: they do not come back if you restore the footage from the Recycle Bin.'}${can.kept ? ` ${plural(can.kept, 'log')} of minutes that other footage still covers stay${can.kept === 1 ? 's' : ''}.` : ''}</p>`;
  }
  const withCanChecked = () => Boolean($('dialog-form').querySelector('[data-with-can]')?.checked);

  // A new move or a new view supersedes a pending question. An inventory update from our
  // own first move can redraw the same view before the minutes across midnight are sent.
  let moveRequest = 0;
  function footageMove({ id, name, timezone }) {
    const f = state.footage;
    const { category, date, prot, offset } = f;
    const seq = renderSeq;
    const request = ++moveRequest;
    const here = () => request === moveRequest && state.admin && state.route === 'footage' && current()?.id === id
      && f.category === category && f.date === date && f.prot === prot && f.offset === offset;
    return { id, name, timezone, category, base: `/api/vehicles/${encodeURIComponent(id)}`, here, active: () => seq === renderSeq && here() };
  }

  // "Delete this day" / "Delete through this date": everything that day (or
  // that day and older) goes to the Recycle Bin; protected recordings stay.
  async function deleteDays(v, day, through) {
    const f = state.footage;
    const { base, category, timezone, name, active, here } = footageMove(v);
    if (!active() || f.prot) return;
    const body = { day, through, category };
    let preview;
    let CAME_LATER;
    let laterText;
    let SPACE_LATER;
    let showMove;
    try {
      [preview, { CAME_LATER, laterText, SPACE_LATER }, { showMove }] = await Promise.all([
        footDays.previewDayMove(api, base, body, timezone, active), import('/web/cleanupNotes.js'), import('/web/binResults.js')
      ]);
    } catch (err) {
      if (active()) toast(err.message, true);
      return;
    }
    if (!preview || !active()) return;
    const what = through ? `${esc(dayTitle(day))} and every older day` : esc(dayTitle(day));
    const scope = category === 'all' ? 'all categories' : `${esc(category)} only`;
    if (!preview.recordings && !preview.crossing) {
      toast(preview.continuing ? 'It runs on past midnight into the next day, so it stays. Select the recording itself to move it.' : preview.arrivedLater ? CAME_LATER : preview.protected ? 'Everything there is protected: nothing to move.' : 'Nothing to move.');
      return;
    }
    const ok = await confirmDialog({
      title: through ? 'Delete through this date?' : 'Delete this day?',
      body: `<p><b>${esc(name)}</b> · ${what} · ${scope}</p>
        ${preview.recordings ? `<p>Move ${plural(preview.recordings, 'recording')} (${bytes(preview.bytes)}${through && preview.days > 1 ? ` over ${plural(preview.days, 'day')}` : ''}) to the Recycle Bin.</p>` : ''}${footDays.crossingHtml(preview, through, bytes)}
        <p>They stay in the Bin until you empty it, or until your cleanup policy does if it is set to. You can restore them until then. ${SPACE_LATER}${preview.protected ? ` ${plural(preview.protected, 'protected recording')} stay${preview.protected === 1 ? 's' : ''}.` : ''}${footDays.runsOnText(preview)}${laterText(preview.arrivedLater)}</p>${canWithHtml(preview.can, true)}`,
      ok: through ? 'Delete through this date' : 'Delete this day',
      danger: true
    });
    if (!ok || !active()) return;
    const withCan = preview.can && !preview.can.skip && withCanChecked();
    const crossing = preview.crossing && footDays.crossingChecked();
    if (!preview.recordings && !crossing) {
      toast('Nothing was moved.');
      return;
    }
    const messages = [];
    let bad = false, moved = false;
    const report = (out, prefix = '') => {
      if (out.started === false && !out.moved) return messages.push(prefix + 'Nothing was moved.');
      if (out.started) return messages.push(prefix + 'Move started. See Jobs for progress.');
      messages.push(prefix + showMove(out));
      if (out.can) messages.push(out.can.skip ? `CAN data was kept. ${out.can.skip}.` : `${plural(out.can.removed, 'CAN log')} deleted.`);
      moved ||= Boolean(out.moved?.length);
      bad ||= Boolean(out.stopped || out.partial?.length);
    };
    try {
      if (preview.ids.length) report(await api(`${base}/trash`, { body: { ids: preview.ids, ...(withCan ? { withCan: true } : {}) } }));
      if (crossing && !bad && here()) {
        const minutes = { ...body, crossing: 'only', waitForResult: true };
        const { crossing: now } = await api(`${base}/trash-days`, { body: { ...minutes, preview: true }, previewWhile: here });
        if (!now || ['recordings', 'minutes', 'bytes'].some(k => now[k] !== preview.crossing[k])) {
          throw new Error('The minutes across midnight changed. They were not moved. Refresh Footage and try again.');
        }
        if (here()) report(await api(`${base}/trash-days`, { body: minutes }), 'Minutes across midnight — ');
        else messages.push('The minutes across midnight stayed in place.');
      } else if (crossing) {
        messages.push('The minutes across midnight stayed in place.');
      }
    } catch (err) {
      bad = true;
      messages.push(err.message);
    }
    if (moved) messages.push(SPACE_LATER);
    toast(messages.join(' '), bad, moved || bad ? { action: { label: 'Open Recycle Bin', run: () => { location.hash = '#/bin'; } }, ms: footDays.UNDO_MS } : {});
    if (moved && here()) f.selected.clear();
  }

  /** "Encoded H.265" when every clip is encoded, "Encoded 3/6 clips" when some are. */
  function recEncodedChip(r) {
    const e = r.encoded;
    if (!e || !e.clips || !e.encoded) return '';
    const name = e.codecs.map((c) => CODEC_NAMES[c] || c).join(' + ');
    return `<span class="chip blue"><span class="cdot"></span>${e.encoded === e.clips ? `Encoded ${esc(name)}` : `Encoded ${e.encoded}/${e.clips} clips`}</span>`;
  }

  const filesList = (id) => `<ul class="files" id="files-${esc(id)}"><li><span>Loading…</span></li></ul>`;
  function recCard(v, r) {
    const f = state.footage;
    const chip = r.category === 'Saved' ? 'green' : r.category === 'Sentry' ? 'amber' : '';
    const thumb = (r.thumbRel || r.frontRel)
      ? `<img loading="lazy" alt="" data-fallback="${esc(r.category)}" src="/api/vehicles/${encodeURIComponent(v.id)}/recordings/${encodeURIComponent(r.id)}/thumbnail">`
      : esc(r.category);
    const range = r.start && r.end && r.end !== r.start ? ` – ${esc(clockText(r.end.slice(11)))}` : '';
    return `<article class="rec${f.selected.has(r.id) ? ' selected' : ''}" data-id="${esc(r.id)}">
      <div class="rec-top">
        <input type="checkbox" id="pick-${esc(r.id)}" data-kept aria-label="Select ${esc(r.start)}"${f.selected.has(r.id) ? ' checked' : ''}>
        <div class="thumb">${thumb}</div>
        <div class="rec-info"><span class="when">${esc(r.start ? clockText(r.start) : r.day)}${range}</span>
          <span class="meta"><span class="chip ${chip}">${esc(r.category)}</span>${placeText(r) ? `<span class="chip">${esc(placeText(r))}</span>` : ''}${r.can === true ? `<span class="chip can" title="${CAN_TAG_TITLE}">CAN</span>` : ''}${recEncodedChip(r)}<span>${plural(r.fileCount, 'file')}</span><span>${bytes(r.bytes)}</span>${r.eventAt ? `<span>event ${esc(r.eventAt.slice(11))}</span>` : ''}${r.cameras.length ? `<span>${plural(r.cameras.length, 'camera')}</span>` : ''}${r.protected ? '<span class="chip green">Protected</span>' : ''}</span>
          <span class="orig">Original capture: ${esc(r.startKey ? `${r.startKey.slice(0, 10)}T${r.startKey.slice(11).replace(/-/g, ':')}` : r.day)} · ${esc(r.folder)}</span></div>
        <div class="rec-actions">${r.clipCount === 0 ? '<span class="muted small">No camera clips</span>' : '<button class="btn" data-play>Play recording</button>'}<button class="btn" data-files>${f.expanded.has(r.id) ? 'Hide files' : 'Show files'}</button></div>
      </div>
      ${state.admin ? `<div class="rec-bottom"><button class="btn${r.protected ? ' green' : ''}" data-protect="${r.protected ? 'on' : 'off'}">${r.protected ? 'Protected · unprotect' : 'Protect recording'}</button>
        ${!r.protected ? '<button class="btn ghost" data-trash>Move to trash</button>' : ''}</div>` : ''}
      ${f.expanded.has(r.id) ? filesList(r.id) : ''}
    </article>`;
  }

  const ENCODED_CODECS = new Set(['h265', 'av1']);
  /** A clip's codec: blue when encoded, amber when still the original H.264. */
  function codecTag(f) {
    if (!('codec' in f)) return '<span></span>';
    if (!f.codec) return '<span class="ftag muted">checking</span>';
    const name = CODEC_NAMES[f.codec] || f.codec.toUpperCase();
    return ENCODED_CODECS.has(f.codec)
      ? `<span class="ftag enc">${esc(name)}</span>`
      : `<span class="ftag plain" title="Not encoded yet">${esc(name)}</span>`;
  }

  async function loadFiles(v, id) {
    const el = document.getElementById(`files-${id}`);
    if (!el) return;
    try {
      const d = await api(`/api/vehicles/${v.id}/recordings/${id}`);
      // (without the shared words: as the car wrote it)
      const reasonText = d.event ? await import('/web/eventWords.js').then((m) => m.reasonText, () => humanize) : humanize;
      const ev = d.event ? `<li class="files-event"><span>${esc([reasonText(d.event.reason), d.event.city, d.event.street].filter(Boolean).join(' · ') || 'Event')}</span><span></span><span></span></li>` : '';
      const clips = d.files.filter((f) => 'codec' in f);
      const plain = clips.filter((f) => f.codec && !ENCODED_CODECS.has(f.codec)).length;
      const draw = (onlyPlain) => {
        const shown = onlyPlain ? d.files.filter((f) => 'codec' in f && f.codec && !ENCODED_CODECS.has(f.codec)) : d.files;
        const head = plain
          ? `<li class="files-head"><span>${plural(plain, 'clip')} of ${clips.length} not encoded yet</span><label class="check small"><input type="checkbox" data-only-plain${onlyPlain ? ' checked' : ''}> Not encoded only</label></li>`
          : '';
        el.innerHTML = head + (onlyPlain ? '' : ev) + shown.map((f) => `<li><span title="${esc(f.rel)}">${esc(f.rel)}</span>${codecTag(f)}<span>${bytes(f.size)}</span><a href="/api/media?path=${encodeURIComponent(f.path)}" download>Download</a></li>`).join('');
        const box = el.querySelector('[data-only-plain]');
        if (box) box.onchange = () => draw(box.checked);
      };
      draw(false);
    } catch (err) {
      el.innerHTML = `<li><span>${esc(err.message)}</span></li>`;
    }
  }

  /** The recordings of these ids the Footage page has read, those of closed days too. */
  function knownRecs(f, ids) {
    const byId = new Map([...f.pickedRecs.values(), f.data?.recordings || []].flat().map((r) => [r.id, r]));
    return ids.map((id) => byId.get(id)).filter(Boolean);
  }

  async function protect(v, ids, on) {
    if (!ids.length) return;
    await api(`/api/vehicles/${v.id}/protect`, { body: { ids, protected: on } }).then((out) => {
      // (a closed day is not read again: what the page knows of it follows)
      const done = new Set(ids);
      for (const r of [...state.footage.pickedRecs.values()].flat()) if (done.has(r.id)) r.protected = on;
      // (missing: recordings that changed since the page was loaded, so their ids are gone)
      const gone = Number(out.missing) || 0;
      toast(`${on ? 'Protected: policies and Move to trash will skip it.' : 'Protection removed.'}${gone ? ` ${gone.toLocaleString()} changed since the page was loaded and ${gone === 1 ? 'stays as it was' : 'stay as they were'}: refresh and try again.` : ''}`, gone > 0);
    }, (err) => toast(err.message, true));
    render();
  }

  async function trash(v, ids) {
    const { id, name, base, active, here } = footageMove(v);
    if (!active() || !ids.length) return;
    const f = state.footage;
    const selected = [...f.selected];
    const currentSelection = () => active() && selected.length === f.selected.size && selected.every(rid => f.selected.has(rid));
    const picked = knownRecs(f, ids);
    if (picked.length !== ids.length) return toast('The recordings changed. Refresh Footage and try again.', true);
    const recs = picked.filter(r => !r.protected);
    if (!recs.length) return toast('All selected recordings are protected.');
    const moveIds = recs.map(r => r.id);
    const total = recs.reduce((n, r) => n + r.bytes, 0);
    let can, later;
    try {
      [can, later] = await Promise.all([
        footDays.previewMove(api, base, moveIds, currentSelection),
        import('/web/cleanupNotes.js').then((m) => ` ${m.SPACE_LATER}`, () => '')
      ]);
    } catch (err) {
      if (currentSelection()) toast(err.message, true);
      return;
    }
    if (!currentSelection()) return;
    const ok = await confirmDialog({
      title: `Move ${plural(moveIds.length, 'recording')} from ${name} to the Recycle Bin?`,
      body: `<p>${bytes(total)} moves to the Recycle Bin on the same share. You can restore it until it is deleted manually or by a cleanup rule.${later}</p>${recs.length < picked.length ? '<p>Protected recordings are skipped.</p>' : ''}${canWithHtml(can)}`,
      ok: 'Move to trash'
    });
    if (!ok || !currentSelection()) return;
    const withCan = can && !can.skip && withCanChecked();
    try {
      const out = await api(`${base}/trash`, { body: { ids: moveIds, ...(withCan ? { withCan: true } : {}) } });
      const canWhy = !out.can ? '' : out.can.skip ? ` Its CAN data was not deleted: ${out.can.skip}.` : ` ${plural(out.can.removed, 'CAN log')} deleted${out.can.pending ? ` (${out.can.pending} still arriving stay)` : ''}.`;
      const moved = out.moved.length;
      const items = out.items || out.itemIds || [];
      const canUndo = moved && items.length;
      const only = canUndo && out.can?.removed ? ' Undo brings back only the footage.' : '';
      const result = (await import('/web/binResults.js')).showMove(out);
      toast(`${result}${moved ? ` ${bytes(out.bytes)} moved to the Recycle Bin.${later}` : ''}${canWhy}${only}`,
        Boolean(out.stopped || out.partial?.length || (out.skipped.length && !moved)),
        canUndo ? { action: { label: 'Undo', run: () => undoTrash({ id }, recs, items) }, ms: footDays.UNDO_MS } : {});
      if (here()) moveIds.forEach((rid) => f.selected.delete(rid));
    } catch (err) {
      toast(err.message, true);
    }
    await loadVehicles().catch(() => {});
    if (here()) render();
  }

  /** Undo of that move: what was just moved goes back where it was (web/footageDays.js). */
  async function undoTrash(v, recs, items) {
    const back = await footDays.undoMove(v.id, recs, items, api);
    if (!back) return; // (signed out: the page goes to the sign-in)
    toast(back.text, !back.ok);
    await loadVehicles().catch(() => {});
    if (!['footage', 'bin'].includes(state.route)) return;
    if (occupied() || selecting(page)) held.page = true;
    else render();
  }

  async function play(v, id) {
    try {
      const d = await api(`/api/vehicles/${v.id}/recordings/${id}`);
      // events open their own folder; drives open the clip folder they are in, at
      // their day and first clip (that folder can hold every day there is)
      openStudio('viewer', { folder: d.folderPath, ...(!d.eventId && d.startKey ? { date: d.day, at: `${d.startKey}~0` } : {}) });
    } catch (err) {
      toast(err.message, true);
    }
  }

  // ---------- embedded Studio (Viewer / Encoder) ----------
  const frames = {};
  // The Encoder page's loading skeleton (index.html, the same as the page's
  // own): drawn behind its frame, so the tab shows it from the moment it
  // opens until the page has arrived and painted the same skeleton over it.
  const bootFrame = $('encoder-skeleton');
  const ENCODER_SKELETON = bootFrame?.innerHTML || '';
  // The Viewer shows the selected vehicle's footage (Studio's page); the
  // Encoder converts it (a page with only the converter: encoder.html).
  function studioUrl(kind, extra = {}) {
    const v = current();
    const q = new URLSearchParams({
      embed: kind,
      // (before the vehicles have loaded: the one picked last time)
      ...(v ? { root: v.studioRoot || v.root, vehicle: v.id } : state.vehicleId ? { vehicle: state.vehicleId } : {}),
      ...extra
    });
    return `/studio/${kind === 'encoder' ? 'encoder' : 'index'}.html?${q}`;
  }
  function openStudio(kind, extra = {}) {
    pendingFrame[kind] = studioUrl(kind, extra);
    if (location.hash === `#/${kind}`) render();
    else location.hash = `#/${kind}`;
  }
  const pendingFrame = {};
  /** Open the Encoder with this vehicle's footage folder as the source. */
  function reviewConversion(v) {
    const folder = v.studioRoot || v.root;
    const frame = frames.encoder?.querySelector('iframe');
    if (!frame) return openStudio('encoder', { source: folder });
    location.hash = '#/encoder';
    frame.contentWindow?.postMessage({ type: 'use-source', folder }, location.origin);
    return undefined;
  }
  function showFrame(kind) {
    // a tab opened for another vehicle than the selected one starts over
    const same = frames[kind] && frames[kind].dataset.vehicle === String(current()?.id || '');
    const url = pendingFrame[kind] || (same ? frames[kind].dataset.src : studioUrl(kind));
    delete pendingFrame[kind];
    if (!frames[kind] || frames[kind].dataset.src !== url) {
      frames[kind]?.remove();
      const wrap = document.createElement('div');
      wrap.className = 'frame-wrap';
      wrap.dataset.src = url;
      wrap.dataset.vehicle = String(current()?.id || '');
      wrap.innerHTML = `<iframe title="Sentry Studio ${kind}" src="${esc(url)}" allow="fullscreen; clipboard-write"></iframe>`;
      if (kind === 'encoder') {
        wrap.classList.add('frame-loading');
        wrap.insertAdjacentHTML('afterbegin', ENCODER_SKELETON);
        wrap.querySelector('iframe').addEventListener('load', () => {
          wrap.classList.remove('frame-loading');
          wrap.querySelector('.enc-skeleton')?.remove();
        }, { once: true });
      }
      $('frames').append(wrap);
      frames[kind] = wrap;
    }
    for (const [k, el] of Object.entries(frames)) {
      if (k !== kind) hideFrame(el);
      else if (el.hidden) {
        el.hidden = false;
        el.querySelector('iframe')?.contentWindow?.postMessage({ type: 'shown' }, location.origin);
      }
    }
    fitFrames();
  }
  // A Studio tab that is put away stops playing, so six videos don't keep
  // decoding in the background (battery on phones and tablets).
  function hideFrame(el) {
    if (!el.hidden) el.querySelector('iframe')?.contentWindow?.postMessage({ type: 'pause' }, location.origin);
    el.hidden = true;
  }

  // Studio's viewer needs about 900px; on narrower screens (phones) it is
  // drawn at that width and scaled down to fit, instead of overlapping itself.
  const VIEWER_MIN_WIDTH = 900;
  function fitFrames() {
    const wrap = frames.viewer;
    const iframe = wrap?.querySelector('iframe');
    if (!iframe || wrap.hidden) return;
    const width = wrap.clientWidth;
    if (width && width < VIEWER_MIN_WIDTH) {
      const s = width / VIEWER_MIN_WIDTH;
      Object.assign(iframe.style, { width: `${VIEWER_MIN_WIDTH}px`, height: `${wrap.clientHeight / s}px`, transform: `scale(${s})`, transformOrigin: '0 0' });
    } else {
      Object.assign(iframe.style, { width: '', height: '', transform: '', transformOrigin: '' });
    }
  }
  window.addEventListener('resize', () => fitFrames());
  pages.viewer = () => {
    page.innerHTML = '';
    // a link to a moment, as the other interfaces take it (the Nerd panel's
    // CAN search): #/viewer?day=YYYY-MM-DD&at=<clip>~<second>, or to an hour of
    // a day (Footage > By hour): &hour=HH, with &export=1 for the Export panel
    const q = new URLSearchParams(location.hash.split('?')[1] || '');
    if (q.get('day') || q.get('at')) {
      if (q.get('vehicle') && q.get('vehicle') !== state.vehicleId && state.vehicles.some((v) => v.id === q.get('vehicle'))) {
        state.vehicleId = q.get('vehicle');
        store.set('vehicle', state.vehicleId);
        // as every other switch of car: the other car's page and selection go
        state.footage.offset = 0;
        state.footage.selected.clear();
      }
      const url = studioUrl('viewer', { ...(q.get('day') ? { date: q.get('day') } : {}), ...Object.fromEntries(['at', 'hour', 'export'].filter((k) => q.get(k)).map((k) => [k, q.get(k)])) });
      if (frames.viewer?.dataset.src === url) { frames.viewer.remove(); delete frames.viewer; } // the same moment again: seek again
      pendingFrame.viewer = url;
      history.replaceState(null, '', '#/viewer');
    }
    showFrame('viewer');
  };
  let vehicleEncoding = null; // the Encoding per vehicle view (vehicleEncoding.js)
  pages.encoder = async () => {
    const visit = renderSeq;
    for (const frame of Object.values(frames)) hideFrame(frame);
    page.innerHTML = '<p role="status">Loading Encoder…</p>';
    const me = await api('/api/auth/me');
    if (visit !== renderSeq) return;
    if (me.role !== 'admin') {
      page.innerHTML = '<section class="card"><h2>Encoder setup is for administrators.</h2><a href="#/viewer">Open Viewer</a></section>';
      return;
    }
    page.innerHTML = '';
    showFrame('encoder');
  };
  // Policies > Per car (Encoding per vehicle): what each vehicle converts with
  async function perCar(top) {
    for (const el of Object.values(frames)) hideFrame(el);
    if (!state.admin) {
      page.innerHTML = top + '<section class="card"><h2>Encoder setup is for administrators.</h2><a href="#/viewer">Open Viewer</a></section>';
      return;
    }
    page.innerHTML = `${top}<div id="vehicle-encoding"></div>`;
    if (!window.SentryVehicleEncoding) {
      await new Promise((resolve, reject) => {
        const script = document.createElement('script');
        script.src = '/web/vehicleEncoding.js';
        script.onload = resolve;
        script.onerror = () => reject(new Error('Can’t load the vehicle settings.'));
        document.head.append(script);
      });
    }
    if (!$('vehicle-encoding')) return; // the user moved on while it loaded
    const edit = new URLSearchParams(location.hash.split('?')[1] || '').get('edit');
    vehicleEncoding = window.SentryVehicleEncoding.mount($('vehicle-encoding'), {
      classes: { card: 'card', btn: 'btn', primary: 'btn solid', input: 'input', field: 'field', check: 'check', muted: 'muted' },
      toast, encoderHref: '#/encoder', edit, h24: () => clockPref.h24,
      confirm: (text, { title = 'Replace originals?', ok = 'Replace originals' } = {}) => confirmDialog({ title, body: `<p>${esc(text)}</p>`, ok, danger: true })
    });
    await vehicleEncoding.ready;
  }
  window.addEventListener('message', (e) => {
    if (e.origin !== location.origin || e.data?.source !== 'sentry-studio') return;
    if (e.data.type === 'showInFolder') {
      state.footage.category = 'all';
      location.hash = '#/footage';
    }
    // the Viewer's vehicle picker
    if (e.data.type === 'select-vehicle' && state.vehicles.some((v) => v.id === e.data.id)) {
      state.vehicleId = e.data.id;
      store.set('vehicle', state.vehicleId);
      state.footage.offset = 0;
      state.footage.selected.clear();
      openStudio('viewer');
    }
  });

  // Policies | Per car (web/subTabs.js): #/policies/<tab>, #/policies the one used last
  const POLICY_TABS = [['retention', 'Policies'], ['per-car', 'Per car']];
  let policiesTab = 'retention';
  // something was typed in the policy's form and is not saved: a live update does not redraw it
  let policyTyped = false;
  function policyEdited() { return state.route === 'policies' && policiesTab === 'retention' && policyTyped; }
  pages.policies = async (sub) => {
    const seq = renderSeq;
    const { policyResult } = await import('/web/binResults.js');
    const [{ pickSubTab, subTabsHtml }, { makeFormReadOnly }] = await Promise.all([import('/web/subTabs.js'), import('/web/readOnlyForm.js')]);
    if (seq !== renderSeq) return;
    policiesTab = pickSubTab('sentry-policies-tab', POLICY_TABS.map(([k]) => k), sub);
    const bar = subTabsHtml(POLICY_TABS, policiesTab, { href: (k) => `#/policies/${k}`, label: 'Policies sections', cls: 'pills', item: 'pill', on: 'active' });
    if (policiesTab === 'per-car') {
      document.title = 'Per car · Policies · Sentry Manager';
      return perCar(head('Your archive workspace', 'Policies') + bar);
    }
    const v = current();
    let html = head('Your archive workspace', 'Policies') + bar + pills();
    if (!v) {
      page.innerHTML = `${html}<div class="empty">Add a vehicle in Settings first.</div>`;
      return;
    }
    const [{ policy, preview }, { firstRunText, nextRunWords }] = await Promise.all([api(`/api/vehicles/${v.id}/policy`), import('/web/cleanupNotes.js')]);
    if (seq !== renderSeq) return; // the user moved on while this loaded
    const next = nextRunWords(policy, 'With these settings, the next run moves');
    html += `<div class="card"><h2>Retention for ${esc(v.name)}</h2>
      <p>Recordings older than the number of days below are moved to the Recycle Bin once a day. Protected recordings are always skipped, and nothing is deleted for good unless you set the Recycle Bin to empty itself after some days. Leave a field empty to keep that category forever.</p>
      <form id="pol" style="margin-top:22px">
        <label class="check" style="margin-bottom:18px"><input type="checkbox" name="enabled"${policy.enabled ? ' checked' : ''}> Run this policy every day</label>
        <div class="keep">${['Recent', 'Sentry', 'Saved', 'Other'].map((c) => `<label class="field">Keep ${c} clips (days)<input class="input" type="number" min="1" max="3650" name="keep-${c}" value="${policy.keepDays[c] ?? ''}" placeholder="forever"></label>`).join('')}</div>
        <div class="form" style="margin-top:16px"><label class="field">Run at (server time)<input class="input" type="time" name="runAt" value="${esc(policy.runAt)}"></label>
          <label class="field">Empty the Recycle Bin after (days)<input class="input" type="number" min="1" max="365" name="binDays" value="${policy.binDays ?? ''}" placeholder="never: you empty it"></label>
          <label class="field">Keep the footage under (GB)<input class="input" type="number" min="1" step="any" name="maxGB" value="${policy.maxGB ?? ''}" placeholder="no limit"></label>
          <p class="muted small full" data-server-clock hidden></p></div>
        <div class="note${preview.recordings && !next.off ? ' amber' : ''}">${preview.recordings ? `${next.text} ${plural(preview.recordings, 'recording')} (${bytes(preview.bytes)}) to the Recycle Bin.` : preview.known === false ? `The footage could not be read yet, so what would move is not known.${preview.reason ? ` ${esc(preview.reason)}` : ''}` : 'With these settings, nothing would be moved right now.'}
          ${policy.lastTryAt && policy.lastResult?.error ? `<br>The last try, ${when(policy.lastTryAt)}, did not run: ${esc(policy.lastResult.error)}` : policy.lastRunAt ? `<br>Last run ${when(policy.lastRunAt)}: ${policy.lastResult?.error ? esc(policy.lastResult.error) : `${policy.lastResult?.moved ?? 0} moved, ${policy.lastResult?.skipped ?? 0} skipped`}.${policy.lastResult?.binWaits ? ' Old items in the Recycle Bin wait: the server was off for days or its date jumped, so they are deleted once it has run for a day.' : ''}` : policy.lastResult?.error ? `<br>The last try did not run: ${esc(policy.lastResult.error)}` : firstRunText(policy) ? `<br>${esc(firstRunText(policy))}` : ''}</div>
        <div class="form-actions"><button class="btn" type="button" id="pol-run">Run now</button><button class="btn solid" type="submit">Save policy</button></div>
      </form></div>`;
    page.innerHTML = html;
    // (which clock "server time" is, and what it says now)
    import('/web/serverClock.js').then((m) => m.fillServerClock(page, { h24: () => clockPref.h24 })).catch(() => {});
    policyTyped = false;
    const form = $('pol');
    if (!state.admin) {
      makeFormReadOnly(form);
      return;
    }
    let policyRequest = 0;
    form.oninput = form.onchange = () => { policyTyped = true; policyRequest++; };
    const read = () => {
      const fd = new FormData(form);
      return { enabled: fd.get('enabled') === 'on', runAt: fd.get('runAt'), keepDays: Object.fromEntries(['Recent', 'Sentry', 'Saved', 'Other'].map((c) => [c, fd.get(`keep-${c}`) || null])), binDays: fd.get('binDays') || null, maxGB: fd.get('maxGB') || null };
    };
    // only what was changed here is sent: a change made on another device meanwhile is never undone
    const loaded = read();
    const changes = () => {
      const now = read();
      const out = Object.fromEntries(['enabled', 'runAt', 'binDays', 'maxGB'].filter((k) => now[k] !== loaded[k]).map((k) => [k, now[k]]));
      const kept = Object.entries(now.keepDays).filter(([c, n]) => n !== loaded.keepDays[c]);
      if (kept.length) out.keepDays = Object.fromEntries(kept);
      return out;
    };
    form.onsubmit = async (e) => {
      e.preventDefault();
      policyRequest++;
      try {
        await api(`/api/vehicles/${v.id}/policy`, { method: 'PUT', body: changes() });
        toast('Policy saved.');
        render();
      } catch (err) {
        toast(err.message, true);
      }
    };
    $('pol-run').onclick = async () => {
      const { id, name } = v;
      const request = ++policyRequest;
      const stillCurrent = () => request === policyRequest && seq === renderSeq && state.admin
        && state.route === 'policies' && policiesTab === 'retention' && current()?.id === id;
      if (!stillCurrent()) return;
      const base = `/api/vehicles/${encodeURIComponent(id)}/policy`;
      let saved = false;
      try {
        // (counted for the form as it is; nothing is saved before the yes)
        const body = changes();
        const p = await api(`${base}/preview`, { body, previewWhile: stillCurrent });
        if (!stillCurrent()) return;
        // (a run with nothing to move still empties the Recycle Bin of old items, when set to)
        const n = p.preview.recordings;
        const bin = Number(p.policy.binDays) || 0;
        if (p.preview.known === false) return toast('The footage could not be read yet, so nothing can be moved.', true);
        if (!n && !bin) return toast('Nothing to move right now.');
        const { emptyLine, ranText } = await import('/web/cleanupNotes.js');
        if (!stillCurrent()) return;
        if (!(await confirmDialog({ title: `${name} · Run the policy now?`, body: `${n ? `<p>${plural(n, 'recording')} (${bytes(p.preview.bytes)}) will move to the Recycle Bin. You can restore them from there.</p>` : ''}${emptyLine(bin)}<p>What you changed on the page is saved too.</p>`, ok: 'Run now', danger: bin > 0 }))) return;
        if (!stillCurrent()) return;
        const { policy: written } = await api(base, { method: 'PUT', body, stillCurrent });
        saved = true;
        if (!stillCurrent()) return toast(`Policy saved for ${name}. It was not run.`);
        // Saving increments the revision. Keep the rule from the question so an
        // edit made elsewhere before the PUT cannot silently change what runs.
        p.policy = { ...p.policy, revision: written.revision };
        const out = await api(`${base}/run`, { body: { expect: p.policy }, stillCurrent });
        toast(out.lastResult ? policyResult(out.lastResult, bytes) : ranText(out.moved.length, bin, out.binWaits, out),
          Boolean(out.binFailed || out.lastResult?.failedDeletes || out.lastResult?.error));
        if (stillCurrent()) render();
      } catch (err) {
        if (stillCurrent() || saved) toast(err.message, true);
        if (saved && stillCurrent()) render(); // (saved but not run: the form as the policy is now)
      }
    };
  };

  pages.jobs = async () => {
    const seq = renderSeq;
    const v = current();
    const { jobs } = await api(`/api/jobs${v ? `?vehicle=${encodeURIComponent(v.id)}` : ''}`);
    if (seq !== renderSeq) return; // another page or vehicle was opened meanwhile
    // a finished export's video, while it is still on the server
    let downloads = {};
    if (jobs.some((j) => j.type === 'export' && j.status === 'done')) {
      try { downloads = await (await import('/web/exportPanel.js')).jobDownloads(jobs, 'btn sm'); } catch { /* the list shows without them */ }
      if (seq !== renderSeq) return;
    }
    const running = jobs.filter((j) => j.status === 'running').length;
    setBadge('badge-jobs', running ? String(running) : '', 'busy');
    // (cancelled and interrupted: grey)
    const chip = (s) => `<span class="chip ${s === 'done' ? 'green' : s === 'failed' ? 'red' : s === 'running' ? 'amber' : ''}">${esc(s)}</span>`;
    // conversions the server measured: energy, average power and (with a price) cost
    const withEnergy = jobs.some((j) => fin(j.energy?.wh));
    const energy = (e) => (fin(e?.wh) ? `${energyText(e.wh)}${fin(e.avgW) ? ` · avg ${watts(e.avgW)}` : ''}${fin(e.cost) ? ` · ${money(e.cost, state.power?.currency)}` : ''}` : '');
    // Clear jobs takes the finished ones off the list (the server decides which)
    const finished = jobs.some((j) => j.status !== 'running');
    const clear = `<button class="btn" id="jobs-clear" type="button"${finished ? '' : ' disabled title="No finished jobs to clear"'}>Clear jobs</button>`;
    page.innerHTML = head('Your archive workspace', 'Jobs', clear) + pills() + `<div class="card">
      ${jobs.length ? `<table class="table"><thead><tr><th>Job</th><th>Status</th><th>Details</th><th>Started</th><th>Took</th>${withEnergy ? '<th>Energy</th>' : ''}</tr></thead><tbody>
        ${jobs.map((j) => `<tr><td><b>${esc(j.title)}</b><br><span class="muted small">${esc(j.type)}</span></td><td>${chip(j.status)}</td><td class="small">${esc(j.detail || '')}${downloads[j.id] ? `<div>${downloads[j.id]}</div>` : ''}</td><td class="small">${when(j.startedAt)}</td>
          <td class="small mono">${j.status === 'interrupted' ? '—' : j.finishedAt ? took(j.tookMs ?? j.finishedAt - j.startedAt) : '…'}</td>${withEnergy ? `<td class="small mono energy">${esc(energy(j.energy))}</td>` : ''}</tr>`).join('')}</tbody></table>`
        : '<p>No jobs yet. Scans, conversions, Recycle Bin actions and policy runs show up here.</p>'}</div>`;
    $('jobs-clear').onclick = () => clearJobs(v);
  };

  // Jobs > Clear jobs: the finished jobs (done, failed, cancelled,
  // interrupted) of the vehicle shown leave the list, after a confirmation
  // with how many; running, waiting and paused ones stay. Nothing else
  // changes (footage, converted files, what a paused conversion needs).
  async function clearJobs(v) {
    const seq = renderSeq;
    const active = () => seq === renderSeq && current()?.id === v?.id;
    const body = { vehicle: v?.id || null };
    let preview;
    try {
      preview = await api('/api/jobs/clear', { body: { ...body, preview: true }, previewWhile: active });
    } catch (err) {
      toast(err.message, true);
      return;
    }
    if (!preview.jobs) {
      toast('Nothing to clear: running, waiting and paused jobs stay on the list.');
      return;
    }
    const ok = await confirmDialog({
      title: 'Clear finished jobs?',
      body: `<p>${plural(preview.jobs, 'finished job')} (done, failed, cancelled or interrupted)${v && state.vehicles.length > 1 ? ` of ${esc(v.name)}` : ''} leave${preview.jobs === 1 ? 's' : ''} the list. Running, waiting and paused jobs stay.</p>
        <p>Only the list is cleared: footage, converted files and what the Encoder needs to resume a conversion are not touched. New jobs show up as before.</p>`,
      ok: 'Clear jobs'
    });
    if (!ok) return;
    try {
      const out = await api('/api/jobs/clear', { body: { ...body, confirm: true } });
      toast(`Cleared ${plural(out.cleared, 'finished job')}.`);
    } catch (err) {
      toast(err.message, true);
    }
    render();
  }

  // the items ticked in the Recycle Bin, kept while the list is drawn again
  const binPicked = new Set();
  /** Puts these items back, one after another; the lists are read and the page is drawn once, at the end. */
  async function restoreItems(ids) {
    if (held.bin || !ids.length) return;
    held.bin = true;
    showBinPicked();
    const { restoreItem, restoreResult } = await import('/web/binResults.js');
    const receipts = [];
    const n = { restored: 0, conflicts: 0, missing: 0, failed: 0, refused: 0 };
    let error = '';
    let refusal = '';
    let safe = false;
    for (const id of ids) {
      // (each on its own: one refused does not stop the rest)
      try {
        const out = await restoreItem(api, id, { single: ids.length === 1 });
        receipts.push(out);
        for (const k of ['restored', 'conflicts', 'missing', 'failed']) n[k] += Number(out[k]) || 0;
        if (out.failed) error ||= out.error || '';
        safe ||= Boolean(out.protected);
      } catch (err) {
        n.refused++;
        refusal ||= err.message;
        if (err.message === 'Signed out') break; // (the page goes to the sign-in)
      }
    }
    held.bin = false;
    if (n.refused && ids.length === 1) toast(refusal, true);
    else if (receipts.some((r) => r.remaining != null)) {
      const outcome = restoreResult(receipts);
      const refused = n.refused ? ` ${plural(n.refused, 'item')} could not be restored: ${refusal}` : '';
      toast(outcome.text + refused, outcome.bad || Boolean(n.refused));
    } else {
      const why = [n.conflicts ? `${n.conflicts} could not be (a file with that name exists)` : '', n.missing ? `${n.missing} not found in the Recycle Bin` : '', n.failed ? `${n.failed} could not be moved back: ${error || 'unknown error'}` : '',
        n.refused ? `${plural(n.refused, 'item')} could not be restored: ${refusal.replace(/\.$/, '')}` : ''].filter(Boolean).join('; ');
      toast(`${why ? `Restored ${n.restored} file(s); ${why}.` : ids.length > 1 ? `Restored ${plural(ids.length, 'item')}.` : 'Restored.'}${safe ? ' What came back is protected now, so cleanup leaves it alone.' : ''}`, Boolean(why));
    }
    await loadVehicles().catch(() => {});
    if (state.route === 'bin') render();
    else catchUp(); // (another page was opened meanwhile: what changed there)
  }
  /** The ticks, the count and the buttons, as they are now (nothing is asked of the server for it). */
  function showBinPicked() {
    const all = $('bin-all');
    if (!all) return;
    const boxes = [...page.querySelectorAll('[data-item] input[type=checkbox]')];
    for (const b of boxes) b.checked = binPicked.has(b.closest('[data-item]').dataset.item);
    const n = binPicked.size;
    all.checked = n > 0 && n === boxes.length;
    all.indeterminate = n > 0 && n < boxes.length;
    $('bin-bar').className = `bin-bar${n ? ' picked' : ''}`;
    $('bin-restore').textContent = held.bin ? 'Restoring…' : n ? `Restore ${n} selected` : 'Restore selected';
    $('bin-restore').disabled = held.bin || !n;
    for (const b of page.querySelectorAll('[data-restore], [data-delete], #bin-empty')) b.disabled = held.bin;
  }

  pages.bin = async () => {
    const seq = renderSeq;
    const { describeRows, deleteVerification, readOnlyBin, emptyResult } = await import('/web/binResults.js');
    const v = current();
    // (brief: how many files each item has, not all their names)
    const [{ items }, note, days] = await Promise.all([
      api(`/api/bin?brief=1${v ? `&vehicle=${encodeURIComponent(v.id)}` : ''}`).then((list) => {
        // Held items need their per-file locations and recovery instructions.
        if (!list.items.some((i) => i.held !== false && !i.files)) return list;
        return api(`/api/bin${v ? `?vehicle=${encodeURIComponent(v.id)}` : ''}`);
      }),
      import('/web/cleanupNotes.js').then((m) => m.readBinNote(v ? [v] : [], api)),
      import('/web/footageDays.js')
    ]);
    if (seq !== renderSeq) return; // another page or vehicle was opened meanwhile
    const total = items.reduce((n, i) => n + i.bytes, 0);
    const there = new Set(items.map((i) => i.id));
    for (const id of binPicked) if (!there.has(id)) binPicked.delete(id);
    page.innerHTML = head('Your archive workspace', 'Recycle Bin', items.length ? '<button class="btn danger" id="bin-empty">Empty Recycle Bin</button>' : '') + pills() + `
      <div class="note ${note.auto ? 'amber' : 'green'}" style="margin:0 0 20px">${esc(note.text)}</div>
      <div class="card">${items.length ? `<p class="muted" style="margin-bottom:12px">${plural(items.length, 'item')} · ${bytes(total)}</p>
        <div class="bin-bar" id="bin-bar"><label class="check"><input type="checkbox" id="bin-all" data-kept> Select all</label><button class="btn" id="bin-restore" type="button" disabled>Restore selected</button></div>
        <table class="table"><thead><tr><th>Recording</th><th>Size</th><th>Moved</th><th>Why</th><th></th></tr></thead><tbody>
        ${items.map((i) => `<tr data-item="${esc(i.id)}"><td><label class="bin-pick"><input type="checkbox" id="bin-pick-${esc(i.id)}" data-kept><span><b>${esc(i.label)}</b><br><span class="muted small">${plural(i.fileCount ?? i.files?.length ?? 0, 'file')}${i.conflict ?? (i.files || []).some((f) => f.conflict) ? ' · some files could not be restored (name taken)' : ''}</span></span></label></td>
          <td class="mono small">${bytes(i.bytes)}</td><td class="small">${esc(days.movedWhen(i, when))}</td><td class="small">${i.reason === 'policy' ? 'Policy' : 'You'}</td>
          <td class="actions"><button class="btn sm" data-restore>Restore</button><button class="btn sm danger" data-delete>Delete forever</button></td></tr>`).join('')}</tbody></table>`
        : '<p>The Recycle Bin is empty.</p>'}</div>`;
    describeRows(page, items);
    if (!state.admin) {
      readOnlyBin(page);
      $('bin-bar')?.remove();
      return;
    }
    showBinPicked();
    if ($('bin-all')) {
      $('bin-all').onchange = (e) => {
        if (e.target.checked) for (const i of items) binPicked.add(i.id);
        else binPicked.clear();
        showBinPicked();
      };
      $('bin-restore').onclick = () => restoreItems([...binPicked]);
    }
    page.querySelectorAll('[data-item]').forEach((row) => {
      const id = row.dataset.item;
      const item = items.find((i) => i.id === id);
      row.querySelector('input[type=checkbox]').onchange = (e) => {
        if (e.target.checked) binPicked.add(id); else binPicked.delete(id);
        showBinPicked();
      };
      row.querySelector('[data-restore]').onclick = () => restoreItems([id]);
      row.querySelector('[data-delete]').onclick = async () => {
        if (!(await confirmDialog({ title: 'Delete forever?', body: `<p><b>${esc(item.label)}</b> (${bytes(item.bytes)}) will be permanently deleted from the share. This cannot be undone.</p>`, ok: 'Delete forever', danger: true }))) return;
        try {
          const result = await api(`/api/bin/${encodeURIComponent(id)}/delete`, { body: { confirm: true } });
          toast('Deleted.' + deleteVerification([result]));
        } catch (err) {
          if (!days.filesElsewhere(err)) toast(err.message, true);
          else await days.offTheList(id, esc(item.label), api, confirmDialog).then((off) => off && toast('Removed from the list.'), (e) => toast(e.message, true));
        }
        await loadVehicles().catch(() => {});
        render();
      };
    });
    if ($('bin-empty')) {
      $('bin-empty').onclick = async () => {
        // only what the question counts: what arrives while it is open stays in the bin
        const ids = items.map((i) => i.id);
        if (!(await confirmDialog({ title: 'Empty the Recycle Bin?', body: `<p>${plural(items.length, 'item')} (${bytes(total)}) of ${esc(v ? v.name : 'all vehicles')} will be permanently deleted. This cannot be undone.</p>`, ok: 'Empty Recycle Bin', danger: true }))) return;
        try {
          const out = await api('/api/bin/empty', { body: { confirm: true, vehicle: v?.id || null, ids } });
          toast(emptyResult(out, bytes), out.failed > 0);
        } catch (err) {
          toast(err.message, true);
        }
        await loadVehicles().catch(() => {});
        render();
      };
    }
  };

  // Nodes: other servers running Sentry Manager encode clips for this one
  // (server/nodes.js), and this one can encode for another (server/nodeWorker.js).
  // Clips go over HTTPS to the paired certificate only; nodes never get share
  // passwords and never touch footage.
  pages.nodes = async () => {
    const seq = renderSeq;
    const [{ nodes, worker }, { vehicles: cars = [] }] = await Promise.all([api('/api/nodes'), api('/api/vehicles').catch(() => ({ vehicles: [] }))]);
    const benches = Object.fromEntries(await Promise.all(nodes.map(async (n) => [n.id, (await api(`/api/nodes/${encodeURIComponent(n.id)}/benchmark`).catch(() => ({}))).benchmark || null])));
    if (seq !== renderSeq) return;
    const benchRunning = Object.values(benches).some((b) => b?.state === 'running');
    const benchPanel = (n) => {
      const b = benches[n.id];
      if (!b) return '';
      const codec = b.codec === 'av1' ? 'AV1' : 'H.265';
      // (a node that lists its GPUs is measured on its default one: its first GPU, else its CPU)
      const on = n.defaultDeviceName ? ` on ${esc(n.defaultDeviceName)}` : '';
      const rows = b.results.map((r) => `<tr${r.level === b.suggested ? ' class="is-best"' : ''}><td>${r.level} at once</td><td>${r.failed ? `${r.failed} failed` : `${r.clipsPerMinute} clips/min`}</td><td class="muted small">${r.clips} clips in ${r.seconds} s</td></tr>`).join('');
      return `<tr class="node-bench-row"><td colspan="5"><div class="node-bench">
        <div><b>Benchmark, ${codec}${on}</b> <span class="muted small">${b.state === 'running' ? esc(b.phase || 'Running') + '…' : b.state === 'failed' ? `failed: ${esc(b.error || '')}` : b.state === 'cancelled' ? 'cancelled' : `done${b.samples ? ` · ${plural(b.samples, 'sample clip')} from your footage, only read${b.converted ? ' (already converted ones: no originals are left)' : ''}` : ''}`}</span></div>
        ${rows ? `<table class="table" style="margin-top:8px"><tbody>${rows}</tbody></table>` : ''}
        <div class="form-actions" style="margin-top:8px">
          ${b.state === 'running' ? `<button class="btn sm" data-bench-cancel="${esc(n.id)}">Cancel</button>`
            : `${b.suggested ? `<button class="btn sm solid" data-bench-use="${esc(n.id)}" data-level="${b.suggested}">Use ${b.suggested} at once${on}</button>` : ''}<button class="btn sm" data-bench-start="${esc(n.id)}" data-codec="${esc(b.codec)}">Run again</button>`}
        </div></div></td></tr>`;
    };
    // the vehicles a node converts for first, in order (automatic conversion)
    const carName = (id) => cars.find((v) => v.id === id)?.name || id;
    const carsPanel = (n) => {
      if (!cars.length) return '';
      const list = n.cars || [];
      const left = cars.filter((v) => !list.includes(v.id));
      const items = list.map((id, i) => `<li><span class="node-car-rank">${i + 1}</span>${esc(carName(id))}${i > 0 ? `<button class="btn sm ghost" data-car-up="${esc(n.id)}" data-car="${esc(id)}" aria-label="Move ${esc(carName(id))} up">↑</button>` : ''}<button class="btn sm ghost" data-car-remove="${esc(n.id)}" data-car="${esc(id)}" aria-label="Remove ${esc(carName(id))}">✕</button></li>`).join('');
      return `<tr class="node-bench-row"><td colspan="5"><div class="node-cars">
        <b>Vehicles first</b> <span class="muted small">${list.length ? 'Automatic conversion sends this node these vehicles\' new clips first, in this order; with none waiting, it helps the others.' : 'None: it helps whichever vehicle is converting.'}</span>
        ${items ? `<ol class="node-car-list">${items}</ol>` : ''}
        ${left.length ? `<select class="input node-car-add" data-car-add="${esc(n.id)}" aria-label="Add a vehicle for ${esc(n.name)}"><option value="">Add a vehicle…</option>${left.map((v) => `<option value="${esc(v.id)}">${esc(v.name)}</option>`).join('')}</select>` : ''}
      </div></td></tr>`;
    };
    // a node of your own: its encodes skip the picture check (faster, less safe)
    const trustPanel = (n) => `<tr class="node-bench-row"><td colspan="5"><label class="check node-trust">
        <input type="checkbox" data-node-trust="${esc(n.id)}"${n.trusted ? ' checked' : ''}>
        <span><b>Trusted</b> <span class="muted small">${n.trusted
          ? 'Its encodes replace originals without the picture check (streams, length, frames and telemetry are still verified). Turn off if anyone else could change this computer.'
          : 'Its encodes get the picture check here: a few random stretches of each clip compared with the original. Trust only a computer of your own: it skips that check.'}</span></span>
      </label></td></tr>`;
    const encodersText = (e) => [['H.265', e?.h265], ['AV1', e?.av1]].filter(([, v]) => v).map(([k, v]) => `${k}: ${esc(v)}`).join(' · ') || '—';
    // a node that lists its GPUs and CPU: each with its encoders
    const nodeEncoders = (n) => (Array.isArray(n.devices) && n.devices.length
      ? n.devices.map((d) => `<span class="words"><b>${esc(d.name)}</b><br><span class="muted">${encodersText(d.encoders)}</span></span>`).join('<br>')
      : encodersText(n.encoders));
    const nodeRows = nodes.map((n) => `<tr>
        <td class="words"><b>${esc(n.name)}</b><br><span class="muted small mono">${esc(n.address)}</span></td>
        <td>${n.online ? '<span class="chip green"><span class="dot ok"></span>Online</span>' : `<span class="chip red"><span class="dot bad"></span>Offline</span><br><span class="muted small words">${esc(n.error || '')}</span>`}</td>
        <td class="small">${nodeEncoders(n)}</td>
        <td class="small">${n.online && n.slots ? (n.encoding === null ? `${n.busy ?? 0} of ${n.slots} busy` : `${n.encoding} of ${n.slots} converting${n.busy > n.encoding ? ` · ${n.busy - n.encoding} waiting` : ''}`) : '—'}</td>
        <td class="actions">${n.online && !benches[n.id] ? `<button class="btn sm" data-bench-start="${esc(n.id)}" data-codec="h265"${benchRunning ? ' disabled' : ''}>Benchmark</button>${n.encoders?.av1 ? `<button class="btn sm" data-bench-start="${esc(n.id)}" data-codec="av1"${benchRunning ? ' disabled' : ''}>Benchmark AV1</button>` : ''}` : ''}<button class="btn sm" data-rename-node="${esc(n.id)}">Rename</button><button class="btn sm" data-address-node="${esc(n.id)}">Change address</button><button class="btn sm" data-remove-node="${esc(n.id)}">Remove</button></td></tr>${carsPanel(n)}${trustPanel(n)}${benchPanel(n)}`).join('');
    const pairing = worker.pairing;
    const mins = pairing ? Math.max(1, Math.round((pairing.expiresAt - Date.now()) / 60000)) : 0;
    const mainRows = worker.mains.map((m) => `<tr>
        <td class="words"><b>${esc(m.name)}</b><br><span class="muted small mono">${esc(m.address || '')}</span></td>
        <td class="small">Paired ${when(m.pairedAt)}${m.lastSeenAt ? `<br><span class="muted">last seen ${when(m.lastSeenAt)}</span>` : ''}</td>
        <td class="actions"><button class="btn sm" data-revoke-main="${esc(m.id)}">Revoke</button></td></tr>`).join('');

    document.title = 'Nodes · Settings · Sentry Manager';
    page.innerHTML = head('Your archive workspace', 'Settings') + settingsBar('nodes') + `
      <div class="card"><h2>Nodes this server uses</h2>
        <p class="muted" style="margin-top:6px">Other servers running Sentry Manager can encode clips for this one. This server reads each clip, sends it to the node over HTTPS and checks the encoded file before it saves anything, as with its own GPUs. Nodes never get your share passwords and never touch the footage.</p>
        ${nodes.length ? `<table class="table" style="margin-top:14px"><thead><tr><th>Node</th><th>Status</th><th>Encoders</th><th>Clips</th><th></th></tr></thead><tbody>${nodeRows}</tbody></table>
          <p class="muted small" style="margin-top:10px">Each node is a group under <a href="#/encoder">Encoder</a> → Parallel conversions: open it to pick which of its GPUs (and its CPU) convert, and how many clips each converts at once.</p>` : '<p style="margin-top:12px">No nodes yet.</p>'}
        <form id="node-add" class="form" style="margin-top:18px">
          <label class="field">Node address<input class="input" name="address" placeholder="192.168.1.30 or nas.local:9000" autocomplete="off" required></label>
          <label class="field">Pairing code<input class="input mono" name="code" placeholder="ABCD-EFGH-JKLM" autocomplete="off" required></label>
          <div class="full form-actions" style="margin-top:0"><button class="btn solid" type="submit">${icon('plus')} Add node</button></div>
        </form>
        <p class="muted small">On the other server, open Settings → Nodes → Let another server use this one → Show pairing code.</p>
      </div>

      <div class="card" style="margin-top:20px"><h2>Let another server use this one</h2>
        ${worker.available ? `
        <p class="muted" style="margin-top:6px">Pair a main server here and it sends this server clips to encode, then takes the encoded files back. It can’t do anything else here: no footage, settings or passwords.</p>
        <div class="form" style="margin-top:14px">
          <label class="check"><input type="checkbox" id="worker-on"${worker.enabled ? ' checked' : ''}> Encode for paired main servers</label>
        </div>
        <p class="muted small" style="margin-top:8px">The main server picks which of this server's GPUs (and its CPU) encode, and how many clips each converts at once, in its own Encoder.</p>
        ${pairing ? `<div class="note green pair-code" style="margin-top:14px">
            <div class="muted small">Pairing code (one use, ${plural(mins, 'minute')} left)</div>
            <div class="mono pair-code-value">${esc(pairing.code)}</div>
            <div class="small">On the main server: Settings → Nodes → Add node, with this server's address <b class="mono">${esc(location.hostname)}${location.port && location.port !== '9000' ? `:${esc(location.port)}` : ''}</b> and the code.</div>
            <button class="btn sm" id="pair-cancel" style="margin-top:10px">Cancel</button></div>`
          : '<div class="form-actions" style="margin-top:14px"><button class="btn" id="pair-start">Show pairing code</button></div>'}
        ${worker.mains.length ? `<table class="table" style="margin-top:16px"><thead><tr><th>Main server</th><th>Paired</th><th></th></tr></thead><tbody>${mainRows}</tbody></table>` : ''}
        ` : '<p class="muted" style="margin-top:6px">This server runs without its own HTTPS (TLS_MODE=off), so it cannot be a node: a main server must be able to check its certificate.</p>'}
      </div>`;

    $('node-add').onsubmit = async (e) => {
      e.preventDefault();
      const f = new FormData(e.target);
      const btn = e.target.querySelector('button[type=submit]');
      btn.disabled = true;
      try {
        await api('/api/nodes', { body: { address: f.get('address'), code: f.get('code') } });
        toast('Node paired. Set its clips under Encoder → Parallel conversions.');
        render();
      } catch (err) {
        toast(err.message, true);
        btn.disabled = false;
      }
    };
    page.querySelectorAll('[data-bench-start]').forEach((b) => {
      b.onclick = async () => {
        b.disabled = true;
        try {
          await api(`/api/nodes/${encodeURIComponent(b.dataset.benchStart)}/benchmark`, { body: { codec: b.dataset.codec } });
        } catch (err) { toast(err.message, true); }
        render();
      };
    });
    page.querySelectorAll('[data-bench-cancel]').forEach((b) => {
      b.onclick = async () => {
        await api(`/api/nodes/${encodeURIComponent(b.dataset.benchCancel)}/benchmark`, { method: 'DELETE' }).catch(() => {});
        render();
      };
    });
    page.querySelectorAll('[data-bench-use]').forEach((b) => {
      b.onclick = async () => {
        const level = Number(b.dataset.level);
        const n = nodes.find((x) => x.id === b.dataset.benchUse);
        try {
          // the device that was benchmarked (the node's default one), on the node
          await api(`/api/nodes/${encodeURIComponent(b.dataset.benchUse)}/slots`, { body: { slots: level } });
          // and its row under Encoder > Parallel conversions, for the next run
          try {
            const key = 'converterLanes';
            const lanes = JSON.parse(localStorage.getItem(key) || '{}') || {};
            const lane = n?.defaultLane || `node:${b.dataset.benchUse}`;
            lanes[lane] = level;
            // (the whole-node row of before stands for the same device)
            if (lane !== `node:${b.dataset.benchUse}`) delete lanes[`node:${b.dataset.benchUse}`];
            localStorage.setItem(key, JSON.stringify(lanes));
          } catch { /* a preference only */ }
          toast(n?.defaultDeviceName
            ? `${n.defaultDeviceName} on ${n.name} now converts ${level} at once; its row under Encoder is set to ${level} too.`
            : `The node now converts ${level} at once; its Encoder row is set to ${level} too.`);
        } catch (err) { toast(err.message, true); }
        render();
      };
    });
    // follow a running benchmark, and the nodes' clips (converting, waiting)
    // while any node is paired: the numbers were the ones from when the page
    // opened. Hidden tabs and something being typed or picked wait.
    if (benchRunning || nodes.length) {
      const every = benchRunning ? 2500 : 5000;
      const follow = () => {
        if (seq !== renderSeq || !location.hash.startsWith('#/settings/nodes')) return;
        // (nor a node address or pairing code typed and not sent yet)
        const typed = [...page.querySelectorAll('input[name="address"], input[name="code"]')].some((input) => input.value);
        if (document.hidden || typed || document.activeElement?.matches?.('input, select, textarea')) setTimeout(follow, every);
        else render();
      };
      setTimeout(follow, every);
    }
    // one node change at a time: a second click while one saves would work
    // from the list as it was before the first
    const once = (fn) => async (...args) => {
      if (nodeSaving) return;
      nodeSaving = true;
      try { await fn(...args); } finally { nodeSaving = false; }
    };
    page.querySelectorAll('[data-node-trust]').forEach((box) => {
      box.addEventListener('change', once(async () => {
        const on = box.checked;
        if (on && !confirm('Trust this node? Its encodes will replace your originals without the picture check. Only for a computer of your own that nobody else can change.')) {
          box.checked = false;
          return;
        }
        try {
          await api(`/api/nodes/${encodeURIComponent(box.dataset.nodeTrust)}`, { method: 'PUT', body: { trusted: on } });
          toast(on ? 'Trusted: its encodes skip the picture check.' : 'Not trusted: its encodes get the picture check.');
        } catch (err) {
          toast(err.message, true);
        }
        render();
      }));
    });
    const saveCars = once(async (id, list) => {
      await api(`/api/nodes/${encodeURIComponent(id)}`, { method: 'PUT', body: { cars: list } }).catch((err) => toast(err.message, true));
      render();
    });
    const carsOf = (id) => [...(nodes.find((x) => x.id === id)?.cars || [])];
    page.querySelectorAll('[data-car-add]').forEach((sel) => {
      sel.onchange = () => { if (sel.value) saveCars(sel.dataset.carAdd, [...carsOf(sel.dataset.carAdd), sel.value]); };
    });
    page.querySelectorAll('[data-car-remove]').forEach((b) => {
      b.onclick = () => saveCars(b.dataset.carRemove, carsOf(b.dataset.carRemove).filter((id) => id !== b.dataset.car));
    });
    page.querySelectorAll('[data-car-up]').forEach((b) => {
      b.onclick = () => {
        const list = carsOf(b.dataset.carUp);
        const i = list.indexOf(b.dataset.car);
        if (i > 0) [list[i - 1], list[i]] = [list[i], list[i - 1]];
        saveCars(b.dataset.carUp, list);
      };
    });
    page.querySelectorAll('[data-rename-node]').forEach((b) => {
      b.onclick = once(async () => {
        const n = nodes.find((x) => x.id === b.dataset.renameNode);
        const asked = confirmDialog({ title: 'Rename node', ok: 'Save',
          body: `<label class="field">Name<input class="input" id="node-new-name" maxlength="64" autocomplete="off" value="${esc(n?.name || '')}"></label><p class="muted small">Shown here and under Encoder → Parallel conversions. The node itself keeps its own name.</p>` });
        const input = $('node-new-name');
        input.select();
        // Enter saves (the dialog's first button is Cancel)
        input.onkeydown = (e) => { if (e.key === 'Enter') { e.preventDefault(); $('dialog').close('ok'); } };
        const ok = await asked;
        const name = input.value.trim();
        if (!ok || !name || name === n?.name) return;
        await api(`/api/nodes/${encodeURIComponent(b.dataset.renameNode)}`, { method: 'PUT', body: { name } }).catch((err) => toast(err.message, true));
        render();
      });
    });
    page.querySelectorAll('[data-address-node]').forEach((b) => {
      b.onclick = once(async () => {
        const n = nodes.find((x) => x.id === b.dataset.addressNode);
        const asked = confirmDialog({ title: 'Change address', ok: 'Save',
          body: `<label class="field">Node address<input class="input" id="node-new-address" maxlength="200" autocomplete="off" value="${esc(n?.address || '')}"></label><p class="muted small">The new address of the same computer, for example after the router gave it another one. It is saved only when the paired node answers there; its name, vehicles and settings stay. This asks for your password.</p>` });
        const input = $('node-new-address');
        input.select();
        input.onkeydown = (e) => { if (e.key === 'Enter') { e.preventDefault(); $('dialog').close('ok'); } };
        const ok = await asked;
        const address = input.value.trim();
        if (!ok || !address || address === n?.address) return;
        await api(`/api/nodes/${encodeURIComponent(b.dataset.addressNode)}`, { method: 'PUT', body: { address } }).then(() => toast('Address changed.'), (err) => toast(err.message, true));
        render();
      });
    });
    page.querySelectorAll('[data-remove-node]').forEach((b) => {
      b.onclick = once(async () => {
        const n = nodes.find((x) => x.id === b.dataset.removeNode);
        if (!(await confirmDialog({ title: 'Remove this node?', body: `<p><b>${esc(n?.name || '')}</b> gets no more clips from this server. To use it again, pair it again with a new code.</p>`, ok: 'Remove' }))) return;
        await api(`/api/nodes/${encodeURIComponent(b.dataset.removeNode)}`, { method: 'DELETE' }).catch((err) => toast(err.message, true));
        render();
      });
    });
    if (!worker.available) return;
    const saveWorker = async () => {
      try {
        await api('/api/nodes/worker', { body: { enabled: $('worker-on').checked } });
      } catch (err) { toast(err.message, true); }
      render();
    };
    $('worker-on').onchange = saveWorker;
    if ($('pair-start')) $('pair-start').onclick = async () => {
      try { await api('/api/nodes/worker/pair', { body: {} }); } catch (err) { toast(err.message, true); }
      render();
    };
    if ($('pair-cancel')) $('pair-cancel').onclick = async () => {
      await api('/api/nodes/worker/pair', { method: 'DELETE' }).catch(() => {});
      render();
    };
    page.querySelectorAll('[data-revoke-main]').forEach((b) => {
      b.onclick = async () => {
        const m = worker.mains.find((x) => x.id === b.dataset.revokeMain);
        if (!(await confirmDialog({ title: 'Revoke this main server?', body: `<p><b>${esc(m?.name || '')}</b> can no longer send clips here. Clips it is converting now stop.</p>`, ok: 'Revoke', danger: true }))) return;
        await api(`/api/nodes/worker/mains/${encodeURIComponent(b.dataset.revokeMain)}`, { method: 'DELETE' }).catch((err) => toast(err.message, true));
        render();
      };
    });
  };

  // where each alert is dealt with (the targets of web/alertLinks.js)
  const ALERT_HREF = {
    encoder: () => '#/encoder', bin: () => '#/bin', vehicle: (id) => `#/settings/vehicle/${encodeURIComponent(id)}`, server: () => '#/overview',
    health: () => '#/health', updates: () => '#/settings/updates', footage: () => '#/footage', account: () => '#/account'
  };
  pages.notifications = async () => {
    const seq = renderSeq;
    // (dismissed for everyone, so by an admin only)
    const [{ notifications }, admin, alertLink] = await Promise.all([api('/api/notifications'), api('/api/auth/me').then((me) => me.role === 'admin', () => false),
      import('/web/alertLinks.js').then((m) => m.alertLink, () => () => null)]);
    if (seq !== renderSeq) return; // another page was opened meanwhile
    const go = (n) => {
      const to = alertLink(n, { admin });
      return to && ALERT_HREF[to.target] ? `<div class="alert-go"><a class="btn sm" href="${esc(ALERT_HREF[to.target](to.vehicleId))}" data-of="${esc(to.vehicleId || '')}">${esc(to.label)}</a></div>` : '';
    };
    page.innerHTML = head('Your archive workspace', 'Notifications') + `<div class="card">
      ${notifications.length ? `<ul class="alerts" style="margin:0">${notifications.map((n) => `<li class="alert-item" style="${n.resolvedAt ? 'opacity:.6' : ''}"><span class="dot ${n.resolvedAt ? '' : n.level === 'critical' ? 'bad' : n.level === 'info' ? 'ok' : 'warn'}"></span>
        <div><b>${esc(unitText(n.title))}</b><span>${esc(unitText(n.message || ''))}</span><br><span class="muted small">${when(n.createdAt)}${n.resolvedAt ? ` · resolved ${when(n.resolvedAt)}` : ''}</span>${go(n)}</div>
        ${n.resolvedAt || !admin ? '<span></span>' : `<button class="btn sm" data-dismiss="${n.id}">Dismiss</button>`}</li>`).join('')}</ul>` : '<p>No notifications.</p>'}</div>`;
    // (the vehicle it is about, before its page opens)
    page.querySelectorAll('.alert-go a').forEach((a) => { a.onclick = () => pickVehicle(a.dataset.of); });
    page.querySelectorAll('[data-dismiss]').forEach((b) => {
      b.onclick = async () => {
        await api(`/api/notifications/${encodeURIComponent(b.dataset.dismiss)}/dismiss`, { body: {} }).catch((err) => toast(err.message, true));
        await loadNotes();
        render();
      };
    });
  };

  // Drives (with Driving and Map as its sub-tabs), Account and Health: the same pages as every
  // interface pack (web/drives.js, driving.js, eventMap.js, account.js, health.js); the one showing
  // is taken down when the next page draws (render), so maps and polls stop
  let shared = null;
  async function mountShared(id, crumb, mod, make, extra = '') {
    const seq = renderSeq;
    page.innerHTML = head('Your archive workspace', crumb) + extra + `<div class="card" id="${id}"></div>`;
    const m = await import(mod);
    if (seq !== renderSeq || !$(id)) return; // the user moved on while it loaded
    shared = make(m, $(id)) || null;
  }
  // Drives | Driving | Map (web/subTabs.js): #/drives/<tab>, #/drives the one used last
  const DRIVES_TABS = [['trips', 'Drives'], ['driving', 'Driving'], ['map', 'Map']];
  pages.drives = async (sub) => {
    const v = current();
    const seq = renderSeq;
    const { pickSubTab, subTabsHtml } = await import('/web/subTabs.js');
    if (seq !== renderSeq) return;
    const tab = pickSubTab('sentry-drives-tab', DRIVES_TABS.map(([k]) => k), sub);
    const bar = subTabsHtml(DRIVES_TABS, tab, { href: (k) => `#/drives/${k}`, label: 'Drives sections', cls: 'pills', item: 'pill', on: 'active' });
    const label = DRIVES_TABS.find(([k]) => k === tab)[1];
    if (tab !== 'trips') document.title = `${label} · Drives · Sentry Manager`;
    if (tab === 'driving') return mountShared('dr-page', 'Drives', '/web/driving.js', (m, el) => m.createDrivingPage(el, { vehicleId: v?.id, vehicleName: v?.name }), bar);
    if (tab === 'map') return mountShared('em-page', 'Drives', '/web/eventMap.js', (m, el) => m.createEventMapPage(el, { vehicleId: v?.id, vehicleName: v?.name, openEvent: (ev) => openStudio('viewer', { date: ev.day, at: `${ev.startKey}~0` }) }), bar);
    return mountShared('dv-page', 'Drives', '/web/drives.js', (m, el) => m.createDrivesPage(el, { vehicleId: v?.id, vehicleName: v?.name, h24: () => clockPref.h24, open: (at) => openStudio('viewer', { date: at.day, at: `${at.clip}~${at.second}` }) }), bar);
  };
  pages.account = async () => {
    await mountShared('ac-page', 'Account', '/web/account.js', (m, el) => m.createAccountPage(el, { passwordHref: '#/settings/account' }));
  };
  // Sentry USB, the Pi in the car: what it last wrote to its share (web/sentryUsbInfo.js)
  pages.sentryusb = async () => {
    await mountShared('su-page', 'Sentry USB', '/web/sentryUsbInfo.js', (m, el) => m.createSentryUsbPage(el, { h24: () => clockPref.h24 }));
  };
  pages.health = async () => {
    await mountShared('hl-page', 'Health', '/web/health.js', (m, el) => m.createHealthPage(el, { h24: () => clockPref.h24, openDay: openFootageDay }));
  };
  /** Footage on one day of one vehicle, with nothing filtered away. */
  function openFootageDay(vehicleId, day) {
    pickVehicle(vehicleId);
    const f = state.footage;
    const id = current()?.id || null;
    // (the page closes the days of another vehicle: this one is its own)
    if (f.vehicleId !== id) Object.assign(f, { vehicleId: id, open: new Set(), pickedRecs: new Map() });
    Object.assign(f, { category: 'all', prot: '', date: day, offset: 0 });
    f.open.add(day);
    location.hash = '#/footage';
  }

  // Settings | Nodes: Nodes is Settings' own page (#/settings/nodes; #/nodes opens it there)
  const settingsBar = (on) => !state.admin ? '' : `<nav class="sentry-subtabs pills" aria-label="Settings pages"><a class="pill${on === 'settings' ? ' active' : ''}" href="#/settings"${on === 'settings' ? ' aria-current="page"' : ''}>Settings</a><a class="pill${on === 'nodes' ? ' active' : ''}" href="#/settings/nodes"${on === 'nodes' ? ' aria-current="page"' : ''}>Nodes</a></nav>`;
  // a link to one section (#/settings/account): brought into sight once, where all of them show
  let settingsGo = '';
  pages.settings = async (sub) => {
    if (sub === 'nodes' || sub?.startsWith('nodes/')) {
      if (state.admin) return pages.nodes();
      page.innerHTML = head('Your archive workspace', 'Settings') + '<section class="card"><h2>Helper servers are for administrators.</h2><a class="btn" href="#/settings">Back to Settings</a></section>';
      return;
    }
    const seq = renderSeq;
    const editing = state.admin && (sub?.startsWith('vehicle/') ? sub.slice(8) : sub === 'vehicle-new' ? 'new' : null);
    const [settings, upd, sys, sec, ui, bl, rep, work, mq] = await Promise.all([api('/api/settings'), api('/api/updates'), api('/api/system').catch(() => null), state.admin && api('/api/security').catch(() => null), api('/api/ui-packs').catch(() => null), import('/web/buildLabel.js'), state.admin && api('/api/reports').catch(() => null), state.admin && api('/api/settings/work-limits').catch(() => null), state.admin && api('/api/mqtt').catch(() => null)]);
    if (seq !== renderSeq) return; // the user moved on while this loaded
    state.system = sys || state.system;
    state.power = settings.power || state.power || null;
    // (the Logs are on the Overview)
    const sections = [['vehicles', 'Vehicles'], ['places', 'Places'], ['updates', 'Updates'], ['account', 'Account'], ui && ['interface', 'Interface'], sec && ['security', 'Security'], (sys || settings.power || work) && ['system', 'System'], mq && ['homeassistant', 'Home Assistant'], rep && ['help', 'Help & feedback']].filter(Boolean);
    const show = editing || !sections.some(([k]) => k === sub) ? 'vehicles' : sub;
    let html = head('Your archive workspace', 'Settings') + settingsBar('settings');
    html += `<nav class="set-tabs" aria-label="Settings sections">${sections.map(([k, label]) => `<button type="button" data-tab="${k}">${label}</button>`).join('')}</nav>`;
    html += `<div class="card" data-section="vehicles"><div style="display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap"><h2>Vehicles</h2>${state.admin ? `<a class="btn" href="#/settings/vehicle-new">${icon('plus')} Add vehicle</a>` : ''}</div>
      ${state.vehicles.length ? `<table class="table" style="margin-top:14px"><thead><tr><th>Name</th><th>Footage</th><th>Status</th>${state.admin ? '<th></th>' : ''}</tr></thead><tbody>
      ${state.vehicles.map((v) => `<tr><td class="words"><b>${esc(v.name)}</b><br><span class="muted small">${esc(v.timezone)}</span></td>
        <td class="small"><span class="mono">${esc(v.source.type === 'smb' ? v.source.share : v.source.path)}</span>${v.security ? `<br><span class="muted">${esc(v.security)}</span>` : ''}</td>
        <td class="small words">${v.share?.healthy ? (v.share.writable === false ? v.share.full ? 'Full: empty the Recycle Bin or free some space' : `Read-only${shareWhy(v.share) ? `<br><span class="muted">${esc(shareWhy(v.share))}</span>` : ''}` : 'Connected') : esc(shareWhy(v.share) || 'Unavailable')}</td>
        ${state.admin ? `<td class="actions"><a class="btn sm" href="#/settings/vehicle/${esc(v.id)}">Edit</a></td>` : ''}</tr>`).join('')}</tbody></table>` : '<p style="margin-top:12px">No vehicles yet.</p>'}
      ${editing ? vehicleForm(editing === 'new' ? null : state.vehicles.find((v) => v.id === editing)) : ''}</div>`;

    // Places: Home, Work (web/placesSettings.js, the same in every interface)
    html += '<div class="card" data-section="places"><h2>Places</h2><div id="places-box" style="margin-top:12px"></div></div>';

    html += updatesCard(upd, bl);

    html += `<div class="card" data-section="account"><h2>Account</h2><form id="pw" class="form" style="margin-top:16px">
        <label class="field">Current password<input class="input" type="password" name="current" autocomplete="current-password" required></label>
        <label class="field">New password<input class="input" type="password" name="next" autocomplete="new-password" minlength="8" required></label>
        <div class="full form-actions" style="margin-top:0"><button class="btn solid" type="submit">Change password</button></div></form>
        <p style="margin-top:16px"><a href="#/account">Two-step sign-in and signed-in devices</a></p></div>`;

    if (ui) html += interfaceCard(ui);
    if (sec) html += securityCard(sec);

    if (sys) {
      const caps = sys.converter.capabilities || {};
      html += `<div class="card" data-section="system"><h2>System</h2><dl class="kv" style="margin-top:16px">
        <dt>Converter</dt><dd>${sys.converter.ready ? `ready · replace originals ${esc(caps.replacement)} · cleanup ${esc(caps.ownershipCleanup)}` : sys.converter.error === 'CONVERTER_FAILED' ? `Couldn't start: ${esc(sys.converter.message)}` : `not ready (${esc(sys.converter.error || 'starting')})`}</dd>
        <dt>Safe rename helper</dt><dd>${sys.nativeHelper ? 'installed' : 'missing (link + unlink fallback)'}</dd>
        <dt>GPUs</dt><dd>${sys.gpu.gpus.length || sys.gpu.nvidia.length ? [...sys.gpu.nvidia.map((g) => `${/^nvidia\b/i.test(g.name || '') ? '' : 'NVIDIA '}${esc(g.name)} (driver ${esc(g.driver)})`), ...sys.gpu.gpus.filter((g) => g.vendor !== 'nvidia').map((g) => (g.virtual ? `${esc(g.name)} · ${esc(g.node)} · not a GPU, not used for encoding` : `${esc(g.name || g.vendorName)} · ${esc(g.node)}${g.passedThrough ? (g.encodes ? ` · encodes ${Object.entries(g.encodes).filter(([, x]) => x).map(([k]) => k.toUpperCase()).join(', ') || 'nothing'}` : '') : ' · not passed into the container'}`))].join('<br>') : 'none visible (the CPU encoders are used)'}</dd>
        ${sys.gpu.hints.length ? `<dt>GPU hints</dt><dd>${sys.gpu.hints.map(esc).join('<br>')}</dd>` : ''}
        <dt>Data volume free</dt><dd>${bytes(sys.dataFree)}</dd>
        <dt>Server time zone</dt><dd>${esc(sys.timezone)}</dd></dl></div>`;
    }
    if (settings.power && state.admin) html += powerCard(settings.power, sys?.timezone);
    // Background work (web/workLimitsSettings.js; admins only)
    if (work) html += '<div class="card" data-section="system"><h2>Background work</h2><div id="work-box" style="margin-top:12px"></div></div>';
    // Home Assistant (web/mqttSettings.js, the same in every interface; admins only)
    if (mq) html += `<div class="card" data-section="homeassistant"><h2>Home Assistant</h2><div id="mqtt-box" style="margin-top:14px"></div></div>`;
    // Help & feedback (web/reportsSettings.js, the same in every interface; admins only)
    if (rep) html += `<div class="card" data-section="help"><h2>Help &amp; feedback</h2><div id="rep-box" style="margin-top:14px"></div></div>`;
    page.innerHTML = html;
    wireSettingsTabs(show, editing ? `#/settings/${sub}` : '#/settings', seq);
    wireSettings(editing);
    bl.wireUpdateHow(page);
    if (settingsGo && settingsGo === show) page.querySelector(`[data-section="${show}"]`)?.scrollIntoView({ block: 'start' });
    settingsGo = '';
    if (ui && state.admin) wireInterface(ui);
    if (sec) wireSecurity(sec);
    if (settings.power && state.admin) wirePower(settings.power);
    if (mq && $('mqtt-box')) {
      const box = $('mqtt-box');
      import('/web/mqttSettings.js').then((m) => {
        if ($('mqtt-box') === box) m.createMqttSettings(box, { cls: { btn: 'btn sm', primary: 'btn sm solid', input: 'input' } });
      }).catch(() => { box.textContent = 'Home Assistant could not load. Reload the page.'; });
    }
    if (rep && $('rep-box')) {
      const box = $('rep-box');
      import('/web/reportsSettings.js').then((m) => {
        if ($('rep-box') === box) m.createReportsSettings(box, { cls: { btn: 'btn sm', primary: 'btn sm solid', input: 'input' }, h24: () => clockPref.h24 });
      }).catch(() => { box.textContent = 'Help & feedback could not load. Reload the page.'; });
    }
    if (work && $('work-box')) {
      const box = $('work-box');
      import('/web/workLimitsSettings.js').then((m) => {
        if ($('work-box') === box) m.createWorkLimitsSettings(box, { cls: { btn: 'btn sm', primary: 'btn sm solid', input: 'input' }, toast });
      }).catch(() => { box.textContent = 'Background work could not load. Reload the page.'; });
    }
    import('/web/placesSettings.js').then((m) => {
      const box = $('places-box');
      if (seq !== renderSeq || !box) return;
      m.createPlacesSettings(box, { cls: { btn: 'btn sm', primary: 'btn sm solid', danger: 'btn sm danger', input: 'input', muted: 'muted' }, toast, confirm: ({ title, body, ok }) => confirmDialog({ title, body, ok, danger: true }) });
    }).catch(() => { const box = $('places-box'); if (box) box.textContent = 'Places could not load. Reload the page.'; });
  };

  // Settings > System: the electricity price behind every cost shown with
  // energy. One price, or a time-of-use plan (peak, off-peak, weekends): the
  // server sums costs at the price of each moment, and the first rate whose
  // days and hours match wins.
  const WEEK = [[1, 'Mon'], [2, 'Tue'], [3, 'Wed'], [4, 'Thu'], [5, 'Fri'], [6, 'Sat'], [0, 'Sun']];
  const MAX_RATES = 12;
  const priceValue = (n) => (fin(n) ? String(n) : '');

  function rateRow(r = {}) {
    const days = new Set(Array.isArray(r.days) ? r.days : [0, 1, 2, 3, 4, 5, 6]);
    return `<div class="rate" data-rate>
      <label class="field">Name<input class="input" data-k="label" maxlength="24" value="${esc(r.label || '')}" placeholder="Off-peak"></label>
      <label class="field">Price per kWh<input class="input" data-k="price" inputmode="decimal" value="${esc(priceValue(r.price))}" placeholder="0.12"></label>
      <label class="field">From<input class="input" type="time" step="60" data-k="from" value="${esc(r.from || '23:00')}"></label>
      <label class="field">To<input class="input" type="time" step="60" data-k="to" value="${esc(r.to || '07:00')}"></label>
      <div class="field rate-days">Days<div class="days-pick">${WEEK.map(([d, name]) => `<label><input type="checkbox" value="${d}"${days.has(d) ? ' checked' : ''}><span>${name}</span></label>`).join('')}</div></div>
      <button type="button" class="btn sm ghost rate-del" data-rate-del aria-label="Remove this rate">Remove</button>
    </div>`;
  }

  function powerCard(p, timezone) {
    const tou = p.mode === 'tou';
    return `<div class="card" data-section="system"><h2>Electricity price</h2>
      <p>For the cost next to energy on the Overview, the Encoder and Jobs. Leave it empty to show energy only.</p>
      <form id="power-form" class="form" style="margin-top:18px" novalidate>
        <div class="field full">Plan<div class="seg" id="power-mode" role="group" aria-label="Plan">
          <button type="button" data-mode="flat" class="${tou ? '' : 'on'}" aria-pressed="${!tou}">One price</button><button type="button" data-mode="tou" class="${tou ? 'on' : ''}" aria-pressed="${tou}">Time of use</button></div></div>
        <label class="field">Currency<input class="input" name="currency" maxlength="3" value="${esc(p.currency || '$')}" placeholder="$"></label>
        <label class="field" data-plan="flat"${tou ? ' hidden' : ''}>Price per kWh<input class="input" name="pricePerKwh" inputmode="decimal" value="${esc(priceValue(p.pricePerKwh))}" placeholder="0.15"></label>
        <label class="field" data-plan="tou"${tou ? '' : ' hidden'}>Other hours (per kWh)<input class="input" name="defaultPrice" inputmode="decimal" value="${esc(priceValue(p.defaultPrice))}" placeholder="0.25"></label>
        <div class="full" data-plan="tou"${tou ? '' : ' hidden'}>
          <p class="muted small">Rates in order: the first one whose days and hours match is used, otherwise the price for other hours. A rate from 23:00 to 07:00 runs over midnight and belongs to the day it starts. Times are the server's${timezone ? ` (${esc(timezone)})` : ''}.</p>
          <div class="rates" id="power-rates">${(p.rates || []).map(rateRow).join('')}</div>
          <button type="button" class="btn sm" id="power-add"${(p.rates || []).length >= MAX_RATES ? ' disabled' : ''}>${icon('plus')} Add a rate</button>
        </div>
        <div class="full form-actions" style="margin-top:0"><button class="btn solid" type="submit">Save price</button></div>
      </form></div>`;
  }

  function wirePower(saved) {
    const form = $('power-form');
    if (!form) return;
    let mode = saved.mode === 'tou' ? 'tou' : 'flat';
    const list = $('power-rates');
    const add = $('power-add');
    const count = () => list.querySelectorAll('[data-rate]').length;
    form.querySelectorAll('#power-mode button').forEach((b) => {
      b.onclick = () => {
        mode = b.dataset.mode;
        form.querySelectorAll('#power-mode button').forEach((x) => {
          x.classList.toggle('on', x === b);
          x.setAttribute('aria-pressed', String(x === b));
        });
        form.querySelectorAll('[data-plan]').forEach((x) => { x.hidden = x.dataset.plan !== mode; });
        if (mode === 'tou' && !count()) list.insertAdjacentHTML('beforeend', rateRow({ label: 'Off-peak' }));
        add.disabled = count() >= MAX_RATES;
      };
    });
    add.onclick = () => {
      if (count() >= MAX_RATES) return;
      list.insertAdjacentHTML('beforeend', rateRow(count() ? { label: 'Peak', from: '16:00', to: '21:00', days: [1, 2, 3, 4, 5] } : { label: 'Off-peak' }));
      add.disabled = count() >= MAX_RATES;
      list.lastElementChild.querySelector('input')?.focus();
    };
    list.onclick = (e) => {
      const del = e.target.closest('[data-rate-del]');
      if (!del) return;
      del.closest('[data-rate]').remove();
      add.disabled = count() >= MAX_RATES;
    };
    form.onsubmit = async (e) => {
      e.preventDefault();
      const fd = new FormData(form);
      const num = (v) => (String(v ?? '').trim() === '' ? null : Number(String(v).replace(',', '.')));
      const rates = [...list.querySelectorAll('[data-rate]')].map((row) => {
        const v = (k) => row.querySelector(`[data-k="${k}"]`).value;
        return { label: v('label').trim(), price: num(v('price')), from: v('from'), to: v('to'), days: [...row.querySelectorAll('.days-pick input:checked')].map((x) => Number(x.value)) };
      });
      const prices = mode === 'tou' ? [num(fd.get('defaultPrice')), ...rates.map((r) => r.price)] : [num(fd.get('pricePerKwh'))];
      if (prices.some(Number.isNaN)) return toast('Enter prices as numbers, like 0.15.', true);
      const body = {
        currency: String(fd.get('currency') || '').trim() || '$', mode,
        pricePerKwh: num(fd.get('pricePerKwh')), defaultPrice: num(fd.get('defaultPrice')),
        // one price keeps the saved plan for later; a plan sends what is on screen
        rates: mode === 'tou' ? rates : (saved.rates || [])
      };
      try {
        const next = await api('/api/settings/power', { method: 'PUT', body });
        state.power = next;
        Object.assign(saved, next);
        toast(mode === 'tou' ? 'Saved. Costs follow the plan from now on.' : body.pricePerKwh === null ? 'Saved. Energy is shown without a cost.' : 'Saved. Costs use this price from now on.');
      } catch (err) {
        toast(err.message, true);
      }
    };
  }

  // Phones show one Settings section at a time, picked from the tabs (wider
  // screens hide the tabs and show every section). Switching keeps what was
  // typed and only rewrites the address, so a reload opens the same section.
  // Taps on a page that is being replaced are ignored.
  function wireSettingsTabs(show, vehiclesHash, seq) {
    const pick = (key) => {
      page.querySelectorAll('[data-tab]').forEach((b) => {
        b.classList.toggle('on', b.dataset.tab === key);
        if (b.dataset.tab === key) b.setAttribute('aria-current', 'true');
        else b.removeAttribute('aria-current');
      });
      page.querySelectorAll('[data-section]').forEach((c) => c.classList.toggle('on', c.dataset.section === key));
    };
    page.querySelectorAll('[data-tab]').forEach((b) => {
      b.onclick = () => {
        if (seq !== renderSeq) return;
        pick(b.dataset.tab);
        history.replaceState(null, '', b.dataset.tab === 'vehicles' ? vehiclesHash : `#/settings/${b.dataset.tab}`);
      };
    });
    pick(show);
  }

  // "Build 128 · Nov 11, 2026", the commit in its tooltip (web/buildLabel.js)
  function updatesCard(u, bl) {
    const cur = u.current || {};
    const tip = bl.buildTip(cur, u.tag);
    const running = `<span${tip ? ` title="${esc(tip)}"` : ''}>${esc(bl.buildText(cur))}${u.tag && u.tag !== 'latest' ? ` (${esc(u.tag)})` : ''}</span>`;
    const how = bl.updateHowHtml(u, { btn: 'btn sm' });
    if (!u.enabled) {
      return `<div class="card" data-section="updates"><h2>Updates</h2>
        <p>${u.image ? 'Checking for updates is turned off (UPDATE_CHECK=off). Updates come as a new image.' : 'This copy was built from source. To update it, build the image again from the new code.'}</p>
        ${how ? `<div class="update-how">${how}</div>` : ''}
        <dl class="kv" style="margin-top:16px"><dt>Running</dt><dd class="mono">${running}</dd></dl>
        <div class="form-actions"><button class="btn" id="upd-changelog" type="button">Changelog</button></div></div>`;
    }
    const l = u.latest;
    const latest = l ? `<span${bl.latestTip(l) ? ` title="${esc(bl.latestTip(l))}"` : ''}>${esc(bl.latestText(l))}</span>` : u.error ? esc(u.error) : 'not checked yet';
    const behind = u.updateAvailable && bl.behindText(u);
    return `<div class="card" data-section="updates"><h2>Updates</h2>
      <p>Updates come as a new image. Settings, footage and the Recycle Bin stay as they are.</p>
      ${how ? `<div class="update-how">${how}</div>` : ''}
      <dl class="kv" style="margin-top:16px"><dt>Running</dt><dd class="mono">${running}</dd>
        <dt>Newest</dt><dd${l ? ' class="mono"' : ''}>${latest}${u.checkedAt ? ` <span class="muted">(checked ${when(u.checkedAt)})</span>` : ''}${l && u.error ? `<br>The last check failed: ${esc(u.error)}` : ''}</dd></dl>
      ${u.updateAvailable ? `<div class="note green">${behind ? `${esc(behind)}.` : 'An update is available.'}</div>` : ''}
      ${bl.comingHtml(u)}
      <div class="form-actions"><button class="btn" id="upd-changelog" type="button">Changelog</button>${state.admin ? '<button class="btn" id="upd-check" type="button">Check now</button>' : ''}</div></div>`;
  }

  // Settings > Interface: the built-in interface or a pack of the owner's own
  // (server/uiPacks.js), for everyone, switched without a restart.
  function interfaceCard(ui) {
    const day = (iso) => (iso ? new Date(iso).toLocaleDateString() : '');
    if (!state.admin) return `<div class="card" data-section="interface"><h2>Interface</h2><p>${ui.original ? 'This browser is using the original interface.' : 'An administrator chooses the interface for everyone.'}</p>${ui.original ? '<a class="btn sm" href="/original?off=1">Show the chosen interface</a>' : ''}</div>`;
    return `<div class="card" data-section="interface"><h2>Interface</h2>
      <p class="muted small" style="margin-top:6px">How Sentry Manager looks and works for everyone who signs in. <b>Sentry</b> is the main interface; Daylight, Flux, Horizon and Aurora come with the app, and you can upload packs of your own. (This page is the classic interface, kept as the fallback at /original.)</p>
      ${ui.original ? `<div class="ui-original-note"><p>This browser shows the <b>original</b> interface, as you opened <span class="mono">/original</span>${ui.active ? `; everyone else sees <b>${esc(ui.packs.find((x) => x.id === ui.active)?.name || '')}</b>` : ''}.</p><a class="btn sm" href="/original?off=1">Show the chosen interface</a></div>` : ''}
      <div class="form" style="margin-top:14px"><label class="field">Interface<select class="input" id="ui-pick">
        ${ui.packs.map((x) => `<option value="${esc(x.id)}"${x.id === ui.active ? ' selected' : ''}>${esc(x.name)}</option>`).join('')}
      </select></label></div>
      ${ui.packs.length ? `<table class="table ui-packs" style="margin-top:14px"><thead><tr><th>Pack</th><th>Changes</th><th>Added</th><th></th></tr></thead><tbody>
        ${ui.packs.map((x) => `<tr><td class="words"><b>${esc(x.name)}</b>${x.id === ui.active ? ' <span class="chip green">In use</span>' : ''}${x.description ? `<br><span class="muted small">${esc(x.description)}</span>` : ''}${x.author ? `<br><span class="muted small">by ${esc(x.author)}</span>` : ''}</td>
          <td class="small">${x.replaces.map((k) => (k === 'web' ? 'Pages' : 'Viewer and Encoder')).join(', ')} · ${x.files} file${x.files === 1 ? '' : 's'}</td>
          <td class="small">${x.builtin ? 'Built in' : esc(day(x.uploadedAt))}</td>
          <td class="actions">${x.builtin ? '' : `<button class="btn sm danger" type="button" data-ui-del="${esc(x.id)}">Delete</button>`}</td></tr>`).join('')}</tbody></table>` : ''}
      <div class="form-actions" style="justify-content:flex-start;flex-wrap:wrap">
        <input type="file" id="ui-file" accept=".zip,application/zip" hidden>
        <button class="btn solid" type="button" id="ui-upload">${icon('plus')} Upload a pack (.zip)</button>
        <a class="btn" href="/api/ui-packs/original.zip" download>Download the original to start from</a>
      </div>
      <p class="muted small" style="margin-top:12px">A pack replaces the built-in files with the same path, so it can change one stylesheet or the whole interface; the download explains the layout. <b>A pack's scripts run as whoever is signed in and can do anything you can</b>: only upload packs you made or trust. Uploading or choosing one asks for your password.</p>
      <p class="muted small" style="margin-top:8px">If a pack breaks the pages, open <a class="mono" href="/original">${esc(location.origin)}/original</a>: that browser then shows the original interface, and you can switch back here.</p>
    </div>`;
  }

  function wireInterface(ui) {
    const pick = $('ui-pick');
    const use = async (id) => {
      await api('/api/ui-packs/active', { method: 'PUT', body: { id } });
      // the pages of the new interface, without a restart
      location.reload();
    };
    pick.onchange = async () => {
      try {
        await use(pick.value || null);
      } catch (err) {
        pick.value = ui.active || '';
        toast(err.message, true);
      }
    };
    page.querySelectorAll('[data-ui-del]').forEach((b) => {
      b.onclick = async () => {
        const x = ui.packs.find((y) => y.id === b.dataset.uiDel);
        if (!(await confirmDialog({ title: 'Delete this interface?', body: `<p><b>${esc(x?.name || '')}</b> is deleted from the server.${x?.id === ui.active ? ' Everyone gets the original interface.' : ''}</p>`, ok: 'Delete', danger: true }))) return;
        try {
          await api(`/api/ui-packs/${encodeURIComponent(b.dataset.uiDel)}`, { method: 'DELETE' });
          if (x?.id === ui.active) location.reload();
          else render();
        } catch (err) { toast(err.message, true); }
      };
    });
    const file = $('ui-file');
    $('ui-upload').onclick = () => file.click();
    file.onchange = async () => {
      const f = file.files[0];
      file.value = '';
      if (!f) return;
      const btn = $('ui-upload');
      btn.disabled = true;
      try {
        const send = () => fetch('/api/ui-packs/upload', {
          method: 'POST', credentials: 'same-origin', body: f,
          headers: { 'X-Requested-With': 'sentry-six-manager', 'Content-Type': 'application/zip', 'X-File-Name': encodeURIComponent(f.name) }
        });
        let res = await send();
        let data = await res.json().catch(() => ({}));
        if (res.status === 403 && data.code === 'CONFIRM_PASSWORD') {
          await confirmPassword();
          res = await send();
          data = await res.json().catch(() => ({}));
        }
        if (!res.ok) throw new Error(data.error || `Upload failed (${res.status}).`);
        if (await confirmDialog({ title: 'Use it now?', body: `<p><b>${esc(data.pack.name)}</b> is installed. Use it for everyone now? You can switch back to Original here at any time.</p>`, ok: 'Use it' })) await use(data.pack.id);
        else render();
      } catch (err) {
        toast(err.message, true);
      } finally {
        btn.disabled = false;
      }
    };
  }

  function securityCard(sec) {
    const tls = sec.tls || {};
    const ca = tls.ca;
    const host = (sec.currentHost || '').replace(/:\d+$/, '').replace(/^\[|\]$/g, '');
    const covered = !host || (tls.hostnames || []).map((h) => h.toLowerCase()).includes(host.toLowerCase());
    let body = `<dl class="kv" style="margin-top:16px">
      <dt>This connection</dt><dd>${sec.https ? 'HTTPS (encrypted)' : '<b class="bad-text">not encrypted</b>: others on the network could read your password and the footage. Use https:// or a reverse proxy that does HTTPS.'}</dd>
      <dt>Server process</dt><dd>${sec.runningAsRoot ? 'runs as root (not supervised; fine for development, not for the Docker image)' : 'runs as an unprivileged user; only the supervisor can mount shares'}</dd>`;
    if (sec.tlsMode === 'off') {
      body += '<dt>HTTPS</dt><dd>turned off (TLS_MODE=off): only use this behind a reverse proxy that does HTTPS.</dd></dl>';
    } else if (tls.mode === 'acme') {
      body += `<dt>Certificate</dt><dd>${esc(tls.summary || '')}</dd>
        <dt>Fingerprint</dt><dd class="mono small">${esc(tls.certificate?.fingerprint || '?').replace(/:/g, ':<wbr>')}</dd></dl>`;
    } else if (tls.mode === 'own') {
      body += `<dt>Certificate</dt><dd>your own (TLS_CERT_FILE) · ${esc((tls.certificate?.names || []).join(', '))} · valid until ${esc(tls.certificate?.validTo || '?')}</dd>
        <dt>Fingerprint</dt><dd class="mono small">${esc(tls.certificate?.fingerprint || '?')}</dd></dl>`;
    } else if (tls.error) {
      body += `<dt>Certificate</dt><dd>${esc(tls.error)}</dd></dl>`;
    } else {
      body += `<dt>Certificate fingerprint (SHA-256)</dt><dd class="mono small">${esc(tls.certificate?.fingerprint || '?').replace(/:/g, ':<wbr>')}</dd>
        <dt>Certificate</dt><dd>Sentry Manager's own · stays the same until ${esc(tls.certificate?.validTo || '?')}, then renews by itself</dd>
        <dt>Certificate covers</dt><dd>${esc((tls.hostnames || []).join(', '))}</dd>
        <dt>Certificate authority</dt><dd>${ca?.key ? `${esc(ca.key)} · ` : ''}valid until ${esc(ca?.validTo || '?')} · fingerprint <span class="mono small">${esc(ca?.fingerprint || '?').replace(/:/g, ':<wbr>')}</span></dd></dl>
        <p style="margin-top:14px">Every phone, tablet and computer shows the browser's certificate warning once; continue past it (Advanced, then Proceed / visit this website / Accept the Risk) and the device remembers. To be sure it is this server, compare the certificate fingerprint above with the one in the browser's certificate details or the container log (<code>docker logs sentry-manager</code>). If a device that continued before warns again and you changed nothing here, don't continue.</p>
        <p style="margin-top:10px">No warning at all: install the certificate authority on a device instead (download it below and compare its fingerprint before trusting it). It can only vouch for local names and private IP addresses.</p>
        ${covered ? '' : `<div class="note amber">You opened this page as <b>${esc(host)}</b>, which the certificate does not cover, so it warns even on devices with the certificate authority installed. <button class="btn sm" type="button" id="sec-add-host" data-host="${esc(host)}">Add ${esc(host)}</button></div>`}
        <details class="more" style="margin-top:10px"><summary>How to install the certificate authority</summary>
          <ul class="small" style="margin:10px 0 0 18px;display:grid;gap:6px">
            <li><b>iPhone / iPad:</b> open the download in Safari, then Settings &gt; General &gt; VPN &amp; Device Management to install it, and Settings &gt; General &gt; About &gt; Certificate Trust Settings to turn on full trust.</li>
            <li><b>Android:</b> Settings &gt; Security &gt; Encryption &amp; credentials &gt; Install a certificate &gt; CA certificate.</li>
            <li><b>Windows:</b> open the file &gt; Install Certificate &gt; Local Machine &gt; Trusted Root Certification Authorities.</li>
            <li><b>macOS:</b> open it in Keychain Access (System), then set Trust to Always Trust.</li>
            <li><b>Firefox:</b> Settings &gt; Privacy &amp; Security &gt; Certificates &gt; View Certificates &gt; Authorities &gt; Import.</li>
          </ul></details>
        <form id="sec-hosts" class="form" style="margin-top:16px">
          <label class="field full">Extra names and addresses for the certificate<input class="input" name="hostnames" value="${esc((tls.editable || []).join(', '))}" placeholder="192.168.1.20, nas.local"></label>
          <p class="muted small full">The IP addresses or names you type in the browser to reach this server; only devices with the certificate authority installed need them. Saving makes a new certificate, so devices that continued past the warning see it once more. Names from TLS_HOSTNAMES: ${esc((tls.fromEnv || []).join(', ') || 'none')}.</p>
          <div class="full form-actions" style="margin-top:0"><a class="btn" href="/api/security/ca.crt" download>Download certificate authority</a><button class="btn solid" type="submit">Save names</button></div>
        </form>`;
      const pq = tls.postQuantum;
      if (pq) {
        const on = !!sec.postQuantumOn;
        body += `<h3 style="margin:26px 0 4px">Post-quantum certificate</h3>
        <p class="muted small" style="margin:0 0 10px">The connection itself is already safe from future quantum computers on current browsers (post-quantum key exchange, always on). This adds a post-quantum (${esc(pq.algorithm)}) certificate, so a quantum computer could not pretend to be this server either. Install this second certificate authority on your devices the same way as the one above, then turn it on: Chrome 150 and newer (and Edge, and Firefox once it ships it) then get the post-quantum certificate; every other browser and device keeps the classic one. While it is on, Chrome on a device without this second certificate authority shows the certificate warning.</p>
        <dl class="kv">
          <dt>Post-quantum certificate</dt><dd>${on ? '<b>on</b> for the browsers that can check it' : 'off: every device gets the classic certificate'}</dd>
          <dt>Its fingerprint (SHA-256)</dt><dd class="mono small">${esc(pq.certificate?.fingerprint || '?').replace(/:/g, ':<wbr>')}</dd>
          <dt>Post-quantum certificate authority</dt><dd>${esc(pq.ca?.key || pq.algorithm)} · valid until ${esc(pq.ca?.validTo || '?')} · fingerprint <span class="mono small">${esc(pq.ca?.fingerprint || '?').replace(/:/g, ':<wbr>')}</span></dd>
        </dl>
        <div class="form-actions" style="margin-top:12px"><a class="btn" href="/api/security/pq-ca.crt" download>Download post-quantum certificate authority</a><button class="btn ${on ? '' : 'solid'}" type="button" id="sec-pq" data-on="${on ? '' : '1'}">${on ? 'Turn off' : 'Turn on'}</button></div>`;
      }
    }
    // sign-in protection for a server open to the internet (web/accessSettings.js, the same in every interface)
    body += `<h3 style="margin:26px 0 4px">Sign-in protection</h3><p class="muted small" style="margin:0 0 14px">Rules for a server that is reachable from the internet. They decide by the address each request comes from; the home network is defined at the bottom.</p><div id="sec-access"></div>`;
    return `<div class="card" data-section="security"><h2>Security</h2>${body}</div>`;
  }

  function wireSecurity(sec) {
    const save = async (names) => {
      const ok = await confirmDialog({
        title: 'Make a new certificate?',
        body: '<p>The certificate will cover the new names. Every phone, tablet and computer that continued past the browser\'s warning before will see it once more; devices with the certificate authority installed won\'t.</p>',
        ok: 'Save names'
      });
      if (!ok) return;
      try {
        const out = await api('/api/security/hostnames', { method: 'PUT', body: { hostnames: names } });
        toast(`${out.caReplaced ? 'Saved. The certificate authority was replaced: install the new one on your devices.' : 'Saved. The certificate now covers those names.'} Reloading the page for the new certificate…`);
        // the browser has to pick up the new certificate; a page that clicked
        // past a warning would otherwise fail every request from now on
        setTimeout(() => location.reload(), 2500);
      } catch (err) {
        toast(err.message, true);
      }
    };
    const form = $('sec-hosts');
    if (form) {
      form.onsubmit = (e) => {
        e.preventDefault();
        save(String(new FormData(form).get('hostnames') || '').split(/[\s,]+/).filter(Boolean));
      };
    }
    const add = $('sec-add-host');
    if (add) add.onclick = () => save([...(sec.tls?.editable || []), add.dataset.host]);
    const pqBtn = $('sec-pq');
    if (pqBtn) {
      pqBtn.onclick = async () => {
        const on = pqBtn.dataset.on === '1';
        const ok = await confirmDialog(on
          ? { title: 'Turn on the post-quantum certificate?', body: '<p>Chrome 150 and newer will get the post-quantum certificate. On a device where only the first certificate authority is installed, Chrome then shows the certificate warning until you install the post-quantum one too (or continue past it once). Other browsers and devices don\'t change.</p>', ok: 'Turn on' }
          : { title: 'Turn off the post-quantum certificate?', body: '<p>Every device gets the classic certificate again. The connection stays protected by the post-quantum key exchange.</p>', ok: 'Turn off' });
        if (!ok) return;
        pqBtn.disabled = true;
        try {
          await api('/api/security/post-quantum', { method: 'PUT', body: { on } });
          toast(`${on ? 'Turned on' : 'Turned off'}. Reloading the page for the new certificate…`);
          setTimeout(() => location.reload(), 2500);
        } catch (err) {
          toast(err.message, true);
          pqBtn.disabled = false;
        }
      };
    }
    const box = $('sec-access');
    if (box) {
      import('/web/accessSettings.js').then((m) => {
        if ($('sec-access') === box) m.createAccessSettings(box, { cls: { btn: 'btn sm', primary: 'btn sm solid', input: 'input' }, h24: () => clockPref.h24 });
      }).catch(() => { box.textContent = 'Sign-in protection could not load. Reload the page.'; });
    }
  }

  function vehicleForm(v) {
    const versions = state.system?.smbVersions || { '3.1.1': 'SMB 3.1.1 (recommended)', '3.02': 'SMB 3.02', '3.0': 'SMB 3.0', 3: 'SMB 3.0 or newer' };
    const s = v?.source || { type: 'smb', version: state.system?.smbDefaultVersion || '3.1.1', encrypt: true };
    return `<form id="veh" class="form" style="margin-top:22px;padding-top:22px;border-top:1px solid var(--border)">
      <h3 class="full">${v ? `Edit ${esc(v.name)}` : 'Add a vehicle'}</h3>
      <label class="field">Name<input class="input" name="name" required value="${esc(v?.name || '')}" placeholder="Daily Driver"></label>
      <label class="field">Time zone<input class="input" name="timezone" value="${esc(v?.timezone || Intl.DateTimeFormat().resolvedOptions().timeZone)}" placeholder="America/Chicago"></label>
      <div data-car-slot style="display:contents"></div>
      <div class="field full">Footage source<div class="seg" id="src-type"><button type="button" data-type="smb" class="${s.type !== 'path' ? 'on' : ''}">SMB share</button><button type="button" data-type="path" class="${s.type === 'path' ? 'on' : ''}">Folder in the container</button></div></div>
      <div class="full form" data-src="smb"${s.type === 'path' ? ' hidden' : ''}>
        <label class="field full">Share<input class="input" name="share" value="${esc(s.share || '')}" placeholder="//192.168.1.50/TeslaCam"></label>
        <label class="field">User name<input class="input" name="username" value="${esc(s.username || '')}" autocomplete="off"></label>
        <label class="field">Password<input class="input" name="password" type="password" placeholder="${s.passwordSet ? 'saved — leave empty to keep' : ''}" autocomplete="new-password"></label>
        <label class="field">Domain (optional)<input class="input" name="domain" value="${esc(s.domain || '')}"></label>
        <label class="field">SMB version<select class="input" name="version">${Object.entries(versions).map(([x, label]) => `<option value="${esc(x)}"${String(s.version || '3.1.1') === x ? ' selected' : ''}>${esc(label)}</option>`).join('')}</select></label>
        <label class="field">Port (optional)<input class="input" name="port" inputmode="numeric" value="${esc(s.port || '')}" placeholder="445"></label>
        <label class="check full"><input type="checkbox" name="encrypt"${s.encrypt === false ? '' : ' checked'}> Encrypt the connection (recommended). Without it the connection is still signed, so nobody can change the footage, but others on the network could watch it.</label>
        <div class="full smb-test"><button class="btn" type="button" id="smb-test">Test connection</button><p class="small" id="smb-test-result" role="status" aria-live="polite"></p></div>
        <p class="muted small full">Only SMB 3 is allowed and every connection is signed, so a man in the middle cannot read or change footage, or pose as your NAS. Files on the share can never run as programs inside the container. Use a dedicated NAS account with access to this share only.</p>
      </div>
      <div class="full" data-src="path"${s.type === 'path' ? '' : ' hidden'}>
        <label class="field">Folder<input class="input" name="path" value="${esc(s.path || '')}" placeholder="/footage/weekend-car"></label>
        <p class="muted small" style="margin-top:8px">A folder you mounted into the container yourself (bind mount or Docker CIFS volume).</p>
      </div>
      <div class="full form-actions">${v ? '<button class="btn danger" type="button" id="veh-del">Remove vehicle</button><button class="btn" type="button" id="veh-saved">Reset space saved</button>' : ''}<a class="btn" href="#/settings">Cancel</a><button class="btn solid" type="submit">${v ? 'Save' : 'Add vehicle'}</button></div>
    </form>`;
  }

  function wireSettings(editing) {
    const veh = $('veh');
    if (veh) {
      // the car model and year (web/carModelField.js, shared with the other interfaces)
      let carField = null;
      const slot = veh.querySelector('[data-car-slot]');
      if (slot) {
        import('/web/carModelField.js').then((m) => {
          if (!slot.isConnected) return;
          carField = m;
          slot.innerHTML = m.carModelFields(state.vehicles.find((x) => x.id === editing), { hint: 'muted small full' });
          m.wireCarModel(veh);
        }).catch(() => {});
      }
      let type = veh.querySelector('#src-type .on')?.dataset.type || 'smb';
      veh.querySelectorAll('#src-type button').forEach((b) => {
        b.onclick = () => {
          type = b.dataset.type;
          veh.querySelectorAll('#src-type button').forEach((x) => x.classList.toggle('on', x === b));
          veh.querySelectorAll('[data-src]').forEach((x) => { x.hidden = x.dataset.src !== type; });
        };
      });
      // Test connection: the details as typed, nothing saved
      const testBtn = $('smb-test');
      if (testBtn) {
        testBtn.onclick = async () => {
          const fd = new FormData(veh);
          const out = $('smb-test-result');
          testBtn.disabled = true;
          out.className = 'small muted';
          out.textContent = 'Connecting to the NAS…';
          try {
            const r = await api('/api/vehicles/test-smb', { body: {
              vehicleId: editing !== 'new' ? editing : null,
              source: { type: 'smb', share: fd.get('share'), username: fd.get('username'), password: fd.get('password') || undefined, domain: fd.get('domain'), version: fd.get('version'), encrypt: fd.get('encrypt') === 'on', port: fd.get('port') || null }
            } });
            if (!out.isConnected) return;
            if (r.ok) {
              out.className = 'small smb-ok';
              out.textContent = `Connected: the user name and password work. ${r.footage ? `Tesla footage found${r.footage === '.' ? '' : ` in ${r.footage}`}.` : 'No TeslaCam folder found yet (empty share, or the footage is deeper than 3 folders).'} ${r.writable ? '' : `${r.writeProblem || 'Read-only for this account: the Recycle Bin, Protect and replacing originals need write access.'}`}`.trim();
            } else {
              out.className = 'small smb-bad';
              out.textContent = `${r.stage === 'details' ? '' : 'Could not connect: '}${r.error}${r.hint ? ` ${r.hint}` : ''}`;
            }
          } catch (err) {
            if (out.isConnected) {
              out.className = 'small smb-bad';
              out.textContent = err.message;
            }
          } finally {
            testBtn.disabled = false;
          }
        };
      }
      veh.onsubmit = async (e) => {
        e.preventDefault();
        const fd = new FormData(veh);
        const body = { name: fd.get('name'), timezone: fd.get('timezone'), source: type === 'path'
          ? { type: 'path', path: fd.get('path') }
          : { type: 'smb', share: fd.get('share'), username: fd.get('username'), password: fd.get('password') || undefined, domain: fd.get('domain'), version: fd.get('version'), encrypt: fd.get('encrypt') === 'on', port: fd.get('port') || null } };
        if (carField) body.car = carField.readCarModel(veh);
        // only send the source when it changed, so a rename needs no password
        if (editing !== 'new') {
          const was = state.vehicles.find((x) => x.id === editing)?.source || {};
          const same = type === was.type && (type === 'path'
            ? body.source.path === was.path
            : ['share', 'username', 'domain', 'version'].every((k) => String(body.source[k] ?? '') === String(was[k] ?? ''))
              && body.source.encrypt === (was.encrypt !== false) && String(body.source.port ?? '') === String(was.port ?? '') && !body.source.password);
          if (same) delete body.source;
        }
        try {
          const saved = editing === 'new' ? await api('/api/vehicles', { body }) : await api(`/api/vehicles/${encodeURIComponent(editing)}`, { method: 'PUT', body });
          state.vehicleId = saved.id;
          store.set('vehicle', saved.id);
          toast('Saved. Connecting to the footage…');
          await loadVehicles();
          location.hash = '#/settings';
        } catch (err) {
          toast(err.message, true);
        }
      };
      if ($('veh-saved')) {
        $('veh-saved').onclick = async () => {
          if (!(await confirmDialog({ title: 'Reset space saved?', body: '<p>The total of space saved by conversions starts again from zero for this vehicle, for example after its footage was deleted. No footage or conversion is touched.</p>', ok: 'Reset', danger: true }))) return;
          await api(`/api/vehicles/${encodeURIComponent(editing)}/saved`, { method: 'DELETE' }).then(() => toast('Space saved starts again from zero.'), (err) => toast(err.message, true));
          await loadVehicles();
        };
      }
      if ($('veh-del')) {
        $('veh-del').onclick = async () => {
          if (!(await confirmDialog({ title: 'Remove this vehicle?', body: '<p>Sentry Manager forgets the vehicle and unmounts its share. No footage is deleted.</p>', ok: 'Remove', danger: true }))) return;
          await api(`/api/vehicles/${encodeURIComponent(editing)}`, { method: 'DELETE' }).catch((err) => toast(err.message, true));
          await loadVehicles();
          location.hash = '#/settings';
        };
      }
    }
    if ($('upd-changelog')) $('upd-changelog').onclick = () => openChangelog();
    const check = $('upd-check');
    if (check) {
      check.onclick = async () => {
        check.disabled = true;
        try {
          const out = await api('/api/updates/check', { body: {} });
          toast(out.error || (out.updateAvailable ? 'An update is available.' : 'This is the latest version.'), Boolean(out.error));
        } catch (err) {
          toast(err.message, true);
        }
        render();
      };
    }
    $('pw').onsubmit = async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      try {
        await api('/api/auth/password', { body: { current: fd.get('current'), next: fd.get('next') } });
        toast('Password changed.');
        e.target.reset();
      } catch (err) {
        toast(err.message, true);
      }
    };
  }

  // ---------- What's new (web/changelog.js) ----------
  // One window for both: after an update (the builds this account has not
  // been shown, once) and Settings > Updates > Changelog (every build, any time).
  let whatsNewDlg = null;
  let whatsNewBack = null;
  function whatsNewDialog() {
    if (whatsNewDlg) return whatsNewDlg;
    const dlg = document.createElement('dialog');
    dlg.className = 'wn';
    dlg.setAttribute('aria-labelledby', 'wn-title');
    dlg.innerHTML = `<div class="wn-head"><h2 id="wn-title">What's new</h2>
      <button class="btn ghost wn-x" type="button" aria-label="Close"><svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="M18 6 6 18M6 6l12 12"/></svg></button></div>
      <div class="wn-body"></div>
      <div class="form-actions wn-foot"><button class="btn solid" type="button">Close</button></div>`;
    dlg.querySelectorAll('.wn-x, .wn-foot .btn').forEach((b) => { b.onclick = () => dlg.close(); });
    // a click on the dimmed page around it closes it too
    dlg.addEventListener('click', (e) => { if (e.target === dlg) dlg.close(); });
    // Tab goes round inside it, never out to the browser's bar
    dlg.addEventListener('keydown', (e) => {
      if (e.key !== 'Tab') return;
      const all = [...dlg.querySelectorAll('button:not(:disabled), [href]')];
      const edge = e.shiftKey ? all[0] : all[all.length - 1];
      if (document.activeElement === edge || !dlg.contains(document.activeElement)) {
        e.preventDefault();
        (e.shiftKey ? all[all.length - 1] : all[0]).focus();
      }
    });
    // (Escape closes it by itself) back to what opened it
    dlg.addEventListener('close', () => {
      const back = whatsNewBack;
      whatsNewBack = null;
      if (back?.isConnected) back.focus();
    });
    document.body.append(dlg);
    whatsNewDlg = dlg;
    return dlg;
  }
  function openWhatsNew(title, bodyHtml) {
    const dlg = whatsNewDialog();
    dlg.querySelector('#wn-title').textContent = title;
    const body = dlg.querySelector('.wn-body');
    body.innerHTML = bodyHtml;
    body.scrollTop = 0;
    if (!dlg.open) {
      whatsNewBack = document.activeElement;
      dlg.showModal();
    }
    dlg.querySelector('.wn-x').focus();
    return body;
  }
  // each build: "Build 173 · Nov 30, 2026", its title, then its changes by kind
  // (the kind as words, its mark only for the eye)
  function whatsNewHtml(cl, builds) {
    if (!builds.length) return '<p>No changes are listed yet.</p>';
    const tone = { new: 'green', improved: 'blue', fixed: 'violet', security: 'amber' };
    return builds.map((b) => {
      const day = cl.changelogDate(b.date);
      return `<section class="wn-build"><h3>${esc(cl.buildHeading(b))}${day ? ` <span class="wn-date">${esc(day)}</span>` : ''}</h3>
        ${b.title ? `<p class="wn-sum">${esc(b.title)}</p>` : ''}
        ${cl.groupChanges(b).map((g) => `<h4 class="wn-kind"><span class="chip ${tone[g.type] || ''}"><span aria-hidden="true">${esc(g.mark)}</span> ${esc(g.label)}</span></h4>
          <ul>${g.items.map((t) => `<li>${esc(t)}</li>`).join('')}</ul>`).join('')}</section>`;
    }).join('');
  }
  // Settings > Updates > Changelog: every build, read now
  async function openChangelog() {
    const body = openWhatsNew('Changelog', '<p class="muted" role="status">Reading the changelog…</p>');
    try {
      const cl = await import('/web/changelog.js');
      const { builds } = await cl.loadChangelog();
      if (whatsNewDlg.open) body.innerHTML = whatsNewHtml(cl, builds);
    } catch (err) {
      if (!whatsNewDlg.open) return;
      body.innerHTML = `<p role="alert">${esc(err?.message || 'The changelog could not be read.')}</p><div class="form-actions" style="justify-content:flex-start"><button class="btn" type="button" data-retry>Try again</button></div>`;
      body.querySelector('[data-retry]').onclick = () => openChangelog();
    }
  }

  // Phones show each table row as a stacked block; the cells carry their column name.
  function labelTableCells(root) {
    root.querySelectorAll('table.table').forEach((table) => {
      // its own rows only, not those of a table inside a cell (Nodes > Benchmark)
      const names = [...table.querySelectorAll(':scope > thead th')].map((th) => th.textContent.trim());
      table.querySelectorAll(':scope > tbody > tr').forEach((tr) => [...tr.children].forEach((td, i) => { if (names[i]) td.dataset.label = names[i]; }));
    });
  }

  // ---------- routing ----------
  let renderSeq = 0;
  async function render() {
    const seq = ++renderSeq;
    held.page = false;
    try { shared?.destroy?.(); } catch { /* gone already */ }
    shared = null;
    try { vehicleEncoding?.destroy(); } catch { /* gone already */ }
    vehicleEncoding = null;
    // the Logs moved from Settings to the Overview: old links land there
    if (/^#\/?settings\/logs\/?$/.test(location.hash)) history.replaceState(null, '', '#/overview/logs');
    // Driving and Map are sub-tabs of Drives now: their old addresses open them there
    const moved = /^#\/?(driving|map)\/?(\?.*)?$/.exec(location.hash);
    if (moved) history.replaceState(null, '', `#/drives/${moved[1]}${moved[2] || ''}`);
    // Encoding per vehicle is Policies > Per car now
    const perCarWas = /^#\/?encoder\/vehicles\/?(\?.*)?$/.exec(location.hash);
    if (perCarWas) history.replaceState(null, '', `#/policies/per-car${perCarWas[1] || ''}`);
    // Nodes is in Settings now
    const nodesWas = /^#\/?nodes\/?(\?.*)?$/.exec(location.hash);
    if (nodesWas) history.replaceState(null, '', `#/settings/nodes${nodesWas[1] || ''}`);
    // Drives (and its Driving and Map) is hidden for now (web/hiddenTabs.js): its addresses open the Overview
    if (/^#\/?drives(\/|\?|$)/.test(location.hash)) {
      let show = false;
      try { show = localStorage.getItem('sentry-show-drives') === '1'; } catch { /* hidden */ }
      if (!show) history.replaceState(null, '', '#/overview');
    }
    // the shell's opening state (boot.js, index.html) ends here
    bootFrame?.remove();
    delete document.documentElement.dataset.boot;
    const [route, ...rest] = (location.hash.replace(/^#\/?/, '').split('?')[0] || 'overview').split('/');
    const before = state.route;
    state.route = pages[route] ? route : 'overview';
    // a new visit to the Overview starts with the tiles' (and the logs') own height and rows
    if (state.route !== before) {
      releaseMonitorHeight({ rows: true });
      releaseLogsHeight({ scroll: true });
    }
    // the server's numbers are only asked for while the Overview shows them
    if (state.route !== 'overview') stopMonitor();
    document.querySelectorAll('#nav a').forEach((a) => a.classList.toggle('active', a.dataset.route === state.route));
    const label = document.querySelector(`#nav a[data-route="${state.route}"] span`)?.textContent || '';
    $('crumb').textContent = `Sentry Manager${label ? ` / ${label}` : ''}`;
    document.title = `${label || 'Overview'} · Sentry Manager`;
    const embedded = state.route === 'viewer' || (state.route === 'encoder' && !rest.length);
    $('topbar').hidden = embedded;
    // give Studio the room it needs on smaller windows; the sidebar comes back after
    if (embedded && innerWidth < 1200 && !app.classList.contains('collapsed')) app.classList.add('collapsed', 'auto-collapsed');
    if (!embedded && app.classList.contains('auto-collapsed')) app.classList.remove('collapsed', 'auto-collapsed');
    labelSidebarButton();
    if (!embedded) for (const el of Object.values(frames)) hideFrame(el);
    const focused = focusedControl();
    try {
      await pages[state.route](rest.join('/'));
      labelTableCells(page);
    } catch (err) {
      if (seq === renderSeq) page.innerHTML = `<div class="empty">${esc(err.message)}</div>`;
    }
    if (seq === renderSeq) refocus(focused);
  }

  // A redraw replaces the button or checkbox that had the focus (a live
  // update, Clear jobs, a switch): the new one of the same id gets it back,
  // so a keyboard reader keeps their place. Fields that bring up a keyboard
  // or a picker are left alone.
  function focusedControl() {
    const el = document.activeElement;
    return el && el.id && page.contains(el) && el.matches('button, input[type="checkbox"], input[type="radio"]') ? el.id : '';
  }
  function refocus(id) {
    if (!id || (document.activeElement && document.activeElement !== document.body)) return;
    $(id)?.focus({ preventScroll: true });
  }
  window.addEventListener('hashchange', () => {
    if (LOGS_HASH.test(location.hash)) revealUntil = Date.now() + 5000;
    settingsGo = /^#\/?settings\/(updates|account)\/?$/.exec(location.hash)?.[1] || '';
    render();
  });

  // ---------- live updates ----------
  // The browser retries a dropped stream by itself, but an answer that is not
  // the stream (signed out, too many connections, a proxy's 502 while the app
  // restarts) closes it for good: it is opened again here, with backoff. The
  // server keeps no replay, so after every reconnect (the browser's own, or
  // this one) the pages are redrawn once for what was missed meanwhile.
  let eventsRetry = 1000;
  let eventsOpened = false;
  function connect() {
    const es = new EventSource('/api/events');
    es.addEventListener('open', () => {
      eventsRetry = 1000;
      if (eventsOpened) {
        heard(['vehicles', 'inventory', 'notifications', 'bin', 'jobs']);
        // (was the server updated meanwhile? web/critical.js asks)
        window.dispatchEvent(new Event('sentry-live-again'));
      }
      eventsOpened = true;
    });
    es.addEventListener('error', () => {
      if (es.readyState !== EventSource.CLOSED) return; // the browser is trying again itself
      const wait = eventsRetry;
      eventsRetry = Math.min(eventsRetry * 2, 30000);
      fetch('/api/auth/me', { credentials: 'same-origin', signal: timeoutSignal(10000) })
        .then((r) => (r.ok ? r.json() : r.status === 401 ? {} : { user: true }))
        .then((me) => {
          if (me.user) setTimeout(() => connect(), wait);
          else location.href = `/login?next=${encodeURIComponent(location.pathname + location.hash)}`;
        }, () => setTimeout(() => connect(), wait));
    });
    es.addEventListener('changed', (e) => {
      let topics;
      try { topics = JSON.parse(e.data).topics || []; } catch { return; }
      heard(topics);
    });
  }
  // Behind another tab a change is only noted: nobody sees the redraw, and a
  // conversion sends one for every clip. Shown again, the page catches up on
  // all of them in one go. The alerts' count stays live.
  const missed = new Set();
  async function heard(topics) {
    // the interface was switched (Settings > Interface): its pages, now
    if (topics.includes('interface')) {
      location.reload();
      return;
    }
    // every topic for the shared Viewer parts too (web/viewerExtras.js: "Car data in the Viewer")
    window.dispatchEvent(new CustomEvent('sentry:changed', { detail: { topics } }));
    if (!document.hidden) {
      await onChanged(topics);
      return;
    }
    for (const t of topics) missed.add(t);
    if (topics.includes('notifications')) await loadNotes().catch(() => {});
  }
  document.addEventListener('visibilitychange', () => {
    if (document.hidden || !missed.size) return;
    const topics = [...missed];
    missed.clear(); // (before the redraw: what changes meanwhile is a change of its own)
    onChanged(topics);
  });
  async function onChanged(topics) {
    // (while recordings are put back one by one: once, at the end)
    if (!held.bin && (topics.includes('vehicles') || topics.includes('inventory') || topics.includes('bin'))) await loadVehicles().catch(() => {});
    if (topics.includes('notifications')) await loadNotes().catch(() => {});
    const affects = {
      overview: ['vehicles', 'inventory', 'notifications', 'bin'], footage: ['inventory'], jobs: ['jobs'],
      bin: ['bin'], notifications: ['notifications'], policies: policiesTab === 'per-car' ? [] : ['inventory']
    }[state.route] || [];
    if (topics.some((t) => affects.includes(t))) {
      // an open window, a field being filled in or a highlight on the page:
      // the update waits until it is gone (catchUp)
      if (occupied() || selecting(page)) held.page = true;
      else render();
    }
    if (topics.includes('jobs') && state.route !== 'jobs') {
      api('/api/jobs?limit=50').then(({ jobs }) => {
        const running = jobs.filter((j) => j.status === 'running');
        setBadge('badge-jobs', running.length ? String(running.length) : '', 'busy');
        setBadge('badge-encoder', running.some((j) => j.type === 'conversion') ? '●' : '', 'busy');
      }).catch(() => {});
    }
  }

  (async () => {
    // Started on the Encoder tab: it starts loading now instead of after the
    // settings and vehicles (it shows the vehicle picked last time, else the
    // first one, as the shell will).
    const encoderFirst = /^#\/?encoder\/?$/.test(location.hash);
    if (encoderFirst) render();
    try {
      const s = await api('/api/settings', { timeoutMs: 15000 });
      state.power = s.power || null;
      $('reduce-effects').checked = Boolean(s.appearance?.reduceEffects);
      document.documentElement.classList.toggle('reduce-effects', Boolean(s.appearance?.reduceEffects));
      clockPref.h24 = Boolean(s.appearance?.clock24);
      $('clock-24').checked = clockPref.h24;
      await Promise.allSettled([loadVehicles(), loadNotes(), api('/api/auth/me', { timeoutMs: 15000 }).then((me) => {
        state.admin = me.role === 'admin';
        document.querySelector('.top-checks').hidden = !state.admin;
      })]);
    } catch {
      // shown by render
    }
    // that frame is the selected vehicle's, so it stays
    if (encoderFirst && frames.encoder && !state.vehicles.some((v) => String(v.id) === frames.encoder.dataset.vehicle)) frames.encoder.dataset.vehicle = String(current()?.id || '');
    if (LOGS_HASH.test(location.hash)) revealUntil = Date.now() + 8000;
    render();
    connect();
    // after an update: what changed, once per account (web/changelog.js)
    import('/web/changelog.js').then((cl) => cl.whatsNewOnce((builds) => openWhatsNew(`What's new`, whatsNewHtml(cl, builds)))).catch(() => {});
  })();
})();

// Footage thumbnails flip through their recording under the mouse (web/scrub.js)
import('/web/scrub.js').then((m) => m.hoverFrames(document.body, '.day-thumb, .thumb, .dh-pic')).catch(() => {});
// saved by converting, month by month, wherever a page puts a placeholder (web/savingsChart.js)
import('/web/savingsChart.js').then((m) => m.watchSavingsCharts(document.body)).catch(() => {});
// the hidden Nerd settings: tap Version seven times on the Settings page (web/nerd.js)
import('/web/nerd.js').then((m) => m.watchNerdUnlock(document.body)).catch(() => {});
