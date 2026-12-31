const ACTIVE_STATES = new Set([
    'discovering', 'waiting', 'staging', 'encoding', 'writing-telemetry',
    'verifying', 'copying', 'replacing', 'paused', 'paused_network'
]);

const PIPELINE_ORDER = ['discover', 'encode', 'verify', 'save'];
const GROUPS = ['RecentClips', 'SavedClips', 'SentryClips'];
const DEFAULT_GROUP_ORDER = ['SavedClips', 'SentryClips', 'RecentClips'];
// Mirrors CONCURRENCY_MIN/MAX/FALLBACK in lean/src/converter/contracts.rs (the server).
const MIN_CONCURRENCY = 1;
const MAX_CONCURRENCY = 64;
const LISTED_CONCURRENCY = 10; // higher values use the Custom box
const DEFAULT_CONCURRENCY = 5;
const CONCURRENCY_STORAGE_KEY = 'converterConcurrency';
// With several GPUs: how many at once on each device (id -> count, 0 = Off)
const LANES_STORAGE_KEY = 'converterLanes';
// Which node groups under Parallel conversions are open (node -> true)
const NODE_GROUPS_STORAGE_KEY = 'converterNodeGroups';
const VERIFY_GROUPS = [...DEFAULT_GROUP_ORDER, 'OtherClips'];
const COMPARED_VERIFY_MODES = ['quick', 'full'];
const CODEC_LABELS = { h265: 'H.265', av1: 'AV1' };
// The benchmark dialog's introduction with several GPUs (encoder.html has the
// one-GPU text)
const BENCHMARK_INTRO_LANES = 'Runs real conversions — telemetry, verification and saving — on copies of up to 8 clips from your source folder on each GPU in turn, with H.265 and then AV1 (when that GPU can encode it), at 1–8 parallel conversions with the compression selected above, then repeats each GPU\'s fastest setting with each verification mode (Quick, Full). Each GPU is tested alone, so its results are its own. Your footage is only read; results go to a temporary folder. Takes several minutes for each GPU; close other heavy apps for accurate results.';

const PAUSED_STATES = new Set(['paused', 'paused_network']);

// Time the job has spent working: paused periods (also while the app was
// closed) and the gap before a retry are left out. updatedAt marks the last
// state change, so a paused or finished job's clock stops there.
function workingMs(job, at = Date.now()) {
    if (!job || !Number.isFinite(job.createdAt)) return 0;
    const stopped = !ACTIVE_STATES.has(job.state) || PAUSED_STATES.has(job.state);
    const end = stopped ? (Number.isFinite(job.updatedAt) ? job.updatedAt : job.createdAt) : at;
    return Math.max(0, end - job.createdAt - (Number.isFinite(job.pausedMs) ? job.pausedMs : 0));
}

function normalizeConcurrency(value) {
    const number = typeof value === 'string' && /^\d+$/.test(value) ? Number(value) : value;
    return Number.isSafeInteger(number) && number >= MIN_CONCURRENCY && number <= MAX_CONCURRENCY ? number : null;
}

const STATUS_LABELS = Object.freeze({
    discovering: ['statusDiscovering', 'Discovering footage'],
    waiting: ['statusWaiting', 'Preparing next file'],
    staging: ['statusStaging', 'Staging locally'],
    encoding: ['statusEncoding', 'Encoding video'],
    'writing-telemetry': ['statusWritingTelemetry', 'Writing telemetry'],
    verifying: ['statusVerifying', 'Verifying telemetry'],
    copying: ['statusCopying', 'Saving verified file'],
    replacing: ['statusReplacing', 'Replacing verified original'],
    paused: ['statusPaused', 'Paused at a safe boundary'],
    paused_network: ['statusWaitingForConnection', 'Waiting for connection'],
    completed: ['statusCompleted', 'Conversion complete'],
    cancelled: ['statusCancelled', 'Conversion cancelled'],
    failed: ['statusFailed', 'Conversion stopped']
});

function formatBytes(bytes, locale) {
    const safe = Number.isSafeInteger(bytes) && bytes >= 0 ? bytes : 0;
    const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
    let value = safe;
    let unit = 0;
    while (value >= 1024 && unit < units.length - 1) {
        value /= 1024;
        unit += 1;
    }
    const rendered = new Intl.NumberFormat(locale, {
        minimumFractionDigits: 0,
        maximumFractionDigits: unit === 0 ? 0 : 2
    }).format(unit === 0 ? safe : value);
    return `${rendered} ${units[unit]}`;
}

function formatDuration(milliseconds) {
    const seconds = Math.max(0, Math.floor((Number(milliseconds) || 0) / 1000));
    const hours = Math.floor(seconds / 3600);
    const minutes = Math.floor((seconds % 3600) / 60);
    const remaining = seconds % 60;
    return hours > 0
        ? `${String(hours).padStart(2, '0')}:${String(minutes).padStart(2, '0')}:${String(remaining).padStart(2, '0')}`
        : `${String(minutes).padStart(2, '0')}:${String(remaining).padStart(2, '0')}`;
}

// "1h 05m", "12m 30s", "45s".
function formatRemaining(milliseconds) {
    const seconds = Math.max(0, Math.round((Number(milliseconds) || 0) / 1000));
    const hours = Math.floor(seconds / 3600);
    const minutes = Math.floor((seconds % 3600) / 60);
    const rest = seconds % 60;
    if (hours > 0) return `${hours}h ${String(minutes).padStart(2, '0')}m`;
    if (minutes > 0) return `${minutes}m ${String(rest).padStart(2, '0')}s`;
    return `${rest}s`;
}

const TIMING_LABELS = Object.freeze({
    inspect: ['timingInspect', 'Probe file'],
    source: ['timingSource', 'Read source'],
    timeline: ['timingTimeline', 'Read telemetry'],
    encode: ['timingEncode', 'Encode'],
    metadata: ['timingMetadata', 'Write telemetry'],
    checkWait: ['timingCheckWait', 'Wait for picture check'],
    picture: ['timingPicture', 'Picture check (nodes)'],
    verify: ['timingVerify', 'Verify'],
    saveWait: ['timingSaveWait', 'Wait to save'],
    save: ['timingSave', 'Save / replace'],
    cleanup: ['timingCleanup', 'Clean up']
});
// Throughput is measured over this trailing window of finished-file samples.
const SPEED_WINDOW_MS = 3 * 60 * 1000;
const SPEED_MIN_SPAN_MS = 10 * 1000;

// details: what the server adds to some errors (DEVICE_UNSUPPORTED names the GPU)
function apiError(code, details) {
    const error = Object.assign(new Error(code || 'OPERATION_FAILED'), { code: code || 'OPERATION_FAILED' });
    if (details && typeof details === 'object') error.details = details;
    return error;
}

// Cancel failures that are about the connection or the moment, not the job:
// these never lead to the offer to set the job aside.
const CANCEL_NOT_JOB_FAULT = new Set(['NETWORK_ERROR', 'HTTP_ERROR', 'SIGNED_OUT', 'JOB_ACTIVE', 'SERVICE_SHUTDOWN', 'CANCELLED', 'CONVERTER_STARTING', 'CONVERTER_FAILED']);
export const cancelFailureOffersDiscard = (code) => !CANCEL_NOT_JOB_FAULT.has(code);

function unwrap(result) {
    if (result && typeof result === 'object' && Object.prototype.hasOwnProperty.call(result, 'ok')) {
        if (result.ok === true) return result.value;
        const error = apiError(result.error?.code, result.error?.details);
        if (result.error?.message) error.message = result.error.message;
        if (Number.isInteger(result.error?.status)) error.status = result.error.status;
        throw error;
    }
    return result;
}

// The encoder a device uses for a codec: a name, or null when it can't
// (undefined: not reported, so not ruled out)
function deviceEncoder(device, codec) {
    const value = device?.encoders?.[codec];
    if (value && typeof value === 'object') return typeof value.codec === 'string' ? value.codec : null;
    return value;
}

// 'node:<id>' for any lane of a node ('node:<id>@<its GPU or cpu>', or the
// whole node), else null
function nodeKeyOfLane(id) {
    const match = /^(node:[^@]+)(?:@.+)?$/.exec(String(id || ''));
    return match ? match[1] : null;
}

// A lane on one GPU (or the CPU) of a node that lists its devices: these are
// grouped under their node. A node that lists none is one row of its own.
function isNodeDeviceLane(device) {
    return device?.kind === 'node' && typeof device.id === 'string' && device.id.includes('@');
}

// A GPU's name for the lanes and the benchmark. Two cards of the same model
// get their render node (or NVIDIA index, or PCI slot) after the name, so
// their rows and results are never mistaken for each other.
function deviceLabels(devices) {
    const named = new Map();
    for (const device of devices) named.set(device.name, (named.get(device.name) || 0) + 1);
    return devices.map((device) => {
        if (named.get(device.name) < 2) return device.name;
        const node = typeof device.node === 'string' && device.node ? device.node.split('/').pop() : null;
        const slot = typeof device.pci === 'string' && device.pci ? device.pci
            : String(device.deviceId || device.id || '').replace(/^pci:/, '');
        const where = node || (Number.isSafeInteger(device.index) ? `GPU ${device.index}` : slot.replace(/^0000:/, ''));
        return where ? `${device.name} (${where})` : device.name;
    });
}

// "Intel Arc A380" -> "Arc A380", "Intel UHD Graphics 770" -> "UHD 770"
function shortDeviceName(label) {
    const short = String(label || '').replace(/^(Intel|AMD|NVIDIA)\s+/i, '').replace(/\bGraphics\s+/, '').trim();
    return short || String(label || '');
}

// "A", "A and B", "A, B and C"
function joinList(parts, and) {
    if (parts.length < 2) return parts.join('');
    return `${parts.slice(0, -1).join(', ')} ${and} ${parts[parts.length - 1]}`;
}

function selected(options, dataKey, fallback) {
    return options.find((entry) => entry.checked)?.dataset?.[dataKey] || fallback;
}

// Text being highlighted (or about to be, with the button held down on it)
// keeps its words: the run's counters change every second or two, and a new
// value would take the highlight away before it could be copied. The new
// value waits and shows as soon as the highlight is gone.
const heldText = new Map();
const watchedDocuments = new WeakSet();
let pressedNode = null;

function highlighted(element) {
    if (pressedNode && element.contains?.(pressedNode) === true) return true;
    const selection = element.ownerDocument?.getSelection?.();
    if (!selection || selection.isCollapsed || !selection.rangeCount) return false;
    const range = selection.getRangeAt(0);
    return element.contains?.(range.commonAncestorContainer) === true || range.intersectsNode?.(element) === true;
}

function releaseHeldText() {
    for (const [element, text] of heldText) {
        if (highlighted(element)) continue;
        heldText.delete(element);
        if (element.textContent !== text) element.textContent = text;
    }
    for (const [container, rows] of heldRows) {
        if (!highlighted(container)) renderRows(container, rows);
    }
}

function watchHighlights(documentApi) {
    if (!documentApi?.addEventListener || watchedDocuments.has(documentApi)) return;
    watchedDocuments.add(documentApi);
    documentApi.addEventListener('pointerdown', (event) => { pressedNode = event.button === 0 ? event.target : null; }, true);
    for (const type of ['pointerup', 'pointercancel']) {
        documentApi.addEventListener(type, () => {
            pressedNode = null;
            setTimeout(releaseHeldText, 0);
        }, true);
    }
    documentApi.addEventListener('selectionchange', () => { if (!pressedNode) releaseHeldText(); });
}

function setText(element, value) {
    if (!element) return;
    const text = value == null ? '' : String(value);
    watchHighlights(element.ownerDocument);
    if (highlighted(element)) {
        heldText.set(element, text);
        return;
    }
    heldText.delete(element);
    // the same words leave the text (and a highlight in it) alone
    if (element.textContent !== text) element.textContent = text;
}

function setHidden(element, hidden) {
    if (element) element.hidden = Boolean(hidden);
}

function setDisabled(element, disabled) {
    if (element) element.disabled = Boolean(disabled);
}

// Why a clip was refused (failure.detail of an unsafe-owned-path or a
// source-changed failure),
// in plain words, with the server's own words kept for a report. The checks
// guard the original footage: a file that is not exactly the one the
// converter made or recorded is never removed or replaced.
const REFUSAL_REASONS = [
    [/^not known/i, 'refusalNotKnown', 'The reason is not known: this clip failed before the server last restarted. Run it again (Retry failed, or a new Encoder job if Retry failed is refused) and the reason shows here and in the server log.'],
    [/nlink \d+ != 1/, 'refusalHardLink', 'The file has a second name (a hard link, often left by a backup or deduplication), so it was not touched.'],
    [/realpath|linked folder|symlink/i, 'refusalLinkedFolder', 'Its folder is reached through a linked folder (a symlink), so it was not touched.'],
    [/outside/i, 'refusalOutside', 'The file is outside the folder chosen for this conversion, so it was not touched.'],
    [/not a regular file/i, 'refusalNotFile', 'It is not a plain file, so it was not touched.'],
    [/\b(dev|ino) \S+ != /, 'refusalReplaced', 'Something else replaced or moved the file while it was being converted, so it was not touched.'],
    [/\bsize \S+ != |sha256|changed/i, 'refusalChanged', 'The file changed while it was being converted, so it was not touched.'],
];

