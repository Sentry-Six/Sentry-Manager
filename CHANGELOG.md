# Changelog

<!-- Made from changelog.json by `node tools/changelog/changelog.js write`; edit changelog.json, not this file. -->

What changed in each published build of Sentry Manager, newest first. The app shows the same list under
Settings → Updates → Changelog, and each build has a GitHub Release (`build-N`) with its own part.
docs/updates.md says how updates work and how to add an entry.

## Next build (waiting): Changes from skittles' builds 193–195

_On `release/next-update`, not published yet. It gets its build number when it is._

### New

- Viewer in Horizon: One camera loads and plays only the large camera, for a phone or a slow connection. It is off until you turn it on.
- Footage in Horizon and Flux: pick a date to go straight to that day. With no footage on it, the closest day opens and the page says so.
- Viewer in Horizon and Flux: Previous day and Next day, and buttons to the event before and after the one you are watching.
- Undo for 10 seconds after moving recordings to the Recycle Bin or removing a star. Moving a whole day has no Undo: put it back from the Recycle Bin.
- Recycle Bin: Horizon and Flux can delete only the items you tick. Original, Aurora and Daylight can put several items back at once.
- Setting up two-step sign-in shows a QR code to scan. It is made on your own server.
- A page left open while the server is updated says so and offers a Reload button.

### Improved

- Conversions give way to the pages and previews you open, and run at full speed when nothing else is going on.
- Long conversions write far less to the data disk, and automatic conversion skips folders that have not changed.
- One damaged clip no longer makes a graphics card decode every later clip the slow way.
- The Viewer asks for less when a day opens, and shows speed, gear and pedals sooner.
- Open pages no longer reload their lists after every converted clip, and tabs in the background wait until you come back.
- Health says at the top whether everything is working, and alerts have a button to the page where you deal with them.

### Fixed

- The car names some clips up to a minute late. Where the clips around it prove this, the Viewer, its timeline and exports now show when the clip was really recorded. Your files are not changed.
- A day's footage time counts each minute once, and clips named late no longer leave false gaps.
- Emptying the Recycle Bin deletes only the items the question was about. Recordings that arrive while the question is open stay there.
- Horizon and Flux: two delete questions can no longer share one window, so each waits for its own answer.
- Horizon Footage: when new clips arrive, the keyboard stays on the recording you were on, so Delete never acts on its neighbour.
- A page left open no longer puts back old cleanup rules or Encoder settings when you save it.
- Pop out opens the camera in its own window in Horizon, Flux, Aurora and Daylight.
- A power cut can no longer empty the energy, cost and graph history or the CAN Bridge's paired key.
- The Encoder leaves every camera of a protected recording alone, also when you protect it while its clip is converting.
- CAN Bridge cleanup keeps the log from just before a clip the car named late.
- Home Assistant: with MQTT turned off, a restart no longer connects to the broker, except to finish removing the cars' last values.

### Security

- After 10 wrong two-step codes an account has to wait before the next try. A recovery code still works, and has its own limit.
- Removing an account, changing its password or signing a device out also stops what that device had already begun.
- Watch-only accounts see only videos and Tesla's event files in a car's folder.
- Home Assistant: changing the MQTT broker's address or port, or turning its TLS off, asks for the broker's password again.
- Restoring a database snapshot keeps today's two-step sign-in, security rules and bans.

## Build 54: Encoder checks by folder, a Save button per car, faster saves and clearer NAS errors

_December 27, 2026_

### New

- Choose Full or Quick checks for each Encoder folder, even when replacing originals. Every folder starts on Full.
- The Encoder has a Save button for each car, and opens with the settings you saved.

### Improved

- The Encoder saves converted clips faster, most of all on hard disks.

### Fixed

- The Encoder notices when a NAS refuses writing before it converts a clip, names the folders and says to check their permissions.
- The Encoder now lists files with an invalid MP4 start under “Kept as recorded” and explains why it left them unchanged.
- The Encoder no longer lets you retry an older conversion while another job is using the same footage folder.
- When a trusted helper PC sends back several clips, the server now limits how many it checks at once to reduce CPU and memory use.

## Build 53: The Viewer's hour buttons follow your clock

_December 21, 2026_

### Fixed

- Viewer in Sentry and Original: the hour buttons use the 24-hour clock when you chose it in Settings, as the rest of the page does.

## Build 52: Changes from skittles' builds 174–192

_December 21, 2026_

### New

- Logs: a line each time a conversion pauses or goes on, with the reason, such as its hours, someone pressing Pause, or a share that does not answer. Tick "Everything" to see them, where the page has that choice.
- Logs: after a restart, each unfinished conversion that stays paused is listed with its reason and since when.
- Footage: a day now opens hour by hour, in every interface. Each hour has a bar that shows which minutes have footage and where the Sentry and Saved events are, with its own picture, Play and Export. "By recording" brings the recording cards back, for protecting and deleting.
- Viewer: a row of hour buttons plays only that hour, so the timeline is easy to use on a day with many hours of footage. "Whole day" goes back, and the moment you are watching stays on screen.
- Export on an hour opens the Viewer on that hour with the start and the end already set.
- You get an alert when an automatic conversion has been paused for a day and not by you or for its hours, with the reason and what to do.
- Export can make each camera a video of its own: choose Each camera, separate files, and the panel gives one download per camera, each with the date, time and speed, instead of one grid.
- Home Assistant through MQTT (Settings → Home Assistant): the server and each vehicle show up by themselves, with footage, shares, conversions, alerts as events, the update, Sentry USB and the car's data and location. Controls you allow work from Home Assistant: pause or resume conversions, automatic conversion, clips at once, scan, reconnect, health check.
- While a newer build is out, Settings → Updates lists what it brings before you install it, read from that build's own changelog.
- After an update, a What's new window lists what changed since you last looked. Settings → Updates has a Changelog link that opens it any time.

### Improved

- Logs: the converter's own messages now show here too, such as an interrupted conversion that could not be put right or a graphics card that cannot be used. Before, they were only in the container's log. Messages that repeat for every clip are limited.
- CAN Bridge lines no longer fill up the Logs page. They are now in the Nerd panel under "CAN log", and have their own space, so they cannot push out other lines. Download on the Logs page still holds everything.
- Export: the start and the end can be typed as a time of day. A time without footage goes to the nearest clip and says so.
- Encoder: a paused conversion says why it is paused and since when, in every interface, and whether you need to press Resume.
- The space won back by converting is called saved instead of freed, in every interface, so it no longer reads like the free space on the drive.
- The Encoder page says why automatic conversion isn't starting, also after Check now: clips held back while Sentry USB is copying, its hours, off-peak electricity, another conversion, a speed test or no device free. Before, it said nothing. Event thumbnails alone no longer start an empty conversion.
- Setting up an export is easier: the panel shows the time the player is at, the start and end move by a second or five without jumping over gaps between drives, and it says when a stretch skips one. In Horizon the stretch shows on the timeline, Go to jumps to its start or end, the playback bar shows the time of day, and the clip list follows the playing clip.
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

