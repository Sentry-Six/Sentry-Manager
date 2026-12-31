# Your own interface (UI packs)

[← Back to the README](../README.md)

Settings → Interface sets how Sentry Manager looks and works for
everyone who signs in. **Sentry** (by Chad, ChadR23) is the main
interface: every server uses it until an admin chooses another. Four more
come with the app (Aurora, Daylight, Flux and Horizon), and the list also
shows every pack you uploaded. The classic interface (Original) is no longer
offered: a server that was on it moves to Sentry. It stays as the
fallback: `/original` opens it in one browser if an interface ever breaks,
and `DEFAULT_UI=original` makes it the main one again. A switch applies at once:
open pages reload by themselves, with no restart.

A pack is a `.zip` whose files take the place of the built-in files with the
same path, so it can change one stylesheet or replace the whole interface:

```
ui.json        {"name": "Ocean", "description": "...", "author": "..."}
web/           the manager: index.html, app.js (the pages), shell.css (the look)
studio/        the Viewer (index.html) and the Encoder (encoder.html)
```

**Download the original to start from** gives the built-in interface as a
pack: change what you like, zip it and upload it. Scripts must be files in
the pack (the pages run no inline scripts and nothing from other sites).

A pack's scripts run as whoever is signed in and can do anything you can,
so only upload packs you made or trust; uploading or choosing one asks for
your password. If a pack breaks the pages, open `https://<server>/original`:
that browser then shows the built-in interface (until you press **Show the
chosen interface**), and Settings → Interface can switch back for everyone.
Packs are kept in `./data/ui-packs`.

Five interface packs come with the app and
are always in the drop-down (their source and zips are in
[`examples/ui-packs`](../examples/ui-packs)): **Daylight**
(`daylight.zip`), a calm, light-first interface for everyday use, and
**Flux** (`flux.zip`), a dark console with a command palette, live charts
and keyboard shortcuts for the numbers people. **Horizon** (`horizon.zip`) is a
synthwave dashboard over a neon grid that scrolls toward a setting sun. **Aurora**
(`aurora.zip`) floats glass windows over drifting northern lights, with a
cockpit-style Viewer. **Sentry** (`sentry.zip`) uses the family's dark Liquid Glass theme, a quieter Overview, date-range footage browsing, and grouped Settings. It keeps the shared Viewer, Encoder and Sentry USB behavior. It is the default interface.

Every page also gets the server's own bars at the top, whatever the pack: a
red **critical update** bar (fixed to the top of the window), an amber
**startup check** bar and a blue **updated** bar (both in the page, they
scroll away). The blue one shows when the server was updated while the page
was open. While one shows, its height is on `<html>` as
`--critical-update-bar`, `--startup-check-bar` or `--app-updated-bar` (with
the class `has-critical-update`, `has-startup-check` or `has-app-updated`), so a pack's
own bars can make room for them: a fixed top bar can sit at
`top: var(--critical-update-bar, 0px)`, and one that should also follow the
other two as they scroll away measures where the bars end in the window (the
Aurora and Daylight packs do: `#sentry-critical-update`, `#sentry-health-bar`,
`#sentry-app-updated`).

When your interface's live connection comes back after it was lost, send
`window.dispatchEvent(new Event('sentry-live-again'))`, so the blue bar shows
at once. Without it the bar shows within ten minutes, or when the page is
looked at again.
