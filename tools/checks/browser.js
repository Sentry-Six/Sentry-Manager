#!/usr/bin/env node
'use strict';

// Every page of every interface in a real browser, and a whole day played in each Viewer.
// Fails on a script error, a missing script or an answer of 500 and up, on a minute that plays
// twice, and on a camera that jumps back while its clip plays. The day played has what a car
// leaves behind: an event's copies (one stamped a second later), an empty front file and a rear
// file that is shorter than the others. Its drive runs over the top of an hour: the hours of the day
// in Footage, one hour in the Viewer, its Export and the picture over the timeline are checked too
// (checkHours; not for pages from before they were there). Where the days are a list beside or above the
// open day, picking an older one must leave that list where it is (checkDays). With one camera large
// Flux and Aurora ask for no more than two cameras of a clip, and all are back in the grid
// (checkCameras). An account that may only watch opens the day in the original interface (checkWatcher).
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

const REPO = path.join(__dirname, '..', '..');
const PASSWORD = 'browser check password';
const CAR = 'check-car';
const DAY = '2024-06-01';
const MINUTES = ['09-58', '09-59', '10-00', '10-01', '10-02', '10-03', '10-04'];
// the hour opened by itself: the first one, so playing on past its end would show
const HOUR = '09';
const HOUR_MINUTES = MINUTES.filter((m) => m.startsWith(HOUR));
const arg = (name, def) => { const i = process.argv.indexOf(`--${name}`); return i === -1 ? def : process.argv[i + 1]; };
const BIN = path.resolve(arg('bin', path.join(REPO, 'lean', 'target', 'release', 'sentry-lean')));
// (the pages to check: this checkout's, or another one's with --app-root)
const APP_ROOT = path.resolve(arg('app-root', REPO));

// (pages from before the day by the hour have none of it to check)
const HAS_HOURS = fs.existsSync(path.join(APP_ROOT, 'web', 'dayHours.js'));

