'use strict';
require('./checks/webImports');

// The Encoder page's failed clips: an unsafe-owned-path refusal shows why, in
// plain words, with the check's own words under them.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const load = () => import(pathToFileURL(path.join(__dirname, '../src/renderer/scripts/features/footageConverter.js')).href);

test('a refusal detail reads in plain words, with the check kept', async () => {
  const { refusalWhy } = await load();
  const why = (detail) => refusalWhy({ code: 'unsafe-owned-path', retryable: false, detail });
  assert.deepEqual(why('remove-exact-owned: nlink 2 != 1 (state owned)'), {
    plain: 'The file has a second name (a hard link, often left by a backup or deduplication), so it was not touched.',
    detail: 'remove-exact-owned: nlink 2 != 1 (state owned)',
  });
  assert.match(why('assert-regular-unaliased: realpath differs from path (linked folder)').plain, /linked folder/);
  assert.match(why('copy-asset: destination is outside the destination root').plain, /outside the folder/);
  assert.match(why('assert-regular-unaliased: dev 41 != 40').plain, /replaced or moved/);
  assert.match(why('read-exact: size 10 != 12').plain, /changed while/);
  assert.match(why('something new').plain, /safety check/);
  assert.equal(why('something new').detail, 'something new');
});

test('a reason lost to a restart says so; a failure without a detail shows nothing more', async () => {
  const { refusalWhy } = await load();
  const lost = refusalWhy({ code: 'unsafe-owned-path', detail: 'not known: this clip failed before the server last restarted; run it again (Retry failed, or a new job if Retry failed is refused) to see why' });
  assert.match(lost.plain, /not known.*restarted.*Retry failed/);
  assert.equal(lost.detail, '');
  assert.equal(refusalWhy({ code: 'source-changed', retryable: false }), null);
  assert.equal(refusalWhy(undefined), null);
});

test('the words can be translated', async () => {
  const { refusalWhy } = await load();
  const why = refusalWhy({ detail: 'x: nlink 3 != 1' }, (key) => `<${key}>`);
  assert.equal(why.plain, '<refusalHardLink>');
});

// source-changed: the original is not provably the version converted. The
// Studio page and the other interfaces (web/clipFailure.js) say the same.
const loadShared = () => import(pathToFileURL(path.join(__dirname, '../web/clipFailure.js')).href);
const CHANGED = [
  ['capture-source: ctime_ns changed while hashed 1 -> 2 (dev, ino, size and mtime unchanged); read again: ctime_ns changed while hashed 2 -> 3 (dev, ino, size and mtime unchanged); contents the same both times', /metadata time \(ctime\) changed, its contents did not/],
  ['source-identity: nlink 2 != 1 (also named "BACKUP-2026-08-30_20-53-04-back.mp4" (the Encoder\'s backup name for the original, left by an earlier replace that did not finish) in its folder)', /second name \(a hard link\), BACKUP-… beside it, left by an earlier Encoder replace/],
  ['source-identity: nlink 2 != 1 (no other name for it in its folder: the other link is elsewhere, e.g. a backup or deduplication tool)', /second name \(a hard link\), often made by a backup/],
  ['source-identity: ino 5 != 4', /replaced by another file/],
  ['source-identity: dev 44 != 42', /mounted again/],
  ['source-identity: size 10 != 12', /its size changed/],
  ['verify-source: bytes read 10 != size 12 (stat)', /its size changed/],
  ['source-identity: lstat ENOENT (no file at its name now: moved or deleted)', /moved or deleted/],
  ['link-backup: full hash: sha256 differs from record', /its contents changed/],
  ['capture-source: ctime_ns changed while hashed 1 -> 2 (dev, ino, size and mtime unchanged); read again: its bytes differ (sha256)', /its contents changed/],
  ['capture-source: mtime_ns changed while hashed 1 -> 2', /written to while it was read/],
  ['source-identity: realpath differs from path (linked folder)', /linked folder/],
  ['something new', /^The file changed after it was checked\. The original was kept/],
];

test('a source-changed detail reads in plain words, and the original was kept', async () => {
  const { refusalWhy } = await load();
  for (const [detail, words] of CHANGED) {
    const why = refusalWhy({ code: 'source-changed', retryable: false, detail });
    assert.match(why.plain, words, detail);
    assert.match(why.plain, /original was kept as it is, not replaced/, detail);
    assert.equal(why.detail, detail);
  }
  const lost = refusalWhy({ code: 'source-changed', detail: 'not known: this clip failed before the server last restarted; run it again (Retry failed, or a new job if Retry failed is refused) to see why' });
  assert.match(lost.plain, /not known/);
  assert.equal(lost.detail, '');
  // an unsafe-owned-path detail keeps its own words
  assert.match(refusalWhy({ code: 'unsafe-owned-path', detail: 'x: nlink 2 != 1' }).plain, /so it was not touched/);
});

