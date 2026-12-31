// Settings → Health, the same in every interface: checks with what to do
// about them, database snapshots (make one, restore one), log search by date
// with a download, and the support bundle. Plain markup with classes
// (sentry-health-*), colours inherited from the page.
//
//   const page = createHealthPage(el, { h24: () => bool, openDay: (vehicleId, day) => {} });   // page.destroy() when leaving
//
// openDay (optional) opens Footage on that day ("2026-12-20") of that vehicle: the day of a
// clip that will not play is then a button.
//
// Times follow the 12/24-hour clock: h24() when the interface gives it, else
// the one chosen for everyone (Settings > Appearance, /api/settings).

const CSS = `
.sentry-health{display:flex;flex-direction:column;gap:22px;font-size:14px;line-height:1.45}
.sentry-health:not(.sh-admin) [data-admin-only]{display:none}
.sentry-health section{display:flex;flex-direction:column;gap:8px}
.sentry-health h2{margin:0;font-size:17px}
.sentry-health .sh-row{display:flex;flex-wrap:wrap;gap:8px;align-items:center}
.sentry-health .sh-muted{opacity:.7}
.sentry-health .sh-btn{all:unset;box-sizing:border-box;cursor:pointer;padding:7px 12px;border-radius:7px;border:1px solid rgba(127,127,127,.45);font-weight:600;white-space:nowrap}
.sentry-health .sh-btn:hover{background:rgba(127,127,127,.14)}
.sentry-health .sh-btn:focus-visible{outline:2px solid currentColor;outline-offset:2px}
.sentry-health .sh-btn[disabled]{opacity:.5;cursor:default}
.sentry-health input,.sentry-health select{box-sizing:border-box;padding:6px 8px;border-radius:7px;border:1px solid rgba(127,127,127,.45);background:transparent;color:inherit;font:inherit;min-width:0}
.sentry-health select option{color:#111}
.sentry-health .sh-group{margin-top:6px;font-weight:700;font-size:12px;letter-spacing:.05em;text-transform:uppercase;opacity:.75}
.sentry-health .sh-check{display:grid;grid-template-columns:auto 1fr;gap:2px 10px;padding:7px 0;border-top:1px solid rgba(127,127,127,.2)}
.sentry-health .sh-chip{grid-row:span 3;align-self:start;min-width:44px;text-align:center;font-size:11px;font-weight:800;letter-spacing:.04em;padding:2px 6px;border-radius:5px;color:#fff}
.sentry-health .sh-ok{background:#1b7942}.sentry-health .sh-warn{background:#976019}.sentry-health .sh-bad{background:#c0392b}.sentry-health .sh-skip{background:#6b7280}
.sentry-health .sh-detail{opacity:.8;overflow-wrap:anywhere}
.sentry-health .sh-hint{font-size:13px;opacity:.85}
.sentry-health .sh-sum{margin:0;font-weight:700}
.sentry-health .sh-day{all:unset;cursor:pointer;text-decoration:underline;text-underline-offset:2px;white-space:nowrap}
.sentry-health .sh-day:focus-visible{outline:2px solid currentColor;outline-offset:2px}
@media (pointer:coarse){.sentry-health .sh-day{display:inline-block;padding:8px 0}}
.sentry-health table{border-collapse:collapse;width:100%}
.sentry-health td{padding:6px 8px 6px 0;border-top:1px solid rgba(127,127,127,.2);vertical-align:top}
.sentry-health .sh-log{max-height:340px;overflow:auto;font:12px/1.5 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;border:1px solid rgba(127,127,127,.3);border-radius:7px;padding:6px 8px}
.sentry-health .sh-log div{white-space:pre-wrap;overflow-wrap:anywhere}
.sentry-health .sh-log .warn{color:#d69e2e}.sentry-health .sh-log .error{color:#e05252}
`;

