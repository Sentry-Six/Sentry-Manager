import { ownedRender } from '../core.js';
import { esc, act } from '../core.js';
import { describeJob, jobProgress } from '../jobs.js';
import { plural, dayLabel, dayKey, timeLabel, duration, size } from '../format.js';
import { icon } from '../icons.js';
import { jobDownloads } from '/web/exportPanel.js';
import { follow, counts, ACTIVE, PAUSED, STATE_WORDS, Pace, workingMs, hardwareLabel, notePause, pausing } from '../convert.js';
async function renderPage(el, ctx) {
  const { api, confirmDialog, toast, invoke } = ctx.scope;
  const { current, state, alive } = ctx;
  const admin = (await api('/api/auth/me')).role === 'admin';
  const v = current();
  let stopped = false,
    busy = false,
    jobs = [],
    downloads = {}, // the finished exports' download links, by job
    speed = {},
    snapshot = null,
    encoder = null,
    shown = false;
  const pace = new Pace(),
    valid = () => alive() && !stopped;
  function draw() {
    if (!valid()) return;
    const running = jobs.filter((j) => ['running', 'waiting', 'paused'].includes(j.status)),
      history = jobs.filter((j) => !running.includes(j));
    const mine =
      snapshot &&
      v &&
      (snapshot.config?.vehicleId === v.id ||
        [v.root, v.studioRoot].includes(snapshot.config?.sourceRoot)) &&
      ACTIVE.has(snapshot.state)
        ? snapshot
        : null;
    const c = mine ? counts(mine) : null,
      p = mine ? pace.read(mine) : null;
    const hardware = mine ? hardwareLabel(mine, encoder) : '';
    const row = (j) => {
      const d = describeJob(j, snapshot),
        progress = jobProgress(j);
      return `<article class="card row">${d.status === 'running' && !progress ? '<span class="spinner" aria-label="Running"></span>' : icon(d.icon)}<div class="grow"><h3>${esc(d.title)}</h3><p class="${d.status === 'failed' ? 'bad' : ''}">${esc(d.outcome)}</p>${Number.isFinite(j.energy?.wh) ? `<p>${j.energy.wh < 1000 ? j.energy.wh.toFixed(1) + ' Wh' : (j.energy.wh / 1000).toFixed(1) + ' kWh'}${Number.isFinite(j.energy.avgW) ? ' · average ' + Math.round(j.energy.avgW) + ' W' : ''}${Number.isFinite(j.energy.cost) ? ' · about ' + esc(state.power?.currency || '$') + j.energy.cost.toFixed(2) : ''}</p>` : ''}${progress ? `<progress max="100" value="${progress.pct}" aria-label="Export progress"></progress><p>${esc(progress.text)} rendered · ${progress.pct}%</p>` : ''}${downloads[j.id] ? `<p>${downloads[j.id]}</p>` : ''}</div><div><span class="${d.status === 'failed' ? 'bad' : ''}">${esc(d.statusText)}</span><p><time>${timeLabel(j.startedAt, state.h24)}</time>${j.finishedAt && j.status !== 'interrupted' ? ' · ' + duration((j.tookMs ?? j.finishedAt - j.startedAt) / 60000) : ''}</p></div></article>`;
    };
    const groups = new Map();
    for (const j of history) {
      const day = dayKey(new Date(j.startedAt || Date.now()));
      if (!groups.has(day)) groups.set(day, []);
      groups.get(day).push(j);
    }
    el.innerHTML = `<div class="toolbar"><span class="grow"></span>${admin ? `<button data-clear ${!history.length ? 'disabled' : ''}>Clear finished</button>` : ''}</div>${running.length || mine || speed.running ? '<h2>Now</h2>' : '<p>Nothing running right now</p>'}${mine ? `<section class="card"><h3>Converting ${esc(v.name)}</h3><p>${PAUSED.has(mine.state) ? `${STATE_WORDS[mine.state]}${mine.state === 'paused_network' && pausing(mine) ? '; it pauses once it is back' : ''}` : pausing(mine) ? 'Pausing: the clips in progress finish first' : esc(hardware || 'Preparing the encoder')} · started ${timeLabel(mine.createdAt, state.h24)}</p>${c.total ? `<progress value="${c.done}" max="${c.total}" aria-label="Conversion progress"></progress><p>${Number(c.done || 0).toLocaleString()} of ${plural(c.total, 'clip')} · ${Math.round((100 * c.done) / c.total)}%</p>` : '<p>Looking for clips…</p>'}${p.leftMs != null && !PAUSED.has(mine.state) ? `<p>About ${duration(p.leftMs / 60000)} left</p>` : ''}${Number.isFinite(mine.counters?.savedBytes) ? `<p>${size(mine.counters.savedBytes)} saved so far</p>` : ''}${p.perMinute && !PAUSED.has(mine.state) ? `<p>${p.perMinute.toFixed(1)} clips/min</p>` : ''}${mine.discoveryComplete === false ? '<p>Still looking for clips; the total may grow.</p>' : ''}<div class="row">${admin ? `<button data-command="${mine.state === 'paused' ? 'resume' : 'pause'}" ${pausing(mine) ? 'disabled' : ''}>${mine.state === 'paused' ? 'Resume' : pausing(mine) ? 'Pausing…' : 'Pause'}</button><button data-command="cancel">Stop</button>` : ''}<a href="#/encoder">Open Encoder</a></div></section>` : ''}${speed.running ? `<section class="card"><h3>Indexing speed data</h3>${speed.total ? `<progress value="${speed.done}" max="${speed.total}"></progress><p>${Number(speed.done || 0).toLocaleString()} of ${plural(speed.total, 'clip')} read</p>` : '<p>Reading clips…</p>'}${speed.day ? `<p>Working on ${dayLabel(speed.day)}</p>` : ''}</section>` : ''}${running
      .filter((j) => !mine || j.type !== 'conversion')
      .map(row)
      .join(
        '',
      )}${[...groups].map(([day, list]) => `<h2>${dayLabel(day)}</h2>${list.map(row).join('')}`).join('')}`;
    el.onclick = act(async (e) => {
      const b = e.target.closest('button');
      if (!b || !admin) return;
      if (b.hasAttribute('data-clear')) {
        const body = v ? { vehicle: v.id } : {};
        const preview = await api('/api/jobs/clear', {
          body: { ...body, preview: true },
        });
        if (!preview.jobs) return;
        if (
          !(await confirmDialog({
            title: 'Clear finished jobs?',
            body: `<p>${plural(preview.jobs, 'finished job')} leave the list. Running, waiting and paused jobs stay. Footage, converted files and the Encoder's recovery records are not touched.</p>`,
            ok: 'Clear finished',
          }))
        )
          return;
        await api('/api/jobs/clear', { body: { ...body, confirm: true } });
        await load();
      }
      if (b.dataset.command && mine) {
        if (
          b.dataset.command === 'cancel' &&
          !(await confirmDialog({
            title: 'Stop converting?',
            body: '<p>Finished clips stay converted. Clips in progress stop at a safe point.</p>',
            ok: 'Stop',
            danger: true,
          }))
        )
          return;
        // (noted once the server took it: a refused Pause leaves the button to try again)
        await invoke(b.dataset.command, { jobId: mine.id });
        notePause(mine.id, b.dataset.command === 'pause');
        draw();
      }
    });
  }
  async function load() {
    if (!valid() || busy) return;
    busy = true;
    try {
      const [j, s, stats] = await Promise.all([
        api('/api/jobs' + (v ? '?vehicle=' + encodeURIComponent(v.id) : '')),
        api('/api/speeds/status'),
        api('/api/stats').catch(() => ({})),
      ]);
      // The server includes this vehicle's jobs and shared server jobs.
      const list = j.jobs || [];
      const links = await jobDownloads(list);
      if (!valid()) return;
      jobs = list;
      downloads = links;
      speed = s;
      encoder = stats.encoder;
      shown = true;
      draw();
    } catch (e) {
      if (e?.name === 'AbortError' || !valid()) return;
      if (shown) toast(e.message, true);
      else {
        // nothing to show yet: why, with Try again (it also tries again by itself)
        el.innerHTML = `<div class="card"><p>${esc(e.message)}</p><div class="form-actions"><button class="btn solid" data-again>Try again</button></div></div>`;
        el.querySelector('[data-again]').onclick = () => load();
      }
    } finally {
      busy = false;
    }
  }
  await load();
  if (!valid()) return () => {};
  const stop = admin ? follow((s) => {
      snapshot = s;
      // (until the jobs come, the reason they did not stays on screen)
      if (shown) draw();
    }, ctx.scope) : null,
    // (a hidden tab asks nothing, so the server's monitor can rest; it catches up when shown)
    timer = setInterval(() => {
      if (!document.hidden) load();
    }, 5000),
    visible = () => {
      if (!document.hidden) load();
    };
  document.addEventListener('visibilitychange', visible);
  return () => {
    stopped = true;
    stop?.();
    clearInterval(timer);
    document.removeEventListener('visibilitychange', visible);
  };
}

export const render = ownedRender(renderPage);