test('every interface says the same as the Studio page', async () => {
  const { refusalWhy } = await load();
  const { clipFailureWhy } = await loadShared();
  const unsafe = ['remove-exact-owned: nlink 2 != 1 (state owned)', 'a: realpath differs from path (linked folder)', 'copy-asset: destination is outside the destination root', 'a: dev 41 != 40', 'read-exact: size 10 != 12', 'something new', 'not known: x'];
  for (const [code, details] of [['source-changed', CHANGED.map(([d]) => d).concat('not known: x')], ['unsafe-owned-path', unsafe]]) {
    for (const detail of details) assert.deepEqual(clipFailureWhy({ code, detail }), refusalWhy({ code, detail }), `${code} ${detail}`);
  }
  for (const code of ['out-of-memory', 'encoder-killed', 'source-read-only']) {
    assert.ok(clipFailureWhy({ code }).plain, code);
    assert.deepEqual(clipFailureWhy({ code }), refusalWhy({ code }), code);
  }
  assert.equal(clipFailureWhy({ code: 'source-changed' }), null);
  assert.equal(clipFailureWhy(undefined), null);
});

test('every failure code has plain words, the same in every interface, and no code is shown bare', async () => {
  const fs = require('node:fs');
  const studio = await load();
  const shared = await loadShared();
  const table = (file) => {
    const src = fs.readFileSync(path.join(__dirname, '..', file), 'utf8').replace(/\r\n/g, '\n');
    return src.slice(src.indexOf('const CODE_WORDS = ['), src.indexOf('\n];', src.indexOf('const CODE_WORDS = [')));
  };
  assert.ok(studio.CODE_WORDS.length > 20);
  assert.equal(table('web/clipFailure.js'), table('src/renderer/scripts/features/footageConverter.js'));
  const codes = studio.CODE_WORDS.flatMap(([, , list]) => list.split(' '));
  assert.equal(new Set(codes).size, codes.length, 'each code once');
  // the checks a converted clip can fail (verifier.rs)
  const verifier = fs.readFileSync(path.join(__dirname, '../lean/src/converter/verifier.rs'), 'utf8');
  const reasons = [...verifier.slice(verifier.indexOf('pub mod reasons'), verifier.indexOf('use reasons')).matchAll(/&str = "([a-z-]+)"/g)].map((m) => m[1]).filter((c) => c !== 'invalid-input');
  assert.ok(reasons.length > 15);
  for (const code of [...reasons, 'source-read-only', 'encoder-failed', 'destination-collision', 'insufficient-replacement-space', 'operation-failed']) {
    assert.ok(shared.codeWords(code), code);
    assert.equal(studio.codeWords(code), shared.resultText(code), code);
    assert.equal(shared.codeWords(code.toUpperCase().replace(/-/g, '_')), shared.codeWords(code));
  }
  assert.equal(studio.codeWords('source-read-only', (key) => `<${key}>`), '<whyReadOnly>');
  assert.equal(studio.codeWords('brand-new'), null);
  assert.equal(shared.errorWords('SOURCE_UNAVAILABLE'), 'The folder can\'t be reached right now; is the share connected?');
  assert.equal(shared.errorWords('BRAND_NEW'), 'Something went wrong (brand new); the server log has more.');
  assert.equal(shared.errorWords('This account can only watch footage.'), 'This account can only watch footage.');
  assert.match(shared.errorWords(undefined), /^Something went wrong/);
});

test('the clips tables of the other interfaces show a failed clip\'s reason', () => {
  const fs = require('node:fs');
  for (const page of ['flux/web/flux', 'horizon/web/hz', 'aurora/web/aurora', 'daylight/web/dl']) {
    const src = fs.readFileSync(path.join(__dirname, `../examples/ui-packs/${page}/pages/encoder.js`), 'utf8');
    assert.match(src, /import \{ clipFailureWhy, keptFileReason, withKeptOriginals \} from '\/web\/clipFailure\.js';/, page);
    assert.match(src, /snap = withKeptOriginals\(s\)/, page);
    assert.match(src, /keptFileReason\(i\)/, page);
    assert.match(src, /clipFailureWhy\(i\)/, page);
  }
});

