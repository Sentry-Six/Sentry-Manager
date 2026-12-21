# API contract

The original Node contract is extended here with the preview route, converter commands, Recycle Bin and cleanup results. The machine-readable copy is [`api-contract.json`](api-contract.json). Recording and comparing a running server against it: [`tools/contract/`](../tools/contract/README.md).

## Recycle Bin and cleanup

A move returns recording IDs in `moved` and the newly created bin IDs in `itemIds`. Each partial move identifies its bin item and the observed file locations. Day and date-range actions accept `waitForResult: true` to receive the completed operation. Existing background callers can omit it.

Bin items expose whether they are held from expiry, the observed file locations, the configured age limit and whether cleanup is scheduled. Restore reports restored and remaining file counts, conflicts, missing members and access errors. Its optional `alternate` flag restores into new subfolders. When the filesystem requires a copy, `copies` identifies verified copies and the original stays held. A recorded claim or alternate path is visible on the file entry.

Vehicle summaries also expose the policy revision. The snapshot list reports the actual database backup size, including catalogued file identities and the Recycle Bin recording index.

Empty requires `confirm: true` and the displayed `ids`. It stops on the first failure and reports logical bytes removed and the remaining selection count. Policy previews include the current eligible permanent-delete count. Run accepts the confirmed rule and revision in `expect`. Its saved result includes blocked recordings, the remaining size deficit and failed permanent deletes.

## Activity and automatic conversion

`GET /api/jobs` may return `converterState` on a conversion that is still
running. The value `paused` means Activity offers Resume. The detail string
is unchanged. The result may also include `itemKeptCounts` by reason and
`itemFolderWaitCount` for camera clips waiting for folder access.

## Totals

| | |
| --- | --- |
| Server routes (method + path) | 197 (177 in the router, 20 answered by hand) |
| … under /api/ | 188 routes, 163 distinct paths |
| By access | admin 99, can-now-token 2, can-token 3, metrics-token 1, node-token 6, public 7, signed-in 79 |
| UI call sites | 815 (aurora 107, built-in 244, daylight 112, flux 116, horizon 112, sentry 121, studio 3); 209 distinct method + path; method not readable at 52 |
| Live channels | 2 SSE streams, 5 event types |
| Converter IPC channels | 31, all through `POST /api/converter/invoke/:name` |
| UI calls with no route | 0 |
| Live topics a page listens for that the server never sends | 0 |
| Routes no page calls | 14 (12 of them for other programs: tokens, nodes, CAN Bridge) |

Access: **public** needs no sign-in; **signed-in** any account, a watch-only (viewer) one too; **admin** not a watch-only account (server/accounts.js `viewerMay`); **🔑** the password is asked again (`requireConfirmed`); token kinds are for other programs. Every non-GET call needs `X-Requested-With: sentry-six-manager` and a same-origin `Origin`.

## Mismatches

### UI calls the server does not define

None.

### Routes no page calls

| Method | Path | Access | Defined | For |
| --- | --- | --- | --- | --- |
| GET | `/api/exports` | signed-in | server/index.js:1783 | no page (check) |
| GET | `/api/can/now/:stat` | can-now-token | server/index.js:4024 | other programs |
| GET | `/api/can/now/ca.crt` | public | server/index.js:1362 | other programs |
| GET | `/healthz` | public | server/index.js:4029 | no page (check) |
| GET | `/api/can/logs/ping` | can-token | server/index.js:2980 | other programs |
| POST | `/api/can/logs/status` | can-token | server/index.js:2985 | other programs |
| POST | `/api/can/logs/:name` | can-token | server/index.js:3000 | other programs |
| POST | `/node/v1/pair` | public | server/nodeWorker.js:672 | other programs |
| GET | `/node/v1/info` | node-token | server/nodeWorker.js:683 | other programs |
| POST | `/node/v1/jobs` | node-token | server/nodeWorker.js:684 | other programs |
| POST | `/node/v1/slots` | node-token | server/nodeWorker.js:685 | other programs |
| GET | `/node/v1/jobs/:id` | node-token | server/nodeWorker.js:713 | other programs |
| DELETE | `/node/v1/jobs/:id` | node-token | server/nodeWorker.js:714 | other programs |
| GET | `/node/v1/jobs/:id/output` | node-token | server/nodeWorker.js:718 | other programs |

## Routes added since the Node server

These are not in `api-contract.json` (which lists the Node server's 196
routes plus the preview image route) and have no frozen Node answer; `tools/contract/frozen.js` (`ADDED`)
checks each one live against what it must answer and fails the run when it
does not.

