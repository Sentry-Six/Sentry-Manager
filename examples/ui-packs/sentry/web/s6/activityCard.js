// The Overview's Activity card: busy whenever the Activity page has something
// under "Now", including the speed index, which is not a job.
export function activityCard(jobs = [], speed = {}) {
  const n = jobs.length;
  const indexing = !!speed?.running;
  const lines = [];
  if (n) lines.push(n === 1 ? '1 active job' : `${n.toLocaleString('en-US')} active jobs`);
  if (indexing) {
    const done = Number(speed.done), total = Number(speed.total);
    lines.push(Number.isFinite(done) && Number.isFinite(total) && total > 0
      ? `Indexing speed data · ${done.toLocaleString('en-US')} of ${total.toLocaleString('en-US')} clips`
      : 'Indexing speed data');
  }
  return { busy: n > 0 || indexing, title: n > 0 || indexing ? 'Running' : 'Idle', lines: lines.length ? lines : ['Nothing is running right now'] };
}