// source-changed: the original is not provably the version that was
// converted (web/clipFailure.js has the same words for the other interfaces)
const KEPT = 'The original was kept as it is, not replaced.';
const SOURCE_CHANGED_REASONS = [
    REFUSAL_REASONS[0],
    [/contents the same both times/, 'changedCtimeOnly', `The file changed after it was checked: its metadata time (ctime) changed, its contents did not. Something kept changing its permissions or attributes while it was read. ${KEPT} Run it again.`],
    [/nlink \d+ != 1[^;]*the Encoder's backup name/, 'changedBackupLink', `The file has a second name (a hard link), BACKUP-… beside it, left by an earlier Encoder replace that did not finish. ${KEPT}`],
    [/nlink \d+ != 1/, 'changedHardLink', `The file has a second name (a hard link), often made by a backup or deduplication tool. ${KEPT}`],
    [/ENOENT|moved or deleted/, 'changedGone', `The file changed after it was checked: it was moved or deleted. ${KEPT}`],
    [/realpath|linked folder/i, 'changedLinkedFolder', `Its folder is reached through a linked folder (a symlink), so it was not replaced. ${KEPT}`],
    [/not a regular file/i, 'changedNotFile', `It is not a plain file, so it was not replaced. ${KEPT}`],
    [/bytes differ|sha256 differs/, 'changedContents', `The file changed after it was checked: its contents changed. ${KEPT}`],
    [/\bino \S+ != |dev:ino/, 'changedReplaced', `The file changed after it was checked: it was replaced by another file. ${KEPT}`],
    [/\bdev \S+ != /, 'changedRemounted', `The file changed after it was checked: the share it is on was mounted again (its device number changed). ${KEPT} Run it again.`],
    [/\bsize \S+ != |size changed|bytes read \S+ != size/, 'changedSize', `The file changed after it was checked: its size changed. ${KEPT}`],
    [/mtime_ns/, 'changedWritten', `The file changed after it was checked: it was written to while it was read. ${KEPT}`],
    [/ctime_ns/, 'changedCtime', `The file changed after it was checked: its metadata time (ctime) changed while it was read. ${KEPT} Run it again.`],
];

// failures without a detail that still need plain words: an encode stopped
// from outside (out of memory, or killed), tried again 3 times by the server
// (web/clipFailure.js has the same words for the other interfaces)
const NO_DETAIL_REASONS = {
    'out-of-memory': ['failedOutOfMemory', 'The server ran out of memory while encoding this clip, so Linux stopped the encode. It was tried again 3 times, and fewer clips now encode at once on the CPU. Retry failed runs it again; if it keeps happening, lower Clips at once or give the server more memory.'],
    'encoder-killed': ['failedEncoderKilled', 'Something outside the app stopped the encode (it was killed). It was tried again 3 times. Retry failed runs it again.'],
    'source-read-only': ['failedSourceReadOnly', 'This server cannot write to the clip\'s folder, so its original could not be replaced and was kept as it is. Give the server write access to the folder, then use Retry failed, or convert to a separate folder.'],
};

// every code a clip fails with, and the codes of a check or a button that did not work, in a few
// words: [key, words, codes] (web/clipFailure.js has the same table for the other interfaces)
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
function codeWords(code, message = (_key, fallback) => fallback) {
    const c = String(code || '').toLowerCase().replace(/_/g, '-');
    const hit = CODE_WORDS.find(([, , codes]) => c && codes.split(' ').includes(c));
    return hit ? message(hit[0], hit[1]) : null;
}

// refusals the server explains itself: which folder, and what to check
const FOLDER_ERRORS = new Set(['FOLDERS_NOT_WRITABLE', 'REPLACEMENT_STORAGE_UNSAFE']);

// replacing originals in a folder this server cannot write to
const SOURCE_READ_ONLY_WORDS = ['errorSourceReadOnly', 'This folder is read-only for this server, so its originals can\'t be replaced. Give the server write access to it, or choose a separate folder.'];

const KEPT_FILE_REASONS = {
    'source-unfinished-file': ['unfinishedFile', "The car stopped recording before this file was finished, so it can't be played. It was left as is."],
    'source-invalid-mp4-start': ['invalidMp4Start', "The start of this file doesn't match the MP4 format. The Encoder left it unchanged."],
};

function legacyUnfinished(item) {
    const failure = item.failure || item;
    return item.kind !== 'asset' && (item.state == null || item.state === 'failed') && (item.attempts ?? 0) === 0 &&
        failure.code === 'video-inspection-failed' && (!item.resultCode || item.resultCode === failure.code) &&
        failure.retryable === false && !failure.detail && !item.detail;
}

function refusalWhy(item, message = (_key, fallback) => fallback) {
    const failure = item?.failure || item;
    const code = item && legacyUnfinished(item) ? 'source-unfinished-file' : item?.resultCode || failure?.code;
    if (Object.hasOwn(KEPT_FILE_REASONS, code)) return { plain: message(...KEPT_FILE_REASONS[code]), detail: '' };
    const detail = typeof failure?.detail === 'string' ? failure.detail.trim() : '';
    if (failure?.code === 'video-inspection-failed') return detail ? { plain: detail, detail: '' } : null;
    if (!detail) {
        const words = Object.hasOwn(NO_DETAIL_REASONS, failure?.code) ? NO_DETAIL_REASONS[failure.code] : null;
        return words ? { plain: message(words[0], words[1]), detail: '' } : null;
    }
    const changed = failure?.code === 'source-changed';
    const hit = (changed ? SOURCE_CHANGED_REASONS : REFUSAL_REASONS).find(([pattern]) => pattern.test(detail));
    const plain = hit ? message(hit[1], hit[2]) : changed ? message('changedOther', `The file changed after it was checked. ${KEPT}`) : message('refusalOther', 'A safety check on the file did not pass, so it was not touched.');
    return { plain, detail: hit?.[1] === 'refusalNotKnown' ? '' : detail };
}

// web/vehicleEncoding.js has the same function for the packs' Encoders;
// tools/nodeCounts.test.js keeps the two the same.
/**
 * The Encoder's remembered rows (device id → clips at once) with the number
 * the owner set last for a node (Nodes > Benchmark, "Use N at once"; the
 * devices answer's atOnce), each taken once per interface, so a row set by
 * hand afterwards stays. A row that is Off stays Off; one never set takes it
 * only with `missing`. null: nothing to change.
 */
function withNodeCounts(ui, lanes, devices, { missing = false, storage } = {}) {
    const key = `nodeCountsSeen:${ui}`;
    const next = { ...(lanes || {}) };
    let fresh = false;
    let changed = false;
    try {
        const store = storage || globalThis.localStorage;
        const seen = JSON.parse(store.getItem(key) || '{}') || {};
        for (const d of devices || []) {
            const set = d?.atOnce;
            if (!set || !Number.isSafeInteger(set.count) || seen[d.id] === set.at) continue;
            seen[d.id] = set.at;
            fresh = true;
            // (a whole node's row, saved before nodes listed their GPUs, is its default device's)
            const node = String(d.id).split('@')[0];
            const row = d.id in next ? d.id : d.isDefault === true && node in next ? node : null;
            if (row ? !(next[row] > 0) : !missing || d.isDefault === false) continue;
            if (row) delete next[row];
            next[d.id] = set.count;
            changed = true;
        }
        if (fresh) store.setItem(key, JSON.stringify(seen));
    } catch (_) { return null; }
    return changed ? next : null;
}

// "Clips at once" on the CPU: the server runs fewer CPU encodes at once than
// the setting when more would not fit its memory, would leave each fewer than
// two CPUs, or after an encode ran out of memory (the devices answer's
// cpuLimits). web/cpuLimits.js has the same words for the other interfaces;
// tools/cpuLimits.test.js keeps them the same.
const CPU_LIMIT_NAMES = { av1: 'AV1', h265: 'H.265' };
function cpuLimitLine(answer, run = {}, message = (_key, fallback, params) => String(fallback).replace(/\{(\w+)\}/g, (match, name) => params?.[name] ?? match)) {
    const key = run.profileId === 'smallest' || run.codec !== 'av1' ? 'h265' : 'av1';
    const limit = answer?.cpuLimits?.[key];
    if (!limit || !Number.isSafeInteger(limit.atOnce) || limit.atOnce < 1 || limit.reason === 'none') return '';
    let setting;
    const lanes = Array.isArray(run.lanes) ? run.lanes.filter((l) => l && Number(l.concurrency) > 0) : [];
    if (run.profileId === 'smallest') setting = Number(run.concurrency) || lanes.reduce((n, l) => n + Number(l.concurrency), 0);
    else if (lanes.length) setting = Number(lanes.find((l) => l.device === 'cpu')?.concurrency) || 0;
    else {
        const devices = Array.isArray(answer?.devices) ? answer.devices : [];
        const chosen = answer?.defaultDevices?.[key];
        const cpu = chosen ? chosen === 'cpu' : !devices.some((d) => d && d.id !== 'cpu' && d.kind !== 'cpu' && d.kind !== 'node');
        setting = cpu ? Number(run.concurrency) || 1 : 0;
    }
    if (!(setting > limit.atOnce)) return '';
    const gb = (bytes) => {
        const n = Math.round((Number(bytes) / 1024 ** 3) * 10) / 10;
        return `${Number.isInteger(n) ? n : n.toFixed(1)} GB`;
    };
    // (the server counts front-camera clips: another camera's clip counts less)
    const params = { codec: CPU_LIMIT_NAMES[key], count: limit.atOnce, clips: limit.atOnce === 1 ? 'clip' : 'clips', each: gb(limit.perEncodeBytes), memory: gb(limit.memoryBytes), cpus: limit.cpus, usable: limit.usableCpus || limit.cpus };
    if (limit.reason === 'memory') return message('cpuLimitMemory', '{codec} on the CPU: at most {count} front-camera {clips} at once on this server (each uses about {each} of its {memory} memory with {cpus} CPUs; other cameras\' clips use less, so more of them run).', params);
    if (limit.reason === 'after-out-of-memory') return message('cpuLimitAfterOom', '{codec} on the CPU: at most {count} front-camera {clips} at once on this server: an encode ran out of memory, so fewer run until the server restarts.', params);
    if (limit.reason === 'cpus') return message('cpuLimitCpus', '{codec} on the CPU: at most {count} front-camera {clips} at once on this server, so each gets at least 2 of its {usable} CPUs.', params);
    return message('cpuLimitOther', '{codec} on the CPU: at most {count} front-camera {clips} at once on this server.', params);
}

// What a replace job did with leftover files of an earlier replace
// (snapshot.backupCleanup; web/backupCleanup.js has the same words for the
// other interfaces, tools/backupCleanup.test.js keeps them the same).
function backupCleanupWords(c, message = (_key, fallback, params) => String(fallback).replace(/\{(\w+)\}/g, (match, name) => params?.[name] ?? match)) {
    if (!c || typeof c !== 'object') return null;
    const n = (k) => (Number.isFinite(c[k]) && c[k] > 0 ? c[k] : 0);
    const parts = [];
    if (n('removed')) parts.push(message('backupCleanupRemoved', '{count} tidied', { count: n('removed') }));
    if (n('restored')) parts.push(n('restored') === 1 ? message('backupCleanupRestoredOne', '1 original put back') : message('backupCleanupRestored', '{count} originals put back', { count: n('restored') }));
    if (n('binned')) parts.push(message('backupCleanupBinned', '{count} moved to the Recycle Bin', { count: n('binned') }));
    const unverified = Math.min(n('unverified'), n('kept'));
    if (unverified) parts.push(unverified === 1 ? message('backupCleanupUnverifiedOne', '1 original kept (the converted copy beside it is not verified)') : message('backupCleanupUnverified', '{count} originals kept (the converted copies beside them are not verified)', { count: unverified }));
    if (n('kept') - unverified) parts.push(message('backupCleanupKept', '{count} kept', { count: n('kept') - unverified }));
    if (!parts.length) return null;
    const kept = (Array.isArray(c.keptWhy) ? c.keptWhy : [])
        .filter((k) => k && typeof k.path === 'string' && typeof k.why === 'string')
        .map((k) => ({ path: k.path, why: k.why }));
    return {
        summary: message('backupCleanup', 'Leftover files from an earlier replace: {parts}.', { parts: parts.join(', ') }),
        kept,
        more: Math.max(0, n('kept') - kept.length)
    };
}

function renderBackupCleanup(container, c, message) {
    const words = backupCleanupWords(c, message);
    setHidden(container, !words);
    const documentApi = container?.ownerDocument;
    if (!words || !documentApi?.createElement) return;
    const text = JSON.stringify(words);
    if (container.dataset?.rendered === text) return;
    container.replaceChildren?.();
    const summary = documentApi.createElement('span');
    summary.textContent = words.summary;
    container.append(summary);
    if (words.kept.length) {
        const details = documentApi.createElement('details');
        const heading = documentApi.createElement('summary');
        heading.textContent = message('backupCleanupKeptHeading', 'Kept as they are, and why');
        const list = documentApi.createElement('ul');
        for (const k of words.kept) {
            const li = documentApi.createElement('li');
            const code = documentApi.createElement('code');
            code.textContent = k.path;
            li.append(code, ` ${k.why}`);
            list.append(li);
        }
        if (words.more) {
            const li = documentApi.createElement('li');
            li.textContent = message('backupCleanupMore', 'and {count} more (see the server log)', { count: words.more });
            list.append(li);
        }
        details.append(heading, list);
        container.append(details);
    }
    if (container.dataset) container.dataset.rendered = text;
}

function createRow(container, primary, secondary = '', why = null) {
    const documentApi = container?.ownerDocument;
    if (!container || !documentApi?.createElement) return null;
    const row = documentApi.createElement('div');
    row.classList.add('converter-row');
    const label = documentApi.createElement('span');
    label.classList.add('converter-row-primary');
    label.textContent = primary;
    label.title = primary;
    row.append(label);
    if (secondary) {
        const detail = documentApi.createElement('span');
        detail.classList.add('converter-row-secondary');
        detail.textContent = secondary;
        row.append(detail);
    }
    if (why?.plain) {
        const box = documentApi.createElement('span');
        box.classList.add('converter-row-why');
        box.textContent = why.plain;
        if (why.detail) {
            const raw = documentApi.createElement('small');
            raw.classList.add('converter-row-why-detail');
            raw.textContent = why.detail;
            box.append(raw);
            row.title = why.detail;
        }
        row.append(box);
    }
    return row;
}

// A list (the clips that failed) is redrawn only when it changed, keeps the
// place it was scrolled to, and waits while text in it is highlighted.
const heldRows = new Map();

function renderRows(container, rows) {
    if (!container) return;
    const text = rows.map(([primary, secondary, why]) => `${primary}${secondary ? ` — ${secondary}` : ''}${why?.plain ? ` — ${why.plain} ${why.detail || ''}` : ''}`).join('\n');
    watchHighlights(container.ownerDocument);
    if (highlighted(container)) {
        heldRows.set(container, rows);
        return;
    }
    heldRows.delete(container);
    if (container.dataset && container.dataset.rendered === text) return;
    if (typeof container.replaceChildren === 'function') {
        const top = container.scrollTop;
        container.replaceChildren(...rows.map(([primary, secondary, why]) => createRow(container, primary, secondary, why)).filter(Boolean));
        if (top) container.scrollTop = top;
    } else {
        container.textContent = text;
    }
    if (container.dataset) container.dataset.rendered = text;
}

function collectElements(root) {
    const byId = (id) => root?.querySelector?.(`#${id}`) || null;
    const all = (selector) => [...(root?.querySelectorAll?.(selector) || [])];
    const orderRows = all('[data-converter-order-group]').map((row) => ({
        group: row.dataset?.converterOrderGroup,
        row,
        rank: row.querySelector?.('[data-converter-order-rank]') || null,
        up: row.querySelector?.('[data-converter-order-move="up"]') || null,
        down: row.querySelector?.('[data-converter-order-move="down"]') || null
    }));
    return {
        sourcePath: byId('converterSourcePath'),
        destinationPath: byId('converterDestinationPath'),
        sourceButton: byId('converterChooseSource'),
        destinationButton: byId('converterChooseDestination'),
        groupOptions: all('[data-converter-group]'),
        orderRows,
        codecOptions: all('[data-converter-codec]'),
        profileOptions: all('[data-converter-profile]'),
        profileSelect: byId('converterProfileSelect'),
        customBitrate: byId('converterCustomBitrate'),
        customBitrateRow: byId('converterCustomBitrateRow'),
        qualityLevel: byId('converterQualityLevel'),
        qualityRow: byId('converterQualityRow'),
        smallestHint: byId('converterSmallestHint'),
        keepOffTarget: byId('converterKeepOffTarget'),
        keepOffTargetRow: byId('converterKeepOffTargetRow'),
        keepLarger: byId('converterKeepLarger'),
        keepLargerRow: byId('converterKeepLargerRow'),
        verifyOptions: all('[data-converter-verify]'),
        jobVerification: byId('converterJobVerification'),
        verifyReplaceNote: byId('converterVerifyReplaceNote'),
        benchmarkVerifyTable: byId('converterBenchmarkVerifyTable'),
        benchmarkVerifyHead: byId('converterBenchmarkVerifyHead'),
        benchmarkVerifyRows: byId('converterBenchmarkVerifyRows'),
        autoEnabled: byId('converterAutoEnabled'),
        autoInterval: byId('converterAutoInterval'),
        autoWindowEnabled: byId('converterAutoWindowEnabled'),
        autoStart: byId('converterAutoStart'),
        autoEnd: byId('converterAutoEnd'),
        autoOffPeak: byId('converterAutoOffPeak'),
        autoHoldManual: byId('converterAutoHoldManual'),
        autoKeepRunning: byId('converterAutoKeepRunning'),
        autoLogin: byId('converterAutoLogin'),
        autoStatus: byId('converterAutoStatus'),
        autoList: byId('converterAutoList'),
        autoCheckNow: byId('converterAutoCheckNow'),
        autoSave: byId('converterAutoSave'),
        autoDiscard: byId('converterAutoDiscard'),
        concurrency: byId('converterConcurrency'),
        concurrencyCustom: byId('converterConcurrencyCustom'),
        concurrencyCustomRow: byId('converterConcurrencyCustomRow'),
        lanes: byId('converterLanes'),
        lanesTotal: byId('converterLanesTotal'),
        cpuLimitNote: byId('converterCpuLimitNote'),
        outputOptions: all('[data-converter-output]'),
        replaceOption: byId('converterReplaceOption'),
        replaceInput: byId('converterOutputReplace'),
        replaceCapability: byId('converterReplaceCapability'),
        replacementConfirmation: byId('converterReplacementConfirmation'),
        replacementWarning: byId('converterReplacementWarning'),
        replacementConfirmationRow: byId('converterReplacementConfirmationRow'),
        estimate: byId('converterEstimate'),
        startButton: byId('converterStart'),
        saveVehicleButton: byId('converterSaveVehicle'),
        pauseButton: byId('converterPause'),
        resumeButton: byId('converterResume'),
        cancelButton: byId('converterCancel'),
        retryButton: byId('converterRetry'),
        dismissButton: byId('converterDismissSummary'),
        status: byId('converterStatus'),
        pausedLine: byId('converterPausedLine'),
        currentFile: byId('converterCurrentFile'),
        currentProgress: byId('converterCurrentProgress'),
        nodeWaiting: byId('converterNodeWaiting'),
        currentProgressFill: byId('converterCurrentProgressFill'),
        elapsed: byId('converterElapsed'),
        countDiscovered: byId('converterCountDiscovered'),
        countCompleted: byId('converterCountCompleted'),
        countSkipped: byId('converterCountSkipped'),
        countFailed: byId('converterCountFailed'),
        countWaiting: byId('converterCountWaiting'),
        processedBytes: byId('converterProcessedBytes'),
        speed: byId('converterSpeed'),
        fps: byId('converterFps'),
        benchmarkButton: byId('converterBenchmarkBtn'),
        benchmarkDialog: byId('converterBenchmarkDialog'),
        benchmarkIntro: byId('converterBenchmarkIntro'),
        benchmarkStatus: byId('converterBenchmarkStatus'),
        benchmarkDevices: byId('converterBenchmarkDevices'),
        benchmarkTable: byId('converterBenchmarkTable'),
        benchmarkRows: byId('converterBenchmarkRows'),
        benchmarkBest: byId('converterBenchmarkBest'),
        benchmarkRun: byId('converterBenchmarkRun'),
        benchmarkApply: byId('converterBenchmarkApply'),
        benchmarkApplyAlt: byId('converterBenchmarkApplyAlt'),
        benchmarkHead: byId('converterBenchmarkHead'),
        benchmarkClose: byId('converterBenchmarkClose'),
        eta: byId('converterEta'),
        timings: byId('converterTimings'),
        timingRows: byId('converterTimingRows'),
        reconnectBanner: byId('converterReconnectBanner'),
        cleanupBanner: byId('converterCleanupBanner'),
        backupCleanup: byId('converterBackupCleanup'),
        scanNotice: byId('converterScanNotice'),
        errorRows: byId('converterErrorRows'),
        offTargetRows: byId('converterOffTargetRows'),
        pipeline: byId('converterPipeline'),
        pipelineStages: all('[data-converter-phase]'),
        summary: byId('converterSummary'),
        summaryRetention: byId('converterSummaryRetention'),
        summaryFiles: byId('converterSummaryFiles'),
        summarySkipped: byId('converterSummarySkipped'),
        summaryFailed: byId('converterSummaryFailed'),
        summarySource: byId('converterSummarySource'),
        summaryOutput: byId('converterSummaryOutput'),
        summarySaved: byId('converterSummarySaved'),
        summaryPercent: byId('converterSummaryPercent'),
        summaryAssets: byId('converterSummaryAssets'),
        summaryElapsed: byId('converterSummaryElapsed'),
        summaryGroups: byId('converterSummaryGroups')
    };
}

function phaseFor(snapshot) {
    let state = snapshot?.state;
    if (state === 'paused') state = snapshot?.recovery?.fromState || 'waiting';
    if (state === 'paused_network') state = snapshot?.recovery?.resumeState || 'waiting';
    if (state === 'discovering') return 'discover';
    if (['waiting', 'staging', 'encoding', 'writing-telemetry'].includes(state)) return 'encode';
    if (state === 'verifying') return 'verify';
    if (['copying', 'replacing'].includes(state)) return 'save';
    if (state === 'completed') return 'complete';
    return null;
}

function createFootageConverterController(options = {}) {
    const api = options.api;
    if (!api) throw new TypeError('converter api is required');
    const elements = options.elements || collectElements(options.root);
    const notify = typeof options.notify === 'function' ? options.notify : () => {};
    const confirmAction = typeof options.confirm === 'function'
        ? options.confirm
        : (message) => globalThis.confirm?.(message) === true;
    const getLocale = typeof options.getLocale === 'function'
        ? options.getLocale
        : () => options.locale || options.root?.documentElement?.lang || globalThis.document?.documentElement?.lang || 'en';
    const renderBytes = options.formatBytes || ((bytes) => formatBytes(bytes, getLocale()));
    const translate = typeof options.t === 'function' ? options.t : (key) => key;
    const subscribeLanguage = typeof options.onLanguageChange === 'function' ? options.onLanguageChange : null;
    let capabilities = { separatePublication: 'unavailable', ownershipCleanup: 'unavailable', replacement: 'unavailable' };
    let snapshot = null;
    let latestRevision = -1;
    let initialized = false;
    let initPromise = null;
    let unsubscribe = null;
    let unsubscribeLanguage = null;
    let visible = false;
    let pendingStartEvents = null;
    let groupOrder = [...DEFAULT_GROUP_ORDER];
    const storage = options.storage !== undefined ? options.storage : globalThis.localStorage;
    const now = typeof options.now === 'function' ? options.now : () => Date.now();
    let speedSamples = [];
    let speedJobId = null;

    // Files finished per minute over the recent window (falls back to the whole
    // run while the window is still short), plus the time left at that pace.
    function throughput(done, remaining) {
        const time = now();
        if (snapshot?.id !== speedJobId) {
            speedJobId = snapshot?.id ?? null;
            speedSamples = [];
        }
        if (!speedSamples.length || speedSamples[speedSamples.length - 1].done !== done) speedSamples.push({ time, done });
        while (speedSamples.length > 2 && time - speedSamples[1].time > SPEED_WINDOW_MS) speedSamples.shift();
        const first = speedSamples[0];
        let perMinute = null;
        if (speedSamples.length > 1 && time - first.time >= SPEED_MIN_SPAN_MS && done > first.done) {
            perMinute = (done - first.done) / ((time - first.time) / 60000);
        } else if (snapshot?.createdAt && done > 0 && workingMs(snapshot, time) >= SPEED_MIN_SPAN_MS) {
            perMinute = done / (workingMs(snapshot, time) / 60000);
        }
        if (!perMinute || !Number.isFinite(perMinute)) return { perMinute: null, remainingMs: null };
        return { perMinute, remainingMs: remaining > 0 ? (remaining / perMinute) * 60000 : 0 };
    }

    function renderTimings() {
        const timings = snapshot?.timings;
        const files = timings?.files;
        const rows = Number.isSafeInteger(files) && files > 0
            ? Object.entries(timings.totalMs || {})
                .filter(([phase, total]) => TIMING_LABELS[phase] && Number(total) > 0)
                .map(([phase, total]) => [phase, Number(total) / files])
                .sort((left, right) => right[1] - left[1])
            : [];
        setHidden(elements.timings, rows.length === 0);
        if (!elements.timingRows || rows.length === 0) return;
        const largest = rows[0][1];
        const documentRef = elements.timingRows.ownerDocument || globalThis.document;
        elements.timingRows.replaceChildren(...rows.map(([phase, average]) => {
            const row = documentRef.createElement('li');
            row.className = 'converter-timing-row';
            const label = documentRef.createElement('span');
            label.textContent = message(...TIMING_LABELS[phase]);
            const bar = documentRef.createElement('span');
            bar.className = 'converter-timing-bar';
            const fill = documentRef.createElement('span');
            if (fill.style) fill.style.width = `${Math.max(2, Math.round((average / largest) * 100))}%`;
            bar.append?.(fill);
            const value = documentRef.createElement('span');
            value.className = 'converter-timing-value';
            value.textContent = `${(average / 1000).toFixed(1)}s`;
            row.append?.(label, bar, value);
            row.setAttribute?.('data-phase', phase);
            return row;
        }));
    }

    function storedConcurrency() {
        try { return normalizeConcurrency(storage?.getItem?.(CONCURRENCY_STORAGE_KEY)); } catch (_) { return null; }
    }

    function rememberConcurrency(value) {
        try { storage?.setItem?.(CONCURRENCY_STORAGE_KEY, String(value)); } catch (_) { /* preference only */ }
    }

    function selectedProfile() {
        const value = elements.profileSelect?.value;
        return ['conservative', 'balanced', 'aggressive', 'custom', 'quality', 'smallest'].includes(value)
            ? value : selected(elements.profileOptions, 'converterProfile', 'balanced');
    }

    // Mbps in the box, kbps on the wire (matches CUSTOM_BITRATE_KBPS in contracts.js).
    function customBitrateKbps() {
        const mbps = Number(elements.customBitrate?.value);
        if (!Number.isFinite(mbps)) return null;
        const kbps = Math.round(mbps * 1000);
        return kbps >= 250 && kbps <= 100_000 ? kbps : null;
    }

    function selectedQualityLevel() {
        const value = elements.qualityLevel?.value;
        return ['high', 'balanced', 'small'].includes(value) ? value : 'balanced';
    }

    // Profile-specific settings sent with a start or benchmark request.
    function profileSettings(profileId) {
        if (profileId === 'custom') return { bitrateKbps: customBitrateKbps() };
        if (profileId === 'quality') return { qualityLevel: selectedQualityLevel() };
        return {};
    }

    // custom bitrate, constant quality and Smallest (CPU only) have no size target
    const NO_TARGET = ['custom', 'quality', 'smallest'];

    function updateCustomBitrateVisibility() {
        setHidden(elements.customBitrateRow, selectedProfile() !== 'custom');
        setHidden(elements.qualityRow, selectedProfile() !== 'quality');
        setHidden(elements.smallestHint, selectedProfile() !== 'smallest');
        // no size target to miss...
        setHidden(elements.keepOffTargetRow, NO_TARGET.includes(selectedProfile()));
        // ...and only they have "Always convert, even if larger"
        setHidden(elements.keepLargerRow, !NO_TARGET.includes(selectedProfile()));
        // Smallest (CPU only) is an x265 setting: H.265 only
        const smallest = selectedProfile() === 'smallest';
        for (const input of elements.codecOptions || []) {
            if (input?.dataset?.converterCodec === 'av1') input.disabled = smallest;
        }
        if (smallest && selectedCodec() !== 'h265') selectCodec('h265');
        updateRowsShown();
    }

    // "Keep clips that can't reach the size target" (size profiles only)
    function keepOffTargetSetting(profileId) {
        if (NO_TARGET.includes(profileId)) return {};
        return elements.keepOffTarget?.checked === true ? { keepOffTarget: true } : {};
    }

    // "Always convert, even if larger" (profiles without a size target only)
    function keepLargerSetting(profileId) {
        if (!NO_TARGET.includes(profileId)) return {};
        return elements.keepLarger?.checked === true ? { keepLarger: true } : {};
    }

    // The Studio renderer also runs standalone. Match the server's legacy
    // Replace rule even when an old job stored a Quick preference.
    function verifyFor(config, group) {
        if (config.verifyByGroup !== undefined) return config.verifyByGroup?.[group] === 'quick' ? 'quick' : 'full';
        if (config.outputMode === 'separate' && ['quick', 'off'].includes(config.verifyMode)) return config.verifyMode;
        return 'full';
    }

    function verificationText(config) {
        const groups = VERIFY_GROUPS.filter((g) => (config.includedGroups || DEFAULT_GROUP_ORDER).includes(g));
        const modes = groups.map((g) => verifyFor(config, g));
        const text = new Set(modes).size === 1 ? verifyLabel(modes[0]) : groups.map((g, i) =>
            `${g === 'OtherClips' ? 'Other folders' : g} · ${verifyLabel(modes[i])}`).join(', ');
        return `${message('verification', 'Verification')} · ${text}`;
    }

    function selectedGroups() {
        return elements.groupOptions.filter((entry) => entry.checked)
            .map((entry) => entry.dataset?.converterGroup).filter((group) => VERIFY_GROUPS.includes(group));
    }

    function selectedVerification(groups) {
        return Object.fromEntries(groups.map((group) => {
            const select = elements.verifyOptions.find((el) => el.dataset.converterVerify === group);
            return [group, select?.value === 'quick' ? 'quick' : 'full'];
        }));
    }

    function updateVerifyOptions() {
        const groups = selectedGroups();
        for (const select of elements.verifyOptions) {
            const included = groups.includes(select.dataset.converterVerify);
            setHidden(select.closest?.('label'), !included);
            if (!included) select.value = 'full';
        }
        const replacing = selected(elements.outputOptions, 'converterOutput', 'separate') === 'replace';
        setHidden(elements.verifyReplaceNote, !replacing || !Object.values(selectedVerification(groups)).includes('quick'));
    }

    function customConcurrencySelected() {
        return elements.concurrency?.value === 'custom';
    }

    function selectedConcurrency() {
        const raw = customConcurrencySelected() ? elements.concurrencyCustom?.value : elements.concurrency?.value;
        return normalizeConcurrency(raw) ?? storedConcurrency() ?? DEFAULT_CONCURRENCY;
    }

    function updateConcurrencyCustomVisibility() {
        setHidden(elements.concurrencyCustomRow, rowsShown() || !customConcurrencySelected());
    }

    function setConcurrency(value) {
        if (elements.concurrency) {
            const custom = value > LISTED_CONCURRENCY && Boolean(elements.concurrencyCustom);
            elements.concurrency.value = custom ? 'custom' : String(value);
            if (custom) elements.concurrencyCustom.value = String(value);
        }
        updateConcurrencyCustomVisibility();
    }

    // ---- Several GPUs: how many at once on each ----------------------------
    // With two or more GPUs (getConverterDevices) the single number becomes
    // one row per GPU plus the CPU, each with its own − [n] + (0 is Off).
    // Until that answer arrives, or with one GPU, the page is as it always
    // was. A job only gets `lanes` when it uses more than the GPU the single
    // number would use (defaultDevice), so that path stays exactly the same.
    let laneDevices = null; // [{ id, kind, name, label, encoders, ... }], CPU last
    let defaultDevice = null;
    let defaultDevices = null; // codec -> the device a job without lanes uses for it
    // the rows are still the first-time ones (nothing remembered or set)
    let lanesUntouched = false;
    const laneCounts = new Map(); // device id -> the owner's number (0 = Off)
    const laneRows = new Map(); // device id -> { row, output, minus, plus, note }
    const laneGroups = new Map(); // node key -> { group, head, body, status, total, devices }
    let syncedLanes = null;
    let requestedLanes = null;
    // live changes to the running job go one after another, the last one wins
    let requestedConcurrency = null;
    let liveChain = Promise.resolve();

    function lanesMode() {
        return laneDevices !== null;
    }

    // Smallest (CPU only) runs on this server's CPU: with several GPUs the
    // page shows the single number for it, not the rows (the running job's
    // profile while one runs, else the one picked)
    function rowsShown() {
        if (!lanesMode()) return false;
        return (jobActive() ? snapshot?.config?.profileId : selectedProfile()) !== 'smallest';
    }

    // the devices answer (its cpuLimits: how many CPU encodes run at once here)
    let devicesAnswer = null;

    // under "Parallel conversions": fewer CPU encodes run at once than set, and why
    function updateCpuLimitNote() {
        if (!elements.cpuLimitNote) return;
        const config = jobActive() ? snapshot?.config : null;
        const run = config
            ? { codec: config.codec, profileId: config.profileId, concurrency: config.concurrency, lanes: config.lanes }
            : { codec: selectedCodec(), profileId: selectedProfile(), concurrency: rowsShown() ? undefined : selectedConcurrency(), lanes: rowsShown() ? activeLanes() : null };
        const line = cpuLimitLine(devicesAnswer, run, message);
        setText(elements.cpuLimitNote, line);
        setHidden(elements.cpuLimitNote, !line);
    }

    function updateRowsShown() {
        updateCpuLimitNote();
        if (!lanesMode()) return;
        setHidden(elements.lanes, !rowsShown());
        setHidden(elements.concurrency, rowsShown());
        updateConcurrencyCustomVisibility();
    }

    function selectedCodec() {
        return selected(elements.codecOptions, 'converterCodec', 'h265');
    }

    // The GPU a job without lanes encodes a codec on (AV1 may use another
    // GPU than H.265); null when the server cannot tell
    function defaultFor(codec) {
        return defaultDevices && Object.prototype.hasOwnProperty.call(defaultDevices, codec) ? defaultDevices[codec] : defaultDevice;
    }

    function jobActive() {
        return Boolean(snapshot?.id && ACTIVE_STATES.has(snapshot.state));
    }

    // The codec the rows are for: the running job's while there is one (the
    // codec choice can be clicked meanwhile; it is for the next job)
    function laneCodec() {
        const codec = snapshot?.config?.codec;
        return jobActive() && CODEC_LABELS[codec] ? codec : selectedCodec();
    }

    // A row can be set when its device can encode the codec, or when the
    // running job converts on it already: it is never dropped from the job
    // because a test encode said otherwise
    function laneSupported(device) {
        if (deviceEncoder(device, laneCodec()) !== null) return true;
        return jobActive() && Boolean(lanesOfConfig(snapshot.config)?.some((lane) => lane.device === device.id));
    }

    function laneLabel(id) {
        return laneDevices?.find((device) => device.id === id)?.label || id;
    }

    // The row a lane id belongs to: a lane saved as a whole node
    // ('node:<id>', before nodes listed their GPUs) is that node's default
    // device (its first GPU, else its CPU). null: no row.
    function rowIdOf(id) {
        if (laneDevices?.some((device) => device.id === id)) return id;
        if (nodeKeyOfLane(id) !== id) return null;
        return laneDevices?.find((device) => isNodeDeviceLane(device) && device.isDefault === true && nodeKeyOfLane(device.id) === id)?.id || null;
    }

    // What a row really sends: 0 while its device can't encode the codec
    function laneCount(device) {
        return laneSupported(device) ? laneCounts.get(device.id) ?? 0 : 0;
    }

    function activeLanes() {
        return (laneDevices || []).map((device) => ({ device: device.id, concurrency: laneCount(device) }))
            .filter((lane) => lane.concurrency > 0);
    }

    function lanesSum(lanes) {
        return lanes.reduce((sum, lane) => sum + lane.concurrency, 0);
    }

    // The same lanes in any order give the same key
    function lanesKey(lanes) {
        return lanes.filter((lane) => lane.concurrency > 0).map((lane) => `${lane.device}=${lane.concurrency}`).sort().join(',');
    }

    function validLanes(value) {
        return Array.isArray(value)
            ? value.filter((lane) => lane && typeof lane.device === 'string' && Number.isSafeInteger(lane.concurrency)
                && lane.concurrency > 0 && lane.concurrency <= MAX_CONCURRENCY)
            : [];
    }

    // A job's numbers per device: its lanes, or the single number on the
    // default GPU (what a job without lanes runs on)
    function lanesOfConfig(config) {
        const known = [];
        for (const lane of validLanes(config?.lanes)) {
            const device = rowIdOf(lane.device);
            if (device && !known.some((entry) => entry.device === device)) known.push({ device, concurrency: lane.concurrency });
        }
        if (known.length) return known;
        const concurrency = normalizeConcurrency(config?.concurrency);
        const device = defaultFor(CODEC_LABELS[config?.codec] ? config.codec : selectedCodec());
        return concurrency !== null && device ? [{ device, concurrency }] : null;
    }

    // Sent with Start and the automatic settings: `lanes` only when the rows
    // above Off are not just the default GPU's; otherwise the plain number.
    function lanesConfig() {
        const lanes = activeLanes();
        const concurrency = lanesSum(lanes);
        if (concurrency === 0) throw apiError('LANES_EMPTY');
        if (concurrency > MAX_CONCURRENCY) throw apiError('LANES_TOO_MANY');
        if (lanes.length === 1 && lanes[0].device === defaultFor(selectedCodec())) return { concurrency };
        return { concurrency, lanes };
    }

    // First time (nothing remembered): the codec's default GPU gets the
    // single number and the rest are Off. A default GPU that can't encode
    // the codec (or none known) gives way to the first GPU that can.
    function firstTimeLanes() {
        const codec = selectedCodec();
        const gpus = laneDevices.filter((device) => device.kind !== 'cpu' && device.id !== 'cpu');
        const able = (id) => laneDevices.some((device) => device.id === id && deviceEncoder(device, codec) !== null);
        const preferred = defaultFor(codec);
        const first = preferred && able(preferred) ? preferred
            : gpus.find((device) => deviceEncoder(device, codec) !== null)?.id ?? preferred ?? gpus[0].id;
        for (const device of laneDevices) laneCounts.set(device.id, device.id === first ? storedConcurrency() ?? DEFAULT_CONCURRENCY : 0);
    }

    function storedLanes() {
        try {
            const parsed = JSON.parse(storage?.getItem?.(LANES_STORAGE_KEY) || 'null');
            if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return null;
            const counts = new Map();
            for (const [id, count] of Object.entries(parsed)) {
                if (Number.isSafeInteger(count) && count >= 0 && count <= MAX_CONCURRENCY) counts.set(id, count);
            }
            return counts;
        } catch (_) { return null; }
    }

    // A device's remembered number (one saved for the whole node is its
    // default device's); undefined: none
    function storedFor(stored, device) {
        if (stored?.has(device.id)) return stored.get(device.id);
        return isNodeDeviceLane(device) && device.isDefault === true ? stored?.get(nodeKeyOfLane(device.id)) : undefined;
    }

    function rememberLanes() {
        lanesUntouched = false;
        try {
            // (a whole-node number saved before goes: its default device's row has it now)
            const kept = Object.fromEntries([...(storedLanes() || [])].filter(([id]) => {
                const row = nodeKeyOfLane(id) === id ? rowIdOf(id) : null;
                return !row || row === id;
            }));
            storage?.setItem?.(LANES_STORAGE_KEY, JSON.stringify({ ...kept, ...Object.fromEntries(laneCounts) }));
        } catch (_) { /* preference only */ }
    }

    function encoderSummary(device) {
        if (device.kind === 'cpu') return message('laneCpuHint', "Uses the server's CPU cores; slower than a GPU");
        // a GPU or the CPU of a node, in its node's group
        if (isNodeDeviceLane(device) && device.deviceId === 'cpu') {
            return message('laneNodeCpuHint', "Uses {node}'s CPU cores; slower than a GPU", { node: device.nodeName || '' });
        }
        if (isNodeDeviceLane(device)) {
            return Object.keys(CODEC_LABELS).map((codec) => [codec, deviceEncoder(device, codec)])
                .filter(([, encoder]) => typeof encoder === 'string' && encoder)
                .map(([codec, encoder]) => `${CODEC_LABELS[codec]}: ${encoder}`).join(' · ');
        }
        if (device.kind === 'node') {
            const encoders = Object.keys(CODEC_LABELS).map((codec) => [codec, deviceEncoder(device, codec)])
                .filter(([, encoder]) => typeof encoder === 'string' && encoder)
                .map(([codec, encoder]) => `${CODEC_LABELS[codec]}: ${encoder}`).join(' · ');
            return message('laneNodeHint', 'Another server (Nodes), clips sent over HTTPS · {encoders}', { encoders });
        }
        return Object.keys(CODEC_LABELS).map((codec) => [codec, deviceEncoder(device, codec)])
            .filter(([, encoder]) => typeof encoder === 'string' && encoder)
            .map(([codec, encoder]) => `${CODEC_LABELS[codec]}: ${encoder}`).join(' · ');
    }

    function renderLanes() {
        updateCpuLimitNote();
        if (!lanesMode()) return;
        const codec = laneCodec();
        const total = lanesSum(activeLanes());
        for (const device of laneDevices) {
            const parts = laneRows.get(device.id);
            if (!parts) continue;
            const supported = laneSupported(device);
            const count = laneCount(device);
            setText(parts.output, count === 0 ? message('laneOff', 'Off') : String(count));
            setText(parts.note, device.kind === 'node' && device.online === false
                ? message('laneNodeOffline', 'Offline: check it under Nodes')
                : supported ? encoderSummary(device)
                    : message('laneCantEncode', "Can't encode {codec}", { codec: CODEC_LABELS[codec] || codec }));
            parts.row.classList?.toggle('is-off', count === 0);
            parts.row.classList?.toggle('is-unsupported', !supported);
            // the total never drops to nothing or goes past the limit
            setDisabled(parts.minus, !supported || count === 0 || total <= 1);
            setDisabled(parts.plus, !supported || count >= MAX_CONCURRENCY || total >= MAX_CONCURRENCY);
        }
        // each node: online or not, and its clips at once on all of its devices
        for (const parts of laneGroups.values()) {
            const count = parts.devices.reduce((sum, device) => sum + laneCount(device), 0);
            const online = parts.devices.some((device) => device.online !== false);
            setText(parts.total, count === 0 ? message('laneOff', 'Off') : String(count));
            setText(parts.status, online
                ? message('laneNodeOnline', 'Online · {count} at once · {devices}', {
                    count,
                    devices: message(parts.devices.length === 1 ? 'laneNodeDevice' : 'laneNodeDevices', parts.devices.length === 1 ? '1 device' : '{count} devices', { count: parts.devices.length })
                })
                : message('laneNodeOffline', 'Offline: check it under Nodes'));
            parts.group.classList?.toggle('is-off', count === 0);
            parts.group.classList?.toggle('is-offline', !online);
        }
        setText(elements.lanesTotal, total > 0
            ? message('lanesTotal', '{count} at once in total. Each GPU takes its next clip when it is free, so a faster one converts more of them.', { count: total })
            : message('lanesNone', 'Nothing is set to convert: turn on a GPU or the CPU.'));
    }

    function nodeGroupsOpen() {
        try {
            const parsed = JSON.parse(storage?.getItem?.(NODE_GROUPS_STORAGE_KEY) || 'null');
            return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : {};
        } catch (_) { return {}; }
    }

    function setGroupOpen(key, open) {
        const parts = laneGroups.get(key);
        if (!parts) return;
        parts.head.setAttribute('aria-expanded', open ? 'true' : 'false');
        setHidden(parts.body, !open);
        parts.group.classList?.toggle('is-open', open);
        try {
            const next = { ...nodeGroupsOpen() };
            if (open) next[key] = true;
            else delete next[key];
            storage?.setItem?.(NODE_GROUPS_STORAGE_KEY, JSON.stringify(next));
        } catch (_) { /* preference only */ }
    }

    // One node as a group: a header (its name, online or not, its clips at
    // once in all) that opens and closes it, and a row per GPU and its CPU.
    function buildNodeGroup(doc, key, devices) {
        const first = devices[0];
        const nodeName = first.nodeName || key;
        const open = nodeGroupsOpen()[key] === true;
        const group = doc.createElement('div');
        group.className = open ? 'converter-lane-group is-open' : 'converter-lane-group';
        group.setAttribute('data-node', key);
        const bodyId = `converterNode-${key.replace(/[^A-Za-z0-9_-]/g, '-')}`;
        const head = doc.createElement('button');
        head.type = 'button';
        head.className = 'converter-lane-group-head';
        head.setAttribute('aria-expanded', open ? 'true' : 'false');
        head.setAttribute('aria-controls', bodyId);
        const name = doc.createElement('span');
        name.className = 'converter-lane-name';
        const title = doc.createElement('strong');
        title.textContent = nodeName;
        title.title = nodeName;
        const status = doc.createElement('small');
        name.append(title, status);
        const total = doc.createElement('span');
        total.className = 'converter-lane-group-total';
        const chevron = doc.createElement('span');
        chevron.className = 'converter-lane-group-chevron';
        chevron.setAttribute('aria-hidden', 'true');
        head.append(name, total, chevron);
        head.addEventListener('click', () => setGroupOpen(key, head.getAttribute('aria-expanded') !== 'true'));
        const body = doc.createElement('div');
        body.className = 'converter-lane-group-body';
        body.id = bodyId;
        body.setAttribute('role', 'group');
        body.setAttribute('aria-label', message('laneNodeGroupLabel', '{node}: GPUs and CPU', { node: nodeName }));
        body.hidden = !open;
        // (each named by its own GPU: the node's name is on the header)
        const prefix = `${nodeName} · `;
        body.append(...devices.map((device) => laneRow(doc, device, device.label.startsWith(prefix) ? device.label.slice(prefix.length) : device.deviceName || device.label)));
        group.append(head, body);
        laneGroups.set(key, { group, head, body, status, total, devices });
        return group;
    }

    function buildLanes() {
        const doc = elements.lanes.ownerDocument || globalThis.document;
        laneRows.clear();
        laneGroups.clear();
        // this server's GPUs, nodes that list no devices and the CPU as rows;
        // then each node that lists its GPUs as a group
        const rows = laneDevices.filter((device) => !isNodeDeviceLane(device)).map((device) => laneRow(doc, device, device.label));
        const nodes = new Map();
        for (const device of laneDevices.filter(isNodeDeviceLane)) {
            const key = nodeKeyOfLane(device.id);
            if (!nodes.has(key)) nodes.set(key, []);
            nodes.get(key).push(device);
        }
        const groups = [...nodes].map(([key, devices]) => buildNodeGroup(doc, key, devices));
        elements.lanes.replaceChildren(...rows, ...groups, ...(elements.lanesTotal ? [elements.lanesTotal] : []));
    }

    // A row: the device's name (shown) and its − n + stepper.
    function laneRow(doc, device, shown) {
        const row = doc.createElement('div');
        row.className = 'converter-lane';
        row.setAttribute('data-device', device.id);
        const name = doc.createElement('span');
        name.className = 'converter-lane-name';
        const title = doc.createElement('strong');
        title.textContent = shown;
        title.title = device.label;
        const note = doc.createElement('small');
        name.append(title, note);
        const stepper = doc.createElement('div');
        stepper.className = 'converter-stepper';
        stepper.setAttribute('role', 'group');
        stepper.setAttribute('aria-label', message('laneStepperLabel', '{device}: conversions at once', { device: device.label }));
        const step = (delta, text, label) => {
            const button = doc.createElement('button');
            button.type = 'button';
            button.setAttribute('data-step', String(delta));
            button.setAttribute('aria-label', label);
            button.textContent = text;
            button.addEventListener('click', () => stepLane(device.id, delta));
            return button;
        };
        const minus = step(-1, '−', message('laneFewer', 'Fewer'));
        const output = doc.createElement('output');
        const plus = step(1, '+', message('laneMore', 'More'));
        stepper.append(minus, output, plus);
        row.append(name, stepper);
        laneRows.set(device.id, { row, output, minus, plus, note });
        return row;
    }

    function stepLane(id, delta) {
        const device = laneDevices?.find((entry) => entry.id === id);
        if (!device || !laneSupported(device)) return;
        const current = laneCount(device);
        const total = lanesSum(activeLanes());
        const next = Math.min(MAX_CONCURRENCY, Math.max(0, current + delta));
        if (next === current || (delta > 0 && total >= MAX_CONCURRENCY) || (delta < 0 && total <= 1)) return;
        laneCounts.set(id, next);
        lastStepAt = Date.now();
        rememberLanes();
        renderLanes();
        liveLanes();
    }

    // A row just stepped keeps its number for a moment (the next clicks may
    // follow); after that the rows show the job again, even with the button
    // still focused: a click leaves the focus on it, and the rows then went
    // on showing Off while the job used the node.
    let lastStepAt = 0;
    const STEP_HOLD_MS = 3_000;
    function stepperFocused() {
        if (Date.now() - lastStepAt > STEP_HOLD_MS) return false;
        const active = elements.lanes?.ownerDocument?.activeElement;
        return Boolean(active) && [...laneRows.values()].some((parts) => parts.minus === active || parts.plus === active);
    }

    // Rows follow the job (its lanes, or its number on the default GPU), only
    // when that changes and not while the owner is changing them.
    function syncLanes(config, { force = false } = {}) {
        // (a Smallest (CPU only) job has no lanes: its number is no GPU's row)
        if (!rowsShown() || config?.profileId === 'smallest') return;
        const lanes = lanesOfConfig(config);
        if (!lanes) return;
        const key = lanesKey(lanes);
        if (!force && (key === syncedLanes || requestedLanes !== null || requestedConcurrency !== null || stepperFocused())) return;
        syncedLanes = key;
        lanesUntouched = false;
        // (a job that ended before the owner set the node's number has the old one)
        const ended = config === snapshot?.config && !jobActive();
        const kept = ended ? storedLanes() : null;
        let newer = false;
        for (const device of laneDevices) {
            let count = lanes.find((lane) => lane.device === device.id)?.concurrency ?? 0;
            if (ended && device.atOnce?.at > snapshot.updatedAt) {
                newer = true;
                // (the remembered row wins, also when it is Off)
                count = storedFor(kept, device) ?? (count > 0 ? device.atOnce.count : 0);
            }
            laneCounts.set(device.id, count);
        }
        // (that job used only a node that is Off now: every row as remembered)
        if (newer && kept && !laneDevices.some((device) => laneCounts.get(device.id) > 0)) {
            for (const device of laneDevices) laneCounts.set(device.id, storedFor(kept, device) ?? 0);
        }
        renderLanes();
    }

    function lanesNotice(lanes) {
        const parts = lanes.map((lane) => message('lanesLiveEntry', '{count} on {device}', { count: lane.concurrency, device: laneLabel(lane.device) }));
        return message('lanesLive', 'Now {lanes}. Clips already converting finish first.', { lanes: joinList(parts, message('lanesAnd', 'and')) });
    }

    // During a run, the rows apply to the running job right away, like the
    // single number (see liveConcurrency). A job without lanes that still
    // only uses the default GPU keeps getting a plain number.
    function liveLanes() {
        if (!snapshot?.id || !ACTIVE_STATES.has(snapshot.state) || !rowsShown()) return;
        const lanes = activeLanes();
        const total = lanesSum(lanes);
        if (total === 0 || total > MAX_CONCURRENCY) return;
        const key = lanesKey(lanes);
        if (key === (requestedLanes ?? lanesKey(lanesOfConfig(snapshot.config) || []))) return;
        requestedLanes = key;
        const jobId = snapshot.id;
        liveChain = liveChain.then(async () => {
            try {
                // decided now, after the changes before it have landed
                const jobLanes = snapshot?.id === jobId && validLanes(snapshot.config?.lanes).length > 0;
                const plain = !jobLanes && lanes.length === 1 && lanes[0].device === defaultFor(snapshot?.config?.codec);
                let next;
                if (plain && typeof api.setConverterConcurrency === 'function') next = unwrap(await api.setConverterConcurrency(jobId, total));
                else if (typeof api.setConverterLanes === 'function') next = unwrap(await api.setConverterLanes(jobId, lanes));
                else return;
                if (next) applySnapshot(next, next.revision);
                if (requestedLanes === key) notify(lanesNotice(lanes));
            } catch (error) {
                notify(describeError(error), { type: 'error' });
                if (requestedLanes === key && snapshot?.config) syncLanes(snapshot.config, { force: true });
            } finally {
                if (requestedLanes === key) requestedLanes = null;
            }
        });
    }

    // settings loaded before the devices were known: their rows are filled then, and sent till then
    let lanesToCome = null;
    let devicesAsked = false;
    const pendingLanes = () => lanesToCome?.sourceRoot === currentSource() ? lanesToCome : null;

    // Asked at start, without holding up the page: with two or more GPUs the
    // rows replace the single number. Asked again (`again`) when the page is
    // shown, as a node paired, renamed or removed meanwhile changes the rows;
    // 'reload' when the page has to switch between rows and the number.
    async function loadDevices({ again = false } = {}) {
        if (typeof api.getConverterDevices !== 'function' || !elements.lanes) return undefined;
        let answer;
        try {
            answer = unwrap(await api.getConverterDevices());
        } catch (_) { return undefined; }
        devicesAnswer = answer && typeof answer === 'object' ? answer : null;
        updateCpuLimitNote();
        const listed = (Array.isArray(answer?.devices) ? answer.devices : [])
            .filter((device) => device && typeof device.id === 'string' && device.id)
            .map((device) => ({ ...device, name: typeof device.name === 'string' && device.name.trim() ? device.name.trim() : device.id }));
        const gpus = listed.filter((device) => device.kind !== 'cpu' && device.id !== 'cpu');
        // two GPUs, or another server paired under Nodes
        if (gpus.length < 2 && !gpus.some((device) => device.kind === 'node')) return again && lanesMode() ? 'reload' : undefined;
        if (again && !lanesMode()) return 'reload';
        // the CPU row is always there, last
        const cpu = listed.find((device) => device.id === 'cpu') || { id: 'cpu', kind: 'cpu', name: 'CPU (software encoder)', encoders: {} };
        const devices = [...gpus, cpu];
        const labels = deviceLabels(devices);
        laneDevices = devices.map((device, index) => ({ ...device, label: labels[index] }));
        const known = (id) => (laneDevices.some((device) => device.id === id) ? id : null);
        defaultDevice = known(answer.defaultDevice);
        defaultDevices = answer.defaultDevices && typeof answer.defaultDevices === 'object'
            ? Object.fromEntries(Object.keys(CODEC_LABELS).map((codec) => [codec, known(answer.defaultDevices[codec])]))
            : null;
        // A refresh rebuilds the controls. Keep the numbers already loaded or edited
        // by device id, except for a new "Use N at once" choice on that node.
        const keepRows = again && !lanesUntouched && (!jobActive() || requestedLanes !== null);
        const stored = storedLanes();
        const set = withNodeCounts('studio', stored && Object.fromEntries(stored), laneDevices, { storage });
        if (set) {
            try { storage?.setItem?.(LANES_STORAGE_KEY, JSON.stringify(set)); } catch (_) { /* preference only */ }
        }
        const saved = set ? new Map(Object.entries(set)) : stored;
        const remembered = keepRows || laneDevices.some((device) => storedFor(saved, device) !== undefined);
        if (!remembered) firstTimeLanes();
        else for (const device of laneDevices) {
            const count = storedFor(saved, device);
            if (!keepRows || count !== storedFor(stored, device)) laneCounts.set(device.id, count ?? 0);
        }
        lanesUntouched = !remembered;
        buildLanes();
        updateRowsShown();
        if (elements.benchmarkIntro) {
            elements.benchmarkIntro.setAttribute?.('data-i18n', 'ui.converter.benchmarkIntroLanes');
            setText(elements.benchmarkIntro, message('benchmarkIntroLanes', BENCHMARK_INTRO_LANES));
        }
        renderLanes();
        // Only an active job can supersede the form on refresh, once live edits land.
        if (jobActive() && !keepRows) syncLanes(snapshot.config, { force: again });
        else if (!again) {
            const loaded = pendingLanes() || snapshot?.config;
            if (loaded && loaded.sourceRoot === currentSource()) syncLanes(loaded);
        }
        return undefined;
    }

    function message(key, fallback, params) {
        const fullKey = `ui.converter.${key}`;
        const value = params === undefined ? translate(fullKey) : translate(fullKey, params);
        if (value && value !== fullKey) return value;
        return String(fallback).replace(/\{(\w+)\}/g, (match, name) => params?.[name] ?? match);
    }

    // a code in plain words (the bare code when it has none)
    const words = (code) => codeWords(code, message) || String(code);

    function setChecked(optionsList, dataKey, value) {
        for (const entry of optionsList) entry.checked = entry.dataset?.[dataKey] === value;
    }

    let syncedConcurrency = null;

    // The setup shows the job found when the page opens (the last job's
    // settings) once; after that a running job's updates only follow its
    // live controls (clips at once, devices), so the owner can set up another
    // vehicle, or its automatic conversion, while it runs.
    let settingsShown = false;

    function syncConfig(config, { settings = true } = {}) {
        if (!config) return;
        if (settings) syncSettings(config);
        // Only when the job's number changes: snapshots come with every clip,
        // and rewriting the control wiped a number being typed into it.
        const concurrency = normalizeConcurrency(config.concurrency);
        const typing = [elements.concurrency, elements.concurrencyCustom]
            .some((control) => control && control.ownerDocument?.activeElement === control);
        if (concurrency !== null && concurrency !== syncedConcurrency && !typing) {
            syncedConcurrency = concurrency;
            setConcurrency(concurrency);
        }
        syncLanes(config);
        // (a job that started or ended can switch between the rows and the number)
        updateRowsShown();
        // (the codec may have changed: which rows can encode it)
        renderLanes();
        updateOutputMode();
    }

    function syncSettings(config) {
        if (elements.sourcePath && currentSource() !== (config.sourceRoot || '')) {
            elements.sourcePath.value = config.sourceRoot || '';
            renderAuto();
        }
        if (elements.destinationPath) elements.destinationPath.value = config.destinationRoot || '';
        setChecked(elements.codecOptions, 'converterCodec', config.codec);
        setChecked(elements.profileOptions, 'converterProfile', config.profileId);
        if (elements.profileSelect && config.profileId) elements.profileSelect.value = config.profileId;
        if (elements.customBitrate && Number.isSafeInteger(config.bitrateKbps)) {
            elements.customBitrate.value = String(config.bitrateKbps / 1000);
        }
        if (elements.qualityLevel && ['high', 'balanced', 'small'].includes(config.qualityLevel)) {
            elements.qualityLevel.value = config.qualityLevel;
        }
        for (const select of elements.verifyOptions) {
            select.value = verifyFor(config, select.dataset.converterVerify) === 'quick' ? 'quick' : 'full';
        }
        if (elements.keepOffTarget) elements.keepOffTarget.checked = config.keepOffTarget === true;
        if (elements.keepLarger) elements.keepLarger.checked = config.keepLarger === true;
        updateCustomBitrateVisibility();
        setChecked(elements.outputOptions, 'converterOutput', config.outputMode);
        const included = new Set(config.includedGroups || []);
        for (const entry of elements.groupOptions) entry.checked = included.has(entry.dataset?.converterGroup);
        groupOrder = Array.isArray(config.groupOrder) && config.groupOrder.length === GROUPS.length
            ? [...config.groupOrder]
            : [...DEFAULT_GROUP_ORDER];
        if (elements.replacementConfirmation) elements.replacementConfirmation.checked = config.replacementConfirmed === true;
        updateVerifyOptions();
    }

    // The note under Start while another conversion runs
    function renderStartBusy(active) {
        const button = elements.startButton;
        const documentRef = button?.ownerDocument;
        if (!button || typeof documentRef?.createElement !== 'function') return;
        let note = documentRef.getElementById?.('converterStartBusy');
        if (!note && active) {
            note = documentRef.createElement('p');
            note.id = 'converterStartBusy';
            note.className = 'converter-hint converter-start-busy';
            note.setAttribute?.('role', 'status');
            const actions = button.closest?.('.converter-actions') || button.parentNode;
            actions?.before?.(note);
        }
        if (!note) return;
        note.hidden = !active;
        if (active) {
            const source = snapshot?.config?.sourceRoot;
            note.textContent = source
                ? message('startBusyFor', 'A conversion is running ({vehicle}). Start this one when it finishes, or turn on Automatic conversion for this vehicle.', { vehicle: sourceLabel(source) })
                : message('startBusy', 'A conversion is running. Start this one when it finishes, or turn on Automatic conversion for this vehicle.');
        }
    }

    function renderGroupOrder(disabled = false) {
        for (const item of elements.orderRows || []) {
            const index = groupOrder.indexOf(item.group);
            if (item.row?.style) item.row.style.order = String(index);
            setText(item.rank, String(index + 1));
            setDisabled(item.up, disabled || index <= 0);
            setDisabled(item.down, disabled || index < 0 || index >= groupOrder.length - 1);
        }
    }

    function moveGroup(group, direction) {
        const index = groupOrder.indexOf(group);
        const nextIndex = direction === 'up' ? index - 1 : index + 1;
        if (index < 0 || nextIndex < 0 || nextIndex >= groupOrder.length) return;
        [groupOrder[index], groupOrder[nextIndex]] = [groupOrder[nextIndex], groupOrder[index]];
        renderGroupOrder(false);
    }

    function updateCapabilities(next) {
        capabilities = next || capabilities;
        const replacementAvailable = capabilities.replacement === 'available';
        setDisabled(elements.replaceInput, !replacementAvailable);
        if (elements.replaceOption) {
            elements.replaceOption.setAttribute?.('aria-disabled', replacementAvailable ? 'false' : 'true');
            elements.replaceOption.classList?.toggle('is-unavailable', !replacementAvailable);
        }
        setText(elements.replaceCapability, replacementAvailable
            ? message('capabilityReplaceAvailable', 'Available on this filesystem')
            : message('capabilityReplaceUnavailable', 'Replace originals is not available on this system. Originals remain protected.'));
        if (!replacementAvailable && selected(elements.outputOptions, 'converterOutput', 'separate') === 'replace') {
            setChecked(elements.outputOptions, 'converterOutput', 'separate');
        }
        updateOutputMode();
    }

    function updateOutputMode() {
        const mode = selected(elements.outputOptions, 'converterOutput', 'separate');
        const replacing = mode === 'replace' && capabilities.replacement === 'available';
        setHidden(elements.replacementConfirmationRow, !replacing);
        setDisabled(elements.destinationPath, replacing);
        setDisabled(elements.destinationButton, replacing);
        updateVerifyOptions();
        const sourceRoot = elements.sourcePath?.value?.trim() || message('sourcePlaceholder', 'the selected source folder');
        setText(elements.replacementWarning, message(
            'replacementWarning',
            'Source {sourceRoot}: each original is backed up before replacement. If replacement fails, the backup is restored so you can roll back safely.',
            { sourceRoot }
        ));
    }

    function renderPipeline() {
        const current = phaseFor(snapshot);
        const activeIndex = PIPELINE_ORDER.indexOf(current);
        if (elements.pipeline) elements.pipeline.dataset.currentPhase = current || 'idle';
        for (const stage of elements.pipelineStages) {
            const index = PIPELINE_ORDER.indexOf(stage.dataset?.phase);
            const complete = current === 'complete' || (activeIndex >= 0 && index < activeIndex);
            stage.classList?.toggle('is-active', index === activeIndex);
            stage.classList?.toggle('is-complete', complete);
            stage.setAttribute?.('aria-current', index === activeIndex ? 'step' : 'false');
        }
    }

    function renderSummary(stateCount) {
        const summary = snapshot?.summary;
        setHidden(elements.summary, !summary);
        if (!summary) return;
        setText(elements.summaryRetention, snapshot?.config?.outputMode === 'separate'
            ? message('summarySeparateRetention', 'Video size reduction is not physical storage reclaimed. Originals are retained in separate mode.')
            : message('summaryRetention', 'Video size reduction is not physical storage reclaimed. Retained cleanup artifacts still consume space.'));
        const percent = summary.sourceVideoBytes > 0 ? Math.round((summary.savedBytes / summary.sourceVideoBytes) * 100) : 0;
        setText(elements.summaryFiles, summary.files);
        setText(elements.summarySkipped, stateCount('skipped'));
        setText(elements.summaryFailed, stateCount('failed'));
        setText(elements.summarySource, renderBytes(summary.sourceVideoBytes));
        setText(elements.summaryOutput, renderBytes(summary.outputVideoBytes));
        setText(elements.summarySaved, renderBytes(summary.savedBytes));
        setText(elements.summaryPercent, `${percent}%`);
        setText(elements.summaryAssets, renderBytes(summary.copiedAssetBytes));
        setText(elements.summaryElapsed, formatDuration(workingMs(snapshot, now())));
        renderRows(elements.summaryGroups, GROUPS.map((group) => {
            const counters = summary.groups?.[group] || { files: 0, savedBytes: 0 };
            return [group, message('summaryGroup', '{count} files · {bytes} video size reduction', {
                count: counters.files,
                bytes: renderBytes(counters.savedBytes)
            })];
        }));
    }

    function render() {
        updateCpuLimitNote();
        const items = Array.isArray(snapshot?.items) ? snapshot.items : [];
        const counters = snapshot?.counters || {};
        const activeItem = items.find((item) => item.id === snapshot?.activeItemId)
            || items.find((item) => item.state === 'processing');
        const failedItems = items.filter((item) => item.state === 'failed' && !legacyUnfinished(item));
        const old = (snapshot?.itemFailureCounts || items).reduce((n, item) =>
            n + (legacyUnfinished(item) ? item.count ?? 1 : 0), 0);
        const cleanupItems = items.filter((item) => String(item.resultCode || '').includes('cleanup-pending'));
        const stateCount = (state) => {
            const count = snapshot?.itemStateCounts?.[state] ?? items.filter((item) => item.state === state).length;
            if (state === 'failed') return Math.max(0, count - old);
            return state === 'skipped' ? count + old : count;
        };
        const cleanupPendingCount = snapshot?.cleanupPendingCount ?? cleanupItems.length;
        const progress = snapshot?.progress;
        const active = ACTIVE_STATES.has(snapshot?.state);
        const paused = snapshot?.state === 'paused';

        const statusLabel = STATUS_LABELS[snapshot?.state];
        setHidden(elements.jobVerification, !snapshot?.config);
        setText(elements.jobVerification, snapshot?.config ? verificationText(snapshot.config) : '');
        setText(elements.status, snapshot
            ? statusLabel ? message(...statusLabel) : message('statusReady', 'Converter ready')
            : message('ready', 'Ready to configure'));
        renderPausedLine();
        // clips sent ahead to a node wait there: counted apart, not as converting
        const live = active && snapshot?.id && nodeWaiting.jobId === snapshot.id ? nodeWaiting : null;
        const waitingOnNode = live ? live.count : 0;
        const inFlight = snapshot?.itemStateCounts?.active ?? items.filter((item) => item.state === 'processing').length;
        // "Converting" is the clips encoding right now (here, or started on a
        // node); the rest under way are listed under it: waiting on a node, or
        // being read, sent, checked or saved
        const converting = Number.isSafeInteger(live?.encoding) ? Math.min(live.encoding, inFlight) : Math.max(0, inFlight - waitingOnNode);
        const elsewhere = Number.isSafeInteger(live?.encoding) ? Math.max(0, inFlight - converting - waitingOnNode) : 0;
        const withNode = validLanes(snapshot?.config?.lanes).some((lane) => String(lane.device).startsWith('node:'));
        setText(elements.currentFile, active && converting > 1
            ? message('convertingFiles', 'Converting {count} files at once', { count: converting })
            : activeItem?.relativePath || message('noFileActive', 'No file active'));
        if (elements.nodeWaiting) {
            const parts = [
                ...(waitingOnNode > 0 ? [message('waitingOnNode', '{count} waiting on a node', { count: waitingOnNode })] : []),
                ...(elsewhere > 0 ? [withNode
                    ? message('otherUnderWayNode', '{count} more being read, sent, checked or saved', { count: elsewhere })
                    : message('otherUnderWay', '{count} more being read, checked or saved', { count: elsewhere })] : [])
            ];
            setText(elements.nodeWaiting, parts.join(' · '));
            elements.nodeWaiting.hidden = parts.length === 0;
        }
        setText(elements.currentProgress, progress?.outTimeUs !== undefined
            ? message('progressEncoded', '{duration} encoded', { duration: formatDuration(progress.outTimeUs / 1000) })
            : activeItem ? message('progressWorking', 'Working on current file') : '');
        elements.currentProgressFill?.classList?.toggle('is-live', Boolean(activeItem && active));
        setText(elements.elapsed, snapshot ? formatDuration(workingMs(snapshot, now())) : '00:00');
        // Until the scan reaches the end of the folder, Discovered is a running
        // total and the time remaining a minimum; say so instead of looking
        // final.
        const scanning = active && snapshot?.discoveryComplete === false;
        const discoveredCount = snapshot?.itemCount ?? items.length;
        setText(elements.countDiscovered, scanning ? `${discoveredCount}+` : discoveredCount);
        setHidden(elements.scanNotice, !scanning);
        setText(elements.countCompleted, stateCount('completed'));
        setText(elements.countSkipped, stateCount('skipped'));
        setText(elements.countFailed, stateCount('failed'));
        setText(elements.countWaiting, stateCount('queued'));
        setText(elements.processedBytes, renderBytes(counters.sourceVideoBytes || 0));
        // Speed and time remaining count converted (or failed) clips only:
        // already-converted clips are skipped in bursts while the scan runs,
        // and counting them made the speed jump and the time remaining shrink.
        const finished = stateCount('completed') + stateCount('failed');
        const remaining = stateCount('queued') + converting;
        // A pause starts the recent-speed window over (paused time is not speed).
        if (PAUSED_STATES.has(snapshot?.state)) speedSamples = [];
        let pace = active && !paused ? throughput(finished, remaining) : { perMinute: null, remainingMs: null };
        // A finished run keeps showing its overall average speed (working
        // time only, so pauses do not drag it down).
        if (!active && snapshot?.state === 'completed' && finished > 0) {
            const minutes = workingMs(snapshot, now()) / 60000;
            if (minutes > 0) pace = { perMinute: finished / minutes, remainingMs: null };
        }
        setText(elements.speed, pace.perMinute === null ? '—'
            : message('speedValue', '{rate} files/min', { rate: pace.perMinute.toFixed(pace.perMinute < 10 ? 1 : 0) }));
        // Full snapshots carry no progress; keep the last reading briefly.
        const fps = lastFps && Date.now() - lastFps.at < 5_000 ? lastFps.value : null;
        setText(elements.fps, active && !paused && Number.isFinite(fps) && fps > 0
            ? message('fpsValue', '{fps} fps', { fps: fps >= 100 ? Math.round(fps) : fps.toFixed(1) }) : '—');
        setText(elements.eta, pace.remainingMs === null || snapshot?.discoveryComplete === false && remaining === 0 ? '—'
            : scanning ? message('etaAtLeast', 'at least {time}', { time: formatRemaining(pace.remainingMs) })
                : formatRemaining(pace.remainingMs));
        renderTimings();
        setHidden(elements.reconnectBanner, snapshot?.state !== 'paused_network');
        setHidden(elements.cleanupBanner, cleanupPendingCount === 0);
        if (cleanupPendingCount) {
            setText(elements.cleanupBanner, message('cleanupPending', '{count} {file} with cleanup pending. Retained artifacts still consume space; hardlinks share disk allocation.', {
                count: cleanupPendingCount,
                file: message(cleanupPendingCount === 1 ? 'cleanupFileSingular' : 'cleanupFilePlural', cleanupPendingCount === 1 ? 'file' : 'files')
            }));
        }
        renderBackupCleanup(elements.backupCleanup, snapshot?.backupCleanup, message);
        renderRows(elements.errorRows, failedItems.map((item) => [item.relativePath || item.id, words(item.failure?.code || 'operation-failed'), refusalWhy(item, message)]));
        setHidden(elements.errorRows, failedItems.length === 0);
        // Kept originals belong with the other retained clips, outside the
        // failure list and its Retry failed action.
        const keptRows = [];
        for (const [code, words] of Object.entries(KEPT_FILE_REASONS)) {
            const unfinished = code === 'source-unfinished-file';
            const shown = items.filter(item => item.resultCode === code || (unfinished && legacyUnfinished(item)));
            const why = { plain: message(...words) };
            for (const item of shown) keptRows.push([item.relativePath || item.id, message('keptAsRecorded', 'Kept as recorded'), why]);
            const hidden = (snapshot?.itemKeptCounts?.[code] || 0) + (unfinished ? old : 0) - shown.length;
            if (hidden > 0) keptRows.push([message('moreKept', '{count} more kept as recorded', { count: hidden }), null, why]);
        }
        const offTargetItems = items.filter((item) => item.state === 'completed' && item.offTarget);
        for (const item of offTargetItems) keptRows.push([item.relativePath || item.id,
            message('itemOffTarget', 'kept: {saved}% smaller (target {target}%)', { saved: item.offTarget.savedPercent, target: item.offTarget.targetPercent })]);
        renderRows(elements.offTargetRows, keptRows);
        setHidden(elements.offTargetRows, keptRows.length === 0);
        // Only Start waits for a running job: the setup stays open for the
        // next one (another vehicle, or its automatic conversion)
        setDisabled(elements.startButton, active);
        renderSaveVehicle();
        renderStartBusy(active);
        // Parallel conversions stays open during a run: changing it applies
        // to the running job (see liveConcurrency)
        setDisabled(elements.concurrency, false);
        setDisabled(elements.concurrencyCustom, false);
        setDisabled(elements.benchmarkButton, active);
        setDisabled(elements.profileSelect, false);
        setDisabled(elements.customBitrate, false);
        setDisabled(elements.pauseButton, !active || paused || snapshot?.state === 'paused_network');
        setDisabled(elements.resumeButton, !paused);
        setDisabled(elements.cancelButton, !active);
        setDisabled(elements.retryButton, stateCount('failed') === 0 || !['completed', 'failed'].includes(snapshot?.state));
        renderGroupOrder(false);
        renderPipeline();
        renderSummary(stateCount);
        renderAutoStatus();
    }

    // Since when and why the job is paused, in the words every interface has
    // (web/autoStatus.js, handed in by encoder.js: { line, fresh, h24 }).
    let pauseWords = null;
    function renderPausedLine() {
        const line = pauseWords?.line(snapshot) || '';
        setText(elements.pausedLine, line);
        setHidden(elements.pausedLine, !line);
    }

    let lastFps = null;
    // clips waiting in a node's queue: sent with live progress only, kept
    // across the job's full updates (which carry no progress) until it changes
    let nodeWaiting = { jobId: null, count: 0, encoding: null };
    let benchmarkRunning = false;
    let benchmarkBest = null;

    function encoderLabel(entry) {
        return entry?.codec ? `${entry.codec} (${entry.hardware ? 'GPU' : 'CPU'})` : '—';
    }

    function benchmarkErrorText(error) {
        const code = error?.code || 'OPERATION_FAILED';
        if (code === 'JOB_ACTIVE') return message('benchmarkJobActive', 'Finish or cancel the current conversion before benchmarking.');
        if (code === 'CANCELLED') return message('benchmarkCancelled', 'Benchmark cancelled.');
        if (code === 'BENCHMARK_ACTIVE') return message('benchmarkBusy', 'A benchmark is already running.');
        if (code === 'BENCHMARK_SOURCE_REQUIRED') return message('benchmarkSourceRequired', 'No original (H.264) Tesla clips were found in the source folder, and the benchmark needs some: every clip there may already be converted. Choose a folder that still has originals.');
        return message('benchmarkFailed', 'Benchmark failed: {code}', { code: words(code) });
    }

    const formatRate = (value) => String(value >= 100 ? Math.round(value) : value);
    // the benchmark reports files per Wh; per kWh reads like the rest of the app
    const filesPerKwh = (perWh) => (Number.isFinite(perWh) && perWh > 0 ? String(Math.round(perWh * 1000)) : '—');

    const verifyLabel = (mode) => ({
        off: message('verifyLabelOff', 'Off'), quick: message('verifyLabelQuick', 'Quick'), full: message('verifyLabelFull', 'Full')
    })[mode] || mode;

    // Quick / Full at each codec's recommended setting, into target's
    // verification table (the dialog's own, or a GPU's section).
    function renderVerifyComparison(target, runs, doc, cell) {
        const compared = runs.filter((run) => Array.isArray(run.verifyComparison) && run.verifyComparison.length);
        if (target.verifyHead) {
            const head = doc.createElement('tr');
            head.append(cell('th', message('verification', 'Verification')),
                ...COMPARED_VERIFY_MODES.map((mode) => cell('th', verifyLabel(mode))));
            target.verifyHead.replaceChildren(head);
        }
        const rows = compared.map((run) => {
            const row = doc.createElement('tr');
            row.append(cell('td', message('benchmarkVerifyTitle', '{codec} · {count} at once',
                { codec: CODEC_LABELS[run.codec] || run.codec, count: run.best?.level ?? '—' })));
            for (const mode of COMPARED_VERIFY_MODES) {
                const entry = run.verifyComparison.find((candidate) => candidate.verifyMode === mode);
                if (!entry) row.append(cell('td', '—'));
                else if (!entry.ok) {
                    const failed = cell('td', message('benchmarkFailedRun', 'failed'));
                    if (entry.failures?.length) failed.title = entry.failures.join(', ');
                    row.append(failed);
                } else {
                    row.append(cell('td', message('benchmarkVerifyCell', '{rate} ({seconds} s)', {
                        rate: formatRate(entry.filesPerMinute),
                        seconds: Number.isFinite(entry.verifySecondsPerClip) ? entry.verifySecondsPerClip.toFixed(1) : '—'
                    })));
                }
            }
            return row;
        });
        target.verifyRows?.replaceChildren(...rows);
        setHidden(target.verifyTable, rows.length === 0);
    }
    let benchmarkPicks = [];
    // a { devices } result: per GPU { id, name, runs, lines, picks }
    let benchmarkGpus = [];

    // One entry per codec tested; older single-codec results become one run.
    function benchmarkRuns(result) {
        if (Array.isArray(result?.codecs) && result.codecs.length) return result.codecs;
        if (!result) return [];
        return [{ codec: selected(elements.codecOptions, 'converterCodec', 'h265'), ...result }];
    }

    // At once | per codec: Files/min, FPS, Saved (, W, Files/kWh), into
    // target's results table (the dialog's own, or a GPU's section).
    function renderResultsTable(target, runs, doc, cell) {
        const tested = runs.filter((run) => !run.error && Array.isArray(run.results) && run.results.length);
        // the server measured power during the run: W and files per kWh per level
        const measured = (run) => run.results.some((entry) => entry.ok && (Number.isFinite(entry.avgW) || Number.isFinite(entry.filesPerWh)));
        // Header: At once | per codec: Files/min, FPS, Saved (, W, Files/kWh)
        if (target.head) {
            const head = doc.createElement('tr');
            head.append(cell('th', message('benchmarkParallel', 'At once')));
            for (const run of tested) {
                const label = CODEC_LABELS[run.codec] || run.codec;
                head.append(cell('th', `${label} ${message('benchmarkFilesPerMinute', 'Files/min')}`, 'codec-start'),
                    cell('th', message('benchmarkFps', 'FPS')), cell('th', message('benchmarkSaved', 'Saved')));
                if (measured(run)) head.append(cell('th', message('benchmarkWatts', 'W')), cell('th', message('benchmarkFilesPerKwh', 'Files/kWh')));
            }
            target.head.replaceChildren(head);
        }
        const levels = [...new Set(tested.flatMap((run) => run.results.map((entry) => entry.level)))].sort((a, b) => a - b);
        const rows = levels.map((level) => {
            const row = doc.createElement('tr');
            row.append(cell('td', String(level)));
            for (const run of tested) {
                const entry = run.results.find((candidate) => candidate.level === level);
                const best = run.best && run.best.level === level;
                const efficient = run.efficient && run.efficient.level === level;
                const energy = measured(run);
                if (!entry) {
                    row.append(cell('td', '—', 'codec-start'), cell('td', '—'), cell('td', '—'));
                    if (energy) row.append(cell('td', '—'), cell('td', '—'));
                } else if (!entry.ok) {
                    const failedCell = cell('td', message('benchmarkFailedRun', 'failed'), 'codec-start');
                    if (entry.failures?.length) failedCell.title = entry.failures.join(', ');
                    row.append(failedCell, cell('td', '—'), cell('td', '—'));
                    if (energy) row.append(cell('td', '—'), cell('td', '—'));
                } else {
                    row.append(cell('td', formatRate(entry.filesPerMinute), `codec-start${best ? ' is-best' : ''}`),
                        cell('td', formatRate(entry.fps), best ? 'is-best' : ''),
                        cell('td', Number.isFinite(entry.savedPercent) ? `${entry.savedPercent}%` : '—', best ? 'is-best' : ''));
                    if (energy) {
                        row.append(cell('td', Number.isFinite(entry.avgW) ? String(Math.round(entry.avgW)) : '—', efficient ? 'is-efficient' : ''),
                            cell('td', filesPerKwh(entry.filesPerWh), efficient ? 'is-efficient' : ''));
                    }
                }
            }
            return row;
        });
        target.rows?.replaceChildren(...rows);
        target.table?.classList?.toggle('has-energy', tested.some(measured));
        setHidden(target.table, rows.length === 0);
    }

    // The best / efficient / failed / skipped lines and the settings worth a
    // Use button. For one GPU of several, every line starts with its name.
    function benchmarkLines(runs, deviceName = null) {
        const lines = [];
        const picks = [];
        const add = (line) => lines.push(deviceName ? message('benchmarkDeviceLine', '{device} · {line}', { device: deviceName, line }) : line);
        for (const run of runs) {
            const codec = CODEC_LABELS[run.codec] || run.codec;
            if (run.error === 'UNSUPPORTED') {
                add(deviceName
                    ? message('benchmarkDeviceCodecUnsupported', "{codec}: this GPU can't encode it, so it was not tested", { codec })
                    : message('benchmarkCodecUnsupported', '{codec}: not supported on this computer', { codec }));
            } else if (run.error) add(message('benchmarkCodecFailed', '{codec}: benchmark failed ({code})', { codec, code: words(run.error) }));
            else if (run.best) {
                const saved = run.results.find((entry) => entry.level === run.best.level)?.savedPercent;
                add(message('benchmarkCodecBest', '{codec}: fastest at {count} at once — {rate} files/min, saves {saved}', {
                    codec, count: run.best.level, rate: formatRate(run.best.filesPerMinute),
                    saved: Number.isFinite(saved) ? `${saved}%` : '—'
                }));
                picks.push({ codec: run.codec, level: run.best.level });
                if (run.efficient && Number.isFinite(run.efficient.filesPerWh)) {
                    add(message('benchmarkCodecEfficient', '{codec}: most efficient at {count} at once — {rate} files per kWh at {watts} W', {
                        codec, count: run.efficient.level, rate: filesPerKwh(run.efficient.filesPerWh),
                        watts: Number.isFinite(run.efficient.avgW) ? Math.round(run.efficient.avgW) : '—'
                    }));
                }
            } else if (Array.isArray(run.results) && run.results.length) {
                const codes = [...new Set(run.results.flatMap((entry) => entry.failures || []).map(words))];
                add(message('benchmarkCodecAllFailed', '{codec}: no setting finished ({codes})', { codec, codes: codes.join(', ') || '—' }));
            }
            if (Array.isArray(run.skipped) && run.skipped.length) {
                add(message('benchmarkCodecSkipped', '{codec}: left out {count} clip(s) that fail on their own: {clips}', {
                    codec, count: run.skipped.length,
                    clips: run.skipped.map((entry) => `${entry.name} (${words(entry.code)})`).join(', ')
                }));
            }
        }
        return { lines, picks };
    }

    function useLabel(pick) {
        return message('benchmarkUseCodec', 'Use {codec} · {count} at once',
            { codec: CODEC_LABELS[pick.codec] || pick.codec, count: pick.level });
    }

    function benchmarkEncoders(runs) {
        return runs.filter((run) => !run.error && run.encoder)
            .map((run) => message('benchmarkCodecEncoder', '{codec} on {encoder}', { codec: CODEC_LABELS[run.codec] || run.codec, encoder: encoderLabel(run.encoder) }));
    }

    function renderBenchmark(result) {
        const doc = elements.benchmarkRows?.ownerDocument || elements.benchmarkDevices?.ownerDocument || globalThis.document;
        const cell = (tag, text, className) => {
            const node = doc.createElement(tag);
            node.textContent = text;
            if (className) node.className = className;
            return node;
        };
        if (Array.isArray(result?.devices)) {
            renderDeviceBenchmark(result.devices, doc, cell);
            return;
        }
        benchmarkGpus = [];
        elements.benchmarkDevices?.replaceChildren?.();
        setHidden(elements.benchmarkDevices, true);
        const runs = benchmarkRuns(result);
        const target = {
            head: elements.benchmarkHead, rows: elements.benchmarkRows, table: elements.benchmarkTable,
            verifyHead: elements.benchmarkVerifyHead, verifyRows: elements.benchmarkVerifyRows, verifyTable: elements.benchmarkVerifyTable
        };
        renderResultsTable(target, runs, doc, cell);
        renderVerifyComparison(target, runs, doc, cell);

        const { lines, picks } = benchmarkLines(runs);
        benchmarkPicks = picks;
        benchmarkBest = benchmarkPicks[0] || null;
        setText(elements.benchmarkBest, lines.join('\n'));
        setHidden(elements.benchmarkBest, lines.length === 0);
        [elements.benchmarkApply, elements.benchmarkApplyAlt].forEach((button, index) => {
            const pick = benchmarkPicks[index];
            setHidden(button, !pick);
            if (pick) setText(button, useLabel(pick));
        });
        const encoders = benchmarkEncoders(runs);
        const clips = Math.max(0, ...runs.map((run) => run.clips || 0));
        setText(elements.benchmarkStatus, message('benchmarkDone', 'Done — {clips} real clips converted with {encoder}.',
            { clips, encoder: encoders.join(', ') || '—' }));
    }

    // A { devices } result: every GPU was benchmarked alone, one after
    // another, so each gets a section of its own (its tables, its lines and
    // Use buttons that set its row), in place of the dialog's single tables.
    function renderDeviceBenchmark(entries, doc, cell) {
        for (const element of [elements.benchmarkTable, elements.benchmarkVerifyTable, elements.benchmarkBest,
            elements.benchmarkApply, elements.benchmarkApplyAlt]) setHidden(element, true);
        benchmarkPicks = [];
        benchmarkBest = null;
        const listed = entries.filter((entry) => entry?.device && typeof entry.device.id === 'string' && entry.device.id);
        const names = deviceLabels(listed.map((entry) => ({ ...entry.device, name: String(entry.device.name || entry.device.id) })));
        benchmarkGpus = listed.map((entry, index) => {
            const id = entry.device.id;
            // the same name as its row in Parallel conversions
            const name = laneDevices?.find((device) => device.id === id)?.label || names[index];
            const runs = Array.isArray(entry.codecs) ? entry.codecs.filter(Boolean) : [];
            return { id, name, runs, ...benchmarkLines(runs, name) };
        });
        const sections = benchmarkGpus.map(({ id, name, runs, lines, picks }) => {
            const section = doc.createElement('section');
            section.className = 'converter-benchmark-device';
            section.setAttribute('data-device', id);
            section.append(cell('h4', name));
            const encoders = benchmarkEncoders(runs);
            if (encoders.length) section.append(cell('p', encoders.join(', '), 'converter-disclosure'));
            const table = cell('table', '', 'converter-benchmark-table');
            const head = doc.createElement('thead');
            const rows = doc.createElement('tbody');
            table.append(head, rows);
            const verifyTable = cell('table', '', 'converter-benchmark-table converter-benchmark-verify');
            const verifyHead = doc.createElement('thead');
            const verifyRows = doc.createElement('tbody');
            verifyTable.append(cell('caption', message('benchmarkVerifyCaption', "Verification modes at each codec's fastest setting: files per minute (verification time per clip)")),
                verifyHead, verifyRows);
            const target = { head, rows, table, verifyHead, verifyRows, verifyTable };
            renderResultsTable(target, runs, doc, cell);
            renderVerifyComparison(target, runs, doc, cell);
            section.append(table, verifyTable);
            if (lines.length) section.append(cell('p', lines.join('\n'), 'converter-benchmark-best'));
            // a GPU without a row in Parallel conversions has nothing to set
            if (laneRows.has(id) && picks.length) {
                const actions = cell('div', '', 'converter-benchmark-actions');
                actions.append(...picks.map((pick) => {
                    const button = cell('button', useLabel(pick), 'converter-benchmark-action');
                    button.type = 'button';
                    button.setAttribute('aria-label', message('benchmarkUseCodecOn', 'Use {codec} · {count} at once on {device}',
                        { codec: CODEC_LABELS[pick.codec] || pick.codec, count: pick.level, device: name }));
                    button.addEventListener('click', () => applyDeviceBenchmark(id, pick));
                    return button;
                }));
                section.append(actions);
            }
            return section;
        });
        // The same codec on every GPU at once, each at its own best
        const together = Object.keys(CODEC_LABELS).map((codec) => ({
            codec,
            levels: benchmarkGpus.filter((entry) => laneRows.has(entry.id))
                .map((entry) => ({ name: entry.name, level: entry.picks.find((pick) => pick.codec === codec)?.level }))
                .filter((entry) => Number.isSafeInteger(entry.level))
        })).filter((entry) => entry.levels.length >= 2);
        if (together.length) {
            const block = cell('div', '', 'converter-benchmark-combined');
            const actions = cell('div', '', 'converter-benchmark-actions');
            actions.append(...together.map(({ codec, levels }) => {
                const button = cell('button', message('benchmarkUseEveryGpu', 'Use {codec} on every GPU ({levels})', {
                    codec: CODEC_LABELS[codec],
                    levels: levels.map((entry) => `${shortDeviceName(entry.name)}: ${entry.level}`).join(' · ')
                }), 'converter-benchmark-action');
                button.type = 'button';
                button.addEventListener('click', () => applyEveryGpu(codec));
                return button;
            }));
            block.append(actions, cell('p', message('benchmarkEveryGpuNote',
                'Each GPU was tested alone; together they share the CPU and drives, so the total can be a little lower.'), 'converter-disclosure'));
            sections.push(block);
        }
        elements.benchmarkDevices?.replaceChildren?.(...sections);
        setHidden(elements.benchmarkDevices, sections.length === 0);
        const clips = Math.max(0, ...benchmarkGpus.flatMap((entry) => entry.runs.map((run) => run.clips || 0)));
        setText(elements.benchmarkStatus, message('benchmarkDoneDevices', 'Done — {clips} real clips converted on each of {count} GPUs, one GPU at a time.',
            { clips, count: benchmarkGpus.length }));
    }

    async function runBenchmark() {
        if (benchmarkRunning || typeof api.runConverterBenchmark !== 'function') return;
        benchmarkRunning = true;
        benchmarkBest = null;
        setDisabled(elements.benchmarkRun, true);
        setHidden(elements.benchmarkApply, true);
        setHidden(elements.benchmarkApplyAlt, true);
        setHidden(elements.benchmarkVerifyTable, true);
        setHidden(elements.benchmarkBest, true);
        setHidden(elements.benchmarkDevices, true);
        setText(elements.benchmarkStatus, message('benchmarkScanning', 'Finding sample clips in your source folder…'));
        try {
            const profileId = selectedProfile();
            const bitrateKbps = profileId === 'custom' ? customBitrateKbps() : undefined;
            if (profileId === 'custom' && bitrateKbps === null) throw apiError('BITRATE_INVALID');
            const request = {
                codecs: profileId === 'smallest' ? ['h265'] : ['h265', 'av1'],
                verifyMode: 'full',
                profileId,
                ...profileSettings(profileId),
                sourceRoot: elements.sourcePath?.value?.trim() || null
            };
            const result = unwrap(await api.runConverterBenchmark(request, (progress) => {
                let text = null;
                if (progress?.step === 'copy') {
                    text = message('benchmarkCopying', 'Copying sample clip {index} of {total}…',
                        { index: progress.index, total: progress.total });
                } else if (progress?.step === 'verify') {
                    text = message('benchmarkVerifyProgress',
                        '{codec}: timing verification {mode} at {count} at once… ({index} of {total})',
                        { codec: CODEC_LABELS[progress.codec] || progress.codec || '', mode: verifyLabel(progress.verifyMode),
                            count: progress.level, index: progress.index, total: progress.total });
                } else if (progress?.step === 'run' && progress.codec) {
                    text = message('benchmarkCodecProgress',
                        '{codec} ({codecIndex} of {codecTotal}): converting with {count} at once… ({index} of {total})',
                        { codec: CODEC_LABELS[progress.codec] || progress.codec, codecIndex: progress.codecIndex, codecTotal: progress.codecTotal,
                            count: progress.level, index: progress.index, total: progress.total });
                } else if (progress?.step === 'run') {
                    text = message('benchmarkTestingLevel',
                        'Converting with {count} at once… ({index} of {total})',
                        { count: progress.level, index: progress.index, total: progress.total });
                }
                if (text === null) return;
                // several GPUs are tested one after another: which one now
                if (progress.device && typeof progress.device === 'object') {
                    text = message('benchmarkDeviceProgress', '{device} ({index} of {total}) · {step}', {
                        device: laneDevices?.find((device) => device.id === progress.device.id)?.label || progress.device.name || progress.device.id,
                        index: progress.deviceIndex, total: progress.deviceTotal, step: text
                    });
                }
                setText(elements.benchmarkStatus, text);
            }));
            renderBenchmark(result);
        } catch (error) {
            setText(elements.benchmarkStatus, error?.code === 'BITRATE_INVALID'
                ? message('errorBitrateInvalid', 'Enter a bitrate between 0.25 and 100 Mbps.') : benchmarkErrorText(error));
        } finally {
            benchmarkRunning = false;
            setDisabled(elements.benchmarkRun, false);
        }
    }

    function closeBenchmark() {
        if (benchmarkRunning) void Promise.resolve(api.cancelConverterBenchmark?.()).catch(() => {});
        elements.benchmarkDialog?.close?.();
    }

    function selectCodec(codec) {
        for (const option of elements.codecOptions || []) option.checked = option.dataset?.converterCodec === codec;
        renderLanes();
    }

    function applyBenchmark(index = 0) {
        const pick = benchmarkPicks[index];
        if (!pick) return;
        setConcurrency(pick.level);
        rememberConcurrency(pick.level);
        // one GPU's result with rows per GPU: it was measured on the default GPU
        if (rowsShown()) {
            const target = defaultFor(pick.codec) ?? laneDevices[0].id;
            for (const device of laneDevices) laneCounts.set(device.id, device.id === target ? pick.level : 0);
            rememberLanes();
        }
        selectCodec(pick.codec);
        notify(message('benchmarkAppliedCodec', 'Set to {codec} with {count} parallel conversions.',
            { codec: CODEC_LABELS[pick.codec] || pick.codec, count: pick.level }), { type: 'info' });
        elements.benchmarkDialog?.close?.();
    }

    // A GPU section's Use button: that GPU's row only
    function applyDeviceBenchmark(id, pick) {
        if (!laneRows.has(id)) return;
        laneCounts.set(id, pick.level);
        rememberLanes();
        selectCodec(pick.codec);
        notify(message('benchmarkAppliedDevice', 'Set {device} to {count} at once with {codec}.',
            { device: laneLabel(id), count: pick.level, codec: CODEC_LABELS[pick.codec] || pick.codec }), { type: 'info' });
        elements.benchmarkDialog?.close?.();
    }

    // Use <codec> on every GPU: each GPU at its own best for it (a GPU
    // without one is Off), the CPU Off
    function applyEveryGpu(codec) {
        const levels = [];
        for (const entry of benchmarkGpus) {
            if (!laneRows.has(entry.id)) continue;
            const level = entry.picks.find((pick) => pick.codec === codec)?.level ?? 0;
            laneCounts.set(entry.id, level);
            if (level > 0) levels.push(message('lanesLiveEntry', '{count} on {device}', { count: level, device: entry.name }));
        }
        for (const device of laneDevices || []) if (device.kind === 'cpu' || device.id === 'cpu') laneCounts.set(device.id, 0);
        rememberLanes();
        selectCodec(codec);
        notify(message('benchmarkAppliedEveryGpu', 'Set to {codec} with {levels}.',
            { codec: CODEC_LABELS[codec] || codec, levels: joinList(levels, message('lanesAnd', 'and')) }), { type: 'info' });
        elements.benchmarkDialog?.close?.();
    }

    function applySnapshot(next, revision = next?.revision) {
        if (!next || !Number.isSafeInteger(revision) || revision < latestRevision) return false;
        const progressOnly = Object.keys(next).every((key) => ['id', 'revision', 'progress'].includes(key));
        if (Number.isFinite(next.progress?.fps)) lastFps = { value: next.progress.fps, at: Date.now() };
        if (Number.isSafeInteger(next.progress?.waitingOnNode)) {
            nodeWaiting = {
                jobId: next.id ?? snapshot?.id ?? null,
                count: next.progress.waitingOnNode,
                encoding: Number.isSafeInteger(next.progress.encodingNow) ? next.progress.encodingNow : null
            };
        }
        if (progressOnly && snapshot) snapshot = { ...snapshot, progress: next.progress };
        else {
            snapshot = { ...next };
            if (!Object.prototype.hasOwnProperty.call(next, 'progress')) delete snapshot.progress;
            syncConfig(snapshot.config, { settings: !settingsShown });
            if (snapshot.config) settingsShown = true;
        }
        latestRevision = revision;
        render();
        return true;
    }

    function handleProgress(payload) {
        if (!payload || typeof payload.jobId !== 'string' || !payload.snapshot) return;
        if (pendingStartEvents && (!snapshot?.id || payload.jobId !== snapshot.id)) {
            let buffered = pendingStartEvents.get(payload.jobId);
            if (!buffered) {
                if (pendingStartEvents.size >= 8) return;
                buffered = { full: null, progress: null };
                pendingStartEvents.set(payload.jobId, buffered);
            }
            const progressOnly = Object.keys(payload.snapshot)
                .every((key) => ['id', 'revision', 'progress'].includes(key));
            const slot = progressOnly ? 'progress' : 'full';
            if (!buffered[slot] || payload.revision >= buffered[slot].revision) buffered[slot] = payload;
            return;
        }
        if (snapshot?.id && payload.jobId !== snapshot.id) {
            // A new job (e.g. an automatic one) replaces a finished one on screen.
            const progressOnly = Object.keys(payload.snapshot).every((key) => ['id', 'revision', 'progress'].includes(key));
            if (progressOnly || !['completed', 'failed', 'cancelled'].includes(snapshot.state)) return;
            snapshot = null;
            latestRevision = -1;
            // (which vehicle the automatic run is on now)
            void refreshAuto();
        }
        applySnapshot(payload.snapshot, payload.revision);
    }

    // ---- Automatic conversion -------------------------------------------
    let autoState = null;
    let autoTimer = null;

    function clockTime(ms) {
        try {
            // the 24-hour clock of Settings, else as the language writes it
            return new Date(ms).toLocaleTimeString(getLocale(), pauseWords?.h24 ? { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' } : { hour: 'numeric', minute: '2-digit' });
        } catch (_) {
            return new Date(ms).toLocaleTimeString();
        }
    }

    // Automatic conversion is per source folder (one per vehicle): the
    // checkbox is for the folder chosen above; the schedule is shared.
    const currentSource = () => elements.sourcePath?.value?.trim() || '';
    const autoConfigs = () => (Array.isArray(autoState?.settings?.configs) ? autoState.settings.configs : []);
    const autoConfigFor = (sourceRoot) => autoConfigs().find((config) => config.sourceRoot === sourceRoot) || null;
    // the web version names a folder by its vehicle
    function sourceLabel(sourceRoot) {
        try {
            const named = typeof globalThis.sentrySourceLabel === 'function' ? globalThis.sentrySourceLabel(sourceRoot) : null;
            if (named) return String(named);
        } catch (_) { /* the folder itself */ }
        return String(sourceRoot).split(/[\\/]/).filter(Boolean).pop() || String(sourceRoot);
    }

    function renderAutoList() {
        const list = elements.autoList;
        const documentRef = list?.ownerDocument || globalThis.document;
        if (!list || typeof list.replaceChildren !== 'function' || typeof documentRef?.createElement !== 'function') return;
        const configs = autoConfigs();
        list.hidden = configs.length === 0;
        const status = autoState?.status || {};
        list.replaceChildren(...configs.map((config) => {
            const item = documentRef.createElement('li');
            const name = documentRef.createElement('strong');
            name.textContent = sourceLabel(config.sourceRoot);
            const detail = documentRef.createElement('span');
            const codec = config.codec === 'av1' ? 'AV1' : 'H.265';
            const output = config.outputMode === 'separate' ? message('autoListSeparate', 'separate folder') : message('autoListReplace', 'replaces originals');
            const waiting = Number(status.pending?.[config.sourceRoot]) || 0;
            const busy = status.active?.[config.sourceRoot] || (status.activeJobId && status.activeSource === config.sourceRoot)
                ? ` · ${status.active?.[config.sourceRoot]?.pausedForDevices ? message('autoListWaitingDevice', 'waiting for a free device') : message('autoListActive', 'converting now')}`
                : waiting > 0 ? ` · ${message('autoListWaiting', '{count} new clips waiting', { count: waiting })}` : '';
            detail.textContent = ` ${codec} · ${output} · ${verificationText(config)}${busy}`;
            item.append(name, detail);
            if (config.sourceRoot === currentSource()) item.className = 'current';
            return item;
        }));
    }

    // Edits to the automatic options wait for Save schedule: one stray click must not
    // change what runs (an unchecked window would convert around the clock).
    let autoDraft = null;
    function setAutoDirty(dirty, sourceChanged = false) {
        autoDraft = dirty ? { source: currentSource(), sourceChanged: sourceChanged || !!autoDraft?.sourceChanged } : null;
        setHidden(elements.autoSave, !dirty);
        setHidden(elements.autoDiscard, !dirty);
        if (dirty && elements.autoStatus) elements.autoStatus.textContent = message('autoUnsaved', 'Unsaved changes: Save schedule to apply them');
        else renderAutoStatus();
    }

    async function saveAutoChanges() {
        const draft = autoDraft;
        if (!draft || draft.source !== currentSource()) { renderAuto(); return; }
        const settings = autoState?.settings;
        const windowOn = elements.autoWindowEnabled?.checked === true || elements.autoOffPeak?.checked === true;
        if (elements.autoEnabled?.checked && settings?.window && !windowOn
            && !confirmAction(message('autoAnyHourConfirm', 'Convert at any hour of the day? Without a time window, conversion can run around the clock.'))) return;
        // (a save that fails keeps the draft and its Save and Discard)
        if (!(await saveAuto({ scheduleOnly: !draft.sourceChanged }))) return;
        // A different car or another edit can have its own draft by the time Save returns.
        if (draft === autoDraft) setAutoDirty(false);
        renderAuto();
    }

    // The hours and "hold manual" follow the window choices on screen, saved or not yet.
    function syncAutoWindowControls() {
        const hours = elements.autoWindowEnabled?.checked === true;
        for (const control of [elements.autoStart, elements.autoEnd]) setDisabled(control, !hours);
        setDisabled(elements.autoHoldManual, !hours && elements.autoOffPeak?.checked !== true);
    }

    function renderAuto() {
        const settings = autoState?.settings;
        const status = autoState?.status || {};
        if (autoDraft && autoDraft.source !== currentSource()) setAutoDirty(false);
        if (!settings) return;
        // (a live update must not overwrite options the person has not saved yet)
        if (autoDraft) {
            renderAutoList();
            return;
        }
        if (elements.autoEnabled) elements.autoEnabled.checked = Boolean(autoConfigFor(currentSource()));
        if (elements.autoInterval) elements.autoInterval.value = String(settings.intervalMinutes || 60);
        const offPeak = settings.window?.follow === 'off-peak';
        if (elements.autoWindowEnabled) elements.autoWindowEnabled.checked = Boolean(settings.window) && !offPeak;
        if (elements.autoOffPeak) elements.autoOffPeak.checked = offPeak;
        if (elements.autoHoldManual) elements.autoHoldManual.checked = settings.holdManual === true;
        if (settings.window && !offPeak) {
            if (elements.autoStart) elements.autoStart.value = String(settings.window.startHour);
            if (elements.autoEnd) elements.autoEnd.value = String(settings.window.endHour);
        }
        if (elements.autoKeepRunning) elements.autoKeepRunning.checked = settings.keepRunning === true;
        if (elements.autoLogin) elements.autoLogin.checked = settings.openAtLogin === true;
        syncAutoWindowControls();
        setDisabled(elements.autoCheckNow, !settings.enabled || status.checking === true);
        renderAutoList();
        renderAutoStatus();
    }

    // What keeps new clips from converting now (status.blocked, and clips Sentry USB is still copying).
    function autoBlocked(status, source, last) {
        const b = status.blocked || {};
        if (b.why === 'window') return message('autoBlockedWindow', 'Not converting now: outside the time window');
        if (b.why === 'off-peak') return message('autoBlockedPeak', 'Not converting now: waiting for off-peak electricity');
        if (b.why === 'benchmark') return message('autoBlockedBenchmark', 'Not converting now: a benchmark is running');
        if (b.why === 'busy') {
            return b.state === 'paused'
                ? message('autoBlockedPaused', 'Not converting now: a paused conversion has to finish or be cancelled first')
                : message('autoBlockedBusy', 'Not converting now: another conversion has to finish first');
        }
        if (b.why === 'devices' && b.sourceRoots?.includes(source)) return message('autoBlockedDevices', 'Not converting now: none of its devices is available');
        if (Number.isSafeInteger(last.heldFiles) && last.heldFiles > 0) {
            return message('autoHeld', '{count} clip(s) held back while Sentry USB is copying', { count: last.heldFiles });
        }
        return '';
    }

    // Status line only (also refreshed with job updates, e.g. a pause).
    function renderAutoStatus() {
        const settings = autoState?.settings;
        const status = autoState?.status || {};
        if (!settings) return;
        let text;
        const source = currentSource();
        const mine = Boolean(autoConfigFor(source));
        const others = autoConfigs().filter((config) => config.sourceRoot !== source).length;
        // several vehicles may convert at once (each on its own devices)
        const running = status.active && typeof status.active === 'object' ? status.active : {};
        const own = running[source] || (status.activeSource === source && status.activeJobId ? { jobId: status.activeJobId, pausedForWindow: status.pausedForWindow } : null);
        const elsewhere = !own && status.activeSource && status.activeSource !== source;
        const jobId = own?.jobId || null;
        if (!settings.enabled) text = message('autoOff', 'Off');
        else if (!mine && !status.activeSource) {
            text = message('autoOffHere', 'Off for this source · {count} other(s) convert automatically', { count: others });
        } else if (elsewhere) {
            text = status.activeJobId
                ? message('autoConvertingOther', 'Converting {name}\'s new clips…', { name: sourceLabel(status.activeSource) })
                : message('autoCheckingOther', 'Checking {name} for new clips…', { name: sourceLabel(status.activeSource) });
        } else if (status.checking) text = message('autoChecking', 'Checking for new clips…');
        else if (jobId && own.pausedForDevices && status.paused?.[jobId]?.why === 'devices') {
            text = message('autoBlockedDevices', 'Not converting now: none of its devices is available');
        } else if (jobId && own.pausedForDevices) {
            text = message('autoWaitingDevice', 'Waiting for a free GPU or node — another vehicle comes first on it');
        } else if (jobId && own.pausedForWindow && settings.window?.follow === 'off-peak') {
            text = message('autoPausedPeak', 'Paused while electricity costs more — resumes when off-peak starts');
        } else if (jobId && own.pausedForWindow) {
            text = message('autoPausedWindow', 'Paused outside the time window — resumes at {time}', {
                time: clockTime(new Date().setHours(settings.window?.startHour ?? 0, 0, 0, 0))
            });
        } else if (jobId && snapshot?.id === jobId && snapshot.state === 'paused') {
            // Paused by the user: it waits for them.
            text = message('autoJobPaused', 'Automatic conversion is paused — resume or cancel it above');
        } else if (jobId) text = message('autoConverting', 'Converting new clips…');
        else {
            const parts = [];
            // this folder's own last check
            const last = status.sources?.[source] || {};
            const why = autoBlocked(status, source, last);
            if (why) parts.push(why);
            if (last.error) parts.push(message('autoError', 'Last check failed: {code}', { code: last.error === 'SOURCE_READ_ONLY' ? message(...SOURCE_READ_ONLY_WORDS) : words(last.error) }));
            else if (Number.isSafeInteger(last.lastNewFiles)) {
                parts.push(last.lastNewFiles === 0
                    ? message('autoNoneNew', 'No new clips at {time}', { time: clockTime(last.lastCheckAt) })
                    : message('autoFoundNew', '{count} new clips found at {time}', { count: last.lastNewFiles, time: clockTime(last.lastCheckAt) }));
            }
            if (status.nextCheckAt) parts.push(message('autoNext', 'Next check {time}', { time: clockTime(status.nextCheckAt) }));
            else if (!why) parts.push(message('autoSoon', 'Checks shortly'));
            text = parts.join(' · ');
        }
        setText(elements.autoStatus, text);
    }

    // The automatic-conversion status is polled only while the page is shown:
    // a host that puts the page away (setVisible(false)) stops the poll, and
    // showing it again reads the status at once and starts the poll again.
    let autoReady = false;
    let autoPaused = false;
    let startupFailureShown = false;
    function showStartupFailure(error) {
        if (startupFailureShown) return;
        startupFailureShown = true;
        notify(describeError(error), { type: 'error', timeoutMs: 0, dismissible: true });
    }
    function startAutoPoll() {
        if (autoTimer || autoPaused || !autoReady) return;
        autoTimer = setInterval(() => { void refreshAuto(); }, options.autoPollMs || 30_000);
    }
    function stopAutoPoll() {
        if (autoTimer) clearInterval(autoTimer);
        autoTimer = null;
    }

    // The live job updates go on for a few seconds after the page is put away (a quick look at
    // another tab), then stop: every one of them was read and drawn for a page nobody sees, for
    // as long as a conversion runs. Shown again, it follows them again and asks for the job once.
    const AWAY_MS = Number.isFinite(options.awayMs) ? options.awayMs : 5000;
    let awayTimer = null;
    let leftJobs = false;
    function followJobs() {
        leftJobs = false;
        if (!unsubscribe && typeof api.onConverterProgress === 'function') unsubscribe = api.onConverterProgress(handleProgress);
    }
    function leaveJobsSoon() {
        clearTimeout(awayTimer);
        awayTimer = setTimeout(() => {
            awayTimer = null;
            if (!unsubscribe) return;
            // (a Start waits for its first updates, and a benchmark is followed to its end)
            if (pendingStartEvents || benchmarkRunning) {
                leaveJobsSoon();
                return;
            }
            unsubscribe();
            unsubscribe = null;
            leftJobs = true;
        }, AWAY_MS);
    }
    async function backToJobs() {
        followJobs();
        if (typeof api.getCurrentConverterJob !== 'function') return;
        const before = snapshot?.id;
        let current;
        try {
            current = unwrap(await api.getCurrentConverterJob());
        } catch (_) {
            return; // (the live updates go on from here)
        }
        // put away again, or a job was started or came up meanwhile: this answer is older
        if (leftJobs || pendingStartEvents || snapshot?.id !== before) return;
        if (current?.id !== before) {
            // another job, or none any more: nothing of the one shown before stays
            snapshot = null;
            latestRevision = -1;
            void refreshAuto();
        }
        if (current?.id) applySnapshot(current, current.revision);
        else render();
    }

    async function refreshAuto() {
        if (typeof api.getConverterAuto !== 'function') return;
        try {
            autoState = unwrap(await api.getConverterAuto());
            startupFailureShown = false;
            if (pauseWords?.fresh(snapshot, autoState)) renderPausedLine();
            renderAuto();
        } catch (error) {
            if (error?.code === 'CONVERTER_FAILED') showStartupFailure(error);
        }
    }

    function hourValue(control, fallback) {
        const value = Number(control?.value);
        return Number.isSafeInteger(value) && value >= 0 && value <= 23 ? value : fallback;
    }

    async function saveAuto({ scheduleOnly = false } = {}) {
        if (typeof api.setConverterAuto !== 'function') return false;
        const enabled = scheduleOnly ? autoConfigs().length > 0 : elements.autoEnabled?.checked === true;
        try {
            const windowOn = elements.autoWindowEnabled?.checked === true;
            const window = elements.autoOffPeak?.checked === true ? { follow: 'off-peak' }
                : windowOn ? { startHour: hourValue(elements.autoStart, 1), endHour: hourValue(elements.autoEnd, 6) } : null;
            if (window && !window.follow && window.startHour === window.endHour) throw apiError('AUTO_WINDOW_INVALID');
            const source = currentSource();
            const settings = {
                enabled,
                intervalMinutes: Number(elements.autoInterval?.value) || 60,
                window,
                holdManual: Boolean(window) && elements.autoHoldManual?.checked === true,
                keepRunning: elements.autoKeepRunning?.checked === true,
                openAtLogin: elements.autoLogin?.checked === true,
                // Turning it on saves the job settings above for this
                // source's automatic runs; turning it off removes only this
                // source; the schedule alone leaves every source's settings.
                ...(scheduleOnly ? {}
                    : enabled ? { config: configFromControls() } : autoConfigFor(source) ? { removeSource: source } : {})
            };
            autoState = unwrap(await api.setConverterAuto(settings));
        } catch (error) {
            notify(describeError(error), { type: 'error' });
            await refreshAuto();
            return false;
        }
        renderAuto();
        return true;
    }

    async function checkAutoNow() {
        if (typeof api.checkConverterAutoNow !== 'function') return;
        try {
            autoState = unwrap(await api.checkConverterAutoNow());
            renderAuto();
        } catch (error) {
            notify(describeError(error), { type: 'error' });
        }
    }

    async function chooseFolder(purpose) {
        try {
            const field = purpose === 'source' ? elements.sourcePath : elements.destinationPath;
            const chosen = unwrap(await api.chooseConverterFolder(purpose, field?.value || undefined));
            if (chosen && field) {
                field.value = chosen;
                if (purpose === 'source') renderAuto();
                updateOutputMode();
            }
        } catch (error) {
            notify(message('folderSelectionFailed', 'Folder selection failed: {code}', { code: words(error.code || 'OPERATION_FAILED') }), { type: 'error' });
        }
    }

    function configFromControls() {
        const sourceRoot = elements.sourcePath?.value?.trim();
        const outputMode = selected(elements.outputOptions, 'converterOutput', 'separate');
        const destinationRoot = elements.destinationPath?.value?.trim();
        const includedGroups = selectedGroups();
        const verifyByGroup = selectedVerification(includedGroups);
        if (!sourceRoot) throw apiError('SOURCE_REQUIRED');
        if (includedGroups.length === 0) throw apiError('GROUP_REQUIRED');
        if (outputMode === 'separate' && !destinationRoot) throw apiError('DESTINATION_REQUIRED');
        if (outputMode === 'replace') {
            if (capabilities.replacement !== 'available') throw apiError('REPLACEMENT_UNAVAILABLE');
            if (elements.replacementConfirmation?.checked !== true) throw apiError('REPLACEMENT_CONFIRMATION_REQUIRED');
            if (!confirmAction(message(
                'replacementConfirm',
                'Replace originals in {sourceRoot}? Each original is backed up first, and a failed replacement restores that backup for rollback.',
                { sourceRoot }
            ) + (Object.values(verifyByGroup).includes('quick') ? `\n\n${elements.verifyReplaceNote.textContent}` : ''))) throw apiError('REPLACEMENT_CONFIRMATION_REQUIRED');
        }
        const profileId = selectedProfile();
        if (profileId === 'custom' && customBitrateKbps() === null) throw apiError('BITRATE_INVALID');
        // { concurrency } as always, or with several GPUs { concurrency, lanes }
        const parallel = rowsShown() ? lanesConfig() : { concurrency: selectedConcurrency() };
        const codec = selected(elements.codecOptions, 'converterCodec', 'h265');
        const pending = pendingLanes();
        if (!rowsShown() && pending?.lanes && profileId !== 'smallest' && pending.codec === codec
            && pending.concurrency === parallel.concurrency) parallel.lanes = pending.lanes;
        return {
            sourceRoot,
            destinationRoot: outputMode === 'replace' ? null : destinationRoot,
            codec,
            profileId,
            ...profileSettings(profileId),
            ...keepOffTargetSetting(profileId),
            ...keepLargerSetting(profileId),
            networkMode: 'auto',
            outputMode,
            includedGroups,
            groupOrder: [...groupOrder],
            replacementConfirmed: outputMode === 'replace',
            ...parallel,
            verifyMode: 'full',
            verifyByGroup
        };
    }

    function describeError(error) {
        const labels = {
            CONVERTER_STARTING: ['errorConverterStarting', 'The Encoder is still starting. Try again in a moment.'],
            SOURCE_REQUIRED: ['errorSourceRequired', 'Choose a source folder before starting.'],
            DESTINATION_REQUIRED: ['errorDestinationRequired', 'Choose a destination folder for separate output.'],
            BITRATE_INVALID: ['errorBitrateInvalid', 'Enter a bitrate between 0.25 and 100 Mbps.'],
            GROUP_REQUIRED: ['errorGroupRequired', 'Select at least one Tesla clip group.'],
            REPLACEMENT_CONFIRMATION_REQUIRED: ['errorReplacementConfirmation', 'Acknowledge and confirm replacement before starting.'],
            REPLACEMENT_UNAVAILABLE: ['errorReplacementUnavailable', 'Replace originals is not available on this system.'],
            SOURCE_READ_ONLY: SOURCE_READ_ONLY_WORDS,
            AUTO_WINDOW_INVALID: ['errorAutoWindow', 'Choose different start and end hours for the time window.'],
            RECOVERY_REQUIRED: ['errorRecoveryRequired', 'This job stopped in the middle of replacing an original. Resume it to finish safely.'],
            INVALID_MANIFEST: ['errorInvalidManifest', "This job's saved record couldn't be updated. Use Cancel to set it aside."],
            LANES_EMPTY: ['errorLanesEmpty', 'Turn on a GPU or the CPU under Parallel conversions first.'],
            LANES_TOO_MANY: ['errorLanesTooMany', 'Up to {max} conversions at once in total.'],
            INVALID_LANES: ['errorInvalidLanes', "These GPU settings can't be used. Reload the page and set them again."]
        };
        if (error?.code === 'CONVERTER_FAILED') {
            const reason = error.message && error.message !== error.code ? error.message.replace(/\.$/, '') : 'Check the server log for details';
            return message('errorConverterFailed', "The Encoder couldn't start: {reason}. Fix the problem, then restart the container.", { reason });
        }
        if (error?.code === 'DEVICE_UNSUPPORTED') {
            const codec = error.details?.codec || selectedCodec();
            return message('errorDeviceUnsupported', "{device} can't encode {codec}. Set it to Off or pick another codec.", {
                device: error.details?.device || message('errorDeviceUnknown', 'One of the GPUs'),
                codec: CODEC_LABELS[codec] || codec
            });
        }
        if (error?.code === 'LANES_TOO_MANY') return message(...labels.LANES_TOO_MANY, { max: MAX_CONCURRENCY });
        if (FOLDER_ERRORS.has(error?.code) && error.message !== error.code) return error.message;
        if (error?.code === 'NETWORK_ERROR') return message('errorNetwork', "Couldn't reach Sentry Manager. If the browser warned about this site's certificate, reload the page and continue past it, or install the certificate authority from Settings › Security & HTTPS.");
        if (error?.code === 'HTTP_ERROR') return message('errorHttp', 'Sentry Manager answered {status}. Try again; if it keeps happening, look in Health › Logs.', { status: error.status || '?' });
        return labels[error?.code]
            ? message(...labels[error.code])
            : message('errorActionFailed', 'Converter action failed: {code}', { code: words(error?.code || 'OPERATION_FAILED') });
    }

    // (the server's sentence takes longer to read than a notice usually stays)
    const tell = (error) => notify(describeError(error), FOLDER_ERRORS.has(error?.code) ? { type: 'error', timeoutMs: 15000, dismissible: true } : { type: 'error' });

    async function start() {
        pendingStartEvents = new Map();
        try {
            const config = configFromControls();
            const result = unwrap(await api.startConverter(config));
            const buffered = pendingStartEvents.get(result.jobId);
            pendingStartEvents = null;
            const createdAt = Date.now();
            snapshot = null;
            latestRevision = -1;
            applySnapshot({
                id: result.jobId,
                state: 'discovering',
                revision: 0,
                createdAt,
                updatedAt: createdAt,
                config,
                items: [],
                counters: { sourceVideoBytes: 0 },
                summary: null
            }, 0);
            if (buffered?.full) applySnapshot(buffered.full.snapshot, buffered.full.revision);
            if (buffered?.progress) applySnapshot(buffered.progress.snapshot, buffered.progress.revision);
        } catch (error) {
            pendingStartEvents = null;
            tell(error);
        }
    }

    function renderSaveVehicle() {
        const button = elements.saveVehicleButton;
        if (!button) return;
        const vehicle = api.saveConverterVehicle && globalThis.sentrySourceLabel?.(currentSource());
        button.hidden = !vehicle;
        button.title = message('saveForVehicle', 'Save for {name}', { name: vehicle || '' });
        setText(button, button.title);
    }

    // The form's settings, kept for the vehicle: the Encoder opens with them, and its automatic conversion uses them.
    async function saveForVehicle() {
        const name = globalThis.sentrySourceLabel?.(currentSource()) || currentSource();
        try {
            unwrap(await api.saveConverterVehicle(configFromControls()));
            notify(message('savedForVehicle', 'Encoding settings saved for {name}.', { name }), { type: 'success' });
            globalThis.dispatchEvent?.(new CustomEvent('sentry:converter-saved'));
            await refreshAuto();
        } catch (error) {
            notify(describeError(error), { type: 'error' });
        }
    }

    async function command(method, { confirmMessage } = {}) {
        if (!snapshot?.id || typeof api[method] !== 'function') return;
        if (confirmMessage && !confirmAction(confirmMessage)) return;
        try {
            const next = unwrap(await api[method](snapshot.id));
            if (next) applySnapshot(next, next.revision);
        } catch (error) {
            tell(error);
        }
    }

    // Cancel, and if the job cannot be ended normally (for example it was left
    // half-saved by a crash or its record can't be read), offer to set it aside
    // so the converter is usable again without touching any folders by hand.
    async function cancelJob() {
        if (!snapshot?.id || typeof api.cancelConverter !== 'function') return;
        if (!confirmAction(message('cancelConfirm', 'Cancel this conversion job after owned temporary files are reconciled?'))) return;
        const jobId = snapshot.id;
        try {
            const next = unwrap(await api.cancelConverter(jobId));
            if (next) applySnapshot(next, next.revision);
            return;
        } catch (error) {
            // Only a job the server could not end is offered for setting aside:
            // a lost connection, a sign-out or a busy job says nothing about the
            // job itself (the cancel may still be finishing on the server).
            if (typeof api.discardConverterJob !== 'function' || !cancelFailureOffersDiscard(error?.code)) {
                notify(describeError(error), { type: 'error' });
                if (error?.code === 'NETWORK_ERROR' && typeof api.getCurrentConverterJob === 'function') {
                    try {
                        const current = unwrap(await api.getCurrentConverterJob());
                        if (current) applySnapshot(current, current.revision);
                    } catch { /* the live updates show it when the server answers */ }
                }
                return;
            }
        }
        if (!confirmAction(message('discardConfirm', "This job can't be ended normally. Set it aside so you can start fresh? Files already converted are kept."))) return;
        try {
            const current = unwrap(await api.discardConverterJob(jobId));
            snapshot = null;
            latestRevision = -1;
            if (current) applySnapshot(current, current.revision);
            else render();
            notify(message('discarded', 'The job was set aside. Files already converted were kept.'), { type: 'info' });
        } catch (error) {
            notify(describeError(error), { type: 'error' });
        }
    }

    function bind() {
        // "Load these" next to the vehicle (Encoding per vehicle): its saved
        // settings fill the form, only when the owner asks for them
        globalThis.addEventListener?.('sentry:converter-load', (event) => {
            const config = event?.detail?.config;
            if (!config || typeof config !== 'object') return;
            syncConfig(config);
            if (devicesAsked) syncLanes(config, { force: true });
            else lanesToCome = config;
            renderGroupOrder();
            updateVerifyOptions();
            render();
        });
        elements.sourceButton?.addEventListener('click', () => chooseFolder('source'));
        elements.destinationButton?.addEventListener('click', () => chooseFolder('destination'));
        for (const option of elements.outputOptions) option.addEventListener?.('change', updateOutputMode);
        for (const item of elements.orderRows || []) {
            item.up?.addEventListener('click', () => moveGroup(item.group, 'up'));
            item.down?.addEventListener('click', () => moveGroup(item.group, 'down'));
        }
        setConcurrency(storedConcurrency() ?? DEFAULT_CONCURRENCY);
        for (const option of [...elements.groupOptions, ...elements.verifyOptions]) {
            option.addEventListener?.('change', updateVerifyOptions);
        }
        updateVerifyOptions();
        elements.profileSelect?.addEventListener?.('change', updateCustomBitrateVisibility);
        updateCustomBitrateVisibility();
        // During a run the new number applies to the running job right away:
        // more starts new conversions now, fewer lets the extra ones finish
        // their clip first. No cancel needed (also for automatic jobs).
        // Changes are sent one after another, so the last choice always wins.
        function liveConcurrency(value) {
            if (!snapshot?.id || !ACTIVE_STATES.has(snapshot.state) || typeof api.setConverterConcurrency !== 'function') return;
            if (value === (requestedConcurrency ?? Number(snapshot.config?.concurrency))) return;
            requestedConcurrency = value;
            const jobId = snapshot.id;
            liveChain = liveChain.then(async () => {
                try {
                    const next = unwrap(await api.setConverterConcurrency(jobId, value));
                    if (next) applySnapshot(next, next.revision);
                    if (requestedConcurrency === value) notify(message('concurrencyLive', 'Now {count} at once. Clips already converting finish first.', { count: value }));
                } catch (error) {
                    notify(describeError(error), { type: 'error' });
                    if (requestedConcurrency === value && snapshot?.config) {
                        syncedConcurrency = null;
                        syncConfig(snapshot.config, { settings: false });
                    }
                } finally {
                    if (requestedConcurrency === value) requestedConcurrency = null;
                }
            });
        }
        // which GPUs can encode the codec decides which rows can be set; rows
        // nobody has set yet follow the codec's default GPU
        for (const option of elements.codecOptions || []) {
            option.addEventListener?.('change', () => {
                if (lanesMode() && lanesUntouched && !jobActive()) firstTimeLanes();
                renderLanes();
                updateCpuLimitNote();
            });
        }
        elements.concurrency?.addEventListener?.('change', () => {
            updateConcurrencyCustomVisibility();
            updateCpuLimitNote();
            if (customConcurrencySelected()) elements.concurrencyCustom?.focus?.();
            // Custom… only opens the box; the number typed there is what counts
            if (customConcurrencySelected()) return;
            const value = selectedConcurrency();
            if (normalizeConcurrency(elements.concurrency.value) !== null) {
                rememberConcurrency(value);
                liveConcurrency(value);
            }
        });
        elements.concurrencyCustom?.addEventListener?.('change', () => {
            updateCpuLimitNote();
            const value = normalizeConcurrency(elements.concurrencyCustom.value);
            if (value === null) {
                const clamped = Math.min(MAX_CONCURRENCY, Math.max(MIN_CONCURRENCY, Math.round(Number(elements.concurrencyCustom.value)) || DEFAULT_CONCURRENCY));
                elements.concurrencyCustom.value = String(clamped);
                rememberConcurrency(clamped);
                liveConcurrency(clamped);
            } else {
                rememberConcurrency(value);
                liveConcurrency(value);
            }
        });
        elements.benchmarkButton?.addEventListener?.('click', () => elements.benchmarkDialog?.showModal?.());
        elements.benchmarkRun?.addEventListener?.('click', runBenchmark);
        elements.benchmarkApply?.addEventListener?.('click', () => applyBenchmark(0));
        elements.benchmarkApplyAlt?.addEventListener?.('click', () => applyBenchmark(1));
        elements.benchmarkClose?.addEventListener?.('click', closeBenchmark);
        elements.benchmarkDialog?.addEventListener?.('cancel', () => {
            if (benchmarkRunning) void Promise.resolve(api.cancelConverterBenchmark?.()).catch(() => {});
        });
        elements.startButton?.addEventListener('click', start);
        elements.saveVehicleButton?.addEventListener('click', saveForVehicle);
        elements.pauseButton?.addEventListener('click', () => command('pauseConverter'));
        elements.resumeButton?.addEventListener('click', () => command('resumeConverter'));
        elements.cancelButton?.addEventListener('click', () => { void cancelJob(); });
        elements.retryButton?.addEventListener('click', () => command('retryFailedConverter'));
        elements.dismissButton?.addEventListener('click', () => command('dismissConverterSummary'));
        if (elements.autoStart && !elements.autoStart.value) elements.autoStart.value = '1';
        if (elements.autoEnd && (!elements.autoEnd.value || elements.autoEnd.value === '0')) elements.autoEnd.value = '6';
        // Fixed hours and off-peak are one choice or the other
        elements.autoWindowEnabled?.addEventListener?.('change', () => {
            if (elements.autoWindowEnabled.checked && elements.autoOffPeak) elements.autoOffPeak.checked = false;
            syncAutoWindowControls();
        });
        elements.autoOffPeak?.addEventListener?.('change', () => {
            if (elements.autoOffPeak.checked && elements.autoWindowEnabled) elements.autoWindowEnabled.checked = false;
            syncAutoWindowControls();
        });
        for (const control of [elements.autoEnabled, elements.autoInterval, elements.autoWindowEnabled, elements.autoOffPeak,
            elements.autoHoldManual, elements.autoStart, elements.autoEnd, elements.autoKeepRunning, elements.autoLogin]) {
            control?.addEventListener?.('change', () => setAutoDirty(true, control === elements.autoEnabled));
        }
        elements.autoSave?.addEventListener?.('click', () => saveAutoChanges());
        elements.autoDiscard?.addEventListener?.('click', () => { setAutoDirty(false); refreshAuto(); });
        elements.autoCheckNow?.addEventListener?.('click', () => checkAutoNow());
        // another vehicle chosen: its own automatic setting
        // (also when the vehicles' names arrive: the Start note names the running one)
        for (const type of ['input', 'change']) elements.sourcePath?.addEventListener?.(type, () => { renderAuto(); renderSaveVehicle(); renderStartBusy(ACTIVE_STATES.has(snapshot?.state)); });
    }

    async function initialize() {
        if (initialized) return controller;
        initialized = true;
        bind();
        // not awaited: the page is drawn as usual and switches to one row per
        // GPU when (and if) the answer says there are several
        void loadDevices().catch(() => {}).then(() => { devicesAsked = true; lanesToCome = null; });
        Promise.resolve(options.pauseWords).then((words) => {
            pauseWords = words || null;
            renderPausedLine();
            renderAutoStatus(); // (its times too, in the chosen clock)
        }, () => {});
        followJobs();
        if (autoPaused) leaveJobsSoon(); // (put away before it started)
        if (subscribeLanguage) {
            unsubscribeLanguage = subscribeLanguage(() => {
                updateOutputMode();
                renderLanes();
                render();
            });
        }
        await refreshAuto();
        if (typeof api.getConverterAuto === 'function' && options.autoPollMs !== 0) {
            autoReady = true;
            startAutoPoll();
        }
        try {
            updateCapabilities(unwrap(await api.getConverterCapabilities()));
            const current = unwrap(await api.getCurrentConverterJob());
            if (current) applySnapshot(current, current.revision);
            else render();
        } catch (error) {
            if (error?.code === 'CONVERTER_FAILED') showStartupFailure(error);
            else notify(describeError(error), { type: 'error' });
            render();
        }
        return controller;
    }

    const controller = Object.freeze({
        init() {
            if (!initPromise) initPromise = initialize();
            return initPromise;
        },
        setVisible(nextVisible) {
            visible = Boolean(nextVisible);
            if (!visible) {
                autoPaused = true;
                stopAutoPoll();
                if (unsubscribe && !awayTimer) leaveJobsSoon();
                return;
            }
            clearTimeout(awayTimer);
            awayTimer = null;
            if (leftJobs) void backToJobs();
            const resumed = autoPaused;
            autoPaused = false;
            if (!autoReady || autoTimer) return;
            if (resumed) void refreshAuto();
            startAutoPoll();
        },
        /** The devices again (see loadDevices): 'reload' when the page must start over. */
        refreshDevices() {
            return initialized ? loadDevices({ again: true }).catch(() => undefined) : Promise.resolve(undefined);
        },
        get visible() { return visible; },
        get snapshot() { return snapshot; },
        destroy() {
            autoReady = false;
            stopAutoPoll();
            clearTimeout(awayTimer);
            awayTimer = null;
            leftJobs = false;
            unsubscribe?.();
            unsubscribe = null;
            unsubscribeLanguage?.();
            unsubscribeLanguage = null;
        }
    });
    return controller;
}

function createSidebarPanelSwitcher(options = {}) {
    const validPanels = new Set(['clips', 'drives', 'converter']);
    const tabs = options.tabs || [];
    let converterOpened = false;
    let converterPromise = null;
    async function switchSidebarPanel(panel) {
        if (!validPanels.has(panel)) return false;
        const converterActive = panel === 'converter';
        if (options.clipList) options.clipList.style.display = panel === 'clips' ? '' : 'none';
        if (options.driveList) options.driveList.style.display = panel === 'drives' ? '' : 'none';
        if (options.workspace) options.workspace.hidden = !converterActive;
        options.body?.classList?.toggle('converter-mode', converterActive);
        if (options.clipFilter) options.clipFilter.style.display = panel === 'clips' ? '' : 'none';
        if (options.driveFilter) options.driveFilter.style.display = panel === 'drives' ? '' : 'none';
        if (options.chooseFolderButton) options.chooseFolderButton.hidden = converterActive;
        for (const tab of tabs) {
            const active = tab.dataset?.panel === panel;
            tab.classList?.toggle('active', active);
            tab.setAttribute?.('aria-selected', active ? 'true' : 'false');
            tab.setAttribute?.('tabindex', active ? '0' : '-1');
        }
        if (panel === 'drives') options.onDrivesOpen?.();
        if (converterActive && !converterOpened) {
            converterOpened = true;
            converterPromise = Promise.resolve(options.onConverterOpen?.());
        }
        if (converterActive && converterPromise) await converterPromise;
        options.onPanelChange?.(panel);
        return true;
    }
    tabs.forEach((tab, index) => tab.addEventListener?.('keydown', async (event) => {
        let nextIndex = null;
        if (event.key === 'ArrowRight') nextIndex = (index + 1) % tabs.length;
        if (event.key === 'ArrowLeft') nextIndex = (index - 1 + tabs.length) % tabs.length;
        if (event.key === 'Home') nextIndex = 0;
        if (event.key === 'End') nextIndex = tabs.length - 1;
        if (nextIndex === null) return;
        event.preventDefault?.();
        const nextTab = tabs[nextIndex];
        await switchSidebarPanel(nextTab.dataset?.panel);
        nextTab.focus?.();
    }));
    return switchSidebarPanel;
}

function initFootageConverter(options = {}) {
    const controller = createFootageConverterController({
        api: options.api || globalThis.window?.electronAPI,
        root: options.root || globalThis.document,
        notify: options.notify,
        t: options.t,
        getLocale: options.getLocale,
        onLanguageChange: options.onLanguageChange,
        confirm: options.confirm,
        pauseWords: options.pauseWords
    });
    return controller.init().then(() => controller);
}

export {
    backupCleanupWords,
    createFootageConverterController,
    createSidebarPanelSwitcher,
    formatBytes,
    initFootageConverter,
    cpuLimitLine,
    refusalWhy,
    codeWords,
    CODE_WORDS,
    withNodeCounts
};
