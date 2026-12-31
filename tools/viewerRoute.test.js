'use strict';

// The line on the map in the interface packs: GET /api/telemetry?every=8 answers with every 8th
// record and the last already picked, which must not be thinned a second time; an older server
// answers with every record, which the page thins itself.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');
const read = (p) => fs.readFileSync(path.join(root, p), 'utf8').replace(/\r\n/g, '\n');
const PACKS = { aurora: 'aurora/web/aurora', daylight: 'daylight/web/dl', flux: 'flux/web/flux', horizon: 'horizon/web/hz' };

for (const [name, dir] of Object.entries(PACKS)) {
  test(`${name}: the line on the map is thinned once, by the server or by the page`, async (t) => {
    const src = read(`examples/ui-packs/${dir}/telemetry.js`).replace(/^import .*pedalScale.*$/m, '');
    const code = `${read('web/pedalScale.js').replace(/^export /gm, '')}\n${src}\n// the route`;
    const m = await import(`data:text/javascript;base64,${Buffer.from(code).toString('base64')}`);
    // (field 3 of a record: the frame's number)
    const all = Array.from({ length: 100 }, (_, i) => [i * 28, Buffer.from([24, i]).toString('base64')]);
    const picked = all.filter((_, i) => i % 8 === 0 || i === 99);
    const want = [...Array.from({ length: 13 }, (_, i) => i * 8), 99];
    const thin = { v: 1, every: 8, frames: picked };
    const whole = { v: 1, frames: all };
    if (name === 'daylight') {
      assert.deepEqual(m.decodeRoute(thin).map((r) => r.frame), want);
      assert.deepEqual(m.decodeRoute(whole).map((r) => r.frame), want);
      const page = read('examples/ui-packs/daylight/web/dl/pages/viewer.js');
      assert.match(page, /path=\$\{enc\(p\)\}&every=8`[^\n]*\n[^\n]*decodeRoute\(/);
      assert.equal(page.match(/every=8/g).length, 1, 'the clip that plays asks for every record');
      return;
    }
    const asked = [];
    let old = false;
    const before = globalThis.fetch;
    t.after(() => { globalThis.fetch = before; });
    globalThis.fetch = async (url) => {
      asked.push(String(url));
      return { ok: true, status: 200, json: async () => (!old && /&every=8$/.test(url) ? thin : whole) };
    };
    const line = name === 'flux' ? m.routeFor : m.route;
    assert.deepEqual((await line('/a-front.mp4')).map((r) => r.frame), want);
    old = true;
    assert.deepEqual((await line('/b-front.mp4')).map((r) => r.frame), want, 'an older server');
    old = false;
    const tel = await (name === 'flux' ? m.telemetryFor : m.load)('/a-front.mp4');
    assert.equal((tel.recs || tel.rec || tel.r).length, 100, 'the clip that plays has every record');
    assert.deepEqual(asked, ['/api/telemetry?path=%2Fa-front.mp4&every=8', '/api/telemetry?path=%2Fb-front.mp4&every=8', '/api/telemetry?path=%2Fa-front.mp4']);
  });
}
