'use strict';

// Small helpers of web/ that every interface uses: the server's clock, where an alert leads, how
// to install a build, the words about cleanup, the checks of Health, the sign-in's code page and
// the bar after an update.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8');
const load = (rel) => import(pathToFileURL(path.join(ROOT, rel)).href);
const tick = () => new Promise((r) => setImmediate(r));

// ---------- the server's clock ----------
test('the hours say which clock they run on, and how far it is from this device', async () => {
  const { serverClockText } = await load('web/serverClock.js');
  const at = Date.UTC(2026, 0, 15, 20, 14);
  const text = (zone, mine, h24) => serverClockText(zone, { at, mine, h24 }).replace(/\u202f/g, ' ');
  assert.match(text('UTC', 'America/Chicago'), /^Server time \(UTC\), now 8:14 PM\. That is 6 hours ahead of this device\. .*TZ=America\/Chicago in \.env/);
  assert.match(text('UTC', 'America/Chicago', true), /now 20:14\./);
  assert.match(text('America/Chicago', 'UTC'), /now 2:14 PM\. That is 6 hours behind this device/);
  assert.match(text('Asia/Kolkata', 'UTC'), /5 hours 30 minutes ahead/);
  assert.match(text('Europe/Paris', 'UTC'), /That is 1 hour ahead/);
  // the same time under another name is no difference; it is one again when the clocks change
  assert.equal(text('America/Chicago', 'America/Winnipeg'), 'Server time (America/Chicago), now 2:14 PM.');
  assert.equal(text('Europe/London', 'UTC'), 'Server time (Europe/London), now 8:14 PM.');
  assert.match(serverClockText('Europe/London', { at: Date.UTC(2026, 6, 15), mine: 'UTC' }), /1 hour ahead/);
  assert.equal(text('Not/AZone', 'UTC'), 'Server time (Not/AZone).');
  assert.equal(text('', 'UTC'), '');
});

test('the line is written where a page left room for it, and stays hidden without a zone', async (t) => {
  const { fillServerClock } = await load('web/serverClock.js');
  const was = { fetch: globalThis.fetch, setTimeout: globalThis.setTimeout };
  t.after(() => Object.assign(globalThis, was));
  let answer = null;
  let asked = 0;
  const later = [];
  globalThis.fetch = async () => { asked++; return { ok: Boolean(answer), json: async () => answer }; };
  globalThis.setTimeout = (f) => later.push(f);
  const spot = { hidden: true, textContent: '', isConnected: true };
  const root = { querySelectorAll: () => [spot] };
  await fillServerClock(root);
  assert.deepEqual([spot.hidden, spot.textContent], [true, '']);
  answer = { timezone: 'UTC' };
  await Promise.all([fillServerClock(root), fillServerClock(root, { h24: () => true })]);
  assert.equal(asked, 2, 'asked again after the failed one, then once for both');
  assert.equal(spot.hidden, false);
  assert.match(spot.textContent, /^Server time \(UTC\), now \d\d:\d\d\./);
  // filled twice without being drawn again: one keeps its time, not both
  assert.equal(later.length, 1);
  // drawn again by its page: the old one is let go
  spot.isConnected = false;
  const n = later.length;
  for (const f of later.slice()) f();
  assert.equal(later.length, n);
});

test('conversion hours are named in the chosen clock', () => {
  const { describe } = require('../web/vehicleEncoding.js');
  const entry = { automatic: true, config: { codec: 'h265', profileId: 'balanced', outputMode: 'replace', includedGroups: [] } };
  const words = (h24) => describe(entry, { intervalMinutes: 60, window: { startHour: 22, endHour: 0 } }, [], h24).at(-1)[1];
  assert.match(words(false), /only from 10:00 PM to 12:00 AM$/);
  assert.match(words(true), /only from 22:00 to 00:00$/);
  assert.match(words(), /only from 22:00 to 00:00$/);
});

