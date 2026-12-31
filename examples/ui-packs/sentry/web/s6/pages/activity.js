import { ownedRender } from '../core.js';
import { esc, act } from '../core.js';
import { describeJob, jobProgress } from '../jobs.js';
import { plural, dayLabel, dayKey, timeLabel, duration, size } from '../format.js';
import { icon } from '../icons.js';
import { jobDownloads } from '/web/exportPanel.js';
import { follow, counts, ACTIVE, PAUSED, STATE_WORDS, Pace, hardwareLabel, notePause, pausing } from '../convert.js';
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
  // The page is drawn in parts that stay in place. Of a running conversion only the card changes
  // with its steps, and in it only the words and the bar: a button that is being pressed and text
  // that is selected stay as they are, and up to 200 finished jobs are not drawn for it.
  let parts = null, // the part elements, made with the first draw
    card = null, // the conversion card's own elements
    drawnState = '', // the conversion the lists were drawn for
    cardAt = 0,
    cardTimer = null;
  /** The conversion of the vehicle that is picked, while it runs or is paused; else null. */
  const converting = () =>
    snapshot &&
    v &&
    (snapshot.config?.vehicleId
      ? snapshot.config.vehicleId === v.id
      : snapshot.config?.sourceRoot && [v.root, v.studioRoot].includes(snapshot.config.sourceRoot)) &&
    ACTIVE.has(snapshot.state)
      ? snapshot
      : null;
  const stateOf = (mine) => (mine ? mine.id + (PAUSED.has(mine.state) ? ' ' + mine.state : ' running') : '');
  function makeParts() {
    if (parts) return;
    el.innerHTML = '<div data-head></div><div data-converting></div><div data-lists></div>';
    parts = Object.fromEntries(
      ['head', 'converting', 'lists'].map((k) => [k, { el: el.querySelector(`[data-${k}]`), html: '' }]),
    );
  }
  function put(part, html) {
    if (part.html === html) return;
    part.html = html;
    part.el.innerHTML = html;
  }
  const say = (node, text) => {
    if (node.textContent !== text) node.textContent = text;
    node.hidden = !text;
  };
  function drawCard() {
    if (!valid() || !parts) return;
    clearTimeout(cardTimer);
    cardTimer = null;
    cardAt = Date.now();
    const mine = converting();
    if (!mine) {
      card = null;
      put(parts.converting, '');
      return;
    }
    if (!card) {
      put(
        parts.converting,
        `<section class="card"><h3>Converting ${esc(v.name)}</h3><p data-with></p><progress data-bar value="0" max="1" aria-label="Conversion progress" hidden></progress><p data-count></p><p data-left></p><p data-saved></p><p data-rate></p><p data-looking></p><div class="row">${admin ? '<button data-command="pause">Pause</button><button data-command="cancel">Stop</button>' : ''}<a href="#/encoder">Open Encoder</a></div></section>`,
      );
      card = Object.fromEntries(
        ['with', 'bar', 'count', 'left', 'saved', 'rate', 'looking'].map((k) => [
          k,
          parts.converting.el.querySelector(`[data-${k}]`),
        ]),
      );
      card.pause = parts.converting.el.querySelector('[data-command="pause"]');
    }
    const c = counts(mine),
      p = pace.read(mine),
      paused = PAUSED.has(mine.state),
      pending = pausing(mine);
    const status = paused
      ? STATE_WORDS[mine.state] + (pending ? '; it pauses once it is back' : '')
      : pending ? 'Pausing: the clips in progress finish first' : hardwareLabel(mine, encoder) || 'Preparing the encoder';
    say(
      card.with,
      `${status} · started ${timeLabel(mine.createdAt, state.h24)}`,
    );
    card.bar.hidden = !c.total;
    if (c.total) {
      card.bar.max = c.total;
      card.bar.value = c.done;
    }
    say(
      card.count,
      c.total
        ? `${Number(c.done || 0).toLocaleString()} of ${plural(c.total, 'clip')} · ${Math.round((100 * c.done) / c.total)}%`
        : 'Looking for clips…',
    );
    say(card.left, !paused && p.leftMs != null ? `About ${duration(p.leftMs / 60000)} left` : '');
    const saved = mine.counters?.savedBytes;
    say(
      card.saved,
      !Number.isFinite(saved)
        ? ''
        : mine.config?.outputMode === 'separate'
          ? `Copies ${size(saved)} smaller so far`
          : `${size(saved)} saved so far`,
    );
    say(card.rate, !paused && p.perMinute ? `${p.perMinute.toFixed(1)} clips/min` : '');
    say(
      card.looking,
      mine.discoveryComplete === false ? 'Still looking for clips; the total may grow.' : '',
    );
    if (card.pause) {
      // A network wait resumes by itself unless a person asked to pause.
      card.pause.disabled = pending;
      card.pause.dataset.command = mine.state === 'paused' ? 'resume' : 'pause';
      say(card.pause, pending ? 'Pausing…' : mine.state === 'paused' ? 'Resume' : 'Pause');
    }
  }
  /** A new snapshot: the card at most once a second, everything at once when it starts, pauses, goes on or ends. */
  function followed() {
    // (until the jobs come, the reason they did not stays on screen; a hidden page catches up when shown)
    if (!shown || !valid() || document.hidden) return;
    const mine = converting();
    if (stateOf(mine) !== drawnState) {
      draw();
      if (!mine) load(); // (it ended: its row in the history)
      return;
    }
    if (!mine || cardTimer) return;
    const wait = cardAt + 1000 - Date.now();
    if (wait <= 0) drawCard();
    else
      cardTimer = setTimeout(() => {
        cardTimer = null;
        if (!document.hidden) drawCard();
      }, wait);
  }
  function drawLists() {
    const mine = converting();
    drawnState = stateOf(mine);
    const running = jobs.filter((j) => ['running', 'waiting', 'paused'].includes(j.status)),
      history = jobs.filter((j) => !running.includes(j));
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
    put(
      parts.head,
      `<div class="toolbar"><span class="grow"></span>${admin ? `<button data-clear ${!history.length ? 'disabled' : ''}>Clear finished</button>` : ''}</div>${running.length || mine || speed.running || speed.later ? '<h2>Now</h2>' : '<p>Nothing running right now</p>'}`,
    );
    put(
      parts.lists,
      `${speed.running ? `<section class="card"><h3>Indexing speed data</h3>${speed.total ? `<progress value="${speed.done}" max="${speed.total}" aria-label="Speed indexing progress"></progress><p>${Number(speed.done || 0).toLocaleString()} of ${plural(speed.total, 'clip')} read</p>` : '<p>Reading clips…</p>'}${speed.day ? `<p>Working on ${dayLabel(speed.day)}</p>` : ''}</section>` : speed.later ? '<section class="card"><h3>Indexing speed data</h3><p>Older days are read when the conversion ends.</p></section>' : ''}${running
        .filter((j) => !mine || j.type !== 'conversion')
        .map(row)
        .join(
          '',
        )}${[...groups].map(([day, list]) => `<h2>${dayLabel(day)}</h2>${list.map(row).join('')}`).join('')}`,
    );
  }
  function draw() {
    if (!valid()) return;
    makeParts();
    drawLists();
    drawCard();
  }
  el.onclick = act(async (e) => {
    const b = e.target.closest('button');
    if (!b || !admin) return;
    if (b.hasAttribute('data-clear')) {
      const body = v ? { vehicle: v.id } : {};
      const preview = await api('/api/jobs/clear', {
        body: { ...body, preview: true },
        timeout: 30000,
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
    // (as pressed: both can be another by the time a question is answered)
    const { command } = b.dataset,
      mine = converting();
    if (command && mine) {
      if (
        command === 'cancel' &&
        !(await confirmDialog({
          title: 'Stop converting?',
          body: '<p>Finished clips stay converted. Clips in progress stop at a safe point.</p>',
          ok: 'Stop',
          danger: true,
        }))
      )
        return;
      if (!valid() || converting()?.id !== mine.id) return;
      await invoke(command, { jobId: mine.id });
      // Only an accepted request should disable Pause.
      notePause(mine.id, command === 'pause');
      drawCard();
    }
  });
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
      followed();
    }, ctx.scope) : null,
    // (a hidden tab asks nothing, so the server's monitor can rest; it catches up when shown)
    timer = setInterval(() => {
      if (!document.hidden) load();
    }, 5000),
    visible = () => {
      if (document.hidden) return;
      if (shown) draw(); // (the newest snapshot; the jobs follow)
      load();
    };
  document.addEventListener('visibilitychange', visible);
  return () => {
    stopped = true;
    stop?.();
    clearInterval(timer);
    clearTimeout(cardTimer);
    el.onclick = null;
    document.removeEventListener('visibilitychange', visible);
  };
}

export const render = ownedRender(renderPage);
