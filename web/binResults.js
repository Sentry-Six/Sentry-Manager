// Presentation of the server's completed file operations, shared by the Manager interfaces.
const number = (n) => Number(n || 0).toLocaleString();
const restoreUrl = id => '/api/bin/' + encodeURIComponent(id) + '/restore';
const putBackLabel = 'Put back in Footage';

export function restoreResult(results) {
  const sum = key => results.reduce((n, r) => n + Number(r[key] || 0), 0);
  const restored = sum('restored');
  const safe = results.some(r => r.protected) ? ' Restored recordings are protected from cleanup.' : '';
  const remaining = sum('remaining');
  const reasons = [
    sum('conflicts') && `${number(sum('conflicts'))} name conflicts`,
    sum('missing') && `${number(sum('missing'))} missing`,
    sum('accessErrors') && 'Folder access failed',
    ...results.flatMap(r => (r.copies || []).map(p => 'Verified copy at ' + p + '. The original remains held in the Recycle Bin')),
    ...new Set(results.map(r => r.error).filter(Boolean)),
  ].filter(Boolean);
  return { text: `Restored ${number(restored)} file${restored === 1 ? '' : 's'}, ${number(remaining)} remaining.${safe}${reasons.length ? ' ' + reasons.join('. ') + '.' : ''}`, bad: !!remaining || !!reasons.length };
}

export async function restoreItem(api, id, { single = true, signal } = {}) {
  const url = restoreUrl(id);
  const first = await api(url, { body: {}, signal });
  if (single && !signal?.aborted && (first.conflicts || first.alternateAvailable) &&
      window.confirm('The original name could not be used. Restore the remaining files in new subfolders, keeping the original filenames?')) {
    const next = await api(url, { body: { alternate: true }, signal });
    return { ...next, restored: (first.restored || 0) + (next.restored || 0) };
  }
  return first;
}

export function moveResult(out) {
  const partial = out.partial || [];
  const reasons = [...new Set((out.skipped || []).map(s => s.message || s.reason))];
  return `${number(out.moved?.length)} moved, ${number(out.skipped?.length)} skipped, ${number(partial.length)} partial.` +
    (reasons.length ? ' ' + reasons.join('. ') : '') +
    (out.stopped ? ' Stopped: ' + out.stopped : '');
}

export function showMove(out) {
  if (out.partial?.length) {
    const dialog = document.createElement('dialog');
    const heading = document.createElement('h2');
    heading.textContent = 'Recordings held in the Recycle Bin';
    dialog.append(heading);
    for (const part of out.partial) {
      const p = document.createElement('p'), link = document.createElement('a');
      const status = document.createElement('span');
      status.setAttribute('role', 'status');
      status.textContent = part.message;
      link.href = '#/bin?item=' + encodeURIComponent(part.itemId);
      link.textContent = 'View bin item ' + part.itemId;
      link.onclick = () => dialog.close();
      const putBack = document.createElement('button');
      putBack.type = 'button';
      putBack.textContent = putBackLabel;
      putBack.onclick = async () => {
        if (putBack.disabled) return;
        putBack.disabled = true;
        status.textContent = 'Putting files back in Footage…';
        try {
          const response = await fetch(restoreUrl(part.itemId), {
            method: 'POST', credentials: 'same-origin',
            headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'sentry-six-manager' },
            body: '{}',
          });
          const result = await response.json().catch(() => null);
          if (!response.ok) throw new Error(result?.error || response.statusText);
          if (!Number.isSafeInteger(result?.restored) || !Number.isSafeInteger(result?.remaining)) {
            throw new Error('Could not confirm the restore. Check the bin item.');
          }
          const outcome = restoreResult([result]);
          status.textContent = outcome.text;
          if (!outcome.bad) {
            link.hidden = putBack.hidden = true;
            return;
          }
        } catch (e) {
          status.textContent = e.message;
        }
        putBack.disabled = false;
      };
      p.append(status, ' ', putBack, ' ', link);
      dialog.append(p);
    }
    const button = document.createElement('button');
    button.textContent = 'Close';
    button.onclick = () => dialog.close();
    dialog.append(button);
    dialog.onclose = () => dialog.remove();
    document.body.append(dialog);
    dialog.showModal();
  }
  return moveResult(out);
}

