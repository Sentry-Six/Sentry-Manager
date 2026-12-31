# Updates

[← Back to the README](../README.md)

```bash
docker compose pull && docker compose up -d
```

**Settings → Updates** shows the command for your kind of server (Linux and
Unraid, Synology, Windows, TrueNAS) with a **Copy** button. After the update,
pages that were still open show a blue bar with **Reload**; they never reload
by themselves.

Your account, settings, footage and Recycle Bin stay as they are. Updating
in the middle of a conversion is fine: the converter stops cleanly (Docker
gives it a minute, `stop_grace_period` in `docker-compose.yml`) and carries
on by itself after the update. Finished clips stay finished; a clip that was
being encoded starts over, and one that was being swapped in is completed
or put back from its backup. The same holds when the stop is not clean (a
power cut, `docker kill`): whatever moment it came at, the job carries on by
itself after the restart, with nothing to press. Only files that something
else changed in the meantime make it wait for you. **Settings → Updates** shows the
version you run and checks twice a day
whether a newer image is out. It only tells you and never installs anything
(`UPDATE_CHECK=off` turns the check off). To have updates installed for
you, follow [Automatic updates](auto-updates.md) (Watchtower, for Compose
and TrueNAS).

## Build numbers

Each published image has a build number that only ever goes up. The app
shows it as **Build 51 · Dec 20, 2026** (Settings → Updates in every
interface, and the server line and Version row where an interface has
them), so when you ask for
help, "Build 51" says how old your copy is. Hover it for the full commit,
which is also in the support bundle and `/api/system`. When a newer build is
out, Settings → Updates says so with both numbers, for example *Build 54 is
out: you have Build 51 (3 builds behind)*. Numbers can skip (a build that
was not published still used one), so "3 builds behind" counts numbers, not
releases. A copy you built yourself has no number and shows "built from
source" (or "development").

## What's new and the changelog

Each build's changes are in [`changelog.json`](../changelog.json) (made into
[`CHANGELOG.md`](../CHANGELOG.md)): its build number, date, a short title and
plain-language changes, each marked **new**, **improved**, **fixed** or
**security**. The same list shows up in three places:

- **In the app.** After an update, everyone who signs in sees a **What's new**
  window once, listing every build newer than the last one they saw (on a
  first look: this build's changes). It is remembered on the server for each
  account, so a phone and a PC agree, and it never comes back for the same
  build. **Settings → Updates → Changelog** opens the whole list any time.
  Every interface has it, in its own look. The changelog ships inside the
  image; nothing is fetched from the internet for it.
- **Before you update.** While a newer build is out, Settings → Updates has
  a **What Build N brings** list under "update available": the changes of
  every build newer than yours. The update check reads them from the
  image's changelog label. If those notes are missing, it asks GitHub
  anonymously for `changelog.json` at that image's commit. If neither
  source has the notes, the check still works without the list. `UPDATE_CHECK=off`
  turns this off too.
- **On GitHub.** Each build published from `main` gets a
  [GitHub Release](https://github.com/Sentry-Six/Sentry-Manager/releases)
  tagged `build-<number>`, whose notes hold only the changes since the build
  before it.
- **In the repository:** `CHANGELOG.md`.

### Adding an entry

Every change meant for `main` adds its lines to the waiting entry at the top
of `changelog.json`, the one with `"build": "next"` (there is one at most;
make it if there is none):

```json
{
  "build": "next",
  "title": "A short title for the whole update",
  "changes": [
    { "type": "fixed", "text": "One sentence a non-developer understands: what is better for them." }
  ]
}
```

Then run `node tools/changelog/changelog.js write` to bring `CHANGELOG.md` in
step (`node --test "tools/**/*.test.js"` fails until it is). The next build
number is only known when its Image run starts, so the waiting entry has no
number or date: the run gives it its own. The app shows it as that build
(the image's `BUILD_INFO.json` has the number), and the release takes its
notes from it.

Once that build is out, the Image workflow closes the entry by itself: it
commits to `main` that what waited at the published commit is build
`<number>`'s, and what was added since still waits (`changelog.js close`). So
pull `main` before adding the next change. If that step failed (the run shows
a warning), run `node tools/changelog/changelog.js close <number> <commit>` by
hand; until then a release still leaves out what the build before it listed.

### How releases are made

The Image workflow's `release` job runs after both images are tagged, only
for `main`, with `contents: write` and nothing else. It takes the notes from
`tools/changelog/changelog.js release <number>`: the build's entry, else the
commit subjects since the previous `build-*` release. It cannot hold back an
image: it runs after publishing, and a failed release leaves the run green
with a warning. The separate **Releases** workflow runs only when requested
in Actions. Enter a single Image run number whose entry in `changelog.json`
has a commit. It can recover that release without marking it as latest.
An existing release keeps its title and notes unless **rewrite** is selected.

Both architectures carry the same numbered history in `/app/changelog.json`
and the `io.sentry-six.changelog` image label. The Image job reads the
previous label for the tag, including labels written in the older format.
When switching from a different image whose build number was higher, the
installed build is shown once and future notes follow this image's numbers.

## Critical updates

[`CRITICAL_UPDATE.txt`](../CRITICAL_UPDATE.txt) holds a `level` (0 = no
critical release yet) and a `reason`. To make the next release critical (a
security or data-loss fix everyone must install), raise `level` by one, write
the reason on the `reason:` line (one short line, for example
`reason: Fixes a bug that can delete footage`) and push to `main`. Every
server running an older image then shows a red **Critical update: install
now** bar with that reason and the update command at the top of every page,
in every interface, and raises a notification.

Leave the file as it is for the releases after it: every image carries the
last critical level, so a server that skips releases still sees the bar
until it installs that release or any later one. A server also remembers the
highest level it has seen, so even an image that lost the labels does not
hide it. Only change the file for the next critical release.

## How images are built

Images are built by GitHub Actions for amd64 and arm64
([`image.yml`](../.github/workflows/image.yml)) and published to
`ghcr.io/sentry-six/sentry-manager`. The build number is the workflow's
run number. `latest` follows `main`, and every release from `main` is also
tagged `build-<number>` and `sha-<commit>`; the image carries the label
`org.opencontainers.image.version=build-<number>`, which is how Settings →
Updates learns the newest build number. To stay on a version, or go back to
one, pin its tag in `.env`:

```bash
SENTRY_TAG=build-51
```

then `docker compose pull && docker compose up -d`. Remove the line (or set
it to `latest`) to follow releases again. A `sha-<commit>` tag works the
same way.
Images are only built for a release (nothing is rebuilt on a timer), so
"update available" always means there is a new release; each build takes
the latest Debian, Node and ffmpeg security fixes.
