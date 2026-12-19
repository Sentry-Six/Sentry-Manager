# Vehicles and SMB shares

[← Back to the README](../README.md)

Each vehicle has one footage source:

- an **SMB share** (`//nas/TeslaCam`, user name and password), which Sentry
  Six Manager mounts itself, or
- a **folder** you mount into the container yourself, below `/footage` (for
  example `- /volume1/TeslaCam:/footage/car`).

Two vehicles can't use the same folder or share, or one inside the other: each
would count the other's footage and clean it up by its own policy. If two of
yours already do (older versions let you add a share twice), what is protected
in one is kept in both. Remove one of them: its footage is not touched, and
what it protected stays protected in the other.

Add a share again after you removed its vehicle, also under another name or the
address of the same NAS, and the recordings protected before are protected
again.

You can point a vehicle one folder higher or lower (for example from
`//nas/cam` to `//nas/cam/TeslaCam`): its protected recordings stay protected.
So does a protected Sentry or Saved event whose folder you rename on the NAS,
as long as the name still begins with its date and time
(`2026-11-03_10-12-40 parking lot hit`).

Shares are protected against anyone on your network, with no settings that
can weaken it:

- **SMB 3 only** (3.1.1 by default, or 3.02 / 3.0 for older NAS). SMB 1 and 2
  are refused.
- **Signed always, encrypted by default.** Nobody without the password can
  change the footage or pose as your NAS. If your NAS can't encrypt, you can
  turn encryption off for that vehicle; signing stays on.
- **A real account.** Guest access is not allowed. Use a NAS user that can
  only reach the TeslaCam share.
- **Nothing on a share can run.** Shares are mounted `nosuid,nodev,noexec`,
  and symlinks never lead out of a share.
- **No password on a command line.** For mounting, it goes in a file only
  root can read, and the web page never shows a saved password.

The manager checks each share every 30 seconds, remounts it if the NAS drops
out, tests that it can still write, and explains mount errors (wrong
password, no SMB 3 encryption on the NAS, and so on).

To turn on SMB 3 encryption: Synology *Control Panel → File Services → SMB →
Advanced* (minimum SMB 3, encryption on); Samba, TrueNAS and Unraid
`server min protocol = SMB3` and `server smb encrypt = desired`; Windows
`Set-SmbServerConfiguration -EncryptData $true`. The Docker host needs the
CIFS kernel module (`sudo modprobe cifs`); Synology, Unraid, TrueNAS and most
Linux distributions have it.

## Car model and year

Each vehicle's settings have **Car model** (Automatic, Model 3, Model Y, Model
S, Model X) and **Year** (the generations of that model), for an admin. They
pick how the car's CAN Bridge data is read (which DBC files decode it), nothing
else. Automatic, the default, is what the car says: its VIN is on the CAN bus,
and its 4th character is the model and its 10th the model year. The note under
the fields says what the VIN said and what is in use. Changing it reads that
car's CAN logs again in the background. The details, and what is checked on a
real car (only a Model Y so far), are in
[CAN Bridge: car models](can-bridge-api.md#car-models-and-years).

## Footage on the same machine

If the footage is on the server that runs Sentry Manager, no SMB share
is needed: mount the folder into the container and add it as a **folder**
vehicle. The Viewer, Footage, the Encoder (replacing originals included),
the Recycle Bin and policies work the same as with a share.

1. Add the folder (the one that holds `TeslaCam`, or `RecentClips` /
   `SentryClips` / `SavedClips` directly) to `volumes:` in
   `docker-compose.yml`, below `/footage`, and recreate the container with
   `docker compose up -d`:

   ```yaml
       volumes:
         - ./data:/data
         - /mnt/tesla:/footage/my-car
   ```

2. In **Settings → Add vehicle**, choose **Folder in the container** and
   enter `/footage/my-car`. Or, for the first vehicle, put
   `FOOTAGE_PATH=/footage/my-car` and `VEHICLE_NAME=My Car` in `.env`.

Two things to check:

- **Permissions.** The web app runs as user `1000:1000`. If the footage
  belongs to another user on the server, set `PUID` and `PGID` in `.env` to
  that user's numbers (`id <user>` shows them). Otherwise the vehicle shows
  as read-only and nothing can be converted or moved to the Recycle Bin. The
  folder you mount must itself be writable for that user, not only the folders
  in it: check it with `ls -ldn /mnt/tesla`.
- **Replacing originals** needs a filesystem that can rename a file without
  ever overwriting another one. Local disks with ext4, XFS or Btrfs can.
  Where it can't (Unraid's pooled `/mnt/user` shares may be one), the clip
  fails and its original is kept: on Unraid, use the disk or cache path
  (`/mnt/disk1/...`, `/mnt/cache/...`) instead. In a folder the app can't
  write to, *Replace originals* is refused when you start it; convert to a
  separate destination there.

Keep `/data` in its own folder, not inside the footage folder.