- Footage: picking an older day no longer makes the list of days jump. It stays where you scrolled it, also while the day loads or when the day is short, and the new day opens at its start. This was so in Horizon, Flux and Aurora.
- Footage in Horizon and Flux: opening the page on an older day, such as with Back from the Viewer, shows that day in the list instead of the newest ones.
- With a filter on, Footage in Horizon and Flux no longer loads extra pages of days when you open an older day.
- The preview above the Viewer's timeline is no longer an empty black box: it shows a nearby picture or says that it is loading, that there is none, or that it is too dark to see. Pictures are only made where the pointer stops, so they come sooner.
- A recording whose picture came out black gets one from another moment, also for recordings already on the server. Footage from a dark night still looks dark.
- Horizon: the large camera is in the middle of its space again in a wide, low window.
- An automatic conversion that paused without a reason can resume within its hours. Pauses you saved stay in place.
- A conversion resumed while it was still being recovered after a restart no longer stays at "waiting" with nothing running.
- A conversion interrupted by a power cut while its share was away now goes on by itself once the share is back, also when its devices or its number at once were changed meanwhile.
- The CAN tag now also shows on recordings from the hour that repeats when the clocks go back, when the CAN data is from either pass of that hour.
- Deleting a day can now also take that day's minutes of a drive that runs past midnight: the question shows how many there are, you choose, and the evening before is never touched.
- Selecting a whole day no longer takes a drive that runs on into the next day; you are told, and can still select it yourself.
- Every interface has a Protected filter that also filters the list of days, and can show only protected recordings without a star, so leftovers of a lost star are easy to find and release.
- Adding a share again under another name or the address of the same NAS brings back the protection of the recordings that were protected before. Shares already added that way are put right at the next start.
- The number of days of footage counts both days of a drive that runs past midnight.
- A Recycle Bin item whose files are in an earlier folder or share can be removed from the list. No file is deleted.
- Recycle Bin items moved while the server's clock was wrong no longer show a wrong date, and the days until they are emptied count from when a cleanup first met them.
- Horizon and Flux show the exact size of all days, also when not every day is loaded.
- The built-in interface and Aurora say when days or recordings could not be loaded, with a Try again button, instead of showing nothing.
- The button that says a drive is gone for good is now in every interface.
- A conversion you paused now stays paused until you resume it, also when it was already waiting for the conversion hours or for its devices, and after a restart.
- A pause for the conversion hours or for busy devices is no longer lost in a power cut: it is asked again when the server starts.
- Automatic conversion no longer starts or resumes jobs while a node is being benchmarked, so the results are not disturbed.
- Daylight: changing one automatic conversion setting keeps the vehicle's other settings, such as quality level, check, folder and devices. Custom bitrate and Smallest are now shown by their own name.
- The Encoder pages of every interface now explain in plain words why a clip could not be converted, instead of showing a code.
- Newer Encoder and Viewer messages, such as why a clip failed and the question before deleting a day, are now shown in your language.
- Two Sentry Managers at one address on different ports no longer sign each other out. Nobody is signed out by this update.
- Restoring a database snapshot no longer brings back CAN Bridge tokens, paired main servers, the Stream Deck link or the metrics token you revoked since. If the old database cannot tell, the log says which ones work again.
- A server time zone written in other letters, such as america/chicago, now works for logs and schedules.
- The Sentry USB page keeps the last good status when its files cannot be read for a moment.
- Car data for clips from the hour that repeats when the clocks go back is now taken from the right hour where the CAN data can tell.
- The support bundle now also hides the old names of renamed or removed vehicles in other log lines.
- A helper server that is off stays in the energy totals after this server restarts.
- Saving the check results of CAN logs is lighter on servers with many logs, and trusting a new CAN Bridge key is faster.
- On the night the clocks go back, the hour that is recorded twice is no longer mixed up: in the Viewers, exports and drives worked out from your clips, its second pass comes after the first whenever the files' own times show which is which and the vehicle's time zone is set.
- The accelerator pedal is shown correctly in Studio exports, and accelerator presses are counted correctly, for cars that record the pedal as 0 to 100.
- When the front camera's file of a minute is damaged, the Viewer takes the speed, map and driving data from another camera's file of that minute if it has them.
- In the built-in Viewer, the single-camera view switches to another camera when that minute's file is damaged, and tells you which one it shows.
- Horizon and Flux go on by themselves at the same second after the connection was lost in the middle of a clip, and no longer get stuck on a file that is damaged partway.
- When the footage share is away, the Viewers now say so and wait for it, instead of calling the clips damaged.
- Find moments and search by place in the interfaces' Viewers now open the right minute when it exists only in a Sentry or Saved event.
- The Activity page of the Sentry interface has the download links of finished exports.
- The Account page asks before two-step sign-in is turned off.
- A cleanup policy that is on but has not run yet now says when its first run is.
- The Flux overview and the Horizon dashboard no longer call a running conversion's smaller copies in a separate folder saved space: they say how much smaller the converted clips are.
- The Original, Aurora, Flux and Horizon overviews now say when a vehicle's footage cannot be read, for example because its drive is not mounted, instead of showing it as connected.
- Settings > Updates now says when the last check for updates failed, also when a newest build is already known.
- The Aurora, Flux and Horizon sign-in pages no longer lose a sign-in that was sent before the server had answered.
- Sentry: an interrupted job no longer shows a time it took, and Run now no longer says 0 recordings will move when it only empties old items from the Recycle Bin.
- After a node benchmark, "Use N at once" now stays: every vehicle that uses that node, the conversions already running and all later ones keep that number, also after a restart, until you change it yourself. If you pressed it before this update, press it once more.
- The Encoder in every interface and browser now shows the number you chose for a node, instead of an older one it remembered or the last job's. A row you turn Off stays Off.
- Changing only the automatic conversion schedule (how often, which hours) is now saved in every interface. Aurora was refused, and the others could change a vehicle's own conversion settings along with it.
- The same network share can no longer be added for two vehicles under two names of one NAS, such as //nas/cam and //192.168.1.5/cam. Two vehicles that already share one that way are left as they are: the log names them, and what is protected in one is kept in both.
- Driving and the day's numbers in Moments no longer count a minute twice when it is also in a Saved or Sentry event.
- Moments and the place search on the map list each minute once, not once per copy.
- The place search now looks through every car's footage, and deleted clips no longer push out clips that are still there.
- Moments and place results from a drive past midnight now open the right recording.
- Driving now includes the part of a drive after midnight when that day has no other footage.
- Drives whose clips have no driving data now say so, instead of "distance not read yet" for ever.
- Drives now also shows trips newer than Sentry USB's drive data, taken from your clips.
- Daylight: playing a whole day now plays each minute once, instead of jumping back to repeat the minutes saved with an event.
- Daylight: tapping a moment, a drive or a saved place now opens the recording that has it, at that moment, instead of an event from earlier that day.
- Daylight: when only the front camera's file is damaged, the minute now plays with the other cameras instead of being skipped.
- Playing or exporting a whole day in Horizon, Flux and Aurora no longer repeats a minute when its saved copy is named a second or two apart from the Recent one.
- Footage in Flux, Horizon and Aurora no longer shows recordings of another day or filter when you switch while a list is still loading, so Select all only takes the day you see.
- A slow Footage page in the built-in interface no longer appears over the page or vehicle you opened after it.
- One damaged camera file no longer skips the whole minute in Horizon and Flux, or leaves the other cameras looking frozen in Aurora: the working cameras play on.
- Viewer: the trash icon on one day's Recent Clips now deletes only that day, not every day in a RecentClips folder without date folders; a drive that runs past midnight is kept.
- Viewer: Play day, and switching days quickly, now always shows the day you picked last.
- Viewer: a Sentry or Saved event just after midnight now keeps its minutes from before midnight.
- Viewer: events now open 15 seconds before the event, and their marker sits in the right place, even when minutes are missing or clips are short.
- Viewer: a damaged or empty front clip no longer loses the whole minute; the other cameras play on.
- Viewer: a day no longer plays a minute twice when an event's copy is stamped a second before the Recent clip.
- A finished export can be downloaded from the Export panel and from Jobs after you leave the Viewer, open another day or reload the page.
- Finished exports stay downloadable for their day after the server restarts or updates, including ones made before this update.
- In the built-in Viewer, the start and end of an export no longer carry over to another day or event.
- An export of all cameras no longer loses a clip when one camera's file ends before the chosen start: that camera is black and the others are shown.
- Exports with a separate file for each camera stay in step when one camera's clip is shorter than the others.
- A camera file that was deleted while the day was open no longer stops the whole export: it is left out with a note.
- Cancelling an export just as it finishes shows the finished video instead of 'Cancelled'.
- "Delete this day" and "Delete through this date" no longer move a recording that runs past midnight into the next day; it stays until you delete through the day it ends on.
- CAN logs recorded in the hour that repeats when the clocks go back are no longer deleted as "not linked to footage".
- Changing a vehicle's NAS share or password now always switches to the new one, even while a clip is playing; the old NAS could stay connected and be used as if it were the new one.
- A completely full disk or NAS no longer stops you, or the cleanup, from emptying the Recycle Bin.
- If a drive inside a vehicle's footage folder is gone for good, you can now say so on the Footage page and new clips show up again.
- Testing an SMB connection can no longer make later scans wait for the test share.
- A removed vehicle's cleanup rule no longer comes back on a new vehicle with the same name.
- Adding the same footage again under another vehicle name keeps its protected recordings and its Recycle Bin.
- Days until full now counts every car that records to the same disk.
- Recordings you restore are protected when a cleanup policy would otherwise move them straight back to the Recycle Bin.
- Turning a cleanup policy off or changing it while it runs now sticks, and the run stops.
- A Recycle Bin folder that cannot be read for a moment is never removed.
- Protect now says so when the recordings on the page have changed, instead of claiming they are protected.
- A cleanup policy you turn on or change now first runs at its set time, not within a minute.
- A clip that was still being copied when the Encoder found it is now converted using its real size.
- When a vehicle's share drops during a conversion, the job pauses and carries on when the share is back, instead of failing the clips in the queue.
- Converting to a separate folder a second time skips the clips that are already there instead of encoding them again and failing.
- Converting to a separate folder now also copies clips that are already H.265 or AV1, so none are missing from it.
- After a restart, every vehicle's interrupted conversion carries on at once instead of one waiting for another to finish.
- Retry failed no longer runs the next part of a large conversion a second time.
- When only nodes convert and a node cannot be reached, clips wait for it instead of all failing.
- A node that was offline when a conversion started or the server restarted is used again once it is back.
- A node can no longer be benchmarked while it is converting clips for this server, and the page says why.
- The live speed keeps showing while the first clip is being checked or saved.
- A conversion can no longer be started, resumed or retried while an Encoder benchmark is running.
- A conversion you started that was paused outside the chosen hours now resumes when the hours start again, however long its last clips took to finish.
- An automatic conversion you paused by hand no longer starts again by itself when devices move between vehicles or a helper server comes back.
- After a power cut just as the hours end, an automatic conversion no longer runs on outside its hours, and one you resume yourself outside the hours keeps running.
- Moving footage to the Recycle Bin or deleting it no longer marks the day as only partly archived.
- Minutes that have all their cameras in either Recent clips or a Saved or Sentry event are no longer reported as missing a camera.
- Signing in works again on the Sentry interface when the post-quantum certificate is turned on.
- A wrong name in TLS_HOSTNAMES, or your own certificate file that cannot be read, no longer keeps the server restarting: it starts with the built-in certificate and says why in the logs.
- Turning off two-step sign-in away from home is now refused when the security rules would sign you out at once.
- Saving security rules that would put your own connection outside the home network and lock you out is now refused with an explanation.
- User names can be typed with a capital first letter or a stray space, as phone keyboards do, and still sign in.
- "Make one now" keeps a separate database copy instead of replacing today's automatic one.
- Pressing Unban no longer discards security settings you have not saved yet.
- The Automatic conversion switch in Home Assistant now really turns automatic conversion off, and on again for the same vehicles.
- Dismissed alerts about an offline, read-only or nearly full share no longer come back every 30 seconds; they return only when the problem gets worse or happens again.
- The startup health alert and the amber bar clear by themselves once the problem is gone, for example when the NAS comes back after a power cut.
- A warning you already read shows as unread again when it turns critical, and Home Assistant is told about it.
- A newer update shows as unread again even if you had read the notice about the one before.
- Alerts raised while Home Assistant's MQTT broker was unreachable are sent once it is back.
- Car sensors in Home Assistant no longer disappear when a value is missing for a few minutes.
- Server alerts such as a hot CPU clear by themselves after a conversion, without the Server page open.
- Removing a vehicle also removes its open alerts, and alerts left by vehicles removed earlier are cleaned up.
- The Recycle Bin page now says when your cleanup policy deletes items for good, instead of always saying nothing is deleted by itself.
- Run now on the Policies page tells you when it will also delete old Recycle Bin items for good, and it now runs even when that is all there is to do.
- Recycle Bin: after switching vehicle, Empty can no longer show one car's list and delete the other car's.
- Switching vehicle while a page is still loading is no longer ignored in Horizon, Flux and Aurora.
- Original interface: a slow page no longer draws itself over the page you moved on to.
- Aurora Footage: an older day stays selected after a reload or a live update, instead of jumping to the newest day.
- Aurora Footage: pressing Older days twice no longer repeats days or skips the next ones.
- Horizon and Flux Footage: an Older days button now reaches days past the newest 100.
- CAN logs of a trip into another time zone are no longer deleted as "not linked to footage".
- CAN logs sent while the car is away are kept until the trip's footage has had time to arrive, and while the Sentry USB still has footage to copy.
- A power cut right after a CAN log arrives no longer leaves an empty log that cannot be sent again; logs already damaged this way can be sent again.
- A CAN log that could not be read in because the disk was full or the folder was not writable is tried again later, and most logs skipped this way before are read in again after the update.
- Minutes of car data left blank by a power cut are filled in again from the stored CAN log.
- A CAN log with a date in the future no longer freezes the car values on the Stream Deck and in Home Assistant.
- Cleaning up many CAN logs writes far less to the disk.
- The same network share, or a folder inside it, can no longer be added as two vehicles; if you already have it twice, what you protected in one is now kept in both.
- Protected and starred recordings stay protected when you point a vehicle one folder higher or lower.
- After you restore a database snapshot, cleanup policies stay off until you check them and turn them on again.
- A wrong date on the server no longer makes cleanup empty the Recycle Bin too early.
- Recordings the car made before its clock was set (named 1970, for example) are cleaned up by the day they arrived, not first as the oldest.
- Pressing Run now and then Cancel on the Policies page no longer saves the rule.
- Cleanup no longer says nothing would be moved when the footage has not been read yet.
- A read-only folder vehicle now tells you which folder's owner to change, and the guide's permission steps cover the top folder.
- A new folder the server is not allowed to read is now named in an error instead of being left out silently.
- Removing a vehicle also clears its file list and other leftovers from the data folder, so the database and its snapshots stop carrying them.
- 'Full in' no longer gives a false alarm on the first days after the car has been parked for a while.
- Recycle Bin items whose files were already deleted or restored no longer stay stuck in the list: they go at the next start, or when you delete them or empty the bin.
- Removing the last star of a recording now unprotects it, whichever star you remove first.
- Two stars saved, changed or removed at the same time no longer overwrite each other.
- A Sentry or Saved event folder you renamed by adding words after its date keeps its event details and picture, and moving it to the Recycle Bin takes all its files.
- Card pictures left empty by a power cut are made again by themselves.
- A recording with an empty thumb.png or a bad first clip now gets its picture from another of its clips.
- The support bundle now lists every clip the footage check found that will not play.
- The footage check no longer ends at one slow read: it tries that file again at the end, and a check the share stopped goes on by itself later.
- A folder the server may not open, such as lost+found, no longer stops automatic conversion or the Encoder benchmark for that vehicle.
- The Encoder no longer converts deleted clips in a NAS recycle bin or clips inside NAS snapshots.
- Replacing originals on a read-only vehicle is now refused at the start with the reason, instead of converting every clip and failing at the save.
- Automatic conversion tries clips again that it had given up on while their folder could not be written.
- Converting to a separate folder now says in Jobs how much smaller the copies are, instead of calling it space saved.
- When a vehicle gets a new footage folder, its encoding settings and automatic conversion now go with it.
- Encoding per vehicle now lists settings left behind by a folder no vehicle uses, with a Remove button.
- Records of finished conversions older than 90 days are now cleaned up; the newest 50, and any with failed clips or files still to settle, are kept.
- Clips whose file time is ahead of the server's clock now get their checksum line and timeline previews like any other clip.
- The Map page says when a car has more than 1,000 events, and Show older loads the rest.
- One clip dated in the future no longer turns off the "footage stopped arriving" alert and the missing-drive check.
- Finding clips at a saved place now searches that place's own radius instead of always 150 m.
- Drives made in another time zone keep the start and end place the cameras recorded.
- Settings > Places counts each car's events on its own, so a busy car no longer hides the others, and it says when not all 90 days are counted.
- An empty clip the car left behind is no longer reported as footage the Sentry USB didn't keep or upload.
- Timeline previews and clip filmstrips work again at once after their cache folder is deleted, without a restart.
- A NAS that goes offline no longer causes false "looks only partly archived" warnings.
- Removing a car while its share is not answering no longer breaks the Drives page for the other cars.
- The map now draws the route of the whole day in Horizon, Flux and Aurora, not only about 40 minutes of it.
- A camera whose file is shorter than the others now holds its last picture instead of jumping back to the start of the minute.
- Driving data is no longer shown for moments when the car was parked and recorded none.
- When reading a clip's driving data fails, the Viewer asks again the next time you open the clip; Horizon, Flux and Daylight also say it could not be read.
- Pressing the left arrow quickly, or holding it, now goes back 5 seconds per press, also across the start of a clip.
- Frame by frame now goes on into the next and the previous clip in Horizon, Flux and Daylight.
- When the connection is lost as a clip opens, the Viewer says so, waits on that clip and opens it again by itself, instead of calling good footage damaged.
- Daylight keeps full screen and the enlarged camera when the day's next recording starts.
- In every Viewer, the accelerator no longer jumps to nearly 100% at a light touch on cars that record it as 0 to 100.
- Play on an older drive in Footage opens that drive, not the newest day, also when RecentClips is one flat folder (Sentry and Original interfaces).
- Star this moment saves the moment you pressed the star, not where the video is when you press Save.
- Dragging a zoomed still with the mouse no longer also clicks the camera, so the zoom stays.
- The offer to pick up where you left off also comes when the Viewer is slow to load, and the saved spot is no longer overwritten before you answer it.
- The built-in Viewer tries again when a folder could not be read, and says so when footage may be missing instead of saying everything loaded.
- Turning the phone while a paused picture is zoomed in no longer leaves the camera black.
- When the connection or the sign-in is lost while a day plays, the built-in Viewer says so, waits at that clip and plays on once it is back, instead of racing to the end of the day.
- Export lengths are no longer written as '1 h 60 min' or '59 min 60 s'.
- Viewer dashboards made on another device or tab are no longer erased by a page that was left open.
- A new account with a removed person's name no longer opens with that person's Viewer dashboards.
- The cleanup policy page says why the last cleanup did not run, and says so when the footage has not been read yet.
- What you typed in a cleanup policy no longer disappears when the page refreshes.
- Space and Enter on a focused button or tick box no longer pause a conversion or act on another row in Flux and Horizon.
- Select all in Flux's Recycle Bin selects only the items shown.
- A failed update check is shown as failed, not as up to date.
- Emptying the Recycle Bin in the Sentry interface finishes even if you leave the page, and the page follows changes made elsewhere.
- Where the Encoder may not be seen, the pages say so instead of showing that nothing is converting.
- Changing one notification rule no longer undoes a change made in another window.
- Saving the security rules from an older page no longer undoes another admin's change.
- Database snapshots no longer fill a nearly full disk: old daily ones make room, or the health check says how much space is missing.
- Energy used by a helper server stays in today's and this week's totals while it is asleep or off.
- A data folder copied by root to another disk works again without fixing the file owners by hand.
- The Sentry Overview and Daylight Home say when a vehicle's footage can't be read, for example when its drive is not mounted.
- Protected and starred recordings stay protected when their folder is missing for a while and a copy of them is still there.
- A new account no longer gets the read notifications of a removed account with the same name.
- The Sentry USB page keeps showing the last known status while the share is offline.
- The Viewer says that a folder could not be read when the share is offline, instead of showing it as empty.
- Jobs: Took no longer counts the time a conversion was paused or waiting for a retry, in every interface.
- A watch-only account can no longer dismiss alerts for everyone, and no longer sees the button.
- Footage check: a check that did not finish, or could not read some files, says so and no longer says all fine. With more than 100 broken clips there is a link to the full list.
- Encoder: a read-only footage folder and clips skipped in a system folder are explained in plain words.
- Viewer: the car data bar shows no old values where the car recorded none, and tries again when the data could not be read.
- Older time zone names such as US/Central, Asia/Calcutta or Europe/Kiev now work everywhere: CAN logs are matched to the right drives, and cleanup, conversion and electricity price hours run at the right time.
- Deleting one drive of a trip in another time zone no longer deletes the CAN logs of a different drive whose footage is still there.
- While older footage is still being copied to a share, its CAN logs are kept: logs older than the car's oldest footage are only deleted once that footage has been the oldest for a week and the Sentry USB has nothing left to copy.
- A protected or starred Sentry or Saved event stays protected when you rename its folder on the NAS, as long as the name still begins with its date and time; before, cleanup could take it.
- "Keep the footage under (GB)" goes by a recording's newest clip, so a recording that runs over several days up to now is no longer moved before older ones.
- "Delete through this date" keeps new footage the car recorded before its clock was set (named 1970) when it arrived after that date.
- A cleanup time late in the evening now runs every night, also when the run ends after midnight, and a run that waits for the NAS is tried on past midnight.
- A vehicle you removed no longer comes back at the next restart because SMB_SHARE or FOOTAGE_PATH is still in .env.
- Automatic conversion to a separate folder now also copies the H.265 and AV1 clips that an earlier version had skipped, so none are missing from it.
- With two helper servers and this server set to Off, a conversion no longer waits for the helper that is switched off while the other one is free.
- A conversion you paused yourself and then resume outside the allowed hours now keeps running instead of being paused again.
- When the footage share is nearly full, clips are no longer encoded only to be thrown away, and automatic conversion tries them again once there is room, including the ones it had given up on.
- A conversion that could not be resumed when its hours began, for example because the data disk was full for a moment, is now resumed as soon as that works.
- Cancelling an automatic conversion now lasts: those clips are left as they are until you press Check now or save the vehicle's settings, and only clips that arrive later convert by themselves.
- A clip that keeps failing in automatic conversion now gives one warning per vehicle instead of up to three, and the warning closes by itself once the clip has converted.
- Turning automatic conversion off for one vehicle while it converts now lets that conversion finish, and the other vehicles then get the GPU or CPU; conversions stuck this way continue after the update.
- Drives: recording while the car is parked no longer joins two trips into one long one.
- Drives: trips from before Sentry USB's drive data began are listed again, from your clips.
- Driving in reverse now adds to a trip's distance instead of taking it off, and a drive that starts by backing out begins there.
- Renaming a Sentry or Saved event folder no longer raises a false 'looks only partly archived' warning.
- An opened day now counts the clips still on the Sentry USB as on their way, and no longer says every clip is here when the app cannot know.
- Index speeds now says how many clips could not be read, and pressing it again tries those clips at once.
- An export now waits when the footage share drops, and fails with the reason if it does not come back, instead of finishing with footage missing.
- An export now names a camera file that is cut off or damaged partway.
- One GPU failure during an export no longer puts every later export on the CPU until a restart.
- Separate files for each camera are no longer joined from two picture sizes when a camera's first clip is empty or damaged.
- An export download that was cut off can be resumed instead of starting again from zero.
- The built-in Viewer and Encoder keep their language per browser, so one person's language no longer changes it for everybody, and watch-only accounts can choose their own. If yours differs from the browser's language, pick it once more.
- A dismissed update notice stays away until a still newer build is out, instead of coming back at every check and every start.
- Dismissed startup-check and 'disk is nearly full' alerts no longer come back after every restart; they return only when the problem went away and happened again.
- Anonymous reports no longer contain the names of removed accounts, and no report contains a name mistyped at sign-in.
- Restoring a database snapshot no longer signs in a device that was signed out since, such as a lost phone.
- The support bundle also hides the shares, share users and names of vehicles that were changed or removed in the last week.
- When two vehicles convert at the same time, each conversion's energy, clips and GB per kWh are counted properly.
- A share that is only full is called full, and Health says to make room instead of changing the NAS permissions.
- A name or typo in TRUSTED_PROXIES no longer keeps the server from starting: the entry is left out, with a warning in the log and in Health.
- A blank or mistyped PUID or PGID now means 1000 instead of running the app as root.
- The built-in Let's Encrypt certificate can be renewed again after its account key was lost or damaged.
- The docker run command in the Security guide now works with SMB shares.
- Horizon, Flux and Aurora: a whole day now plays and exports the complete minute when only Recent drives were converted, instead of an event's copy that ends early.
- Horizon, Flux and Aurora: when a recording of the day fails to load it is tried again, and if it still fails the Viewer says how many are missing instead of leaving them out silently.
- Sentry interface: the Overview, the Footage page and its date picker count days by the car's own time zone, not by the device you look from.
- The Viewer's mph or km/h choice stays in your own browser and no longer changes other people's devices.
- Moments, starred moments and 'Pick up where you left off' follow the 24-hour clock setting.
- Aurora and Flux no longer show a negative speed while the car reverses.
- Sentry interface: the Overview no longer says your footage is safe and up to date when a day is only partly archived, or when a clip with a wrong future date hides that footage stopped arriving.
- Daylight: Home no longer says everything looks good when the share is full or a day is only partly archived.
- The Footage page says every clip the car wrote is here only when Sentry USB's list covers the whole day and nothing is missing or still on its way.
- A helper server that got a new address from the router can be given it with Change address, without pairing it again. It keeps its name, vehicles and settings.
- What's new, the Changelog and the update preview now group changes by the build that introduced them.
- The monthly bars of space saved by converting match the total again. For a vehicle whose total had been started over, they also counted conversions from before that. The numbers already stored are corrected at the first start after updating.
- The time a Sentry USB transfer is expected to finish, on the Footage page, now follows its average speed since it started, so it is right soon after the start and stays close to the Pi's own time. Before, it was the Pi's one guess made at the start, which counted clips already copied. The details show that guess beside it.
- Conversion no longer stops when the car drives off in the middle of a Sentry USB transfer. Clips from that transfer on, sometimes every newer clip, were held back until the next archive. They now convert once the transfer is given up, and clips already held back convert at the next check.
- An export that runs out of room on the server's disk says so in plain words, with how much is free, instead of No space left on device (os error 28). A long one that can't fit stops early and says about how much it needs. It no longer starts over on the CPU or leaves later exports off the GPU, and separate files per camera need less room while they are made.
- A whole day in Horizon, Flux and Aurora plays each minute once and in order. Minutes the car keeps both in Recent and in a Saved or Sentry event were in the list twice, so in Horizon and Flux the day, and an export of it, jumped back and played them again.
- Sentry USB: Checksums recorded now counts the checksums a conversion writes for the originals it replaces, so a car with auto-convert no longer shows 0 clips today. The Last archive line no longer shows a finished time while the archive is still in progress.
- Sentry USB: a transfer's expected finish time now comes from the speed clips are reaching the share (measured over the last 10 minutes), not the Pi's one guess made at the start, which counted clips already copied. The details show the Pi's guess beside it.
- A clip whose car-made file has a frame lasting no time (two frames at the same moment), a frame that repeats the frame number of the one before it, or both, now converts instead of failing as source-invalid: a frame lasting no time is left out, like a frame the car skipped, a frame with a repeated number is kept like any other, and every kept frame keeps its original time.
- AV1 on the CPU no longer runs more clips at once than the server's memory holds: each front-camera clip uses about 4.5 GB on a 32-thread CPU, so a server with 15 GB runs 2 of them at once even when set to 5; side-camera clips use less, so more of those run. The Encoder says when fewer run than set, and why. GPU encodes are unchanged.
- A clip whose encode Linux stopped for lack of memory no longer shows as cancelled: it is encoded again (up to 3 times) once there is memory for it, and if it still fails it shows "out of memory" and Retry failed runs it again. A Cancel still shows as cancelled.
- Retry failed pressed just as a job finished could run the job where Pause and Cancel did not reach it; it now always runs where they do.
- Deleting a clip in the Viewer asks once, and the Recent day stays open after the page reloads.