| Route | Access | Why it was added |
| --- | --- | --- |
| `GET /api/changelog` | signed in (viewers too) | What's new: the changelog the image carries (`changelog.json`), read-only, as `{ current, seen, unseen, builds }`, newest first. `unseen` are the builds this account has not been shown: those newer than the last it saw, or this build's alone before the first. |
| `GET /api/mqtt` | admins | Home Assistant: `{ settings, status }`. `settings` has `enabled`, `host`, `port`, `tls`, `username`, `passwordSet` (never the password), `prefix`, `base`, `controls: { conversions, vehicles, maintenance }` and `carData`. `status.state` is `off`, `connecting`, `connected` (with `entities` and `devices`) or `error` (with `error`). |
| `PUT /api/mqtt` | admins | Saves the Home Assistant settings, any subset of the fields above plus `password` (a password left out is kept, `""` clears it), then connects or disconnects. Answers as `GET`; 400 with what is wrong. |
| `POST /api/vehicles/:id/policy/preview` | admins | Run now: `{ policy, preview }`, what a run of the cleanup rule would move, with the body (the same as `PUT /api/vehicles/:id/policy`) over the saved rule. Nothing is saved and no password is asked. `preview.known` is `false` (with a `reason` when there is one) while no scan of the vehicle's footage has finished. 404 for an unknown vehicle. |
| `POST /api/changelog/seen` | signed in (viewers too) | `{ build }`: records, in the account's record, the newest build whose changes the account has seen (it never goes back). 400 for a build that is not one. |
| `GET /api/vehicles/:id/hours?date=YYYY-MM-DD` | signed in (viewers too) | Footage by the hour: `{ day, minutes, bytes, protected, scannedAt, scanning, error, recordings, hours }`, one entry of `hours` per clock hour with clips named for that day, earliest first: `hour` (0 to 23), `map` (60 characters, `1` for a minute with footage), `minutes`, `bytes` (every copy counts), `clips`, `cameras`, `events` (`recording`, `category`, `minute`, `second`, `at`, `reason` when it is known already), `byCategory`, `encoded`, `recordings` (ids), `protected` (how many of those), `picture` (`recording` and `at` for its thumbnail), `can: true` when a recording has CAN data, `repeated: true` for the hour the clocks went back over. The top `recordings` are the ones those hours are of, earliest first: `id`, `startKey`, `start`, `end`, `day`, `category` (as `/recordings` has them). Of a drive past midnight only that day's clips count. Takes `category` and `protected` as `/recordings` does. Answered from the scan in memory. 400 without a day. |

These routes of the Node server answer more than it did:

- `GET /api/vehicles/:id/recordings/:rid/thumbnail` takes `at`, an hour
  (`YYYY-MM-DD_HH`) or a clip's time (`YYYY-MM-DD_HH-MM-SS`): a picture from
  that recording's own clips of that time. 400 for anything else. Without it
  the answer is the same as before, but a practically black picture gives way
  to one from later in the recording.

- `GET /api/vehicles/:id/days` takes `protected=1`, as `/recordings` does: only
  the days with a protected recording, counting only those. Without it the
  answer is the same as before.
- `GET /api/logs` and `GET /api/logs/search` (its `download=1` too) leave the
  CAN Bridge's lines (scope `can`) out, before their limit is applied. With
  `scope=can` they give only those: the Nerd panel's *CAN log*. The full
  download and the archives hold every line.
- `POST /api/snapshots` keeps a copy made by hand beside the day's own
  (`manager-YYYY-MM-DD-HHMMSS.db`), so its list can hold two of one day.

## Live updates

### `/api/events`

Server-Sent Events, signed-in. Keep-alive: ": ping" comment every 20 s. Limit: 200 open streams (503 beyond).

| Event | Data | |
| --- | --- | --- |
| `hello` | `{}` | sent once when the stream opens |
| `changed` | `{ "topics": [ … ] }` | batched every 400 ms Topics: `bin`, `can`, `carData`, `interface`, `inventory`, `jobs`, `notifications`, `vehicles` |

Topics the pages act on: `bin`, `can`, `carData`, `interface`, `inventory`, `jobs`, `notifications`, `vehicles`.

### `/api/converter/events?client=<id>`

Server-Sent Events, signed-in. Keep-alive: ": ping" comment every 15 s. Limit: 200 open streams (503 beyond); 503 while the converter starts.

| Event | Data | |
| --- | --- | --- |
| `hello` | `{}` | sent once when the stream opens; the page subscribes again |
| `converter:benchmarkProgress` | `converter IPC payload (src/main/converter/ipc.js)` |  |
| `converter:progress` | `converter IPC payload (src/main/converter/ipc.js)` |  |

### Converter IPC channels

`chooseFolder`, `start`, `getCurrent`, `pause`, `setConcurrency`, `resume`, `cancel`, `discard`, `retryFailed`, `dismissSummary`, `getCapabilities`, `subscribeProgress`, `unsubscribeProgress`, `runBenchmark`, `cancelBenchmark`, `getAuto`, `setAuto`, `checkAutoNow`, `saveVehicle`, `forgetVehicle`, `devices`, `setLanes`, `previewStart`, `previewGet`, `previewCancel`, `requestSpeedTest`, `applySpeedTest`, `failedClips`, `keptClips`, `retryTemporary`, `checkFolders`

`previewStart` queues a measured preview for a `vehicleId` and returns its `id`.
The server selects clips from that vehicle. `previewGet` and `previewCancel`
take the returned `id`. The preview serves its own JPEGs at
`GET /api/converter/previews/:id/images/:asset` for administrators. The
image route has no Node recording. The Rust tests cover access and expiry.

