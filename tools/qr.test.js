'use strict';

// The QR code of the two-step sign-in's setup key (web/qr.js), read back the way a phone does:
// this reader shares no code or table with the encoder except the text it compares.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const load = () => import(pathToFileURL(path.join(__dirname, '..', 'web/qr.js')).href);

// from the standard's tables: level M's format words by mask, and the version words from 7 on
const FORMATS = ['101010000010010', '101000100100101', '101111001111100', '101101101001011', '100010111111001', '100000011001110', '100111110010111', '100101010100000'];
const VERSIONS = { 7: '000111110010010100', 8: '001000010110111100', 9: '001001101010011001', 10: '001010010011010011', 11: '001011101111110110', 12: '001100011101100010', 13: '001101100001000111', 14: '001110011000001101', 15: '001111100100101000' };
// the centres of the small squares; blocks as [how many, all codewords, data codewords]
const CENTRES = { 1: [], 2: [6, 18], 3: [6, 22], 4: [6, 26], 5: [6, 30], 6: [6, 34], 7: [6, 22, 38], 8: [6, 24, 42], 9: [6, 26, 46], 10: [6, 28, 50], 11: [6, 30, 54], 12: [6, 32, 58], 13: [6, 34, 62], 14: [6, 26, 46, 66], 15: [6, 26, 48, 70] };
const BLOCKS = {
  1: [[1, 26, 16]], 2: [[1, 44, 28]], 3: [[1, 70, 44]], 4: [[2, 50, 32]], 5: [[2, 67, 43]], 6: [[4, 43, 27]], 7: [[4, 49, 31]], 8: [[2, 60, 38], [2, 61, 39]],
  9: [[3, 58, 36], [2, 59, 37]], 10: [[4, 69, 43], [1, 70, 44]], 11: [[1, 80, 50], [4, 81, 51]], 12: [[6, 58, 36], [2, 59, 37]], 13: [[8, 59, 37], [1, 60, 38]], 14: [[4, 64, 40], [5, 65, 41]], 15: [[5, 65, 41], [5, 66, 42]]
};
const HOLDS = [0, 14, 26, 42, 62, 84, 106, 122, 152, 180, 213, 251, 287, 331, 362, 412];

function mul(a, b) {
  let out = 0;
  for (; b; b >>= 1) {
    if (b & 1) out ^= a;
    a = a & 128 ? ((a << 1) ^ 0x11d) & 255 : a << 1;
  }
  return out;
}

function read(m) {
  const n = m.length;
  const v = (n - 17) / 4;
  assert.ok(Number.isInteger(v) && v >= 1 && v <= 15, `size ${n}`);
  for (const row of m) assert.ok(row.length === n && row.every((b) => b === 0 || b === 1));
  // the large squares with their light edges, the small ones, the dotted lines
  const large = ['1111111', '1000001', '1011101', '1011101', '1011101', '1000001', '1111111'];
  for (const [top, left] of [[0, 0], [0, n - 7], [n - 7, 0]]) {
    for (let r = -1; r <= 7; r++) for (let c = -1; c <= 7; c++) if (m[top + r]?.[left + c] !== undefined) assert.equal(m[top + r][left + c], Number(large[r]?.[c] || 0), `large square ${top},${left}: ${r},${c}`);
  }
  for (let i = 8; i < n - 8; i++) assert.deepEqual([m[6][i], m[i][6]], [1 - (i % 2), 1 - (i % 2)], 'dotted lines');
  const small = [];
  const end = n - 7;
  for (const r of CENTRES[v]) for (const c of CENTRES[v]) if (!(r === 6 && c === 6) && !(r === 6 && c === end) && !(r === end && c === 6)) small.push([r, c]);
  for (const [r, c] of small) ['11111', '10001', '10101', '10001', '11111'].forEach((line, i) => assert.equal(m[r - 2 + i].slice(c - 2, c + 3).join(''), line, `small square ${r},${c}`));

  // both copies of the format, most significant bit first
  let one = '';
  for (const c of [0, 1, 2, 3, 4, 5, 7, 8]) one += m[8][c];
  for (const r of [7, 5, 4, 3, 2, 1, 0]) one += m[r][8];
  let two = '';
  for (let r = n - 1; r >= n - 7; r--) two += m[r][8];
  for (let c = n - 8; c < n; c++) two += m[8][c];
  assert.equal(one, two);
  const mask = FORMATS.indexOf(one);
  assert.ok(mask >= 0, `format ${one}`);
  assert.equal(m[n - 8][8], 1, 'the module that is always dark');
  if (v >= 7) {
    let low = '';
    let high = '';
    for (let i = 17; i >= 0; i--) {
      low += m[n - 11 + (i % 3)][Math.floor(i / 3)];
      high += m[Math.floor(i / 3)][n - 11 + (i % 3)];
    }
    assert.deepEqual([low, high], [VERSIONS[v], VERSIONS[v]]);
  }

  const taken = (r, c) => r === 6 || c === 6 || (r < 9 && c < 9) || (r < 9 && c >= n - 8) || (r >= n - 8 && c < 9)
    || (v >= 7 && ((r < 6 && c >= n - 11) || (c < 6 && r >= n - 11))) || small.some(([y, x]) => Math.abs(y - r) <= 2 && Math.abs(x - c) <= 2);
  const over = [
    (r, c) => (r + c) % 2, (r) => r % 2, (r, c) => c % 3, (r, c) => (r + c) % 3, (r, c) => (Math.floor(r / 2) + Math.floor(c / 3)) % 2,
    (r, c) => ((r * c) % 2) + ((r * c) % 3), (r, c) => (((r * c) % 2) + ((r * c) % 3)) % 2, (r, c) => (((r + c) % 2) + ((r * c) % 3)) % 2
  ][mask];
  const pairs = [];
  for (let c = n - 1; c > 6; c -= 2) pairs.push(c);
  pairs.push(5, 3, 1);
  let bits = '';
  pairs.forEach((right, k) => {
    for (let i = 0; i < n; i++) {
      const r = k % 2 ? i : n - 1 - i;
      for (const c of [right, right - 1]) if (!taken(r, c)) bits += m[r][c] ^ (over(r, c) === 0 ? 1 : 0);
    }
  });

  const words = [];
  for (let i = 0; i + 8 <= bits.length; i += 8) words.push(parseInt(bits.slice(i, i + 8), 2));
  const blocks = BLOCKS[v].flatMap(([count, all, data]) => Array.from({ length: count }, () => ({ all, data, words: [], checks: [] })));
  assert.equal(words.length, blocks.reduce((sum, b) => sum + b.all, 0), 'all codewords');
  let at = 0;
  for (let i = 0; i < Math.max(...blocks.map((b) => b.data)); i++) for (const b of blocks) if (i < b.data) b.words.push(words[at++]);
  for (let i = 0; i < blocks[0].all - blocks[0].data; i++) for (const b of blocks) b.checks.push(words[at++]);
  // error correction: a block without an error is 0 at every power of 2
  for (const b of blocks) {
    let x = 1;
    for (let i = 0; i < b.checks.length; i++) {
      assert.equal([...b.words, ...b.checks].reduce((sum, w) => mul(sum, x) ^ w, 0), 0, `error correction, power ${i}`);
      x = mul(x, 2);
    }
  }
  const data = blocks.flatMap((b) => b.words).map((w) => w.toString(2).padStart(8, '0')).join('');
  assert.equal(data.slice(0, 4), '0100', 'bytes');
  const wide = v < 10 ? 8 : 16;
  const length = parseInt(data.slice(4, 4 + wide), 2);
  const bytes = Array.from({ length }, (_, i) => parseInt(data.slice(4 + wide + i * 8, 12 + wide + i * 8), 2));
  return { v, mask, text: new TextDecoder().decode(Uint8Array.from(bytes)) };
}

