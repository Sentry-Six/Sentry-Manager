/**
 * Map provider registry: the single source of truth for every MapLibre GL
 * map in the app (the Viewer map and the Advanced Editor minimap preview).
 *
 * Loaded as a classic <script> in index.html, where it exposes
 * `window.MapProviders` (classic scripts run before ES modules, so module
 * code can rely on the global), and via require() in Node for tests.
 *
 * One provider, as in SentryUSB, Sentry Connect and Sentry Cloud: the Sentry
 * Six map server (tiles.sentryusb.com, VersaTiles OpenStreetMap maps),
 * "colorful" by day and "sentry-dark" by night. Shortbread schema. When the
 * server does not answer, the map shows its plain background with the
 * routes and markers on top; no other map server is asked.
 *
 * Saved ids from earlier builds ('openfreemap', 'google-satellite', and
 * 'google' / 'osm' from the Leaflet days) resolve to it.
 */
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) {
    module.exports = api;
  }
  if (root && typeof root === 'object') {
    root.MapProviders = api;
  }
})(typeof self !== 'undefined' ? self : this, function () {
  const SENTRY_SIX = 'https://tiles.sentryusb.com';

  const PROVIDERS = {
    'sentry-six': {
      id: 'sentry-six',
      label: 'Sentry Six',
      vector: true,
      styles: {
        light: SENTRY_SIX + '/assets/styles/colorful/style.json',
        dark: SENTRY_SIX + '/assets/styles/sentry-dark/style.json'
      }
    }
  };

  const DEFAULT_PROVIDER_ID = 'sentry-six';
  const SENTRY_SIX_HOST = SENTRY_SIX;
  // The styles' own background colours: shown under the routes while a style loads and,
  // as the whole map, when the server does not answer (as SentryUSB and Sentry Connect).
  const BACKGROUNDS = { light: '#f8f4f0', dark: '#141c21' };

  // Settings key + default for the map-labels toggle (Settings → Map → "Map
  // Labels").
  const LABELS_SETTING_KEY = 'mapLabels';
  const DEFAULT_LABELS_ENABLED = true;

  // Labels are curated, not all-or-nothing (as on Sentry Drive's map): only
  // place names (cities, neighbourhoods) and road names and shields show;
  // points of interest, water names, airports and one-way arrows stay off.
  // With labels off, no symbol layer shows at all.
  // (the Shortbread names of the Sentry Six maps)
  const CURATED_LABEL_SOURCE_LAYERS = ['place_labels', 'street_labels', 'street_labels_points'];

  function getProvider(id) {
    return PROVIDERS[id] || PROVIDERS[DEFAULT_PROVIDER_ID];
  }

  /**
   * The MapLibre style URL of the map, light or dark.
   * @param {string} id - Provider id (any: there is one map)
   * @param {{dark?: boolean}} [opts]
   * @returns {string} style URL
   */
  function getStyle(id, opts) {
    const p = getProvider(id);
    return (opts && opts.dark) ? p.styles.dark : p.styles.light;
  }

  /**
   * The style shown when the map server does not answer: its background only, so the
   * app's routes and markers still draw.
   * @param {{dark?: boolean}} [opts]
   * @returns {Object} style object
   */
  function getBackgroundStyle(opts) {
    const bg = (opts && opts.dark) ? BACKGROUNDS.dark : BACKGROUNDS.light;
    return { version: 8, sources: {}, layers: [{ id: 'background', type: 'background', paint: { 'background-color': bg } }] };
  }

  /**
   * Whether a style layer should be visible under the label setting. Symbol
   * layers follow it; 3D buildings never show; lines, fills and imagery do.
   * @param {{type: string, 'source-layer'?: string}} layer
   * @param {boolean} labelsEnabled
   * @returns {boolean}
   */
  function isLayerVisible(layer, labelsEnabled) {
    if (!layer) return true;
    // A flat map, as before: 3D buildings show their walls towards the
    // panel's edges even looking straight down.
    if (layer.type === 'fill-extrusion') return false;
    if (layer.type !== 'symbol') return true;
    if (!labelsEnabled) return false;
    return CURATED_LABEL_SOURCE_LAYERS.indexOf(layer['source-layer']) !== -1;
  }

  return {
    PROVIDERS,
    DEFAULT_PROVIDER_ID,
    SENTRY_SIX_HOST,
    BACKGROUNDS,
    LABELS_SETTING_KEY,
    DEFAULT_LABELS_ENABLED,
    getProvider,
    getStyle,
    getBackgroundStyle,
    isLayerVisible
  };
});
