# Encoder

[← Back to the README](../README.md)

![Encoder](images/encoder.png)

The Encoder is Sentry Studio's converter. It converts the
selected vehicle's footage straight on its share to save space, so more
fits before old recordings have to go: by default each original is replaced
by its verified H.265 or AV1 version (when the share supports a safe
replacement; see below). Keeping the originals and writing the converted
copies somewhere else is a choice you make in the Output section.

**Choose how to check each folder.** New jobs use **Full** for every
group. You can keep Full for SavedClips and SentryClips and pick **Quick**
for RecentClips to save time on everyday driving. If you include *Other
folders*, such as imports, they get their own choice too. In Sentry, make
these choices on the Review step for automatic shrinking or in Expert for
a manual run. You can also edit them in *Encoding per vehicle*.

Quick compares the streams, length, frame count, size and driving data.
Full also decodes every frame. **If you replace originals and choose Quick,
the Encoder deletes the original after the lighter check. A damaged frame
could go unnoticed.**
Use Full if you want to check every frame, especially on a new encoder.
A separate folder lets you keep the originals.

**When a change takes effect.** Each time an automatic job starts checking
a clip, it uses the stricter of the job's original choice for that folder
and the vehicle's current saved choice for it. This also applies when Retry
or a restart causes a clip to be checked again. A check already underway
keeps its result. If you switch to Full after a Quick check starts, the
Encoder can still save that copy or replace the original using the Quick
result. Switching to Quick cannot lower a job's original Full setting.

Manual jobs keep their own choices, including on Retry and after a restart.
Older Replace jobs still use Full. Older separate copies keep their previous
check unless you raise it for automatic conversion. Saving through an older
interface can raise the checks to Full for all groups.

**Let running Encoder jobs finish before going back to an older build.**
Older builds can reject jobs and automatic settings with per-folder checks.
They can also retry a folder using an earlier Quick setting before checking
your new settings. Check the folder choices before restarting automatic
conversion on an older build.

**Automatic conversion is per vehicle.** Pick a vehicle at the top of the
Encoder, choose its settings, and tick *Convert this source's new clips
automatically*: that vehicle's new clips are converted on the schedule with
those settings (codec, profile, output, parallel conversions), saved for it
alone. Vehicles you leave unticked are never converted by themselves. The
list under the checkbox shows which vehicles convert automatically and with
what. The schedule, the time window and off-peak are shared: each check goes
through the automatic vehicles one after another, one conversion at a time,
and a vehicle whose share is down doesn't hold up the others. The vehicle
picker is locked during a conversion. Cancelling an automatic conversion
leaves existing clips as they are. Clips that arrive later still convert by
themselves, and *Check now* or saving the vehicle's settings converts the
rest too.

**Encoding per vehicle** (Encoder → *Encoding per vehicle*; in the example
interfaces, its own page next to the Encoder) shows one card per vehicle with
what it converts with, in plain words: codec, size (profile and about how much
smaller, quality level or custom bitrate), whether clips that miss the target
are kept, output (replace originals or a separate folder), verification, clip
groups and their order, devices, and automatic conversion with its schedule.
*Edit* (or *Set up* for a vehicle with nothing saved) changes them with the
same checks as a run you start, including the confirmation for replacing
originals; settings can be saved with automatic conversion off, and turning
it off keeps them. In the Encoder, the picked vehicle's saved settings show
in one line ("Model 3 saved settings: H.265 · Balanced · Replace · Full")
with *Load these*, which fills the form only when you click it. When a
vehicle gets a new footage folder, its settings go with it, unless the new
folder already has its own. Settings of a folder no vehicle uses show below
the vehicles, with *Remove*.
*Save for* your vehicle, next to *Start conversion*, saves the settings on
the Encoder page for it, and the page opens with them the next time.

- **Telemetry is always kept.** Tesla stores speed, GPS, gear, Autopilot and
  more in every video frame. The converter copies that into the H.265 or AV1
  file and checks it before it saves anything. Verification cannot be turned
  off.
- **Never converted twice, and skipped at once.** The app remembers every
  clip it converted (name, size and date in the data folder), and checks
  other clips' MP4 header while it scans the folders, so clips that are
  already H.265 or AV1 are skipped right away and never wait for a
  conversion slot (with a separate destination they are copied there as they
  are). Waiting and time remaining count only clips that will be converted.
