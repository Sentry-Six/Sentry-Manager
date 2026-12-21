#!/usr/bin/env node
'use strict';

// changelog.json: what changed in each published build, newest first. One
// file feeds three places: CHANGELOG.md (made from it, kept in step by
// changelog.test.js), the app's What's new (GET /api/changelog) and each
// GitHub Release's notes (the Image workflow's release job).
//
//   node tools/changelog/changelog.js check          the file is valid and CHANGELOG.md is in step
//   node tools/changelog/changelog.js write          rewrites CHANGELOG.md from changelog.json
//   node tools/changelog/changelog.js release N      the GitHub Release of build N, as JSON
//                                                    { tag, title, body, source }
//   node tools/changelog/changelog.js close N SHA    build N was published from commit SHA: what waited
//                                                    there becomes build N's entry, what was added since
//                                                    still waits (the Image workflow does this)
//   node tools/changelog/changelog.js stamp N        the same by hand, for the whole waiting entry
//
// The waiting entry is `"build": "next"`: the next build number is only known
// when its Image run starts, so the run gives it its number (the release
// notes here, the app at run time from BUILD_INFO.json). Plain Node, no packages.

const fs = require('fs');
const path = require('path');
const { spawnSync } = require('child_process');

const REPO = path.join(__dirname, '..', '..');
const FILE = path.join(REPO, 'changelog.json');
const MD = path.join(REPO, 'CHANGELOG.md');
const TYPES = ['new', 'improved', 'fixed', 'security'];
const HEADINGS = { new: 'New', improved: 'Improved', fixed: 'Fixed', security: 'Security' };
const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];

const load = (file = FILE) => JSON.parse(fs.readFileSync(file, 'utf8'));
const isBuild = (n) => Number.isSafeInteger(n) && n > 0;

/** What is wrong with the file: a list of sentences, empty when it is right. */
function validate(doc) {
  const errors = [];
  if (!doc || !Array.isArray(doc.builds)) return ['"builds" is a list'];
  const seen = new Set();
  let last = Infinity;
  doc.builds.forEach((e, i) => {
    const at = `builds[${i}]${isBuild(e?.build) ? ` (build ${e.build})` : ''}`;
    if (!e || typeof e !== 'object') return errors.push(`${at} is an object`);
    if (e.build === 'next') {
      if (i !== 0) errors.push(`${at}: the waiting "next" entry comes first, and there is one at most`);
      if (e.date !== undefined || e.commit !== undefined) errors.push(`${at}: the "next" entry has no date or commit yet (they come when it is published)`);
    } else if (isBuild(e.build)) {
      if (seen.has(e.build)) errors.push(`${at}: build ${e.build} is listed twice`);
      if (e.build >= last) errors.push(`${at}: builds go newest first`);
      seen.add(e.build);
      last = e.build;
      if (!/^\d{4}-\d{2}-\d{2}$/.test(e.date || '') || Number.isNaN(Date.parse(`${e.date}T00:00:00Z`))) errors.push(`${at}: "date" is YYYY-MM-DD`);
      if (e.commit !== undefined && !/^[0-9a-f]{40}$/.test(e.commit)) errors.push(`${at}: "commit" is a full commit id`);
    } else {
      errors.push(`${at}: "build" is a build number or "next"`);
    }
    if (typeof e.title !== 'string' || !e.title.trim() || e.title.length > 100) errors.push(`${at}: "title" is short text (100 characters at most)`);
    if (!Array.isArray(e.changes) || !e.changes.length) errors.push(`${at}: "changes" lists at least one change`);
    else e.changes.forEach((c, j) => {
      if (!TYPES.includes(c?.type)) errors.push(`${at}.changes[${j}]: "type" is one of ${TYPES.join(', ')}`);
      if (typeof c?.text !== 'string' || !c.text.trim() || c.text.length > 400) errors.push(`${at}.changes[${j}]: "text" is plain text (400 characters at most)`);
    });
  });
  for (const [i, p] of (doc.notPublished || []).entries()) {
    if (!isBuild(p?.build) || typeof p.why !== 'string' || !p.why.trim()) errors.push(`notPublished[${i}]: { "build": N, "why": "..." }`);
    else if (seen.has(p.build)) errors.push(`notPublished[${i}]: build ${p.build} is also listed as published`);
  }
  return errors;
}

/** "November 28, 2026" */
function longDate(day) {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day || '');
  return m ? `${MONTHS[Number(m[2]) - 1]} ${Number(m[3])}, ${m[1]}` : '';
}

