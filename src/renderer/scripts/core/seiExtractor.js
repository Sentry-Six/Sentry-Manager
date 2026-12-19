/**
 * SEI Telemetry Extraction
 * Extracts GPS and vehicle telemetry data from Tesla dashcam video files
 */

import { filePathToUrl } from '../lib/utils.js';
import {
    createInFlightDeduper,
    waitWithSignal
} from '../../../shared/asyncLifecycle.mjs';

/**
 * Check if SEI data contains valid GPS coordinates
 * @param {Object} sei - SEI telemetry data
 * @returns {boolean}
 */
export function hasValidGps(sei) {
    // Tesla SEI can be missing, zeroed, or invalid while parked / initializing GPS.
    const lat = Number(sei?.latitudeDeg ?? sei?.latitude_deg);
    const lon = Number(sei?.longitudeDeg ?? sei?.longitude_deg);
    if (!Number.isFinite(lat) || !Number.isFinite(lon)) return false;
    // Treat (0,0) as "no fix" (real-world clips should never be there).
    if (lat === 0 && lon === 0) return false;
    // Basic sanity bounds.
    if (Math.abs(lat) > 90 || Math.abs(lon) > 180) return false;
    return true;
}

/**
 * Extract SEI telemetry from an ArrayBuffer using DashcamMP4 parser
 * @param {ArrayBuffer} buffer - Video file buffer
 * @returns {Promise<{seiData: Array, mapPath: Array}>}
 */
async function extractSeiFromBuffer(buffer) {
    if (!window.DashcamMP4 || !window.DashcamHelpers) {
        return { seiData: [], mapPath: [] };
    }
    
    const { SeiMetadata } = await window.DashcamHelpers.initProtobuf();
    const mp4 = new window.DashcamMP4(buffer);
    return collectSei(mp4.parseFrames(SeiMetadata));
}

/** seiData and mapPath from parsed frames ({ timestamp, sei }). */
function collectSei(frames) {
    const seiData = [];
    const mapPath = [];
    // (every record of a frame: see DashcamMP4.recordsOf; frames made from the server's records have one each)
    const recordsOf = window.DashcamMP4?.recordsOf || ((f) => (f.sei ? [[f.timestamp, f.sei]] : []));
    for (const frame of frames) {
        for (const [timestampMs, sei] of recordsOf(frame)) {
            seiData.push({ timestampMs, sei });
            if (hasValidGps(sei)) {
                const lat = Number(sei.latitudeDeg ?? sei.latitude_deg);
                const lon = Number(sei.longitudeDeg ?? sei.longitude_deg);
                const apState = sei.autopilotState ?? sei.autopilot_state;
                const autopilot = apState != null && apState !== 0 && apState !== 'DISABLED';
                mapPath.push({ lat, lon, timestampMs, autopilot });
            }
        }
    }
    
    // MP4 samples are in decode order; lookups require presentation-time order.
    seiData.sort((a, b) => a.timestampMs - b.timestampMs);
    mapPath.sort((a, b) => a.timestampMs - b.timestampMs);
    return { seiData, mapPath };
}

/**
 * Web version (Sentry Manager): the server reads the clip from the share
 * and sends each frame's timestamp and raw telemetry record, so the browser
 * does not download the whole file a second time next to the video. The
 * records are decoded here exactly as extractSeiFromBuffer decodes them.
 * @param {string} filePath - Path of the clip on the server
 */
async function extractSeiFromServer(filePath, signal) {
    if (!window.DashcamHelpers) return { seiData: [], mapPath: [] };
    const { SeiMetadata } = await window.DashcamHelpers.initProtobuf();
    const response = await fetch(`/api/telemetry?path=${encodeURIComponent(filePath)}`, { credentials: 'same-origin', signal });
    if (!response.ok) throw new Error(`telemetry request failed (${response.status})`);
    const { frames } = await response.json();
    const out = collectSei((frames || []).map(([timestamp, record]) => {
        const bytes = Uint8Array.from(atob(record), (c) => c.charCodeAt(0));
        let sei = null;
        try {
            sei = SeiMetadata.decode(bytes);
        } catch {
            // undecodable record: the frame shows no telemetry, as in the desktop app
        }
        return { timestamp, sei };
    }));
    await onePedalScale(out.seiData, filePath);
    return out;
}

/** The accelerator as 0-1 in every record: some cars record 0-100, which one reading cannot tell (web/pedalScale.js). */
export async function onePedalScale(seiData, filePath) {
    const keyOf = (sei) => ['acceleratorPedalPosition', 'accelerator_pedal_position'].find((k) => sei?.[k]);
    try {
        const { pedalScale } = await import('/web/pedalScale.js');
        const percent = pedalScale(seiData.map(({ sei }) => Number(sei?.[keyOf(sei)]) || 0), filePath);
        for (const { sei } of seiData) {
            const key = keyOf(sei);
            if (key) sei[key] = percent(sei[key]) / 100;
        }
    } catch {
        // not loaded: the readings stay as recorded
    }
}

