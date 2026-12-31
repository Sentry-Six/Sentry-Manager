# Sentry USB

Sentry USB runs on a Raspberry Pi
in the car. It records the car's dashcam clips and, when the car is home,
copies (archives) them to a share on the NAS. Sentry Manager reads that
same share. This page is Sentry Manager's side of the agreement between
the two, so that neither undoes the other's work.

Sentry USB's side is in its own repository (`run/archiveloop` and
`run/rsync_archive/archive-clips.sh`). Sentry USB `v3.28.10-test.5` or later
is needed for the checks below.

## The Sentry USB tab

There is no pairing and no link: everything comes from the share. Each time
the Pi is home and reaches its archive share, it writes a small file of basic
information there (below), and the **Sentry USB** tab (in the top tabs, where
Policies used to be) shows it for each car whose share has one:

- the Sentry USB's version, and **as of** when the Pi wrote the file (the Pi
  writes only while it reaches the share, so away from home this is the last
  time it was home);
- its storage: **space used** and **space left**, and the size of the car's
  drives on it (cam, music, light shows, boombox);
- the **Car** card (Sentry USB with its Tesla BLE telemetry set up): the
  battery and whether it is charging, the inside and outside temperature, each
  tire's pressure with how old the reading is, the overall tire state, and
  whether the car is parked or driving. It never shows where the car is.

Temperatures and pressures use the app's own unit choice: miles shows °F and
psi, kilometres °C and bar. Watch-only accounts see the tab too; nothing on it
changes anything on the Pi. Sentry USB's own settings, updates and logs are on
its own web page.

