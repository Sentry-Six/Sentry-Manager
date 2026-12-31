// What a Sentry or Saved event was, in plain words, the same on every page: why the car kept it
// (the reason in Tesla's event.json) and which camera noticed it.
//
//   import { eventText, reasonText } from '/web/eventWords.js';
//   eventText(rec.event)              // "Something moved near the car · seen by Right repeater"
//   eventText(rec.event, CAM_NAME)    // the same with the interface's own camera names
//   reasonText(rec.event?.reason)     // "Something moved near the car"
//
// All are plain text: escape it before it goes into HTML.

const REASON = {
  sentry_aware_object_detection: 'Something moved near the car',
  sentry_aware_accel: 'The car was bumped or moved',
  sentry_locked_handle_pulls: 'A door handle was pulled',
  user_interaction_dashcam_icon_tapped: 'Saved from the screen',
  user_interaction_dashcam_launcher_action_tapped: 'Saved from the screen',
  user_interaction_dashcam_panel_save: 'Saved from the screen',
  user_interaction_dashcam: 'Saved from the screen',
  user_interaction_honk: 'Saved with the horn',
  vehicle_auto_emergency_braking: 'The car braked by itself in an emergency',
  collision: 'A collision was noticed'
};

/** The reason in plain words; one not known here as the car wrote it, without the underscores. '' for none. */
export function reasonText(reason) {
  const r = String(reason ?? '').trim();
  if (Object.hasOwn(REASON, r)) return REASON[r];
  return r.replace(/[_-]+/g, ' ').replace(/^\w/, (c) => c.toUpperCase());
}

// event.json's camera number (the same table as the built-in Viewer's, eventMarkers.js)
const CAMERA = {
  0: 'front', 1: 'front', 2: 'front', 3: 'left_pillar', 4: 'right_pillar',
  5: 'left_repeater', 6: 'right_repeater', 7: 'back'
};
const NAME = { front: 'Front', back: 'Rear', left_repeater: 'Left repeater', right_repeater: 'Right repeater', left_pillar: 'Left pillar', right_pillar: 'Right pillar' };

/**
 * The camera that noticed a Sentry event ('right_repeater'), '' when it is not known. Never for
 * an event someone saved: the number in those is no camera that saw anything.
 */
export function eventCamera(event) {
  if (!String(event?.reason ?? '').startsWith('sentry_')) return '';
  const n = String(event.camera ?? '').trim();
  return Object.hasOwn(CAMERA, n) ? CAMERA[n] : '';
}

/** The event in one line: why, and for a Sentry event which camera saw it. '' without a reason. names: camera -> name. */
export function eventText(event, names = NAME) {
  const why = reasonText(event?.reason);
  const camera = why && eventCamera(event);
  return camera ? `${why} · seen by ${names[camera] || NAME[camera]}` : why;
}
