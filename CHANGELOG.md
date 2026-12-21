# Changelog

<!-- Made from changelog.json by `node tools/changelog/changelog.js write`; edit changelog.json, not this file. -->

What changed in each published build of Sentry Manager, newest first. The app shows the same list under
Settings → Updates → Changelog, and each build has a GitHub Release (`build-N`) with its own part.
docs/updates.md says how updates work and how to add an entry.

## Next build (waiting): Try the Encoder on a few clips before you choose

_On `release/next-update`, not published yet. It gets its build number when it is._

### New

- In Sentry, the Encoder walks you through what to keep as recorded, how much to shrink the rest and when to run. Compare pictures and sizes from your own footage before you save. Expert still has the individual settings.
- Keep the newest days as recorded. Check daily, weekly or monthly and catch up after the server was off. A speed test can help choose which devices to use.

### Improved

- The Encoder keeps working on folders it can write to. It groups the ones that need attention, shows how to fix them and checks again.
- Before deleting for good, the Bin checks which files are still there. It tells you what was deleted and what needs another look, including on Unraid, FUSE and 9p shares.
- Cleanup shows when recordings can be deleted for good and what the last run did. Watch-only accounts can see what is in the Bin without the restore and delete buttons.
- Overview opens while Health is checking the drives. Activity counts speed indexing and shows when the Encoder is paused. The Bin explains why a recording has to stay.
- Shorter explanations when adding a car, setting up security and choosing how to store recordings. Model and year appear when Screenmate CAN Bridge uploads are on. Check for updates again when the last answer is more than an hour old.
- Folder checks do less work on network shares. The Encoder uses the same size names throughout and suggests a setting for the hardware it finds.

### Fixed

- Before replacing a clip, the Encoder checks what the share can do and which file is the original. An interrupted replacement can be picked up again, including on Unraid shares that span disks.
- Clips the car did not finish, clips with missing pictures or a change of video settings and clips that would save no space can stay as recorded. Retry failed leaves those clips alone.
- When the Encoder cannot start, the page gives the reason. A crash while encoding a clip can be told apart from pressing Cancel.
- The Recycle Bin keeps track of every file in a recording, even if a move is interrupted or the files are on different disks. Put back what is missing without overwriting another file.
- The Encoder leaves protected recordings and folders you did not choose alone. Replacing originals always uses full verification. A hot CPU can cool down before the next clip.
- Pausing a conversion keeps it paused through a restart. Schedule changes wait for Save. The Encoder explains what went wrong when a change cannot be saved.
- Exports can show car data from more H.265 recordings.

## Build 192: The list of days stays put

_December 21, 2026_

### Fixed

- Footage: picking an older day no longer makes the list of days jump. It stays where you scrolled it, also while the day loads or when the day is short, and the new day opens at its start. This was so in Horizon, Flux and Aurora.
- Footage in Horizon and Flux: opening the page on an older day, such as with Back from the Viewer, shows that day in the list instead of the newest ones.

## Build 191: Logs that say why a conversion paused

_December 20, 2026_

### New

- Logs: a line each time a conversion pauses or goes on, with the reason, such as its hours, someone pressing Pause, or a share that does not answer. Tick "Everything" to see them, where the page has that choice.
- Logs: after a restart, each unfinished conversion that stays paused is listed with its reason and since when.

### Improved

- Logs: the converter's own messages now show here too, such as an interrupted conversion that could not be put right or a graphics card that cannot be used. Before, they were only in the container's log. Messages that repeat for every clip are limited.
- CAN Bridge lines no longer fill up the Logs page. They are now in the Nerd panel under "CAN log", and have their own space, so they cannot push out other lines. Download on the Logs page still holds everything.

### Security

- Problem reports: folder names you chose are also removed from the converter's lines.

## Build 190: A day hour by hour, easier exports, and no more stuck conversions

_December 20, 2026_

### New

- Footage: a day now opens hour by hour, in every interface. Each hour has a bar that shows which minutes have footage and where the Sentry and Saved events are, with its own picture, Play and Export. "By recording" brings the recording cards back, for protecting and deleting.
- Viewer: a row of hour buttons plays only that hour, so the timeline is easy to use on a day with many hours of footage. "Whole day" goes back, and the moment you are watching stays on screen.
- Export on an hour opens the Viewer on that hour with the start and the end already set.
- You get an alert when an automatic conversion has been paused for a day and not by you or for its hours, with the reason and what to do.

### Improved

- Export: the start and the end can be typed as a time of day. A time without footage goes to the nearest clip and says so.
- Encoder: a paused conversion says why it is paused and since when, in every interface, and whether you need to press Resume.

### Fixed

- The preview above the Viewer's timeline is no longer an empty black box: it shows a nearby picture or says that it is loading, that there is none, or that it is too dark to see. Pictures are only made where the pointer stops, so they come sooner.
- A recording whose picture came out black gets one from another moment, also for recordings already on the server. Footage from a dark night still looks dark.
- Horizon: the large camera is in the middle of its space again in a wide, low window.
- An automatic conversion can no longer stay paused for good without a reason. One that an earlier version paused and forgot goes on by itself after the update, within its hours. A pause you made before build 189 cannot be told apart, so that one resumes once: pause it again if you want it to stay.
- A conversion resumed while it was still being recovered after a restart no longer stays at "waiting" with nothing running.

## Build 189: The left-out list: midnight drives, sign-in and pauses

_December 19, 2026_

### Fixed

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

## Build 188: Node numbers that stay, and schedule and share fixes

_December 19, 2026_

### Fixed

- After a node benchmark, "Use N at once" now stays: every vehicle that uses that node, the conversions already running and all later ones keep that number, also after a restart, until you change it yourself. If you pressed it before this update, press it once more.
- The Encoder in every interface and browser now shows the number you chose for a node, instead of an older one it remembered or the last job's. A row you turn Off stays Off.
- Changing only the automatic conversion schedule (how often, which hours) is now saved in every interface. Aurora was refused, and the others could change a vehicle's own conversion settings along with it.
- The same network share can no longer be added for two vehicles under two names of one NAS, such as //nas/cam and //192.168.1.5/cam. Two vehicles that already share one that way are left as they are: the log names them, and what is protected in one is kept in both.

## Build 187: Many bugs found and fixed

_December 18, 2026_

### Fixed

- A power cut can no longer empty the files automatic conversion keeps its settings and paused jobs in: each is safely on the disk before it replaces the old one. A file damaged that way before is put aside and said in the log, and settings that have not changed are not written again. Thanks to chufleco.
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
