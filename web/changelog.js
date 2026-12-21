// What's new, the same in every interface: the data and the "once per
// account" rule; each interface draws the window in its own look.
//
// GET /api/changelog (any signed-in account) answers
//   { current, seen, unseen: [N...], builds: [{ build, date, title, changes: [{ type, text }] }] }
// newest first. `unseen` are the builds this account has not been shown yet
// (kept on the server in the account's record, so a phone and a PC agree):
// the ones newer than the last it saw, or this build's alone before the first.
// POST /api/changelog/seen { build } records that it has seen up to `build`.
//
//   import { whatsNewOnce, loadChangelog, markSeen, TYPE_LABELS, buildHeading } from '/web/changelog.js';
//   whatsNewOnce((builds) => openMyDialog(builds));          // after sign-in: at most once per update
//   const { builds } = await loadChangelog(); openMyDialog(builds, { all: true });   // the Changelog link
//
// Text is plain: the caller escapes it (escapeHtml below) or sets textContent.

const HEADERS = { 'X-Requested-With': 'sentry-six-manager' };

/** How each kind of change is named, and a one-character mark for it. */
export const TYPE_LABELS = { new: 'New', improved: 'Improved', fixed: 'Fixed', security: 'Security' };
export const TYPE_MARKS = { new: '✦', improved: '↑', fixed: '✓', security: '🔒' };
export const TYPES = Object.keys(TYPE_LABELS);

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/** "Nov 28, 2026" from "2026-11-28", or ''. */
export function changelogDate(day) {
  const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(String(day || ''));
  return m && Number(m[2]) >= 1 && Number(m[2]) <= 12 ? `${MONTHS[Number(m[2]) - 1]} ${Number(m[3])}, ${m[1]}` : '';
}

/** "Build 172" (or "Coming next" for the waiting entry of a copy built from source). */
export function buildHeading(b) {
  return Number.isSafeInteger(b?.build) ? `Build ${b.build}` : 'Coming next';
}

/** The changes of one build, by kind in a fixed order: [{ type, label, items: [text] }]. */
export function groupChanges(b) {
  return TYPES.map((t) => ({ type: t, label: TYPE_LABELS[t], mark: TYPE_MARKS[t], items: (b?.changes || []).filter((c) => c.type === t).map((c) => String(c.text || '')) })).filter((g) => g.items.length);
}

export function escapeHtml(s) {
  return String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
}

/** The changelog; throws on a failed read (the caller says so). */
export async function loadChangelog({ signal } = {}) {
  const res = await fetch('/api/changelog', { credentials: 'same-origin', headers: HEADERS, signal });
  if (!res.ok) throw new Error(res.status === 401 ? 'Sign in again to see what is new.' : 'The changelog could not be read.');
  const v = await res.json();
  return { current: v.current ?? null, seen: v.seen ?? null, unseen: Array.isArray(v.unseen) ? v.unseen : [], builds: Array.isArray(v.builds) ? v.builds : [] };
}

/** Records that this account has seen the changes up to `build`. Never throws. */
export async function markSeen(build) {
  if (!Number.isSafeInteger(build) || build < 1) return false;
  try {
    const res = await fetch('/api/changelog/seen', { method: 'POST', credentials: 'same-origin', headers: { ...HEADERS, 'Content-Type': 'application/json' }, body: JSON.stringify({ build }) });
    return res.ok;
  } catch {
    return false;
  }
}

let asked = false;

/**
 * After sign-in: when this account has builds it has not been shown, calls
 * `show(builds)` once (newest first) and records them as seen, so the window
 * comes up once per update, on whichever device signs in first. Not inside a
 * page shown within another (the Encoder tab). Resolves to whether it showed.
 */
export async function whatsNewOnce(show) {
  try {
    if (window.top !== window.self) return false;
  } catch {
    return false;
  }
  if (asked) return false;
  asked = true;
  let data;
  try {
    data = await loadChangelog();
  } catch {
    return false;
  }
  const want = new Set(data.unseen);
  const builds = data.builds.filter((b) => want.has(b.build));
  if (!builds.length) return false;
  try {
    show(builds, data);
  } finally {
    // seen once it is shown: closing it, reloading or another device never brings it back
    await markSeen(Math.max(...builds.map((b) => b.build)));
  }
  return true;
}