### Security

- Problem reports: folder names you chose are also removed from the converter's lines.
- A post-quantum (ML-DSA-65) certificate can be turned on in Settings → Security, beside the usual one: browsers that can check it (Chrome 150 and newer) get it, every other device keeps the usual certificate. It is off until you install its certificate authority on your devices.
- HTTPS uses post-quantum key exchange (X25519MLKEM768) with browsers and devices that support it, for the page, nodes, Let's Encrypt and the app's own requests; older devices connect as before.

## Build 51: Encoder settings and Pauses survive a power cut

_December 19, 2026_

### Fixed

- The Encoder's saved settings, Pauses and speed notes are written safely to disk, so a power cut right after a save can no longer leave an empty file that stops the Encoder from starting. Thanks to chufleco.

## Build 50: Encoder startup errors and unfinished recordings

_December 19, 2026_

### Improved

- The Encoder explains when the car stopped recording before a clip was finished and keeps it as recorded without suggesting a retry.

### Fixed

- If the Encoder can't start, the page now tells you why and what to do next.

## Build 48: Faster setup on network shares, a Pause that stays put, and fixes from chufleco

_December 16, 2026_

### Improved

- Replacing originals now always decodes every frame of the smaller copy before the original is swapped. Each clip takes about 10% longer, and a copy with a bad frame can no longer replace a good original.
- The guided Encoder levels use the same names as Expert: Balanced, Smaller and Smallest. The recommended level follows your hardware.
- Plainer words across first-time setup and Settings. The Overview no longer waits for Health to finish.
- The vehicle form asks for car model and year only when Screenmate CAN Bridge uploads are on.
- Maps use only the Sentry Six map server. A route stays on the map when a hotel or airport Wi-Fi sign-in page gets in the way.