const day = `#/viewer?day=${DAY}`;
// footage: the address of the day in Footage (toggle: what opens it there); card: one of its recordings
const INTERFACES = {
  original: { pages: ['overview', 'footage', 'encoder', 'policies', 'jobs', 'bin', 'notifications', 'drives', 'account', 'sentryusb', 'health', 'settings'], day,
    footage: '#/footage', toggle: `.day[data-day="${DAY}"] [data-toggle]`, card: '.recs .rec' },
  sentry: { pages: ['overview', 'footage', 'encoder', 'activity', 'bin', 'notifications', 'drives', 'account', 'sentryusb', 'health', 'health/server', 'health/logs', 'settings', 'settings/cleanup'], day,
    footage: `#/footage?from=${DAY}&to=${DAY}`, card: '.day-recs .recording' },
  horizon: { pages: ['dashboard', 'footage', 'encoder', 'policies', 'jobs', 'bin', 'alerts', 'drives', 'account', 'sentryusb', 'health', 'settings'], day,
    footage: `#/footage?day=${DAY}`, card: '#ft-tracks .track', days: '#ft-days' },
  flux: { pages: ['overview', 'footage', 'encoder', 'policies', 'jobs', 'bin', 'notifications', 'drives', 'account', 'sentryusb', 'health', 'settings'], day,
    footage: `#/footage?day=${DAY}`, card: '#fo-table tr[data-id]', days: '#fo-days' },
  aurora: { pages: ['sky', 'footage', 'encoder', 'policies', 'jobs', 'bin', 'alerts', 'drives', 'account', 'sentryusb', 'health', 'settings'], day: `#/viewer/${CAR}/day/${DAY}`,
    footage: `#/footage/${DAY}`, card: '.recs .rec', days: '#strip' },
  daylight: { pages: ['home', 'footage', 'encoder', 'policies', 'jobs', 'bin', 'notifications', 'drives', 'account', 'sentryusb', 'health', 'server', 'more', 'settings'], day,
    footage: `#/footage/${DAY}`, card: '.rec-list .rec-card' }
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

/**
 * Runs in every frame: which minute plays (and how many of its cameras), and cameras that jump back
 * within their clip. Asked for: smAt() is where the player is, smReady() how many cameras of a minute
 * have a picture, smTip() what the preview over the timeline shows.
 */
function watchVideos() {
  const last = new Map();
  const clipOf = (v) => {
    let s = v.currentSrc || '';
    try { s = decodeURIComponent(s); } catch { /* as it is */ }
    return /\d{4}-\d\d-\d\d_(\d\d-\d\d)-\d\d-(\w+)\.mp4/.exec(s);
  };
  // (a clip just given to an element puts its time at 0 a moment before currentSrc names it: v.src does at once)
  setInterval(() => {
    const now = new Set();
    let cameras = 0;
    for (const v of document.querySelectorAll('video')) {
      // Chrome resets the clock before currentSrc switches to the new
      // minute. Keep the last observation until the new file is selected.
      if (v.readyState === 0 && v.paused && v.src && v.src !== v.currentSrc) continue;
      const c = clipOf(v);
      const was = last.get(v);
      if (c && was && was.src === v.currentSrc && was.next === v.src && was.t - v.currentTime > 0.7) window.smSaw({ back: `${c[2]} of ${c[1]} went from ${was.t.toFixed(2)} to ${v.currentTime.toFixed(2)} s` });
      last.set(v, { src: v.currentSrc, next: v.src, t: v.currentTime });
      if (c && !v.paused && !v.ended && v.currentTime > 0.1) { now.add(c[1]); cameras += 1; }
    }
    if (now.size === 1) window.smSaw({ minute: [...now][0], cameras });
  }, 50);
  window.smReady = (minute) => [...document.querySelectorAll('video')].filter((v) => clipOf(v)?.[1] === minute && v.readyState >= 2 && !v.seeking).length;
  // the largest camera on screen (the first of equals): { minute, t, playing }, null while it loads or seeks
  window.smAt = () => {
    let best = null;
    for (const v of document.querySelectorAll('video')) {
      const r = v.getBoundingClientRect();
      const c = clipOf(v);
      if (c && r.width * r.height > (best?.size ?? 4)) best = { size: r.width * r.height, v, minute: c[1] };
    }
    if (!best || best.v.readyState < 2 || best.v.seeking) return null;
    return { minute: best.minute, t: best.v.currentTime, playing: !best.v.paused && !best.v.ended };
  };
  // { picture, words }, null while there is no preview
  window.smTip = () => {
    const shown = (x) => Boolean(x?.getClientRects().length);
    const tip = [...document.querySelectorAll('.sentry-tip')].find(shown);
    if (!tip) return null;
    const c = tip.querySelector('canvas');
    let light = 0;
    if (shown(c) && c.width && c.height) {
      const { data } = c.getContext('2d').getImageData(0, 0, c.width, c.height);
      for (let i = 0; i < data.length; i += 4) light = Math.max(light, data[i], data[i + 1], data[i + 2]);
    }
    const said = tip.querySelector('.sentry-tip-said');
    return { picture: light > 30, words: shown(said) ? said.textContent.trim() : '' };
  };
}

const TIMELINE = '#vw-tl, #progressBar, #scrub';
const PLAY = '#vw-play, #c-play, #play, #playBtn';
/** The frame (the page itself, or the Viewer in it) that shows `selector`, null when none does. */
async function frameWith(page, selector) {
  for (const f of page.frames()) if (await f.locator(selector).first().isVisible().catch(() => false)) return f;
  return null;
}
/** Presses the Viewer's Play button; whether there was one to press. */
async function press(page) {
  for (const f of page.frames()) {
    // (a day opened again offers the spot it was left at: that bar may lie over the buttons)
    const no = f.locator('.sentry-x-resume [data-no]').first();
    if (await no.isVisible().catch(() => false)) await no.click({ timeout: 2000 }).catch(() => {});
    const b = f.locator(PLAY).first();
    if (await b.isVisible().catch(() => false) && await b.isEnabled().catch(() => false)) { await b.click({ timeout: 2000 }).catch(() => {}); return true; }
  }
  return false;
}
/** The minutes that played, in order: what smSaw was told, one entry for each time a minute began. */
const minutesOf = (seen) => seen.filter((x) => x.minute).map((x) => x.minute).filter((m, i, a) => m !== a[i - 1]);

/**
 * A long list of days, scrolled to the older ones, with the page scrolled down in a day of 24 hours:
 * a press on a day of one hour (slow to answer) leaves the pressed day where it is, all along.
 * The days and hours are the check's own, made from the server's answers.
 */
async function checkDays({ name, base, newPage, step }) {
  const { footage, days: LIST } = INTERFACES[name];
  if (!LIST) return;
  for (const [size, viewport] of [['wide', { width: 1440, height: 900 }], ['low', { width: 1100, height: 600 }], ['phone', { width: 390, height: 844 }]]) {
    await step(`Footage, an older day picked (${size})`, async () => {
      const page = await newPage();
      try {
        await page.setViewportSize(viewport);
        const older = (n) => new Date(Date.parse(`${DAY}T00:00:00Z`) - n * 86400000).toISOString().slice(0, 10);
        await page.route((u) => u.pathname === `/api/vehicles/${CAR}/days`, async (r) => {
          const got = await (await r.fetch()).json();
          const one = got.days.find((d) => d.day === DAY);
          const days = Array.from({ length: 64 }, (_, i) => ({ ...one, day: older(i) }));
          const from = Number(new URL(r.request().url()).searchParams.get('offset') || 0);
          await r.fulfill({ json: { ...got, days: days.slice(from), total: days.length, dates: days.map((d) => d.day) } });
        });
        let answered = '';
        await page.route((u) => u.pathname === `/api/vehicles/${CAR}/hours`, async (r) => {
          const u = new URL(r.request().url());
          const date = u.searchParams.get('date');
          u.searchParams.set('date', DAY);
          const got = await (await r.fetch({ url: u.href })).json();
          const hours = Array.from({ length: date === DAY ? 24 : 1 }, (_, hour) => ({ ...got.hours[0], hour }));
          if (date !== DAY) await new Promise((done) => { setTimeout(done, 700); });
          await r.fulfill({ json: { ...got, hours } });
          answered = date;
        });
        await page.goto(`${base}/${footage}`, { waitUntil: 'load' });
        const rows = () => page.evaluate(() => [...document.querySelectorAll('.dh-row')].filter((x) => x.getClientRects().length).length);
        await until('a day of 24 hours', 20000, async () => (await rows()) === 24);
        await page.waitForTimeout(500);
        // two picks: from the long day, then from a short one further down the list
        for (const n of [40, 52]) {
          const want = older(n);
          const spot = await page.evaluate(async ([sel, day, first]) => {
            const list = document.querySelector(sel);
            const row = () => list.querySelector(`[data-day="${day}"]`);
            const wait = (ms) => new Promise((done) => { setTimeout(done, ms); });
            const l = list.getBoundingClientRect();
            const r = row().getBoundingClientRect();
            list.scrollTop += r.top - l.top - (list.clientHeight - r.height) / 2;
            list.scrollLeft += r.left - l.left - (list.clientWidth - r.width) / 2;
            await wait(700);
            // (as far down as leaves the pressed day in sight: a list beside the hours always is)
            if (first) {
              window.scrollBy({ top: 1200, behavior: 'instant' });
              const top = row().getBoundingClientRect().top;
              if (top < 190) window.scrollBy({ top: top - 190, behavior: 'instant' });
            }
            await wait(300);
            const b = row().getBoundingClientRect();
            return { x: b.left + b.width / 2, y: b.top + Math.min(30, b.height / 2), page: window.scrollY };
          }, [LIST, want, n === 40]);
          if (n === 40 && spot.page < 50) throw new Error(`the page did not scroll (${spot.page} px): nothing to see`);
          await page.mouse.move(spot.x, spot.y);
          await page.waitForTimeout(500); // (a row under the mouse may lift)
          await page.evaluate(([sel, day]) => {
            const at = () => { const r = document.querySelector(sel)?.querySelector(`[data-day="${day}"]`)?.getBoundingClientRect(); return r ? { x: r.left, y: r.top } : null; };
            const from = at();
            const moved = window.smMoved = { x: 0, y: 0 };
            const look = () => {
              if (window.smMoved !== moved) return; // (another day is watched by now)
              const now = at();
              for (const k of ['x', 'y']) if (!now || Math.abs(now[k] - from[k]) > Math.abs(moved[k])) moved[k] = now ? Math.round(now[k] - from[k]) : 9999;
              requestAnimationFrame(look);
            };
            look();
          }, [LIST, want]);
          answered = '';
          await page.mouse.click(spot.x, spot.y);
          await until(`the hours of ${want}`, 10000, async () => answered === want && (await rows()) === 1);
          await page.waitForTimeout(500);
          const moved = await page.evaluate(() => window.smMoved);
          if (Math.abs(moved.x) > 6 || Math.abs(moved.y) > 6) throw new Error(`the days list did not stay put: ${want} moved ${moved.x} px across and ${moved.y} px down`);
        }
      } finally { await page.close(); }
    });
  }
}

// one camera large, and all of them again: the buttons that do it
const CAMERAS = {
  flux: { large: ['[data-seg="layout"] button[data-v="single"]', '[data-cam-pick="left_repeater"]'], all: '[data-cam-pick="all"]', next: '#vw-next', link: `${day}&autoplay=0` },
  aurora: { large: ['.cam[data-cam="left_repeater"]'], all: '#c-all', next: '#c-next', link: INTERFACES.aurora.day }
};
/**
 * One camera large: a clip opened then asks for that camera and the one that leads, not for the
 * others (each would be read, sent and decoded for nothing). All in the grid again: the same clip
 * plays with every camera. The day is opened paused, so nothing here depends on how fast it plays.
 */
async function checkCameras({ name, base, newPage, seen, step }) {
  const ui = CAMERAS[name];
  if (!ui) return;
  const page = await newPage();
  const asked = new Set();
  page.on('request', (r) => {
    const u = new URL(r.url());
    if (u.pathname === '/api/media') asked.add(u.searchParams.get('path') || '');
  });
  const click = (s) => page.locator(s).first().dispatchEvent('click', undefined, { timeout: 10000 });
  const shows = (minute) => until(`a still picture of ${minute}`, 30000, async () => {
    const now = await page.evaluate(() => window.smAt()).catch(() => null);
    return now?.minute === minute && !now.playing;
  });
  // (the third minute: its four files are whole)
  const [first, second, third] = MINUTES;
  try {
    const one = await step('Viewer, one camera large', async () => {
      await page.goto(`${base}/${ui.link}`, { waitUntil: 'load' });
      await shows(first);
      for (const s of ui.large) await click(s);
      for (const m of [second, third]) { await click(ui.next); await shows(m); }
      await page.waitForTimeout(500);
      const files = [...asked].filter((p) => p.includes(`${DAY}_${third}-`)).map((p) => p.split('/').pop());
      if (!files.length || files.length > 2) throw new Error(`${files.length} files of ${third} were asked for, not one or two: ${files.join(' ')}`);
    });
    if (!one) return;
    await step('Viewer, all cameras again', async () => {
      await click(ui.all);
      let ready = 0;
      await until(`the four cameras of ${third}`, 20000, async () => { ready = await page.evaluate((m) => window.smReady(m), third).catch(() => 0); return ready === 4; })
        .catch((e) => { throw new Error(`${e.message}; ${ready} have a picture`); });
      const from = seen.length;
      if (!await press(page)) throw new Error('there is no Play button');
      const most = () => Math.max(0, ...seen.slice(from).filter((x) => x.minute === third).map((x) => x.cameras));
      await until(`the four cameras of ${third} playing`, 10000, () => most() === 4).catch((e) => { throw new Error(`${e.message}; ${most()} played at once`); });
    });
  } finally { await page.close(); }
}

/** An account that may only watch, in a browser of its own: the day opens in the original interface. */
async function checkWatcher({ name, base, browser, ask, wire, step }) {
  if (name !== 'original') return;
  await step('Viewer, the day with a watch-only account', async () => {
    const user = { username: 'watcher', password: `${PASSWORD} two` };
    await ask('POST', '/api/auth/confirm', { password: PASSWORD });
    await ask('POST', '/api/accounts', { ...user, role: 'viewer' });
    const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    try {
      await context.route((u) => u.origin !== base && /^https?:$/.test(u.protocol), (r) => r.abort());
      const r = await context.request.post(`${base}/api/auth/login`, { data: user, headers: { 'X-Requested-With': 'sentry-six-manager' } });
      if (!r.ok()) throw new Error(`signing in: ${r.status()}`);
      await context.request.get(`${base}/original`);
      await context.exposeFunction('smSaw', () => {});
      const page = await context.newPage();
      wire(page);
      await page.addInitScript(watchVideos);
      await page.goto(`${base}/${INTERFACES[name].day}`, { waitUntil: 'load' });
      await until('a picture of the day', 40000, async () => {
        const f = await frameWith(page, TIMELINE);
        const now = f && await f.evaluate(() => window.smAt()).catch(() => null);
        return MINUTES.includes(now?.minute);
      });
    } finally { await context.close(); }
  });
}

/**
 * The day by the hour: its rows in Footage and the switch to the recordings, then one hour in the
 * Viewer. step(name, fn) says what went wrong in which step; a step after one that failed still runs
 * when it can.
 */
async function checkHours({ name, base, newPage, seen, step }) {
  const { footage, toggle, card } = INTERFACES[name];
  const opened = async () => {
    const page = await newPage();
    await page.goto(`${base}/${footage}`, { waitUntil: 'load' });
    if (toggle) {
      await page.locator(toggle).first().click({ timeout: 15000 }).catch(async (e) => {
        // (what the page shows instead, or what lies over the button)
        const shows = await page.evaluate((s) => {
          const b = document.querySelector(s);
          const r = b?.getBoundingClientRect();
          const over = r && document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
          return `${location.hash}; button ${r ? `${Math.round(r.left)},${Math.round(r.top)} ${Math.round(r.width)}x${Math.round(r.height)}` : 'missing'}; there: ${over ? over.outerHTML.slice(0, 160) : 'nothing'}; page: ${document.querySelector('#page')?.innerText.replace(/\s+/g, ' ').slice(0, 400)}`;
        }, toggle).catch((x) => String(x));
        await page.close();
        throw new Error(`${e.message.replace(/\s*\n\s*/g, ' / ').slice(0, 900)} | ${shows}`);
      });
    }
    return page;
  };
  /** Waits until Footage shows the day by the hour, a picture in every row; the rows. */
  const rowsOf = async (page) => {
    const want = [...new Set(MINUTES.map((m) => Number(m.slice(0, 2))))].join(' ');
    let rows = [];
    await until(`a row with a picture for each hour (${want})`, 30000, async () => {
      rows = await page.evaluate(() => {
        const all = [...document.querySelectorAll('.dh-row')].filter((r) => r.getClientRects().length).map((r) => {
          const img = r.querySelector('.dh-img');
          return { r, hour: Number(r.dataset.hour), picture: Boolean(img?.complete && img.naturalWidth > 0), exportTo: r.querySelector('[data-dh-export]')?.getAttribute('href') };
        });
        // (a picture loads once its row is in sight)
        all.find((x) => !x.picture)?.r.scrollIntoView({ block: 'center' });
        return all.map(({ r, ...x }) => x);
      }).catch(() => []);
      return rows.map((x) => x.hour).sort((a, b) => a - b).join(' ') === want && rows.every((x) => x.picture);
    }).catch((e) => { throw new Error(`${e.message}; it shows ${rows.map((x) => `${x.hour}${x.picture ? '' : ' without a picture'}`).join(', ') || 'no rows'}`); });
    return rows;
  };
  const cardsOf = async (page) => {
    let got = {};
    await until('the cards of the recordings, and no hours', 15000, async () => {
      got = await page.evaluate((sel) => {
        const n = (s) => [...document.querySelectorAll(s)].filter((x) => x.getClientRects().length).length;
        return { cards: n(sel), rows: n('.dh-row') };
      }, card).catch(() => ({}));
      return got.cards > 0 && got.rows === 0;
    }).catch((e) => { throw new Error(`${e.message}; it shows ${got.cards ?? 'no'} cards and ${got.rows ?? 'no'} hours`); });
  };
  const pick = (page, view) => page.locator(`[data-dh-view="${view}"]`).first().click({ timeout: 10000 });

  let page = null;
  await step('Footage, the day by the hour', async () => { page = await opened(); await rowsOf(page); });
  await step('Footage, By recording', async () => { await pick(page, 'recordings'); await cardsOf(page); });
  await page?.close();
  page = null;
  await step('Footage, By recording in a new page', async () => { page = await opened(); await cardsOf(page); });
  let exportTo = null;
  const back = await step('Footage, By hour again', async () => {
    await pick(page, 'hours');
    exportTo = (await rowsOf(page)).find((x) => x.hour === Number(HOUR)).exportTo;
  });
  if (!back) { await page?.close(); return; } // (the hour is opened from its row)

  const at = async () => {
    const f = await frameWith(page, TIMELINE);
    return f ? f.evaluate(() => window.smAt()).catch(() => null) : null;
  };
  const place = (x) => (x ? `${x.minute} at ${x.t.toFixed(2)} s${x.playing ? ', playing' : ''}` : 'no clip');
  const from = seen.length;
  const played = () => minutesOf(seen.slice(from));
  const ended = await step(`Viewer, Play of the hour ${HOUR}`, async () => {
    await page.locator(`.dh-row[data-hour="${Number(HOUR)}"] [data-dh-play]`).click({ timeout: 10000 });
    let still = 0;
    await until('a clip that plays', 40000, async () => {
      if (played().length) return true;
      const now = await at();
      // (some start by themselves: one that is there and stays paused gets its Play button pressed)
      if (!now || now.playing) still = 0;
      else if (!still) still = Date.now();
      else if (Date.now() - still > 2000 && await press(page)) still = 0;
      return false;
    });
    const want = HOUR_MINUTES.join(' ');
    // (over once nothing has played for two seconds: the next clip would have started)
    await until('the end of the hour', 25000, () => played().includes(HOUR_MINUTES.at(-1)) && Date.now() - seen.filter((x) => x.minute).at(-1).when > 2000)
      .catch((e) => { throw new Error(`${e.message}; played ${played().join(' ')}, not ${want}`); });
    if (played().join(' ') !== want) throw new Error(`played ${played().join(' ')}, not ${want}`);
    const jumps = new Set(seen.slice(from).filter((x) => x.back).map((x) => x.back));
    if (jumps.size) throw new Error(`a camera jumped back: ${[...jumps].join('; ')}`);
  });

  await step('Viewer, the saved 24-hour clock', async () => {
    const button = `[data-dh-hour="${Number(HOUR)}"]`;
    const f = await until('the hour button', 10000, () => frameWith(page, button));
    const label = (await f.locator(button).first().textContent()).trim();
    if (label !== `${HOUR}:00`) throw new Error(`the button says "${label}", expected "${HOUR}:00"`);
  });

  // a place in the hour's last clip, under the mouse (Daylight's timeline is of that clip alone)
  let spot = null;
  await step('Viewer, the preview over the timeline', async () => {
    const f = await until('the timeline', 10000, () => frameWith(page, TIMELINE));
    const bar = f.locator(TIMELINE).first();
    await bar.scrollIntoViewIfNeeded({ timeout: 5000 });
    const box = await bar.boundingBox();
    spot = { x: Math.round(box.x + box.width * 0.75), y: Math.round(box.y + box.height / 2) };
    await page.mouse.move(spot.x, spot.y);
    let moves = 0;
    let tip = null;
    await until('the picture of that second', 20000, async () => {
      tip = await f.evaluate(() => window.smTip());
      if (!tip) { moves += 1; await page.mouse.move(spot.x + (moves % 2), spot.y); return false; }
      if (!tip.picture && !tip.words) throw new Error('an empty box: no picture and no words');
      // (words over a picture: a neighbour's, until its own is there)
      return tip.picture && !tip.words;
    }).catch((e) => { throw new Error(`${e.message}${tip?.words ? `; it says "${tip.words}"` : ''}`); });
  });

  if (ended && spot) {
    let was = null;
    const there = await step('Viewer, a click on the timeline', async () => {
      await page.mouse.click(spot.x, spot.y);
      let now = null;
      let since = 0;
      await until(`a still picture inside ${HOUR_MINUTES.at(-1)}`, 10000, async () => {
        now = await at();
        if (!now || now.playing || now.minute !== HOUR_MINUTES.at(-1) || now.t < 0.5 || now.t > 2.8 || !was || Math.abs(now.t - was.t) > 0.05) { was = now; since = Date.now(); return false; }
        return Date.now() - since > 400;
      }).catch((e) => { throw new Error(`${e.message}; it shows ${place(now)}`); });
    });
    /** Presses an hour button ('' for Whole day): the same clip and second, and they stay. */
    const keeps = async (hour) => {
      const key = hour && String(Number(hour));
      const f = await until('the hour buttons', 10000, () => frameWith(page, `[data-dh-hour="${key}"]`));
      await f.locator(`[data-dh-hour="${key}"]`).first().click({ timeout: 5000 });
      let now = null;
      let got = null;
      let since = 0;
      await until(`that button pressed, and still ${place(was)}`, 15000, async () => {
        const g = await frameWith(page, TIMELINE);
        got = g && await g.evaluate((k) => ({
          pressed: document.querySelector(`[data-dh-hour="${k}"]`)?.getAttribute('aria-pressed') === 'true',
          hour: /[?&]hour=(\d+)/.exec(location.href)?.[1] ?? ''
        }), key).catch(() => null);
        now = await at();
        if (!got?.pressed || got.hour !== hour || now?.minute !== was.minute || Math.abs(now.t - was.t) > 0.4) { since = 0; return false; }
        since ||= Date.now();
        return Date.now() - since > 700;
      }).catch((e) => { throw new Error(`${e.message}; it shows ${place(now)}, the button is ${got?.pressed ? '' : 'not '}pressed, the address has ${got?.hour ? `hour ${got.hour}` : 'no hour'}`); });
    };
    if (there) {
      await step('Viewer, Whole day', () => keeps(''));
      await step(`Viewer, the hour button ${HOUR}`, () => keeps(HOUR));
    }
  }

  if (name === 'horizon') {
    await step('Viewer at 1900 x 850, the large camera', async () => {
      await page.setViewportSize({ width: 1900, height: 850 });
      let got = null;
      await until('in the middle of its space', 5000, async () => {
        // (the heads-up display fills the space the large camera has)
        got = await page.evaluate(() => {
          const [cam, space] = ['.cam.main', '#vw-hud'].map((s) => document.querySelector(s)?.getBoundingClientRect());
          return cam?.width && space?.width ? { off: Math.round(cam.left + cam.width / 2 - space.left - space.width / 2), cam: Math.round(cam.width), space: Math.round(space.width) } : null;
        });
        return got && Math.abs(got.off) <= 2;
      }).catch((e) => { throw new Error(`${e.message}; ${got ? `it is ${got.off} pixels off, ${got.cam} wide in ${got.space}` : 'there is no large camera'}`); });
    });
  }

  await step(`Viewer, Export of the hour ${HOUR}`, async () => {
    await page.evaluate((h) => { location.hash = h; }, exportTo);
    let got = null;
    await until('the Export panel with both times', 25000, async () => {
      const f = await frameWith(page, '.xp');
      got = f && await f.evaluate(() => ['start', 'end'].map((k) => document.querySelector(`.xp [data-x="${k}-time"]`)?.value || '')).catch(() => null);
      return got?.every(Boolean);
    }).catch((e) => { throw new Error(`${e.message}; ${got ? `start "${got[0]}", end "${got[1]}"` : 'there is no panel'}`); });
    const first = `${Number(HOUR)}:${HOUR_MINUTES[0].slice(3)}:00`;
    // (the last clip ends after its few seconds, or after a minute where its length is not known yet)
    const last = `${Number(HOUR)}:${HOUR_MINUTES.at(-1).slice(3)}:`;
    const end = got[1].replace(/^0/, '');
    if (!got[0].replace(/^0/, '').startsWith(first) || !(end.startsWith(last) || end.startsWith(`${Number(HOUR) + 1}:00:0`))) throw new Error(`from "${got[0]}" to "${got[1]}", not from ${first} to the end of the hour`);
  });
  await page.close();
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
    // (the original one is chosen per browser, at /original; with no pack chosen the server shows Sentry)
    if (name === 'original') await context.request.get(`${server.base}/original`);
    else await ask('PUT', '/api/ui-packs/active', { id: name });
    const ui = await ask('GET', '/api/ui-packs');
    if (Boolean(ui.original) !== (name === 'original') || (name !== 'original' && ui.active !== name)) throw new Error(`${name}: the server shows ${ui.original ? 'the original interface' : ui.active}`);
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
    await context.exposeFunction('smSaw', (x) => { seen.push({ ...x, when: Date.now() }); });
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
        // (a busy machine may still be loading the page's parts; the original Encoder is a frame, whose text is its own)
        await until('its text', 10000, async () => (await Promise.all(page.frames().map((f) => f.evaluate(() => document.body?.innerText.trim().length || 0).catch(() => 0)))).reduce((a, b) => a + b, 0) >= 40)
          .catch(() => problems.push(`${where}: the page is empty`));
        if (await page.getByText('Page not found', { exact: true }).first().isVisible()) problems.push(`${where}: page not found`);
      }
      await page.close();
    }

    // the whole day, from a page of its own
    where = 'whole day';
    const page = await context.newPage();
    wire(page);
    await page.addInitScript(watchVideos);
    await page.goto(`${server.base}/${dayLink}`, { waitUntil: 'load' });
    const played = () => minutesOf(seen);
    await until('it starts by itself', 8000, () => played().length).catch(() => until('a Play button', 20000, () => press(page)));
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
    await page.close();

    if (HAS_HOURS) {
      const newPage = async () => {
        const p = await context.newPage();
        wire(p);
        await p.addInitScript(watchVideos);
        return p;
      };
      const step = async (what, fn) => {
        where = what;
        try { await fn(); return true; } catch (e) { problems.push(`${what}: ${String(e.message || e).split('\n')[0]}`); return false; }
      };
      await ask('PUT', '/api/settings/appearance', { clock24: true });
      await checkHours({ name, base: server.base, newPage, seen, step });
      await checkDays({ name, base: server.base, newPage, step });
      await checkCameras({ name, base: server.base, newPage, seen, step });
      await checkWatcher({ name, base: server.base, browser, ask, wire, step });
    }
    console.log(`${problems.length ? 'FAIL' : 'ok  '} ${name}: ${pages.length} pages at two sizes, the day as ${order.join(' ')}${HAS_HOURS ? ', and by the hour' : ''} (${Math.round((Date.now() - started) / 1000)} s)`);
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

async function countProblems(names, checkOne) {
  let failed = 0;
  await Promise.all([0, 1].map(async () => {
    while (names.length) {
      // Another browser can finish while this one is running.
      const count = await checkOne(names.shift());
      failed += count;
    }
  }));
  return failed;
}

async function main() {
  const { chromium } = require('playwright-core');
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'sm-browser-'));
  let failed = 0;
  let browser;
  try {
    makeFootage(root);
    browser = await chromium.launch({ channel: 'chrome', args: ['--autoplay-policy=no-user-gesture-required'] });
    // two at a time: more would make the playing itself stutter on a small machine
    const names = (arg('only') ? arg('only').split(',') : Object.keys(INTERFACES)).slice();
    failed = await countProblems(names, (name) => check(browser, root, name));
  } finally {
    await browser?.close().catch(() => {});
    if (!process.argv.includes('--keep')) fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
  console.log(failed ? `FAIL: ${failed} problems` : `PASS: every page opened and every Viewer played the day once${HAS_HOURS ? ', and one hour of it' : ''}`);
  return failed ? 1 : 0;
}

module.exports = { countProblems };
if (require.main === module) main().then((code) => process.exit(code), (e) => { console.error(e.stack || e.message); process.exit(2); });
