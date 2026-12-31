// What a Viewer says of a clip the browser could not play, by the clip's format. Never "convert
// it": a clip that is H.265 or AV1 is converted already (the Encoder skips it), and H.264 plays
// in every browser, so one that does not is most likely damaged.
//
//   import { cannotPlay } from '/web/codecWords.js';
//   note.textContent = cannotPlay(clip.codecs?.[camera]);   // plain text
//
// Ask fileAnswers() (web/camSync.js) first: a lost connection is neither.

const NAME = { h265: 'H.265', hevc: 'H.265', av1: 'AV1' };

/** codec: 'h264', 'h265', 'hevc', 'av1', or nothing when it is not known. */
export function cannotPlay(codec) {
  const name = NAME[String(codec || '').toLowerCase()];
  if (name) return `This browser cannot play ${name}. Open it in another browser or on another device, or download the file. If other ${name} clips do play here, this file may be damaged.`;
  return 'This clip cannot be played. The file may be damaged, or this browser cannot play it: try another browser or another device, or download the file.';
}