While the Encoder is starting, requests can return `CONVERTER_STARTING`.
After the last failed attempt they return `CONVERTER_FAILED` and the reason.

Guided automatic shrinking also exposes `requestSpeedTest` and `applySpeedTest`
through `POST /api/converter/invoke/:name`. Both require admin access and the
normal CSRF header, accept exactly `{ "sourceRoot": "<configured vehicle root>" }`,
and return the automatic-conversion state. The first queues server-owned work;
the second explicitly saves the latest matching recommendation for automatic
shrinking. Neither command resumes a paused job. Existing manual device
settings require the explicit apply operation. Missing setups and outdated
recommendations are refused.

`getAuto` remains read-only. When a vehicle has device-choice metadata or a test,
`status.speedTests[sourceRoot]` adds `settingsSource` (`user`, `test`, or `default`),
`phase` (`queued`, `waiting`, `running`, `done`, `skipped`, `failed`, `cancelled`, `stale`),
`reason`, and the latest `progress` from the benchmark. A successful `result`
contains `testedAt` (epoch milliseconds), `profileId`, `fingerprint`, `source`
(`automatic` or `requested`) and `devices` with `id`, `name`, `concurrency`,
`filesPerMinute` and nullable `filesPerKwh`. `startedAt` supports elapsed display.
Device results may include `memory` with measured `freeMib`, `totalMib`, estimated
`perEncodeMib`, and the resulting parallel `limit` at test time.
Test-managed configs carry the server-owned `deviceSettingsSource: "test"` marker;
clients cannot set it. During a speed test, start/resume/retry return
`SPEED_TEST_RUNNING` with the explanation "A speed test is running; resume when
it finishes".

`failedClips` is a read-only invoke channel with the same admin/CSRF requirements.
It accepts exactly `{ "jobId": "<id>", "offset": 0 }` (nonnegative integer offset)
and returns `{ "total": 250, "nextOffset": 100, "items": [...] }`: at most 100
failed clips, with only `relativePath`, `resultCode`, `encoder`, and `failure.code` /
`failure.retryable`. `nextOffset` is null at the end. It does not retry a clip or
change a job. Trimmed snapshots add `itemFailureCounts`, grouped by `code`,
`resultCode`, `encoder`, and nullable `retryable`, with a `count` for each group; unknown
reasons remain actionable. Counts cover the complete job, including omitted rows.
`itemGpuRetryCount` retains queued/processing GPU-memory retries outside the window.

`retryTemporary` accepts exactly `{ "jobId": "<id>" }` and returns the updated
snapshot. It requires admin/CSRF access. It queues retryable failed clips and
legacy GPU `frame-count-mismatch` failures, excluding `invalid-h264` and pending
cleanup. A fully drained user pause stays paused; a finished job restarts only
its selected failures. Running work, previews, speed tests and recovery block
this command. Candidates must still pass the unchanged verification checks.

The read-only `checkFolders` channel accepts `{config: <start config>}`
through the same source and destination path guards as `start`. Its value
includes the full inventory in `readOnlyCount`, `processUid`, `processGid`,
`hint` and `roots`. Each root has `root`, `role`, `readOnlyCount`, up to five
`examples` (`folder`, `ownerUid`, `ownerGid`, `mode`, process IDs) and
`unreadable` (`count` and up to five path/error examples). Dated examples
are ordered newest first. The optional `newestFolder` names the latest
date-stamped read-only folder across both roots. The optional `rootBlocked`
is true when a required root fails its permission check.

A root with denied directories includes `folders`, the complete observed list.
Each entry carries the same path and ownership fields as an example, plus
`leaf` (a fully enumerated directory below the root containing only regular
files or no entries). When the visible mount is known it also carries
`filesystem` and `mountReadOnly`. A `pathLossy` flag marks paths that cannot be represented exactly as text. The warning's optional `fixHost` provides
`platform`, `containerized`, `docker`, and, when identified from Docker's
hostname bind mount or its control group, `containerId`. Older saved reports can omit these fields.
The same inventory travels in job warnings, permission pauses and automatic
source status. Health continues to use the bounded examples.

`checkFolders` also returns `startBlocked` (boolean). A positive
`readOnlyCount` can accompany `startBlocked:false` while eligible folders
are writable. A permission-denied root or exclusively permission-blocked
eligible work sets `startBlocked:true`. Permission checks create no files.
A permission-refused start or resume returns `FOLDERS_NOT_WRITABLE` with
`blocked:true`, `retryable:true` and a detailed `message`.

Job snapshots can carry `folderWarning` (the folder inventory) while work
continues. `permissionBlock` retains its meaning as the inventory for a
permission pause. Individual clips waiting for access use state `skipped`,
result code `folder-not-writable` and a retryable reason. Resuming queues
repaired clips and leaves other waits and completed results intact.
`discoveryIssues` carries the count and bounded examples of unreadable paths.

Automatic source status keeps the latest folder report in `folderAccess`.
It sets `blocked:true` for an actual permission refusal or wait.
A warning or permission wait leaves the source error field clear.
Health keeps the `warn` check for folder findings independently of job state.
Truncated snapshots include `itemKeptCounts` keyed by kept result code (including
`no-savings` and `too-short`) and `itemFolderWaitCount`, the number of camera
clips in state `skipped` with result code `folder-not-writable`. Both cover the
complete job. The folder wait count is zero when no camera clips are waiting.
`itemStateCounts.skipped` still counts all skipped items for progress.

