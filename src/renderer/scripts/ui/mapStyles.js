/**
 * Map Styles Manager
 *
 * Owns the style every MapLibre map in this window shows (the Viewer map and
 * the Advanced Editor minimap preview), light or dark and with or without
 * labels. The map comes from the shared registry in src/shared/mapProviders.js
 * (window.MapProviders): the Sentry Six map server, as in the other Sentry Six
 * apps.
 *
 * When the server's style cannot be loaded (no internet, the server down),
 * the maps show its plain background for the rest of the session, with the
 * routes and markers drawn on top, as SentryUSB and Sentry Connect do. No
 * other map server is asked. A reload tries the server again.
 */

// Maps registered for live style swapping: Map<maplibregl.Map, {key}>
const registeredMaps = new Map();

let labelsEnabled = null;        // resolved from settings (null until loaded)
let settingLoadPromise = null;
// the server's style did not load: the background stands in for it
let offline = false;

function registry() {
    return window.MapProviders;
}

function loadSettings() {
    if (!settingLoadPromise) {
        settingLoadPromise = (async () => {
            try {
                const savedLabels = await window.electronAPI?.getSetting?.(registry().LABELS_SETTING_KEY);
                labelsEnabled = (savedLabels === undefined || savedLabels === null)
                    ? registry().DEFAULT_LABELS_ENABLED
                    : !!savedLabels;
            } catch {
                labelsEnabled = registry().DEFAULT_LABELS_ENABLED;
            }
            // Start in the saved light/dark style rather than swapping to it
            // when script.js reads the same setting a moment later.
            try {
                if (await window.electronAPI?.getSetting?.('mapDarkMode') === true) window._mapDarkMode = true;
            } catch { /* light */ }
            // (a provider saved by an earlier build, OpenFreeMap or Google Satellite, is
            // not read: there is one map now)
        })();
    }
    return settingLoadPromise;
}

/**
 * Read the saved map choices before there is a map (it is made for the first
 * clip with GPS), so Settings shows them and the map starts in them.
 */
export function loadMapChoices() {
    return loadSettings();
}

/** Whether map labels are currently enabled (resolved setting, or default). */
export function getMapLabelsEnabled() {
    return labelsEnabled === null ? registry().DEFAULT_LABELS_ENABLED : labelsEnabled;
}

/**
 * Toggle map labels: persist, then show or hide the label layers on every
 * live map (no style reload needed).
 * @param {boolean} enabled
 */
export async function setMapLabels(enabled) {
    labelsEnabled = !!enabled;
    try {
        await window.electronAPI?.setSetting?.(registry().LABELS_SETTING_KEY, labelsEnabled);
    } catch (err) {
        console.warn('[MAP] Failed to persist map labels setting:', err);
    }
    for (const map of registeredMaps.keys()) applyLabels(map);
}

/** The map shown: always the Sentry Six map server. */
export function getEffectiveProviderId() {
    return registry().DEFAULT_PROVIDER_ID;
}

/** Whether the maps show only the background because the server did not answer. */
export function isMapOffline() {
    return offline;
}

function isDark() {
    return !!(typeof window !== 'undefined' && window._mapDarkMode);
}

// Show or hide the style's label layers by the label setting. The app's own
// layers ("sx-…") are never touched.
function applyLabels(map) {
    let layers;
    try { layers = map.getStyle()?.layers || []; } catch { return; }
    const on = getMapLabelsEnabled();
    for (const layer of layers) {
        if (layer.id.startsWith('sx-')) continue;
        const visible = registry().isLayerVisible(layer, on);
        const want = visible ? 'visible' : 'none';
        if ((layer.layout?.visibility || 'visible') !== want) {
            try { map.setLayoutProperty(layer.id, 'visibility', want); } catch { /* layer gone mid-swap */ }
        }
    }
}

function applyStyle(map, entry, force) {
    const dark = isDark();
    const key = `${offline}|${dark}`;
    if (!force && entry.key === key) return;
    entry.key = key;
    const style = offline ? registry().getBackgroundStyle({ dark }) : registry().getStyle(registry().DEFAULT_PROVIDER_ID, { dark });
    entry.pendingStyle = typeof style === 'string' ? style : null;
    try {
        map.setStyle(style, { diff: false });
    } catch (err) {
        console.warn('[MAP] Failed to set map style:', err);
    }
}

function watchMapForFailure(map, entry) {
    map.on('style.load', () => { entry.pendingStyle = null; applyLabels(map); });
    map.on('error', e => {
        const url = String(e?.error?.url || '');
        console.warn('[MAP]', e?.error?.message || e);
        // Only the style itself decides: without it nothing draws, not even the routes.
        // A tile that fails leaves the style's background in its place. (A style answered
        // with something that is not one, a captive portal's page, fails with no address.)
        const styleFailed = entry.pendingStyle && (url === entry.pendingStyle || (!url && !e?.sourceId));
        if (!offline && styleFailed && registeredMaps.get(map) === entry) {
            offline = true;
            console.warn('[MAP] The Sentry Six map server did not answer: showing its background with the routes for this session');
            applyEffectiveStyleToAllMaps();
        }
    });
}

function applyEffectiveStyleToAllMaps() {
    for (const [map, entry] of registeredMaps) applyStyle(map, entry, false);
}

/**
 * Apply the current light/dark choice to every registered map (e.g. after a
 * dark-mode change). Exposed for script.js.
 */
export function refreshMapStyles() {
    applyEffectiveStyleToAllMaps();
}

/**
 * Give a MapLibre map the current style and keep it registered for live
 * swaps (dark mode, or the server not answering). The style is set once the
 * saved settings have loaded.
 * @param {maplibregl.Map} map
 */
export function attachMapStyle(map) {
    const entry = { key: null, pendingStyle: null };
    registeredMaps.set(map, entry);
    watchMapForFailure(map, entry);
    loadSettings().then(() => {
        if (!registeredMaps.has(map)) return; // detached before setting loaded
        applyStyle(map, entry, true);
    });
}

/** Unregister a map (call before map.remove()). */
export function detachMapStyle(map) {
    registeredMaps.delete(map);
}
