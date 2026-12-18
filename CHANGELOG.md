# Changelog

<!-- Made from changelog.json by `node tools/changelog/changelog.js write`; edit changelog.json, not this file. -->

What changed in each published build of Sentry Manager, newest first. The app shows the same list under
Settings → Updates → Changelog, and each build has a GitHub Release (`build-N`) with its own part.
docs/updates.md says how updates work and how to add an entry.

## Next build (waiting): Sturdier saves

_On `release/next-update`, not published yet. It gets its build number when it is._

### Fixed

- A power cut can no longer empty the files automatic conversion keeps its settings and paused jobs in: each is safely on the disk before it replaces the old one. A file damaged that way before is put aside and said in the log, and settings that have not changed are not written again. Thanks to chufleco.

## Build 186: A changelog per build

_December 14, 2026_

### Fixed

- What's new, the Changelog and the list of what an update brings show each change under the build it came in. Builds 176 to 185 each listed everything since build 173 again.

## Build 185: Space saved adds up

_December 14, 2026_

### Improved

- The space won back by converting is called saved instead of freed, in every interface, so it no longer reads like the free space on the drive.

### Fixed

- The monthly bars of space saved by converting match the total again. For a vehicle whose total had been started over, they also counted conversions from before that. The numbers already stored are corrected at the first start after updating.

## Build 184: A better finish time for transfers

_December 14, 2026_

### Fixed

- The time a Sentry USB transfer is expected to finish, on the Footage page, now follows its average speed since it started, so it is right soon after the start and stays close to the Pi's own time. Before, it was the Pi's one guess made at the start, which counted clips already copied. The details show that guess beside it.

## Build 183: Conversion no longer stops when the car leaves

_December 14, 2026_

### Improved

- The Encoder page says why automatic conversion isn't starting, also after Check now: clips held back while Sentry USB is copying, its hours, off-peak electricity, another conversion, a speed test or no device free. Before, it said nothing. Event thumbnails alone no longer start an empty conversion.

### Fixed

- Conversion no longer stops when the car drives off in the middle of a Sentry USB transfer. Clips from that transfer on, sometimes every newer clip, were held back until the next archive. They now convert once the transfer is given up, and clips already held back convert at the next check.

## Build 182: Exports and a full disk

_December 13, 2026_

### Fixed

- An export that runs out of room on the server's disk says so in plain words, with how much is free, instead of No space left on device (os error 28). A long one that can't fit stops early and says about how much it needs. It no longer starts over on the CPU or leaves later exports off the GPU, and separate files per camera need less room while they are made.

## Build 181: A whole day plays once

_December 13, 2026_

### Fixed

- A whole day in Horizon, Flux and Aurora plays each minute once and in order. Minutes the car keeps both in Recent and in a Saved or Sentry event were in the list twice, so in Horizon and Flux the day, and an export of it, jumped back and played them again.

## Build 180: Exports: a file per camera, and easier to set up

_December 11, 2026_

### New

- Export can make each camera a video of its own: choose Each camera, separate files, and the panel gives one download per camera, each with the date, time and speed, instead of one grid.

### Improved

- Setting up an export is easier: the panel shows the time the player is at, the start and end move by a second or five without jumping over gaps between drives, and it says when a stretch skips one. In Horizon the stretch shows on the timeline, Go to jumps to its start or end, the playback bar shows the time of day, and the clip list follows the playing clip.

## Build 179: Home Assistant

_December 7, 2026_

### New

- Home Assistant through MQTT (Settings → Home Assistant): the server and each vehicle show up by themselves, with footage, shares, conversions, alerts as events, the update, Sentry USB and the car's data and location. Controls you allow work from Home Assistant: pause or resume conversions, automatic conversion, clips at once, scan, reconnect, health check.

## Build 177: See what an update brings

_December 7, 2026_

### New

- While a newer build is out, Settings → Updates lists what it brings before you install it, read from that build's own changelog.