- **Hardware panel.** While a conversion runs, Live run shows the encoder
  and GPU in use, video-engine and CPU load, watts and temperatures, and the
  energy used so far (Wh or kWh, clips and GB saved per kWh, cost), beside
  the run's progress (current file, waiting, time remaining and the other
  counters), so how many are left shows without scrolling on a computer; on
  a phone the progress comes first and the panel under it. The clips being
  converted are not listed one by one (they come and go every few seconds).
  Clips and GB per kWh count only what was converted while the energy was
  measured, so they start at 0 and count up as clips finish: until 10 Wh
  have been measured they are divided by 10 Wh, so a clip or two never reads
  as a huge number (a job that was already running when measuring began, for
  example before a restart, is not divided by a few minutes of energy
  either). When the server reports the GPU's power but not the CPU's, they
  count the GPU alone and say *GPU only* (not with a built-in GPU, whose
  reading is the whole chip's).
- **Benchmark.** Runs the real converter on copies of a few of your clips
  at 1, 2, 4, 6 and 8 at once, on the server, and suggests the lightest
  setting within 5% of the fastest, and, when the server reports its power,
  the most efficient one (files per kWh). Your footage is only read. It
  needs original (H.264) clips and looks for them, newest first, through the
  whole source folder, so an archive that is mostly converted works too.
- **Safe replacement.** In replace mode an original is only removed after its
  converted copy is verified, and only if it is still exactly the file that
  was converted (device, inode, size and SHA-256 are checked). The copy is
  moved in only if the destination name is empty. Clips copy
  their conversions to the share at the same time; only the renames that
  swap a clip in go one clip at a time. Each copy is read back in full right
  after it is written; in the swap the original gets a full check right
  before it is moved aside, and the copy and the moved original are then
  checked by device, inode, size and modification time on local filesystems
  and supported Unraid user shares. Network and desktop mounts use full
  content checks through the final backup removal. On the Encoder page, "Save / replace" includes the copy
  and "Wait to save" is the wait for those renames.
- **Unraid user shares.** One event folder under `/mnt/user` can contain
  clips from several disks. Encoder moves the original to its backup name
  before placing the verified copy at the vacant clip name. It checks the
  final copy before removing the backup. If another program is reading
  the original, Unraid can keep its bytes under a temporary
  `.fuse_hidden…` name in the event folder. Encoder checks that every extra
  link belongs to that same original and leaves those names to Unraid.
  The reader can finish, and Unraid frees the space when the last reader
  closes the clip. An unexplained hard link still stops replacement.
  To keep future events together,
  set the share's **Split level** to allow splitting through the clip group
  (`SentryClips` or `SavedClips`) and keep each dated event folder on one
  disk. For `share/SentryClips/<event>/<clip>`, choose **Automatically split
  only the top two directory levels**. Count one more level for each folder
  between the share and the clip group. Changing this setting affects new
  writes. [Unraid share settings](https://docs.unraid.net/unraid-os/using-unraid-to/manage-storage/shares/#split-level)
- **Separate destination**, if you pick it: the originals stay and the
  converted copies go to a folder you choose (under `/data/converted` or a
  vehicle's share). A vehicle whose folder is read-only for this server can
  only be converted this way: replacing its originals is refused at the
  start. Run it again and the clips already at the
  destination are skipped; nothing there is ever overwritten.
- **Time remaining covers every clip.** The scan finds the whole archive
  (up to 50,000 clips per job) while the first clips convert; until it
  reaches the end, Discovered shows a `+` and the time remaining reads
  "at least".
- **Long runs don't stall.** A clip that is moved or deleted while a job
  runs (the Recycle Bin, a policy, the car) fails as `source-missing` and
  the job goes on. A share that stops answering pauses the job until it is
  back. An encode that reports no progress for 10 minutes (a stuck GPU or
  share) is stopped and redone the slower way, or fails. The automatic
  window resumes its job even when the pause had not taken effect yet.
- **Your Pause stays yours.** A job you paused waits until you resume it,
  also when the app had already paused it for the hours or for its devices,
  and also after a restart. A pause by the app that a power cut lost is
  asked again at the next start. While a node is being benchmarked,
  automatic conversion starts and resumes nothing.
- **The Logs say why.** One line each time a conversion goes to rest or goes
  on, with the reason, one at the start for each that stays paused, and a
  warning when it could not be resumed. Tick *Everything* in the Overview's
  Logs to see them all.
- **Unusual Tesla clips convert too.** Some clips start partway into a
  group of frames, have a frame Tesla's encoder skipped, have a frame
  that lasts no time (two frames at the same moment), or have a frame that
  repeats the frame number of the one before it (a clip can have both,
  anywhere in it); all of them convert with every frame at its
  original time and the telemetry intact, and are verified like any other
  clip. A frame that lasts no time is left out like a skipped one (its
  telemetry goes with the frame before it), so the converted clip has one
  frame fewer. A frame with a repeated number is kept: the decoder shows it
  like any other. Such a clip is always encoded on this
  server, never on a node. A clip whose very first frame lasts no time, or
  one before its first keyframe, is not converted: it fails as
  `source-invalid` and the details say why.
- **Frames stay on the GPU.** On NVIDIA (NVDEC into NVENC) and on AMD and
  Intel through VA-API, a clip is decoded and encoded on the GPU without
  copying each frame to the computer's memory and back. A clip that fails this
  way is decoded on the GPU with the frames copied as before, then on the CPU.
  After three clips in a row that needed a slower way, the faster one is left
  out for an hour, then one clip tries it again. A node does the same.
- **Pages stay quick.** Conversions run at a lower priority than the pages
  and the previews someone waits for.
- **The hours are the server's.** Under the hours of automatic conversion the
  page shows the server's time zone and its time now; `TZ` in `.env` changes it.
- **Quick to seek.** Converted clips get a keyframe every 2 seconds (the
  encoders' own default is about one every 7), so jumping around a
  converted clip in the Viewer is about as quick as in the car's own files,
  and the timeline previews change every 2 seconds. It costs about 1% on
  driving footage; parked footage stays about 95% smaller. Clips converted
  before this keep their keyframes: they play the same, seek a little
  slower, and their previews change less often.
- **Smallest (CPU only)** (H.265 only) encodes with libx265 on this server's
  CPU at a constant quality (CRF 27, `veryfast`), with B-frames, which the
  other profiles leave out, and peaks capped at 60% of each clip's own
  bitrate. On ten Tesla clips it came out at 38% of the originals' size
  (*Constant quality* Small: 41%) at about the same picture quality, and
  took less time on the same CPU. Every frame keeps its original time
  (checked when the clip is verified). GPUs and nodes are not used for it
  (with several GPUs the Encoder shows one number for it instead of the
  rows), and `CPU_ENCODER_PRESET` does not change it.
- **Profiles without a size target.** With *Constant quality*, *Smallest
  (CPU only)* or a custom bitrate, a clip that does not come out smaller
  (busy repeater footage, night, rain) is encoded again at 85% of its
  original bitrate, then 60%, instead of staying H.264. Only if even that is
  not smaller is the original kept, unless *Always convert, even if larger*
  is on (off by default): then that last copy is kept although it is a
  little bigger, as long as it passed every other check. Turning it on also
  tries again the clips automatic conversion had left as they were for this
  reason.
- **Size profiles** aim for 5%, 20% or 50% smaller. If a verified copy saves
  space but misses the target, the converter retries it at a lower bitrate.
  *Keep clips that can't reach the size target* lets it use a smaller copy
  that still misses after the retry and shows the savings, for example
  “kept: 14% smaller (target 20%)”. With that option off (the Expert
  default), a smaller copy that still misses the target fails verification.
  If a verified copy is the same size as the original or larger, the
  converter discards it and records `no-savings`. Replace mode leaves the
  original in place. Separate-folder mode copies it unchanged. The 85% and
  60% retries and *Always convert, even if larger* apply only to profiles
  without a size target.
- **Gave up is not forever.** The automatic window stops retrying a clip
  after it fails three times, or when converting it would not save space.
  When an update changes the converter, those clips are tried again once.
  The next eligible automatic run rechecks clips that previously failed
  with `not-smaller`, including ones that reached the three-failure limit.
  The earlier job keeps its original results.
- **After a restart** the Encoder page shows the job that is running now,
  even if the page was left open while the server restarted.

## Guided setup (Sentry)

In the Sentry interface, the Encoder walks through what to keep as
recorded, how much to shrink older footage, and when to run.

![Step 1: how much of your newest footage stays as recorded](images/encoder-setup-1.png)

**Keep recent footage as recorded.** The keep window leaves the newest
footage alone and shrinks footage once it is older than the chosen number
of days. It starts at 30 days. Choose 3, 7, 14, 30 or 60 days, or a custom
number from 1 to 365. Days follow the vehicle's time zone. The keep window
never deletes anything; cleanup rules still decide what gets deleted.
Choose which kinds of clips to shrink and their order. Saved, Sentry and
Recent are all included by default, in that order.

![Step 2: how much space older footage should save](images/encoder-setup-2.png)

**Space levels** all use H.265:

- **Balanced** (`balanced`) aims for about 20% smaller.
- **Smaller** (`aggressive`), the recommended default, aims for about 50%
  smaller.
- **Smallest** (`smallest`) aims for about 60% smaller. It uses the CPU and
  can take longer.

These are targets, not promised savings. The **preview** picks one Saved
clip and one Sentry clip from the vehicle's original front-camera footage.
It shrinks about six seconds around the save or trigger at each level,
using the same settings as a real run. Compare the original and smaller
copy, including the zoomed detail. Sizes and savings are measured on that
sample. Your footage is only read. **Try another clip** picks another event.
The preview waits while another preview or a shrinking run is using the
encoder.

![Step 3: when to shrink footage](images/encoder-setup-3.png)

**When to check** offers every night at an hour you choose (02:00 by
default), once a week on a chosen weekday, once a month on day 1–28, or
**As clips age**, which checks every hour. Calendar times use the browser's
time zone, shown on the page. The schedule is shared by every vehicle that
shrinks automatically. A check starts work; it does not set a finish time.
**Only when electricity is cheapest** uses the hours in Settings >
Electricity price. Work pauses outside those hours and resumes when they
return.

**Finish the first catch-up run as soon as possible** is on by default.
It starts shrinking footage already outside the keep window after setup,
ignoring the schedule and electricity hours until caught up. Later runs
follow the schedule. Turning a vehicle back on, shortening its keep window,
including another kind of clip or changing the level can start another
catch-up run. **Pause** holds until you press **Resume**, even when the next
scheduled check arrives.

Review the choices and confirm replacement before turning on automatic
shrinking. Each smaller copy is checked before it replaces the original.
The status screen shows progress, space saved and the next check.

![Step 4: review before turning it on](images/encoder-setup-4.png)

A verified copy that saves no space appears under **kept as recorded** with
the reason **Wouldn't get smaller, so it was left as is.** Expand the count to
see how many clips were kept for each reason. Choose **See clips** for file
names grouped by reason. The run summary lists clips waiting for folder access
separately. Event files and clips already converted stay out of the summary.

Clips with a proven source defect appear in **kept as recorded**: two frames
sharing a timestamp, a NAL extending beyond its recorded sample boundary, or
a sample table whose header or declared entries are missing bytes
(`source-unfinished-sample-table`). That reason requires proof from the original;
it does not describe a complete two-sample recorder shutdown stub.

**The car changed its video settings partway through this recording. Left as is
so nothing is lost.** This reason (`source-mixed-video-settings`) appears when
the original video track lists multiple sample descriptions. Shrinking stops
before encoding because the converter can't verify the pictures and driving
data across that change. Replace mode leaves the file in place. Separate-folder
mode copies the original bytes. The next eligible automatic run rechecks
previous failures and remembers each recording it keeps.

An H.264 recording can start between keyframes and stop before the next one.
Before encoding, the converter checks originals shorter than one second, plus
clips declaring exactly two frames. Using the duration and frame count already
read by ffprobe catches subsecond shutdown clips before they reach the GPU.
Normal recordings incur no extra decode at admission.

The same decode checks both shutdown cases. For clips declaring two frames or
lasting at most 100 ms, one playable frame qualifies as **Too short to shrink**
(`too-short`). A clean, complete decode with packets and an explicitly empty
list of frames qualifies as `source-no-playable-frames`. Sentry shows
**The car stopped recording before any picture could play.** Genuine short clips with multiple
playable frames continue through normal shrinking and verification.

If a recording loses a keyframe, later frames can refer to a picture the
decoder never received. If applying the source timing or verifying the encode
reveals a source/output frame-count mismatch, the converter checks the original
once for that attempt. If a clean software decode reads every expected video
packet and produces fewer pictures than the recording presents, the clip
appears under **kept as recorded** with the reason
`source-missing-reference-frames`. An MP4 edit list can trim the recording
even when the decoder reads additional packets. The encoder may produce more
or fewer frames than the software decoder. In either case, replace mode
leaves the original in place and separate-folder mode copies its original
bytes. A fully decodable original, a source file that changes during the
attempt, or an inconclusive proof leaves the mismatch eligible for its usual
retry options. The next eligible automatic run rechecks previous failures and
remembers a proven kept clip.

If the encoder crashes, fails without writing output, or produces an MP4 with
no video samples, the converter also checks the original. It removes the
partial candidate and uses the same proof before it can keep the recording.
A failed encode needs no second encode to identify a stub. The proof has a
30-second timeout, cancellation and an output limit. A decoder error, missing
result or interrupted decode leaves the source unclassified.

For a playable original or an inconclusive proof, an unexpected signal gives
`encoder-crashed`. The container log and current job detail identify the signal.
The original stays in place. A GPU crash can be transient, so **Retry clips that
failed for temporary reasons** can queue it for a later, single-encode GPU
retry. A CPU crash remains failed. Ordinary encoder failures retain their
normal fallback behavior, and an MP4 with no video samples remains
`encoded-no-video-samples`.

The next eligible automatic run checks previously failed stubs, including
older items marked failed with `cancelled`. It keeps proven originals without
a manual retry or an index reset. An owner-cancelled job stays cancelled and a
user pause continues to wait for **Resume**.

Expand the list for relative paths and a plain reason; **Show more clips** reads more
pages. These originals are left alone in replace mode (copied unchanged in
copy mode). Other source, encode, verification and cleanup errors still count
under **Needs attention**. The sentence and **Current run** counts use the same
job; older job summaries do not replace the current run's numbers.

GPU memory exhaustion is temporary. An explicit memory-allocation error from
NVENC/CUDA, VA-API or QSV rejects that encode even if ffmpeg reports success;
the frame-count check still has zero tolerance. The converter cleans up the
candidate and tries again with one encode at a time on that GPU, at most three
attempts total. The status screen says when clips will be retried. A pause is
kept, and a failed retry leaves the original in place. **Retry clips that failed
for temporary reasons** queues eligible failures; it also offers a fresh check
for older GPU frame-count failures whose encode logs were not retained. It never
queues `invalid-h264` and never resumes a paused run.

NVIDIA lanes use the configured parallel count as an upper bound. Before each
encode, a bounded `nvidia-smi` query checks free memory by PCI address, and a
shared reservation prevents simultaneous workers spending the same budget.
The estimate is 512 MiB plus 96 bytes per pixel, rounded up to MiB, with 128 MiB
left free. At 2896×1876 this is 1,010 MiB per encode: 1,304 MiB free admits one.
Unknown dimensions budget for UHD. This conservative estimate is checked with
synthetic readings and the reported one-versus-four encode observations; it is
not a measured allocation for every driver. Reservations also leave headroom
for allocations still growing. Unreadable memory telemetry keeps the existing
lane behavior; a detected memory failure still serializes the GPU for 60 seconds.
An admission wait ends after 30 seconds and counts toward the bounded attempts.

**Speed test.** Before the first automatic run, a setup without chosen device
settings tests temporary copies of original H.264 clips on this server. It uses
H.265 at the selected space level. Setups with per-folder checks use Full
for the speed test, even if some folders use Quick during conversion. Each
local GPU is tested on its own at 1, 2, 4, 6 and 8 clips at once; Smallest tests the
CPU instead. It chooses the lightest successful setting within 5% of the fastest
for each device. It never replaces footage during the test. A change to the
server's devices prompts another test for settings managed by the speed test.

Automatic tests wait until every conversion job has finished and no preview is
running. **Test again** may also run while a job is fully paused by you, after
its current work has stopped. The job stays paused; Resume is unavailable until
the test finishes. Tests never pause, cancel or resume jobs themselves. If no
original clips remain, or a test fails or is cancelled, shrinking keeps the
existing settings and the status screen explains why the test did not finish.

Settings chosen in Expert stay yours. A requested test shows its recommendation
beside your current setting; **Use these settings** saves it for automatic
shrinking. The status card shows measured speed, device counts and the
test date. Step 2 shows a speed estimate only when a result exists for that
level. Speeds measured on each device separately are approximate when used
together, since they share the server and footage storage.
The test samples current GPU memory too, including other applications' usage,
and does not test or recommend a parallel level beyond that budget. Its result
shows when memory limited the test and how much was already in use.

**Expert** opens the full Encoder controls. The switch only changes the
view; it never saves settings or starts work. Saving in Expert keeps the
keep window and calendar schedule. Changing the interval or time window
there replaces the calendar schedule with that timing. Settings outside
the three levels appear as **Customized in Expert** in guided setup.

## Footage folder permissions

A read-only folder affects the clips that need it. For example, if March
footage is due for shrinking and today's upload folder is read-only, the
March clips can still shrink. Step 4 of guided setup, Encoder status and
Health show how many folders need attention, the newest dated example when
available, folder owners and modes, and the app's uid/gid.

Expert starts, guided setup and automatic checks can proceed with writable
work. A read-only root or a batch whose eligible clips all need read-only
folders still blocks a start. A setup with no footage due yet can wait for its
schedule. In separate-copy mode the source folder and the output folder both
need write and search permission. For new output folders the server checks
the nearest existing parent.

During a run the worker checks each clip's folders and periodically refreshes
the whole-share warning. A clip that hits a permission denial waits as
`skipped / folder-not-writable`. Its original stays in place. The job
continues through the other clips and pauses for permissions when only
blocked clips remain. Publication checks the folders again. If a permission
change prevents removal of a prepared copy, the job retains its ownership
record for cleanup after access returns.

Give the affected folders to the user the app runs as, with write and search
permission. On Unraid, use **Tools > Docker Safe New Perms**, or correct
ownership and permissions with `chown`/`chmod`. Check ACL masks and read-only
mounts too. Correct the uploader's permissions so tomorrow's folders arrive
writable. The permission check uses the server's effective user and groups.
The separate replacement check uses throwaway files on network and desktop mounts.

On a network share the mount can say that a folder is writable while the NAS
refuses it. There the folder check, a start and each clip before it is
converted also create and remove an empty file, `.sentry-write-check-…`.
Refused folders wait as above, with the permission to check on the NAS: the
user name the share signs in with needs write access to the footage folder and
everything in it. In a group with many folders the folder check tries the first,
the last and some in between, and every folder once the NAS refuses one of them.
While a job waits, only the refused folders are tried again.

Repairing even one waiting clip's folders lets the job continue. Automatic
checks revisit permission pauses, including those saved by older builds.
**Encoder > Check again** requests a check now. Automatic resumes follow the
electricity window, with the existing catch-up exception for automatic jobs.
A pause you requested still waits for **Resume**. Completed clips keep their
results when other clips retry.

The next automatic check retries queued items from an interrupted run, clips
waiting for folder permissions, and older `publication-artifact-changed`
failures, including those recorded as nonretryable. Previously converted clips
remain in the conversion index and are not encoded again. There is no need to
clear the index or delete job history. For an older failed catch-up run, fix the
folders and press **Check again** with automatic shrinking enabled.

A discovery error on a child folder or file is recorded with a count and a few
paths, and discovery continues elsewhere. Health lists inaccessible paths too.
The next run tries them again. An unreadable source root stops discovery with
the root path and the actual error.

## NAS shares and Docker Desktop

When the container reaches footage over NFS, SMB/CIFS or a desktop bind mount,
the file operations available inside the container depend on the mount and its
options. Encoder tests replacement using small, generated files in a private
folder on the footage mount before starting a replace job. The check also
covers selected mounts nested below the footage root. **Encoder** shows the
result during setup. **Health** shows the last replacement check.

On a share that passes, Encoder moves the original aside, then saves the
verified copy only if the clip name is still empty. It checks the file contents
while holding the files open. Two writes can have the same modification time
on a NAS. A timestamp alone cannot prove that the bytes are unchanged.

- **NFS.** A reader can keep the original under a temporary `.nfs…` name in
  the same folder. Encoder checks the original's identity and accounts for
  every link. Leave these entries for the NFS client to remove when the last
  reader closes. If the share keeps returning stale information, Encoder
  retains the recovery records.
- **SMB/CIFS.** A player, indexer or other program can hold a clip open and
  prevent a rename or deletion. Once the original is safely back at its name,
  Encoder works through the other clips and tries the busy clip once more.
  If it is still in use, the next automatic run can pick it up.
- **Docker Desktop.** Windows drive mounts (including WSL `9p`/drvfs) and
  macOS file sharing (virtiofs, gRPC FUSE or osxfs) use the same check. If
  the mount cannot identify the files consistently, protect an occupied name,
  or account for an open file after removal, replacement is blocked before
  encoding. Choose **Expert → Separate folder** and use a destination that
  supports safe publication, such as a local Linux volume. Originals remain
  on the source drive. Encoder never switches the output setting on its own.

Old backup or temporary copy names without a matching job record stay in
place on these mounts. Their names alone cannot establish which bytes are safe
to remove.

A stop during the check can leave a hidden `.sentry-replace-check-…` folder
containing only test data created by the check. Encoder ignores abandoned
check folders. A stop during an actual replacement uses the job's recorded
backup, verified copy and recovery information. When the evidence is
inconclusive, keep those files for recovery.

## GPU

The converter uses the first GPU encoder that passes a real test encode,
in this order: NVIDIA (NVENC), Intel (QSV), AMD (AMF), then VA-API. Without
a working GPU encoder it encodes on the CPU (libx265 for H.265, SVT-AV1 for
AV1), and a clip the GPU fails on is redone on the CPU. With a GPU, the
original is decoded on the GPU too. In `docker-compose.yml`, turn on the
GPU's block: every optional line starts with `#` in the first column, and
deleting just that `#` turns it on, already lined up.

| GPU | Encoders | What to uncomment |
| --- | --- | --- |
| NVIDIA | `hevc_nvenc`, `av1_nvenc` | the `deploy:` block (needs the NVIDIA Container Toolkit) |
| AMD card or APU | `hevc_vaapi`, `av1_vaapi` | `devices: - /dev/dri:/dev/dri` |
| Intel iGPU or Arc | `hevc_qsv`, `av1_qsv`, VA-API | `devices: - /dev/dri:/dev/dri` |
| none | `libx265`, `libsvtav1` | nothing |

**CPU speed.** The CPU encoders take the most care by default (libx265's
`medium` preset). `CPU_ENCODER_PRESET=fast` or `faster` in `.env` makes
them quicker (`faster`: about a fifth to a third less time) for a little
less detail at the same size, or a somewhat larger file with constant
quality. GPU encoders are not affected. On Linux, libx265 is given a
thread pool of one thread per CPU the container may use (its CPU set or
`cpus:` limit; x265 puts at most 64 in one pool): Docker's default security
profile blocks the calls x265 uses to find the CPUs (unless the container
has `SYS_NICE`), and without a pool one clip at a time takes about three
times as long, five at once about a tenth longer.

ffmpeg is [jellyfin-ffmpeg](https://github.com/jellyfin/jellyfin-ffmpeg),
which the Jellyfin team keeps on the current FFmpeg release with its own
VA-API drivers. AMD's AMF encoder needs AMD's proprietary driver, which
containers don't have, so AMD cards and APUs use VA-API; AV1 needs RDNA3 or
newer. **Settings → System** lists the GPUs the container can see.

**Mac (Docker Desktop):** containers run in a Linux virtual machine that
macOS gives no GPU to, so on a Mac (Apple Silicon or Intel) conversions
always use the CPU encoder; no setting can change that. Settings → System
says so. A Linux or Windows computer with a GPU can encode for it as a node.

## CPU encodes and memory

A CPU encoder's memory grows with the number of CPUs: SVT-AV1 sizes itself
by every CPU the machine has online (in Docker that is the host's, whatever
the container's CPU limit), and x265 less so. On a 32-thread CPU one AV1
encode of a front camera takes about 4.5 GB, so five at once do not fit in a
container with 15 GB, Linux kills some of them, and the rest run slower than
two would. So the server runs at most as many CPU encodes at once as fit:

- **The limit.** About 80% of the container's memory limit (or the machine's
  memory when there is none), less the app's own memory and 1 GB, divided by
  what one encode takes: an estimate (AV1: about 1.75 GB plus 0.085 GB per
  online CPU for a front camera, measured 2.06 GB at 4 CPUs and about 4.5 GB
  at 32; x265: about 1.1 GB plus 6 MB per CPU; a side camera about a third
  of that), or the most an encode of that kind has used on this server so
  far, whichever is more. Each CPU encode also gets at least 2 of the CPUs
  the container may use. The limit is never below 1, and *Clips at once*
  stays the upper bound: it is only ever fewer. With 15 GB and 32 threads
  that is 2 front-camera AV1 encodes at once; with 4 CPUs and 4 GB, 1 (two
  would plan on more than the 4 GB).
- **It counts front-camera clips.** A side camera's encode counts as its
  share of a front camera's (about a third), so with room for 2 front-camera
  clips, 2 side-camera clips and a front one run together, or up to 5 side
  ones; side clips never keep a front clip out while its memory is there.
- **Room for one more.** Past the first, a CPU encode starts only while the
  memory still free (MemAvailable, and the container's limit less its use;
  file cache counts as free, since Linux drops it before it kills) leaves room for it beside what the running ones may still take.
- **Every job shares it**, automatic conversion too. Only the encode itself
  waits: reading, checking and saving other clips go on meanwhile. GPU
  encodes and nodes are not limited this way. A GPU lane's clip that falls
  back to the CPU encoder is. The benchmark's CPU levels run under the same
  limit, so a level above it shows what the server really does at that
  setting.
- **Where it shows.** Under *Clips at once* (the Encoder, *Encoding per
  vehicle*, and each example interface), when fewer run than set: "AV1 on the
  CPU: at most 2 front-camera clips at once on this server (each uses about
  4.5 GB of its 15 GB memory with 32 CPUs; other cameras' clips use less, so
  more of them run)." The `devices` answer carries it as `cpuLimits`
  (per codec: `atOnce`, `reason` memory, cpus, after-out-of-memory or none,
  `perEncodeBytes`, `memoryBytes`, `cpus`, `usableCpus`), and the job's live
  progress has `waitingForMemory` while clips wait for memory.

**An encode Linux stops for lack of memory** (the kernel's OOM killer) is not
a cancel. The app tells the two apart by the kernel's OOM-kill counters
(cgroup v2 `memory.events`, cgroup v1 `memory.oom_control`, and
`/proc/vmstat`), which the kernel raises before it kills: an encode ended by
SIGKILL while they rose ran out of memory. Such a clip is encoded again with
the same encoder (not counted as a new attempt), after a short pause and once
there is memory for it, up to 3 times; from then on, one fewer of that kind
runs at once until the server restarts. If it still runs out of memory, the
clip fails as `out-of-memory`, which can be retried (*Retry failed*), and the
original is kept as it was. A check (Quick or Full) that Linux stops for lack
of memory is treated the same way. A SIGKILL the counters did not count
(another program killed it) fails as `encoder-killed` after the same 3 tries.
A Cancel or Stop, and an encode the app ends itself (one that stalls), still
read as before. Replacing originals keeps its backups and rollback as always:
a clip encoded again starts from a fresh encode.

## Several GPUs or CPUs

Pass the whole of `/dev/dri` (and, for NVIDIA, every GPU in the `deploy:`
block). With two or more GPUs, **Parallel conversions** in the Encoder shows
one row per GPU plus a CPU row: set how many clips each one converts at
once, 0 for Off. Each GPU takes the next clip whenever it is free, so a
faster card simply converts more of them, and the numbers can be changed
while a job runs. A GPU that cannot encode the chosen codec (AV1 on an
Intel UHD 770, say) shows "Can't encode AV1". With one GPU nothing changes.

The benchmark tests every GPU on its own, one after another, and shows each
GPU's results separately, with a button to use each GPU's best setting at
once. GPUs are told apart by their PCI slot, so a reboot that numbers them
differently changes nothing; the old trick of mapping one GPU to
`/dev/dri/renderD128` still works but is no longer needed.

Several CPUs: on a server with two or more CPU sockets, **Overview → Server**
shows "2 × <CPU model>" and each socket's use, temperature and package power
(CPU 1, CPU 2, …); the CPU temperature is the hottest socket.

## Nodes: other servers that encode

Another computer running Sentry Manager (a gaming PC with a better GPU,
say) can encode clips for this one. It becomes one more row under
**Parallel conversions**, next to this server's GPUs and CPU.

1. On the other computer, open **Nodes → Let another server use this one →
   Show pairing code** (asks for its password). The code works once, for 10
   minutes.
2. Here, open **Nodes → Add node** and enter that computer's address and the
   code (asks for this server's password).
3. Under **Encoder → Parallel conversions**, set how many clips the node
   converts at once. That is the one place to set it: the node is told the
   number when a conversion starts or the row changes (at most 8, the most a
   node runs).

**Rename** gives a node a name of your own here (shown on the Nodes page and
under Parallel conversions); the node keeps its own name. On the node,
**Encode with** chooses how it encodes: its **GPU** (the default; the CPU only
on a computer without one), **GPU, then CPU if it fails**, or **CPU only**. A clip the node can't encode comes back here.

**Change address** is for a node that got a new address from the router: enter
the new one (it asks for your password). It is saved only when the same node
answers there, and the node keeps its name, its vehicles and its rows under
Parallel conversions.

**Vehicles first** (per node, on the Nodes page) gives a node its own
vehicles for automatic conversion, in order. Automatic conversion then runs
a conversion per vehicle at the same time, each on devices of its own: a
node converts for the first vehicle on its list that has new clips, while
this server's GPU and CPU convert another vehicle. With none of its vehicles
waiting, the node helps the others (the vehicle on this server's GPU, if its
settings use the node). When its vehicle has new clips again, the node
finishes the clips it has and goes back to it. A vehicle left with no device
waits, paused, until one is free. A node with no list helps whichever vehicle
is converting, as before. Conversions you start yourself still run one at a
time.

**Benchmark a node** from here: **Nodes → Benchmark** (or **Benchmark AV1**)
lends the node a few sample clips from your footage and converts them at 1,
2, 4, 6 and 8 at once, timing each level. The node needs no footage of its
own; the encoded files are deleted and the footage is only read. It lends
original (H.264) clips, newest first, from anywhere in your footage; when the
Encoder has converted them all, it lends converted ones and says so. It is
refused while the node converts clips for this server. **Use N
at once** then sets the node to the lightest setting within 5% of the
fastest, and its row under Parallel conversions too.

This server reads each clip from the share, sends it to the node over HTTPS,
gets the encoded file back, and then writes the telemetry, verifies it and
saves it exactly as it does for its own GPUs. Each node is sent **15 clips
ahead** of what it converts at once: they wait on the node, so it starts the
next one the moment a slot is free instead of waiting for this server to read
and send it (the Nodes page shows how many are converting and waiting, and
the Encoder shows them apart: "Converting 4 files at once · 15 waiting on a
node"). Setting the node's row lower or **Off** in the Encoder takes back the
clips still waiting there: they go back to this server's queue (not counted
as failed or as a try), and the node only finishes the clips it has started.
A node set to Off for a vehicle stays off for it, even with that vehicle on
its Vehicles first list. This
takes up to 15 clips' worth of disk on the node, about 1 GB, and on this
server while they wait. If a node stops converting for 30 minutes, the clips
waiting on it are encoded here instead. If a node is offline or fails
a clip, that clip is encoded here instead (two at a time, so a node's whole
queue failing over never swamps this server), on this server's GPU when it has
one (the CPU otherwise). With every one of this server's own rows set to
**Off**, clips wait for an offline node instead, until it is back or you turn
a row on here, pause or cancel.

Security:

- **Nodes never touch your footage.** They get one clip at a time and send
  one file back. They never see share passwords and cannot delete or replace
  anything; only this server writes to the share.
- **Pairing can't be intercepted.** Each side proves it knows the code with
  a signature over the certificate it actually saw, so a machine in between
  cannot pair. A few wrong codes from one address and that address is
  refused; the code stays valid for the right main.
- **Pinned certificates.** From then on this server only talks to the node's
  own certificate, or one renewed by the node's own certificate authority.
  Anything else is refused before a byte is sent. A node that was reset has
  to be paired again. So does a node that serves a Let's Encrypt
  certificate or its own (`TLS_CERT_FILE`), after each renewal: only its
  exact certificate is pinned then. A node is best left on its built-in
  certificate.
- **Tokens, not passwords.** Every request carries a random token. The node
  keeps only its hash, and **Revoke** on the node (or **Remove** here) ends
  it at once.
- **Fixed settings only.** A node accepts the codec, a bitrate or quality
  level and nothing else. It builds its own ffmpeg command and runs it as
  its unprivileged app user.
- **Nothing is trusted on the way back.** Every file a node returns is
  compared picture by picture with the original here (black, blurred or
  swapped footage is caught and the clip is encoded here instead; both are
  decoded on this server's GPU when it has one), then
  verified like any other (frames, timing, telemetry) before an original is
  replaced. A clip of 20 seconds or more is compared on three 3-second
  stretches at random places, picked only once the encode is back, so the
  node can't know which; about a quarter of the decoding of every frame.
  **Trusted** (per node, on the Nodes page, off by default, asks for the
  password) skips the picture comparison for a computer of your own; the
  verification of frames, timing and telemetry still runs. "Where the time
  goes" shows the picture check and the wait for it on lines of their own. A node can never send back more than twice the clip's size, and
  one that stalls or misbehaves cannot hold up this server.
- **A main can't misuse a node either.** The node reads each upload strictly
  as an MP4 from its own work folder (so it can't be pointed at other files
  or addresses), caps the output's size and length, and keeps a limited
  number of clips at a time.
- Only pair computers you own: a picture comparison catches swapped or
  blanked footage, not a small change to part of the picture.

**Power across servers.** Each node reports its own power (CPU and GPU
watts, and its energy today and this week) to the main over the same pinned
connection, about every 30 seconds. With nodes paired, the Overview's Power
tile (and the power card of every interface) shows **All servers** first:
the total of this server and every node that reports, then a line per server
with its CPU and GPU watts. A node that is offline, has not answered for over
a minute, or runs an older version is listed as offline or unknown and left
out of the total. Costs of a node's energy use this server's electricity
price. A conversion's energy (the Encoder, Jobs) includes the nodes that
converted its clips: their readings while they held its clips, which also
counts their idle power. Readings come every 30 seconds or so, so it is an
estimate. Only numbers are sent: watts, watt-hours and GPU names.

A node needs its own HTTPS (the default; not `TLS_MODE=off`). It uses the
same port as its web page, so there is nothing to add to `docker-compose.yml`.