### Fixed

- The Encoder setup's folder check now takes seconds instead of minutes on a network share. While it runs, the page shows how long it has been going and why the button is waiting.
- The Overview Activity card says Running while speed data is being indexed, instead of Idle.
- A Pause you press stays paused, also after the app or the server restarts.
- The Encoder never replaces a recording you protected in Footage, and never touches folders you did not choose. If it cannot check, it keeps the original and tries again later.
- An empty Recycle Bin shows only its message, and held items explain plainly why they are held.
- Export reads Tesla telemetry from standard H.265 files too.
- Encoder page errors show the real reason, and schedule changes wait for Save and stay with the car you edited.
- The Updates page checks again after an hour, and the certificate warning explains itself better.

## Build 45: Read-only new uploads no longer stop the Encoder

_December 4, 2026_

### Fixed

- Keep recent footage now also covers each event's event.json and thumbnail, so the Encoder leaves new events completely alone.
- A few clips in read-only folders no longer pause the whole run. It carries on with the rest and tries those clips again once their folder is fixed.
- Resume works on a run that was already stuck this way, without fixing the folder first.
- Folder warnings only list folders the Encoder would actually work on. Folders inside your keep window are no longer reported.

## Build 44: A safer Recycle Bin on every kind of storage

_December 3, 2026_

