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

for (const name of ['horizon', 'flux']) {
  test(`${name}: only what was changed in the cleanup policy is sent`, () => {
    const src = read(POLICIES[name]);
    const inputs = [
      { name: 'enabled', type: 'checkbox', checked: true, defaultChecked: true },
      { name: 'keep-Recent', type: 'number', value: '30', defaultValue: '30' },
      { name: 'keep-Saved', type: 'number', value: '', defaultValue: '' },
      { name: 'runAt', type: 'time', value: '03:30', defaultValue: '03:30' }
    ];
    const form = { querySelectorAll: () => inputs };
    const now = () => ({ enabled: inputs[0].checked, runAt: inputs[3].value, keepDays: { Recent: Number(inputs[1].value) || null, Saved: Number(inputs[2].value) || null }, binDays: null, maxGB: null });
    const changes = new Function('form', 'read', `${between(src, '    const fields = (form)', '    const keepTyped')}${between(src, '        const changes = () => {', '        form.onsubmit')}; return changes;`)(form, now);
    assert.deepEqual(changes(), {});
    inputs[3].value = '04:00';
    assert.deepEqual(changes(), { runAt: '04:00' });
    inputs[0].checked = false;
    inputs[1].value = '';
    assert.deepEqual(changes(), { enabled: false, runAt: '04:00', keepDays: { Recent: null } });
    assert.doesNotMatch(src, /body: read\(\)/);
    assert.match(src, /expect: d\.policy/);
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
      const src = read(file).replace(/^import (\{[^}]*\}) from '\.\/core\.js';$/m, (_, names) => `const ${names} = globalThis.${key};`).replace(/^import \{ errorWords \} from '\/web\/clipFailure\.js';$/m, 'const errorWords = String;');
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
  assert.match(empty, /send\('\/api\/bin\/empty', \{ body: \{ confirm: true, vehicle: v\.id, ids \} \}\)/);
  assert.match(src, /addEventListener\('s6:changed', changed\)/);
  assert.match(src, /removeEventListener\('s6:changed', changed\)/);
  assert.match(read(`${PACKS}/sentry/web/s6/main.js`), /topics\.includes\('bin'\)\) window\.dispatchEvent/);
});

test('sentry overview: footage that cannot be read is never "nothing needs you"', async () => {
  const dir = `${PACKS}/sentry/web/s6`;
  const { overviewStatus } = await import(pathToFileURL(path.join(ROOT, dir, 'status.js')).href);
  const vehicle = { id: 'car', name: 'Car', share: { healthy: true, writable: true }, inventory: { recordings: 0, lastDay: null } };
  assert.match(overviewStatus({ vehicle }).first, /No footage has been found yet/);
  const out = overviewStatus({ vehicle: { ...vehicle, scanError: 'The drive is not mounted.' } });
  assert.equal(out.tone, 'bad');
  assert.equal(out.sub, 'The drive is not mounted.');
  assert.doesNotMatch(out.second, /Nothing needs you/);
});

