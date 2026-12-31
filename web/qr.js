// A QR code drawn in the page itself, for the two-step sign-in's setup key: the key is
// secret, so no outside service may make the picture. Only what an otpauth:// address
// needs: bytes, error correction M, versions 1 to 15 (up to 412 bytes).
//
//   box.innerHTML = qrSvg(setup.uri, 'QR code of the setup key');   // '' when it does not fit
//
// A classic script loads it with import('/web/qr.js').

// By version (index 0 is not used), from the QR standard (ISO/IEC 18004), for level M:
// all codewords, error correction codewords per block, blocks, and where the small squares sit.
const TOTAL = [0, 26, 44, 70, 100, 134, 172, 196, 242, 292, 346, 404, 466, 532, 581, 655];
const EC = [0, 10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24];
const BLOCKS = [0, 1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10];
const ALIGN = [[], [], [6, 18], [6, 22], [6, 26], [6, 30], [6, 34], [6, 22, 38], [6, 24, 42], [6, 26, 46], [6, 28, 50], [6, 30, 54], [6, 32, 58], [6, 34, 62], [6, 26, 46, 66], [6, 26, 48, 70]];

// Arithmetic of the error correction: the field of 256 numbers with x^8+x^4+x^3+x^2+1.
const EXP = [];
const LOG = [];
for (let i = 0, x = 1; i < 255; i++) {
  EXP[i] = x;
  LOG[x] = i;
  x <<= 1;
  if (x & 256) x ^= 0x11d;
}
const times = (a, b) => (a && b ? EXP[(LOG[a] + LOG[b]) % 255] : 0);

/** The n error correction codewords of a block of data codewords (Reed-Solomon). */
export function errorWords(data, n) {
  // the generator (x - 1)(x - 2)(x - 4)..., highest power first
  let gen = [1];
  for (let i = 0; i < n; i++) {
    const next = new Array(gen.length + 1).fill(0);
    gen.forEach((c, k) => {
      next[k] ^= c;
      next[k + 1] ^= times(c, EXP[i]);
    });
    gen = next;
  }
  const rest = new Array(n).fill(0);
  for (const b of data) {
    const lead = b ^ rest.shift();
    rest.push(0);
    for (let k = 0; k < n; k++) rest[k] ^= times(gen[k + 1], lead);
  }
  return rest;
}

const dataWords = (v) => TOTAL[v] - EC[v] * BLOCKS[v];
const lengthBits = (v) => (v < 10 ? 8 : 16);

/** The codewords as they are drawn: the data padded, cut in blocks, each with its error correction, interleaved. */
function codewords(bytes, v) {
  const room = dataWords(v);
  const bits = [];
  const put = (value, count) => { for (let i = count - 1; i >= 0; i--) bits.push((value >> i) & 1); };
  put(4, 4); // bytes
  put(bytes.length, lengthBits(v));
  for (const b of bytes) put(b, 8);
  put(0, Math.min(4, room * 8 - bits.length));
  while (bits.length % 8) bits.push(0);
  const data = [];
  for (let i = 0; i < bits.length; i += 8) data.push(bits.slice(i, i + 8).reduce((n, b) => n * 2 + b, 0));
  for (let pad = 0xec; data.length < room; pad = pad === 0xec ? 0x11 : 0xec) data.push(pad);
  // (when they do not divide evenly the last blocks are one codeword longer)
  const short = Math.floor(room / BLOCKS[v]);
  const longer = room % BLOCKS[v];
  const blocks = [];
  for (let i = 0, at = 0; i < BLOCKS[v]; i++) {
    const size = short + (i >= BLOCKS[v] - longer ? 1 : 0);
    blocks.push(data.slice(at, at + size));
    at += size;
  }
  const out = [];
  for (let i = 0; i <= short; i++) for (const b of blocks) if (i < b.length) out.push(b[i]);
  const checks = blocks.map((b) => errorWords(b, EC[v]));
  for (let i = 0; i < EC[v]; i++) for (const c of checks) out.push(c[i]);
  return out;
}

// true: this module is turned over (x: column, y: row)
const MASKS = [
  (x, y) => (x + y) % 2 === 0,
  (x, y) => y % 2 === 0,
  (x) => x % 3 === 0,
  (x, y) => (x + y) % 3 === 0,
  (x, y) => (Math.floor(x / 3) + Math.floor(y / 2)) % 2 === 0,
  (x, y) => ((x * y) % 2) + ((x * y) % 3) === 0,
  (x, y) => (((x * y) % 2) + ((x * y) % 3)) % 2 === 0,
  (x, y) => (((x + y) % 2) + ((x * y) % 3)) % 2 === 0
];

/** How hard a pattern is to read, by the standard's four rules: the lowest is drawn. */
function penalty(rows) {
  const size = rows.length;
  const lines = [...rows.map((r) => r.join('')), ...rows.map((_, x) => rows.map((r) => r[x]).join(''))];
  let score = 0;
  for (const line of lines) {
    for (const [run] of line.matchAll(/0{5,}|1{5,}/g)) score += run.length - 2;
    for (const like of ['10111010000', '00001011101']) for (let at = line.indexOf(like); at >= 0; at = line.indexOf(like, at + 1)) score += 40;
  }
  let dark = 0;
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      dark += rows[y][x];
      if (x && y && rows[y][x] === rows[y][x - 1] && rows[y][x] === rows[y - 1][x] && rows[y][x] === rows[y - 1][x - 1]) score += 3;
    }
  }
  return score + Math.floor(Math.abs(dark * 20 - size * size * 10) / (size * size)) * 10;
}