const esc = (t) => String(t ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
const H = { 'Content-Type': 'application/json', 'X-Requested-With': 'sentry-six-manager' };
async function api(url, opts = {}) {
  // Bound the read as well as the connection. A stalled share must not
  // hold up every vehicle. Never time out a requested restore or other write.
  const controller = !opts.method ? new AbortController() : null;
  const timer = controller && setTimeout(() => controller.abort(), 15000);
  try {
    const r = await fetch(url, { credentials: 'same-origin', signal: controller?.signal, ...opts, headers: { ...H, ...(opts.headers || {}) } });
    const d = await r.json().catch(() => ({}));
    if (controller?.signal.aborted) throw new Error('The server took too long to answer.');
    if (!r.ok) throw new Error(d.error || `That did not work (${r.status}).`);
    return d;
  } finally { clearTimeout(timer); }
}
const size = (b) => (b >= 1024 ** 3 ? `${(b / 1024 ** 3).toFixed(1)} GB` : b >= 1024 ** 2 ? `${(b / 1024 ** 2).toFixed(1)} MB` : `${Math.round((b || 0) / 1024)} KB`);
const day = (d) => { try { return new Date(`${d}T12:00:00`).toLocaleDateString(undefined, { weekday: 'short', month: 'short', day: 'numeric', year: 'numeric' }); } catch { return d; } };
// a day on this device's calendar
const iso = (t) => { const d = new Date(t); return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`; };

// the start or end of such a day as an instant: the server may be in another time zone
const instant = (d, time) => { const t = new Date(`${d}T${time}`); return d && !Number.isNaN(t.getTime()) ? t.toISOString() : ''; };

/** What a vehicle's footage check came to. Only a finished one that read every file says "all fine". */
export function footageCheckText(r) {
  const bad = (r.problems?.length || 0) + (r.more || 0);
  if (!r.checked && !r.stopped && !r.unreadable) return 'Not checked yet.';
  const left = r.stopped ? ' (not finished: the share stopped answering; it goes on by itself after a later scan)'
    : r.unreadable ? ` (${r.unreadable} could not be read: check again)`
      : r.checked < r.files ? ' (not finished, or new files since: check again)' : '';
  return `${r.checked} of ${r.files} files checked${left}: ${bad ? `${bad} will not play` : left ? 'nothing wrong found so far' : 'all fine'}`;
}

const CHIP = { ok: 'OK', warn: 'CHECK', bad: 'FAIL', skip: 'SKIP' };
/**
 * The checks as HTML: one line that says whether anything is wrong, what is wrong first (each
 * with its group, a vehicle's name for one), then every check by group. No checks: '' (never
 * "everything is working" for checks that did not run).
 */
export function checksHtml(checks) {
  const list = Array.isArray(checks) ? checks : [];
  if (!list.length) return '';
  const row = (c, where = '') => `<div class="sh-check">
      <span class="sh-chip sh-${esc(c.status)}">${CHIP[c.status] || esc(c.status)}</span><b>${esc(`${where}${c.label}`)}</b>
      ${c.detail ? `<span class="sh-detail">${esc(c.detail)}</span>` : ''}${c.hint ? `<span class="sh-hint">${esc(c.hint)}</span>` : ''}</div>`;
  const wrong = [...list.filter((c) => c.status === 'bad'), ...list.filter((c) => c.status === 'warn')];
  const sum = wrong.length ? `${wrong.length} thing${wrong.length === 1 ? ' needs' : 's need'} a look.` : list.some((c) => c.status === 'ok') ? 'Everything is working.' : '';
  const groups = new Map();
  for (const c of list) (groups.get(c.group) || groups.set(c.group, []).get(c.group)).push(c);
  return `${sum ? `<p class="sh-sum" data-sum>${sum}</p>` : ''}${wrong.length ? `<div data-wrong><div class="sh-group">Look at these first</div>${wrong.map((c) => row(c, c.group ? `${c.group}: ` : '')).join('')}</div>` : ''}${
    [...groups].map(([g, of]) => `<div class="sh-group">${esc(g)}</div>${of.map((c) => row(c)).join('')}`).join('')}`;
}

export function createHealthPage(el, { h24 = null, openDay = null } = {}) {
  let clock24 = false;
  if (typeof h24 !== 'function') api('/api/settings').then((st) => { clock24 = Boolean(st?.appearance?.clock24); if (alive && lastChecks) drawChecks(lastChecks); if (alive && lastSnaps && $('[data-confirm]')?.hidden) drawSnaps(lastSnaps); }).catch(() => {});
  const stamp = (t) => new Date(t).toLocaleString(undefined, { hour12: !(typeof h24 === 'function' ? h24() : clock24) });
  let lastChecks = null;
  let lastSnaps = null;
  // when a copy was made: two of one day are told apart by their time (its day when that is not known)
  const madeAt = (x) => (Number.isFinite(x.at) ? new Date(x.at).toLocaleString(undefined, { weekday: 'short', month: 'short', day: 'numeric', year: 'numeric', hour: 'numeric', minute: '2-digit', hour12: !(typeof h24 === 'function' ? h24() : clock24) }) : day(x.day));
  if (!document.getElementById('sentry-health-css')) {
    const style = document.createElement('style');
    style.id = 'sentry-health-css';
    style.textContent = CSS;
    document.head.appendChild(style);
  }
  const today = iso(Date.now());
  const weekAgo = iso(Date.now() - 6 * 86400000);
  el.innerHTML = `<div class="sentry-health">
    <section aria-labelledby="sh-c"><div class="sh-row"><h2 id="sh-c">Checks</h2><button type="button" class="sh-btn" data-admin-only data-run>Run the checks</button><span class="sh-muted" data-when></span></div>
      <p class="sh-muted" style="margin:0">They also run by themselves a minute after every start; what fails there shows as a bar at the top of every page.</p>
      <div data-checks><p class="sh-muted">Loading…</p></div></section>
    <section aria-labelledby="sh-f"><div class="sh-row"><h2 id="sh-f">Footage check</h2></div>
      <p class="sh-muted" style="margin:0">Finds clips that will not play: cut off when the car lost power, empty, or not video at all. Only a few bytes of each file are read; a check that a restart interrupts goes on where it was, and unchanged files are not read again.</p>
      <div data-integrity><p class="sh-muted">Loading…</p></div></section>
    <section aria-labelledby="sh-r" data-admin-only><h2 id="sh-r">Which alerts you get</h2>
      <p class="sh-muted" style="margin:0">Turn a kind off and it no longer makes a notification (it is still in the logs). The critical-update bar always shows.</p>
      <div data-rules class="sh-row"></div></section>
    <section aria-labelledby="sh-m" data-admin-only><h2 id="sh-m">Metrics for your own monitoring</h2>
      <p class="sh-muted" style="margin:0">For Prometheus, Grafana or Home Assistant on your network: free space, footage size, shares up or down, conversions, open alerts. <b>Off unless you turn it on</b>; then <code>/metrics</code> on this same address answers only with the token made here (read-only numbers and vehicle IDs derived from the original names, without paths). No new port is opened.</p>
      <div data-metrics></div></section>
    <section aria-labelledby="sh-s" data-admin-only><div class="sh-row"><h2 id="sh-s">Database snapshots</h2><button type="button" class="sh-btn" data-snap>Make one now</button></div>
      <p class="sh-muted" style="margin:0">A copy of the accounts, vehicles, settings, policies and starred moments, made every day; the newest 7 are kept in data/snapshots. Restoring one restarts the app and turns the cleanup policies off until you turn them on again; footage is not touched.</p>
      <div data-snaps></div></section>
    <section aria-labelledby="sh-l" data-admin-only><h2 id="sh-l">Logs</h2>
      <form class="sh-row" data-logform>
        <label class="sh-row">From <input type="date" name="from" value="${weekAgo}"></label>
        <label class="sh-row">to <input type="date" name="to" value="${today}"></label>
        <input type="search" name="q" placeholder="Containing…" aria-label="Containing this text" style="flex:1 1 160px">
        <select name="level" aria-label="Which lines"><option value="info">Everything</option><option value="warn">Warnings and errors</option><option value="error">Errors only</option></select>
        <button type="submit" class="sh-btn">Search</button><a class="sh-btn" data-dl href="#">Download these</a>
      </form>
      <div class="sh-log" data-log hidden></div>
      <div class="sh-row"><a class="sh-btn" href="/api/support-bundle" download>Download a support bundle</a>
        <span class="sh-muted">Logs of the last 7 days, these checks and the set-up, with footage paths, share and vehicle names, IP addresses and e-mail addresses replaced and passwords masked.</span></div>
    </section></div>`;
  const $ = (s) => el.querySelector(s);
  let alive = true;

  function drawChecks(res) {
    if (!alive) return;
    lastChecks = res;
    $('[data-when]').textContent = res?.at ? `last run ${stamp(res.at)}` : '';
    $('[data-checks]').innerHTML = checksHtml(res?.checks) || '<p class="sh-muted">No results yet.</p>';
  }
  async function runChecks(fresh) {
    const b = $('[data-run]');
    b.disabled = true;
    b.textContent = 'Checking…';
    try { drawChecks(await api(fresh ? '/api/health/run' : '/api/health', fresh ? { method: 'POST' } : {})); } catch (err) { if (alive) $('[data-checks]').innerHTML = `<p>${esc(err.message)}</p>`; }
    b.disabled = false;
    b.textContent = 'Run the checks';
  }

  function drawSnaps(list) {
    if (!alive) return;
    lastSnaps = list;
    $('[data-snaps]').innerHTML = list.length ? `<table>${list.map((x) => `<tr><td>${esc(madeAt(x))}</td><td class="sh-muted">${esc(size(x.bytes))}</td>
      <td style="text-align:right"><button type="button" class="sh-btn" data-restore="${esc(x.name)}">Restore…</button></td></tr>`).join('')}</table>
      <form class="sh-row" data-confirm hidden><span data-what></span><input type="password" name="password" autocomplete="current-password" placeholder="Your password" aria-label="Your password" required>
        <button type="submit" class="sh-btn">Restore and restart</button><button type="button" class="sh-btn" data-cancel>Cancel</button></form>`
      : '<p class="sh-muted">None yet: the first is made a minute after the app starts.</p>';
  }
  const loadSnaps = () => api('/api/snapshots').then((d) => drawSnaps(d.snapshots)).catch((err) => { if (alive) $('[data-snaps]').innerHTML = `<p>${esc(err.message)}</p>`; });
  let snapshotAction = null;
  function lockSnapshots(action) {
    snapshotAction = action;
    for (const button of el.querySelectorAll('[data-snap], [data-restore], [data-confirm] input, [data-confirm] [type=submit]')) {
      button.disabled = Boolean(action);
    }
    const cancel = $('[data-cancel]');
    if (cancel) cancel.disabled = Boolean(action?.sent);
  }

  function logQuery(download) {
    const f = new FormData($('[data-logform]'));
    const q = new URLSearchParams({ from: instant(f.get('from'), '00:00:00'), to: instant(f.get('to'), '23:59:59.999'), q: f.get('q') || '', level: f.get('level') || 'info' });
    if (download) q.set('download', '1');
    return `/api/logs/search?${q}`;
  }
  async function searchLogs() {
    const box = $('[data-log]');
    box.hidden = false;
    box.textContent = 'Searching…';
    try {
      const { lines } = await api(logQuery(false));
      box.innerHTML = lines.length ? lines.slice(0, 500).map((l) => `<div class="${esc(l.level)}">${esc(stamp(l.at))} ${esc(l.level.toUpperCase())} [${esc(l.scope)}] ${esc(l.message)}</div>`).join('')
        + (lines.length > 500 ? `<div class="sh-muted">… ${lines.length - 500} more: download them.</div>` : '') : '<div class="sh-muted">No lines match.</div>';
    } catch (err) { box.textContent = err.message; }
  }

  el.addEventListener('click', async (e) => {
    if (e.target.closest('[data-run]')) { runChecks(true); return; }
    if (e.target.closest('[data-snap]')) {
      if (!alive || snapshotAction) return;
      lockSnapshots({ sent: true });
      try { drawSnaps((await api('/api/snapshots', { method: 'POST' })).snapshots); } catch (err) { alert(err.message); }
      finally { if (alive) lockSnapshots(null); }
      return;
    }
    const r = e.target.closest('[data-restore]');
    if (r) {
      if (!alive || snapshotAction) return;
      const form = $('[data-confirm]');
      form.password.value = '';
      form.password.setCustomValidity('');
      form.hidden = false;
      form.dataset.name = r.dataset.restore;
      form.querySelector('[data-what]').textContent = `Restore ${r.closest('tr').cells[0].textContent}? Changes since then (accounts, settings, stars) are lost, and accounts, their roles and passwords are those of that day. Two-step sign-in, the security rules and bans stay as they are now, and helper servers removed since then stay removed. Devices signed out since then stay signed out; one that signed in since then signs in again. Cleanup policies are turned off: check them afterwards, then turn them on again.`;
      form.querySelector('input').focus();
      return;
    }
    if (e.target.closest('[data-cancel]')) {
      if (!alive || snapshotAction?.sent) return;
      lockSnapshots(null);
      const form = $('[data-confirm]');
      form.hidden = true;
      form.password.value = '';
      return;
    }
    if (e.target.closest('[data-dl]')) { e.preventDefault(); location.href = logQuery(true); }
  });
  el.addEventListener('submit', async (e) => {
    e.preventDefault();
    if (e.target.matches('[data-logform]')) { searchLogs(); return; }
    if (e.target.matches('[data-confirm]')) {
      const form = e.target;
      const name = form.dataset.name;
      if (!alive || snapshotAction || form.hidden || !name || form !== $('[data-confirm]')) return;
      const action = { sent: false };
      const password = form.password;
      lockSnapshots(action);
      try {
        await api('/api/auth/confirm', { method: 'POST', body: JSON.stringify({ password: password.value }) });
        if (!alive || snapshotAction !== action) return;
        if (form !== $('[data-confirm]') || form.hidden) return lockSnapshots(null);
        action.sent = true;
        lockSnapshots(action);
        await api(`/api/snapshots/${encodeURIComponent(name)}/restore`, { method: 'POST' });
        form.innerHTML = '<b>Restoring: the app restarts and this page reloads in about 15 seconds.</b>';
        setTimeout(() => location.reload(), 15000);
      } catch (err) {
        if (!alive || snapshotAction !== action) return;
        lockSnapshots(null);
        password.setCustomValidity(err.message);
        password.reportValidity();
        setTimeout(() => password.setCustomValidity(''), 3000);
      }
    }
  });

  // ---- footage check, per vehicle
  let vehicles = [];
  const polls = new Map();
  // the vehicles whose check ran at the last good read: one failed read does not end the polling
  const checking = new Set();
  async function drawIntegrity() {
    if (!alive) return;
    const rows = await Promise.all(vehicles.map(async (v) => {
      let r = null;
      try { r = await api(`/api/vehicles/${encodeURIComponent(v.id)}/integrity`); } catch { /* shown as unknown */ }
      return { v, r };
    }));
    if (!alive) return;
    $('[data-integrity]').innerHTML = rows.map(({ v, r }) => {
      const busy = r?.running;
      if (r) checking[busy ? 'add' : 'delete'](v.id);
      const state = !r ? 'Could not be read.' : busy ? `Checking: ${r.done} of ${r.total} files…`
        : r.problems?.length ? `<b>${esc(footageCheckText(r))}</b>` : esc(footageCheckText(r));
      // (the other cameras of that minute are files of their own)
      const next = r?.problems?.length && openDay ? '<p class="sh-muted" style="margin:0">Press a day to open it in Footage. The other cameras of that minute may still play. An administrator can move the recording to the Recycle Bin from there.</p>' : '';
      const dayCell = (p) => (openDay && /^\d{4}-\d{2}-\d{2}$/.test(p.day || '') ? `<button type="button" class="sh-day" data-open-day="${esc(p.day)}" data-of="${esc(v.id)}" aria-label="Open ${esc(p.day)} in Footage">${esc(p.day)}</button>` : esc(p.day || ''));
      const list = r?.problems?.length ? `${next}<table>${r.problems.slice(0, 100).map((p) => `<tr><td>${dayCell(p)}</td><td>${esc(p.rel.split('/').pop())}</td><td class="sh-muted">${esc(p.problem)}</td></tr>`).join('')}</table>${r.problems.length + (r.more || 0) > 100 ? '<p class="sh-muted">… and more.<span data-admin-only> <a href="/api/support-bundle" download>Download a support bundle</a> for the full list (broken-clips.txt).</span></p>' : ''}` : '';
      if (checking.has(v.id) && !polls.has(v.id)) polls.set(v.id, setTimeout(() => { polls.delete(v.id); drawIntegrity(); }, r ? 2000 : 5000));
      return `<div class="sh-group">${esc(v.name)}</div><div class="sh-row"><span>${state}</span><button type="button" class="sh-btn" data-admin-only data-check="${esc(v.id)}"${busy ? ' disabled' : ''}>${r?.checked ? 'Check again' : 'Check now'}</button></div>${list}`;
    }).join('') || '<p class="sh-muted">No vehicles yet.</p>';
  }
  el.addEventListener('click', async (e) => {
    const b = e.target.closest('[data-check]');
    if (!b) return;
    b.disabled = true;
    try { await api(`/api/vehicles/${encodeURIComponent(b.dataset.check)}/integrity`, { method: 'POST' }); } catch (err) { alert(err.message); }
    drawIntegrity();
  });
  el.addEventListener('click', (e) => {
    const b = e.target.closest('[data-open-day]');
    if (b) openDay?.(b.dataset.of, b.dataset.openDay);
  });
  api('/api/vehicles').then((d) => { vehicles = d.vehicles || []; drawIntegrity(); }).catch(() => { if (alive) $('[data-integrity]').innerHTML = '<p class="sh-muted">Could not load the vehicles.</p>'; });

  // ---- notification rules
  const RULES = { share: 'Footage share offline or read-only', storage: 'Share running out of space', server: 'Server hardware (temperatures, disks, memory)', health: 'Startup check failures', conversion: 'Conversions that fail, or stay paused for a day', update: 'New versions', archive: 'Footage the car recorded that has not reached the share (Sentry USB archive gaps)' };
  async function drawRules() {
    let d;
    try { d = await api('/api/notification-rules'); } catch (err) { $('[data-rules]').textContent = err.message; return; }
    if (!alive) return;
    $('[data-rules]').innerHTML = d.rules.map((r) => `<label class="sh-row" style="flex:1 1 260px"><input type="checkbox" data-rule="${esc(r.kind)}"${r.on ? ' checked' : ''}> ${esc(RULES[r.kind] || r.kind)}</label>`).join('');
  }
  el.addEventListener('change', async (e) => {
    if (!e.target.matches('[data-rule]')) return;
    // only the one changed: this page may be older than another one's changes
    const rules = { [e.target.dataset.rule]: e.target.checked };
    try {
      const now = await api('/api/notification-rules', { method: 'PUT', body: JSON.stringify({ rules }) });
      for (const r of now.rules || []) {
        const tick = el.querySelector(`[data-rule="${r.kind}"]`);
        if (tick) tick.checked = r.on;
      }
    } catch (err) { alert(err.message); drawRules(); }
  });

  // ---- metrics (opt-in)
  async function drawMetrics(token = null) {
    let d;
    try { d = await api('/api/metrics/settings'); } catch (err) { $('[data-metrics]').textContent = err.message; return; }
    if (!alive) return;
    const url = `${location.origin}/metrics`;
    $('[data-metrics]').innerHTML = d.enabled
      ? `<p><b>On.</b> ${token ? `Your token (shown once; keep it like a password):<br><code style="user-select:all">${esc(token)}</code></p>
          <p class="sh-muted">Prometheus:</p><pre class="sh-log" style="max-height:none">- job_name: sentry-manager\n  scheme: ${esc(location.protocol.replace(':', ''))}\n  static_configs: [{ targets: ['${esc(location.host)}'] }]\n  authorization: { credentials: '${esc(token)}' }${location.protocol === 'https:' ? '\n  tls_config: { insecure_skip_verify: true }  # or the CA from Settings → Security' : ''}</pre>`
        : `Scraped at <code>${esc(url)}</code> with the token made when it was turned on.</p>`}
        <div class="sh-row"><button type="button" class="sh-btn" data-metrics-on>New token</button><button type="button" class="sh-btn" data-metrics-off>Turn off</button></div>`
      : '<p class="sh-muted">Off.</p><div class="sh-row"><button type="button" class="sh-btn" data-metrics-on>Turn on…</button></div>';
  }
  async function metricsAction(path) {
    try { return await api(path, { method: 'POST' }); } catch (err) {
      if (/password/i.test(err.message)) {
        const pw = prompt('Enter your password to confirm:');
        if (!pw) return null;
        try { await api('/api/auth/confirm', { method: 'POST', body: JSON.stringify({ password: pw }) }); return await api(path, { method: 'POST' }); } catch (e2) { alert(e2.message); return null; }
      }
      alert(err.message);
      return null;
    }
  }
  el.addEventListener('click', async (e) => {
    if (e.target.closest('[data-metrics-on]')) { const d = await metricsAction('/api/metrics/enable'); if (d) drawMetrics(d.token); }
    if (e.target.closest('[data-metrics-off]')) { if (await metricsAction('/api/metrics/disable')) drawMetrics(); }
  });
  // Show read-only checks immediately. Only request or expose management tools
  // once this session is known to be an administrator.
  api('/api/auth/me').then((me) => {
    if (!alive || me.role !== 'admin') return;
    $('.sentry-health').classList.add('sh-admin');
    drawRules();
    drawMetrics();
    loadSnaps();
  }).catch(() => {});
  runChecks(false);
  return { destroy() { alive = false; for (const t of polls.values()) clearTimeout(t); el.innerHTML = ''; } };
}