test('sentry overview: the headline does not claim more than is known', async () => {
  const dir = `${PACKS}/sentry/web/s6`;
  const { overviewStatus, strip } = await import(pathToFileURL(path.join(ROOT, dir, 'status.js')).href);
  const { carNow, dayKey } = await import(pathToFileURL(path.join(ROOT, dir, 'format.js')).href);
  const now = new Date(2026, 11, 18, 12);
  const day = (d, state) => ({ day: d, recordings: 3, byCategory: {}, ...(state ? { archive: { state, summary: '4 minutes are missing.' } } : {}) });
  const vehicle = { id: 'car', name: 'Car', share: { healthy: true, writable: true }, inventory: { lastDay: '2026-12-17' } };
  const days = [day('2026-12-18'), day('2026-12-17')];
  assert.deepEqual(overviewStatus({ vehicle, days, now }).first, 'Your footage is safe and up to date.');
  // yesterday only in part, with its alert dismissed
  const part = overviewStatus({ vehicle, days: [days[0], day('2026-12-17', 'partial')], now });
  assert.doesNotMatch(part.first, /up to date|safe/);
  assert.equal(part.second, 'Yesterday looks only partly archived.');
  // a clip saved while the car's clock was wrong is not the newest footage
  const old = overviewStatus({ vehicle: { ...vehicle, inventory: { lastDay: '2027-01-01' } }, days: [day('2027-01-01'), day('2026-11-27')], now });
  assert.match(old.first, /The newest is from Fri, Nov 27/);
  // full is not read-only
  const full = overviewStatus({ vehicle: { ...vehicle, share: { healthy: true, writable: false, full: true } }, days, now });
  assert.match(full.first, /the share is full/);
  assert.match(overviewStatus({ vehicle: { ...vehicle, share: { healthy: true, writable: false } }, days, now }).first, /read-only/);
  // the days are the car's own
  const la = carNow('America/Los_Angeles', new Date('2026-12-19T07:00:00Z'));
  assert.equal(dayKey(la), '2026-12-18');
  assert.equal(strip([day('2026-12-17')], la).at(-1).state, 'today');
  assert.equal(dayKey(carNow('Europe/Berlin', new Date('2026-12-19T00:00:00Z'))), '2026-12-19');
  assert.equal(carNow('Nowhere/Else', now).getTime(), now.getTime());
});

test('daylight home: "Yes, everything looks good" only when it is', () => {
  const home = read(`${PACKS}/daylight/web/dl/pages/home.js`);
  const health = between(read(`${PACKS}/daylight/web/dl/state.js`), 'export function shareHealth', '\n}\n').replace('export ', '');
  const safe = (share, openNotes = []) => new Function('state', `
    const card = (x) => x; const esc = String; const plural = (n, w) => n + w; const ago = String; const icon = String; const vehicle = () => null;
    ${health}\n}\n${between(home, 'function safeCard(', 'function spaceCard(')} return safeCard();`)({ vehicles: [{ id: 'a', name: 'Car', share }], openNotes });
  const fine = { healthy: true, writable: true };
  assert.equal(safe(fine).tone, 'good');
  assert.equal(safe({ healthy: true, writable: false, readOnly: true, full: false }).tone, 'good');
  for (const out of [safe({ healthy: true, writable: false, full: true }), safe(fine, [{ kind: 'archive', title: 'Car: yesterday looks only partly archived' }])]) {
    assert.equal(out.tone, 'warn');
    assert.doesNotMatch(out.a, /everything looks good/);
  }
  assert.equal(safe(fine, [{ kind: 'update', title: 'New version' }]).tone, 'good');
});

