#!/usr/bin/env node
'use strict';

// Every page of every interface in a real browser, and a whole day played in each Viewer.
// Fails on a script error, a missing script or an answer of 500 and up, on a minute that plays
// twice, and on a camera that jumps back while its clip plays. The day played has what a car
// leaves behind: an event's copies (one stamped a second later), an empty front file and a rear
// file that is shorter than the others.
//
//   node tools/checks/browser.js --bin lean/target/release/sentry-lean
//        [--only daylight,flux] [--app-root DIR]
//
// Needs Chrome (it plays H.264), ffmpeg, and playwright-core where NODE_PATH finds it.
// The Tests workflow runs it; the app itself needs none of this.

const fs = require('fs');
const os = require('os');
const path = require('path');
const https = require('https');
const net = require('net');
const { spawn, spawnSync } = require('child_process');
const { chromium } = require('playwright-core');

const REPO = path.join(__dirname, '..', '..');
const PASSWORD = 'browser check password';
const CAR = 'check-car';
const DAY = '2024-06-01';
const MINUTES = ['10-00', '10-01', '10-02', '10-03', '10-04'];
const arg = (name, def) => { const i = process.argv.indexOf(`--${name}`); return i === -1 ? def : process.argv[i + 1]; };
const BIN = path.resolve(arg('bin', path.join(REPO, 'lean', 'target', 'release', 'sentry-lean')));
// (the pages to check: this checkout's, or another one's with --app-root)
const APP_ROOT = path.resolve(arg('app-root', REPO));

const day = `#/viewer?day=${DAY}`;
const INTERFACES = {
  original: { pages: ['overview', 'footage', 'encoder', 'policies', 'jobs', 'bin', 'notifications', 'drives', 'account', 'sentryusb', 'health', 'settings'], day },
  sentry: { pages: ['overview', 'footage', 'encoder', 'activity', 'bin', 'notifications', 'drives', 'account', 'server', 'health', 'settings', 'settings/cleanup'], day },
  horizon: { pages: ['dashboard', 'footage', 'encoder', 'policies', 'jobs', 'bin', 'alerts', 'drives', 'account', 'sentryusb', 'health', 'settings'], day },
  flux: { pages: ['overview', 'footage', 'encoder', 'policies', 'jobs', 'bin', 'notifications', 'drives', 'account', 'sentryusb', 'health', 'settings'], day },
  aurora: { pages: ['sky', 'footage', 'encoder', 'policies', 'jobs', 'bin', 'alerts', 'drives', 'account', 'sentryusb', 'health', 'settings'], day: `#/viewer/${CAR}/day/${DAY}` },
  daylight: { pages: ['home', 'footage', 'encoder', 'policies', 'jobs', 'bin', 'notifications', 'drives', 'account', 'sentryusb', 'health', 'server', 'more', 'settings'], day }
};

function run(cmd, args) {
  const r = spawnSync(cmd, args, { encoding: 'utf8' });
  if (r.status !== 0) throw new Error(`${cmd} failed: ${r.stderr || r.error}`);
}

/** The day's footage, made once and copied for each server. */
function makeFootage(root) {
  const clips = path.join(root, 'made');
  fs.mkdirSync(clips, { recursive: true });
  const make = (name, seconds) => run('ffmpeg', ['-hide_banner', '-loglevel', 'error', '-y', '-f', 'lavfi', '-i', `testsrc=size=320x240:rate=36:duration=${seconds}`,
    '-c:v', 'libx264', '-preset', 'ultrafast', '-g', '18', '-pix_fmt', 'yuv420p', '-movflags', '+faststart', path.join(clips, name)]);
  make('long.mp4', 3);
  make('short.mp4', 1.5);
  const recent = path.join(root, 'footage', 'TeslaCam', 'RecentClips');
  const event = path.join(root, 'footage', 'TeslaCam', 'SavedClips', `${DAY}_10-03-30`);
  fs.mkdirSync(recent, { recursive: true });
  fs.mkdirSync(event, { recursive: true });
  const put = (dir, stamp, cam, clip) => fs.copyFileSync(path.join(clips, clip), path.join(dir, `${DAY}_${stamp}-${cam}.mp4`));
  for (const m of MINUTES) {
    for (const cam of ['front', 'back', 'left_repeater', 'right_repeater']) {
      if (m === '10-02' && cam === 'front') fs.writeFileSync(path.join(recent, `${DAY}_${m}-00-front.mp4`), '');
      else put(recent, `${m}-00`, cam, m === '10-01' && cam === 'back' ? 'short.mp4' : 'long.mp4');
    }
  }
  for (const cam of ['front', 'back', 'left_repeater', 'right_repeater']) {
    put(event, '10-01-01', cam, 'long.mp4');
    put(event, '10-03-00', cam, 'long.mp4');
  }
  fs.writeFileSync(path.join(event, 'event.json'), JSON.stringify({ timestamp: `${DAY}T10:03:30`, city: 'Austin', est_lat: '30.2672', est_lon: '-97.7431', reason: 'user_interaction_honk', camera: '0' }));
}

