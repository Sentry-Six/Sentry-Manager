# Recycle Bin, policies and jobs

[← Back to the README](../README.md)

![Recycle Bin](images/recycle-bin.png)

**Move to trash** moves a recording into `.sentry-recycle-bin` on the same
share. That is a rename, so it is instant. From the Recycle Bin you restore a
recording to exactly where it was, or delete it for good, which always asks
you to confirm (and for your password, unless you entered it in the last 10
minutes). Protected recordings, and recordings the converter is working on,
can't be trashed. The space comes free when the Recycle Bin is emptied, not
before.

**Undo.** After you move recordings, the message has an **Undo** button for 10
seconds that puts them back. It brings back only the footage, not CAN data
deleted with it. For a whole day, the message offers **Open Recycle Bin**
instead. The Sentry interface also does this after more than 50 recordings.

**Several at once.** In the Recycle Bin, tick items (or *Select all*) and
press **Restore** to put them back one by one. If an item cannot be restored,
Manager continues with the others. In Horizon and Flux **Delete selected forever** deletes only
the ticked ones. It asks first, says how many and how big they are, and
cannot be undone.

An item whose files are not in the Recycle Bin of the vehicle's current
folder or share (it was changed since) cannot be restored or deleted here.
**Delete forever** then offers to **remove it from the list**: no file is
deleted, and setting the vehicle back to the earlier folder lists it again.
An item moved while the server's clock was wrong shows an unknown date, and
its days for *Empty the Recycle Bin after* count from when a cleanup first
met it.

CAN Bridge logs go with their footage: when footage is deleted for good, the
logs of the same car and minutes go too (while it is only in the Recycle Bin
they stay). Logs that no footage covers 7 days after they were recorded are
deleted as well (a setting). See "How long logs are kept" in
[can-bridge-api.md](can-bridge-api.md).

**Also delete CAN data.** When a CAN Bridge key is mapped to the car, the
confirmation can offer an unticked box with the number of logs it would
delete. Ticking it deletes the logs **now and for good**. Restoring the
footage does not bring them back.

In the built-in and Sentry interfaces the box covers only whole recordings
that move. It excludes the separately selected minutes of drives that cross
midnight. If a confirmation says **every log through this date**, it also
covers logs without footage through the end of that day in the car's time
zone. Minutes that footage staying on the share (another category,
protected) still covers keep their logs, and so do logs still arriving or
waiting for their check. Watch-only accounts cannot delete footage at all.

![Policies](images/policies.png)

A **policy** keeps a number of days per category (Recent, Sentry, Saved,
Other) and moves older recordings to the Recycle Bin once a day. It previews
what the next run would move. The time is in the server's time zone; the page
shows which zone that is and what time it is there, and `TZ` in `.env` changes
it. Protected recordings are always skipped. A
policy turned on, or whose rule or time you change, after its time today first
runs the next day. A recording a policy moved comes back from the Recycle Bin
protected, so the next run doesn't move it again (so does anything you restore
while a policy moves this vehicle's recordings).

**Empty the Recycle Bin after (days)**, on the same page, is off by default:
then nothing is deleted for good until you empty the bin. With a number,
each daily run deletes what has been in that vehicle's bin longer than
that, and the policy's last result says how much it freed.

## Jobs

**Jobs** lists what Sentry Manager did and is doing for the selected
vehicle: inventory scans, conversions (with the energy they used), moves to
and from the Recycle Bin and policy runs, newest first, with how long each
took. A job that a restart stopped (a scan, a move) shows as *interrupted*;
a conversion carries on where it was. A finished video export has its download
here while the server keeps it ([Export a video](export.md)).

**Clear jobs** takes the finished ones (done, failed, cancelled and
interrupted) off the list after you confirm how many, so what shows up next
is what happened since. Running, waiting and paused jobs stay. Only the list
is cleared: footage, converted files and what the Encoder needs to resume a
conversion are not touched.

**Keep the footage under (GB)**, also on the Policies page and off by
default: at each run, once the car's footage is over that size, its oldest
recordings that are not protected move to the Recycle Bin until it is under
(after the days rules). They still take room until the bin is emptied, by
hand or with *Empty the Recycle Bin after*.
