// The running version as people see it, the same in every interface:
// "Build 128 · Nov 11, 2026". The build number is the Image workflow's run
// number (BUILD_INFO.json `build`, server/buildInfo.js); it only ever goes
// up, so "Build 128" tells how old a copy is at a glance. The full commit is
// only in the tooltip (and in the support bundle and /api/system). An image
// from before build numbers shows its short commit; a copy built from source
// shows `none`. Plain text: the caller escapes it.

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/** A build number, or null. */
export function buildNumber(value) {
  const n = Number(String(value ?? '').replace(/^build-/i, ''));
  return Number.isSafeInteger(n) && n > 0 ? n : null;
}

/** "Nov 11, 2026" (the UTC day, as the build recorded it), or '' without a date. */
export function buildDate(iso) {
  const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(String(iso || ''));
  if (!m || Number(m[2]) < 1 || Number(m[2]) > 12) return '';
  return `${MONTHS[Number(m[2]) - 1]} ${Number(m[3])}, ${m[1]}`;
}

/**
 * The running copy: "Build 128 · Nov 11, 2026"; "cb593ca · built Nov 11, 2026"
 * for an image without a number; `none` (with "· built <date>" when it has
 * one) for a copy built from source. `v` is BUILD_INFO (/api/system `version`)
 * or /api/updates `current`.
 */
export function buildText(v, none = 'built from source') {
  const n = buildNumber(v?.build);
  const day = buildDate(v?.builtAt);
  if (n) return `Build ${n}${day ? ` · ${day}` : ''}`;
  const sha = v?.sha ? String(v.sha).slice(0, 7) : '';
  return `${sha || none}${day ? ` · built ${day}` : ''}`;
}

/** The tooltip: the full commit (and the tag), or '' without one. */
export function buildTip(v, tag = v?.tag) {
  if (!v?.sha) return '';
  return `Commit ${v.sha}${tag ? ` · image tag ${tag}` : ''}`;
}

/** "Build 1" for one build, else "N builds". */
const builds = (n) => `${n} build${n === 1 ? '' : 's'}`;

/**
 * Settings > Updates, when both builds have numbers and a newer one is out:
 * "Build 131 is out: you have Build 128 (3 builds behind)". null otherwise.
 * `u` is /api/updates.
 */
export function behindText(u) {
  const mine = buildNumber(u?.current?.build);
  const latest = buildNumber(u?.latest?.build);
  if (!mine || !latest || latest <= mine) return null;
  return `Build ${latest} is out: you have Build ${mine} (${builds(latest - mine)} behind)`;
}

/** The newest image on the tag: "Build 131 · published Nov 12, 2026" (the short commit for one without a number). */
export function latestText(l) {
  if (!l) return '';
  const n = buildNumber(l.build);
  const day = buildDate(l.created);
  const name = n ? `Build ${n}` : l.revision ? String(l.revision).slice(0, 7) : '';
  return `${name ? `${name} · ` : ''}published ${day || '?'}`;
}

/** The newest image's tooltip: its full commit, or ''. */
export function latestTip(l) {
  return l?.revision ? `Commit ${l.revision}` : '';
}

/** A server line's version part: "Build 128" as it is, "version 2026.26.35" (or `prefix` + it) otherwise. */
export function hostVersion(version, prefix = 'version ') {
  if (!version) return '';
  return /^Build \d/.test(String(version)) ? String(version) : `${prefix}${version}`;
}

/**
 * Settings > Updates, while a newer build is out: what it brings, read by the
 * update check from that build's own changelog (`u.latest.notes`, newest
 * first). An HTML <details> (escaped here), or '' when there is nothing to show.
 * `cls` names the interface's own classes: { details, list }.
 */