/** The code as rows of 0 (light) and 1 (dark), without the white border; null when the text is too long. */
export function qrMatrix(text) {
  const bytes = [...new TextEncoder().encode(String(text))];
  let v = 1;
  while (v < TOTAL.length && 4 + lengthBits(v) + bytes.length * 8 > dataWords(v) * 8) v++;
  if (v === TOTAL.length) return null;
  const size = 17 + 4 * v;
  // null: free for data
  const grid = Array.from({ length: size }, () => new Array(size).fill(null));
  const set = (x, y, dark) => { grid[y][x] = dark ? 1 : 0; };

  for (let i = 0; i < size; i++) {
    set(6, i, i % 2 === 0);
    set(i, 6, i % 2 === 0);
  }
  // the three large squares, each with its light edge
  for (const [cx, cy] of [[3, 3], [size - 4, 3], [3, size - 4]]) {
    for (let dy = -4; dy <= 4; dy++) {
      for (let dx = -4; dx <= 4; dx++) {
        const ring = Math.max(Math.abs(dx), Math.abs(dy));
        const x = cx + dx;
        const y = cy + dy;
        if (x >= 0 && y >= 0 && x < size && y < size) set(x, y, ring !== 2 && ring !== 4);
      }
    }
  }
  const last = size - 7;
  for (const cx of ALIGN[v]) {
    for (const cy of ALIGN[v]) {
      // (not where a large square is)
      if ((cx === 6 && cy === 6) || (cx === 6 && cy === last) || (cx === last && cy === 6)) continue;
      for (let dy = -2; dy <= 2; dy++) for (let dx = -2; dx <= 2; dx++) set(cx + dx, cy + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
    }
  }
  // the error correction level (M is 00) and the mask, twice, with their own check bits
  const format = (mask) => {
    let rest = mask;
    for (let i = 0; i < 10; i++) rest = (rest << 1) ^ ((rest >> 9) * 0x537);
    const bits = ((mask << 10) | rest) ^ 0x5412;
    const bit = (i) => (bits >> i) & 1;
    for (let i = 0; i <= 5; i++) set(8, i, bit(i));
    set(8, 7, bit(6));
    set(8, 8, bit(7));
    set(7, 8, bit(8));
    for (let i = 9; i < 15; i++) set(14 - i, 8, bit(i));
    for (let i = 0; i < 8; i++) set(size - 1 - i, 8, bit(i));
    for (let i = 8; i < 15; i++) set(8, size - 15 + i, bit(i));
    set(8, size - 8, 1); // always dark
  };
  format(0); // (its place is taken before the data is laid out)
  if (v >= 7) {
    let rest = v;
    for (let i = 0; i < 12; i++) rest = (rest << 1) ^ ((rest >> 11) * 0x1f25);
    const bits = (v << 12) | rest;
    for (let i = 0; i < 18; i++) {
      const a = size - 11 + (i % 3);
      const b = Math.floor(i / 3);
      set(a, b, (bits >> i) & 1);
      set(b, a, (bits >> i) & 1);
    }
  }

  // the data: two columns at a time from the right, up and down in turn, past column 6
  const words = codewords(bytes, v);
  const free = [];
  let up = true;
  for (let right = size - 1; right > 0; right -= 2) {
    if (right === 6) right = 5;
    for (let i = 0; i < size; i++) {
      const y = up ? size - 1 - i : i;
      for (const x of [right, right - 1]) if (grid[y][x] === null) free.push([x, y]);
    }
    up = !up;
  }
  const bitAt = (i) => (i < words.length * 8 ? (words[i >> 3] >> (7 - (i & 7))) & 1 : 0);
  let best = null;
  let least = Infinity;
  MASKS.forEach((turned, mask) => {
    format(mask);
    free.forEach(([x, y], i) => set(x, y, bitAt(i) !== (turned(x, y) ? 1 : 0)));
    const score = penalty(grid);
    if (score < least) {
      least = score;
      best = grid.map((r) => [...r]);
    }
  });
  return best;
}

/**
 * The code as an inline SVG, black on white with the white border a phone's camera needs
 * (also on a dark page), at most 220 px wide; '' when the text is too long. `label`: what
 * a screen reader says.
 */
export function qrSvg(text, label = 'QR code') {
  const rows = qrMatrix(text);
  if (!rows) return '';
  const EDGE = 4;
  const all = rows.length + EDGE * 2;
  let path = '';
  rows.forEach((row, y) => {
    for (let x = 0; x < row.length; x++) {
      if (!row[x]) continue;
      const from = x;
      while (row[x + 1]) x++;
      path += `M${from + EDGE} ${y + EDGE}h${x - from + 1}v1H${from + EDGE}z`;
    }
  });
  const name = String(label).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${all} ${all}" role="img" aria-label="${name}" shape-rendering="crispEdges" style="display:block;width:100%;max-width:220px;height:auto;background:#fff;border-radius:8px"><rect width="${all}" height="${all}" fill="#fff"/><path d="${path}" fill="#000"/></svg>`;
}
