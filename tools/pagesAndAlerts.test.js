'use strict';

// The interfaces' policies, Encoder, Recycle Bin and alerts pages: what was typed is kept, Run now
// saves nothing before the yes, keys belong to the control in focus, and what cannot be read is
// never shown as "nothing".
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const ROOT = path.join(__dirname, '..');
const PACKS = 'examples/ui-packs';
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8').replace(/\r\n/g, '\n');
/** The code of a file from one mark to the next (the first kept, the second not). */
function between(src, from, to) {
  const a = src.indexOf(from);
  const b = src.indexOf(to, a + 1);
  assert.ok(a >= 0 && b > a, `${from} ... ${to}`);
  return src.slice(a, b);
}
const POLICIES = {
  horizon: `${PACKS}/horizon/web/hz/pages/policies.js`,
  flux: `${PACKS}/flux/web/flux/pages/policies.js`,
  aurora: `${PACKS}/aurora/web/aurora/pages/policies.js`,
  daylight: `${PACKS}/daylight/web/dl/pages/policies.js`,
  sentry: `${PACKS}/sentry/web/s6/pages/settings/cleanup.js`,
  original: 'web/app.js'
};

for (const [name, file] of Object.entries(POLICIES)) {
  test(`${name}: Run now counts first, asks, and only then saves and runs`, () => {
    let src = read(file);
    if (name === 'original') src = between(src, '  pages.policies = async (', '  pages.jobs = async (');
    const run = src.slice(src.indexOf('/preview`'));
    const at = (re) => { const i = run.search(re); assert.ok(i >= 0, `${re}`); return i; };
    const asked = at(/Run the (policy|rules) now\?/);
    const saved = at(/method: 'PUT'|await save\(wanted\)/);
    assert.ok(asked < saved && saved < at(/\/run`/), 'preview, question, save, run');
    assert.match(run, /expect: /, 'only the rule that was confirmed runs');
    // a rule that never ran still says why
    assert.match(src, /The last try did not run: /);
  });
}

for (const name of ['horizon', 'flux']) {
  test(`${name}: what was typed in a car's form survives a redraw until it is saved`, () => {
    const src = read(POLICIES[name]);
    const on = {};
    const el = { addEventListener(t, f) { on[t] = f; } };
    const { typed, savedNow } = new Function('el', `${between(src, '    const typed = new Map();', name === 'horizon' ? '    async function draw()' : '    const draw = async')}; return { typed, savedNow };`)(el);
    const form = { dataset: { v: 'b' }, querySelectorAll: () => [{ name: 'enabled', type: 'checkbox', checked: true }, { name: 'keep-Saved', type: 'number', value: '90' }] };
    const type = () => on.input({ target: { closest: () => form } });
    type();
    assert.deepEqual(typed.get('b'), [['enabled', true], ['keep-Saved', '90']]);
    savedNow('a', undefined);
    assert.ok(typed.has('b'), 'saving another car keeps it');
    const was = typed.get('b');
    type();
    savedNow('b', was);
    assert.ok(typed.has('b'), 'typed on while it was saved');
    savedNow('b', typed.get('b'));
    assert.ok(!typed.has('b'));
  });
}

test('daylight: another number of days changes only that list', () => {
  const src = read(POLICIES.daylight);
  const handler = between(src, "view.querySelectorAll('select[name^=\"keep-\"]')", "view.querySelector('#pol').onsubmit");
  assert.doesNotMatch(handler, /draw\(\)/);
  assert.match(handler, /s\.value = was;/);
});

for (const [name, file, toggle] of [['flux', `${PACKS}/flux/web/flux/pages/encoder.js`, 'jobAction'], ['horizon', `${PACKS}/horizon/web/hz/pages/encoder.js`, 'jobAct']]) {
  test(`${name}: Space on a focused control is that control's, on the page it pauses`, () => {
    const src = read(file);
    const from = src.indexOf('      onKey(e) {');
    const body = src.slice(from, src.indexOf('\n      }', from) + 8);
    const asked = [];
    const page = new Function(toggle, 'snap', 'ACTIVE', 'RUNNING', 'changeConcurrency', 'bump', `return {\n${body}\n};`)((x) => asked.push(x), { state: 'encoding' }, new Set(['encoding']), new Set(['encoding']), () => {}, () => {});
    assert.equal(page.onKey({ key: ' ', target: { closest: () => ({}) } }), false);
    assert.deepEqual(asked, []);
    assert.equal(page.onKey({ key: ' ', target: { closest: () => null } }), true);
    assert.deepEqual(asked, ['pause']);
  });

  test(`${name}: a refused read of the conversion is not "no conversion"`, () => {
    const src = read(file);
    const readProblem = new Function(`${between(src, 'const NOT_SHOWN =', '\nconst ' + (name === 'flux' ? 'unwrap' : 'must'))}; return readProblem;`)();
    assert.match(readProblem({ code: 'This account can only watch footage. An admin account can do this.' }), /Only an admin/);
    assert.match(readProblem({ code: 'Changes that need an admin can only be made from the home network (Settings).' }), /Only an admin/);
    assert.doesNotMatch(readProblem({ code: 'NETWORK_ERROR' }), /admin/);
  });
}

for (const [name, file, refuse] of [
  ['aurora', `${PACKS}/aurora/web/aurora/conv.js`, async () => ({ ok: false, error: { code: 'This account can only watch footage. An admin account can do this.' } })],
  ['daylight', `${PACKS}/daylight/web/dl/convert.js`, async () => { throw Object.assign(new Error('no'), { status: 403 }); }]
]) {
  test(`${name}: whoever follows the converter is told it cannot be shown`, async () => {
    const key = `conv_${name}`;
    globalThis[key] = { invoke: refuse, CLIENT_ID: 'c', clientId: 'c' };
    const hadSource = globalThis.EventSource;
    globalThis.EventSource = class { addEventListener() {} close() {} };
    try {
      const src = read(file).replace(/^import (\{[^}]*\}) from '\.\/core\.js';$/m, (_, names) => `const ${names} = globalThis.${key};`);
      const { follow } = await import(`data:text/javascript;base64,${Buffer.from(src).toString('base64')}`);
      const told = await new Promise((resolve) => { const stop = follow((...a) => { resolve(a); setTimeout(() => stop(), 0); }); });
      assert.ok(!told[0]);
      assert.match(told[told.length - 1], /Only an admin/);
    } finally {
      globalThis.EventSource = hadSource;
      delete globalThis[key];
    }
  });
}

test('flux footage: Space and Enter on a tick box, a button or a day are that control\'s', () => {
  const src = read(`${PACKS}/flux/web/flux/pages/footage.js`);
  const key = between(src, '      onKey(e) {', "case 'j'");
  assert.match(key, /e\.key === ' ' \|\| e\.key === 'Enter'.*closest.*button.*input.*\[data-day\].*return false;/);
});

test('flux bin: Select all and the command act on the rows shown', () => {
  const src = read(`${PACKS}/flux/web/flux/pages/bin.js`);
  assert.match(src, /rowsShown\(\)\.forEach\(\(i\) => \(on \? sel\.add/);
  assert.match(src, /restore\(rowsShown\(\)\.map/);
  assert.doesNotMatch(src, /restore\(items\.map/);
});

test('sentry bin: Empty is one request the server finishes, and the page follows the bin', () => {
  const src = read(`${PACKS}/sentry/web/s6/pages/bin.js`);
  const empty = between(src, '  async function empty() {', '  async function run(');
  assert.match(empty, /send\('\/api\/bin\/empty', \{ body: \{ confirm: true, vehicle: v\.id \} \}\)/);
  assert.match(src, /addEventListener\('s6:changed', changed\)/);
  assert.match(src, /removeEventListener\('s6:changed', changed\)/);
  assert.match(read(`${PACKS}/sentry/web/s6/main.js`), /topics\.includes\('bin'\)\) window\.dispatchEvent/);
});

test('sentry overview: footage that cannot be read is never "nothing needs you"', async () => {
  const dir = `${PACKS}/sentry/web/s6`;
  const { overviewStatus } = await import(pathToFileURL(path.join(ROOT, dir, 'status.js')).href);
  const vehicle = { id: 'car', name: 'Car', share: { healthy: true, writable: true }, inventory: null };
  assert.match(overviewStatus({ vehicle }).first, /No footage has been found yet/);
  const out = overviewStatus({ vehicle: { ...vehicle, scanError: 'The drive is not mounted.' } });
  assert.equal(out.tone, 'bad');
  assert.equal(out.sub, 'The drive is not mounted.');
  assert.doesNotMatch(out.second, /Nothing needs you/);
});

test('a failed update check is not "up to date"', () => {
  const src = read(`${PACKS}/daylight/web/dl/pages/settings.js`);
  assert.ok(src.indexOf('u.enabled && u.error ?') > 0 && src.indexOf('u.enabled && u.error ?') < src.indexOf('You’re up to date'));
  assert.match(read(`${PACKS}/sentry/web/s6/pages/settings.js`), /d\.error\s*\?\s*'Check failed'/);
});

test('the security and notification pages send only what was changed', () => {
  const src = read('web/accessSettings.js');
  const box = (k, checked) => ({ dataset: { k }, type: 'checkbox', checked });
  const collect = new Function('el', 'view', `${between(src, '  function collect() {', '  async function run(')}; return collect;`)(
    { querySelectorAll: () => [box('twoFactor.outside', false), { dataset: { k: 'bans.banMinutes' }, type: 'number', value: '30' }, { dataset: { k: 'home.extra' }, type: 'textarea', value: '198.51.100.0/24\n' }] },
    { settings: { twoFactor: { outside: false }, bans: { banMinutes: 60 }, home: { extra: ['198.51.100.0/24'] } } }
  );
  assert.deepEqual(collect(), { bans: { banMinutes: 30 } });
  assert.match(read('web/health.js'), /const rules = \{ \[e\.target\.dataset\.rule\]: e\.target\.checked \};/);
});

test('a footage check that did not read everything never says "all fine"', async () => {
  const { footageCheckText } = await import(pathToFileURL(path.join(ROOT, 'web/health.js')).href);
  const r = (x) => footageCheckText({ checked: 10, files: 10, problems: [], more: 0, ...x });
  assert.equal(r({}), '10 of 10 files checked: all fine');
  assert.equal(footageCheckText({ checked: 0, files: 10, problems: [], more: 0 }), 'Not checked yet.');
  assert.match(r({ problems: [{}], more: 2 }), /: 3 will not play$/);
  for (const x of [{ stopped: true, checked: 0, unreadable: 8 }, { unreadable: 2 }, { checked: 4 }]) {
    assert.doesNotMatch(r(x), /all fine|Not checked yet/, JSON.stringify(x));
  }
  assert.match(r({ stopped: true, checked: 4 }), /the share stopped answering/);
  for (const file of ['web/health.js', `${PACKS}/sentry/web/s6/pages/health.js`]) {
    assert.match(read(file), /\+ \(r\.more \|\| 0\) > 100 \?/, `${file}: the full list is offered above 100`);
    assert.match(read(file), /leanup (policies|rules) are turned off/, file);
  }
});

test('Dismiss is for admins only, and Took leaves out the idle time, in every interface', () => {
  const app = read('web/app.js');
  const pages = {
    original: between(app, '  pages.notifications = async (', 'let shared = null;'),
    horizon: read(`${PACKS}/horizon/web/hz/pages/alerts.js`),
    flux: read(`${PACKS}/flux/web/flux/pages/notifications.js`),
    'aurora alerts': read(`${PACKS}/aurora/web/aurora/pages/alerts.js`),
    'aurora sky': read(`${PACKS}/aurora/web/aurora/pages/sky.js`)
  };
  for (const [name, src] of Object.entries(pages)) {
    assert.match(src, /me\.role === 'admin'/, name);
    assert.match(src, /(!admin \?|admin \?)[^\n]*data-dismiss/, name);
  }
  const jobs = [app, ...['aurora/web/aurora/pages/jobs', 'daylight/web/dl/pages/jobs', 'flux/web/flux/pages/jobs', 'horizon/web/hz/pages/jobs', 'sentry/web/s6/pages/activity'].map((f) => read(`${PACKS}/${f}.js`))];
  for (const src of jobs) assert.match(src, /j\.tookMs \?\? j\.finishedAt - j\.startedAt/);
});