export function comingHtml(u, cls = {}) {
  const notes = u?.updateAvailable && Array.isArray(u?.latest?.notes) ? u.latest.notes.filter((b) => buildNumber(b?.build) && Array.isArray(b.changes) && b.changes.length) : [];
  if (!notes.length) return '';
  const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
  const label = { new: 'New', improved: 'Improved', fixed: 'Fixed', security: 'Security' };
  const order = Object.keys(label);
  const count = notes.reduce((n, b) => n + b.changes.length, 0);
  const what = notes.length === 1 ? `Build ${buildNumber(notes[0].build)}` : `Builds ${buildNumber(notes[notes.length - 1].build)}–${buildNumber(notes[0].build)}`;
  const body = notes.map((b) => {
    const items = [...b.changes].sort((x, y) => order.indexOf(x.type) - order.indexOf(y.type)).map((c) => `<li><b>${esc(label[c.type] || 'Changed')}:</b> ${esc(c.text)}</li>`).join('');
    return `<p><b>Build ${buildNumber(b.build)}</b>${b.title ? ` · ${esc(b.title)}` : ''}</p><ul${cls.list ? ` class="${esc(cls.list)}"` : ''}>${items}</ul>`;
  }).join('');
  return `<details${cls.details ? ` class="${esc(cls.details)}"` : ''} data-coming><summary>What ${what} ${notes.length === 1 ? 'brings' : 'bring'} (${count} change${count === 1 ? '' : 's'})</summary>${body}</details>`;
}

/**
 * Settings > Updates: how to install a new build, as HTML (escaped here): the command with a Copy
 * button, and a fold-out for the systems where it is another (the same steps as docs/USER-GUIDE.md,
 * "Updating"). '' for a copy built from source, which has no image. `u` is /api/updates; `cls` names
 * the interface's own classes: { btn, details }. Call wireUpdateHow(root) after drawing it.
 */
export function updateHowHtml(u, cls = {}) {
  if (!u?.image) return '';
  const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
  const line = (cmd, what) => `<span data-update-line style="display:flex;flex-wrap:wrap;align-items:center;gap:6px 10px;margin:6px 0"><code style="min-width:0;overflow-wrap:anywhere">${esc(cmd)}</code><button type="button"${cls.btn ? ` class="${esc(cls.btn)}"` : ''} data-update-copy aria-label="Copy the command ${esc(what)}">Copy</button><span data-update-copied role="status"></span></span>`;
  // (the image and tag this copy runs: someone may have pinned another tag)
  const image = `${u.image}:${u.tag || 'latest'}`;
  return `<div data-update-how>In the folder where you set up Sentry Manager, run:${line('docker compose pull && docker compose up -d', 'for Linux and Unraid')}
    <details${cls.details ? ` class="${esc(cls.details)}"` : ''}><summary>Synology, TrueNAS, Windows</summary><ul style="margin:8px 0 0;padding-left:20px">
      <li><b>Synology:</b> the same, with sudo:${line('sudo docker compose pull && sudo docker compose up -d', 'for Synology')}</li>
      <li><b>Windows:</b> in PowerShell, one after the other:${line('docker compose pull', 'for Windows, first')}${line('docker compose up -d', 'for Windows, second')}</li>
      <li><b>TrueNAS:</b> in System &gt; Shell run this (it asks for your TrueNAS password):${line(`sudo docker pull ${image}`, 'for TrueNAS')}then under Apps &gt; Installed &gt; sentry-manager press Stop, then Start.</li></ul></details></div>`;
}

/** Makes the Copy buttons of updateHowHtml in `root` work. */
export function wireUpdateHow(root) {
  root?.querySelectorAll?.('[data-update-copy]').forEach((button) => button.addEventListener('click', async () => {
    const row = button.closest('[data-update-line]');
    const code = row.querySelector('code');
    const say = (text) => { row.querySelector('[data-update-copied]').textContent = text; };
    try {
      await navigator.clipboard.writeText(code.textContent);
      say('Copied.');
    } catch {
      // no clipboard on plain http, usual at home: select it, which the older way of copying needs too
      const range = document.createRange();
      range.selectNodeContents(code);
      const chosen = getSelection();
      chosen.removeAllRanges();
      chosen.addRange(range);
      let copied = false;
      try { copied = document.execCommand('copy'); } catch { /* by hand */ }
      say(copied ? 'Copied.' : 'Selected: now copy it.');
    }
  }));
}