`keptClips` takes the same job ID and offset as `failedClips` and returns up to
100 kept clips in manifest order, including their state and relative path.
Its `total` matches the sum of `itemKeptCounts`. A preserved original can have
state `skipped` in replace mode or `completed` in separate-folder mode.

#### Other fields added since the Node server

- `devices` answers `cpuLimits`: `{ av1, h265 }`, each `{ atOnce, reason, perEncodeBytes, memoryBytes, cpus, usableCpus }`, how many CPU encodes of a front camera run at once on this server and why no more (`reason`: `memory`, `cpus`, `after-out-of-memory`, or `none` when the setting decides).
- A job at rest (`getCurrent`, the answers of its commands, and the snapshots of `converter:progress`) carries `pause`: `{ why, since, code }`. `why` is `owner`, `window`, `off-peak`, `devices` (none available), `vehicle` (another vehicle has them), `benchmark`, `resume-failed` (with `code`; tried again by itself), `interrupted` (a save was interrupted: needs Resume), `recovering`, `share` (away), `auto-off` or `unknown`; `since` is when it was paused (ms). No `pause` while the reason is not known.
- `getAuto` (and `setAuto`, `checkAutoNow`, `saveVehicle`, `forgetVehicle`) answers `status.paused` while any job is at rest: `{ <job id>: { why, since, code, sourceRoot, automatic } }`, the owner's own jobs too.
- `converter:progress` carries `waitingForMemory` (clips waiting for memory before their encode) only while it is above 0.
- A clip's `resultCode` and `failure.code` can be `out-of-memory` (its encode was killed for lack of memory 4 times) or `encoder-killed` (killed by something else 4 times), both with `retryable: true`.

## Routes by area

### Accounts, sessions and access (18)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/accounts` | admin | json |  | server/index.js:1045 | built-in |
| POST | `/api/accounts` | admin 🔑 | json |  | server/index.js:1046 | built-in |
| DELETE | `/api/accounts/:name` | admin 🔑 | json |  | server/index.js:1062 | built-in |
| PATCH | `/api/accounts/:name` | admin 🔑 | json |  | server/index.js:1055 | built-in |
| GET | `/api/auth/2fa` | signed-in | json |  | server/index.js:1014 | built-in |
| POST | `/api/auth/2fa/code` | public | json |  | server/index.js:991 | built-in |
| POST | `/api/auth/2fa/disable` | signed-in 🔑 | json |  | server/index.js:1021 | built-in |
| POST | `/api/auth/2fa/enable` | signed-in | json |  | server/index.js:1016 | built-in |
| POST | `/api/auth/2fa/start` | signed-in 🔑 | json |  | server/index.js:1015 | built-in |
| POST | `/api/auth/confirm` | signed-in | json |  | server/index.js:1116 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/auth/login` | public | json |  | server/index.js:956 | aurora, built-in, daylight, flux, horizon |
| POST | `/api/auth/logout` | signed-in | json |  | server/index.js:1111 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/api/auth/me` | public | json |  | server/index.js:930 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/auth/password` | signed-in | json |  | server/index.js:1131 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/api/auth/sessions` | signed-in | json |  | server/index.js:1027 | built-in |
| POST | `/api/auth/sessions-end-others` | signed-in | json |  | server/index.js:1038 | built-in |
| POST | `/api/auth/sessions/:id/end` | signed-in | json |  | server/index.js:1031 | built-in |
| POST | `/api/auth/setup` | public | json |  | server/index.js:1080 | aurora, built-in, daylight, flux, horizon |

### HTTPS certificates (6)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/security` | admin | json |  | server/index.js:1168 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/api/security/access` | admin | json |  | server/index.js:1210 | built-in |
| PUT | `/api/security/access` | admin 🔑 | json |  | server/index.js:1211 | built-in |
| GET | `/api/security/ca.crt` | admin | raw (application/x-x509-ca-cert) |  | server/index.js:1191 | aurora, built-in, daylight, flux, horizon, sentry |
| PUT | `/api/security/hostnames` | admin 🔑 | json |  | server/index.js:1181 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/security/unban` | admin | json |  | server/index.js:1232 | built-in |

### Live updates (2)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/converter/events` | signed-in | text/event-stream: Server-Sent Events stream | client | server/index.js:4141 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/api/events` | signed-in | text/event-stream: Server-Sent Events stream |  | server/index.js:4127 | aurora, built-in, daylight, flux, horizon, sentry |

### Sentry USB (3)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/sentryusb` | signed-in | json |  | server/index.js:3091 | built-in |
| GET | `/api/vehicles/:id/sentry-usb` | signed-in | json |  | server/index.js:2637 | built-in |
| POST | `/api/vehicles/:id/sentry-usb/record` | admin | json |  | server/index.js:2648 | built-in |

