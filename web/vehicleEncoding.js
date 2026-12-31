// Encoding per vehicle: each vehicle's saved encoding settings in plain words,
// with an editor. Shared by the built-in interface and the example packs
// (a classic script: <script src="/web/vehicleEncoding.js"> or, from a
// module, import '/web/vehicleEncoding.js'), so every interface describes a
// vehicle's settings the same way. It exposes window.SentryVehicleEncoding.
//
// Where the settings live: a vehicle with automatic conversion on keeps them
// as its automatic settings (getAuto: settings.configs); one saved without
// automatic conversion is in getAuto's `saved`. Both are saved through the
// converter's own channels (setAuto, saveVehicle), which validate them like a
// manual start: replacing originals needs the confirmation tick, a separate
// folder must not overlap the footage, and so on.
(function (root) {
  'use strict';

  const CODECS = [['h265', 'H.265'], ['av1', 'AV1']];
  const SIZE_PROFILES = [['conservative', 'High quality', 5], ['balanced', 'Balanced', 20], ['aggressive', 'Smaller', 50]];
  const QUALITY_LEVELS = [['high', 'High — keeps the most detail'], ['balanced', 'Balanced'], ['small', 'Small — smallest files']];
  const VERIFY_HINT = 'Quick compares streams, length, frame count, size and driving data. Full also decodes every frame.';
  const AUTO_VERIFY_HINT = 'An automatic run uses your new choice for clips it starts checking after you save, unless it started with Full for that folder.';
  const VERIFY_WARNING = 'For groups set to Quick, the Encoder deletes the original after the lighter check. A damaged frame could go unnoticed.';
  const GROUPS = [['RecentClips', 'Recent drives'], ['SavedClips', 'Saved clips'], ['SentryClips', 'Sentry events']];
  const DEFAULT_ORDER = ['SavedClips', 'SentryClips', 'RecentClips'];
  // clips outside the three Tesla folders (imports, copies): only when chosen
  const OTHER = 'OtherClips';
  const OTHER_LABEL = 'Other folders';
  const INTERVALS = [[15, 'every 15 minutes'], [30, 'every 30 minutes'], [60, 'every hour'], [180, 'every 3 hours'], [360, 'every 6 hours'], [720, 'every 12 hours'], [1440, 'once a day']];
  const ERRORS = {
    REPLACEMENT_CONFIRMATION_REQUIRED: 'Tick the box to confirm that the originals may be replaced.',
    REPLACEMENT_UNAVAILABLE: 'This share can’t replace originals (it is read-only or does not allow it). Choose a separate folder.',
    PATH_NOT_ALLOWED: 'That folder is outside the vehicle shares and output folders.',
    PATH_OVERLAP: 'The separate folder can’t be inside the footage (or the footage inside it).',
    INVALID_PATH: 'That folder can’t be used.',
    INVALID_BITRATE: 'Enter a bitrate from 0.25 to 100 Mbps.',
    INVALID_GROUP_SELECTION: 'Pick at least one kind of clip.',
    INVALID_CONCURRENCY: 'Clips at once: a number from 1 to 64.',
    INVALID_LANES: 'The saved devices are not valid any more: set them again in the Encoder.',
    INVALID_AUTO_WINDOW: 'The time window needs a start and an end that differ.',
    SOURCE_READ_ONLY: 'This vehicle’s folder is read-only for this server, so its originals can’t be replaced. Give the server write access to it, or choose a separate folder.',
    SOURCE_UNAVAILABLE: 'The vehicle’s footage can’t be reached right now (is the share connected?).',
    AUTO_UNAVAILABLE: 'The Encoder is still starting. Try again in a moment.',
    CONVERTER_STARTING: 'The Encoder is still starting. Try again in a moment.',
    CONVERTER_FAILED: "The Encoder couldn't start",
    TOO_MANY_AUTO_SOURCES: 'Too many vehicles have saved settings.'
  };

  const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  const label = (list, id) => (list.find((x) => x[0] === id) || [])[1];
  function errorText(err) {
    if (err?.code === 'CONVERTER_FAILED') {
      const reason = err.message && err.message !== err.code ? err.message.replace(/\.$/, '') : 'Check the server log for details';
      return `${ERRORS.CONVERTER_FAILED}: ${reason}. Fix the problem, then restart the container.`;
    }
    return ERRORS[err?.code] || (err?.code && err.message === err.code ? `The server couldn't complete that request. The server log has more.` : err?.message) || 'That didn’t work.';
  }
  // an hour of the day in the chosen clock: "22:00" or "10:00 PM"
  const hour = (h, h24 = true) => (h24 ? `${String(h).padStart(2, '0')}:00` : `${h % 12 || 12}:00 ${h < 12 ? 'AM' : 'PM'}`);

  // ---------- plain words ----------

  function codecWords(config) { return label(CODECS, config.codec) || String(config.codec || '—'); }
  function sizeWords(config, { short = false } = {}) {
    if (config.profileId === 'custom') {
      const mbps = Number(config.bitrateKbps) / 1000;
      return short ? `${mbps} Mbps` : `Custom bitrate: ${mbps} Mbps`;
    }
    if (config.profileId === 'smallest') return short ? 'Smallest (CPU only)' : 'Smallest (CPU only): x265 with B-frames, peaks at 60% of the original (size varies by scene)';
    if (config.profileId === 'quality') {
      const level = (label(QUALITY_LEVELS, config.qualityLevel) || 'Balanced').split(' — ')[0];
      return short ? `Quality ${level}` : `Quality level: ${level} (size varies by scene)`;
    }
    const p = SIZE_PROFILES.find((x) => x[0] === config.profileId);
    if (!p) return String(config.profileId || '—');
    return short ? p[1] : `${p[1]} — about ${p[2]}% smaller`;
  }
  const NO_TARGET = ['custom', 'quality', 'smallest'];
  const hasTarget = (config) => !NO_TARGET.includes(config.profileId);
  const usesLanes = (config) => config.profileId !== 'smallest' && Array.isArray(config.lanes) && config.lanes.length > 0;
  function outputWords(config, { short = false } = {}) {
    if (config.outputMode === 'replace') return short ? 'Replace' : 'Replace originals (each original is backed up until its copy is checked)';
    return short ? 'Separate' : `Separate folder: ${config.destinationRoot || '—'}`;
  }
  const VERIFY_GROUPS = [...DEFAULT_ORDER, OTHER];
  const verifyName = (g) => g === OTHER ? OTHER_LABEL : g.replace('Clips', ' clips');

  // Match contracts::effective_verify_mode. Older Replace jobs could say
  // "quick" on disk, but their worker always decoded every frame.
  function verifyFor(config, group) {
    if (!VERIFY_GROUPS.includes(group)) return 'full';
    if (config?.verifyByGroup !== undefined) return config.verifyByGroup?.[group] === 'quick' ? 'quick' : 'full';
    if (config?.outputMode === 'separate' && ['quick', 'off'].includes(config.verifyMode)) return config.verifyMode;
    return 'full';
  }
  function verification(config = {}) {
    const groups = config.includedGroups || DEFAULT_ORDER;
    const verifyByGroup = Object.fromEntries(VERIFY_GROUPS.filter((g) => groups.includes(g))
      .map((g) => [g, verifyFor(config, g) === 'quick' ? 'quick' : 'full']));
    return { verifyMode: 'full', verifyByGroup };
  }
  function verifyWords(config = {}) {
    const names = { full: 'Full', quick: 'Quick', off: 'Off' };
    const groups = VERIFY_GROUPS.filter((g) => (config.includedGroups || DEFAULT_ORDER).includes(g));
    const modes = groups.map((g) => verifyFor(config, g));
    if (new Set(modes).size <= 1) return names[modes[0]] || 'Full';
    return groups.map((g, i) => `${verifyName(g)} · ${names[modes[i]]}`).join(', ');
  }
  function verifyWarning(config) {
    return config.outputMode === 'replace' && Object.values(verification(config).verifyByGroup).includes('quick') ? VERIFY_WARNING : '';
  }
  function verifyControls(config, inputClass = 'input', { manualOnly = false } = {}) {
    const { verifyByGroup } = verification(config);
    return `<div data-verification role="group" aria-label="Verification">
      ${VERIFY_GROUPS.map((g) => `<div data-verify-row="${g}"${g in verifyByGroup ? '' : ' hidden'}>
        <label style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin:6px 0">${verifyName(g)}
          <select class="${esc(inputClass)}" style="width:auto;min-width:7em" name="verify-${g}" data-verify-group="${g}">
            <option value="full">Full</option><option value="quick"${verifyByGroup[g] === 'quick' ? ' selected' : ''}>Quick</option>
          </select>
        </label></div>`).join('')}
      <p style="font-size:.9em;margin:6px 0">${VERIFY_HINT}</p>
      ${manualOnly ? '' : `<p style="font-size:.9em;margin:6px 0">${AUTO_VERIFY_HINT}</p>`}
      <p data-verify-warning role="alert" style="color:inherit;font-weight:600;border-left:3px solid #e99b34;padding-left:10px;margin:8px 0"${verifyWarning(config) ? '' : ' hidden'}>${VERIFY_WARNING}</p>
    </div>`;
  }
  function readVerification(fd, includedGroups) {
    return verification({ includedGroups, verifyByGroup: Object.fromEntries(VERIFY_GROUPS.map((g) => [g, fd.get(`verify-${g}`)])) });
  }
  function updateVerification(form, includedGroups, outputMode) {
    const verifyByGroup = {};
    for (const select of form.querySelectorAll('[data-verify-group]')) {
      const g = select.dataset.verifyGroup;
      const included = includedGroups.includes(g);
      select.closest('[data-verify-row]').hidden = !included;
      if (!included) select.value = 'full';
      else verifyByGroup[g] = select.value;
    }
    const warning = form.querySelector('[data-verify-warning]');
    if (warning) warning.hidden = !verifyWarning({ includedGroups, outputMode, verifyByGroup });
    return verifyByGroup;
  }
  function groupsWords(config) {
    const included = new Set(config.includedGroups || []);
    const order = Array.isArray(config.groupOrder) && config.groupOrder.length === 3 ? config.groupOrder : DEFAULT_ORDER;
    const names = order.filter((g) => included.has(g)).map((g) => label(GROUPS, g));
    if (included.has(OTHER)) names.push(OTHER_LABEL);
    return names.length ? names.join(' → ') : '—';
  }
  const nodeOf = (id) => (String(id).startsWith('node:') ? String(id).split('@')[0] : null);
  /** A saved lane's device in words. `devices`: the server's list, or nothing when it could not be read. */
  function deviceName(id, devices) {
    const list = (devices || []).filter(Boolean);
    const node = nodeOf(id);
    // (a whole node's lane, saved before nodes listed their GPUs, is its default device's)
    const d = list.find((x) => x.id === id) || (node === id ? list.find((x) => x.isDefault === true && nodeOf(x.id) === node) : null);
    if (d?.name) return d.name;
    if (id === 'cpu') return 'CPU';
    const short = String(id).replace(/^(node|pci):/, '').split('@')[0];
    if (!devices) return `${node ? 'A node' : 'A GPU'}, its name not available right now (${short})`;
    if (!node) return `A GPU not found on this server right now (${short})`;
    const other = list.find((x) => nodeOf(x.id) === node);
    return other ? `${other.nodeName || 'A node'}, a device not listed right now` : `A node no longer paired (${short})`;
  }
  function devicesWords(config, devices) {
    if (usesLanes(config)) {
      return config.lanes.map((l) => `${deviceName(l.device, devices)}: ${l.concurrency} at once`).join(' · ');
    }
    const n = Number(config.concurrency) || 1;
    return `${config.profileId === 'smallest' ? 'This server’s CPU' : 'This server’s default device'}, ${n} clip${n === 1 ? '' : 's'} at once`;
  }
  function windowWords(settings, h24 = true) {
    const w = settings?.window;
    if (!w) return 'any time';
    if (w.follow === 'off-peak') return 'only when electricity is off-peak';
    return `only from ${hour(w.startHour, h24)} to ${hour(w.endHour, h24)}`;
  }
  function autoWords(entry, settings, h24 = true) {
    if (!entry?.automatic) return 'Off — converts only when you start a run in the Encoder';
    return `On — checks for new clips ${label(INTERVALS, settings?.intervalMinutes) || 'every hour'}, ${windowWords(settings, h24)}`;
  }

  /** [label, words] rows for one vehicle's saved settings. `h24`: hours as "22:00", else "10:00 PM". */
  function describe(entry, settings, devices, h24 = true) {
    const c = entry.config;
    const rows = [
      ['Codec', codecWords(c)],
      ['Size', sizeWords(c)]
    ];
    if (hasTarget(c)) rows.push(['Keep clips that miss the target', c.keepOffTarget === true ? 'On — kept converted even when not smaller enough' : 'Off — the original stays when its copy misses the target']);
    else rows.push(['Always convert', c.keepLarger === true ? 'On — every clip ends up converted, even the few that come out larger' : 'Off — a clip that still isn’t smaller stays as it was']);
    rows.push(['Output', outputWords(c)], ['Verify', verifyWords(c)], ['Clip groups and order', groupsWords(c)],
      ['Devices', devicesWords(c, devices)], ['Automatic conversion', autoWords(entry, settings, h24)]);
    return rows;
  }
  /** One line for the saved settings banner. */
  function summary(config) {
    return [codecWords(config), sizeWords(config, { short: true }), outputWords(config, { short: true }), verifyWords(config)].join(' · ');
  }
  /** A folder's saved settings: { config, automatic } or null. */
  function savedFor(state, folder) {
    const auto = (state?.settings?.configs || []).find((c) => c.sourceRoot === folder);
    if (auto) return { config: auto, automatic: true };
    const saved = (state?.saved || []).find((c) => c.sourceRoot === folder);
    return saved ? { config: saved, automatic: false } : null;
  }
  /** Whether two configs convert a vehicle's clips the same way. */
  function sameSettings(a, b) {
    const key = (c) => {
      // (Smallest runs on the CPU only: its devices are kept as their total)
      const lanes = Array.isArray(c.lanes) ? c.lanes : null;
      const atOnce = !lanes ? c.concurrency : c.profileId === 'smallest' ? lanes.reduce((n, l) => n + l.concurrency, 0) : lanes.map((l) => `${l.device} ${l.concurrency}`).sort();
      return JSON.stringify([c.codec, c.profileId, c.bitrateKbps || 0, c.qualityLevel || '', c.keepOffTarget === true, c.keepLarger === true,
        c.outputMode, c.destinationRoot || '', verification(c).verifyByGroup, [...(c.includedGroups || [])].sort(), c.groupOrder || DEFAULT_ORDER, atOnce]);
    };
    return key(a) === key(b);
  }
  /** Whether an interface's schedule differs from the saved one. */
  function scheduleChanged(settings, next) {
    const key = (s) => JSON.stringify([s.intervalMinutes || 60, s.window?.follow || '', s.window?.startHour ?? '', s.window?.endHour ?? '', Boolean(s.window) && s.holdManual === true, s.keepRunning === true]);
    return key(settings || {}) !== key(next);
  }
  const folderOf = (v) => v.studioRoot || v.root;
  /** Saved settings of folders no vehicle uses: [{ config, automatic }]. */
  function unusedFolders(state, cars) {
    // (inside a vehicle's folder it may be its own, found at another depth while its share was away)
    const inside = (folder) => (cars || []).some((v) => [v.root, v.studioRoot].some((r) => r && (folder === r || folder.startsWith(`${String(r).replace(/\/+$/, '')}/`))));
    return [...(state?.settings?.configs || []).map((config) => ({ config, automatic: true })), ...(state?.saved || []).map((config) => ({ config, automatic: false }))]
      .filter((e) => !inside(String(e.config.sourceRoot || '')));
  }

  // ---------- the server ----------

  async function invoke(name, payload) {
    const res = await fetch(`/api/converter/invoke/${name}`, {
      method: 'POST', credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'sentry-six-manager' },
      body: payload === undefined ? '' : JSON.stringify(payload)
    });
    if (res.status === 401) { location.href = '/login'; throw new Error('Signed out'); }
    const data = await res.json().catch(() => null);
    if (!res.ok) throw new Error(data?.error || res.statusText);
    if (!data?.ok) throw Object.assign(new Error(data?.error?.message || data?.error?.code || 'FAILED'), { code: data?.error?.code });
    return data.value;
  }
  async function vehicles() {
    const res = await fetch('/api/vehicles', { credentials: 'same-origin', headers: { 'X-Requested-With': 'sentry-six-manager' } });
    if (!res.ok) throw new Error('Can’t load the vehicles.');
    return (await res.json()).vehicles || [];
  }

  /** The clock chosen for everyone (Settings > Appearance): true for 24 hours, null when it could not be read. */
  async function chosenClock() {
    try {
      const res = await fetch('/api/settings', { credentials: 'same-origin', headers: { 'X-Requested-With': 'sentry-six-manager' } });
      return res.ok ? Boolean((await res.json())?.appearance?.clock24) : null;
    } catch (_) { return null; }
  }

  // What setAuto needs besides one vehicle's settings: the shared schedule.
  function shared(settings, over = {}) {
    const s = settings || {};
    const window = over.window !== undefined ? over.window : (s.window || null);
    return {
      intervalMinutes: over.intervalMinutes || s.intervalMinutes || 60,
      window,
      holdManual: Boolean(window) && s.holdManual === true,
      keepRunning: s.keepRunning === true,
      openAtLogin: s.openAtLogin === true
    };
  }

  /**
   * Save one vehicle. `automatic` on: its automatic settings (setAuto);
   * off: saved only (and its automatic conversion turned off if it was on).
   */
  async function save({ state, folder, config, automatic, schedule, invoke: send = invoke }) {
    const was = savedFor(state, folder);
    if (automatic) return send('setAuto', { enabled: true, ...shared(state?.settings, schedule), config });
    let out = state;
    if (was?.automatic) {
      const others = (state.settings.configs || []).filter((c) => c.sourceRoot !== folder).length;
      out = await send('setAuto', { enabled: others > 0, ...shared(state.settings, schedule), removeSource: folder });
    }
    return send('saveVehicle', { config });
  }

  /** Forget a folder's settings, its automatic conversion turned off first. */
  async function remove({ state, folder, invoke: send = invoke }) {
    if (savedFor(state, folder)?.automatic) {
      const others = (state.settings.configs || []).filter((c) => c.sourceRoot !== folder).length;
      await send('setAuto', { enabled: others > 0, ...shared(state.settings), removeSource: folder });
    }
    return send('forgetVehicle', { forgetSource: folder });
  }

  function defaults(folder, replaceOk) {
    return {
      sourceRoot: folder, destinationRoot: null, codec: 'h265', profileId: 'balanced', networkMode: 'auto',
      outputMode: replaceOk ? 'replace' : 'separate', includedGroups: GROUPS.map((g) => g[0]), groupOrder: [...DEFAULT_ORDER],
      replacementConfirmed: false, concurrency: 5, verifyMode: 'full'
    };
  }

  // ---------- the page ----------

  const CSS = `
.ve{display:grid;gap:16px;min-width:0}
.ve-cards{display:grid;grid-template-columns:repeat(auto-fill,minmax(min(100%,420px),1fr));gap:16px;align-items:start}
.ve-cards>.ve-card{min-width:0;margin:0}
.ve-head{display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;margin-bottom:10px}
.ve-head h2,.ve-head h3{margin:0;font-size:1.1em}
.ve-tag{font-size:.78em;padding:2px 9px;border-radius:999px;border:1px solid currentColor;opacity:.85;white-space:nowrap}
.ve-tag.on{color:#3fb37f}
.ve-rows{display:grid;grid-template-columns:minmax(0,11em) minmax(0,1fr);gap:7px 14px;margin:0}
.ve-rows dt{opacity:.7;font-size:.92em}
.ve-rows dd{margin:0;overflow-wrap:anywhere}
.ve-empty{opacity:.8;margin:6px 0 12px}
.ve-actions{display:flex;gap:8px;flex-wrap:wrap;margin-top:14px}
.ve-form{display:grid;gap:14px}
.ve-form fieldset{border:0;padding:0;margin:0;display:grid;gap:8px;min-width:0}
.ve-form legend{font-weight:600;padding:0;margin-bottom:6px}
.ve-choices{display:flex;flex-wrap:wrap;gap:6px 16px}
.ve-choices label{display:inline-flex;align-items:center;gap:6px}
.ve-form .ve-field{display:grid;gap:4px;min-width:0}
.ve-form .ve-field input,.ve-form .ve-field select{max-width:100%;min-width:0;box-sizing:border-box}
.ve-hint{font-size:.88em;opacity:.75;margin:0}
.ve-order{display:grid;gap:6px;margin:0;padding:0;list-style:none}
.ve-order li{display:flex;align-items:center;gap:8px;flex-wrap:wrap}
.ve-order li span{flex:1;min-width:8em}
.ve-error{color:#e5484d;margin:0;overflow-wrap:anywhere}
.ve-line{display:flex;flex-wrap:wrap;align-items:center;gap:6px 12px;font-size:.92em;min-width:0;overflow-wrap:anywhere}
.ve-folder-warning{flex-basis:100%;min-width:0;overflow-wrap:anywhere}
.ve-folder-warning .folder-pills{display:flex;gap:.75em;flex-wrap:wrap}
.ve-folder-warning .folder-list{max-height:40vh;overflow:auto}
.ve-folder-warning pre{white-space:pre;max-height:24vh;overflow:auto;overflow-wrap:normal}
.ve-folder-warning .folder-list ul{list-style:none;padding-left:0}
.ve-folder-warning details{margin:.5em 0}
.ve-line b{overflow-wrap:anywhere}
@media (max-width:560px){.ve-rows{grid-template-columns:1fr;gap:2px}.ve-rows dd{margin-bottom:8px}}
`;
  function injectCss(doc) {
    if (doc.getElementById('ve-css')) return;
    const style = doc.createElement('style');
    style.id = 've-css';
    style.textContent = CSS;
    doc.head.append(style);
  }

  // the device list asked again after it could not be read (ms): only a few times, each makes the server look
  const DEVICE_RETRIES = [4000, 15000, 45000];

  const DEFAULT_CLASSES = { card: 'card', btn: 'btn', primary: 'btn primary', input: 'input', field: 'field', check: 'check', note: 'note', muted: 'muted' };

  /**
   * Draw the "Encoding per vehicle" view into `el`.
   * opts: classes (the interface's own class names), toast(text, bad),
   * confirm(text, { title, ok }?) -> Promise<boolean> (no title and button:
   * it asks about replacing originals), encoderHref, edit (a vehicle id to
   * open for editing), onLoadEncoder(vehicle) (optional "Open in Encoder"),
   * h24: () => bool (the interface's own 12/24-hour clock; without it the one
   * of /api/settings is read).
   */
  function mount(el, opts = {}) {
    const send = opts.scope?.invoke || invoke;
    injectCss(el.ownerDocument);
    const k = { ...DEFAULT_CLASSES, ...(opts.classes || {}) };
    const toast = opts.toast || (() => {});
    const confirmFn = opts.confirm || ((text) => Promise.resolve(window.confirm(text)));
    // (devices: null until the server's list was read)
    let state = null; let cars = []; let devices = null; let replaceOk = false;
    let devicesTimer = 0; let devicesTries = 0;
    // the devices answer and web/cpuLimits.js: how many CPU encodes run at once here
    let devicesAnswer = null; let cpuLine = null;
    // web/serverClock.js: which clock the hours run on
    let clock24 = true; let clockLine = null;
    const h24 = () => (typeof opts.h24 === 'function' ? Boolean(opts.h24()) : clock24);
    let editing = opts.edit || null; let dead = false; let draft = null;
    let retry, request = 0;

    async function show(refresh = false) {
      clearTimeout(retry);
      const id = ++request;
      try {
        const [vs, st, caps, devs, limits, clocks, chosen] = await Promise.all([
          vehicles(), send('getAuto'), send('getCapabilities').catch(() => ({})), send('devices').catch(() => null),
          import('/web/cpuLimits.js').catch(() => null), import('/web/serverClock.js').catch(() => null),
          typeof opts.h24 === 'function' ? null : chosenClock()
        ]);
        opts.scope?.check();
        if (dead || id !== request || (refresh && editing)) return;
        cars = vs; state = st; replaceOk = caps?.replacement === 'available';
        cpuLine = typeof limits?.cpuLimitLine === 'function' ? limits.cpuLimitLine : null;
        clockLine = typeof clocks?.fillServerClock === 'function' ? clocks.fillServerClock : null;
        if (chosen !== null) clock24 = chosen;
        if (devs) tookDevices(devs);
        else if (!devicesTimer) { devicesTries = 0; retryDevices(); }
        draw();
      } catch (err) {
        if (dead || id !== request || (refresh && editing)) return;
        if (refresh && !['CONVERTER_STARTING', 'CONVERTER_FAILED'].includes(err?.code)) throw err;
        el.innerHTML = `<p class="ve-error">${esc(errorText(err))}</p>`;
        if (err?.code === 'CONVERTER_STARTING') retry = setTimeout(show, 3000);
      }
    }
    function tookDevices(devs) {
      clearTimeout(devicesTimer);
      devicesTimer = 0;
      if (Array.isArray(devs.devices)) devices = devs.devices;
      devicesAnswer = devs;
    }
    // The list could not be read: the last good one stays, and it is asked again a little later.
    function retryDevices() {
      if (dead || devicesTimer || devicesTries >= DEVICE_RETRIES.length) return;
      devicesTimer = setTimeout(async () => {
        devicesTimer = 0;
        try {
          opts.scope?.check();
          const devs = await send('devices').catch(() => null);
          opts.scope?.check();
          if (dead) return;
          if (!devs) { retryDevices(); return; }
          const was = JSON.stringify(devices);
          tookDevices(devs);
          if (JSON.stringify(devices) === was) return;
          // (an open editor is not drawn again: only its line of devices)
          if (!editing) { draw(); return; }
          const line = el.querySelector('[data-ve-devices]');
          if (line && draft) line.textContent = devicesWords(draft, devices);
        } catch (_) { /* this page was left */ }
      }, DEVICE_RETRIES[devicesTries++]);
    }

    function card(v) {
      const folder = folderOf(v);
      const entry = savedFor(state, folder);
      if (editing === v.id) return editor(v, entry);
      const tag = entry ? (entry.automatic ? '<span class="ve-tag on">Automatic on</span>' : '<span class="ve-tag">Saved · automatic off</span>') : '<span class="ve-tag">Not set up</span>';
      const body = entry
        ? `<dl class="ve-rows">${describe(entry, state.settings, devices, h24()).map(([a, b]) => `<dt>${esc(a)}</dt><dd>${esc(b)}</dd>`).join('')}</dl>
          <div class="ve-actions"><button type="button" class="${k.primary}" data-ve-edit="${esc(v.id)}">Edit</button></div>`
        : `<p class="ve-empty">Not set up yet. A run you start uses the Encoder’s settings.</p>
          <div class="ve-actions"><button type="button" class="${k.primary}" data-ve-edit="${esc(v.id)}">Set up</button></div>`;
      return `<section class="${k.card} ve-card" data-ve-car="${esc(v.id)}"><div class="ve-head"><h2>${esc(v.name)}</h2>${tag}</div>${body}</section>`;
    }

    // settings left behind by a folder no vehicle uses (any more)
    function unusedCard({ config, automatic }) {
      return `<section class="${k.card} ve-card"><div class="ve-head"><h2>${esc(config.sourceRoot)}</h2><span class="ve-tag${automatic ? ' on' : ''}">${automatic ? 'Automatic on' : 'Saved · automatic off'}</span></div>
        <p class="ve-empty">No vehicle uses this folder. ${esc(summary(config))}</p>
        <div class="ve-actions"><button type="button" class="${k.btn}" data-ve-unused="${esc(config.sourceRoot)}">Remove</button></div></section>`;
    }

    function editor(v, entry) {
      const folder = folderOf(v);
      const c = draft || (entry ? { ...entry.config } : defaults(folder, replaceOk));
      if (!draft) { draft = c; draft._automatic = Boolean(entry?.automatic); draft._entry = entry; }
      const s = state.settings || {};
      const sizeValue = c.profileId;
      const order = Array.isArray(c.groupOrder) && c.groupOrder.length === 3 ? c.groupOrder : DEFAULT_ORDER;
      const included = new Set(c.includedGroups || []);
      const lanes = Array.isArray(c.lanes) && c.lanes.length;
      // (what was typed, when the form is drawn again)
      const sched = draft._schedule;
      const w = sched || s.window;
      const interval = (sched || s).intervalMinutes || 60;
      const winMode = sched ? sched.mode : !w ? 'any' : w.follow === 'off-peak' ? 'off-peak' : 'hours';
      const hours = Array.from({ length: 24 }, (_, h) => h);
      const radio = (name, value, text, checked, extra = '') => `<label class="${k.check}"><input type="radio" name="${name}" value="${esc(value)}"${checked ? ' checked' : ''}${extra}> ${text}</label>`;
      return `<section class="${k.card} ve-card" data-ve-car="${esc(v.id)}"><div class="ve-head"><h2>${esc(v.name)}</h2><span class="ve-tag">Editing</span></div>
        <form class="ve-form" data-ve-form="${esc(v.id)}" novalidate>
          <fieldset><legend>Codec</legend><div class="ve-choices">${CODECS.map(([id, t]) => radio('codec', id, t, c.codec === id)).join('')}</div></fieldset>
          <fieldset><legend>Size</legend>
            <label class="${k.field} ve-field"><span>Size or quality</span><select class="${k.input}" name="profileId">
              ${SIZE_PROFILES.map(([id, t, p]) => `<option value="${id}"${sizeValue === id ? ' selected' : ''}>${t} — about ${p}% smaller</option>`).join('')}
              <option value="quality"${sizeValue === 'quality' ? ' selected' : ''}>Quality level — size varies by scene</option>
              <option value="custom"${sizeValue === 'custom' ? ' selected' : ''}>Custom bitrate</option>
              <option value="smallest"${sizeValue === 'smallest' ? ' selected' : ''}>Smallest (CPU only): x265 with B-frames, H.265 only</option></select></label>
            <p class="${k.muted} ve-field" data-ve-show="smallest"${sizeValue === 'smallest' ? '' : ' hidden'} style="margin:0">On this server's CPU only (GPUs and nodes are not used): constant quality with B-frames, peaks capped at 60% of each clip's own bitrate.</p>
            <label class="${k.field} ve-field" data-ve-show="quality"${sizeValue === 'quality' ? '' : ' hidden'}><span>Quality level</span><select class="${k.input}" name="qualityLevel">${QUALITY_LEVELS.map(([id, t]) => `<option value="${id}"${(c.qualityLevel || 'balanced') === id ? ' selected' : ''}>${esc(t)}</option>`).join('')}</select></label>
            <label class="${k.field} ve-field" data-ve-show="custom"${sizeValue === 'custom' ? '' : ' hidden'}><span>Bitrate (Mbps)</span><input class="${k.input}" type="number" name="bitrate" min="0.25" max="100" step="0.25" inputmode="decimal" value="${c.bitrateKbps ? c.bitrateKbps / 1000 : 8}"></label>
            <label class="${k.check}" data-ve-show="target"${hasTarget(c) ? '' : ' hidden'}><input type="checkbox" name="keepOffTarget"${c.keepOffTarget === true ? ' checked' : ''}> Keep clips that miss the size target (otherwise the original stays)</label>
            <label class="${k.check}" data-ve-show="notarget"${hasTarget(c) ? ' hidden' : ''}><input type="checkbox" name="keepLarger"${c.keepLarger === true ? ' checked' : ''}> Always convert, even if larger (a clip still not smaller after two tries at a lower bitrate is kept converted instead of left as it was)</label>
          </fieldset>
          <fieldset><legend>Output</legend><div class="ve-choices">
            ${radio('outputMode', 'replace', 'Replace originals', c.outputMode === 'replace', replaceOk ? '' : ' disabled')}
            ${radio('outputMode', 'separate', 'Separate folder', c.outputMode !== 'replace')}</div>
            ${replaceOk ? '' : '<p class="ve-hint">This server can’t replace originals on this share.</p>'}
            <label class="${k.field} ve-field" data-ve-show="separate"${c.outputMode === 'replace' ? ' hidden' : ''}><span>Separate folder (on a vehicle share or an output folder)</span><input class="${k.input}" name="destinationRoot" autocomplete="off" spellcheck="false" value="${esc(c.destinationRoot || '')}" placeholder="/output/${esc(v.name)}"></label>
            <label class="${k.check}" data-ve-show="replace"${c.outputMode === 'replace' ? '' : ' hidden'}><input type="checkbox" name="replacementConfirmed"${c.outputMode === 'replace' && c.replacementConfirmed === true ? ' checked' : ''}> I understand the originals are replaced (each is backed up until its converted copy passes the checks)</label>
          </fieldset>
          <fieldset><legend>Clip groups and order</legend>
            <ol class="ve-order">${order.map((g, i) => `<li data-ve-group="${g}"><label class="${k.check}"><input type="checkbox" name="group" value="${g}"${included.has(g) ? ' checked' : ''}> ${esc(label(GROUPS, g))}</label><span></span>
              <button type="button" class="${k.btn}" data-ve-up="${g}"${i === 0 ? ' disabled' : ''} aria-label="Earlier">↑</button><button type="button" class="${k.btn}" data-ve-down="${g}"${i === 2 ? ' disabled' : ''} aria-label="Later">↓</button></li>`).join('')}</ol>
            <label class="${k.check}"><input type="checkbox" name="group" value="${OTHER}"${included.has(OTHER) ? ' checked' : ''}> ${OTHER_LABEL}</label>
            <p class="ve-hint">Converted in this order. Other folders (imports, copies) come last, and only when ticked.</p></fieldset>
          <fieldset><legend>Verification</legend>${verifyControls(c, k.input)}</fieldset>
          <fieldset><legend>Devices</legend>
            ${lanes ? `<div data-ve-show="lanes"${sizeValue === 'smallest' ? ' hidden' : ''}><p data-ve-devices>${esc(devicesWords(c, devices))}</p><p class="ve-hint">Which GPUs, CPU and nodes convert, and how many clips each converts at once, are set in the Encoder under Parallel conversions. Saving here keeps them.</p></div>` : ''}
            <div data-ve-show="count"${lanes && sizeValue !== 'smallest' ? ' hidden' : ''}><label class="${k.field} ve-field"><span>Clips at once</span><input class="${k.input}" type="number" name="concurrency" min="1" max="64" inputmode="numeric" value="${Number(c.concurrency) || 1}"></label><p class="ve-hint" data-ve-show="notsmallest"${sizeValue === 'smallest' ? ' hidden' : ''}>On this server’s default device. To use several GPUs or nodes, set them in the Encoder under Parallel conversions.</p></div>
            <p class="ve-hint" data-ve-cpulimit role="status" hidden></p>
          </fieldset>
          <fieldset><legend>Automatic conversion</legend>
            <label class="${k.check}"><input type="checkbox" name="automatic"${draft._automatic ? ' checked' : ''}> Convert new clips of ${esc(v.name)} automatically</label>
            <div data-ve-show="automatic"${draft._automatic ? '' : ' hidden'} class="ve-form">
              <label class="${k.field} ve-field"><span>How often</span><select class="${k.input}" name="intervalMinutes">${INTERVALS.map(([m, t]) => `<option value="${m}"${interval === m ? ' selected' : ''}>${t[0].toUpperCase()}${t.slice(1)}</option>`).join('')}</select></label>
              <label class="${k.field} ve-field"><span>When</span><select class="${k.input}" name="window"><option value="any"${winMode === 'any' ? ' selected' : ''}>Any time</option><option value="off-peak"${winMode === 'off-peak' ? ' selected' : ''}>Only when electricity is off-peak</option><option value="hours"${winMode === 'hours' ? ' selected' : ''}>Only between set hours</option></select></label>
              <div class="ve-choices" data-ve-show="hours"${winMode === 'hours' ? '' : ' hidden'}>
                <label class="${k.field} ve-field"><span>From</span><select class="${k.input}" name="startHour">${hours.map((h) => `<option value="${h}"${(w?.startHour ?? 1) === h ? ' selected' : ''}>${hour(h, h24())}</option>`).join('')}</select></label>
                <label class="${k.field} ve-field"><span>To</span><select class="${k.input}" name="endHour">${hours.map((h) => `<option value="${h}"${(w?.endHour ?? 6) === h ? ' selected' : ''}>${hour(h, h24())}</option>`).join('')}</select></label>
                <p class="ve-hint" style="flex:1 1 100%" data-server-clock hidden></p></div>
              <p class="ve-hint">How often and when are shared by every vehicle that converts automatically.</p>
            </div></fieldset>
          <p class="ve-error" data-ve-error hidden></p>
          <div class="ve-actions"><button type="submit" class="${k.primary}">Save</button><button type="button" class="${k.btn}" data-ve-cancel>Cancel</button>
            ${entry && !entry.automatic ? `<button type="button" class="${k.btn}" data-ve-forget="${esc(v.id)}">Forget these settings</button>` : ''}</div>
        </form></section>`;
    }

    /** The shared schedule as the form has it. */
    function scheduleIn(fd) {
      return { intervalMinutes: Number(fd.get('intervalMinutes')) || 60, mode: fd.get('window') || 'any', startHour: Number(fd.get('startHour')), endHour: Number(fd.get('endHour')) };
    }
    // the form's values back into draft (kept while redrawing the order)
    function readForm(form) {
      const fd = new FormData(form);
      const c = draft;
      c.codec = fd.get('codec') || 'h265';
      c.profileId = fd.get('profileId') || 'balanced';
      c.qualityLevel = fd.get('qualityLevel') || 'balanced';
      c._bitrate = fd.get('bitrate');
      c.keepOffTarget = fd.get('keepOffTarget') === 'on';
      c.keepLarger = fd.get('keepLarger') === 'on';
      c.outputMode = fd.get('outputMode') || 'separate';
      c.destinationRoot = String(fd.get('destinationRoot') ?? c.destinationRoot ?? '').trim() || null;
      c.replacementConfirmed = fd.get('replacementConfirmed') === 'on';
      c.includedGroups = fd.getAll('group');
      Object.assign(c, readVerification(fd, c.includedGroups));
      if (fd.has('concurrency')) c.concurrency = Number(fd.get('concurrency'));
      c._automatic = fd.get('automatic') === 'on';
      c._schedule = scheduleIn(fd);
      return c;
    }
    /** The draft with its devices as the Encoder has them now, unless the number at once was changed here. */
    function withDevices(c, now) {
      if (!now || !(usesLanes(c) || c.concurrency === c._opened?.concurrency)) return c;
      // (Smallest saved meanwhile has no devices to take)
      if (usesLanes(c) && now.profileId === 'smallest') return c;
      return { ...c, lanes: now.lanes, concurrency: now.concurrency ?? c.concurrency };
    }
    // before the form is drawn again: what was typed stays
    function keepForm(form) {
      readForm(form);
      draft.bitrateKbps = Math.round(Number(draft._bitrate || 8) * 1000);
    }

    // the payload the converter validates (exactly its keys)
    function configOf(c, folder) {
      const out = {
        sourceRoot: folder, destinationRoot: c.outputMode === 'replace' ? null : c.destinationRoot, codec: c.codec, profileId: c.profileId,
        networkMode: c.networkMode || 'auto', outputMode: c.outputMode, includedGroups: [...GROUPS.map((g) => g[0]), OTHER].filter((g) => c.includedGroups.includes(g)),
        groupOrder: [...(c.groupOrder || DEFAULT_ORDER)], replacementConfirmed: c.outputMode === 'replace' && c.replacementConfirmed === true,
        ...verification(c)
      };
      if (c.profileId === 'custom') out.bitrateKbps = Math.round(Number(c._bitrate ?? (c.bitrateKbps / 1000)) * 1000);
      if (c.profileId === 'quality') out.qualityLevel = c.qualityLevel;
      if (hasTarget(c)) out.keepOffTarget = c.keepOffTarget === true;
      else out.keepLarger = c.keepLarger === true;
      // (Smallest (CPU only) has no lanes: this server's CPU, the number at once)
      if (usesLanes(c)) out.lanes = c.lanes.map((l) => ({ device: l.device, concurrency: l.concurrency }));
      else out.concurrency = c.concurrency;
      return out;
    }

    // The converter accepts a complete config, not a patch. Compare the form
    // with the settings it opened on and keep newer choices for untouched fields.
    function editedConfig(c, folder, now) {
      const before = c._entry?.config;
      const changed = 'The saved settings changed on another page. Cancel and reopen this editor to check them before saving.';
      if (Boolean(before) !== Boolean(now)) throw new Error(changed);
      if (!now) return configOf(c, folder);
      // A different profile can change which fields are valid. A different
      // output mode can require a new confirmation before replacing originals.
      if (before.profileId !== now.profileId || before.outputMode !== now.outputMode) throw new Error(changed);
      const config = configOf(withDevices(c, now), folder);
      const initial = configOf(before, folder);
      const current = configOf(now, folder);
      for (const key of ['codec', 'bitrateKbps', 'qualityLevel', 'keepOffTarget', 'keepLarger', 'networkMode', 'destinationRoot']) {
        if (key in config && config[key] === initial[key] && key in current) config[key] = current[key];
      }
      if (config.groupOrder.join() === initial.groupOrder.join()) config.groupOrder = current.groupOrder;
      // A missing key means the folder is excluded. Don't re-enable a folder
      // removed elsewhere or put back its former Quick check after a switch to Full.
      for (const group of VERIFY_GROUPS) {
        const old = initial.verifyByGroup[group];
        const fresh = current.verifyByGroup[group];
        if (old && !fresh) delete config.verifyByGroup[group];
        else if (fresh && config.verifyByGroup[group] === old) config.verifyByGroup[group] = fresh;
      }
      config.includedGroups = [...GROUPS.map(([g]) => g), OTHER].filter((g) => g in config.verifyByGroup);
      if (!config.includedGroups.length || (verifyWarning(config) && !verifyWarning(c))) throw new Error(changed);
      return config;
    }

    function draw() {
      if (dead) return;
      const intro = opts.intro === false ? '' : `<p class="${k.muted}" style="margin:0">The settings each car's automatic shrinking uses. In the Encoder, “Load these” copies them into a run you start.${opts.encoderHref ? ` <a href="${esc(opts.encoderHref)}">Open the Encoder</a>` : ''}</p>`;
      const unused = unusedFolders(state, cars);
      el.innerHTML = `<div class="ve">${intro}${cars.length ? `<div class="ve-cards">${cars.map(card).join('')}</div>` : `<p class="ve-empty">Add a vehicle in Settings first.</p>`}${unused.length ? `<div class="ve-cards">${unused.map(unusedCard).join('')}</div>` : ''}</div>`;
      const form = el.querySelector('[data-ve-form]');
      if (form) {
        sync(form);
        // what the form opened with: only what was changed in it replaces the shared schedule
        if (!draft._opened) {
          const fd = new FormData(form);
          draft._opened = { ...scheduleIn(fd), concurrency: Number(fd.get('concurrency')) };
        }
        form.addEventListener('change', () => sync(form));
        form.addEventListener('submit', (e) => { e.preventDefault(); submit(form); });
        clockLine?.(el, { h24 });
      }
    }
    function sync(form) {
      const fd = new FormData(form);
      const show = (key, on) => form.querySelectorAll(`[data-ve-show="${key}"]`).forEach((x) => { x.hidden = !on; });
      const profile = fd.get('profileId');
      show('quality', profile === 'quality');
      show('custom', profile === 'custom');
      show('smallest', profile === 'smallest');
      show('notsmallest', profile !== 'smallest');
      // Smallest (CPU only) has no lanes: its number at once instead of the devices
      const lanes = Boolean(form.querySelector('[data-ve-show="lanes"]'));
      show('lanes', profile !== 'smallest');
      show('count', !lanes || profile === 'smallest');
      show('target', !NO_TARGET.includes(profile));
      show('notarget', NO_TARGET.includes(profile));
      // Smallest (CPU only) is an x265 setting: H.265 only
      form.querySelectorAll('input[name="codec"][value="av1"]').forEach((x) => { x.disabled = profile === 'smallest'; });
      if (profile === 'smallest') form.querySelectorAll('input[name="codec"][value="h265"]').forEach((x) => { x.checked = true; });
      // fewer CPU encodes at once here than set, and why
      const note = form.querySelector('[data-ve-cpulimit]');
      if (note) {
        const line = cpuLine ? cpuLine(devicesAnswer, { codec: fd.get('codec') || 'h265', profileId: profile, concurrency: Number(fd.get('concurrency')) || draft?.concurrency, lanes: profile !== 'smallest' && lanes ? draft?.lanes : null }) : '';
        note.textContent = line;
        note.hidden = !line;
      }
      const replace = fd.get('outputMode') === 'replace';
      show('replace', replace);
      show('separate', !replace);
      updateVerification(form, fd.getAll('group'), fd.get('outputMode'));
      show('automatic', fd.get('automatic') === 'on');
      show('hours', fd.get('window') === 'hours');
    }
    function fail(form, text) {
      const p = form.querySelector('[data-ve-error]');
      p.textContent = text;
      p.hidden = false;
      toast(text, true);
    }

    async function submit(form) {
      const v = cars.find((x) => x.id === form.dataset.veForm);
      if (!v) return;
      const folder = folderOf(v);
      const c = readForm(form);
      // the Encoder's own checks first, then the server's (the same as a start)
      if (!c.includedGroups.length) return fail(form, ERRORS.INVALID_GROUP_SELECTION);
      if (c.outputMode === 'separate' && !c.destinationRoot) return fail(form, 'Enter the separate folder, or choose Replace originals.');
      if (c.profileId === 'custom' && !(Number(c._bitrate) >= 0.25 && Number(c._bitrate) <= 100)) return fail(form, ERRORS.INVALID_BITRATE);
      if (!usesLanes(c) && !(Number.isSafeInteger(c.concurrency) && c.concurrency >= 1 && c.concurrency <= 64)) return fail(form, ERRORS.INVALID_CONCURRENCY);
      if (c.outputMode === 'replace') {
        if (!replaceOk) return fail(form, ERRORS.REPLACEMENT_UNAVAILABLE);
        if (!c.replacementConfirmed) return fail(form, ERRORS.REPLACEMENT_CONFIRMATION_REQUIRED);
        if (!(await confirmFn(`Replace originals in ${v.name}’s footage? Each original is backed up first, and a failed replacement restores that backup.${verifyWarning(c) ? `\n\n${verifyWarning(c)}` : ''}`))) return fail(form, ERRORS.REPLACEMENT_CONFIRMATION_REQUIRED);
      }
      const sch = c._schedule;
      const opened = c._opened || {};
      const schedule = {};
      if (sch.intervalMinutes !== opened.intervalMinutes) schedule.intervalMinutes = sch.intervalMinutes;
      if (sch.mode !== opened.mode || (sch.mode === 'hours' && (sch.startHour !== opened.startHour || sch.endHour !== opened.endHour))) {
        schedule.window = sch.mode === 'off-peak' ? { follow: 'off-peak' } : sch.mode === 'hours' ? { startHour: sch.startHour, endHour: sch.endHour } : null;
      }
      if (c._automatic && schedule.window && !schedule.window.follow && schedule.window.startHour === schedule.window.endHour) return fail(form, ERRORS.INVALID_AUTO_WINDOW);
      const button = form.querySelector('[type=submit]');
      button.disabled = true;
      try {
        // the schedule and the devices may have been changed in the Encoder since this form was opened
        state = await send('getAuto');
        const latest = savedFor(state, folder);
        const config = editedConfig(c, folder, latest?.config);
        const automatic = latest && c._automatic === c._entry?.automatic ? latest.automatic : c._automatic;
        state = await save({ state, folder, config, automatic, schedule, invoke: send });
        editing = null; draft = null;
        toast(`${v.name}: encoding settings saved.`);
        draw();
      } catch (err) {
        button.disabled = false;
        fail(form, errorText(err));
      }
    }

    el.addEventListener('click', async (e) => {
      const t = e.target.closest('button');
      if (!t || !el.contains(t)) return;
      const form = t.closest('form');
      if (t.dataset.veEdit) { editing = t.dataset.veEdit; draft = null; draw(); el.querySelector('[data-ve-form]')?.scrollIntoView({ block: 'nearest' }); return; }
      if (t.hasAttribute('data-ve-cancel')) { editing = null; draft = null; draw(); return; }
      const move = t.dataset.veUp || t.dataset.veDown;
      if (move && form) {
        keepForm(form);
        const order = [...(draft.groupOrder?.length === 3 ? draft.groupOrder : DEFAULT_ORDER)];
        const i = order.indexOf(move);
        const j = t.dataset.veUp ? i - 1 : i + 1;
        if (j < 0 || j > 2) return;
        [order[i], order[j]] = [order[j], order[i]];
        draft.groupOrder = order;
        draw();
        el.querySelector(`[data-ve-${t.dataset.veUp ? 'up' : 'down'}="${move}"]:not([disabled])`)?.focus();
        return;
      }
      if (t.dataset.veUnused) {
        const folder = t.dataset.veUnused;
        if (!(await confirmFn(`Remove the encoding settings of ${folder}? New clips there are no longer converted. Its footage is not touched.`, { title: 'Remove these settings?', ok: 'Remove' }))) return;
        t.disabled = true;
        try {
          // (the shared schedule as it is now, not as this page was opened with)
          state = await remove({ state: await send('getAuto'), folder, invoke: send });
          const open = el.querySelector('[data-ve-form]');
          if (open) keepForm(open);
          draw();
        } catch (err) { t.disabled = false; toast(errorText(err), true); }
        return;
      }
      if (t.dataset.veForget) {
        const v = cars.find((x) => x.id === t.dataset.veForget);
        if (!v || !(await confirmFn(`Forget ${v.name}’s saved encoding settings? The Encoder’s own settings are not changed.`, { title: 'Forget these settings?', ok: 'Forget' }))) return;
        try {
          state = await send('forgetVehicle', { forgetSource: folderOf(v) });
          editing = null; draft = null; draw();
        } catch (err) { toast(errorText(err), true); }
      }
    });

    return {
      ready: show(),
      /** Fresh data (another tab saved); an open editor is left alone. */
      async refresh() { if (!editing) await show(true); },
      destroy() { dead = true; clearTimeout(retry); clearTimeout(devicesTimer); }
    };
  }

  const lineRequests = new WeakMap();
  /**
   * The Encoder's one line for the picked vehicle: "Model 3 saved settings:
   * H.265 · Balanced · Replace · Quick  [Load these] [Encoding per vehicle]".
   * Fills nothing by itself: "Load these" calls onLoad(config).
   * opts: folder, name, href, onLoad, classes; returns the element.
   */
  async function encoderLine(host, opts) {
    injectCss(host.ownerDocument);
    const k = { ...DEFAULT_CLASSES, ...(opts.classes || {}) };
    let line = host.querySelector(':scope > .ve-line');
    if (!line) {
      line = host.ownerDocument.createElement('div');
      line.className = `ve-line ${opts.lineClass || ''}`.trim();
      host.append(line);
    }
    const request = {};
    lineRequests.set(line, request);
    const current = () => lineRequests.get(line) === request;
    let state = opts.state;
    while (!state) {
      try { state = await invoke('getAuto'); break; } catch (err) {
        if (!current()) return line;
        if (err?.code !== 'CONVERTER_FAILED' && err?.code !== 'CONVERTER_STARTING') break;
        line.textContent = errorText(err);
        if (err.code === 'CONVERTER_FAILED') return line;
        await new Promise(resolve => setTimeout(resolve, 3000));
        if (!current() || !line.isConnected) return line;
      }
    }
    if (!current()) return line; // picked another meanwhile
    const source = state?.status?.sources?.[opts.folder];
    const warning = source?.folderAccess ? await import('/web/folderWarning.js') : null;
    if (!current()) return line;
    const entry = state && opts.folder ? savedFor(state, opts.folder) : null;
    const name = esc(opts.name || 'This vehicle');
    const link = opts.href ? `<a href="${esc(opts.href)}"${opts.target ? ` target="${esc(opts.target)}"` : ''}>Encoding per vehicle</a>` : '';
    line.innerHTML = entry
      ? `<span>${name} saved settings: <b>${esc(summary(entry.config))}</b>${entry.automatic ? ' (automatic on)' : ''}</span><button type="button" class="${k.btn}" data-ve-load>Load these</button>${link}`
      : `<span>${name} has no saved encoding settings — this form is used.</span>${link}`;
    if (warning) {
      const notice = warning.folderNotice(null, source);
      if (notice.text) {
        const card = line.ownerDocument.createElement('section');
        card.className = k.card + ' ve-folder-warning';
        card.innerHTML = '<h3>' + esc(notice.title || 'Folder access') + '</h3><p>' + esc(notice.text) + '</p><div></div>';
        warning.folderControls(card.lastElementChild, esc).update(notice);
        line.append(card);
      }
    }
    line.querySelector('[data-ve-load]')?.addEventListener('click', () => opts.onLoad?.(JSON.parse(JSON.stringify(entry.config))));
    return line;
  }

  /**
   * A saved config as the example packs' Encoder form object (codec,
   * profileId, groups, groupOrder, dest, lanes by device or concurrency...).
   */
  function formFields(c, current = {}) {
    return {
      codec: c.codec, profileId: c.profileId, outputMode: c.outputMode, ...verification(c),
      keepOffTarget: c.keepOffTarget === true, keepLarger: c.keepLarger === true, groups: [...(c.includedGroups || [])],
      ...(c.bitrateKbps ? { bitrateKbps: c.bitrateKbps } : {}), ...(c.qualityLevel ? { qualityLevel: c.qualityLevel } : {}),
      ...(Array.isArray(c.groupOrder) && c.groupOrder.length === 3 ? { groupOrder: [...c.groupOrder] } : {}),
      ...(c.outputMode === 'separate' && c.destinationRoot ? { dest: c.destinationRoot } : {}),
      ...(Array.isArray(c.lanes) ? { lanes: Object.fromEntries(c.lanes.map((l) => [l.device, l.concurrency])) } : { concurrency: c.concurrency || current.concurrency || 1 })
    };
  }

  /**
   * The Encoder's remembered rows (device id → clips at once) with the number
   * the owner set last for a node (Nodes > Benchmark, "Use N at once"; the
   * devices answer's atOnce), each taken once per interface, so a row set by
   * hand afterwards stays. A row that is Off stays Off; one never set takes it
   * only with `missing`. null: nothing to change.
   */
  function withNodeCounts(ui, lanes, devices, { missing = false, storage } = {}) {
    const key = `nodeCountsSeen:${ui}`;
    const next = { ...(lanes || {}) };
    let fresh = false;
    let changed = false;
    try {
      const store = storage || globalThis.localStorage;
      const seen = JSON.parse(store.getItem(key) || '{}') || {};
      for (const d of devices || []) {
        const set = d?.atOnce;
        if (!set || !Number.isSafeInteger(set.count) || seen[d.id] === set.at) continue;
        seen[d.id] = set.at;
        fresh = true;
        // (a whole node's row, saved before nodes listed their GPUs, is its default device's)
        const node = String(d.id).split('@')[0];
        const row = d.id in next ? d.id : d.isDefault === true && node in next ? node : null;
        if (row ? !(next[row] > 0) : !missing || d.isDefault === false) continue;
        if (row) delete next[row];
        next[d.id] = set.count;
        changed = true;
      }
      if (fresh) store.setItem(key, JSON.stringify(seen));
    } catch (_) { return null; }
    return changed ? next : null;
  }

  const api = { verification, verifyControls, verifyWords, verifyWarning, readVerification, updateVerification, formFields, withNodeCounts, sizeWords, devicesWords, describe, summary, sameSettings, scheduleChanged, savedFor, unusedFolders, save, remove, defaults, mount, encoderLine, invoke, folderOf, ERRORS, errorText };
  root.SentryVehicleEncoding = api;
  if (typeof module === 'object' && module && module.exports) module.exports = api;
})(typeof globalThis !== 'undefined' ? globalThis : this);
