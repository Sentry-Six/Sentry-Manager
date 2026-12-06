// What the Recycle Bin page shows: an empty bin is only its message (and the
// result of the last restore or delete); the toolbar, summary and filters
// appear once there is something to act on, or while an action runs.
export function binView({ count = 0, visible = 0, reason = '', busy = false } = {}) {
  const empty = count === 0 && !busy;
  return {
    empty,
    toolbar: !empty,
    summary: !empty,
    filters: count > 0,
    noMatch: count > 0 && reason !== '' && visible === 0,
  };
}
