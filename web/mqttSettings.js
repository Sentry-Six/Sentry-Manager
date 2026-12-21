// Settings → Home Assistant, the same in every interface (admins only: /api/mqtt
// answers nobody else). The broker to connect to (usually the Mosquitto add-on
// in Home Assistant), which controls Home Assistant may use, and whether the
// car's data is sent; the connection's state, read again every few seconds.
// Plain markup (sentry-mqtt-*), colours inherited; the interface passes its own
// button and input classes.
//
//   const m = createMqttSettings(el, { cls: { btn, primary, input } });
//   m.destroy();

const STYLE = `
.sentry-mqtt{display:flex;flex-direction:column;gap:18px;font-size:14px;line-height:1.5;min-width:0}
.sentry-mqtt section{display:flex;flex-direction:column;gap:10px;min-width:0}
.sentry-mqtt h3{margin:0;font-size:15.5px}
.sentry-mqtt p{margin:0}
.sentry-mqtt .sm-muted{opacity:.74}
.sentry-mqtt .sm-small{font-size:12.5px}
.sentry-mqtt .sm-grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(180px,1fr));gap:10px 14px}
.sentry-mqtt label.sm-f{display:flex;flex-direction:column;gap:4px;font-size:13px;font-weight:600;min-width:0}
.sentry-mqtt .sm-in{box-sizing:border-box;padding:7px 9px;border-radius:7px;border:1px solid rgba(127,127,127,.45);background:transparent;color:inherit;font:inherit;width:100%;min-width:0}
.sentry-mqtt .sm-check{display:flex;gap:10px;align-items:flex-start;cursor:pointer}
.sentry-mqtt .sm-check input{margin:3px 0 0;flex:none;width:17px;height:17px;accent-color:currentColor}
.sentry-mqtt .sm-check small{display:block;opacity:.74;font-size:12.5px;margin-top:2px;font-weight:400}
.sentry-mqtt .sm-btn{all:unset;box-sizing:border-box;cursor:pointer;padding:7px 12px;border-radius:7px;border:1px solid rgba(127,127,127,.45);font-weight:600;white-space:nowrap}
.sentry-mqtt .sm-btn:hover{background:rgba(127,127,127,.14)}
.sentry-mqtt .sm-btn:focus-visible{outline:2px solid currentColor;outline-offset:2px}
.sentry-mqtt [disabled]{opacity:.5;cursor:default}
.sentry-mqtt .sm-row{display:flex;flex-wrap:wrap;gap:8px 12px;align-items:center}
.sentry-mqtt .sm-state{padding:10px 12px;border-radius:9px;border:1px solid rgba(127,127,127,.3);display:flex;gap:10px;align-items:center}
.sentry-mqtt .sm-dot{width:10px;height:10px;border-radius:50%;flex:none;background:#999}
.sentry-mqtt .sm-dot.ok{background:#2fa56a}.sentry-mqtt .sm-dot.bad{background:#e5484d}.sentry-mqtt .sm-dot.wait{background:#e0a030}
.sentry-mqtt .sm-err{color:#e5484d}.sentry-mqtt .sm-ok{color:#2fa56a}
.sentry-mqtt details summary{cursor:pointer;font-weight:600}
.sentry-mqtt fieldset{border:0;margin:0;padding:0;display:flex;flex-direction:column;gap:10px;min-width:0}
`;

const HEADERS = { 'X-Requested-With': 'sentry-six-manager' };

const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);

async function call(method, body) {
  const res = await fetch('/api/mqtt', { method, credentials: 'same-origin', headers: { ...HEADERS, ...(body ? { 'Content-Type': 'application/json' } : {}) }, body: body ? JSON.stringify(body) : undefined });
  const out = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(out.error || out.message || `The server answered ${res.status}.`);
  return out;
}

/** The connection's state in words: [dot class, text]. */
export function stateText(st, enabled) {
  if (!enabled || !st || st.state === 'off') return ['', 'Off.'];
  if (st.state === 'connected') {
    const n = Number(st.entities);
    return ['ok', `Connected${Number.isFinite(n) ? `: ${n} entit${n === 1 ? 'y' : 'ies'} on ${st.devices} device${st.devices === 1 ? '' : 's'} in Home Assistant` : ''}.`];
  }
  if (st.state === 'error') return ['bad', `Not connected: ${st.error || 'the broker cannot be reached'}. Trying again by itself.`];
  return ['wait', 'Connecting…'];
}

function check(name, label, hint, on) {
  return `<label class="sm-check"><input type="checkbox" name="${name}"${on ? ' checked' : ''}><span>${label}${hint ? `<small>${hint}</small>` : ''}</span></label>`;
}