// ---------- alerts ----------
test('each kind of alert leads to its page, for who can use it', async () => {
  const { alertLink, ALERT_TARGETS } = await load('web/alertLinks.js');
  const kinds = /NOTIFY_KINDS: \[&str; \d+\] = \[([^\]]+)\]/.exec(read('lean/src/ops/notes.rs'))[1].match(/\w+/g);
  const to = (n, admin = true) => alertLink({ vehicleId: 'b', title: 'x', ...n }, { admin });
  for (const kind of [...kinds, 'security']) {
    const link = to({ kind });
    assert.ok(link?.label && ALERT_TARGETS.includes(link.target), kind);
    assert.equal(link.vehicleId, 'b');
    assert.equal(to({ kind, resolvedAt: 5 }), null, `${kind}: over`);
  }
  assert.equal(to({ kind: 'conversion' }).target, 'encoder');
  assert.equal(to({ kind: 'share', dedupeKey: 'share:b' }).target, 'vehicle');
  assert.equal(to({ kind: 'share', dedupeKey: 'readonly:b', title: 'Car: share is read-only' }).target, 'vehicle');
  assert.equal(to({ kind: 'share', dedupeKey: 'readonly:b', title: 'Car: share is full' }).target, 'bin');
  assert.match(read('lean/src/ops/notes.rs'), /"\{\}: share is full"/, 'the words it is told apart by');
  assert.equal(alertLink({ kind: 'share' }, { admin: true }), null, 'no vehicle to open');
  for (const kind of ['something', 'constructor', undefined]) assert.equal(to({ kind }), null);
  assert.equal(alertLink(null), null);
  // a watch-only account is not sent to a page it cannot use
  assert.deepEqual([...kinds, 'security'].filter((kind) => to({ kind }, false)).sort(), ['archive', 'security', 'server']);
});

// ---------- installing a build ----------
test('how to update: the command, sudo for Synology, the image for TrueNAS', async () => {
  const { updateHowHtml } = await load('web/buildLabel.js');
  const html = updateHowHtml({ enabled: false, image: 'ghcr.io/a/b', tag: 'be"ta' }, { btn: 'btn sm', details: 'arch' });
  assert.match(html, /<code[^>]*>docker compose pull &amp;&amp; docker compose up -d<\/code><button type="button" class="btn sm" data-update-copy/);
  assert.match(html, /<code[^>]*>sudo docker compose pull &amp;&amp; sudo docker compose up -d<\/code>/);
  assert.match(html, /<code[^>]*>sudo docker pull ghcr\.io\/a\/b:be&quot;ta<\/code>/);
  assert.match(html, /<details class="arch">/);
  assert.match(html, /press Stop, then Start/);
  assert.match(updateHowHtml({ image: 'x/y' }), /docker pull x\/y:latest</);
  // built from source: there is no image to pull
  assert.equal(updateHowHtml({ enabled: false, image: null }), '');
  assert.equal(updateHowHtml(null), '');
});

test('Copy selects the command when there is no clipboard (plain http)', async (t) => {
  const { wireUpdateHow } = await load('web/buildLabel.js');
  const was = Object.fromEntries(['navigator', 'document', 'getSelection'].map((k) => [k, Object.getOwnPropertyDescriptor(globalThis, k)]));
  t.after(() => { for (const [k, d] of Object.entries(was)) if (d) Object.defineProperty(globalThis, k, d); else delete globalThis[k]; });
  const give = (k, value) => Object.defineProperty(globalThis, k, { value, configurable: true, writable: true });
  const code = { textContent: 'docker compose pull' };
  const said = {};
  let chosen = null;
  let copies = false;
  let press;
  const row = { querySelector: (s) => (s === 'code' ? code : said) };
  wireUpdateHow({ querySelectorAll: () => [{ closest: () => row, addEventListener: (_, f) => { press = f; } }] });
  give('document', { createRange: () => ({ selectNodeContents(n) { this.node = n; } }), execCommand: () => copies });
  give('getSelection', () => ({ removeAllRanges() {}, addRange(r) { chosen = r.node; } }));
  give('navigator', {});
  await press();
  assert.equal(chosen, code);
  assert.match(said.textContent, /^Selected/);
  copies = true;
  await press();
  assert.equal(said.textContent, 'Copied.');
  let written = '';
  give('navigator', { clipboard: { writeText: async (x) => { written = x; } } });
  await press();
  assert.deepEqual([written, said.textContent], ['docker compose pull', 'Copied.']);
});

// ---------- cleanup ----------
test('a rule that is off never says a run is coming', async () => {
  const { nextRunWords, SPACE_LATER } = await load('web/cleanupNotes.js');
  assert.deepEqual(nextRunWords({ enabled: true }, 'With these rules, the next run moves'), { off: false, text: 'With these rules, the next run moves' });
  for (const policy of [{ enabled: false }, null]) {
    const w = nextRunWords(policy);
    assert.equal(w.off, true);
    assert.match(w.text, /off, so nothing is moved by itself\. Turned on, it would move$/);
  }
  assert.match(SPACE_LATER, /when the Recycle Bin is emptied/);
});