/** An entry's changes as Markdown: a short list under each kind that has any. */
function changesMd(entry) {
  const out = [];
  for (const t of TYPES) {
    const of = entry.changes.filter((c) => c.type === t);
    if (!of.length) continue;
    out.push(`### ${HEADINGS[t]}`, '', ...of.map((c) => `- ${c.text}`), '');
  }
  return out.join('\n').trimEnd();
}

/** CHANGELOG.md, made from the file. */
function markdown(doc) {
  const out = [
    '# Changelog',
    '',
    '<!-- Made from changelog.json by `node tools/changelog/changelog.js write`; edit changelog.json, not this file. -->',
    '',
    'What changed in each published build of Sentry Manager, newest first. The app shows the same list under',
    'Settings → Updates → Changelog, and each build has a GitHub Release (`build-N`) with its own part.',
    'docs/updates.md says how updates work and how to add an entry.',
    ''
  ];
  for (const e of doc.builds) {
    out.push(e.build === 'next' ? `## Next build (waiting): ${e.title}` : `## Build ${e.build}: ${e.title}`, '');
    if (e.build === 'next') out.push('_On `release/next-update`, not published yet. It gets its build number when it is._', '');
    else out.push(`_${longDate(e.date)}_`, '');
    out.push(changesMd(e), '');
  }
  if ((doc.notPublished || []).length) {
    out.push('## Builds that were not published', '', 'A build number is the Image workflow\'s run number, so a run that published nothing leaves a gap:', '');
    for (const p of doc.notPublished) out.push(`- Build ${p.build}: ${p.why}`);
    out.push('');
  }
  return out.join('\n');
}

const git = (...args) => {
  const r = spawnSync('git', args, { cwd: REPO, encoding: 'utf8' });
  return r.status === 0 ? r.stdout.trim() : null;
};

/** The waiting entry of changelog.json at a commit; null without one. */
function nextAt(ref, gitFn) {
  try { return JSON.parse(gitFn('show', `${ref}:changelog.json`)).builds.find((e) => e.build === 'next') || null; } catch { return null; }
}

/** An entry without the changes `older` lists already; null when none are left. */
function without(entry, older) {
  const had = new Set((older?.changes || []).map((c) => c.text));
  const changes = (entry?.changes || []).filter((c) => !had.has(c.text));
  return changes.length ? { ...entry, changes } : null;
}

/** The newest build-* tag below `n`; null without one. */
function tagBefore(n, gitFn) {
  const tags = (gitFn('tag', '--list', 'build-*') || '').split('\n').map((t) => Number(t.replace(/^build-/, ''))).filter((x) => isBuild(x) && x < n);
  return tags.length ? `build-${Math.max(...tags)}` : null;
}

/**
 * The release of build `n`: its own entry (or the waiting "next" one, which is
 * this build's when n is newer than every numbered build and changelog.json
 * changed since the previous release), else the commit subjects since the
 * previous published build. Only ever the changes since the previous build.
 */
function release(doc, n, { gitFn = git } = {}) {
  const numbered = doc.builds.filter((e) => isBuild(e.build));
  const newest = numbered.length ? numbered[0].build : 0;
  const prevTag = tagBefore(n, gitFn);
  // where the previous published build was made from: its tag, else its entry's commit
  const below = numbered.find((e) => e.build < n);
  const since = prevTag || below?.commit || null;
  let entry = numbered.find((e) => e.build === n) || null;
  let source = entry ? 'changelog' : null;
  const waiting = doc.builds.find((e) => e.build === 'next');
  if (!entry && waiting && n > newest) {
    // (what the previous build listed already, when its entry was never closed, is not this build's)
    const next = without(waiting, since && nextAt(since, gitFn));
    // a "next" entry left over from the build before (never stamped) is not this build's
    const changed = since ? gitFn('diff', '--name-only', since, 'HEAD', '--', 'changelog.json') : 'changelog.json';
    if (next && changed !== '') { entry = next; source = 'changelog'; }
    else source = 'stale';
  }
  const title = entry ? `Build ${n}: ${entry.title}` : `Build ${n}`;
  let body;
  if (entry) {
    body = changesMd(entry);
  } else {
    const subjects = since ? gitFn('log', '--no-merges', '--format=%s', `${since}..HEAD`) : gitFn('log', '--no-merges', '--format=%s', '-n', '30', 'HEAD');
    const lines = (subjects || '').split('\n').map((s) => s.trim()).filter((s) => s && !/^(Downloads badge: update the count|Changelog: build \d+ is out)$/.test(s));
    body = ['### Changes', '', ...(lines.length ? lines.map((s) => `- ${s}`) : ['- Maintenance.'])].join('\n');
    source = source === 'stale' ? 'commits (the waiting changelog entry is from an earlier build)' : 'commits';
  }
  const prev = prevTag || (below ? `build-${below.build}` : null);
  if (prev) body += `\n\n_Changes since ${prev.replace('build-', 'build ')}._`;
  body += '\n\nUpdate: `docker compose pull && docker compose up -d` (or pin this build with `SENTRY_TAG=build-' + n + '`).';
  return { tag: `build-${n}`, title, body, source };
}

