import { activityCard } from '../activityCard.js';
import { ownedRender, invoke } from '../core.js';
import { esc } from '../core.js';
import { activeJobs, overviewStatus, strip, spaceTone, daysLeft, firstScan } from '../status.js';
import {
  carNow,
  dayLabel as labelOn,
  size,
  ago,
  duration,
  plural,
  categoryEntries,
  categoryCount,
} from '../format.js';
function stripDays() {
  const mq = (q) => globalThis.matchMedia?.(q).matches;
  if (mq('(max-width: 760px)')) return 14;
  if (mq('(pointer: coarse)')) return mq('(min-width: 1101px)') ? 21 : 14;
  return 36;
}
// a time told as "5 minutes ago": written again while the page is open (see the timer below)
const agoHtml = (ms) => `<span data-ago="${Number(ms) || 0}">${ago(ms)}</span>`;
async function renderPage(el, ctx) {
  const { api } = ctx.scope;
  const { current, state, alive } = ctx;
  const v = current();
  if (!v) {
    const me = await api('/api/auth/me');
    if (!alive()) return;
    el.innerHTML = me.role === 'admin'
      ? '<h2 class="hero">Add your car to get started.</h2><p>Manager needs to know where your dashcam footage is kept.</p><a class="btn primary" href="#/settings/vehicle-new">Add your car</a>'
      : '<h2 class="hero">No cars yet.</h2><p>Footage appears here once an administrator adds a car.</p>';
    return;
  }
  // (the first read after a start runs every check; on a busy network share
  // that can take minutes, so the page draws without it and adds it after)
  let conv = null, currentHealth, shown = false;
  // The converter may still be starting. Its pause status can arrive after the page draws.
  invoke('getCurrent').then(value => {
    conv = value;
    if (shown && alive()) draw(currentHealth);
  }).catch(() => {});
  const health = api('/api/health', { timeout: 60000 }).catch(() => null);
  const [d, j, sp] = await Promise.all([
    api(`/api/vehicles/${encodeURIComponent(v.id)}/days?limit=40`),
    api('/api/jobs'),
    api('/api/speeds/status').catch(() => ({})),
  ]);
  if (!alive()) return;
  const early = await Promise.race([health, new Promise((r) => setTimeout(() => r(undefined), HEALTH_WAIT_MS))]);
  if (!alive()) return;
  let speed = sp, refreshActivity;
  shown = true;
  draw(early);
  if (early === undefined) health.then((h) => { if (alive()) draw(h); });
  function draw(h) {
    currentHealth = h;
    const pending = h === undefined;
    // a conversion row is paused when its job is (the server says on the row; an older one only
    // for the converter's current job). A wait for the connection is not a pause.
    const convPaused = (x) =>
      x.type === 'conversion' &&
      (x.converterState ? x.converterState === 'paused' : !!conv?.id && x.externalId === `converter:${conv.id}` && conv.state === 'paused');
    const conversionPaused =
      (j.jobs || []).some((x) => x.vehicleId === v.id && x.status === 'running' && convPaused(x)) ||
      (conv?.state === 'paused' && (conv.config?.vehicleId
        ? conv.config.vehicleId === v.id
        : conv.config?.sourceRoot && [v.root, v.studioRoot].includes(conv.config.sourceRoot)));
    // days go by the car's own clock, not this device's
    const now = carNow(v.timezone),
      dayLabel = (day) => labelOn(day, now);
    const days = d.days || [],
      checks = h?.checks || [],
      status = overviewStatus({
        vehicle: v,
        notes: state.notes,
        checks,
        days,
        removedDays: d.removedDays || [],
        now,
        vehicleCount: state.vehicles?.length || 1,
        conversionPaused,
      }),
      inv = v.inventory || {},
      s = v.storage,
      left = daysLeft(v),
      // days wide enough to tap: a phone or a tablet shows two weeks (the largest
      // tablets three), a screen with a mouse five weeks
      cells = strip(days, now, stripDays()),
      max = Math.max(1, ...cells.map((c) => c.drives + c.other)),
      jobs = (j.jobs || []).filter(
        (j) => j.vehicleId === v.id && ['running', 'waiting', 'paused'].includes(j.status),
      );
    // a real warning from the car or its days stays; only the all-clear waits on Health
    if (status.clear && !conversionPaused) {
      if (pending) status.second = 'Checking everything else…';
      else if (!h) status.second = 'Some checks did not finish. See Health.';
    }
    const activityHtml = () => {
      const card = activityCard(jobs, speed, convPaused);
      return `<div class="number">${card.title}</div>${card.lines.map((l) => `<p>${esc(l)}</p>`).join('')}`;
    };
    let activity = activityHtml();
    refreshActivity = () => {
      const next = activityHtml();
      if (next === activity) return;
      el.querySelector('[data-activity]').innerHTML = next;
      activity = next;
    };
    state.activeJobs = jobs.length;
    state.pausedJobs = activeJobs(jobs, v.id, true);
    el.innerHTML = `<h2 class="hero ${status.tone === 'bad' ? 'bad' : ''}">${esc(status.first)} <span class="${status.tone === 'warn' ? 'warn' : ''}">${esc(status.second)}</span></h2><p class="hero-sub">${status.sub ? esc(status.sub) : ''}${firstScan(v) ? '' : `${status.sub ? ' · ' : ''}${plural(inv.recordings, 'recording')} over ${plural(inv.days, 'day')} · checked ${agoHtml(inv.scannedAt)}`}</p>
   <section class="card"><div class="row"><h3 class="grow">What happened lately</h3><a href="#/footage">Open Footage</a></div><div class="day-strip" style="--strip-days:${cells.length}">${cells.map((c) => `<a class="strip-cell ${c.state}" title="${esc(dayLabel(c.day))}" aria-label="${esc(dayLabel(c.day))}: ${plural(c.drives + c.other, 'recording')}" href="#/footage?from=${c.day}&to=${c.day}"><span style="height:${(100 * c.saved) / max}%;background:var(--saved)"></span><span style="height:${(100 * c.sentry) / max}%;background:var(--sentry)"></span><span style="height:${(100 * c.drives) / max}%;background:var(--driving)"></span></a>`).join('')}</div><div class="row muted"><small class="grow">${dayLabel(cells[0].day)}</small><small>Today</small></div><p class="strip-legend"><span><i style="color:var(--driving)">●</i> Driving</span><span><i style="color:var(--sentry)">●</i> Sentry</span><span><i style="color:var(--saved)">●</i> Saved</span><span>◌ No footage</span></p><div class="latest-days">${days
     .slice(0, 5)
     .map(
       (d) =>
         `<a class="latest" href="#/viewer?day=${d.day}"><span class="latest-image"><img alt="" src="/api/vehicles/${encodeURIComponent(v.id)}/recordings/${encodeURIComponent(d.thumbId)}/thumbnail"><i>▶</i></span><div><b>${esc(dayLabel(d.day))}</b><p>${categoryEntries(
           d.byCategory || {},
         )
           .map(([k, n]) => esc(categoryCount(k, n)))
           .join(
             ' · ',
           )} · ${duration(d.minutes)}</p>${d.archive?.state === 'filling' ? '<small>Still arriving</small>' : ''}</div></a>`,
     )
     .join('')}</div></section>
   <div class="grid"><section class="card"><div class="row"><h3 class="grow">Footage</h3><a href="#/footage">Browse</a></div><div class="number">${plural(inv.recordings, 'recording')}</div><p>over ${plural(inv.days, 'day')}${inv.firstDay ? ', since ' + dayLabel(inv.firstDay) : ''}</p><div class="category-bar">${categoryEntries(
     inv.byCategory || {},
   )
     .map(([k, c]) => `<span class="category-${esc(k)}" style="flex:${c.recordings}"></span>`)
     .join('')}</div>${categoryEntries(inv.byCategory || {})
     .map(
       ([k, c]) =>
         `<div class="row"><span class="grow category-text-${esc(k)}">${k === 'Recent' ? 'Driving' : esc(k)}</span><span class="mono">${Number(c.recordings || 0).toLocaleString()} · ${size(c.bytes)}</span></div>`,
     )
     .join(
       '',
     )}</section><section class="card space-card space-${spaceTone(v, checks)}"><h3>Space</h3>${s ? `<div class="space-heading"><span class="space-ring" style="--used:${Math.max(0, Math.min(100, 100 * (1 - s.free / s.total)))}%" aria-label="${Math.round((100 * s.free) / s.total)}% free"></span><div><div class="number">${size(s.free)} free</div><p>of ${size(s.total)} on the share</p></div></div><p>Grows about ${size(s.perDay)} a day</p>${s.capped ? '<span class="tag">Cleanup rules keep it from filling</span>' : left != null ? `<span class="tag">About ${plural(left, 'day')} left</span>` : ''}` : '<p>Space information is unavailable.</p>'}</section><section class="card"><div class="row"><h3 class="grow">Activity</h3><a href="#/activity">See all</a></div><div data-activity>${activity}</div><p>${size(v.saved?.bytes || 0)} freed by conversions · ${plural(v.saved?.clips, 'clip')} replaced</p><a class="muted" href="#/bin">${v.binItems ? `Recycle Bin: ${plural(v.binItems, 'item')} · ${size(v.binBytes || 0)}` : 'Recycle Bin is empty'}</a><p>Last scan ${agoHtml(inv.scannedAt)}</p></section></div>`;
    el.querySelectorAll('img').forEach(
      (img) =>
        (img.onerror = () => {
          img.hidden = true;
        }),
    );
  }
  // (the page is drawn again only when something changed: the times go on meanwhile)
  let readingSpeed = false;
  const clock = setInterval(() => {
    el.querySelectorAll('[data-ago]').forEach((x) => (x.textContent = ago(Number(x.dataset.ago))));
    // The speed index is not a job, so no jobs event arrives when it finishes.
    if (document.hidden || readingSpeed) return;
    readingSpeed = true;
    api('/api/speeds/status').then(value => {
      if (!alive()) return;
      speed = value;
      refreshActivity();
    }).catch(() => {}).finally(() => { readingSpeed = false; });
  }, 30000);
  return () => clearInterval(clock);
}

/** How long the Overview waits for Health before drawing without it. */
const HEALTH_WAIT_MS = 3000;

export const render = ownedRender(renderPage);