// ---------- Health ----------
test('Health says first whether anything is wrong, and lists that first', async () => {
  const { checksHtml } = await load('web/health.js');
  const c = (group, label, status) => ({ group, label, status });
  const good = checksHtml([c('Data', 'Folder', 'ok'), c('Video', 'GPU', 'skip')]);
  assert.match(good, /^<p class="sh-sum" data-sum>Everything is working\.<\/p>/);
  assert.doesNotMatch(good, /data-wrong/);
  const bad = checksHtml([c('Data', 'Folder', 'ok'), c('Car <A>', 'Space', 'warn'), c('Car B', 'Share', 'bad'), c('Car B', 'Space', 'warn')]);
  assert.match(bad, /^<p class="sh-sum" data-sum>3 things need a look\.<\/p>/);
  const order = ['Car B: Share', 'Car &lt;A&gt;: Space', 'Car B: Space', '<b>Folder</b>'].map((x) => bad.indexOf(x));
  assert.ok(order[0] > 0 && order.every((x, i) => !i || x > order[i - 1]), String(order));
  assert.equal(bad.match(/class="sh-check"/g).length, 7, 'every check is still in its group');
  assert.match(checksHtml([c('A', 'B', 'bad')]), /1 thing needs a look/);
  assert.doesNotMatch(checksHtml([c('A', 'B', 'skip')]), /working|need/);
  for (const none of [[], null, undefined]) assert.equal(checksHtml(none), '');
});

test('the day of a clip that will not play opens Footage, only where the interface gives a way', () => {
  const src = read('web/health.js').replace(/\r\n/g, '\n');
  const code = src.slice(src.indexOf('  const polls = new Map();'), src.indexOf("  el.addEventListener('click', async (e) => {\n    const b = e.target.closest('[data-check]');"));
  const box = {};
  const problems = [{ rel: 'RecentClips/a-front.mp4', day: '2026-12-20', problem: 'cut off' }, { rel: 'RecentClips/b.mp4', day: null, problem: 'empty' }];
  const draw = (openDay) => new Function('api', '$', 'openDay', `
    const alive = true; const esc = String; const footageCheckText = () => '2 will not play'; const vehicles = [{ id: 'b', name: 'B' }];
    ${code}; return drawIntegrity();`)(async () => ({ checked: 2, files: 2, problems }), () => box, openDay);
  return draw(() => {}).then(() => {
    assert.equal(box.innerHTML.match(/data-open-day/g).length, 1);
    assert.match(box.innerHTML, /data-open-day="2026-12-20" data-of="b"/);
    assert.match(box.innerHTML, /other cameras of that minute may still play/);
    return draw(null);
  }).then(() => {
    assert.doesNotMatch(box.innerHTML, /data-open-day|other cameras/);
    assert.match(box.innerHTML, /<td>2026-12-20<\/td>/);
  });
});

// ---------- signing in with a recovery code ----------
test('the code page changes to a keyboard with letters for a recovery code, and back', async () => {
  const pages = ['web', ...fs.readdirSync(path.join(ROOT, 'examples/ui-packs')).map((p) => `examples/ui-packs/${p}/web`)].filter((d) => fs.existsSync(path.join(ROOT, d, 'login-code.html')));
  assert.ok(pages.length > 1);
  for (const d of pages) {
    const html = read(`${d}/login-code.html`);
    assert.match(html, /<button type="submit">/, d);
    assert.match(html, /<label for="code">/, d);
    assert.match(html, /<input[^>]*name="code"[^>]*maxlength="11"/, `${d}: a recovery code fits`);
  }
  const sent = [];
  const did = [];
  const field = { value: '123', set: {}, setAttribute(k, v) { this.set[k] = v; }, blur: () => did.push('blur'), focus: () => did.push('focus'), select() {} };
  const submit = { disabled: false };
  let swap = null;
  const form = { code: field, on: {}, addEventListener(t, f) { this.on[t] = f; }, querySelector: (s) => (s === 'button[type=submit]' ? submit : null), after(x) { swap = x; } };
  const label = {};
  vm.runInNewContext(read('web/login-code.js'), {
    document: {
      getElementById: (id) => ({ 'code-form': form, err: {} }[id]), querySelector: () => label,
      createElement: () => ({ style: {}, addEventListener(_, f) { this.press = f; } })
    },
    location: { search: '', origin: 'https://nas.lan', replace() {} }, URL, URLSearchParams, setTimeout,
    fetch: async (_, o) => { sent.push(JSON.parse(o.body)); return { ok: true, json: async () => ({}) }; }
  });
  assert.deepEqual([field.set.inputmode, field.set.autocomplete, swap.type], ['numeric', 'one-time-code', 'button']);
  swap.press();
  assert.deepEqual([field.set.inputmode, field.set.autocomplete, field.value, label.textContent], ['text', 'off', '', 'Recovery code']);
  assert.deepEqual(did, ['blur', 'focus']);
  field.value = ' a3f9c-07be1 ';
  await form.on.submit({ preventDefault() {} });
  assert.deepEqual(sent, [{ code: 'a3f9c-07be1' }]);
  swap.press();
  assert.deepEqual([field.set.inputmode, label.textContent], ['numeric', 'Code']);
});