test('Expert and the other interfaces explain invalid MP4 starts without guessing why or offering Retry', async () => {
  const { createFootageConverterController, refusalWhy } = await load();
  const { clipFailureWhy, keptFileReason, withKeptOriginals } = await loadShared();
  const reason = "The start of this file doesn't match the MP4 format. The Encoder left it unchanged.";
  const code = 'source-invalid-mp4-start';
  const clip = {kind:'video', state:'skipped', relativePath:'start.mp4', resultCode:code};
  const unknown = {kind:'video', state:'failed', relativePath:'unknown.mp4', resultCode:'video-inspection-inconclusive',
    failure:{code:'video-inspection-failed', retryable:false}};
  assert.equal(keptFileReason(clip), reason);
  assert.equal(keptFileReason(unknown), null);
  for (const explain of [refusalWhy, clipFailureWhy]) {
    assert.deepEqual(explain(clip), {plain:reason, detail:''});
    assert.deepEqual(explain({code}), {plain:reason, detail:''});
    assert.equal(explain(unknown), null);
  }
  for (const mixed of [false, true]) {
    const current = {id:'job', revision:1, state:'completed', summary:{files:0}, items:mixed ? [clip, unknown] : [clip],
      itemsTruncated:true, itemStateCounts:{skipped:301, failed:mixed ? 1 : 0},
      itemKeptCounts:{[code]:300, 'source-unfinished-file':1}};
    assert.equal(withKeptOriginals(current), current);
    const elements = Object.fromEntries(['OffTargetRows', 'ErrorRows', 'CountSkipped', 'CountFailed', 'Retry']
      .map(k => ['#converter' + k, new EventTarget()]));
    const root = {querySelector:k => elements[k], querySelectorAll:() => []};
    const api = {getConverterCapabilities:async () => ({ok:true, value:{}}), getCurrentConverterJob:async () => ({ok:true, value:current})};
    const ctl = createFootageConverterController({api, root, storage:null, autoPollMs:0});
    try {
      await ctl.init();
      const rows = elements['#converterOffTargetRows'].textContent.split('\n');
      assert.ok(rows.some(line => line.includes('start.mp4') && line.includes('Kept as recorded') && line.includes(reason)));
      assert.ok(rows.some(line => line.includes('299 more kept as recorded') && line.includes(reason)));
      assert.ok(rows.some(line => line.includes('1 more kept as recorded') && line.includes('car stopped recording')));
      assert.equal(elements['#converterRetry'].disabled, !mixed);
      assert.equal(elements['#converterErrorRows'].hidden, !mixed);
      assert.equal(elements['#converterCountFailed'].textContent, mixed ? '1' : '0');
      assert.equal(elements['#converterCountSkipped'].textContent, '301');
    } finally { ctl.destroy(); }
  }
});

test('Expert shows unfinished files with kept clips and only retries other failures', async () => {
  const { createFootageConverterController, refusalWhy } = await load();
  const { clipFailureWhy, withKeptOriginals, UNFINISHED_FILE } = await loadShared();
  const { KEPT_REASONS } = await import('../examples/ui-packs/sentry/web/s6/encoderModel.js');
  assert.equal(UNFINISHED_FILE, KEPT_REASONS['source-unfinished-file']);
  const code = 'video-inspection-failed';
  const old = {kind:'video', state:'failed', relativePath:'old.mp4', resultCode:code, failure:{code, retryable:false}};
  const cut = {kind:'video', state:'skipped', relativePath:'cut.mp4', resultCode:'source-unfinished-file'};
  const io = {...old, relativePath:'share.mp4', failure:{code, retryable:true}};
  for (const explain of [refusalWhy, clipFailureWhy]) {
    assert.deepEqual(explain(old.failure), {plain:UNFINISHED_FILE, detail:''});
    assert.deepEqual(explain({code:cut.resultCode}), {plain:UNFINISHED_FILE, detail:''});
    assert.deepEqual(explain(cut), {plain:UNFINISHED_FILE, detail:''});
    assert.equal(explain({...old, attempts:1}), null);
    assert.equal(explain({...old, resultCode:'cleanup-pending'}), null);
    assert.equal(explain(io.failure), null);
    assert.notEqual(explain({...old.failure, detail:'read error'})?.plain, UNFINISHED_FILE);
  }
  for (const mixed of [false, true]) {
    const rows = [old, cut, ...(mixed ? [io] : [])];
    const current = {id:'job', revision:1, state:'completed', items:rows, summary:{files:0}};
    const elements = Object.fromEntries(['OffTargetRows', 'ErrorRows', 'CountSkipped', 'CountFailed', 'SummarySkipped',
      'SummaryFailed', 'Retry'].map(k => ['#converter' + k, new EventTarget()]));
    const root = {querySelector: k => elements[k], querySelectorAll: () => []};
    const api = {getConverterCapabilities: async () => ({ok:true, value:{}}), getCurrentConverterJob: async () => ({ok:true, value:current})};
    const ctl = createFootageConverterController({api, root, storage:null, autoPollMs:0});
    try {
      await ctl.init();
      const text = elements['#converterOffTargetRows'].textContent;
      assert.ok(text.includes(UNFINISHED_FILE) && text.includes('old.mp4') && text.includes('cut.mp4'));
      assert.doesNotMatch(text, /source-unfinished-file|video-inspection-failed/);
      assert.equal(elements['#converterRetry'].disabled, !mixed);
      assert.equal(elements['#converterErrorRows'].hidden, !mixed);
      for (const prefix of ['Count', 'Summary']) {
        assert.equal(elements['#converter' + prefix + 'Skipped'].textContent, '2');
        assert.equal(elements['#converter' + prefix + 'Failed'].textContent, mixed ? '1' : '0');
      }
      assert.equal(old.state, 'failed', 'the original snapshot stays intact');
    } finally { ctl.destroy(); }
  }
  const paged = withKeptOriginals({items:[old], itemStateCounts:{failed:301}, videoStateCounts:{failed:301},
    itemKeptCounts:{'source-unfinished-file':2}, itemFailureCounts:[{code, retryable:false, count:300}, {code, retryable:true, count:1}]});
  assert.deepEqual(paged.itemStateCounts, {failed:1, skipped:300});
  assert.deepEqual(paged.videoStateCounts, paged.itemStateCounts);
  assert.equal(paged.itemKeptCounts['source-unfinished-file'], 302);
  assert.equal(withKeptOriginals(paged), paged);
});

