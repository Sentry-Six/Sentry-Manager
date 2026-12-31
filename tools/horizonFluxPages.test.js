'use strict';

// The Encoder, Dashboard/Overview, Notifications, Settings and Policies pages of Horizon and Flux:
// each function is cut out of its page and run with stand-ins for the rest of the page.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const ROOT = path.join(__dirname, '..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8').replace(/\r\n/g, '\n');
const HZ = 'examples/ui-packs/horizon/web/hz';
const FX = 'examples/ui-packs/flux/web/flux';
const PACKS = [
  { name: 'horizon', enc: read(`${HZ}/pages/encoder.js`), home: read(`${HZ}/pages/dashboard.js`), settings: read(`${HZ}/pages/settings.js`), policies: read(`${HZ}/pages/policies.js`), go: read(`${HZ}/alertgo.js`), core: read(`${HZ}/core.js`), call: 'call', items: '#e-items', itemn: '#e-itemn', acts: '#e-acts', job: 'jobAct', auto: '#e-auto', log: 'log', loadLog: 'loadLog', drawLog: 'drawLog', logBox: '#d-log', text: 'text', pick: 'pickCar', server: '#/dashboard' },
  { name: 'flux', enc: read(`${FX}/pages/encoder.js`), home: read(`${FX}/pages/overview.js`), settings: read(`${FX}/pages/settings.js`), policies: read(`${FX}/pages/policies.js`), go: read(`${FX}/alertgo.js`), core: read(`${FX}/core.js`), call: 'invoke', items: '#enc-items', itemn: '#enc-items-n', acts: '#enc-actions', job: 'jobAction', auto: '#enc-auto', log: 'logs', loadLog: 'loadLogs', drawLog: 'drawLogs', logBox: '#log-box', text: 'filter', pick: 'setVehicle', server: '#/overview' }
];

const between = (src, from, to) => {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
};
/** One function of a page's mount(), whole. */
const fn = (src, name) => {
  const at = src.search(new RegExp(`^    (async )?function ${name}\\(`, 'm'));
  assert.ok(at >= 0, name);
  return src.slice(at, src.indexOf('\n    }\n', at) + 7);
};
const line = (src, part) => {
  const found = src.split('\n').filter((l) => l.includes(part));
  assert.equal(found.length, 1, part);
  return found[0];
};
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
const text = (html) => html.replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim();

/** What the cut-out code sees: `own`, and a function that answers '' for every other name. */
function page(own = {}) {
  const nodes = {};
  const $ = (sel) => (nodes[sel] ??= { dataset: {}, style: {}, textContent: '', innerHTML: '', value: '', hidden: false, classList: { toggle() {} }, querySelectorAll: () => [], addEventListener() {}, focus() {} });
  const said = [];
  const env = {
    $, el: { querySelector: $, querySelectorAll: () => [] }, h: esc, esc, String, ok: Number.isFinite, fin: Number.isFinite,
    count: (n, w) => `${n} ${w}${n === 1 ? '' : 's'}`, plural: (n, w) => `${n} ${w}${n === 1 ? '' : 's'}`,
    toast: (t, tone) => said.push([t, tone]), bus: { emit() {} }, setHtml: (n, html) => { n.innerHTML = html; }, liveDraw: (r, draw) => draw(),
    act: (b, run) => run(), busy: (b, run) => run(), app: { vehicles: [] }, state: { vehicles: [] }, clockPref: { h24: false },
    RUNNING: new Set(['encoding', 'waiting', 'discovering', 'replacing']), ACTIVE: new Set(['encoding', 'waiting', 'discovering', 'replacing', 'paused', 'paused_network']),
    document: { activeElement: null, visibilityState: 'visible' }, ...own
  };
  const run = (code, ret) => new Function('env', `with (env) { ${code}\nreturn ${ret}; }`)(new Proxy(env, {
    has: (t, k) => typeof k === 'string' && k !== 'env' && (k in t || !(k in globalThis)),
    get: (t, k) => (typeof k === 'symbol' ? undefined : k in t ? t[k] : () => '')
  }));
  return { env, nodes, $, said, run };
}

