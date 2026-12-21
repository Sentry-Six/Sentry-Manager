// An events stream that gets a 503 never receives a hello. Recheck the
// page's initial read while startup is in progress, and stop on navigation.
// Some packs return the invoke envelope and others throw its error.
export async function readAfterStartup(read, alive, showStarting) {
  while (alive()) {
    try {
      const result = await read();
      if (result?.error?.code !== 'CONVERTER_STARTING') return result;
    } catch (error) {
      if (error?.code !== 'CONVERTER_STARTING') throw error;
    }
    if (!alive()) return;
    showStarting();
    await new Promise(resolve => setTimeout(resolve, 3000));
  }
}

// The names come from the job's recovery record. Their contents may still need checking.
export function recoveryText(job) {
  if (job?.startupRecovering) return 'The Encoder is still recovering this job. Try again in a moment.';
  if (job?.recovery?.action !== 'manual-intervention') return '';
  const names = job.recoveryFiles || {};
  const item = job.items?.find(i => i.id === job.activeItemId);
  const original = names.relativePath || item?.relativePath;
  const lines = ['A clip needs attention before shrinking can continue.'];
  if (original) lines.push(`Original clip name: ${original}.`);
  if (names.backup) lines.push(`Recorded backup in the same folder: ${names.backup}.`);
  else lines.push('The job has no confirmed backup name to show.');
  lines.push('Leave the files in place and have an administrator check them before continuing.');
  return lines.join(' ');
}