/**
 * Extract SEI telemetry from a File object
 * @param {File} file - Video File object
 * @returns {Promise<{seiData: Array, mapPath: Array}>}
 */
async function extractSeiFromFile(file) {
    const buffer = await file.arrayBuffer();
    const out = await extractSeiFromBuffer(buffer);
    await onePedalScale(out.seiData, file.webkitRelativePath || file.name);
    return out;
}

// Bounded LRU cache of parsed telemetry, keyed by source file identity.
// Without it, every segment switch re-reads and re-parses the whole MP4
// (seconds per clip). Each cached clip is roughly 0.5-1MB of SEI objects;
// the hard cap keeps the cache to a few MB no matter how long the session
// runs. Nothing mutates the cached arrays after extraction, so entries can
// be returned by reference.
const SEI_CACHE_MAX = 8;
const seiCache = new Map();
const seiInFlight = createInFlightDeduper();

function seiCacheKey(entry) {
    if (entry?.file?.isElectronFile && entry.file?.path) return entry.file.path;
    const f = entry?.file;
    if (f instanceof File) return `${f.name}|${f.size}|${f.lastModified}`;
    return null;
}

/**
 * Extract SEI telemetry from an entry (handles both File objects and Electron paths)
 * Results are cached (bounded LRU) so revisiting a recent segment is instant.
 * @param {Object} entry - Clip entry with file property
 * @param {string} seiType - SEI type identifier
 * @returns {Promise<{seiData: Array, mapPath: Array}>}
 */
export async function extractSeiFromEntry(entry, seiType, { signal } = {}) {
    if (!entry) return { seiData: [], mapPath: [] };

    const cacheKey = seiCacheKey(entry);
    if (cacheKey && seiCache.has(cacheKey)) {
        const hit = seiCache.get(cacheKey);
        // Refresh LRU order
        seiCache.delete(cacheKey);
        seiCache.set(cacheKey, hit);
        return waitWithSignal(Promise.resolve(hit), signal);
    }

    const load = async () => {
        // A completed result may have landed after this caller's first cache check.
        if (cacheKey && seiCache.has(cacheKey)) {
            const hit = seiCache.get(cacheKey);
            seiCache.delete(cacheKey);
            seiCache.set(cacheKey, hit);
            return hit;
        }

        let result = { seiData: [], mapPath: [] };

        if (globalThis.__SENTRY_WEB__ && entry.file?.isElectronFile && entry.file?.path) {
          try {
            result = await extractSeiFromServer(entry.file.path, signal);
          } catch (err) {
            if (err?.name === 'AbortError') throw err;
            console.warn('Failed to get telemetry from the server:', err);
            return { seiData: [], mapPath: [] }; // don't cache transient read failures
          }
        } else if (entry.file?.isElectronFile && entry.file?.path) {
          // If it's an Electron file with path, fetch via file:// protocol
          try {
            const fileUrl = filePathToUrl(entry.file.path);
            const response = await fetch(fileUrl);
            const buffer = await response.arrayBuffer();
            result = await extractSeiFromBuffer(buffer);
            await onePedalScale(result.seiData, entry.file.path);
          } catch (err) {
            console.warn('Failed to extract SEI from Electron file:', err);
            return { seiData: [], mapPath: [] }; // don't cache transient read failures
          }
        } else if (entry.file && entry.file instanceof File) {
            // Regular File object
            result = await extractSeiFromFile(entry.file);
        }

        if (cacheKey) {
            seiCache.set(cacheKey, result);
            if (seiCache.size > SEI_CACHE_MAX) {
                seiCache.delete(seiCache.keys().next().value);
            }
        }
        return result;
    };

    return seiInFlight.run(cacheKey, load, { signal });
}

/**
 * Find the closest SEI data for a given timestamp
 * @param {Array} seiData - Array of {timestampMs, sei} objects
 * @param {number} timestampMs - Target timestamp in milliseconds
 * @returns {Object|null} SEI data or null
 */
export function findSeiAtTime(seiData, timestampMs, maxStaleMs = 3000) {
    if (!seiData || !seiData.length) return null;

    // Binary search for the closest timestamp (data is sorted by timestampMs)
    let lo = 0, hi = seiData.length - 1;
    while (lo < hi) {
        const mid = (lo + hi + 1) >> 1;
        if (seiData[mid].timestampMs <= timestampMs) lo = mid;
        else hi = mid - 1;
    }

    // lo is now the last entry with timestampMs <= target.
    // Check if lo+1 is closer (if it exists).
    let closest = seiData[lo];
    if (lo + 1 < seiData.length) {
        const diffLo = Math.abs(seiData[lo].timestampMs - timestampMs);
        const diffHi = Math.abs(seiData[lo + 1].timestampMs - timestampMs);
        if (diffHi < diffLo) closest = seiData[lo + 1];
    }

    // Parked footage carries no telemetry SEI, so the nearest sample can be far
    // from this frame. Beyond maxStaleMs, report "no data" (null) so callers can
    // hide the dashboard instead of freezing a stale driving value.
    if (closest && Math.abs(closest.timestampMs - timestampMs) > maxStaleMs) return null;
    return closest?.sei || null;
}