test('the account page draws the key itself, and says how someone gets back in', () => {
  const src = read('web/account.js');
  assert.match(src, /qrSvg\(setup\.uri/);
  assert.match(src, /passwordHref \? `<section/);
  const accounts = src.slice(src.indexOf('data-accounts-box hidden'), src.indexOf('<form class="sa-row" data-add>'));
  assert.match(accounts, /the same name, a new password and the same role/, 'in the part only an admin sees');
});

// ---------- after an update ----------
/** web/critical.js on a page of plain objects; `builds`: what /api/updates names, one per ask. */
function pageWithBar(builds) {
  const node = (tag) => ({
    tag, children: [], style: {}, on: {}, attrs: {}, parent: null, text: '',
    get textContent() { return this.text; }, set textContent(v) { this.text = v; },
    get firstChild() { return this.children[0]; },
    get isConnected() { return this.tag === 'body' || Boolean(this.parent?.isConnected); },
    setAttribute(k, v) { this.attrs[k] = v; }, addEventListener(t, f) { this.on[t] = f; },
    append(...x) { for (const c of x) { this.children.push(c); c.parent = this; } }, appendChild(c) { this.append(c); },
    prepend(c) { this.children.unshift(c); c.parent = this; },
    after(c) { const all = this.parent.children; all.splice(all.indexOf(this) + 1, 0, c); c.parent = this.parent; },
    remove() { if (this.parent) this.parent.children = this.parent.children.filter((c) => c !== this); this.parent = null; },
    getBoundingClientRect: () => ({ height: 40 })
  });
  const body = node('body');
  const root = Object.assign(node('html'), { classList: { add() {}, remove() {} } });
  root.style = { setProperty() {}, removeProperty() {} };
  const heard = {};
  const context = { reloads: 0 };
  const document = {
    body, head: node('head'), documentElement: root, hidden: false,
    getElementById: (id) => body.children.find((c) => c.id === id) || null, createElement: node, createElementNS: (_, t) => node(t),
    addEventListener: (t, f) => { heard[t] = f; }
  };
  const window = { addEventListener: (t, f) => { (heard[t] ||= f); } };
  window.top = window;
  window.self = window;
  vm.runInNewContext(read('web/critical.js'), {
    window, document, setInterval() {}, setTimeout() {}, sessionStorage: { getItem: () => null }, location: { reload() { context.reloads++; } },
    fetch: async (url) => {
      if (url !== '/api/updates') return { ok: false };
      const current = builds.shift();
      return { ok: current !== undefined, json: async () => ({ current, critical: null }) };
    }
  });
  const bar = () => body.children.find((c) => c.id === 'sentry-app-updated') || null;
  return { bar, context, heard };
}

test('a page left open over an update says so, and reloads only when asked', async () => {
  const b = (build, sha = `s${build}`) => ({ build, sha });
  const { bar, context, heard } = pageWithBar([b(194), b(194), undefined, {}, b(195), b(195), b(195), b(196), b(194)]);
  const again = async () => { heard.visibilitychange(); await tick(); };
  await tick();
  for (let i = 0; i < 3; i++) {
    await again();
    assert.equal(bar(), null, 'the same build, a failed answer, one without a build');
  }
  heard['sentry-live-again']();
  await tick();
  const first = bar();
  assert.match(first.children[0].textContent, /was updated to Build 195\./);
  await again();
  assert.equal(bar(), first, 'not drawn again while it says the same');
  assert.equal(context.reloads, 0);
  first.children[1].on.click();
  assert.equal(context.reloads, 1);
  first.children[2].on.click();
  await again();
  assert.equal(bar(), null, 'closed for this build');
  await again();
  assert.match(bar().children[0].textContent, /Build 196/);
  await again();
  assert.equal(bar(), null, 'back to the build this page came with');
});