### Drives (driving and trips) (2)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/vehicles/:id/drives` | signed-in | json | before, gap, limit | server/index.js:2319 | built-in |
| GET | `/api/vehicles/:id/driving` | signed-in | json | weeks | server/index.js:2209 | built-in |

### Feedback and diagnostics reports (4)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/reports` | admin | json |  | server/index.js:1724 | built-in, sentry |
| POST | `/api/reports/preview` | admin | json |  | server/index.js:1734 | built-in |
| POST | `/api/reports/send` | admin 🔑 | json |  | server/index.js:1735 | built-in |
| PUT | `/api/reports/settings` | admin | json |  | server/index.js:1725 | built-in |

### Places and map (6)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/places` | signed-in | json |  | server/index.js:2468 | built-in, sentry |
| POST | `/api/places` | admin | json |  | server/index.js:2481 | built-in |
| DELETE | `/api/places/:id` | admin | json |  | server/index.js:2512 | built-in |
| PATCH | `/api/places/:id` | admin | json |  | server/index.js:2494 | built-in |
| GET | `/api/places/near` | signed-in | json | lat, lon, radius | server/index.js:3568 | built-in |
| GET | `/api/places/suggestions` | signed-in | json |  | server/index.js:2524 | built-in |

### Events (6)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/stars` | signed-in | json | vehicle | server/index.js:2155 | built-in |
| POST | `/api/stars` | signed-in | json |  | server/index.js:2161 | built-in |
| DELETE | `/api/stars/:id` | signed-in | json |  | server/index.js:2189 | built-in |
| PATCH | `/api/stars/:id` | signed-in | json |  | server/index.js:2181 | built-in |
| GET | `/api/vehicles/:id/event-map` | signed-in | json |  | server/index.js:2270 | built-in |
| GET | `/api/vehicles/:id/moments` | signed-in | json | date | server/index.js:2123 | built-in |

### Cleanup (policies and Move to trash) (8)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/vehicles/:id/policy` | signed-in | json |  | server/index.js:3709 | aurora, built-in, daylight, flux, horizon, sentry |
| PUT | `/api/vehicles/:id/policy` | admin | json |  | server/index.js:3710 | built-in, daylight, flux, horizon, sentry |
| POST | `/api/vehicles/:id/policy/run` | admin | json |  | server/index.js:3714 | built-in, daylight, flux, horizon, sentry |
| POST | `/api/vehicles/:id/protect` | admin | json |  | server/index.js:3636 | aurora, built-in, daylight, flux, horizon |
| DELETE | `/api/vehicles/:id/saved` | admin | json |  | server/index.js:1934 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/vehicles/:id/trash` | admin | json |  | server/index.js:3645 | aurora, built-in, daylight, flux, horizon |
| POST | `/api/vehicles/:id/trash-days` | admin | json |  | server/index.js:2027 | aurora, built-in, daylight, flux, horizon |
| POST | `/api/vehicles/:id/trash-preview` | admin | json |  | server/index.js:3661 | aurora, built-in, daylight, flux, horizon |

### Recycle Bin (5)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/bin` | signed-in | json | vehicle | server/index.js:3680 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/bin/:item/delete` | admin 🔑 | json |  | server/index.js:3687 | aurora, built-in, daylight, flux, horizon |
| POST | `/api/bin/:item/restore` | admin | json |  | server/index.js:3681 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/api/bin/:item/thumbnail` | signed-in | raw |  | server/index.js:3668 | sentry |
| POST | `/api/bin/empty` | admin 🔑 | json |  | server/index.js:3698 | aurora, built-in, daylight, flux, horizon |

### Power price and savings (2)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| PUT | `/api/settings/power` | admin | json |  | server/index.js:3838 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/api/vehicles/:id/savings-by-month` | signed-in | json | months | server/index.js:3562 | built-in |