### Improved

- Read-only folders are reported in plain words with a link to How to fix.
- The Recycle Bin and the Encoder never work on the same clip at the same time.
- Scans read only file details, never whole files, so NAS shares and Windows folders are not slowed down.
- Every look shows what moved, what was kept and why, and when the Recycle Bin will delete things automatically.

### Fixed

- Restore never replaces a newer file with the same name. It keeps the old copy in the Recycle Bin and says so.
- Moving to the Recycle Bin, restoring and deleting forever keep a record of every file, so a crash or restart mid-way can always be finished or put back. Nothing is deleted that the app has not checked.
- A recording that only partly moved stays together in the Recycle Bin, is never deleted automatically, and can be put back in Footage with one click.
- On Unraid, a recording can be moved to the Recycle Bin and deleted forever while a clip is open, for example playing in the Viewer. Its space comes back once the clip is closed.
- Emptying the Recycle Bin deletes only the items you confirmed, and a cleanup rule that was turned off never deletes anything.
- Cleanup rules with a size limit skip recordings in read-only folders and keep going, instead of getting stuck on them.

## Build 43: Safer converting, ready for testers

_December 3, 2026_

### Improved

- A clip that needs attention is shown as a problem with the right actions, in every look.
- Read-only footage can be converted into a separate folder.
- How to fix gives commands that work, Windows folder steps on Docker Desktop, and lists up to 500 folders.
- Install files and guides point to the Sentry Six image.
- Error reports are off in this build until our own receiver is set up.