test('a converter request refused in the Sentry interface or in Horizon\'s top bar says why in words', () => {
  const fs = require('node:fs');
  const pack = (f) => fs.readFileSync(path.join(__dirname, '../examples/ui-packs', f), 'utf8');
  const core = pack('sentry/web/s6/core.js');
  assert.equal(core.match(/throw await refused\(out\)/g)?.length, 2);
  assert.match(core, /new Error\(out\?\.error\?\.message \|\| errorWords\(code\)\), \{ code \}/);
  assert.match(pack('horizon/web/hz/main.js'), /toast\(errorWords\(r\.error\?\.code\), 'bad'\)/);
});

test('a cancel that failed for the connection or a sign-out never offers to set the job aside', async () => {
  const { cancelFailureOffersDiscard } = await load();
  for (const code of ['NETWORK_ERROR', 'SIGNED_OUT', 'JOB_ACTIVE', 'SERVICE_SHUTDOWN', 'CANCELLED', 'CONVERTER_STARTING', 'CONVERTER_FAILED']) assert.equal(cancelFailureOffersDiscard(code), false, code);
  for (const code of ['RECOVERY_REQUIRED', 'INVALID_MANIFEST', 'OWNED_CLEANUP_FAILED']) assert.equal(cancelFailureOffersDiscard(code), true, code);
});

const reason = 'Could not read the saved conversion pauses';
const failed = { ok: false, error: { code: 'CONVERTER_FAILED', message: reason } };
const starting = { ok: false, error: { code: 'CONVERTER_STARTING' } };
const expected = `The Encoder couldn't start: ${reason}. Fix the problem, then restart the container.`;

test('the Encoder keeps the server explanation visible and still distinguishes an in-progress start', async () => {
  const { createFootageConverterController } = await load();
  const root = { querySelector: () => null, querySelectorAll: () => [], getElementById: () => null };
  for (const result of [starting, failed]) {
    const notices = [];
    const api = { getConverterAuto: async () => result, getConverterCapabilities: async () => result };
    const controller = createFootageConverterController({ api, root, storage: null, autoPollMs: 0, notify: (...args) => notices.push(args) });
    try {
      await controller.init();
      assert.equal(notices.length, 1);
      if (result === starting) assert.match(notices[0][0], /still starting/);
      else {
        assert.equal(notices[0][0], expected);
        assert.equal(notices[0][1].timeoutMs, 0);
      }
    } finally { controller.destroy(); }
  }
});

test('vehicle settings keep the reason from the invoke response', async (t) => {
  const vehicle = require('../web/vehicleEncoding.js');
  t.mock.method(globalThis, 'fetch', async () => Response.json(failed));
  await assert.rejects(vehicle.invoke('getAuto'), (err) => vehicle.errorText(err) === expected);
  assert.match(vehicle.errorText(starting.error), /still starting/);
});