## Build 176: What's new, and big jobs that use far less memory

_December 6, 2026_

### New

- After an update, a What's new window lists what changed since you last looked. Settings → Updates has a Changelog link that opens it any time.

### Improved

- The app is now called Sentry Manager everywhere, and its main interface is called Sentry. A server that uses the old Sentry Six interface moves to Sentry by itself, with the same look and settings. The example Docker Compose and TrueNAS files now name the container sentry-manager; an existing install keeps its own name and data.
- A big conversion job keeps its clip list on disk instead of in memory: a 40,000-clip job peaks at about 108 MB instead of about 300 MB, and the Encoder page refreshes faster.
- Update notices and the red critical-update bar no longer show an install command: they say which build is out and link to Settings → Updates, where the instructions are.
- Converting on the CPU uses about 50 MB less per front camera and 15 MB less per side camera (a 12-clip test job peaked at 963 MB instead of 1,013 MB), with the same output and speed.
- Adding Tesla's telemetry to a converted clip no longer holds extra copies of the clip: about half the memory during that step, and a little quicker, with the same file.
- A node's picture check uses about 190 MB less memory (782 MB instead of 974 MB for its six decodes) at the same speed. With a container CPU limit, checking a converted clip also uses less memory.
- A big job's clip scan peaks at about 92 MB instead of 111 MB, as fast as before.
- Recording card pictures and clip strips use less memory (38 pictures: 131 MB instead of 151 MB) and look exactly the same.
- Busy Footage and Recordings pages use less memory while they load (about 10 MB instead of 30 MB with 40 requests at once) and answer a little faster.
- Footage scans and timeline scrub previews use a little less memory, more so on machines with many cores; previews look exactly the same.

### Fixed

- Sentry USB: Checksums recorded now counts the checksums a conversion writes for the originals it replaces, so a car with auto-convert no longer shows 0 clips today. The Last archive line no longer shows a finished time while the archive is still in progress.
- Sentry USB: a transfer's expected finish time now comes from the speed clips are reaching the share (measured over the last 10 minutes), not the Pi's one guess made at the start, which counted clips already copied. The details show the Pi's guess beside it.
- A clip whose car-made file has a frame lasting no time (two frames at the same moment), a frame that repeats the frame number of the one before it, or both, now converts instead of failing as source-invalid: a frame lasting no time is left out, like a frame the car skipped, a frame with a repeated number is kept like any other, and every kept frame keeps its original time.
- AV1 on the CPU no longer runs more clips at once than the server's memory holds: each front-camera clip uses about 4.5 GB on a 32-thread CPU, so a server with 15 GB runs 2 of them at once even when set to 5; side-camera clips use less, so more of those run. The Encoder says when fewer run than set, and why. GPU encodes are unchanged.
- A clip whose encode Linux stopped for lack of memory no longer shows as cancelled: it is encoded again (up to 3 times) once there is memory for it, and if it still fails it shows "out of memory" and Retry failed runs it again. A Cancel still shows as cancelled.
- Retry failed pressed just as a job finished could run the job where Pause and Cancel did not reach it; it now always runs where they do.

### Security

- A post-quantum (ML-DSA-65) certificate can be turned on in Settings → Security, beside the usual one: browsers that can check it (Chrome 150 and newer) get it, every other device keeps the usual certificate. It is off until you install its certificate authority on your devices.

## Build 175: Post-quantum HTTPS

_December 5, 2026_

### Security

- HTTPS uses post-quantum key exchange (X25519MLKEM768) with browsers and devices that support it, for the page, nodes, Let's Encrypt and the app's own requests; older devices connect as before.

## Build 174: Dragging a day in the Viewer

_December 5, 2026_

### Improved

- Dragging a day's timeline in the Viewer holds every camera still, shows the preview on the front camera too, and plays on from where you let go.

### Fixed

