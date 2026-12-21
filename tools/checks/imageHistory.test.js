'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const http = require('node:http');
const execFile = require('node:util').promisify(require('node:child_process').execFile);

// Use the stamp step that runs on Actions. Only GHCR and GitHub's API are fixtures.
test('the image workflow decides when a tag can start its history', async t => {
  const root = path.resolve(__dirname, '../..');
  const workflow = fs.readFileSync(path.join(root, '.github/workflows/image.yml'), 'utf8').replace(/\r\n/g, '\n');
  const step = workflow.split('- name: Stamp the release notes once for both architectures\n')[1]
    .split('        run: |\n')[1].split('\n      - uses:')[0].replace(/^          /gm, '');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'manager-image-history-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  fs.symlinkSync(path.join(root, 'tools'), path.join(dir, 'tools'), 'junction');
  fs.writeFileSync(path.join(dir, 'skopeo'), `#!/bin/bash
case "$*" in
  login*) cat >/dev/null ;;
  *"docker://$IMAGE:$TAG")
    if [ -n "$INSPECT_ERROR" ]; then echo "$INSPECT_ERROR" >&2; exit 1; fi
    echo "$IMAGE_CONFIG" ;;
  *) exit 2 ;;
esac
`, { mode: 0o755 });

  let packageStatus, runsStatus, lastSuccess, branchSuccess, refName;
  const api = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://localhost');
    if (req.headers.authorization !== 'Bearer fixture') res.writeHead(401).end();
    else if (req.url === '/orgs/Sentry-Six/packages/container/sentry-manager') res.writeHead(packageStatus).end();
    else if (url.pathname === '/repos/Sentry-Six/Sentry-Manager/actions/workflows/image.yml/runs' && url.searchParams.get('status') === 'success') {
      if (runsStatus !== 200) return res.writeHead(runsStatus).end();
      const branch = url.searchParams.get('branch');
      if (branch !== null && branch !== refName) return res.writeHead(400).end();
      const run = branch === null ? lastSuccess : branchSuccess;
      res.end(JSON.stringify({ total_count: run ? 1 : 0, workflow_runs: run ? [{ run_number: run }] : [] }));
    } else res.writeHead(400).end();
  });
  await new Promise(resolve => api.listen(0, '127.0.0.1', resolve));
  t.after(() => api.close());

  const file = path.join(dir, 'changelog.json');
  const history = require('../../changelog.json').builds.filter(e => Number.isInteger(e.build) && e.build <= 32)
    .map(e => ({ ...e, version: 'v' + e.build, changes: e.changes.map(c => ({
      type: ({ new: 'feature', improved: 'improvement', fixed: 'fix' })[c.type], description: c.text
    })) }));
  const draft = { versions: [{ ...history[0], version: 'viewer', build: 'next' }, ...history] };
  const image = 'ghcr.io/sentry-six/sentry-manager';
  const manifest = `reading manifest latest in ${image}: `;
  async function run({ error = '', status = 404, runs = 200, success = 32, onBranch = success,
    config = {}, number = 34, tag = 'latest', ref = 'main' }) {
    packageStatus = status;
    runsStatus = runs;
    lastSuccess = success;
    branchSuccess = onBranch;
    refName = ref;
    fs.writeFileSync(file, JSON.stringify(draft));
    return execFile('bash', ['-eo', 'pipefail', '-c', step], { cwd: dir, env: {
      ...process.env, PATH: dir + path.delimiter + process.env.PATH, RUNNER_TEMP: dir,
      GITHUB_API_URL: `http://127.0.0.1:${api.address().port}`, GITHUB_REPOSITORY: 'Sentry-Six/Sentry-Manager',
      GITHUB_ACTOR: 'fixture', REGISTRY_TOKEN: 'fixture', OWNER_TYPE: 'Organization', LAST_LEGACY_RUN: '32',
      GITHUB_REF_NAME: ref, GITHUB_RUN_NUMBER: String(number), CREATED: '2026-11-30T12:00:00Z', IMAGE: image, TAG: tag,
      INSPECT_ERROR: error, IMAGE_CONFIG: JSON.stringify(config)
    } });
  }
  const result = () => JSON.parse(fs.readFileSync(file));

  await t.test('an absent org package seeds build 34 and carries each published entry through 32', async () => {
    await run({ error: `level=fatal msg="Error parsing image name: ${manifest}denied"` });
    const release = result();
    assert.deepEqual(release.versions, [{ ...draft.versions[0], build: 34, date: '2026-11-30' }, ...history]);
    const labels = { 'org.opencontainers.image.version': 'build-34', 'io.sentry-six.changelog': JSON.stringify(release) };
    await run({ config: { config: { Labels: labels } }, number: 36, status: 503, runs: 503 });
    assert.deepEqual(result(), release);
  });

  await t.test('an explicitly missing tag can start a history on an existing package', async () => {
    await run({ error: `reading manifest new-branch in ${image}: manifest unknown`, status: 200,
      success: 34, onBranch: 0, number: 35, tag: 'new-branch', ref: 'new/branch' });
    assert.equal(result().versions[0].build, 35);
  });

  await t.test('read failures leave the source intact, including a hidden or unreadable org package', async () => {
    for (const status of [200, 401, 403, 429, 503]) {
      await assert.rejects(run({ error: manifest + 'denied', status }), `package API ${status}`);
      assert.deepEqual(result(), draft);
    }
    for (const failure of [
      { error: manifest + 'denied', status: 404, success: 34 },
      { error: manifest + 'denied', status: 404, runs: 503 },
      { error: manifest + 'manifest unknown', status: 200, success: 34 },
      { error: manifest + 'manifest unknown', status: 200, success: 0 },
      { error: manifest + 'manifest unknown', status: 200, success: -1 },
      { error: 'dial tcp: i/o timeout' },
      { error: `reading manifest sha256:abc in ${image}: manifest unknown` }
    ]) {
      await assert.rejects(run(failure), JSON.stringify(failure));
      assert.deepEqual(result(), draft);
    }
  });
});