### Viewer, clip ranges, telemetry and speed (17)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/media` | signed-in | raw: file bytes (Range requests), ?path= | path | server/index.js:4152 | aurora, built-in, daylight, flux, horizon, sentry, studio |
| GET | `/api/scrub` | signed-in | raw (image/jpeg): file bytes (Range requests), ?path= | path | server/index.js:4159 | built-in |
| POST | `/api/speeds/index` | admin | json |  | server/index.js:3586 | aurora, built-in, daylight, flux, horizon |
| GET | `/api/speeds/status` | signed-in | json |  | server/index.js:3585 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/studio/browse` | admin | json |  | server/index.js:3969 | aurora, built-in, daylight |
| GET | `/api/studio/context` | signed-in | json |  | server/index.js:3964 | aurora, built-in, daylight |
| POST | `/api/studio/exists` | signed-in | json |  | server/index.js:3908 | built-in |
| POST | `/api/studio/readDir` | signed-in | json |  | server/index.js:3894 | built-in |
| POST | `/api/studio/readFile` | signed-in | json |  | server/index.js:3902 | built-in |
| GET | `/api/studio/settings` | signed-in | json |  | server/index.js:3945 | built-in |
| POST | `/api/studio/settings` | admin | json |  | server/index.js:3946 | built-in |
| POST | `/api/studio/stat` | signed-in | json |  | server/index.js:3912 | built-in |
| POST | `/api/studio/thumbnail` | signed-in | json |  | server/index.js:3916 | built-in |
| POST | `/api/studio/trashFolder` | admin | json |  | server/index.js:3926 | built-in |
| GET | `/api/telemetry` | signed-in | raw (application/json; charset=utf-8) | path | server/index.js:2097 | aurora, built-in, daylight, flux, horizon, studio |
| POST | `/api/telemetry/speeds` | signed-in | json |  | server/index.js:3592 | horizon |
| GET | `/api/vehicles/:id/speeds` | signed-in | json | date | server/index.js:2115 | aurora, flux, horizon |

### Footage and catalog (14)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/exports` | signed-in | json | vehicle | server/index.js:1783 | — |
| POST | `/api/exports` | signed-in | json |  | server/index.js:1776 | built-in |
| DELETE | `/api/exports/:id` | signed-in | json |  | server/index.js:1789 | built-in |
| GET | `/api/exports/:id` | signed-in | json |  | server/index.js:1784 | built-in |
| GET | `/api/exports/:id/file` | signed-in | raw (video/mp4) |  | server/index.js:1790 | built-in |
| GET | `/api/vehicles/:id/archive-gaps` | signed-in | json |  | server/index.js:2658 | daylight |
| GET | `/api/vehicles/:id/days` | signed-in | json | limit, offset | server/index.js:1994 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/vehicles/:id/exports` | signed-in | json |  | server/index.js:1774 | built-in |
| GET | `/api/vehicles/:id/integrity` | signed-in | json |  | server/index.js:2553 | built-in, sentry |
| POST | `/api/vehicles/:id/integrity` | admin | json |  | server/index.js:2554 | built-in, sentry |
| GET | `/api/vehicles/:id/recordings` | signed-in | json | limit, offset, protected | server/index.js:2062 | aurora, built-in, daylight, flux, horizon |
| GET | `/api/vehicles/:id/recordings/:rid` | signed-in | json |  | server/index.js:3609 | aurora, built-in, daylight, flux, horizon |
| GET | `/api/vehicles/:id/recordings/:rid/thumbnail` | signed-in | raw |  | server/index.js:3623 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/vehicles/:id/scan` | admin | json |  | server/index.js:1963 | aurora, built-in, daylight, flux, horizon |

### Vehicles and shares (6)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/vehicles` | signed-in | json |  | server/index.js:1744 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/vehicles` | admin 🔑 | json |  | server/index.js:1905 | aurora, built-in, daylight, flux, horizon, sentry |
| DELETE | `/api/vehicles/:id` | admin 🔑 | json |  | server/index.js:1942 | aurora, built-in, daylight, flux, horizon, sentry |
| PUT | `/api/vehicles/:id` | admin 🔑 | json |  | server/index.js:1911 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/vehicles/:id/reconnect` | admin | json |  | server/index.js:1958 | aurora, daylight, flux, horizon |
| POST | `/api/vehicles/test-smb` | admin | json |  | server/index.js:1898 | aurora, built-in, daylight, flux, horizon, sentry |

### Notifications (5)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/notification-rules` | signed-in | json |  | server/index.js:1460 | built-in, sentry |
| PUT | `/api/notification-rules` | admin | json |  | server/index.js:1464 | built-in, sentry |
| GET | `/api/notifications` | signed-in | json | open, vehicle | server/index.js:3822 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/notifications/:id/dismiss` | signed-in | json |  | server/index.js:3823 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/notifications/read` | signed-in | json |  | server/index.js:3827 | aurora, daylight, flux, horizon, sentry |

### Activity (jobs) (2)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/jobs` | signed-in | json | limit, vehicle | server/index.js:3724 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/jobs/clear` | admin | json |  | server/index.js:3739 | aurora, built-in, daylight, flux, horizon, sentry |

### Health, stats and logs (19)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/health` | signed-in | json |  | server/index.js:1492 | built-in, sentry |
| GET | `/api/health/banner` | signed-in | json |  | server/index.js:1497 | built-in |
| POST | `/api/health/run` | admin | json |  | server/index.js:1493 | built-in, sentry |
| GET | `/api/logs` | admin | json | level, limit, scope | server/index.js:1239 | aurora, built-in, daylight, flux, horizon |
| GET | `/api/logs/archive` | admin | json |  | server/index.js:1282 | aurora, built-in, daylight, flux, horizon |
| GET | `/api/logs/archive/:name` | admin | raw (text/plain; charset=utf-8) |  | server/index.js:1283 | aurora, built-in, daylight, flux, horizon |
| POST | `/api/logs/clear` | admin | json |  | server/index.js:1277 | aurora, built-in, daylight, flux, horizon |
| GET | `/api/logs/download` | admin | raw (text/plain; charset=utf-8) |  | server/index.js:1293 | aurora, built-in, daylight, flux, horizon |
| GET | `/api/logs/search` | admin | raw (text/plain; charset=utf-8) | download, from, level, q, scope, to | server/index.js:1517 | built-in, sentry |
| POST | `/api/metrics/disable` | admin 🔑 | json |  | server/index.js:1341 | built-in, sentry |
| POST | `/api/metrics/enable` | admin 🔑 | json |  | server/index.js:1334 | built-in, sentry |
| GET | `/api/metrics/settings` | admin | json |  | server/index.js:1333 | built-in, sentry |
| GET | `/api/stats` | signed-in | json |  | server/index.js:3781 | aurora, built-in, daylight, flux, horizon, sentry, studio |
| GET | `/api/stats/export.csv` | signed-in | raw (text/csv; charset=utf-8) | range | server/index.js:3813 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/api/stats/history` | signed-in | json | range | server/index.js:3809 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/api/support-bundle` | admin | raw (application/zip) |  | server/index.js:1542 | built-in, sentry |
| GET | `/api/system` | signed-in | json |  | server/index.js:1153 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/healthz` | public | json: plain "ok" |  | server/index.js:4029 | — |
| GET | `/metrics` | metrics-token | json: Prometheus text; Bearer token made in Health; 404 while off |  | server/index.js:4010 | built-in |

### Converter and encoder (2)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| POST | `/api/converter/invoke/:name` | admin | json |  | server/index.js:3878 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/api/converter/previews/:id/images/:asset` | admin | binary (image/jpeg, private/no-store) |  | lean/src/wire/converter_preview.rs:image | sentry |