### Fixed

- Converting checks each original and its smaller copy by their content before the original is let go, and keeps every file when anything doesn’t match.
- On drives that support it, the smaller copy takes the clip’s place in one step, so a clip that arrives at the same moment is never overwritten.
- A restart never clears another job’s recovery files, and setting a job aside stops it first.
- Clips with sound or other tracks are kept as recorded instead of losing those tracks.
- A converted clip keeps its owner and permissions; if it can’t, the original is kept.
- Converting pauses when the app’s data folder is almost full.
- Windows Docker Desktop: a clip open in another program is retried later instead of stopping the run, and folders the app can’t replace say so plainly.
- Aurora and Daylight count only videos, no longer show 100% for a run that converted nothing, and Aurora fits on phones.
- A full footage drive is reported as full, and no display-only device is listed as a GPU.

## Build 42: Folder warning fixes

_December 2, 2026_

### Improved

- The fix command uses the short container ID.

### Fixed

- How to fix stays a normal button next to Check again and See folders, and the steps open underneath instead of stretching across the card.
- After an update during a run, the folder warning says the exact steps will appear after the next folder check, instead of showing a general tip with no command.

## Build 41: Clearer folder permission warnings

_December 2, 2026_

### Improved

- The read-only folders warning is short now: a count for Saved, Sentry and Recent, the newest folder, and buttons to see the folders or how to fix them.
- See folders opens a scrolling list grouped by footage type, with plain dates. Owner and permission details are one tap away.
- How to fix shows steps for the system the Manager runs on, such as Unraid, TrueNAS, Synology, QNAP, Docker Desktop or a network share, with a command you can copy.

