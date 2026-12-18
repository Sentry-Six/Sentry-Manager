# TrueNAS

[← Back to the README](../README.md)

On TrueNAS SCALE 24.10 or newer, install it as a custom app with
[`truenas/sentry-manager.yaml`](../truenas/sentry-manager.yaml):

1. **Datasets.** In *Datasets*, create one for Sentry Manager's own data
   (for example `tank/apps/sentry-manager`, preset *Apps*). The footage
   can stay in the dataset it is already in. The app runs as TrueNAS's `apps`
   user (568), which must be able to write to the footage dataset: give
   `apps` *Modify* in the dataset's permissions, or the vehicle shows as
   read-only and nothing can be converted or moved to the Recycle Bin.
2. **Install.** *Apps → Discover Apps →* the three dots at the top right *→
   Install via YAML*. Name it `sentry-manager` and paste the file. Change
   the `/data` path to your data dataset, and uncomment the `/footage` line
   with your footage dataset's path (the folder that holds `TeslaCam`, or
   `RecentClips` / `SentryClips` / `SavedClips`). Save.
3. **Set up.** *Apps → Installed → sentry-manager → Workloads →* the log
   icon shows the setup code and the certificate fingerprint. Open
   `https://<truenas>:9000`, create the account, then *Settings → Add
   vehicle → Folder in the container* and enter `/footage/my-car`.

Footage on another NAS can be added as an SMB share instead, as anywhere
else. For a GPU, uncomment its block in the file (*Apps → Installed →
sentry-manager → Edit*): AMD and Intel pass `/dev/dri`; NVIDIA first
needs *Apps → Configuration → Settings → Install NVIDIA Drivers*. Another
app already on port 9000 (MinIO uses it): change the left number of
`9000:9000`. *Replace originals* works on ZFS datasets, as long as `apps` can
write to the footage (step 1); on a read-only folder it is refused.

**The CAN Bridge.** Keep port `10000` in the file: the Screenmate CAN Bridge
connects to TrueNAS on it. Nothing listens there until CAN uploads are on.
Sentry USB (the Pi in the car) needs no port and no pairing: it shows on the
**Sentry USB** tab once it has written to its share
([Sentry USB](sentry-usb.md#the-sentry-usb-tab)).

**A certificate for a public name (optional).** For Let's Encrypt, point a DNS
record at TrueNAS, forward ports 80 and 443 on your router, and turn on the
`80:9000` / `443:9000` lines and `TLS_ACME_DOMAIN` / `TLS_ACME_EMAIL` in the
file (*Edit*, *Save*). TrueNAS's own web UI uses 80 and 443 by default: move it
first (*System → General → GUI*) or leave this off. More in
[Security](security.md).

## Updating

**Settings → Updates** says when a newer image is out. TrueNAS often keeps the
copy of `latest` it already has, so fetch the new one in *System → Shell*. The
shell is not root, so it needs `sudo` (it asks for your TrueNAS password):

```bash
sudo docker pull ghcr.io/skittles-fivem/sentry-manager:latest
```

Then *Apps → Installed → sentry-manager → Stop*, then *Start*. The version
on **Overview → Server** shows the update took; if it didn't, *Edit* the app
and *Save* to have TrueNAS recreate it. Your settings stay in the `/data`
dataset. To have updates installed for you, see
[Automatic updates](auto-updates.md#truenas-scale).