### CAN logs (35)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/can/clip` | signed-in | raw (application/json; charset=utf-8) | cols, path, signals, step | server/index.js:2713 | built-in |
| POST | `/api/can/disable` | admin 🔑 | json |  | server/index.js:3081 | built-in |
| POST | `/api/can/enable` | admin 🔑 | json |  | server/index.js:3069 | built-in |
| GET | `/api/can/export/bundle` | admin | raw (application/zip) | candump, check, key | server/index.js:3374 | built-in |
| GET | `/api/can/export/decoded` | admin | raw (text/csv; charset=utf-8) | check, key, mode, signals | server/index.js:3477 | built-in |
| GET | `/api/can/export/new-ids` | admin | raw (text/csv; charset=utf-8) | format, key, since | server/index.js:3536 | built-in |
| GET | `/api/can/files` | admin | json | limit | server/index.js:3166 | built-in |
| DELETE | `/api/can/files/:name` | admin 🔑 | json |  | server/index.js:3178 | built-in |
| GET | `/api/can/files/:name/candump` | admin | raw (text/plain; charset=us-ascii) |  | server/index.js:3340 | built-in |
| GET | `/api/can/files/:name/download` | admin | raw |  | server/index.js:3325 | built-in |
| POST | `/api/can/files/:name/use` | admin 🔑 | json |  | server/index.js:3154 | built-in |
| GET | `/api/can/id-events` | signed-in | json | before, from, gap, id, limit, resume, to | server/index.js:2804 | built-in |
| POST | `/api/can/keep` | admin 🔑 | json |  | server/index.js:3045 | built-in |
| POST | `/api/can/logs/:name` | can-token | json: CAN Bridge API (also on CAN_PORT); Bearer upload token, HTTPS only |  | server/index.js:3000 | — |
| GET | `/api/can/logs/ping` | can-token | json: CAN Bridge API (also on CAN_PORT); Bearer upload token, HTTPS only |  | server/index.js:2980 | — |
| POST | `/api/can/logs/status` | can-token | json: CAN Bridge API (also on CAN_PORT); Bearer upload token, HTTPS only |  | server/index.js:2985 | — |
| GET | `/api/can/now` | can-now-token | json: Live CAN stats for a Stream Deck (JSON); the read-only token made in the CAN Nerd panel (?token= or Bearer); 404 while off |  | server/index.js:4024 | built-in |
| GET | `/api/can/now/:stat` | can-now-token | raw (text/plain; charset=utf-8): one stat as plain text (also /<stat>.txt); the Stream Deck token; 404 while off |  | server/index.js:4024 | — |
| GET | `/api/can/now/ca.crt` | public | raw (application/x-x509-ca-cert): the local certificate authority for the Stream Deck plugin's pin; only while a Stream Deck link is on |  | server/index.js:1362 | — |
| POST | `/api/can/pairing/:key/could-not-sign` | admin 🔑 | json |  | server/index.js:3141 | built-in |
| POST | `/api/can/pairing/:key/forget` | admin 🔑 | json |  | server/index.js:3131 | built-in |
| POST | `/api/can/pairing/:key/trust` | admin 🔑 | json |  | server/index.js:3120 | built-in |
| GET | `/api/can/raw` | signed-in | json | from, path, probe, to | server/index.js:2808 | built-in |
| GET | `/api/can/search` | signed-in | json | all, from, limit, op, resume, signal, to, value | server/index.js:2801 | built-in |
| GET | `/api/can/settings` | admin | json |  | server/index.js:3023 | built-in |
| GET | `/api/can/signals` | signed-in | json | path | server/index.js:2688 | built-in |
| DELETE | `/api/can/stream-deck` | admin | json |  | server/index.js:1450 | built-in |
| GET | `/api/can/stream-deck` | signed-in | json |  | server/index.js:1421 | built-in |
| POST | `/api/can/stream-deck` | admin | json |  | server/index.js:1426 | built-in |
| GET | `/api/can/stream-deck/plugin` | signed-in | raw (application/octet-stream) |  | server/index.js:1435 | built-in |
| POST | `/api/can/tokens` | admin 🔑 | json |  | server/index.js:3101 | built-in |
| DELETE | `/api/can/tokens/:id` | admin 🔑 | json |  | server/index.js:3109 | built-in |
| POST | `/api/can/vehicle-map` | admin 🔑 | json |  | server/index.js:2823 | built-in |
| GET | `/api/can/vehicle-signals` | signed-in | json | vehicle | server/index.js:2799 | built-in |
| POST | `/api/can/viewer-car-data` | admin | json |  | server/index.js:3037 | built-in |

