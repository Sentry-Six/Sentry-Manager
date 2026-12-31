const CANCELLED = 'Preview cancelled because the page or selection changed.';

// Only for reads that prepare a question. A move or a save can still finish on the server.
export function watchPreview(active) {
  if (!active()) throw new Error(CANCELLED);
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 30000);
  let changed = false;
  // As in Sentry's scope, check the page and its filters even if fetch never answers.
  const watch = setInterval(() => {
    if (!active()) {
      changed = true;
      controller.abort();
    }
  }, 100);
  return {
    signal: controller.signal,
    finish() {
      clearInterval(watch);
      clearTimeout(timeout);
      if (changed || !active()) throw new Error(CANCELLED);
      if (controller.signal.aborted) throw new Error('The preview took too long. Please try again.');
    }
  };
}
