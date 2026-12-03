// The Overview's Activity card: busy whenever the Activity page has something
// under "Now", including the speed index, which is not a job.
export function activityCard(jobs = [], speed = {}, converterPaused = () => false) {
  const n = jobs.length;
  const indexing = !!speed?.running;
  const lines = [];
  const paused = n > 0 && jobs.every(job => job.status === 'paused' || converterPaused(job));
  if (n) lines.push(`${n.toLocaleString('en-US')} ${paused ? 'paused' : 'active'} ${n === 1 ? 'job' : 'jobs'}`);
  if (indexing) {
    const done = Number(speed.done), total = Number(speed.total);
    lines.push(Number.isFinite(done) && Number.isFinite(total) && total > 0
      ? `Indexing speed data · ${done.toLocaleString('en-US')} of ${total.toLocaleString('en-US')} clips`
      : 'Indexing speed data');
  }
  return { busy: n > 0 || indexing, title: indexing ? 'Running' : paused ? 'Paused' : n ? 'Running' : 'Idle', lines: lines.length ? lines : ['Nothing is running right now'] };
}