### Fixed

- Network shares (NFS and SMB) get NAS instructions instead of a command that would not work there.

## Build 40: More interface fixes

_December 2, 2026_

### Fixed

- Watch-only accounts see cleanup rules as read-only in every look, without Save or Run now buttons.
- Viewer: the settings sections open properly when the Viewer is shown inside the Manager, with no browser security warnings.
- Aurora: the Viewer no longer scrolls sideways while the window is resized or a phone is rotated.
- Settings: the vehicle Status column stays readable on tablets.

## Build 39: Interface polish across every look

_December 2, 2026_

### Improved

- Notifications show that they are loading, and offer to try again if they can't load.
- Status labels are easier to read, and menus and pop-ups work better with a keyboard and screen readers.

### Fixed

- Watch-only accounts no longer see buttons and forms that only administrators can use, such as encoder setup, adding vehicles and logs.
- After your session times out, signing in again brings you back to the page you were on.
- Long vehicle names and folder paths wrap neatly instead of pushing the page sideways.
- Aurora: event markers stay on the timeline.

## Build 38: NAS shares and Docker Desktop

_December 1, 2026_

### Improved

- Encoder: when your footage is on a network share (NFS or SMB) or a Docker Desktop folder, the app first checks with test files that it can replace clips safely there. If it can't, it tells you before starting and suggests saving shrunk clips to a separate folder.

### Fixed

- Encoder: on those shares, a clip another program has open is tried again later instead of failing.

## Build 37: Clips that another program has open

_December 1, 2026_

### Improved

- Encoder: replacing a clip on an Unraid share now moves the original aside first, which also works when an event folder is spread across disks.

### Fixed

- Encoder: a clip that another program is reading during the swap, such as a media server or a viewer, no longer fails. Unraid keeps the old file hidden until that program is done with it, and the shrunk copy takes its place.

## Build 36: More damaged recordings kept as they are

_November 30, 2026_

### Fixed

- Encoder: recordings that are missing pictures are now kept as recorded even when the shrunk copy came out with a different number of frames. Before, some of these failed instead.

## Build 35: Trimmed recordings and a faster big-job update

_November 29, 2026_

### Improved

- Encoder: when the converter can't confirm why frames are missing, the log now says which check stopped it.
- From the main Sentry Manager project: big shrinking jobs track their progress with less work, database backups no longer slow the app down, footage scans use less memory, and Flux and Aurora open their pages faster.

### Fixed

- Encoder: recordings that are missing a picture are now kept as recorded even when the car's own play range trims their last frame. Before, these failed instead.

## Build 34: Mixed video settings, Viewer playback, What's new

_November 29, 2026_

### New

- Viewer: the Recent day plays straight through the minutes the car moved into a saved or Sentry event, as SentryUSB does. Thanks to chufleco.
- What's new: see what changed in each build, in Settings and once after each update.

### Improved

- Viewer: dragging a day's timeline holds every camera still and plays on from where you let go. Thanks to chufleco.

### Fixed

- Encoder: recordings where the car changed its video settings partway through are now kept as recorded instead of failing.

## Build 32: Clearer kept clips and the November 28 update

_November 29, 2026_

### Improved

- Encoder: event files no longer count as skipped. Clips left as they are now say why in plain words, and the list of clips opens in its own scrolling sheet.
- Encoder: each shrunk clip is read in full before its original is replaced.
- From the main Sentry Manager project: the app keeps running if a single request fails, pages load faster, it uses less memory, and failed saves now say so.

## Build 31: Read-only folders no longer stop shrinking

_November 28, 2026_

### Improved

- Encoder: a folder the app can't write to no longer pauses everything. Clips in other folders keep shrinking, a warning names the read-only folders, and their clips are shrunk once the folder is fixed.