export function createMqttSettings(el, { cls = {} } = {}) {
  if (!document.getElementById('sentry-mqtt-style')) {
    const st = document.createElement('style');
    st.id = 'sentry-mqtt-style';
    st.textContent = STYLE;
    document.head.appendChild(st);
  }
  const btn = (extra = '') => `${cls.btn || ''} sm-btn ${extra}`.trim();
  const input = `${cls.input || ''} sm-in`.trim();
  let alive = true;
  let timer = null;
  let cur = null;
  const root = document.createElement('div');
  root.className = 'sentry-mqtt';
  el.replaceChildren(root);

  function draw() {
    const s = cur.settings;
    root.innerHTML = `
      <p class="sm-muted">Show Sentry Manager in Home Assistant: the server and each vehicle appear as devices by themselves (MQTT discovery), with their footage, shares, conversions, alerts and updates, and the controls you allow. Home Assistant needs an MQTT broker, usually the Mosquitto add-on with the MQTT integration.</p>
      <div class="sm-state" role="status" aria-live="polite"><span class="sm-dot" data-dot></span><span data-state></span></div>
      <form class="sentry-mqtt" novalidate>
        ${check('enabled', 'Connect to Home Assistant', '', s.enabled)}
        <fieldset data-when-on>
          <div class="sm-grid">
            <label class="sm-f">Broker<input class="${input}" name="host" value="${esc(s.host)}" placeholder="homeassistant.local" autocomplete="off" spellcheck="false"></label>
            <label class="sm-f">Port<input class="${input}" name="port" type="number" inputmode="numeric" min="1" max="65535" value="${esc(s.port)}"></label>
            <label class="sm-f">User name<input class="${input}" name="username" value="${esc(s.username)}" autocomplete="off" spellcheck="false"></label>
            <label class="sm-f">Password<input class="${input}" name="password" type="password" value="" autocomplete="new-password" placeholder="${s.passwordSet ? 'unchanged' : 'none'}"></label>
          </div>
          ${s.passwordSet ? check('clearPassword', 'Remove the saved password', '', false) : ''}
          ${check('tls', 'Use TLS', 'For a broker with a certificate from a public authority (usually port 8883). Leave off for the Mosquitto add-on on your own network (port 1883).', s.tls)}
          <h3>What Home Assistant may do</h3>
          <p class="sm-small sm-muted">Everything is shown either way. Nothing that deletes footage or empties the Recycle Bin is ever a control.</p>
          ${check('c_conversions', 'Conversions', 'Pause and resume, automatic conversion on or off, clips at once, check for new footage now.', s.controls?.conversions)}
          ${check('c_vehicles', 'Vehicles', 'Scan now, reconnect a share.', s.controls?.vehicles)}
          ${check('c_maintenance', 'Maintenance', 'Run the health check, check for updates, clear finished jobs.', s.controls?.maintenance)}
          ${check('carData', 'Send the car’s data', 'From the CAN Bridge: speed, battery, range, charging, temperatures, tires and the car’s location.', s.carData)}
          <details><summary>Topics</summary>
            <div class="sm-grid" style="margin-top:10px">
              <label class="sm-f">Discovery prefix<input class="${input}" name="prefix" value="${esc(s.prefix)}" spellcheck="false"></label>
              <label class="sm-f">This server's topic<input class="${input}" name="base" value="${esc(s.base)}" spellcheck="false"></label>
            </div>
            <p class="sm-small sm-muted" style="margin-top:6px">Home Assistant listens on <code>homeassistant</code> unless you changed it. Give each server its own topic when two share a broker.</p>
          </details>
        </fieldset>
        <div class="sm-row"><button class="${btn(cls.primary || '')}" type="submit">Save</button><span class="sm-small" data-msg role="status"></span></div>
      </form>`;
    const form = root.querySelector('form');
    const toggle = () => {
      root.querySelector('[data-when-on]').disabled = !form.enabled.checked;
    };
    form.enabled.addEventListener('change', toggle);
    toggle();
    form.addEventListener('submit', async (e) => {
      e.preventDefault();
      const msg = root.querySelector('[data-msg]');
      const b = form.querySelector('button[type=submit]');
      const body = {
        enabled: form.enabled.checked,
        host: form.host.value.trim(),
        port: Number(form.port.value),
        username: form.username.value.trim(),
        tls: form.tls.checked,
        carData: form.carData.checked,
        prefix: form.prefix.value.trim(),
        base: form.base.value.trim(),
        controls: { conversions: form.c_conversions.checked, vehicles: form.c_vehicles.checked, maintenance: form.c_maintenance.checked },
      };
      if (form.password.value) body.password = form.password.value;
      else if (form.clearPassword?.checked) body.password = '';
      b.disabled = true;
      msg.className = 'sm-small';
      msg.textContent = 'Saving…';
      try {
        cur = await call('PUT', body);
        if (!alive) return;
        draw();
        const m = root.querySelector('[data-msg]');
        m.className = 'sm-small sm-ok';
        m.textContent = 'Saved.';
      } catch (err) {
        if (!alive) return;
        b.disabled = false;
        msg.className = 'sm-small sm-err';
        msg.textContent = err.message;
      }
    });
    showState();
  }

  function showState() {
    const [dot, text] = stateText(cur.status, cur.settings.enabled);
    const d = root.querySelector('[data-dot]');
    if (!d) return;
    d.className = `sm-dot ${dot}`;
    root.querySelector('[data-state]').textContent = text;
  }

  async function poll() {
    // (an interface that replaced the page without calling destroy: stop with it)
    if (!root.isConnected) alive = false;
    if (!alive) return;
    try {
      const got = await call('GET');
      if (!alive) return;
      cur.status = got.status;
      showState();
    } catch {
      /* the next poll tries again */
    }
    if (alive) timer = setTimeout(poll, 4000);
  }

  root.innerHTML = '<p class="sm-muted" role="status">Reading the Home Assistant settings…</p>';
  call('GET')
    .then((got) => {
      if (!alive) return;
      cur = got;
      draw();
      timer = setTimeout(poll, 4000);
    })
    .catch((err) => {
      if (alive) root.innerHTML = `<p role="alert" class="sm-err">${esc(err.message)}</p>`;
    });

  return {
    destroy() {
      alive = false;
      clearTimeout(timer);
    },
  };
}