With *Share diagnostics with the developers* on (Settings → Help & feedback),
the hourly heartbeat says only whether any share has a Sentry USB info file
(yes or no): never its name, version, storage or car data
([reports-api.md](reports-api.md#the-heartbeat)).

### The info file: `.sentryusb/device-status.json`

Written by Sentry USB at the share root (the folder holding `RecentClips/`,
next to `archive-status.json`), replaced atomically (written to
`device-status.json.tmp` in the same folder, then renamed):

- at the start and the end of every archive cycle, and
- every 5 minutes while the share is reachable, and
- at most once a minute when a car reading changes while it is reachable.

With rsync or rclone archiving nothing stays mounted, so the Pi sends the file
only at the start and the end of each archive cycle (rsync uses its own
temporary name instead of `device-status.json.tmp`). Sentry USB
`v3.28.10-test.35` or later writes it.

```json
{
  "schema": 1,
  "written_unix": 1762800000,
  "version": "v3.28.10-test.35",
  "storage": { "total_bytes": 256060514304, "used_bytes": 98100000000, "free_bytes": 157960514304 },
  "drives": [
    { "name": "cam", "size_bytes": 64424509440 },
    { "name": "music", "size_bytes": 4294967296 }
  ],
  "cpu_temp_c": 51.2,
  "car": {
    "battery":  { "pct": 89, "charging": false, "at": 1762800000 },
    "interior": { "c": 9.4, "at": 1762800000 },
    "exterior": { "c": 7.8, "at": 1762799940 },
    "tires": {
      "fl": { "kpa": 290.3, "at": 1762792800 }, "fr": { "kpa": 289.6, "at": 1762792800 },
      "rl": { "kpa": 288.9, "at": 1762771200 }, "rr": { "kpa": 291.6, "at": 1762771200 },
      "state": "optimal"
    },
    "drive": { "state": "parked", "since": 1762791000, "at": 1762799990 }
  }
}
```

| Field | Type, unit, range | Notes |
|---|---|---|
| `schema` | integer, `1` | a file with another schema is not read |
| `written_unix` | integer, Unix seconds | when the Pi wrote it ("as of"); a time before 2017 or more than a day ahead of the server's clock makes the file unreadable |
| `version` | string, at most 64 characters, optional | the Sentry USB version |
| `storage.total_bytes`, `.used_bytes`, `.free_bytes` | integers, bytes, optional | the Pi's own storage that holds the car's drives and snapshots |
| `drives[]` | at most 8 of `{ name, size_bytes }`, optional | `name` is `cam`, `music`, `lightshow` or `boombox`; `size_bytes` the drive's size as the car sees it |
| `cpu_temp_c` | number, °C, -40 to 125, optional | the Pi's CPU temperature |
| `car` | object, optional | exactly the readings, types and ranges of the Car card (below); a reading with a wrong type, an out-of-range value or a bad time is dropped, the others are kept |

`car` fields: `battery.pct` (0 to 100) and `battery.charging` (boolean,
optional); `interior.c` (-60 to 100) and `exterior.c` (-70 to 70), °C; tires
`fl`, `fr`, `rl`, `rr` as `{ kpa }` (0 to 1000; kPa = psi × 6.894757) and
`tires.state` (`optimal`, `check` or `unsafe`, the worst tire against the
Pi's `TIRE_PSI_BANDS`); `drive.state` (`parked` or `driving`) and
`drive.since` (parked: when the last drive ended). Each reading may carry
`at`, Unix seconds, when it was taken (for a tire: when the car last heard
its sensor). Never the car's place, position, odometer or VIN.

**Everything except `schema` and `written_unix` is optional**: what the Pi
does not have, it leaves out. The file may be up to 16 KiB; a larger one is
not read. Sentry Manager reads it on every scan of the share and when the
tab is opened (re-reading only when its size or time changed), never writes
it, and never indexes it as footage. A file older than 24 hours is shown as
"not heard from since".

A new info file or a new `car-files.tsv` does not make open pages reload their
lists of footage; only a change of the archive status is announced.

## What you see

On the **Footage** page of every interface, a line under the heading says what
the Sentry USB last did for the selected car. It only shows when the share has
a Sentry USB status file. Tap it to see the details.

| Sentry USB is | The line reads, for example |
|---|---|
| done, all good | Sentry USB · last archive 3:07 PM ok · 120 clips · verified 120, 2 of them re-encoded by Sentry Manager |
| sending clips now | Sentry USB · sending 48 clips (from 2:40 PM to 3:12 PM) · expected by 3:41 PM |
| stuck mid-transfer | Sentry USB · waiting: the car left during the 3:20 PM transfer; its 48 clips stay on the Pi and arrive with the next archive |
| failed | Sentry USB · last archive 3:07 PM failed · 20 clips not sent, retried next archive |
| silent for a day | Sentry USB · not heard from since Nov 5, 3:30 PM (dimmed) |

**Expected by** is worked out from the average speed since the transfer
started: the clips that reached the share since then (by when each landed
there), over the time it has run (the API's `transfer.arrived.bytesPerSecond`).
It needs no page open and survives a restart. The Pi's own guess
(`expectedFinishAt`) is made once, when the transfer starts, and counts clips
already on the share as still to copy; it is shown for the first minute, until a
clip has arrived, when nothing new has arrived for 10 minutes (while it is still
ahead), and beside the measured time in the details.

Times are in the car's time zone, like the rest of the Footage page. The
details list the checksum results (matched the Pi, re-encoded on the server,
being re-sent, no Pi copy, still queued, and why the checks stopped early, if
they did), whether the Pi deletes its own copies after checking them
(auto-delete), the device name, and when the status was written and read.
While Sentry USB is sending, the line refreshes every minute.

**Checksums recorded** in the details says how many clips Sentry Manager
wrote a checksum line for today (counting the lines a conversion in place
writes for the originals it replaces, so a car with auto-convert does not read
0), when the last one was, and how many are
waiting (for example `12 clips today · last at 3:05 PM · 4 waiting`; see
"Every arrived clip gets a checksum line" below). While the older clips on the
share are still being read the first time it says how far that is instead,
for example `Recording checksums for older clips: 12,400 of 35,480 · about 2 h
left`, and the usual line again once they are done. An admin also sees the
**Record checksums for older clips** setting there (on by default).

A day whose clips were still being sent when the car drove off gets a grey-blue
**Waiting for Sentry USB** tag instead of **Partly archived?**. Nothing is
lost: the clips stay on the Pi, and the transfer carries on at the next archive.

A day whose missing footage is explained by snapshots the Pi did not take
gets an amber **Pi missed snapshots** tag instead of **Partly archived?**, and
the details list **Snapshots** (`every 58 min`) and **Missed snapshots (7
days)** (how many, and the latest, or `none`). See "Missed snapshots" below.

## Files on the share that belong to Sentry USB

Sentry Manager never indexes, counts, converts or flags as missing:

- `.sentryusb/` (Sentry USB's status file, its info file and its list of
  what the car wrote; Sentry Manager reads those three on purpose, but
  never indexes them as footage),
- `.sentryusb-partial/` folders inside clip folders (an upload that was cut
  off and resumes later),
- `.sentryusbtmp/` (the temporary folder of SMB and NFS uploads),
- `*.mp4.mismatch-<time>` files (a copy that failed its checksum, renamed
  aside by Sentry USB and sent again).

In general: anything whose name starts with a dot, and anything that does not
end in `.mp4`, is not footage. Sentry USB never deletes anything on the share.

## Converting clips in place

Sentry USB checks every clip it sends: it compares the SHA-256 of the copy on
the share with the one on the Pi, and with auto-delete on it checks again at
least an hour later before deleting the Pi's copy. When Sentry Manager
converts a clip in place ("replace originals"), the new file can never match
the Pi's, so Sentry Manager does three things that let Sentry USB tell a
conversion from a damaged upload:

1. **It writes down the original's checksum first.** Before replacing a clip,
   it hashes the original and appends one line to
   `.sentrymanager/original-checksums.sha256` at the share root (the folder
   that holds `RecentClips/`). The line is in `sha256sum` format: 64 lowercase
   hex digits, two spaces, and the path from the share root, for example
   `3f…a9  RecentClips/2026-11-08/2026-11-08_12-59-00-front.mp4`. The line is
   flushed to disk (fsync) before the original is replaced, so a failed
   replace leaves only a harmless line. A later line for the same path wins.
   Lines are kept for at least 30 days; older ones may be pruned by writing a
   new file and renaming it over the old one.
2. **It replaces the clip in one step.** The converted file is written under a
   temporary name (dot-prefixed or not ending in `.mp4`) and then renamed over
   the original, so a half-written clip never appears under the real name.
3. **The result is recognisable.** Same folder and name, an MP4 with H.265
   (`hvc1` or `hev1`) or AV1 (`av01`) video, and its index (`moov`) in the
   first or last MiB of the file.

Sentry USB then counts the clip as verified ("re-encoded on the server by
Sentry Manager"), never renames it aside and never sends it again. If the
checksum written down differs from the Pi's, the upload was damaged before it
was converted: Sentry USB renames the converted file aside and sends the
original again, and Sentry Manager converts it again later.

Converting to a separate folder ("keep originals") leaves the originals alone
and needs none of this.

## Every arrived clip gets a checksum line

Sentry USB verifies from Sentry Manager's record first: a clip with a line
in `.sentrymanager/original-checksums.sha256` is compared with the Pi's own
hash and never read back over the network. A clip without a line waits up to
24 hours for one, then the Pi reads the share's copy back in full. So Sentry
Six Manager writes a line for **every clip once it has fully arrived**,
converted or not (already H.265, an excluded folder, a conversion that failed
or was skipped), not only before conversions:

- The line is the SHA-256 of the clip on the share as it is now, in the same
  file and format as the conversion's lines (appended, fsynced, pruned the
  same way). It is the same hash a later in-place conversion writes for the
  original; a later line for the same path wins and an equal one changes
  nothing.
- A damaged upload gets its true (damaged) hash, so the Pi sees the mismatch
  and sends the clip again. The new upload is a new file and gets a new line.
- Only for shares whose root (the folder holding `RecentClips/`) has a
  `.sentryusb/` folder. Nothing is written on any other share.
- Which clips: **every** Tesla clip (`YYYY-MM-DD_HH-MM-SS-<camera>.mp4`) in
  `RecentClips/`, `SentryClips/`, `SavedClips/` and `TeslaTrackMode/` found by
  the inventory scan, however old. Turning **Record checksums for older clips**
  off in the Sentry USB details (admins; per car;
  `POST /api/vehicles/:id/sentry-usb/record` with `{ "older": false }`) limits
  it to clips whose own time, modification time or arrival on the share (birth
  time, else change time) is within the last 7 days, as before.
- Order: newest first, and fresh arrivals never wait behind the old archive.
  Each pass first takes the clips of the last 7 days, for every car (those that
  arrived in the last 48 hours first, then by the clip's own time, newest
  first), then the older ones (the backlog), newest first by the clip's own
  time. New clips found by a scan while the backlog is being read end that pass
  after the file in hand (at once when that file is waiting for a conversion to
  end), and the next pass starts with them.

Skipped, and why:

| Clip | Why |
|---|---|
| in the range Sentry USB is still copying (status file `transferring`) | not fully arrived; recorded after the transfer |
| modified or renamed into place in the last minute | may still be written |
| one a conversion is working on right now | its own line comes with the conversion |
| unchanged (same size, modification time and inode) since its line | already recorded |
| the output of our own in-place conversion | the record keeps the original's hash for it; the converted bytes never get a line |
| any other H.265 / AV1 clip | not what the Pi uploaded and not converted here, so its hash proves nothing (the Pi marks it unconfirmed by codec) |
| dot-named files and folders, `*.mismatch-*`, `TEMP-H265-…` / `BACKUP-…` | not clips (see above) |

A clip replaced while it is being hashed (a re-upload, a conversion) is
noticed by its size, modification time and inode afterwards, and its hash is
dropped; the new file is hashed on the next pass.

**Cost.** One file at a time across all cars, read in 1 MiB pieces at most
64 MiB/s, at most 300 clips a
pass (the next pass follows half a minute later while more are waiting). While
a conversion runs, only clips that arrived in the last 48 hours are read, at
most 24 MiB/s; older ones wait until it is over. Nothing is read while a speed
test (the benchmark) runs. A pass
runs after every inventory scan and every 10 minutes. Measured: SHA-256 with
the reads takes about 1.1 CPU-seconds per GiB (some 900 MiB/s unlimited on one
core), so at the 64 MiB/s limit it is roughly 8% of one core while it reads;
reading is from the NAS's own disk (over the container's mount), never over the
car's Wi-Fi. A day of driving (some tens of GB) takes several minutes. The
whole archive is read once, the first time: 550 GB (about 35,000 clips) is
about 2.3 hours of reading at the limit, some 3.3 hours with the half-minute
pauses between passes, longer while conversions run (the older clips wait for
them). After
that only new clips are read.

What was recorded is kept in `<data>/arrival-checksums/<car>.json` and
`<car>.log` (path, size, modification time, inode, when; a compact snapshot by
folder plus a journal of the changes, appended in batches and folded into the
snapshot now and then, not rewritten per clip). An entry stays as long as its
clip is on the share unchanged, however old, so a clip is never read twice;
entries go only when the clip is gone (or replaced: a new file is hashed
again).

**Pruning.** The record's own lines are kept at least 45 days by when they were
written and older ones may be pruned (see "Converting clips in place"),
whatever the clip's date. That is enough: the Pi only needs a clip's line
within its first day or so after the upload (it waits up to 24 hours for it,
then checks the clip itself), and a clip whose line was pruned is not hashed
again (its entry above stays). So an old clip recorded in the backlog keeps
its line at least 45 days after it was written, then only the entry.

## The status file

Sentry USB writes `.sentryusb/archive-status.json` at the share root when a
transfer starts and when an archive (and its checks) finishes. Sentry
Manager reads it to:

- **leave arriving clips alone:** while the state is `transferring`, the clips
  from `first_clip` to `last_clip` (by name) are still arriving, so nothing in
  that range is flagged as missing or converted yet. When the last file is not a
  clip (an event's `event.json`, `event.mp4` or `thumb.png`), that is every clip
  from the first on. Past `give_up_unix` (a day after the start when there is
  none) they convert as usual, except a file that changed in the last 10
  minutes;
- **say "waiting for Sentry USB":** still `transferring` after `give_up_unix`
  means the car drove off or the Pi lost its connection. The days in that
  range get the **Waiting for Sentry USB** tag instead of a missing-footage
  warning;
- **show the line above,** from `archive`, `verification`,
  `auto_delete_enabled` and `transfer`. A file older than 24 hours is shown as
  "not heard from since";
- **explain missing footage by missed snapshots,** from the optional
  `snapshot_interval_s` and `snapshots` (below).

The file may be up to 256 KiB; a larger one is not read.

### Missed snapshots

The Pi snapshots the car's USB drive every `SNAPSHOT_INTERVAL` (3480 s, 58
min, by default) and archives the snapshots later. The car keeps only about
the last hour of RecentClips, so when two snapshots in a row are much further
apart than that, the footage in between was overwritten on the car before any
snapshot caught it. Two optional fields (still schema 1; a file without them
reads as before) let Sentry Manager say so:

```json
"snapshot_interval_s": 3480,
"snapshots": [
  { "name": "snap-000010", "started_unix": 1794217860 },
  { "name": "snap-000011", "started_unix": 1794228300 }
]
```

- `snapshot_interval_s`: the configured interval in seconds, an integer from
  60 to 86400 (anything else is ignored, and 3480 is assumed).
- `snapshots`: every snapshot the Pi took in the last 7 days, oldest first,
  at most 1000, **including snapshots since released or deleted**: a
  snapshot left out looks like a missed one. `started_unix` (an integer, Unix
  seconds) is when the snapshot started; `name` is optional, at most 64
  characters of `A-Z a-z 0-9 . _ -`. Entries that are not like that are left
  out; the list is sorted, one entry per time, and only the newest 1000 kept.

How Sentry Manager uses them:

- Two consecutive snapshots more than the interval plus 7 minutes apart are a
  **missed snapshot** gap. Its lost window is from the earlier snapshot's
  start to the later one's start less 60 minutes (what the car keeps); a gap
  of an hour or less loses nothing.
- List the runs that found the drive unchanged too (the Pi discards a copy
  identical to the last one): parked, a car can write nothing to its drive
  for hours, and such a run is not a missed snapshot. Any extra field on an
  entry (`"kept": false`) is ignored.
- Missing minutes the archive check found (CAN Bridge shows the car driving
  with no footage, a drive cut off; parked time never counts) that fall in a lost
  window are explained by it: the day's tag reads **Pi missed snapshots**,
  and its text adds, for example, "Sentry USB took no snapshot between
  9:56 AM and 12:50 PM (2 h 54 min; it should take one every 58 min), and the
  car keeps only about an hour, so the footage from 9:56 to about 11:50 AM was
  overwritten before it was copied" (at most three gaps named, then "and N
  more times"). The missing-minute count is unchanged.
- A gap alone is not called missing footage: before the first snapshot after
  a pause the car may have been asleep and recorded nothing. Only minutes
  that other evidence shows missing are explained by it.
- The Sentry USB details show the interval and the gaps of the last 7 days.

The API gives them (in milliseconds) as `snapshots` in
`GET /api/vehicles/:id/sentry-usb` (`null` when the file has no list):
`{ interval, intervalReported, count, firstAt, lastAt, times, missed: [{ from,
to, minutes, lostTo }] }` (`lostTo` is `null` for a gap that loses nothing).
A day in `GET /api/vehicles/:id/days` whose missing minutes are explained has
`archive.missedSnapshots`: `[{ from, to, lostTo, minutes, missingMinutes }]`
(the car's clock, `YYYY-MM-DD_HH-MM-SS`; `minutes` the length of the gap,
`missingMinutes` the day's missing minutes in it) and
`archive.missedSnapshotMinutes`; both are `null` / `0` otherwise.

The server gives the file, read and in milliseconds, at
`GET /api/vehicles/:id/sentry-usb` (`{ "present": false }` when there is none),
with `record`: `{ enabled, today, lastAt, pending, lines, windowDays, older,
backlog, canBackfill }` (the checksum lines written for arrived clips, above).
`older` is the **Record checksums for older clips** setting; `backlog` is
`null` while it is off (or before the first pass), else the clips older than
the 7 days: `{ total, done, left, failed, bytesLeft, etaMinutes }` (`done` of
`total` looked at, `bytesLeft` still to read, `etaMinutes` an estimate at the
measured speed with the pauses between passes). `pending` counts the clips of
the last 7 days still waiting. `canBackfill`: this account may change the
setting (admins).

## What the car wrote (`car-files.tsv`)

From Sentry USB test.27 on, the Pi also writes `.sentryusb/car-files.tsv`
beside the status file. Every 10 minutes it lists the clips on the car's USB
drive (from an instant read-only copy, independent of its snapshots) and adds
each clip it has not seen yet, or that grew since. UTF-8, tab-separated, one
header line starting with `#`:

```
# first_seen_unix	path	size	mtime_unix
1762800000	RecentClips/2026-11-10_12-00-00-front.mp4	30000000	1762790000
```

- The path is the car's own layout: RecentClips is flat
  (`RecentClips/<name>.mp4`), while the share has
  `RecentClips/<YYYY-MM-DD>/<name>.mp4`. Sentry and Saved clips keep their
  event folder (`SentryClips/<event>/<name>.mp4`) on both.
- `.mp4` only, the last 7 days, and clips the car later deleted stay listed.
  A clip listed again with a later first-seen time grew: the largest size
  counts.

How Sentry Manager reads it:

- At most 32 MiB; a larger file is not read. It is parsed again only when its
  size or modification time changed (the Pi rewrites it every 10 minutes).
- A line that is not four fields of the right kind is skipped quietly, and so
  is a path that is absolute, has `..` or empty parts, a backslash, or is not a
  Tesla clip name. A header naming the four columns in another order is
  followed.
- Clips are matched to the share **by name, never by size** (Sentry
  Manager re-encodes clips, so sizes differ): a Recent clip by its file name,
  an event clip by its event folder and file name. Clips in the Recycle Bin
  count as on the share.

What it tells, per day and minute of the last 7 days (the archive check,
`server/archiveGap.js`):

| | When | Shown as |
|---|---|---|
| Fine | in the list and on the share | nothing |
| **Pi missed** | in the list, not on the share, and the Pi has archived since it saw the clip (an archive that went through started after the clip's last first-seen time; while a transfer runs, the clips it is still sending are left alone) | amber **Pi missed ~N min**; counted as missing footage, as before |
| **Car didn't record** | CAN Bridge shows the car driving, the list covers that minute, and has no clip for it | grey-blue **Car didn't record ~N min**; nothing is missing from the share, so no notification |
| **Unknown** | CAN Bridge shows driving with no footage, but the list can't speak for that minute: before its first line, after its last update, or while the Pi was off or restarting (a gap in the status file's `snapshots`) | only counted in the opened day; never "car didn't record" |
| On its way | in the list, not on the share, and the Pi has not archived since | only counted |
| Deleted in Manager | in the list, and deleted for good in Sentry Manager (the Recycle Bin emptied by hand or after N days, or a policy) | only counted, never missing |

Every delete for good in Sentry Manager goes through the Recycle Bin, and
each one is recorded (the clip's path and the time, in the database, kept 8
days and at most 50,000 entries; only clips at most 9 days old when deleted,
since older ones are out of the Pi's list anyway). "Delete its CAN data"
removes CAN logs only, never clips.

Parked minutes (gear P or no speed, Sentry Mode included) are never looked
at: the car writes no RecentClips then. Without the file (older Sentry USB),
everything works as before. Minutes a drive cut off is guessed to have lost
(the speed index) are dropped when the list shows the car wrote nothing then,
but never called "car didn't record" without CAN Bridge data.

The Pi logs a daily line ("Car files for 2026-11-10: 1234 RecentClips file(s)
covering 310 minute(s), 3 Sentry event(s), 1 saved clip(s)"). Sentry
Manager can't read that log, so it counts the same from the list (per day of
the clip's name) and shows it beside its own count of the share.

In the API, each day of `GET /api/vehicles/:id/days` has `carFiles` (`null`
without the file): `{ coverage: 'full' | 'partial' | 'none', car, share
({ recentFiles, minutes, sentryEvents, savedEvents }), carText, shareText,
piMissed, piMissedClips, carMissed, unknown, waiting, deleted, deletedClips,
runs: [{ kind ('pi' |
'car' | 'unknown' | 'waiting'), from, to, minutes, when, why }] }`, and a
day's `archive.carFiles` has the counts and runs. `GET
/api/vehicles/:id/archive-gaps` adds `carFiles: { present, error,
coveredFrom, coveredTo, days: [...] }`.

## Checking that it all works

1. Turn on automatic conversion with "replace originals" for the car, and let
   it convert some clips. `.sentrymanager/original-checksums.sha256` appears on
   the share and gets a line per arrived clip (and the converted ones' lines
   before they are replaced).
2. The Pi runs Sentry USB `v3.28.10-test.5` or later.
3. After the next archive, the Pi's `archiveloop` log shows
   `Archive verification: N matched, M re-encoded on the server by Sentry
   Manager, 0 to re-send, …`, and the Footage page's Sentry USB line says
   "verified …, M of them re-encoded by Sentry Manager".
4. On the Pi's Snapshots page, those snapshots show "Verified on archive", not
   "unconfirmed".
5. No `*.mismatch-*` files appear on the share, unless an upload really was
   damaged.
