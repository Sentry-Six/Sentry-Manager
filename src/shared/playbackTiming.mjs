import { getDashcamProfile } from './dashcamProfiles.mjs';
import { createAbortError, isAbortError } from './asyncLifecycle.mjs';

export function createInitialSegmentDurations(count, profileId) {
  const fallback = getDashcamProfile(profileId).defaultSegmentDurationSeconds;
  return new Array(Math.max(0, Number(count) || 0)).fill(fallback);
}

// Lengths the server knows (options.ask: paths -> as many seconds or nulls, or
// null when it cannot say) go into the cache first, so resolveSegmentDurations
// probes only the clips it had no answer for.
export async function primeSegmentDurations(groups, options = {}) {
  const { ask, getPath, getCacheKey, cache, signal } = options;
  const batch = Math.max(1, Number(options.batch) || 400);
  const wanted = new Map(); // path -> cache key
  for (const group of Array.isArray(groups) ? groups : []) {
    const path = getPath(group);
    const key = getCacheKey(group);
    if (path && key && !cache.has(key)) wanted.set(path, key);
  }
  const paths = [...wanted.keys()];
  for (let i = 0; i < paths.length; i += batch) {
    const some = paths.slice(i, i + batch);
    const lengths = await ask(some);
    if (signal?.aborted) throw createAbortError();
    // no such answer (an older server, a share that is away): probe instead
    if (!Array.isArray(lengths) || lengths.length !== some.length) return;
    some.forEach((path, n) => {
      if (Number.isFinite(lengths[n]) && lengths[n] > 0) cache.set(wanted.get(path), lengths[n]);
    });
  }
}

export async function resolveSegmentDurations(groups, options = {}) {
  const items = Array.isArray(groups) ? groups : [];
  const fallback = getDashcamProfile(options.profileId)
    .defaultSegmentDurationSeconds;
  const probe = options.probe;
  const signal = options.signal;
  const concurrency = Math.max(
    1,
    Math.min(items.length || 1, Number(options.concurrency) || 4)
  );
  const results = new Array(items.length).fill(fallback);
  let nextIndex = 0;

  async function worker() {
    while (nextIndex < items.length) {
      if (signal?.aborted) throw createAbortError();
      const index = nextIndex++;
      const cacheKey = options.getCacheKey?.(items[index], index);
      if (cacheKey && options.cache?.has(cacheKey)) {
        results[index] = options.cache.get(cacheKey);
        continue;
      }

      try {
        const task = () => probe(items[index], index, signal);
        const duration = options.runProbe
          ? await options.runProbe(task, signal)
          : await task();
        if (signal?.aborted) throw createAbortError();
        if (Number.isFinite(duration) && duration > 0) {
          results[index] = duration;
          if (cacheKey) options.cache?.set(cacheKey, duration);
        }
      } catch (error) {
        if (isAbortError(error) || signal?.aborted) throw createAbortError();
        results[index] = fallback;
      }
    }
  }

  await Promise.all(Array.from({ length: concurrency }, () => worker()));
  return results;
}
