// Why a converted clip failed, in plain words, for every interface's
// Encoder page. The server sends failure.detail (the check that refused and
// what did not match, "observed != recorded") with an unsafe-owned-path or
// source-changed failure; it is kept in memory only, so after a restart the
// detail says "not known". The checks guard the original footage: a file that
// is not provably the version that was converted is never replaced.
//
// The Studio Encoder page (src/renderer/scripts/features/footageConverter.js)
// has the same words; tools/encoderRefusal.test.js keeps the two the same.

const NOT_KNOWN = [/^not known/i, 'The reason is not known: this clip failed before the server last restarted. Run it again (Retry failed, or a new Encoder job if Retry failed is refused) and the reason shows here and in the server log.'];

// unsafe-owned-path: a file the converter made or recorded is not exactly that file
const UNSAFE_OWNED_PATH = [
    NOT_KNOWN,
    [/nlink \d+ != 1/, 'The file has a second name (a hard link, often left by a backup or deduplication), so it was not touched.'],
    [/realpath|linked folder|symlink/i, 'Its folder is reached through a linked folder (a symlink), so it was not touched.'],
    [/outside/i, 'The file is outside the folder chosen for this conversion, so it was not touched.'],
    [/not a regular file/i, 'It is not a plain file, so it was not touched.'],
    [/\b(dev|ino) \S+ != /, 'Something else replaced or moved the file while it was being converted, so it was not touched.'],
    [/\bsize \S+ != |sha256|changed/i, 'The file changed while it was being converted, so it was not touched.'],
    [/./, 'A safety check on the file did not pass, so it was not touched.'],
];

