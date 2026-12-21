// "Clips at once" on the CPU, for every interface's Encoder and automatic
// conversion settings. The server runs fewer CPU encodes at once than the
// setting when more would not fit its memory, or would leave each fewer than
// two CPUs, or after an encode ran out of memory (until the server restarts):
// the devices answer's cpuLimits (lean/src/converter/service/cpu_gate.rs).
// GPU encodes are not limited this way.
//
// The Studio Encoder page (src/renderer/scripts/features/footageConverter.js)
// has the same words; tools/cpuLimits.test.js keeps the two the same.

const NAMES = { av1: 'AV1', h265: 'H.265' };
const gb = (bytes) => {
    const n = Math.round((Number(bytes) / 1024 ** 3) * 10) / 10;
    return `${Number.isInteger(n) ? n : n.toFixed(1)} GB`;
};

/**
 * One plain line saying how many clips the CPU encodes at once on this
 * server and why, or '' when the setting is not above it (or the CPU does not
 * encode this run).
 * @param answer the devices answer ({ devices, defaultDevices, cpuLimits })
 * @param run { codec, profileId, concurrency, lanes } as the page will start it
 */
export function cpuLimitLine(answer, run = {}) {
    const key = run.profileId === 'smallest' || run.codec !== 'av1' ? 'h265' : 'av1';
    const limit = answer?.cpuLimits?.[key];
    if (!limit || !Number.isSafeInteger(limit.atOnce) || limit.atOnce < 1 || limit.reason === 'none') return '';
    let setting;
    const lanes = Array.isArray(run.lanes) ? run.lanes.filter((l) => l && Number(l.concurrency) > 0) : [];
    if (run.profileId === 'smallest') setting = Number(run.concurrency) || lanes.reduce((n, l) => n + Number(l.concurrency), 0);
    else if (lanes.length) setting = Number(lanes.find((l) => l.device === 'cpu')?.concurrency) || 0;
    else {
        // a plain number runs on the default device: the CPU when no GPU encodes this codec
        const devices = Array.isArray(answer?.devices) ? answer.devices : [];
        const chosen = answer?.defaultDevices?.[key === 'av1' ? 'av1' : 'h265'];
        const cpu = chosen ? chosen === 'cpu' : !devices.some((d) => d && d.id !== 'cpu' && d.kind !== 'cpu' && d.kind !== 'node');
        setting = cpu ? Number(run.concurrency) || 1 : 0;
    }
    if (!(setting > limit.atOnce)) return '';
    const n = limit.atOnce;
    // (the server counts front-camera clips: another camera's clip counts less)
    const head = `${NAMES[key]} on the CPU: at most ${n} front-camera ${n === 1 ? 'clip' : 'clips'} at once on this server`;
    if (limit.reason === 'memory') return `${head} (each uses about ${gb(limit.perEncodeBytes)} of its ${gb(limit.memoryBytes)} memory with ${limit.cpus} CPUs; other cameras' clips use less, so more of them run).`;
    if (limit.reason === 'after-out-of-memory') return `${head}: an encode ran out of memory, so fewer run until the server restarts.`;
    if (limit.reason === 'cpus') return `${head}, so each gets at least 2 of its ${limit.usableCpus || limit.cpus} CPUs.`;
    return `${head}.`;
}
