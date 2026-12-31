# Export a video

[← Back to the README](../README.md)

**Export** in the Viewer turns a stretch of footage into video: the cameras
in a grid, each camera as a file of its own, or one camera, with the date,
time and speed burned in. The server renders it, so it works the same from a phone.

Every interface has it: the built-in Viewer (the download button in the
playback bar), Horizon, Flux, Aurora (under **⋯** on a phone) and Daylight,
or press **e** in any of them.

## Making one

1. Play or scrub to where the video should start and open **Export**. The
   panel shows the player's time of day (*Player now at …*): that is what
   **Set start here** takes.
2. Press **Set start here**. The end is put 30 seconds later, so you see
   the clips at once. **−5 s, −1 s, +1 s, +5 s** move the start or the end
   a little, across clips. Neither the 30 seconds nor a nudge jumps over a
   gap in the footage (a whole day joins drives hours apart): they stop at
   the end of the drive. A stretch you set over a gap says so, with the
   times it skips. In Horizon **Go to** shows that moment in the player,
   paused, and the stretch is drawn on the timeline.
3. Play or scrub to the end and press **Set end here**. The panel stays
   open beside the player, so you can keep playing, scrubbing and switching
   clips. On a phone it opens small, with only the player's time, **Set start
   here** and **Set end here**, so you can play and scrub beside it. Press
   **Larger** for the times, the cameras and **Export video**.
4. The panel lists **the clips the stretch covers**: each clip's time, its
   type (Recent, Sentry, Saved), how many cameras it has, and which part of
   it is used (`0:40–1:00`, or *whole clip*). It also says how long the
   video will be.
5. Choose **All cameras in one video (grid)**, **Each camera, separate
   files**, or one camera, and mph or km/h, then press **Export video**.
   The camera choice is remembered in this browser; footage without that
   camera shows the grid.
6. The bar shows the progress (**Jobs** shows it too). When it is done,
   press **Download video** (or, for separate files, the download for each
   camera). **Jobs** (**Activity** in the Sentry interface) has the same
   downloads on the finished export, for as long as the server keeps it.

## What you get

- **An MP4 (H.264, 30 frames a second)** that plays on any phone, computer
  or video editor.
- **All cameras:** a grid laid out as the cameras sit on the car: pillars
  beside the front camera and the repeaters beside the rear one (3 × 2,
  1920 × 960). Cars without pillar cameras get 2 × 2 (1280 × 960). Each tile
  is named.
- **One camera:** that camera's picture, up to 1920 pixels wide.
- **Each camera, separate files:** one MP4 per camera the clips have, each
  like a one-camera export, with its own download (`… Front.mp4`,
  `… Rear.mp4`). It takes about as long as that many one-camera exports.
- **Burned in:** the date and time (in the 12- or 24-hour clock chosen in
  Settings) and the speed, from Tesla's telemetry, each second.
- A camera a clip doesn't have, or whose file is damaged, is a black tile;
  a clip that can't be read at all is left out. The job says which.
- A camera whose file ends before the others is black from there on, and the
  clip ends where its longest camera does, so a video can come out a little
  shorter than the stretch you chose.
- Footage deleted after the Viewer listed it is black or left out the same
  way. When none of it is left, the export is refused: reload the Viewer.
- In **separate files**, a camera a clip doesn't have is black for that
  clip, so every camera's video is the same length and they line up. The
  speed comes from the front camera in every file. Separate files can be up
  to three hours of video in all: 30 minutes with six cameras, 45 with four.

## Privacy

**Privacy** (a switch in the export panel, off by default, remembered in the
browser) leaves the speed out of the picture and strips the file's hidden
details (the encoder and the creation time); the date and time stay in the
picture. An export never carries GPS: Tesla's driving data stays in the
original clips, and the exported video is made new.

## Limits

- Up to **60 minutes** in one export.
- **One export at a time**; another one waits in Jobs until it is done.
  Cancel either from the panel. One account can have 10 exports waiting or
  being made, and all accounts together 30.
- Rendering uses the GPU's H.264 encoder when there is one (NVIDIA, Intel,
  or AMD through VA-API): several times faster than the CPU, which stays
  free for playback and conversions. Without one it uses the CPU at a lower
  priority, and a long all-camera export can take about as long as the
  footage. A GPU that fails on an export renders it again on the CPU, and
  `EXPORT_ENCODER=cpu` always uses the CPU. The job says when the GPU made it.
- The finished file is kept on the server for **a day** (the 10 newest at
  most), in `data/exports`, then removed. Download it before then. A restart
  or an update doesn't lose it; an export still waiting or being made stops
  with the restart, so start it again. A download that was cut off can be resumed.
- When the footage share goes away, the export waits up to 5 minutes for it and
  then fails with the reason.
- A video takes about twice its own size on the disk with the server's data
  folder while it is made: its clips, then the joined video beside them (a
  half-hour grid is about 600 MB, so 1.2 GB). Separate files per camera take
  their own total and one camera more. An export that can't fit stops as
  early as that is certain, and says how much is free and, once a minute of
  it is made, about how much it needs. Nothing unfinished is left behind.
- Exports leave 1 GB free on that disk (2% of it when it is smaller than
  50 GB); one that would need that room is refused or stops.
- No sound: Tesla's cameras record none.
