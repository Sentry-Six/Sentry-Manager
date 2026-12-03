'use strict';

// The Viewer's reader takes Tesla's telemetry from an H.265 clip in either carrier:
// the converter's compatibility record (66 01) or a standard SEI NAL (prefix 39 / suffix 40)
// holding Tesla's record as is, the form other archive converters write.

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const source = fs.readFileSync(path.join(__dirname, '../src/renderer/scripts/data/dashcam-mp4.js'), 'utf8');
const context = { window: {}, console };
vm.createContext(context);
vm.runInContext(`${source}\nthis.DashcamMP4 = DashcamMP4;`, context);
const { DashcamMP4 } = context;

// Tesla's SEI message body: the 0x42.. 0x69 marker, then the protobuf (here one byte per record)
const tesla = (id) => [0x42, 0x42, 0x42, 0x69, id];
const standardSei = (type, body) => [type << 1, 0x01, 0x05, body.length, ...body, 0x80];
const compatibility = (body) => [0x66, 0x01, body.length, ...body, 0x80];
const x265Info = () => standardSei(39, [...new Array(16).fill(0xab), ...Buffer.from('x265 (build 215)')]);
const picture = () => [0x02, 0x01, 0xd0];

// Build the sample tables and length-prefixed pictures consumed by the export entry point.
function u32(n) {
    const bytes = Buffer.alloc(4);
    bytes.writeUInt32BE(n);
    return bytes;
}
function box(name, ...parts) {
    const body = Buffer.concat(parts);
    return Buffer.concat([u32(8 + body.length), Buffer.from(name), body]);
}
function clip(samples, entry = 'hvc1') {
    const lengthSize = entry === 'hev1' ? 2 : 4;
    const pictures = samples.map(nals => Buffer.concat(nals.flatMap(nal => [u32(nal.length).subarray(4 - lengthSize), Buffer.from(nal)])));
    const mdat = box('mdat', ...pictures);
    const hvcc = Buffer.alloc(23);
    hvcc[0] = 1;
    hvcc[21] = lengthSize - 1;
    const stbl = box('stbl',
        box('stsd', u32(0), u32(1), box(entry, Buffer.alloc(78), box('hvcC', hvcc))),
        box('stts', u32(0), u32(1), u32(samples.length), u32(33)),
        box('stsc', u32(0), u32(1), u32(1), u32(samples.length), u32(1)),
        box('stsz', u32(0), u32(0), u32(samples.length), ...pictures.map(pic => u32(pic.length))),
        box('stco', u32(0), u32(1), u32(8)));
    const mdia = box('mdia', box('hdlr', Buffer.alloc(8), Buffer.from('vide')),
        box('mdhd', Buffer.alloc(12), u32(1000)), box('minf', stbl));
    const file = Buffer.concat([mdat, box('moov', box('trak', mdia))]);
    return new DashcamMP4(Uint8Array.from(file).buffer);
}

const SeiMetadata = { decode: (payload) => ({ id: payload[0] }) };
// (the reader runs in its own vm context, so its arrays are copied out before comparing)
const plain = (value) => JSON.parse(JSON.stringify(value));
const ids = (frames) => plain(frames.map((f) => [f.sei ? f.sei.id : null, ...(f.seiMore || []).map((s) => s.id)]));

test('standard prefix and suffix SEI carrying Tesla records give each frame its telemetry', () => {
    const frames = clip([
        [x265Info(), standardSei(39, tesla(1)), picture()],
        [standardSei(39, tesla(2)), picture()],
        [picture(), standardSei(40, tesla(3))],
    ]).readFrames(SeiMetadata);
    assert.deepEqual(ids(frames), [[1], [2], [3]]);
});

test('messages list gets the standard-SEI records in frame order', () => {
    const messages = [];
    clip([[standardSei(39, tesla(7)), picture()], [standardSei(39, tesla(8)), picture()]]).readFrames(SeiMetadata, messages);
    assert.deepEqual(plain(messages.map((m) => m.id)), [7, 8]);
});

test('a frame with a compatibility record is not read twice from its standard SEI copy', () => {
    const marker = [0x61, 0x01, 0x80];
    const frames = clip([
        [standardSei(39, tesla(1)), compatibility(tesla(1)), marker, picture()],
    ]).readFrames(SeiMetadata);
    assert.deepEqual(ids(frames), [[1]]);
});

test('Tesla\'s record after other messages in the same SEI NAL is found', () => {
    // one prefix SEI: a type-1 message, a non-Tesla user-data message, then Tesla's
    const together = (body) => [39 << 1, 0x01, 0x01, 2, 0xaa, 0xbb, 0x05, 3, 9, 9, 9, 0x05, body.length, ...body, 0x80];
    const frames = clip([[together(tesla(4)), picture()], [picture(), standardSei(40, tesla(5))]]).readFrames(SeiMetadata);
    assert.deepEqual(ids(frames), [[4], [5]]);
});

test('SEI that is not Tesla\'s (encoder info, other user data) is ignored', () => {
    const frames = clip([[x265Info(), standardSei(39, [1, 2, 3, 4, 5]), picture()]]).readFrames(SeiMetadata);
    assert.deepEqual(ids(frames), [[null]]);
});

for (const entry of ['hvc1', 'hev1']) {
    test(`CSV export keeps distinct records in one ${entry} SEI and removes per-picture copies`, () => {
        const a = tesla(1), b = tesla(2);
        const together = [39 << 1, 1, 5, a.length, ...a, 5, b.length, ...b, 0x80];
        const file = clip([[together, picture(), standardSei(40, a)], [standardSei(39, b), picture()]], entry);
        assert.deepEqual(plain(file.extractSeiMessages(SeiMetadata).map(record => record.id)), [1, 2, 2]);
        const timed = file.parseFrames(SeiMetadata).flatMap(frame =>
            DashcamMP4.recordsOf(frame).map(([ms, record]) => [ms, record.id]));
        assert.deepEqual(plain(timed), [[0, 1], [0, 2], [33, 2]]);
    });
}

test('a compatibility record keeps its own copies and the other standard record on that picture', () => {
    const marker = [0x61, 0x01, 0x80];
    const file = clip([[standardSei(39, tesla(4)), compatibility(tesla(4)), compatibility(tesla(4)),
        marker, picture(), standardSei(40, tesla(5))]]);
    const [frame] = file.parseFrames(SeiMetadata);
    assert.deepEqual(plain(DashcamMP4.recordsOf(frame).map(([ms, r]) => [ms, r.id])), [[0, 4], [0, 5], [33, 4]]);
    assert.deepEqual(plain(file.extractSeiMessages(SeiMetadata).map(r => r.id)), [4, 5, 4]);
});

test('a bad SEI stop byte cannot supply telemetry and a later valid record still exports', () => {
    const bad = standardSei(39, tesla(6));
    bad[bad.length - 1] = 0;
    const file = clip([[bad, picture(), standardSei(40, tesla(7))]]);
    assert.deepEqual(plain(file.extractSeiMessages(SeiMetadata).map(r => r.id)), [7]);
});