- A Recent day in the Viewer plays through the minutes of a Saved or Sentry event instead of skipping them.
- Deleting a clip in the Viewer asks once, and the Recent day stays open after the page reloads.

## Build 173: Faster and lighter, part two

_November 29, 2026_

### Improved

- Database snapshots no longer hold up the app while they are taken.
- A big conversion job's progress and live updates cost a fraction of what they did.
- Footage scans sort their files without a second copy of every path, so they need less memory.
- Flux and Aurora fetch each page's code the first time you open it, so they start faster.

## Build 172: About 150 fixes, and the app is faster and lighter

_November 28, 2026_

### Improved

- Faster everywhere: pages are made once and kept compressed, and the footage lists, day lists, scans and video playback do much less work for each request.
- Uses less memory and every CPU core: more threads for the pages on machines with many cores, background work at a lower priority, and freed memory handed back after each scan.
- A change to a conversion job of 40,000 clips takes about 10 ms instead of 80 ms, and the next automatic job starts as soon as the last one ends.

### Fixed

- One failed request or job no longer stops the whole app and its conversions.
- Encoder: a short clip is shown encoding; before, it could start and finish between two updates without ever showing.
- Encoder after a crash: leftover ffmpeg runs end with the app, a damaged job file no longer fills the data disk, and Cancel stops a stuck encode within 30 seconds.
- Encoder replace mode: the original is never removed before its copy is fully read, and a rollback puts the original back.
- Recycle Bin: a restore that fails says why, never puts a file back over another one, and the item stays listed.
- Stars: removing a star never unprotects a recording you protected by hand.
- Live updates reconnect by themselves and every interface catches up afterwards; a browser that stops reading is dropped instead of piling up.
- A network share that stops answering no longer hangs the checks, Sentry USB transfers, Space saved, CAN work or shutting down.
- Every outside tool (ffmpeg, ffprobe, the GPU tools, mounting) has a time limit, so a stuck one never freezes the server.
- Server stats no longer hang on the evening before a daylight-saving change, or when a job ends while they are taken.
- All interfaces: a save, restore or dismiss that failed now says so, and two quick saves of one setting both stay.
- The Sentry Six interface loads again on older phones.

### Security

- A cleanup policy change that deletes more, or a run that empties the Recycle Bin, asks for your password again, and is written to the audit log.
- Two-step sign-in codes sent all at once get five tries in all, and a recovery code works only once.
- A CAN upload without a valid token is refused before anything is read, and share write tests never write through a link.
- Running out of open files, or many idle connections, no longer stops the app or locks everyone out.

## Build 170: A safer encoder tidy-up

_November 25, 2026_

### Improved

- Replace mode tidies away BACKUP- and TEMP- files an earlier replace left behind.

### Fixed

- The tidy-up finds the right folder through bind, merged and network mounts, and only bins an original beside a checked copy.
- The arm64 image builds again.

## Build 168: CAN logs come back when footage needs them

_November 25, 2026_

### Fixed

- A CAN log deleted because no clip matched it is asked for again once a clip covers it.
- The newest CAN log of a key now covers the time up to the end its own notes give.

## Build 167: Clearer encoder reasons

_November 24, 2026_

### Improved

- Every clip skipped because its source changed says why, in the log and on the Encoder page.

### Fixed

- The hard-link reason says the clip has a second name, not that it just got one.

## Build 166: The encoder says why it skipped a clip

_November 24, 2026_

### Improved

- Every clip skipped for an unsafe owner or path says why, in the log and on the page.
- A reason you closed says how to see it again, and a failed clip's long path wraps instead of running off the page.

## Build 165: Deleted CAN logs stay deleted

_November 23, 2026_

### Improved

- Your own CAN log deletes are for good and logged as yours; nothing is guessed without a car.
- A CAN upload that would be refused is answered before its data is sent.

### Fixed

- CAN logs you delete here are not sent again by the CAN Bridge.