test('vehicle settings recheck a starting Encoder and stop at a permanent failure', async (t) => {
  const { mount } = require('../web/vehicleEncoding.js');
  const el = { ownerDocument: { getElementById: () => true }, addEventListener() {} };
  const retries = [];
  t.mock.method(globalThis, 'setTimeout', fn => retries.push(fn));
  t.mock.method(globalThis, 'fetch', async () => Response.json({ vehicles: [] }));
  let error = starting.error;
  const scope = { check() {}, invoke: async () => { throw error; } };
  const view = mount(el, { scope });
  await view.ready;
  assert.match(el.innerHTML, /still starting/);
  error = failed.error;
  await retries.shift()();
  assert.ok(el.innerHTML.includes(reason));
  assert.equal(retries.length, 0);
  view.destroy();
});

test('the saved settings line changes from starting to failed without reselecting the car', async (t) => {
  const { encoderLine } = require('../web/vehicleEncoding.js');
  const line = { isConnected: true };
  const host = { ownerDocument: { getElementById: () => true }, querySelector: () => line };
  let calls = 0;
  t.mock.method(globalThis, 'fetch', async () => Response.json(++calls === 1 ? starting : failed));
  t.mock.method(globalThis, 'setTimeout', fn => queueMicrotask(fn));
  await encoderLine(host, { folder: '/car' });
  assert.equal(line.textContent, expected);
  assert.equal(calls, 2);
});

test('each Encoder page shows the reason as text after startup fails', async (t) => {
  // Resolve web-root imports as the browser would. Leave Daylight's router
  // out of the test so importing its Encoder does not start the whole app.
  const { readFileSync } = require('node:fs');
  const root = pathToFileURL(path.resolve(__dirname, '..') + path.sep);
  const alive = () => true;
  globalThis.document = new EventTarget();
  globalThis.window = globalThis;
  t.after(() => { delete globalThis.document; delete globalThis.window; });
  const delay = setTimeout;
  t.mock.method(globalThis, 'setTimeout', (fn, ms) => ms === 3000 ? queueMicrotask(fn) : delay(fn, ms));
  let reads;
  t.mock.method(globalThis, 'fetch', async url => {
    if (url === '/api/auth/me') return Response.json({ role: 'admin' });
    return Response.json(++reads === 1 ? starting : { ok: false, error: { ...failed.error, message: 'Cannot open <folder>.' } });
  });
  for (const folder of ['aurora/web/aurora', 'daylight/web/dl', 'sentry/web/s6', 'flux/web/flux', 'horizon/web/hz']) {
    const base = new URL(`examples/ui-packs/${folder}/`, root);
    const source = readFileSync(new URL('pages/encoder.js', base), 'utf8')
      .replace("import { go } from '../app.js';", '')
      .replaceAll("'/web/", `'${root.href}web/`).replaceAll("from '../", `from '${base.href}`);
    const page = await import('data:text/javascript;base64,' + Buffer.from(source).toString('base64'));
    const { invoke } = await import(new URL('core.js', base));
    const view = { querySelector: () => ({}) };
    const ctx = { alive, seq: alive, current: () => ({ id: 'car' }), scope: { invoke, alive }, body: view, view, query: new URLSearchParams() };
    reads = 0;
    if (folder.startsWith('aurora')) await page.default.mount(ctx);
    else if (folder.startsWith('daylight')) await page.render(ctx);
    else if (folder.startsWith('sentry')) await page.render(view, ctx);
    else await page.default.mount(view, ctx);
    assert.equal(reads, 2, folder);
    assert.match(view.innerHTML, /role="alert".*Cannot open &lt;folder&gt;\. Fix the problem, then restart the container\./, folder);
  }
});

test('a page opened during startup rechecks until it has an answer or the user leaves', async (t) => {
  const { readAfterStartup } = await import('../web/converterStatus.js');
  t.mock.method(globalThis, 'setTimeout', fn => queueMicrotask(fn));
  for (const throws of [false, true]) {
    let calls = 0, shown = 0;
    const read = async () => {
      const result = ++calls === 1 ? starting : failed;
      if (throws) throw result.error;
      return result;
    };
    const outcome = await readAfterStartup(read, () => true, () => shown++).catch(error => ({ error }));
    assert.equal(outcome.error, failed.error);
    assert.deepEqual([calls, shown], [2, 1]);
    calls = 0;
    let alive = true;
    await readAfterStartup(read, () => alive, () => { alive = false; });
    assert.equal(calls, 1);
  }
});
