require('./checks/webImports');
const test=require('node:test'); const assert=require('node:assert/strict');
const load=()=>import('../examples/ui-packs/sentry/web/s6/encoderModel.js');
const unfinished = "The car stopped recording before this file was finished, so it can't be played. It was left as is.";
const inspection = 'video-inspection-failed';
const legacy = {kind:'video', state:'failed', attempts:0, relativePath:'RecentClips/old.mp4',
  resultCode:inspection, failure:{code:inspection, retryable:false}};

test('Normal groups invalid MP4 starts separately from cut-off recordings, including hidden clips', async () => {
  const {clipFailures, currentRunSummary} = await load();
  const reason = "The start of this file doesn't match the MP4 format. The Encoder left it unchanged.";
  const code = 'source-invalid-mp4-start';
  const clip = {kind:'video', state:'skipped', resultCode:code, relativePath:'RecentClips/start.mp4'};
  const cut = {...clip, resultCode:'source-unfinished-file', relativePath:'RecentClips/cut.mp4'};
  const issues = clipFailures({items:[clip]});
  assert.deepEqual(issues.keptGroups, [{reason, count:1, paths:[clip.relativePath]}]);
  assert.deepEqual([issues.attention, issues.temporary, issues.attentionText], [0, 0, '']);
  const snapshot = {items:[clip, cut], itemsTruncated:true, itemStateCounts:{skipped:301, failed:0},
    itemKeptCounts:{[code]:300, [cut.resultCode]:1}};
  assert.deepEqual(clipFailures(snapshot).keptGroups, [
    {reason, count:300, paths:[clip.relativePath]}, {reason:unfinished, count:1, paths:[cut.relativePath]},
  ]);
  assert.equal(currentRunSummary(snapshot), 'Current run: 0 converted, 301 kept as recorded, 0 failed');
  const unknown = {...legacy, resultCode:'video-inspection-inconclusive'};
  const mixed = clipFailures({items:[clip, unknown]});
  assert.deepEqual([mixed.kept, mixed.attention], [1, 1]);
});

test('unfinished originals and old detail-free failures are kept together without offering Retry', async () => {
  const {clipFailures, currentRunSummary} = await load();
  const kept = {...legacy, state:'skipped', resultCode:'source-unfinished-file', failure:null, relativePath:'RecentClips/cut.mp4'};
  const items = [kept, legacy];
  for (const snapshot of [{items}, {items, itemStateCounts:{failed:1}, itemKeptCounts:{'source-unfinished-file':1},
    itemFailureCounts:[{code:inspection, resultCode:inspection, retryable:false, count:1}]}]) {
    const issues = clipFailures(snapshot);
    assert.deepEqual(issues.keptGroups, [{reason:unfinished, count:2, paths:items.map(i => i.relativePath)}]);
    assert.deepEqual([issues.kept, issues.attention, issues.temporary, issues.attentionText], [2, 0, 0, '']);
    assert.equal(currentRunSummary(snapshot), 'Current run: 0 converted, 2 kept as recorded, 0 failed');
  }
  for (const patch of [{failure:{code:inspection, retryable:true}}, {failure:{code:inspection}},
    {failure:{...legacy.failure, detail:'read error'}}, {kind:'asset'}, {attempts:1}, {resultCode:'cleanup-pending'}]) {
    const issues = clipFailures({items:[{...legacy,...patch}]});
    assert.deepEqual([issues.attention, issues.kept], [1, 0]);
  }
});

test('hidden legacy rows count once, leaving other failures in attention and the right Activity line', async () => {
  const {clipFailures} = await load();
  const {describeJob} = await import('../examples/ui-packs/sentry/web/s6/jobs.js');
  const snapshot = {id:'mixed', itemsTruncated:true, items:[legacy], itemKeptCounts:{'source-nal-boundary':1},
    itemStateCounts:{failed:302}, itemFailureCounts:[{code:inspection, retryable:false, count:300},
      {code:inspection, retryable:true, count:1}, {code:inspection, retryable:false, detail:'read error', count:1}]};
  const issues = clipFailures(snapshot);
  assert.deepEqual([issues.kept, issues.attention], [301, 2]);
  assert.match(issues.attentionText, /^2 clips could not be shrunk/);
  assert.deepEqual(issues.keptGroups[0], {reason:unfinished, count:300, paths:[legacy.relativePath]});
  const job = {type:'conversion', status:'done', externalId:'converter:mixed', detail:'0 converted, 1 skipped, 302 failed'};
  assert.equal(describeJob(job, snapshot).outcome, '0 converted, 301 kept as recorded, 2 failed');
  assert.equal(describeJob(job, {...snapshot, id:'other'}).outcome, '0 converted, 302 failed');
});