export function policyResult(result, bytes) {
  if (!result) return '';
  const parts = [`${number(result.moved)} moved, ${number(result.skipped)} skipped, ${number(result.partial)} partial.`];
  if (result.binWaits) parts.push('Old items in the Recycle Bin will wait until the server has run for a day because its date jumped or it was off for days.');
  if (result.blocked) parts.push(`${number(result.blocked)} blocked by folder access or sharing.`);
  if (result.overLimitBytes) parts.push(`Active footage is still ${bytes(result.overLimitBytes)} over the limit.`);
  if (result.emptied != null) parts.push(`${number(result.emptied)} bin items permanently deleted. ${number(result.failedDeletes)} failed.`);
  parts.push(...(result.blockedReasons || []));
  if (result.deleteError) parts.push(result.deleteError);
  if (result.error) parts.push(result.error);
  return parts.join(' ');
}

export function deleteVerification(results) {
  const checks = [];
  for (const [key, method] of [['metadata', 'metadata'], ['sha256', 'SHA-256']]) {
    const count = results.reduce((sum, result) => sum + Number(result.verification?.[key] || 0), 0);
    if (count) checks.push(`${number(count)} file${count === 1 ? '' : 's'} using ${method}`);
  }
  const verified = checks.length ? ' Verified ' + checks.join(' and ') + '.' : '';
  const waiting = results.some(result => result.readerHeld > 0);
  return verified + (waiting ? ' Space used by open files returns when the last reader closes.' : '');
}

export function emptyResult(out, bytes) {
  return `${number(out.deleted)} items deleted. ${bytes(out.bytes)} of files removed. ${number(out.failed)} failed. ${number(out.remaining)} remaining.${deleteVerification([out])}${out.error ? ' ' + out.error : ''}`;
}

export function describeRows(container, items) {
  const selected = new URLSearchParams(location.hash.split('?')[1]).get('item');
  const byId = new Map(items.map(i => [i.id, i]));
  for (const row of container.querySelectorAll('[data-item],[data-bin-row],li[data-id]')) {
    const item = byId.get(row.dataset.item || row.dataset.binRow || row.dataset.id);
    if (!item) continue;
    const label = row.querySelector('b');
    if (!label) continue;
    if (item.reason === 'encoder-backup') label.textContent = item.label;
    const note = document.createElement('div');
    note.className = 'small';
    if (item.held) {
      const loc = item.locations || {};
      if ((loc.footage && loc.bin) || item.files?.some(f => f.pending)) {
        const restore = row.querySelector('[data-restore]');
        if (restore) restore.textContent = putBackLabel;
      }
      const summary = document.createElement('summary');
      summary.textContent = `Held from expiry · ${number(loc.footage)} files in Footage, ${number(loc.bin)} in the Recycle Bin, ${number(loc.unknown)} unconfirmed`;
      const details = document.createElement('details');
      details.append(summary);
      for (const f of item.files || []) {
        const entry = document.createElement('div');
        entry.textContent = `${f.rel} · ${f.location || 'unknown'}${f.claimRel ? ' · ' + f.claimRel : ''}${f.copyTo ? ' · Alternate copy location: ' + f.copyTo : ''}`;
        entry.style.overflowWrap = 'anywhere';
        details.append(entry);
      }
      note.append(details);
      const pending = (item.files || []).filter(f => f.proofPending).length;
      if (pending) {
        const status = document.createElement('div');
        status.textContent = `Waiting for SHA-256 on ${number(pending)} file${pending === 1 ? '' : 's'}. Delete forever checks metadata for each file still waiting.`;
        note.append(status);
      }
    } else if (item.binDays) {
      note.textContent = `${item.scheduled ? 'Scheduled cleanup' : 'Running cleanup manually'} can permanently delete this item after ${number(item.binDays)} days.`;
    } else { note.textContent = 'Automatic expiry is off.'; }
    label.parentElement.querySelector('[data-bin-status]')?.remove();
    note.dataset.binStatus = '';
    label.insertAdjacentElement('afterend', note);
    if (item.id === selected) {
      row.tabIndex = -1;
      row.focus({ preventScroll: true });
      row.scrollIntoView({ block: 'center' });
      const details = note.querySelector('details');
      if (details) details.open = true;
    }
  }
}

export function readOnlyBin(...containers) {
  const actions = '[data-restore],[data-delete],[data-del],#b-restore,#b-empty,#empty,#bin-empty,#bin-restore-sel,input[type="checkbox"]';
  for (const container of containers) {
    for (const control of container.querySelectorAll(actions)) {
      control.hidden = true;
      control.disabled = true;
      if (control.style) control.style.display = 'none';
    }
  }
}