const uri = (user) => `otpauth://totp/${encodeURIComponent(`Sentry Manager:${user}`)}?secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&issuer=Sentry%20Manager&algorithm=SHA1&digits=6&period=30`;

test('error correction words as in the published example (HELLO WORLD, 1-M)', async () => {
  const { errorWords } = await load();
  assert.deepEqual(errorWords([32, 91, 11, 120, 209, 114, 220, 77, 67, 64, 236, 17, 236, 17, 236, 17], 10), [196, 35, 39, 119, 235, 215, 231, 226, 93, 23]);
});

test('setup keys of a short and the longest account name read back exactly', async () => {
  const { qrMatrix } = await load();
  for (const user of ['kyle', 'a.b_c-d', `${'x'.repeat(63)}y`, '@'.repeat(64), 'Zoë']) assert.equal(read(qrMatrix(uri(user))).text, uri(user));
});

test('every size reads back when it is full, and the next text takes the next size', async () => {
  const { qrMatrix, qrSvg } = await load();
  const masks = new Set();
  for (let v = 1; v <= 15; v++) {
    for (const length of [HOLDS[v - 1] + 1, HOLDS[v]]) {
      const text = Array.from({ length }, (_, i) => String.fromCharCode(33 + ((i * 31 + v * 7 + length) % 94))).join('');
      const got = read(qrMatrix(text));
      assert.deepEqual([got.v, got.text], [v, text]);
      masks.add(got.mask);
    }
  }
  assert.ok(masks.size > 1, 'the easiest mask is picked, not always the same');
  assert.equal(qrMatrix('x'.repeat(413)), null);
  assert.equal(qrSvg('x'.repeat(413)), '');
});

test('the picture is the code, black on white with its white border and a name', async () => {
  const { qrMatrix, qrSvg } = await load();
  const text = uri('kyle');
  const rows = qrMatrix(text);
  const svg = qrSvg(text, 'A "code" <1>');
  const all = rows.length + 8;
  assert.match(svg, new RegExp(`^<svg [^>]*viewBox="0 0 ${all} ${all}"`));
  assert.match(svg, /aria-label="A &quot;code&quot; &lt;1&gt;"/);
  assert.match(svg, new RegExp(`<rect width="${all}" height="${all}" fill="#fff"/>`));
  assert.ok(!svg.includes('secret') && !svg.includes('JBSW'), 'the key is not in the page as text of the picture');
  const drawn = Array.from({ length: all }, () => new Array(all).fill(0));
  for (const [, x, y, wide, back] of svg.matchAll(/M(\d+) (\d+)h(\d+)v1H(\d+)z/g)) {
    assert.equal(x, back);
    for (let i = 0; i < Number(wide); i++) drawn[Number(y)][Number(x) + i] = 1;
  }
  assert.deepEqual(drawn.slice(4, -4).map((r) => r.slice(4, -4)), rows);
  assert.equal(drawn.flat().filter(Boolean).length, rows.flat().filter(Boolean).length, 'nothing in the border');
});