### Helper servers (nodes) (19)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/nodes` | admin | json |  | server/index.js:1802 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/nodes` | admin 🔑 | json |  | server/index.js:1806 | aurora, built-in, daylight, flux, horizon, sentry |
| DELETE | `/api/nodes/:id` | admin | json |  | server/index.js:1869 | aurora, built-in, daylight, flux, horizon, sentry |
| PUT | `/api/nodes/:id` | admin 🔑 | json |  | server/index.js:1834 | aurora, built-in, daylight, flux, horizon, sentry |
| DELETE | `/api/nodes/:id/benchmark` | admin | json |  | server/index.js:1824 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/api/nodes/:id/benchmark` | admin | json |  | server/index.js:1817 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/nodes/:id/benchmark` | admin | json |  | server/index.js:1818 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/nodes/:id/slots` | admin | json |  | server/index.js:1825 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/nodes/worker` | admin | json |  | server/index.js:1875 | aurora, built-in, daylight, flux, horizon, sentry |
| DELETE | `/api/nodes/worker/mains/:id` | admin | json |  | server/index.js:1890 | aurora, built-in, daylight, flux, horizon, sentry |
| DELETE | `/api/nodes/worker/pair` | admin | json |  | server/index.js:1889 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/nodes/worker/pair` | admin 🔑 | json |  | server/index.js:1882 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/node/v1/info` | node-token | json: HTTPS only; a paired main server's token |  | server/nodeWorker.js:683 | — |
| POST | `/node/v1/jobs` | node-token | json: HTTPS only; a paired main server's token |  | server/nodeWorker.js:684 | — |
| DELETE | `/node/v1/jobs/:id` | node-token | json: HTTPS only; :id is 32 hex characters |  | server/nodeWorker.js:714 | — |
| GET | `/node/v1/jobs/:id` | node-token | json: HTTPS only; :id is 32 hex characters |  | server/nodeWorker.js:713 | — |
| GET | `/node/v1/jobs/:id/output` | node-token | json: HTTPS only; :id is 32 hex characters |  | server/nodeWorker.js:718 | — |
| POST | `/node/v1/pair` | public | json: pairing with the one-time code shown on the node; HTTPS only |  | server/nodeWorker.js:672 | — |
| POST | `/node/v1/slots` | node-token | json: HTTPS only; a paired main server's token |  | server/nodeWorker.js:685 | — |

### Other (settings, interface, updates, snapshots, dashboards) (16)

| Method | Path | Access | Answer | Query | Defined | Called from |
| --- | --- | --- | --- | --- | --- | --- |
| GET | `/api/dashboards` | signed-in | json |  | server/index.js:2458 | built-in |
| PUT | `/api/dashboards` | signed-in | json |  | server/index.js:2459 | built-in |
| GET | `/api/settings` | signed-in | json |  | server/index.js:3832 | aurora, built-in, daylight, flux, horizon, sentry |
| PUT | `/api/settings/appearance` | admin | json |  | server/index.js:3851 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/api/settings/work-limits` | admin | json |  | server/index.js:3861 | built-in |
| PUT | `/api/settings/work-limits` | admin | json |  | server/index.js:3862 | built-in |
| GET | `/api/snapshots` | admin | json |  | server/index.js:1502 | built-in, sentry |
| POST | `/api/snapshots` | admin | json |  | server/index.js:1503 | built-in, sentry |
| POST | `/api/snapshots/:name/restore` | admin 🔑 | json |  | server/index.js:1508 | built-in, sentry |
| GET | `/api/ui-packs` | signed-in | json |  | server/index.js:1245 | aurora, built-in, daylight, flux, horizon, sentry |
| DELETE | `/api/ui-packs/:id` | admin | json |  | server/index.js:1260 | aurora, built-in, daylight, flux, horizon, sentry |
| PUT | `/api/ui-packs/active` | admin 🔑 | json |  | server/index.js:1246 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/api/ui-packs/original.zip` | admin | raw (application/zip) |  | server/index.js:1269 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/ui-packs/upload` | admin 🔑 | json |  | server/index.js:4170 | aurora, built-in, daylight, flux, horizon, sentry |
| GET | `/api/updates` | signed-in | json |  | server/index.js:3874 | aurora, built-in, daylight, flux, horizon, sentry |
| POST | `/api/updates/check` | admin | json |  | server/index.js:3875 | aurora, built-in, daylight, flux, horizon, sentry |