const HOUR = 3600000;
for (const p of PACKS) {
  const hours = (ms) => `${Math.round(ms / HOUR)}h`;
  const leftOf = (snap, c) => {
    const tally = () => ({ total: 100, done: c.completed + c.failed + c.skipped, ...c });
    const at = page({ snap, enc: null, live: null, price: null, power: null, problem: '', peak: 0, tachMax: 60, TACH: [60, 120], counts: tally, tally, dur: hours, span: hours });
    at.run(fn(p.enc, p.name === 'horizon' ? 'drawDyno' : 'drawKpis'), p.name === 'horizon' ? 'drawDyno' : 'drawKpis')();
    return text(/Time left[\s\S]*?running [^<]*|Time left[\s\S]*/.exec(at.nodes[p.name === 'horizon' ? '#e-read' : '#enc-kpis'].innerHTML)[0]);
  };

  test(`${p.name}: the time left counts working time and clips that took time only`, () => {
    const now = Date.now();
    const s = { state: 'encoding', createdAt: now - 24 * HOUR, updatedAt: now, pausedMs: 18 * HOUR };
    assert.equal(leftOf(s, { completed: 50, failed: 0, skipped: 0 }), 'Time left 6h running 6h');
    // 40 skipped at once and 10 converted in 6 hours: the other 50 take 30
    assert.equal(leftOf(s, { completed: 9, failed: 1, skipped: 40 }), 'Time left 30h running 6h');
    assert.equal(leftOf(s, { completed: 0, failed: 0, skipped: 40 }), 'Time left — running 6h');
    assert.equal(leftOf({ ...s, discoveryComplete: false }, { completed: 50, failed: 0, skipped: 0 }), 'Time left at least 6h running 6h');
  });

  test(`${p.name}: recovery instructions take precedence over job actions`, async () => {
    const { recoveryText } = await import('../web/converterStatus.js');
    const snap = { id: 'j', state: 'paused', recovery: { action: 'manual-intervention' }, recoveryFiles: { backup: 'original.mp4' } };
    const at = page({ snap, startupError: null, recoveryText, window: { SentryVehicleEncoding: require('../web/vehicleEncoding.js') },
      problem: '', TONE: {}, STATE_TONE: {}, jobCar: () => null, jobVehicle: () => null });
    at.$(p.name === 'horizon' ? '#e-backup' : '#enc-backup').replaceChildren = () => {};
    at.run(fn(p.enc, 'drawHead'), 'drawHead')();
    assert.match(at.nodes[p.acts].innerHTML, /needs attention.*original\.mp4/);
    assert.doesNotMatch(at.nodes[p.acts].innerHTML, /data-job=/);
  });

  test(`${p.name}: Set aside is for a job that is stuck, and a cancelled one can be cleared`, async () => {
    const jobs = (snap, refused = null) => {
      const at = page({ snap, startupError: null, window: { SentryVehicleEncoding: require('../web/vehicleEncoding.js') },
        problem: '', TONE: {}, STATE_TONE: {}, jobCar: () => null, jobVehicle: () => null, counts: () => ({ failed: 2 }), tally: () => ({ failed: 2 }) });
      at.run(`let refused = ${JSON.stringify(refused)};${fn(p.enc, 'drawHead')}`, 'drawHead')();
      return [...at.nodes[p.acts].innerHTML.matchAll(/data-job="(\w+)"/g)].map((m) => m[1]);
    };
    assert.deepEqual(jobs({ id: 'j', state: 'paused' }), ['resume', 'cancel', 'retryFailed']);
    assert.deepEqual(jobs({ id: 'j', state: 'paused' }, 'j'), ['resume', 'cancel', 'retryFailed', 'discard']);
    assert.deepEqual(jobs({ id: 'j', state: 'paused' }, 'an earlier one'), ['resume', 'cancel', 'retryFailed']);
    assert.ok(jobs({ id: 'j', state: 'paused', recovery: { action: 'manual-intervention' } }).includes('discard'));
    assert.deepEqual(jobs({ id: 'j', state: 'cancelled' }), ['retryFailed', 'clear']);
    // stopped while an original was being replaced: never cleared away
    assert.ok(!jobs({ id: 'j', state: 'failed', failure: { code: 'RECOVERY_REQUIRED' } }).includes('clear'));
    assert.ok(!jobs({ id: 'j', state: 'failed', recovery: { fromState: 'replacing' } }).includes('clear'));

    const press = async (name, answer) => {
      const asked = [];
      const at = page({ snap: { id: 'j', state: 'cancelled' }, rev: 5, lastRev: 5, refused: null, ask: async () => { asked.push('?'); return true; }, confirmDialog: async () => { asked.push('?'); return true; }, NOT_THE_JOB: new Function(`${line(p.enc, 'const NOT_THE_JOB =')}; return NOT_THE_JOB;`)() });
      const sent = [];
      at.env[p.call] = async (method, body) => { sent.push([method, body]); return answer; };
      at.env.must = at.env.unwrap = (r) => { if (r.ok) return r.value; throw Object.assign(new Error('no'), { code: r.error.code }); };
      await at.run(fn(p.enc, p.job), p.job)(name, null).catch(() => {});
      return { asked, sent, at };
    };
    const cleared = await press('clear', { ok: true, value: { id: 'next', state: 'waiting' } });
    assert.deepEqual([cleared.asked, cleared.sent, cleared.at.env.snap.id, cleared.at.said[0][0]], [[], [['discard', { jobId: 'j' }]], 'next', 'Cleared.']);
    assert.equal((await press('discard', { ok: true, value: null })).asked.length, 1, 'setting aside still asks');
    assert.equal((await press('cancel', { ok: false, error: { code: 'RECOVERY_REQUIRED' } })).at.env.refused, 'j');
    for (const code of ['NETWORK_ERROR', 'TIMEOUT', 'JOB_ACTIVE', 'SERVICE_SHUTDOWN', 'HTTP_502']) assert.equal((await press('cancel', { ok: false, error: { code } })).at.env.refused, null, code);
  });

  test(`${p.name}: a long job's clip list says how much of it is shown`, () => {
    const shown = (state, q, snap) => {
      const at = page({ snap, flt: { state, q }, tableF: { state, text: q }, problem: '', itemsNow: '', itemLabel: () => ['', ''], itemState: () => ['', ''], clipFailureWhy: () => null });
      at.run(fn(p.enc, 'drawItems'), 'drawItems')();
      return [at.nodes[p.itemn].textContent, text(at.nodes[p.items].innerHTML).split(' by ').pop()];
    };
    const items = [{ relativePath: 'a', state: 'completed' }, { relativePath: 'b', state: 'completed' }];
    const long = { items, itemsTruncated: true, itemCount: 5000, itemStateCounts: { completed: 3412, queued: 1588, active: 0, failed: 0, skipped: 0 } };
    assert.equal(shown('done', '', long)[0], '2 of 3,412 done shown');
    assert.equal(shown('all', '', long)[0], '2 of 5,000 shown');
    const waiting = shown('queued', '', long);
    assert.equal(waiting[0], '0 of 1,588 waiting shown');
    assert.match(waiting[1], /1,588 waiting, but none of them is in the part of the list shown here\.$/);
    assert.match(shown('failed', '', long)[1], /No clips? match(es)?\.$/);
    // a short job, and an older server without the counts, read as before
    assert.equal(shown('done', '', { items, itemCount: 2 })[0], '2 shown of 2');
    assert.equal(shown('done', '', { items, itemsTruncated: true, itemCount: 5000 })[0], '2 shown of 5000');
  });

  test(`${p.name}: "Use N at once" sets the device that was tested`, () => {
    const cpu = { id: 'cpu', kind: 'cpu', name: 'CPU' };
    const a = { id: 'pci:1', kind: 'dri', name: 'Arc' };
    const b = { id: 'pci:2', kind: 'dri', name: 'RTX' };
    const use = (devices, run, devAnswer = {}) => {
      const at = page({ devices, devAnswer, form: { concurrency: 2, lanes: { 'pci:2': 1 } } });
      at.run(`${fn(p.enc, 'testedOn')}${fn(p.enc, 'useLevel')}`, 'useLevel')({ codec: 'h265', encoder: { hardware: true }, best: { level: 4 }, ...run });
      return [at.env.form.concurrency, at.env.form.lanes, at.said[0]];
    };
    assert.deepEqual(use([cpu], {}), [4, { 'pci:2': 1 }, ['Set to 4 at once.', undefined]]);
    assert.deepEqual(use([a, cpu], {}).slice(0, 2), [4, { 'pci:2': 1, 'pci:1': 4 }]);
    assert.deepEqual(use([a, cpu], { encoder: { hardware: false } })[1], { 'pci:2': 1, cpu: 4 });
    assert.deepEqual(use([a, b, cpu], { device: { id: 'pci:2', name: 'RTX' } })[1], { 'pci:2': 4 });
    assert.deepEqual(use([a, b, cpu], {}, { defaultDevice: 'pci:1' })[1], { 'pci:2': 1, 'pci:1': 4 });
    // a card that is not there now is not added, and nothing else is changed
    const gone = use([a, cpu], { device: { id: 'pci:9', name: 'Old card' } });
    assert.deepEqual(gone.slice(0, 2), [2, { 'pci:2': 1 }]);
    assert.match(gone[2][0], /^Old card is not here right now/);

    const runs = page().run(line(p.enc, 'const benchRuns ='), 'benchRuns');
    assert.deepEqual(runs({ devices: [{ device: a, codecs: [{ codec: 'h265' }, { codec: 'av1' }] }, { device: b, codecs: [{ codec: 'h265' }] }] }).map((r) => [r.device.name, r.codec]), [['Arc', 'h265'], ['Arc', 'av1'], ['RTX', 'h265']]);
    assert.deepEqual([runs(null).length, runs({ codec: 'h265' }).length, runs({ codecs: [{}, {}] }).length], [0, 1, 2]);
  });

  test(`${p.name}: Check now keeps what was typed, and the small line is written again`, async () => {
    const saved = { enabled: true, configs: [] };
    const press = async (typed, settings) => {
      let drawn = 0;
      let lines = 0;
      const at = page({ auto: null, s: saved, src: 'r', nameOfRoot: () => '', formNow: () => typed, asDrawn: 'as drawn', checkedNow: () => 'Checked.', drawAuto: () => { drawn++; }, showAuto: () => { lines++; } });
      at.env[p.call] = async () => ({ settings });
      at.env.must = at.env.unwrap = (r) => r;
      const id = p.name === 'horizon' ? '#e-autonow' : '#auto-now';
      at.run(between(p.enc, `      $('${id}').onclick =`, '\n    }\n'), '0');
      await at.nodes[id].onclick({ currentTarget: null });
      return [drawn, lines, at.said[0][0]];
    };
    assert.deepEqual(await press('as drawn', { ...saved }), [0, 1, 'Checked.']);
    assert.deepEqual(await press('changed', { ...saved }), [0, 1, 'Checked. Your changes are not saved yet: press Save automatic.']);
    assert.deepEqual(await press('changed', { enabled: false }), [0, 1, 'Checked. Your changes are not saved yet: press Save automatic.']);
    assert.deepEqual(await press('as drawn', { enabled: false }), [1, 0, 'Checked.'], 'settings changed elsewhere show in an untouched form');

    const at = page({ readLine: () => 'next check soon', readWhy: () => 'waiting' });
    at.run(fn(p.enc, 'showAuto'), 'showAuto')();
    assert.equal(at.nodes[`${p.auto} [data-auto-line]`].textContent, 'next check soon');
    assert.equal(at.nodes[`${p.auto} [data-auto-why]`].textContent, 'waiting.');
    assert.match(p.enc, /drawAll\(\); showAuto\(\); return readWhy\(\);/);
    assert.match(p.enc, /\] \|\| errorWords\(last\.error\)\)/, 'a failed check in words');
  });

  test(`${p.name}: the hours are lists in the chosen clock, with the server's time under them`, () => {
    for (const [h24, one, night] of [[false, '1:00 AM', '10:00 PM'], [true, '01:00', '22:00']]) {
      const at = page({ clockPref: { h24 } });
      const html = at.run(`${between(p.core, 'function wall(s', 'export const wallDay')}${line(p.enc, 'const hourOptions =')}`, 'hourOptions')(22);
      assert.equal(html.split('<option').length - 1, 24);
      assert.ok(html.includes(`<option value="1">${one}</option>`), html);
      assert.ok(html.includes(`<option value="22" selected>${night}</option>`), html);
    }
    assert.match(p.enc, /data-w[^>]*><p [^>]*data-server-clock hidden>/, 'inside a part shown with the hours only');
    assert.match(p.enc, /fillServerClock\(box, \{ h24: \(\) => clockPref\.h24 \}\);/);
    assert.match(p.policies, /data-server-clock hidden>/);
    assert.match(p.policies, /fillServerClock\(el, \{ h24: \(\) => clockPref\.h24 \}\);/);
  });

  test(`${p.name}: the Encoder opens on the chosen car, and a folder of another car is dropped`, () => {
    const start = between(p.enc, "    const want = params.get('vehicle')", '    drawForm();');
    const open = (form, chosen, { link = '', cars = 2 } = {}) => {
      const vehicles = Array.from({ length: cars }, (_, i) => ({ id: `v${i}` }));
      const at = page({ form, params: new URLSearchParams(link), v0: chosen, v: chosen, app: { vehicles }, state: { vehicles } });
      at.run(start, '0');
      return [form.vehicle, form.dest];
    };
    assert.deepEqual(open({ vehicle: 'v0', dest: '/out/zero' }, { id: 'v1' }), ['v1', '']);
    assert.deepEqual(open({ vehicle: 'v1', dest: '/out/one' }, { id: 'v1' }), ['v1', '/out/one']);
    assert.deepEqual(open({ vehicle: 'v0', dest: '/out/zero' }, { id: 'v0' }, { link: 'vehicle=v1' }), ['v1', '']);
    assert.deepEqual(open({ vehicle: null, dest: '/mine' }, { id: 'v0' }, { cars: 1 }), ['v0', '/mine']);
    assert.deepEqual(open({ vehicle: 'v0', dest: '/out' }, null), ['v0', '/out']);
  });

  test(`${p.name}: an unchanged log is left alone`, async () => {
    const asked = [];
    const answers = [];
    let drawn = 0;
    const own = { alive: true, [p.log]: { level: 'problems', lines: [], mark: '' }, [p.drawLog]: () => { drawn++; }, api: async (url) => { asked.push(new URLSearchParams(url.split('?')[1]).get('known')); const a = answers.shift(); if (a instanceof Error) throw a; return typeof a === 'function' ? a() : a; } };
    const load = page(own).run(fn(p.home, p.loadLog), p.loadLog);
    const log = own[p.log];
    answers.push({ lines: [{ message: 'a' }], mark: 'm&1' }, { same: true, mark: 'm&1' }, new Error('gone'), { lines: [{ message: 'b' }] });
    await load();
    await load();
    assert.deepEqual([asked, drawn, log.lines[0].message], [['', 'm&1'], 1, 'a']);
    await load();
    assert.match(log.lines[0].message, /gone/);
    await load();
    assert.deepEqual([asked.slice(2), drawn, log.lines[0].message, log.mark], [['m&1', ''], 3, 'b', ''], 'after an error everything is asked for again');
    // an answer for the level chosen before is not shown under the new one
    answers.push(() => { log.level = 'all'; return { lines: [{ message: 'old level' }], mark: 'x' }; });
    await load();
    assert.deepEqual([log.lines[0].message, log.mark, drawn], ['b', '', 3]);

    // the Encoder's own log
    const enc = page({ alive: true, api: own.api });
    const code = `let logged = null; let logMark = '';${fn(p.enc, 'drawLog')}${fn(p.enc, 'loadLog')}`;
    enc.$(p.name === 'horizon' ? '#e-logall' : '#enc-log-all').checked = false;
    const go = enc.run(code, 'loadLog');
    const box = enc.$(p.name === 'horizon' ? '#e-log' : '#enc-log');
    answers.push({ lines: [{ scope: 'converter', message: 'one', level: 'info' }], mark: 'k' }, { same: true, mark: 'k' });
    await go();
    assert.match(box.innerHTML, /one/);
    box.innerHTML = 'untouched';
    await go();
    assert.deepEqual([asked.slice(-2), box.innerHTML], [['', 'k'], 'untouched']);
  });

  test(`${p.name}: a log filter that finds nothing is not called an empty log`, () => {
    const empty = (lines, level, admin) => page({ [p.log]: { lines, level }, admin }).run(fn(p.home, 'emptyLog'), 'emptyLog')();
    assert.match(empty([], 'problems', true), /No warnings or errors\. (Pick|Choose) Everything/);
    const none = empty([{}, {}, {}], 'problems', true);
    assert.match(none, /No line matches in the newest 3 lines\. Only warnings and errors are searched/);
    assert.match(none, /<button class="btn sm" type="button" data-log-clear>Clear filter<\/button><a class="btn sm" href="#\/health">Search older logs<\/a>/);
    assert.doesNotMatch(empty([{}], 'all', false), /Only warnings|#\/health/, 'Health is for an admin');
  });

  test(`${p.name}: an alert has the button to where it is dealt with`, () => {
    const mod = (src) => src.replace(/^import .*$/gm, '').replace(/^export /gm, '');
    const picked = [];
    const { alertButton, wireAlertButtons } = new Function('h', 'esc', p.pick, `${mod(read('web/alertLinks.js'))}${mod(p.go)}; return { alertButton, wireAlertButtons };`)(esc, esc, (id) => picked.push(id));
    const share = { kind: 'share', vehicleId: 'a"b', title: 'offline' };
    assert.match(alertButton(share, true), /href="#\/settings\/vehicles\?edit=a%22b" data-alert-car="a&quot;b">/);
    assert.equal(alertButton(share, false), '');
    assert.match(alertButton({ kind: 'server' }, false), new RegExp(`href="${p.server}"`));
    assert.equal(alertButton({ kind: 'server' }, true, 'server'), '', 'not to the page it is on');
    assert.equal(alertButton({ kind: 'conversion', resolvedAt: 1 }, true), '');
    const { ALERT_TARGETS } = new Function(`${mod(read('web/alertLinks.js'))}; return { ALERT_TARGETS };`)();
    const own = new Function('h', 'esc', p.pick, `${mod(p.go).replace(/alertLink/g, 'x')}; return HREF;`)(esc, esc, () => {});
    assert.deepEqual(Object.keys(own).sort(), [...ALERT_TARGETS].sort());
    let click;
    wireAlertButtons({ addEventListener: (t, f) => { click = f; } });
    const link = { dataset: { alertCar: 'v2' } };
    click({ target: { closest: () => link } });
    click({ target: { closest: () => link }, ctrlKey: true });
    click({ target: { closest: () => null } });
    assert.deepEqual(picked, ['v2']);
  });

  test(`${p.name}: a share's advice stands under its error, once and escaped`, () => {
    const share = { healthy: false, lastError: 'Mount failed: <13>', hint: 'Check the <password>.' };
    for (const [src, part] of [[p.home, '.lastError ? `'], [p.settings, 'x.share?.lastError ? `']]) {
      const show = (sh) => page({ sh, s: sh, x: { share: sh }, v: {} }).run('', `\`${line(src, part)}\``);
      const html = show(share);
      assert.equal(html.split('Check the &lt;password&gt;.').length - 1, 1, html);
      assert.ok(html.indexOf('Mount failed: &lt;13&gt;') < html.indexOf('Check the'), html);
      assert.doesNotMatch(show({ healthy: true }), /Check the|undefined/);
      assert.doesNotMatch(show({ healthy: false, lastError: 'x' }), /undefined|null/);
    }
  });

  test(`${p.name}: the ways between pages, and a cleanup rule that is off`, () => {
    assert.match(p.settings, /href="#\/account"[^>]*>Two-step sign-in and signed-in devices</);
    assert.match(p.settings, /<\/p>\n    <div class="[^"]*">\$\{updateHowHtml\(u, /, 'the update steps, outside a <p>');
    assert.match(p.settings, /wireUpdateHow\(box\);/);
    assert.doesNotMatch(p.settings, /docker compose/);
    const dir = p.name === 'horizon' ? HZ : FX;
    assert.match(read(`${dir}/pages/account.js`), /createAccountPage\([^)]*\), \{ passwordHref: '#\/settings\/account' \}\);/);
    const health = read(`${dir}/pages/health.js`);
    const went = [];
    const opts = new Function('clockPref', p.pick, 'go', `return ${between(health, "{\n      h24", ');\n    return')};`)({ h24: true }, (id) => went.push(id), (to) => went.push(to));
    opts.openDay('car', '2026-12-20');
    assert.deepEqual([opts.h24(), went], [true, ['car', '#/footage?day=2026-12-20']]);
    assert.match(p.policies, /const next = nextRunWords\(p\);/);
    assert.match(p.policies, /<div class="note \$\{pv\.recordings && !next\.off \? '(org|amber)' : ''\}">/);
    assert.match(read(`${dir}/pages/vehicles.js`), /h24: \(\) => clockPref\.h24,/);
  });
}

test('horizon: the clock and the units are the first thing under Appearance', () => {
  const src = PACKS[0].settings;
  assert.match(src, /\['display', 'Appearance', 'hud'\]/);
  const display = between(src, 'async function display(box) {', '\n}\n');
  const at = ['Clock and units', 'id="clock24"', 'id="units"', 'Background effect`, pill', 'id="calm"'].map((x) => display.indexOf(x));
  assert.ok(at.every((x, i) => x > (i ? at[i - 1] : 0)), at.join());
  // (the effect's own pill is the first one: it is what a new choice is written to)
  assert.equal(display.split('.ph .pill').length - 1, 1);
});