/** The waiting entry becomes build n, dated `day`. */
function stamp(doc, n, day = new Date().toISOString().slice(0, 10)) {
  const next = doc.builds.find((e) => e.build === 'next');
  if (!next) throw new Error('there is no waiting "next" entry');
  if (doc.builds.some((e) => e.build === n)) throw new Error(`build ${n} already has an entry`);
  const { title, changes } = next;
  doc.builds[doc.builds.indexOf(next)] = { build: n, date: day, title, changes };
  return doc;
}

/**
 * Build `n` was published from `commit`: the changes waiting there that the build before did not
 * list become its entry. What was added to the waiting entry since then still waits. Nothing to do
 * (false) when build n has an entry already or nothing waited. A published build before it that was
 * never closed is closed first, so its changes are not lost.
 */
function close(doc, n, commit, { gitFn = git, day = new Date().toISOString().slice(0, 10) } = {}) {
  if (doc.builds.some((e) => e.build === n)) return false;
  const was = nextAt(commit, gitFn);
  const prev = tagBefore(n, gitFn);
  const p = prev ? Number(prev.slice('build-'.length)) : 0;
  const newest = Math.max(0, ...doc.builds.filter((e) => isBuild(e.build)).map((e) => e.build));
  const before = p > newest ? gitFn('rev-list', '-n', '1', prev) : null;
  const done = before ? close(doc, p, before, { gitFn, day: gitFn('log', '-1', '--format=%cs', prev) || day }) : false;
  const mine = without(was, prev && nextAt(prev, gitFn));
  if (!mine) return done;
  const i = doc.builds.findIndex((e) => e.build === 'next');
  const rest = i < 0 ? null : without(doc.builds[i], was);
  if (i >= 0) doc.builds.splice(i, 1, ...(rest ? [rest] : []));
  const at = doc.builds.findIndex((e) => isBuild(e.build) && e.build < n);
  doc.builds.splice(at < 0 ? doc.builds.length : at, 0, { build: n, date: day, commit, title: mine.title, changes: mine.changes });
  return true;
}

/** The file's text: as JSON.stringify writes it, each change and each gap on one line. */
const text = (doc) => `${JSON.stringify(doc, null, 2).replace(/\{\n\s+("(?:type|build)": [^\n]+)\n\s+("(?:text|why)": [^\n]+)\n\s+\}/g, '{ $1 $2 }')}\n`;
const write = (doc, file = FILE) => fs.writeFileSync(file, text(doc));

function main(argv) {
  const [cmd, arg] = argv;
  const doc = load();
  const errors = validate(doc);
  if (cmd === 'check') {
    if (!fs.existsSync(MD) || fs.readFileSync(MD, 'utf8') !== markdown(doc)) errors.push('CHANGELOG.md is not in step: run node tools/changelog/changelog.js write');
    for (const e of errors) console.error(e);
    return errors.length ? 1 : 0;
  }
  if (errors.length) { for (const e of errors) console.error(e); return 1; }
  if (cmd === 'write') { fs.writeFileSync(MD, markdown(doc)); return 0; }
  if (cmd === 'release' && isBuild(Number(arg))) { console.log(JSON.stringify(release(doc, Number(arg)))); return 0; }
  if (cmd === 'stamp' && isBuild(Number(arg))) { stamp(doc, Number(arg)); write(doc); fs.writeFileSync(MD, markdown(doc)); return 0; }
  if (cmd === 'close' && isBuild(Number(arg)) && /^[0-9a-f]{40}$/.test(argv[2] || '')) {
    if (close(doc, Number(arg), argv[2])) { write(doc); fs.writeFileSync(MD, markdown(doc)); }
    return 0;
  }
  console.error('usage: changelog.js check | write | release N | close N SHA | stamp N');
  return 2;
}

if (require.main === module) process.exitCode = main(process.argv.slice(2));

module.exports = { TYPES, load, validate, markdown, changesMd, release, close, stamp, text, longDate };
