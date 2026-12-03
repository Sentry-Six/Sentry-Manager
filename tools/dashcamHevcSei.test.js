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

function clip(samples) {
    const bytes = [];
    const table = [];
    for (const nals of samples) {
        const offset = bytes.length;
        for (const nal of nals) bytes.push(0, 0, 0, nal.length, ...nal);
        table.push({ offset, size: bytes.length - offset, timestamp: table.length * 33 });
    }
    const mp4 = new DashcamMP4(Uint8Array.from(bytes).buffer);
    mp4._samples = table;
    mp4.getConfig = () => ({ sampleEntry: 'hvc1', lengthSize: 4, durations: table.map(() => 33), sps: null, pps: null });
    return mp4;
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