const freePort = () => new Promise((resolve) => {
  const s = net.createServer().listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => resolve(port)); });
});
const up = (base) => new Promise((resolve) => {
  const req = https.get(`${base}/healthz`, { rejectUnauthorized: false }, (res) => { res.resume(); resolve(res.statusCode === 200); });
  req.on('error', () => resolve(false));
  req.setTimeout(1000, () => { req.destroy(); resolve(false); });
});
async function until(what, ms, test) {
  for (const end = Date.now() + ms; ;) {
    const got = await test();
    if (got) return got;
    if (Date.now() > end) throw new Error(`${what}: not within ${ms / 1000} s`);
    await new Promise((r) => setTimeout(r, 100));
  }
}

async function startServer(root, name) {
  const dir = path.join(root, name);
  fs.cpSync(path.join(root, 'footage'), path.join(dir, 'footage'), { recursive: true, preserveTimestamps: true });
  const port = await freePort();
  const child = spawn(BIN, [], {
    env: {
      ...process.env, PORT: String(port), HOST: '127.0.0.1', DATA_PATH: path.join(dir, 'data'), FOOTAGE_PATH: path.join(dir, 'footage'), VEHICLE_NAME: 'Check Car',
      RUN_DIR: path.join(dir, 'run'), UI_PASSWORD: PASSWORD, TZ: 'UTC', LOG_LEVEL: 'warn', TLS_MODE: 'auto', CAN_PORT: String(await freePort()), APP_ROOT
    },
    stdio: ['ignore', 'ignore', fs.openSync(path.join(root, `${name}.log`), 'a')]
  });
  const base = `https://127.0.0.1:${port}`;
  await until(`${name}: the server`, 30000, async () => {
    if (child.exitCode !== null) throw new Error(`${name}: the server ended (${child.exitCode}): ${fs.readFileSync(path.join(root, `${name}.log`), 'utf8').slice(-600)}`);
    return up(base);
  });
  return { base, child };
}

/** Runs in every frame: which minute plays, and cameras that jump back within their clip. */
function watchVideos() {
  const last = new Map();
  const clipOf = (v) => {
    let s = v.currentSrc || '';
    try { s = decodeURIComponent(s); } catch { /* as it is */ }
    return /\d{4}-\d\d-\d\d_(\d\d-\d\d)-\d\d-(\w+)\.mp4/.exec(s);
  };
  setInterval(() => {
    const now = new Set();
    for (const v of document.querySelectorAll('video')) {
      const c = clipOf(v);
      const was = last.get(v);
      if (c && was && was.src === v.currentSrc && was.t - v.currentTime > 0.7) window.smSaw({ back: `${c[2]} of ${c[1]} went from ${was.t.toFixed(2)} to ${v.currentTime.toFixed(2)} s` });
      last.set(v, { src: v.currentSrc, t: v.currentTime });
      if (c && !v.paused && !v.ended && v.currentTime > 0.1) now.add(c[1]);
    }
    if (now.size === 1) window.smSaw({ minute: [...now][0] });
  }, 50);
}

