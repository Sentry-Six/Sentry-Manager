'use strict';
// The version is an editorial ID. Its first published image fixes its build and date.
// The preceding image's label is the receipt, so a failed build or a push without
// new notes never consumes or moves an entry. Main needs no write credential.
const fs = require('node:fs');
const LABEL = 'io.sentry-six.changelog';
const number = n => Number.isSafeInteger(n) && n > 0 && n <= 999999999;
const day = s => typeof s === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(s)
  && new Date(s + 'T00:00:00Z').toISOString().slice(0, 10) === s;

function validate(data, allowNext) {
  if (!Array.isArray(data?.versions)) throw Error('Expected a versions array');
  const ids = new Set();
  let last = Infinity;
  for (const [i, e] of data.versions.entries()) {
    if (!e || typeof e.version !== 'string' || !e.version.trim() || ids.has(e.version)
        || !day(e.date) || typeof e.title !== 'string' || !e.title.trim()
        || !Array.isArray(e.changes) || !e.changes.length
        || !e.changes.every(c => ['feature','improvement','fix'].includes(c?.type) && typeof c.description === 'string' && c.description.trim())) {
      throw Error('Invalid changelog entry at position ' + i);
    }
    ids.add(e.version);
    if (e.build === 'next' && allowNext && i === 0) continue;
    if (!number(e.build) || e.build >= last) throw Error('Builds must be unique and newest first');
    last = e.build;
  }
}

function stamp(source, preceding, build, date) {
  validate(source, true);
  validate(preceding, false);
  if (!number(build) || !day(date)) throw Error('Invalid release number or date');
  const byId = new Map(preceding.versions.map(e => [e.version, e]));
  for (const e of source.versions) {
    const old = byId.get(e.version);
    if (old && e.build !== 'next' && old.build !== e.build) throw Error('Published build number changed: ' + e.version);
    byId.set(e.version, e.build === 'next' ? { ...e, build: old?.build ?? build, date: old?.date ?? date } : e);
  }
  const result = { versions: [...byId.values()].sort((a,b) => b.build - a.build) };
  validate(result, false);
  if (result.versions[0]?.build > build) throw Error('Changelog contains a newer release');
  return result;
}

if (require.main === module) {
  const [filename, configFile, run, date] = process.argv.slice(2);
  const read = path => JSON.parse(fs.readFileSync(path, 'utf8'));
  const labels = read(configFile).config?.Labels || {};
  const lastBuild = /^build-(\d+)$/.exec(labels['org.opencontainers.image.version'] || '');
  if (lastBuild && Number(lastBuild[1]) > Number(run)) throw Error('A newer image is already published');
  const previous = labels[LABEL] == null ? { versions: [] } : JSON.parse(labels[LABEL]);
  const stamped = stamp(read(filename), previous, Number(run), date);
  fs.writeFileSync(filename, JSON.stringify(stamped, null, 2) + '\n');
}
module.exports = { stamp };
