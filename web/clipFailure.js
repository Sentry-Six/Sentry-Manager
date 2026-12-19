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

export const UNFINISHED_FILE = "The car stopped recording before this file was finished, so it can't be played. It was left as is.";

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
    if ((item?.resultCode || failure?.code) === 'source-unfinished-file' || (item && legacyUnfinished(item))) return { plain: UNFINISHED_FILE, detail: '' };
    if (item?.state && item.state !== 'failed') return null;
    if (failure?.code === 'footage-drive-full') return { plain: 'The footage drive is full. The original was kept.', detail: '' };
    const detail = typeof failure?.detail === 'string' ? failure.detail.trim() : '';
    if (failure?.code === 'video-inspection-failed') return detail ? { plain: detail, detail: '' } : null;
    if (!detail) return null;
    const table = TABLES[failure?.code] || UNSAFE_OWNED_PATH;
    const [pattern, plain] = table.find(([p]) => p.test(detail));
    return { plain, detail: pattern === NOT_KNOWN[0] ? '' : detail };
}