## Build 164: More accurate CAN upload status

_November 22, 2026_

### New

- The CAN Bridge can ask how many uploads it may send at once.

### Improved

- The CAN upload status shows each log's check, and a failed log is replaced when the bridge sends it again.

### Fixed

- A log stays pending while the log before it is still being checked.

## Build 163: A clear answer when the CAN port is busy

_November 22, 2026_

### Improved

- When too many connections are open, the CAN Bridge is told to try again in 5 seconds instead of being cut off; a bridge with its token may open up to 32.

## Build 162: Upload fixes

_November 21, 2026_

### Improved

- The Thumbnails limit in Settings says it covers the Studio clip previews too.

### Fixed

- CAN Bridge uploads no longer fail until the app is restarted.
- A large interface pack uploaded over a slow link no longer stops after 10 minutes.

## Build 161: Release checks fixed

_November 21, 2026_

### Fixed

- Behind the scenes: the checks every release must pass work on any day, not only the day they were recorded.

## Build 160: Downloads count retries

_November 19, 2026_

### Fixed

- Behind the scenes: the downloads count on the project page tries again after a GitHub server error.

## Build 159: Always ffmpeg 8

_November 19, 2026_

### Improved

- The image always ships ffmpeg 8; a build with an older or unknown ffmpeg is stopped before it is published.

## Build 158: Rust server polish

_November 19, 2026_

### Improved

- Footage you are watching is read first, and thumbnails and clip strips share one work limit.
- Updating from an older build keeps the clips' codecs instead of reading every clip again.
- In the Viewer, a collapsed clip list is only its arrow, and the camera labels are evenly spaced.

### Fixed

- The Viewer map's street tiles load again.
- A database error shows as an error, never as a silent default, a sign-out or a false success.
- A converter run past its time limit is stopped with everything it started, and never holds its job.

## Build 157: The old Node server is gone

_November 19, 2026_

### Improved

- The old Node server and its converter were removed: the Rust server does everything, with the Node server's answers kept as the reference it is checked against.
- Behind the scenes: the release checks run on the same ffmpeg the reference answers were recorded with.

## Build 153: The server, rewritten in Rust

_November 18, 2026_

### New

- The whole server now runs in Rust: the same pages and the same features, in about a third of the memory.
- Encoder: Smallest (CPU only), an opt-in profile that makes the smallest files.

### Improved

- Whole clips download faster, and the telemetry overlay matches the picture shown.
- Freed memory is handed back to the system every minute.

## Build 152: Stream Deck works with your own certificate

_November 16, 2026_

### New

- Stream Deck stats for the battery and powertrain coolant temperatures.

### Fixed

- The Stream Deck plugin reaches a server that uses its own certificate (it is trusted by a pin in the link).

## Build 151: Live car stats on a Stream Deck

_November 16, 2026_

### New

- Sentry Six CAN Stats, a Stream Deck plugin: paste the link from the CAN Nerd panel into a key and pick a stat (speed, battery, temperatures, tires).

## Build 147: Credits

_November 14, 2026_

### Improved

- The credits say Sentry Six Manager is built on Sentry Studio, and that skittles turned it into the server app.

## Build 145: License

_November 14, 2026_

### Improved

- Sentry Six Manager is licensed under PolyForm Noncommercial 1.0.0, as Sentry USB is.

## Builds that were not published

A build number is the Image workflow's run number, so a run that published nothing leaves a gap:

- Build 178: A check failed before it was published; its changes came out in build 179.
- Build 171: Built, but a check failed before it was published; its changes came out in build 172.
- Build 169: The arm64 image did not build; its changes came out in build 170.
- Build 156: A check failed; its changes came out in build 157.
- Build 155: A check failed; its changes came out in build 157.
- Build 154: A check failed; its changes came out in build 157.
- Build 150: Replaced by build 151 before it finished.
- Build 146: Replaced by build 147 before it finished.