// source-changed: the original is not provably the version that was converted
const KEPT = 'The original was kept as it is, not replaced.';
const SOURCE_CHANGED = [
    NOT_KNOWN,
    [/contents the same both times/, `The file changed after it was checked: its metadata time (ctime) changed, its contents did not. Something kept changing its permissions or attributes while it was read. ${KEPT} Run it again.`],
    [/nlink \d+ != 1[^;]*the Encoder's backup name/, `The file has a second name (a hard link), BACKUP-… beside it, left by an earlier Encoder replace that did not finish. ${KEPT}`],
    [/nlink \d+ != 1/, `The file has a second name (a hard link), often made by a backup or deduplication tool. ${KEPT}`],
    [/ENOENT|moved or deleted/, `The file changed after it was checked: it was moved or deleted. ${KEPT}`],
    [/realpath|linked folder/i, `Its folder is reached through a linked folder (a symlink), so it was not replaced. ${KEPT}`],
    [/not a regular file/i, `It is not a plain file, so it was not replaced. ${KEPT}`],
    [/bytes differ|sha256 differs/, `The file changed after it was checked: its contents changed. ${KEPT}`],
    [/\bino \S+ != |dev:ino/, `The file changed after it was checked: it was replaced by another file. ${KEPT}`],
    [/\bdev \S+ != /, `The file changed after it was checked: the share it is on was mounted again (its device number changed). ${KEPT} Run it again.`],
    [/\bsize \S+ != |size changed|bytes read \S+ != size/, `The file changed after it was checked: its size changed. ${KEPT}`],
    [/mtime_ns/, `The file changed after it was checked: it was written to while it was read. ${KEPT}`],
    [/ctime_ns/, `The file changed after it was checked: its metadata time (ctime) changed while it was read. ${KEPT} Run it again.`],
    [/./, `The file changed after it was checked. ${KEPT}`],
];

const TABLES = { 'unsafe-owned-path': UNSAFE_OWNED_PATH, 'source-changed': SOURCE_CHANGED };

// failures without a detail that still need plain words: an encode stopped
// from outside (out of memory, or killed), tried again 3 times by the server
const NO_DETAIL = {
    'out-of-memory': 'The server ran out of memory while encoding this clip, so Linux stopped the encode. It was tried again 3 times, and fewer clips now encode at once on the CPU. Retry failed runs it again; if it keeps happening, lower Clips at once or give the server more memory.',
    'encoder-killed': 'Something outside the app stopped the encode (it was killed). It was tried again 3 times. Retry failed runs it again.',
    'source-read-only': 'This server cannot write to the clip\'s folder, so its original could not be replaced and was kept as it is. Give the server write access to the folder, then use Retry failed, or convert to a separate folder.',
};

// every code a clip fails with, and the codes of a check or a button that did not work, in a few
// words: [the Studio page's key, words, codes]. footageConverter.js has the same table, with its
// translations; tools/encoderRefusal.test.js keeps the two the same.
const CODE_WORDS = [
    ['whyEncode', 'the encode failed', 'encoder-failed node-encode-failed'],
    ['whyNoEncoder', 'no working encoder was found for it', 'encoder-unavailable node-no-encoder unsupported device-unsupported'],
    ['whyCheck', 'the new file did not pass its check', 'verification-failed decode-failed probe-failed container-invalid codec-mismatch dimension-mismatch duration-mismatch frame-count-mismatch empty-output candidate-unreadable candidate-changed snapshot-failed snapshot-cleanup-failed snapshot-transfer-failed node-picture-mismatch invalid-publication-artifact publication-artifact-changed final-validation-failed destination-validation-failed'],
    ['whyTelemetry', 'the driving data could not be carried over', 'telemetry-invalid telemetry-mismatch source-timeline-mismatch'],
    ['whySize', 'the new file missed its size target', 'profile-size'],
    ['whyNotSmaller', 'the new file was not smaller', 'not-smaller no-savings keep-original'],
    ['whyUnreadable', 'the original could not be read; it may be damaged', 'source-unreadable source-invalid video-inspection-failed'],
    ['whyNotVideo', 'not a kind of video the Encoder converts', 'unsupported-codec unsupported-container'],
    ['whyMissing', 'the original is no longer there', 'source-missing enoent'],
    ['whyChanged', 'the original changed meanwhile', 'source-changed'],
    ['whySafety', 'a safety check stopped it', 'unsafe-owned-path unsafe-destination-path source-outside-root'],
    ['whyFull', 'not enough free space', 'insufficient-staging-space insufficient-replacement-space enospc edquot'],
    ['whySave', 'the new file could not be saved', 'destination-write-failed replacement-failed staging-failed atomic-promotion-unsupported replacement-space-unavailable transaction-state-persist-failed checksum-record-failed'],
    ['whyExists', 'another file has its name already', 'destination-collision replacement-collision partial-collision'],
    ['whyCleanup', 'temporary files are still to be removed', 'cleanup-pending completed-cleanup-pending converted-cleanup-pending owned-cleanup-failed'],
    ['whyRecovery', 'stopped while a file was being saved; resume the job', 'recovery-required manual-intervention recovery-failed rollback-failed replacement-record-stale'],
    ['whyStopped', 'stopped before it was done', 'cancelled interrupted node-withdrawn'],
    ['whyShare', 'the share did not answer', 'enotconn enetdown ehostunreach econnreset etimedout eio ehostdown estale eagain econnaborted enetunreach'],
    ['whyReadOnly', 'its folder is read-only', 'source-read-only erofs'],
    ['whyMemory', 'the server ran out of memory', 'out-of-memory'],
    ['whyKilled', 'something outside the app stopped the encode', 'encoder-killed'],
    ['whyStarting', 'the Encoder is starting or stopping; try again in a moment', 'converter-starting service-shutdown auto-unavailable devices-unavailable benchmark-unavailable'],
    ['whyUnreachable', 'the folder can\'t be reached right now; is the share connected?', 'source-unavailable path-unavailable'],
    ['whyDenied', 'this server has no permission to use the folder', 'eacces eperm'],
    ['whyNotAllowed', 'the folder is outside the vehicle shares and output folders', 'path-not-allowed'],
    ['whyOverlap', 'the output folder can\'t be inside the footage folder, or the other way round', 'path-overlap'],
    ['whyBadSetting', 'one of the settings can\'t be used; reload the page and set it again', 'invalid-path invalid-bitrate invalid-codec invalid-profile invalid-quality invalid-lanes invalid-concurrency invalid-verify-mode invalid-network-mode invalid-output-mode invalid-group-selection invalid-group-order invalid-keep-larger invalid-keep-off-target invalid-auto-settings invalid-auto-window auto-config-required'],
    ['whyJobGone', 'the job is gone or its state has changed; reload the page', 'job-not-found job-not-paused job-not-active job-not-completed job-not-retryable no-failed-items'],
    ['whyJobActive', 'another conversion is running; finish or cancel it first', 'job-active'],
    ['whyNetwork', 'the server can\'t be reached', 'network-error timeout'],
    ['whyOther', 'something went wrong; the server log has more', 'operation-failed auto-check-failed worker-panicked producer-panicked benchmark-failed discovery-failed invalid-transaction-input invalid-request']
];

/** The words for a converter code, or null when it has none. */
export const codeWords = (code) => {
    const c = String(code || '').toLowerCase().replace(/_/g, '-');
    return CODE_WORDS.find(([, , codes]) => c && codes.split(' ').includes(c))?.[1] ?? null;
};

const RESULT = { 'already-in-destination': 'already at the destination', 'already-converted': 'already converted', 'system-folder': 'in a system folder (a NAS recycle bin, for example)', 'asset-retained': 'left as it is', 'no-savings': 'converting it would not make it smaller' };

/** A clip's result code (why it was skipped or failed) in plain words. */
export const resultText = (code) => (Object.hasOwn(RESULT, code) ? RESULT[code] : codeWords(code) || String(code || '').replace(/[_-]+/g, ' '));

/** The code of a check or a button that did not work, as a sentence (words the server sent stay). */
export const errorWords = (code) => {
    if (/\s/.test(String(code || ''))) return String(code);
    const words = codeWords(code) || (code ? `something went wrong (${resultText(code).toLowerCase()}); the server log has more` : 'something went wrong; the server log has more');
    return `${words[0].toUpperCase()}${words.slice(1)}${/[.?!]$/.test(words) ? '' : '.'}`;
};

export const UNFINISHED_FILE = "The car stopped recording before this file was finished, so it can't be played. It was left as is.";

export function keptFileReason(item) {
    const code = item?.resultCode || item?.failure?.code || item?.code;
    if (code === 'source-unfinished-file') return UNFINISHED_FILE;
    if (code === 'source-invalid-mp4-start') return "The start of this file doesn't match the MP4 format. The Encoder left it unchanged.";
    return null;
}

function legacyUnfinished(item) {
    const failure = item.failure || item;
    return item.kind !== 'asset' && (item.state == null || item.state === 'failed') && (item.attempts ?? 0) === 0 &&
        failure.code === 'video-inspection-failed' && (!item.resultCode || item.resultCode === failure.code) &&
        failure.retryable === false && !failure.detail && !item.detail;
}

// Only the presentation changes. Keep the original snapshot intact for
// progress events, and use full-job totals when only a window was sent.
export function withKeptOriginals(snapshot) {
    const items = snapshot?.items || [];
    const old = (snapshot?.itemFailureCounts || items).reduce((n, row) =>
        n + (legacyUnfinished(row) ? row.count ?? 1 : 0), 0);
    if (!old) return snapshot;
    const view = {...snapshot, items:items.map(item => legacyUnfinished(item)
        ? {...item, state:'skipped', resultCode:'source-unfinished-file', eligibleVideo:false, failure:null} : item)};
    for (const key of ['itemStateCounts', 'videoStateCounts', 'itemCounts']) {
        const counts = snapshot[key];
        if (counts) view[key] = {...counts, failed:Math.max(0, (counts.failed || 0) - old), skipped:(counts.skipped || 0) + old};
    }
    if (snapshot.itemFailureCounts) view.itemFailureCounts = snapshot.itemFailureCounts.filter(row => !legacyUnfinished(row));
    if (snapshot.itemKeptCounts) view.itemKeptCounts = {...snapshot.itemKeptCounts,
        'source-unfinished-file':(snapshot.itemKeptCounts['source-unfinished-file'] || 0) + old};
    return view;
}

/**
 * Accept a clip or its failure. A whole clip lets us distinguish old
 * inspection failures from other outcomes carrying the same failure code.
 * @returns {{ plain: string, detail: string } | null}
 */
export function clipFailureWhy(item) {
    const failure = item?.failure || item;
    const kept = keptFileReason(item) || (item && legacyUnfinished(item) && UNFINISHED_FILE);
    if (kept) return { plain: kept, detail: '' };
    if (item?.state && item.state !== 'failed') return null;
    if (failure?.code === 'footage-drive-full') return { plain: 'The footage drive is full. The original was kept.', detail: '' };
    const detail = typeof failure?.detail === 'string' ? failure.detail.trim() : '';
    if (failure?.code === 'video-inspection-failed') return detail ? { plain: detail, detail: '' } : null;
    if (!detail) return Object.hasOwn(NO_DETAIL, failure?.code) ? { plain: NO_DETAIL[failure.code], detail: '' } : null;
    const table = TABLES[failure?.code] || UNSAFE_OWNED_PATH;
    const [pattern, plain] = table.find(([p]) => p.test(detail));
    return { plain, detail: pattern === NOT_KNOWN[0] ? '' : detail };
}