test('read-only skips and proven source defects are not problems; unknown source failures stay failures',async()=>{
 const {clipFailures}=await load();
 const items=['source-duplicate-timestamp','source-nal-boundary','source-unfinished-sample-table','folder-not-writable'].map((resultCode,i)=>({state:'skipped',resultCode,relativePath:`generated-${i}.mp4`,...(i===3?{failure:{code:resultCode,retryable:true}}:{})}));
 const r=clipFailures({items}); assert.equal(r.kept,3); assert.equal(r.attention,0); assert.equal(r.items.length,3);
 assert.match(r.items[0].reason,/two frames at the same moment/i);
 assert.match(r.items[1].reason,/didn't finish writing/i); assert.equal(r.items[2].reason,r.items[1].reason);
 assert.equal(clipFailures({items:[{state:'failed',resultCode:'source-invalid',failure:{retryable:false}}]}).attention,1);
 assert.equal(clipFailures({items:[{state:'failed',resultCode:'invalid-h264',failure:{retryable:false}}]}).attention,1);
});
test('current run totals use the same classification as the attention sentence',async()=>{
 const {currentRunSummary}=await load();
 const snapshot={id:'new',state:'paused',items:[{state:'completed',resultCode:'converted'},{state:'skipped',resultCode:'source-nal-boundary'},{state:'skipped',resultCode:'folder-not-writable'},{state:'failed',resultCode:'encode-failed'}]};
 assert.equal(currentRunSummary(snapshot),'Current run: 1 converted, 1 kept as recorded, 1 waiting for folder access, 1 failed');
});
test('discovery skips show a bounded count and paths without becoming failed clips',async()=>{
 const {discoveryIssueText,currentRunSummary}=await load();
 assert.match(discoveryIssueText({count:2,examples:['SavedClips/generated: EIO']}),/2 paths.*SavedClips\/generated.*next run/i);
 assert.equal(discoveryIssueText({count:0,examples:[]}), '');
 assert.equal(currentRunSummary({itemCounts:{converted:4,skipped:2,failed:1}}),'Current run: 4 converted, 1 failed');
});

test('old Activity conversion details hide unclassified skips and preserve the recorded outcome', async () => {
 const {describeJob} = await import('../examples/ui-packs/sentry/web/s6/jobs.js');
 const detail = '2 converted, 15 skipped, 1 failed · 3 MB saved';
 for (const status of ['running', 'done', 'failed', 'interrupted', 'cancelled']) {
   const outcome = describeJob({type:'conversion', status, detail}).outcome;
   assert.match(outcome, /^2 converted, 1 failed · 3 MB saved/);
   if (status === 'interrupted' || status === 'cancelled') assert.match(outcome, /finished clips stay converted/);
 }
 assert.equal(describeJob({type:'conversion', status:'failed', detail, error:'Share is offline'}).outcome, 'Share is offline');
 assert.equal(describeJob({type:'scan', detail:'4 scanned, 2 skipped'}).outcome, '4 scanned, 2 skipped');
});

test('Activity shows only the kept and waiting counts supplied alongside the original conversion detail', async () => {
 const {describeJob} = await import('../examples/ui-packs/sentry/web/s6/jobs.js');
 const detail = 'paused: 2 converted, 15 skipped, 1 failed · 3 MB saved';
 const result = {itemKeptCounts:{'too-short':1, 'no-savings':2}, itemFolderWaitCount:4};
 assert.equal(describeJob({type:'conversion', status:'running', detail, result}).outcome,
   'paused: 2 converted, 3 kept as recorded, 4 waiting for folder access, 1 failed · 3 MB saved');
 assert.equal(describeJob({type:'conversion', status:'done', detail:'0 converted, 0 skipped, 0 failed', result:{energy:{wh:2}}}).outcome,
   '0 converted, 0 failed');
});

test('an older Activity row can show known reasons from its own current snapshot', async () => {
 const {describeJob} = await import('../examples/ui-packs/sentry/web/s6/jobs.js');
 const job = {type:'conversion', status:'done', externalId:'converter:previous', detail:'12 converted, 576 skipped, 0 failed'};
 const snapshot = {id:'previous', itemsTruncated:true, itemKeptCounts:{'no-savings':35}, itemFolderWaitCount:2};
 assert.equal(describeJob(job, snapshot).outcome, '12 converted, 35 kept as recorded, 2 waiting for folder access, 0 failed');
 assert.equal(describeJob(job, {...snapshot, id:'other'}).outcome, '12 converted, 0 failed');
});

test('conversion progress still counts handled assets, kept clips and folder waits as processed items', async () => {
 const {counts} = await import('../examples/ui-packs/sentry/web/s6/convert.js');
 const items = [
   {state:'completed',resultCode:'converted'}, {state:'skipped',resultCode:'asset-retained'},
   {state:'skipped',resultCode:'no-savings'}, {state:'skipped',resultCode:'folder-not-writable'},
   {state:'failed',resultCode:'encode-failed'}, {state:'queued'},
 ];
 for (const snapshot of [{items}, {items:[], itemCount:6, itemStateCounts:{completed:1,skipped:3,failed:1,queued:1}}]) {
   const progress = counts(snapshot);
   assert.equal(progress.done, 5);
   assert.equal(progress.total, 6);
 }
});

test('a clip deferred by a reader can be retried from a full or paged job', async () => {
  const {clipFailures} = await load();
  const held = {kind:'video', state:'skipped', resultCode:'clip-in-use', failure:{retryable:true}};
  for (const snapshot of [{items:[held]}, {items:[], itemsTruncated:true, itemInUseCount:1}]) {
    const issues = clipFailures(snapshot);
    assert.equal(issues.temporary, 1);
    assert.equal(issues.inUse, 1);
    assert.equal(issues.attention, 0);
  }
});