## Build 30: Unraid mover and missing-frame fixes

_November 28, 2026_

### Fixed

- Encoder: a clip whose temporary copy was moved by the Unraid mover no longer stays stuck. The leftover copy is checked byte for byte and cleaned up.
- Encoder: recordings with frames that point to a missing picture are kept as recorded instead of failing.
- Encoder: Retry no longer looks finished while the retried clip is still being shrunk.

## Build 28: Clips that can't get smaller

_November 27, 2026_

### Fixed

- Encoder: with a size target, a clip that can't get any smaller is kept as recorded instead of failing.

## Build 27: Encoder crashes

_November 27, 2026_

### Fixed

- Encoder: when the encoder crashes on a clip, it is reported as a crash and can be retried, instead of looking cancelled.

## Build 26: Recordings with nothing to play

_November 26, 2026_

### Fixed

- Encoder: recordings where the car stopped before any frame could play are kept as recorded instead of failing.

## Build 25: Very short recordings

_November 26, 2026_

### Fixed

- Encoder: one-frame recordings left when the car shuts down are kept as recorded instead of failing.

## Build 24: A warning when footage is read-only

_November 26, 2026_

### Improved

- Encoder: an amber warning shows when the app can't write to your footage. It checks the folders again every five minutes.

### Fixed

- Encoder: when a problem is traced to the original recording, the clip stays as recorded.

## Build 23: Catching up after a retry

_November 25, 2026_

### Fixed

- Encoder: catching up on older clips can carry on after cleanup or a retry.
- Encoder: gaps the car left just before a fresh picture starts no longer make an otherwise playable recording fail its check.

## Build 22: Safer retries and leftover copies

_November 25, 2026_

### Improved

- From the main Sentry Manager project: the next replacement job can tidy temporary and backup files left by an earlier job. An original only goes to the Recycle Bin when a checked copy is beside it.

### Fixed

- Encoder: clips waiting for graphics memory are retried. Tiny recordings keep their original timing, and incomplete recordings stay as recorded.
- From the main Sentry Manager project: a car-data log that had no matching video can be requested again if the footage arrives later.

## Build 21: Speed tests after a restart

_November 25, 2026_

### Fixed

- Encoder: you can run a speed test if you paused shrinking before restarting the server.

## Build 20: Encoder speed tests

_November 25, 2026_

### New

- Encoder: test how fast your devices can shrink footage and see the results in setup.

### Improved

- Encoder: shrinking adjusts when graphics memory runs low. Clips kept as recorded have an explanation.

## Build 19: Less memory on long jobs

_November 24, 2026_

### Improved

- Encoder: memory use stays bounded while a long job works through your clips.
- From the main Sentry Manager project: if a clip changed, or the same file has a second name, the Encoder explains why it left the file alone.

## Build 18: Accurate timing and preview progress

_November 24, 2026_

### Improved

- Encoder setup shows progress while your previews are made and tells you when a video tool failed. Primary buttons are easier to read.
- From the main Sentry Manager project: the Encoder names the safety check that stopped a clip and wraps long file paths so you can read them.

### Fixed

- Encoder: previews and shrunk recordings preserve the timing the car recorded, including when its frame rate varied.

## Build 16: Guided setup for shrinking footage

_November 24, 2026_

### New

- Choose how many days to keep as recorded, then compare shrinking levels on short samples from your own Saved and Sentry clips. Expert settings are still available.
- Choose daily, weekly or monthly checks and catch up on older footage after time away. Review the plan before saving it for your car.

### Improved

- From the main Sentry Manager project: car-data uploads can recover after a failed transfer, and logs you deleted for good stay deleted.

## Build 14: Smoother playback while the server works

_November 21, 2026_

### Improved

- From the main Sentry Manager project: the footage you're watching takes priority over background checks and thumbnail creation. A scan keeps the last known footage when a folder can't be read.

### Fixed

- The Viewer's street map loads again. Collapsing the clip list leaves just its arrow, giving the cameras more room.
- If the server can't save a change, it tells you. A stalled video job also releases the work it started.

## Build 12: A lighter server for large archives

_November 18, 2026_

### New

- Encoder: the Smallest setting can use the CPU to shrink H.265 clips further. Car data stays with the picture it belongs to.

### Improved

- From the main Sentry Manager project: the new Rust server scans large archives with less memory. After a restart, it can show the last completed scan while it checks for changes.
- You can edit notes on starred moments. Background work limits follow the memory and CPUs available to the app.

## Build 11: Project credits

_November 14, 2026_

### Improved

- The credits now name Sentry Studio as the foundation of the Viewer and Encoder, and skittles as the creator of the server app.

## Build 9: Project license

_November 14, 2026_

### Improved

- The main Sentry Manager project adopted the PolyForm Noncommercial license used by Sentry USB. You can read it in the repository.

## Build 8: Easier to use on phones and tablets

_November 13, 2026_

### Improved

- From the main Sentry Manager project: phone controls are easier to tap, the sidebar fits in landscape, and date pickers work better at high zoom. Long names and messages wrap.
- Helper reports identify older devices, and Sentry USB shows used space only once.

### Fixed

- The day strip, Trips and the back link fit better on iPad. Switches and menus look consistent in Safari.

## Build 7: Interface previews and controls

_November 13, 2026_

### Improved

- Sentry Six has clearer pictures when choosing an interface, along with tidier sliders, menus and heading spacing.

## Build 6: Helper servers at a glance

_November 13, 2026_

### Improved

- From the main Sentry Manager project: Sentry Six shows helper servers on individual cards and centers the action buttons in Footage.

## Build 4: Faster speed readings and a steadier Overview

_November 13, 2026_

### Improved

- The speed index reads as many clips at once as the server can handle. Moving the footage folder setting up or down one level keeps the speeds already read.
- From the main Sentry Manager project: Sentry Six is the default interface, and the Sentry USB tab shows information the Pi writes to your share.

### Fixed

- A dropped connection no longer takes down the Sentry Six page. The notification bell collects what needs attention.

## Build 2: Cleaner phone layouts

_November 12, 2026_

### Improved

- Sentry Six fits better on phones, with clearer Overview wording and a simpler count of selected recordings.

## Build 1: The Sentry Six interface

_November 12, 2026_

### New

- Browse your footage, watch the cameras and manage shrinking from the new Sentry Six interface. Overview, Activity, Health, Settings and Sentry USB share the same layout.
- Find recordings between two dates. Items in the Recycle Bin keep a thumbnail so you can recognize them before restoring or deleting them.

### Fixed

- Running a cleanup rule asks for confirmation again if the rule changed after you approved it.