async function check(browser, root, name) {
  const { pages, day: dayLink } = INTERFACES[name];
  const problems = [];
  const server = await startServer(root, name);
  const started = Date.now();
  let context;
  try {
    context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    // (maps and fonts of other hosts are not part of this check)
    await context.route((u) => u.origin !== server.base && /^https?:$/.test(u.protocol), (r) => r.abort());
    const ask = async (method, url, data) => {
      const r = await context.request.fetch(server.base + url, { method, data, headers: { 'X-Requested-With': 'sentry-six-manager' } });
      if (!r.ok()) throw new Error(`${name}: ${method} ${url}: ${r.status()} ${(await r.text()).slice(0, 200)}`);
      return r.json();
    };
    await ask('POST', '/api/auth/login', { username: 'admin', password: PASSWORD });
    await ask('PUT', '/api/ui-packs/active', { id: name === 'original' ? null : name });
    await until(`${name}: the day's footage`, 30000, async () => (await ask('GET', `/api/vehicles/${CAR}/days`)).days?.some((d) => d.day === DAY));

    let where = '';
    const seen = [];
    const wire = (page) => {
      page.on('pageerror', (e) => problems.push(`${where}: ${String(e.stack || e).split('\n').slice(0, 3).join(' | ')}`));
      page.on('response', (r) => {
        const u = new URL(r.url());
        if (u.origin !== server.base) return;
        if (r.status() >= 500 || (r.status() === 404 && /\.(m?js|css)$/.test(u.pathname))) problems.push(`${where}: ${r.status()} ${r.request().method()} ${u.pathname}`);
      });
    };
    await context.exposeFunction('smSaw', (x) => { seen.push(x); });
    for (const [size, viewport] of [['desktop', { width: 1440, height: 900 }], ['phone', { width: 390, height: 844 }]]) {
      const page = await context.newPage();
      wire(page);
      await page.setViewportSize(viewport);
      where = `${size}, start`;
      await page.goto(`${server.base}/`, { waitUntil: 'load' });
      for (const p of pages) {
        where = `${size} #/${p}`;
        await page.evaluate((h) => { location.hash = h; }, `#/${p}`);
        // (live updates keep a connection open: the page is done when nothing was asked for a moment)
        await page.waitForLoadState('networkidle', { timeout: 4000 }).catch(() => {});
        await page.waitForTimeout(400);
        const text = await page.evaluate(() => document.body.innerText.trim().length);
        if (text < 40) problems.push(`${where}: the page is empty`);
      }
      await page.close();
    }

    // the whole day, from a page of its own
    where = 'whole day';
    const page = await context.newPage();
    wire(page);
    await page.addInitScript(watchVideos);
    await page.goto(`${server.base}/${dayLink}`, { waitUntil: 'load' });
    const played = () => seen.filter((x) => x.minute).map((x) => x.minute).filter((m, i, a) => m !== a[i - 1]);
    const press = async () => {
      for (const f of page.frames()) {
        const b = f.locator('#vw-play, #c-play, #play, #playBtn').first();
        if (await b.isVisible().catch(() => false) && await b.isEnabled().catch(() => false)) { await b.click({ timeout: 2000 }).catch(() => {}); return true; }
      }
      return false;
    };
    await until('it starts by itself', 8000, () => played().length).catch(() => until('a Play button', 20000, press));
    try {
      await until(`the last minute of the day (${MINUTES.at(-1)})`, 60000, () => played().includes(MINUTES.at(-1)));
      // (what follows the last minute would be one played again)
      await page.waitForTimeout(5000);
    } catch (e) {
      problems.push(`whole day: ${e.message}; played ${played().join(' ') || 'nothing'}`);
      await page.screenshot({ path: path.join(root, `${name}.png`) }).catch(() => {});
    }
    const order = played();
    for (const m of new Set(order.filter((x, i) => order.indexOf(x) !== i))) problems.push(`whole day: ${m} played again; the order was ${order.join(' ')}`);
    for (const m of MINUTES) if (!order.includes(m)) problems.push(`whole day: ${m} was not played; the order was ${order.join(' ')}`);
    for (const b of new Set(seen.filter((x) => x.back).map((x) => x.back))) problems.push(`whole day: a camera jumped back: ${b}`);
    console.log(`${problems.length ? 'FAIL' : 'ok  '} ${name}: ${pages.length} pages at two sizes, the day as ${order.join(' ')} (${Math.round((Date.now() - started) / 1000)} s)`);
  } catch (e) {
    problems.push(String(e.message || e));
    console.log(`FAIL ${name}`);
  } finally {
    await context?.close().catch(() => {});
    server.child.kill('SIGTERM');
  }
  for (const p of [...new Set(problems)]) console.log(`  problem: ${name}, ${p}`);
  return problems.length;
}

async function main() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'sm-browser-'));
  let failed = 0;
  let browser;
  try {
    makeFootage(root);
    browser = await chromium.launch({ channel: 'chrome', args: ['--autoplay-policy=no-user-gesture-required'] });
    // two at a time: more would make the playing itself stutter on a small machine
    const names = (arg('only') ? arg('only').split(',') : Object.keys(INTERFACES)).slice();
    await Promise.all([0, 1].map(async () => { while (names.length) failed += await check(browser, root, names.shift()); }));
  } finally {
    await browser?.close().catch(() => {});
    if (!process.argv.includes('--keep')) fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
  console.log(failed ? `FAIL: ${failed} problems` : 'PASS: every page opened and every Viewer played the day once');
  return failed ? 1 : 0;
}

main().then((code) => process.exit(code), (e) => { console.error(e.stack || e.message); process.exit(2); });
