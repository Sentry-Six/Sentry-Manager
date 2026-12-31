import { policyResult } from '/web/binResults.js';
import { ownedRender, scope } from '../../core.js';
import { esc } from '../../core.js';
import { plural, size as bytes, ago as when } from '../../format.js';
import { emptyLine, firstRunText, nextRunWords, ranText, BIN_WAITS } from '/web/cleanupNotes.js';
import { fillServerClock } from '/web/serverClock.js';
async function renderPage(page, ctx) {
  const { api, confirmDialog, toast } = ctx.scope;
  const { current, render } = ctx,
    $ = (id) => page.querySelector('#' + id);
  const v = current();
  let html = '';
  if (!v) {
    page.innerHTML = `${html}<div class="empty">Add a vehicle in Settings first.</div>`;
    return;
  }
  const { policy, preview } = await api(`/api/vehicles/${v.id}/policy`);
  // (the preview counts what the saved rule would move, also while it is off)
  const next = nextRunWords(policy, 'With these settings, the next run moves');
  html += `<div class="card"><h2>Retention for ${esc(v.name)}</h2>
      <p>Once a day, footage older than these days goes to the Recycle Bin. Protected clips are never touched, and nothing is erased for good until the Recycle Bin is emptied. Leave a box empty to keep that kind forever.</p>
      <form id="pol" style="margin-top:22px">
        <label class="setting-row" style="margin-bottom:18px">Run this policy every day<input type="checkbox" class="toggle-switch" role="switch" name="enabled"${policy.enabled ? ' checked' : ''}></label>
        <div class="keep">${['Recent', 'Sentry', 'Saved', 'Other'].map((c) => `<label class="field">Keep ${{ Recent: 'Driving', Sentry: 'Sentry', Saved: 'Saved', Other: 'other' }[c]} clips (days)<input class="input" type="number" min="1" max="3650" name="keep-${c}" value="${esc(policy.keepDays[c] ?? '')}" placeholder="forever"></label>`).join('')}</div>
        <div class="form" style="margin-top:16px"><label class="field">Run at (server time)<input class="input" type="time" name="runAt" value="${esc(policy.runAt)}"></label>
          <label class="field">Empty the Recycle Bin after (days)<input class="input" type="number" min="1" max="365" name="binDays" value="${esc(policy.binDays ?? '')}" placeholder="never: you empty it"></label>
          <label class="field">Keep the footage under (GB)<input class="input" type="number" min="1" step="any" name="maxGB" value="${esc(policy.maxGB ?? '')}" placeholder="no limit"></label></div>
        <p class="muted" data-server-clock hidden></p>
        <div class="note${preview.recordings && !next.off ? ' amber' : ''}">${preview.recordings ? `${next.text} ${plural(preview.recordings, 'recording')} (${bytes(preview.bytes)}) to the Recycle Bin.` : preview.known === false ? `The footage could not be read yet, so what would move is not known.${preview.reason ? ` ${esc(preview.reason)}` : ''}` : 'With these settings, nothing would be moved right now.'}
          ${policy.lastTryAt && policy.lastResult?.error ? `<br>The last try, ${when(policy.lastTryAt)}, did not run: ${esc(policy.lastResult.error)}` : policy.lastRunAt ? `<br>Last run ${when(policy.lastRunAt)}: ${policy.lastResult?.error ? esc(policy.lastResult.error) : `${esc(policyResult(policy.lastResult, bytes))}`}.${policy.lastResult?.binWaits ? BIN_WAITS : ''}` : policy.lastResult?.error ? `<br>The last try did not run: ${esc(policy.lastResult.error)}` : firstRunText(policy) ? `<br>${esc(firstRunText(policy))}` : ''}</div>
        <div class="form-actions"><button class="btn" type="button" id="pol-run">Run now</button><button class="btn solid" type="submit">Save policy</button></div>
      </form></div>`;
  page.innerHTML = html;
  void fillServerClock(page, { h24: () => ctx.state.h24 });
  const form = $('pol');
  const read = () => {
    const fd = new FormData(form);
    return {
      enabled: fd.get('enabled') === 'on',
      runAt: fd.get('runAt'),
      keepDays: Object.fromEntries(
        ['Recent', 'Sentry', 'Saved', 'Other'].map((c) => [c, fd.get(`keep-${c}`) || null]),
      ),
      binDays: fd.get('binDays') || null,
      maxGB: fd.get('maxGB') || null,
    };
  };
  // Only what was changed on this page is sent (and what it sent before): a change made on another
  // device since the page was opened is never undone.
  const loaded = read(),
    sent = new Set();
  const changes = () => {
    const now = read(),
      out = {},
      keepDays = {};
    for (const k of ['enabled', 'runAt', 'binDays', 'maxGB'])
      if (now[k] !== loaded[k] || sent.has(k)) out[k] = now[k];
    for (const c of Object.keys(now.keepDays))
      if (now.keepDays[c] !== loaded.keepDays[c] || sent.has(c)) keepDays[c] = now.keepDays[c];
    return Object.keys(keepDays).length ? { ...out, keepDays } : out;
  };
  const noteSent = (body) =>
    [...Object.keys(body), ...Object.keys(body.keepDays || {})].forEach((k) => sent.add(k));
  let running = null;
  form.oninput = form.onchange = () => running?.abort();
  form.onsubmit = async (e) => {
    e.preventDefault();
    running?.abort();
    try {
      const body = changes();
      noteSent(body);
      await api(`/api/vehicles/${v.id}/policy`, {
        method: 'PUT',
        body,
      });
      toast('Policy saved.');
      if (ctx.alive()) render();
    } catch (err) {
      toast(err.message, true);
    }
  };
  $('pol-run').onclick = async () => {
    if (running?.alive()) return;
    const { id, name } = v;
    if (current()?.id !== id) return;
    const flow = scope(() => [current()?.id, read()], { signal: ctx.scope.signal, alive: ctx.alive });
    running = flow;
    let saved = false;
    try {
      // (counted for the form as it is; nothing is saved before the yes)
      const body = changes();
      const p = await flow.api(`/api/vehicles/${id}/policy/preview`, { body, timeout: 30000 });
      if ((await flow.api('/api/auth/me')).role !== 'admin') return;
      const wanted = p.policy;
      if (p.preview.known === false) return toast('The footage could not be read yet, so nothing can be moved.', true);
      if (!p.preview.recordings && !wanted.binDays) return toast('Nothing to move right now.');
      if (
        !(await flow.confirmDialog({
          title: 'Run the policy now?',
          body: `<p>${esc(name || id)}</p>${p.preview.recordings ? `<p>${plural(p.preview.recordings, 'recording')} (${bytes(p.preview.bytes)}) will move to the Recycle Bin. You can restore them from there.</p>` : ''}${emptyLine(wanted.binDays)}${Object.keys(body).length ? '<p>Your changes on this page are also saved.</p>' : ''}`,
          ok: 'Run now',
          danger: !!wanted.binDays,
        }))
      )
        return;
      noteSent(body);
      const updated = await flow.api(`/api/vehicles/${id}/policy`, { method: 'PUT', body });
      saved = true;
      // Keep the previewed limits. Saving increments the revision.
      wanted.revision = updated.policy.revision;
      const out = await flow.api(`/api/vehicles/${id}/policy/run`, { body: { expect: wanted } });
      toast(out.lastResult ? policyResult(out.lastResult, bytes) : ranText(out.moved.length, wanted.binDays, out.binWaits, out), !!(out.binFailed || out.lastResult?.failedDeletes || out.lastResult?.error));
      if (ctx.alive()) render();
    } catch (err) {
      if (err.name === 'AbortError') return;
      flow.toast(err.message, true);
      // (refused after the save: the form shows the policy as it is now)
      if (saved && ctx.alive()) render();
    } finally {
      flow.abort();
      if (running === flow) running = null;
    }
  };
  return () => {
    form.oninput = form.onchange = null;
    running?.abort();
  };
}

export const render = ownedRender(renderPage);
