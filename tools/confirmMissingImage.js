'use strict';

// Called only after skopeo fails. A missing amd64 manifest or config inside a
// published image is a read failure. Only the requested tag can be new.
const fs = require('node:fs');

async function confirmMissingImage(diagnostic) {
  const { IMAGE, TAG, GITHUB_REPOSITORY, GITHUB_REF_NAME, GITHUB_API_URL,
    REGISTRY_TOKEN, OWNER_TYPE, LAST_LEGACY_RUN } = process.env;
  const line = diagnostic.trimEnd().split('\n').at(-1);
  const reason = line.split(`reading manifest ${TAG} in ${IMAGE}: `)[1] || '';
  const missingTag = /^manifest unknown\b/i.test(reason);
  if (!missingTag && !/^(?:denied|name unknown)\b/i.test(reason)) {
    throw Error(`Could not read ${IMAGE}:${TAG}`);
  }

  const get = path => fetch(`${GITHUB_API_URL}/${path}`, {
    headers: { Authorization: `Bearer ${REGISTRY_TOKEN}`, Accept: 'application/vnd.github+json' },
    redirect: 'error'
  });
  const query = new URLSearchParams({ status: 'success', per_page: '1' });
  if (missingTag) {
    query.set('branch', TAG === 'latest' ? 'main' : GITHUB_REF_NAME);
  } else {
    const [owner, repo] = GITHUB_REPOSITORY.split('/');
    const scope = { Organization: 'orgs', User: 'users' }[OWNER_TYPE];
    if (!scope) throw Error('Unknown GitHub package owner type');
    const pkg = await get(`${scope}/${owner}/packages/container/${repo.toLowerCase()}`);
    if (pkg.status !== 404) throw Error(`GHCR could not read ${IMAGE}. GitHub package lookup returned HTTP ${pkg.status}`);
  }

  // A private package can also return 404. Successful Image runs are an
  // independent record of publication. For a missing tag, check its ref only.
  const runs = await get(`repos/${GITHUB_REPOSITORY}/actions/workflows/image.yml/runs?${query}`);
  if (!runs.ok) throw Error(`GitHub Image run lookup returned HTTP ${runs.status}`);
  const { total_count, workflow_runs } = await runs.json();
  const empty = total_count === 0 && Array.isArray(workflow_runs) && workflow_runs.length === 0;
  const last = empty ? 0 : workflow_runs?.[0]?.run_number;
  if (!empty && !(total_count > 0 && Number.isSafeInteger(last) && last > 0)) {
    throw Error('GitHub returned an invalid Image run history');
  }
  const legacy = Number(LAST_LEGACY_RUN);
  const beforeTransfer = missingTag && TAG !== 'latest' ? last <= legacy : last === legacy;
  if (!beforeTransfer) {
    throw Error(`Cannot start a history for ${IMAGE}:${TAG}. Last successful Image run: ${last}, last pre-transfer run: ${legacy}`);
  }
  console.log(`First publication of ${IMAGE}:${TAG} in this registry. Using the checked-in release history.`);
}

confirmMissingImage(fs.readFileSync(process.argv[2], 'utf8')).catch(err => {
  console.error(err.message);
  process.exitCode = 1;
});