const FOOTAGE = { original: 'web/app.js', aurora: `${PACKS}/aurora/web/aurora/pages/footage.js`, daylight: `${PACKS}/daylight/web/dl/pages/footage.js`, flux: `${PACKS}/flux/web/flux/pages/footage.js`, horizon: `${PACKS}/horizon/web/hz/pages/footage.js` };
for (const [name, file] of Object.entries(FOOTAGE)) {
  test(`${name}: "Every clip the car wrote is here" only for a day the list covers whole`, () => {
    const src = read(file);
    const part = name === 'original' ? between(src, '  const CF_KIND', '  function dayCard(') : between(src, 'const CF_KIND', ['flux', 'horizon'].includes(name) ? '\n};\n' : '\n}\n') + '\n}';
    const note = new Function('CAR_LABEL', 'esc', 'h', `${part}; return ${name === 'original' ? '(c) => dayCarFilesNote({ day: "d", carFiles: c })' : 'carFilesNote'};`)('Car', String, String);
    const says = (c) => /Every clip the car wrote is here/.test(note({ carText: '', shareText: '', coverage: 'full', ...c }));
    assert.equal(says({}), true);
    for (const c of [{ coverage: 'none' }, { coverage: 'partial' }, { waiting: 3 }, { notArchived: 10 }]) assert.equal(says(c), false, JSON.stringify(c));
    assert.match(note({ coverage: 'full', notArchived: 10 }), /10 files the car wrote are of a kind this share doesn't get/);
    assert.match(note({ coverage: 'none' }), /list doesn't cover this day/);
  });

  test(`${name}: Index speeds says when clips could not be read`, async () => {
    const src = read(file);
    const code = between(src, 'async function followIndex(', name === 'original' ? '\n  }\n' : '\n}\n') + '\n}';
    const says = async (s) => {
      const told = [];
      const follow = new Function('api', 'toast', `${code}; return followIndex;`)(async () => s, (t) => told.push(t));
      await follow({ dataset: {}, isConnected: true }, true);
      return told.join();
    };
    assert.equal(await says({ last: 0 }), 'Every clip is indexed already.');
    assert.equal(await says({ last: 0, failed: 1 }), '1 clip could not be read.');
    assert.equal(await says({ last: 2, failed: 3 }), 'Speeds indexed for 2 clips. 3 clips could not be read.');
    // (days older than the newest wait for a conversion: not indexed already)
    assert.equal(await says({ last: 0, later: true }), 'Older days are read when the conversion ends.');
    assert.equal(await says({ last: 1, later: true }), 'Speeds indexed for 1 clip. Older days are read when the conversion ends.');
  });
}

test('a full share is not called read-only, in any interface', () => {
  for (const f of ['web/app.js', 'aurora/web/aurora/pages/settings.js', 'aurora/web/aurora/pages/sky.js', 'flux/web/flux/pages/overview.js', 'flux/web/flux/pages/settings.js', 'horizon/web/hz/pages/dashboard.js', 'horizon/web/hz/pages/settings.js', 'sentry/web/s6/pages/settings.js']) {
    const src = read(f.startsWith('web/') ? f : `${PACKS}/${f}`);
    for (const line of src.split('\n').filter((x) => /writable === false \?/.test(x) && /read-only/i.test(x))) assert.match(line, /\.full \?/, `${f}: ${line.trim().slice(0, 120)}`);
  }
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
    assert.match(read(file), /passwords are those of that day/, file);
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

test('an interrupted job shows no time taken, in every interface', () => {
  for (const f of ['web/app.js', ...['aurora/web/aurora/pages/jobs', 'daylight/web/dl/pages/jobs', 'flux/web/flux/pages/jobs', 'horizon/web/hz/pages/jobs', 'sentry/web/s6/pages/activity'].map((d) => `${PACKS}/${d}.js`)]) {
    const line = read(f).split('\n').find((x) => x.includes('j.tookMs ??'));
    assert.match(line, /status (===|!==) 'interrupted'/, f);
  }
});

test('footage that cannot be read and a failed update check are said, in every interface', () => {
  for (const f of ['web/app.js', `${PACKS}/aurora/web/aurora/pages/sky.js`, `${PACKS}/flux/web/flux/pages/overview.js`, `${PACKS}/horizon/web/hz/pages/dashboard.js`]) {
    assert.match(read(f), /(esc|h)\(v\.scanError\)/, f);
    assert.match(read(f), /Part of the footage can’t be read\. \$\{(esc|h)\(v\.scanPartial\)\}/, f);
  }
  for (const f of ['web/app.js', ...['aurora/web/aurora/pages/settings', 'flux/web/flux/pages/settings', 'horizon/web/hz/pages/settings', 'sentry/web/s6/pages/settings/forms'].map((d) => `${PACKS}/${d}.js`)]) {
    assert.match(read(f), /\$\{l && u\.error \? `[^`]*failed: /, f);
  }
});

test('what a conversion into a separate folder made smaller is not called saved', () => {
  for (const f of ['flux/web/flux/pages/overview', 'horizon/web/hz/pages/dashboard']) {
    const line = read(`${PACKS}/${f}.js`).split('\n').find((x) => x.includes('e.run?.savedB'));
    assert.match(line, /smaller/, f);
    assert.doesNotMatch(line, /saved</, f);
    assert.doesNotMatch(line, /saved \$/, f);
  }
});
