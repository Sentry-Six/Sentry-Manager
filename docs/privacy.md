# Privacy: what Sentry Manager collects

[← Back to the README](../README.md)

*Last updated 2 December 2026.*

Sentry Manager runs on your own hardware. This build ships without a reporting receiver or public key. It queues and sends no feedback, support, crash, daily or heartbeat reports, including after an upgrade with sharing enabled. Settings → Help & feedback shows “Reporting isn't set up in this build.”

## In short

- A server operator can enable the reporting feature by supplying both `REPORTS_URL` and `REPORTS_PUBLIC_KEY` for their receiver. An admin can then opt in to sharing or approve an individual report.
- **Without opting in**, Sentry Manager makes only these outside
  connections: an update check, and the map tiles your browser loads when you
  open a map. Neither one carries your footage, settings or anything about
  your cars.
- **Never sent, in any report:** your footage, video frames, thumbnails,
  passwords, tokens, keys, cookies, share credentials, webhook URLs or TLS
  private keys.
- **Anonymous mode** replaces every identifier with `ANON`. Anonymous reports
  are signed with a separate key, so they can't be tied to your install.

## 1. Without opting in

These happen with sharing off. None of them send anything to the developers.

| What | Where it goes | What it reveals | How to stop it |
|---|---|---|---|
| **Update check**, twice a day | GitHub's container registry (`ghcr.io`); if a newer build lacks stamped notes, also GitHub (`raw.githubusercontent.com`) for that build's changelog | It asks which image versions exist, and what the newer one changes. Like any web request, it reveals your IP address. The request names the app (`sentry-manager`). | Set `UPDATE_CHECK=off` |
| **Home Assistant**, only once you set it up | Your own MQTT broker, at the address you enter | The server's and each vehicle's figures, alerts, and (unless you untick it) the car's data and location from the CAN Bridge ([Home Assistant](home-assistant.md)) | Turn it off in Settings → Home Assistant. The car's last values are then removed from the broker too (Home Assistant's own history stays) |
| **Map tiles**, when you open a map in your browser | Sentry Six (`tiles.sentryusb.com`) | Your browser's IP address and the map area you're looking at. Your server sends nothing. | Don't open map views |
| **HTTPS certificate**, only if you choose automatic HTTPS | Let's Encrypt | Your domain name | Use another TLS mode |

Encoding nodes and Sentry USB talk to your server directly on your own
network.

## 2. When a receiver is configured and an admin opts in

Opting in happens in **Settings → Help & feedback**, which only admins can
use. **What will be sent** shows the exact report before it goes. Sending
asks for your password, and every change to these settings is recorded in
the audit log.

### a. You press Send (one report each time)

| Report | What it contains |
|---|---|
| **Feedback** | Your message (up to 5,000 characters). Optionally your contact details, never in anonymous mode. Optionally diagnostics (below), if you tick the box. |
| **Support report** | Your optional "what's wrong" note (up to 1,000 characters) and diagnostics (below). You get a reference code like `SR-7K2Q9F`. |

At most 5 of each an hour.

### b. "Share diagnostics with the developers" is on

The switch is off until an admin turns it on, either here or on the
first-start page. It sends:

| Report | When | What it contains |
|---|---|---|
| **Heartbeat** | When sharing is turned on, 10–60 s after each start, then about hourly | The short list in [The heartbeat](#the-heartbeat) |
| **Daily summary** | Once a day | Diagnostics (below) |
| **Crash report** | After a crash or an unhandled error | The error's name, message and stack trace, plus diagnostics. At most one an hour for the same error, and 6 a day. |

Turning the switch off stops these and deletes any still waiting to be sent.

### Every report also carries

- **A random install id**, made once per install. Anonymous reports say
  `ANON` instead.
- **The build:** its number, commit, build date and tag.
- **The interface** you use.
- **When it was sent.**
- **A signature** from a key made on your server, which never leaves it.

### Diagnostics

Diagnostics are part of support, daily and crash reports. They hold:

- **The system:** OS, kernel, CPU model and cores, memory, container limits,
  GPUs and encoders, the ffmpeg and Node versions, and uptime.
- **Free space** for `/data` and each footage location.
- **Counts:** vehicles, recordings and jobs, with how recent jobs ended.
- **The converter's** state and settings.
- **Your settings**, with every secret removed.
- **Which features are on:** CAN, whether a Sentry USB info file is on a share and its version, the
  interface pack, nodes, metrics and the TLS mode.
- **The health checks** and the CAN index's status.
- **The last 200 warnings and errors** from the past week, and recent crash
  stack traces.

Log lines and settings can contain names, such as your server's host name,
share paths or vehicle names. **Send anonymously** replaces these with `ANON`
everywhere, including inside log lines and stack traces: the install id, host
names, IP and MAC addresses, account names, vehicle names and ids, share hosts,
paths and user names, Sentry USB names and addresses, Wi-Fi names, VINs,
e-mail addresses, GPS coordinates, place names, and the hosts of private URLs.

### The heartbeat

The heartbeat is a short list of numbers, yes/no values and fixed words. It
never contains names, paths, addresses, places or VINs, even when sharing
isn't anonymous. **Show a heartbeat** in Settings shows the one your server
would send now.

- **Uptime:** how long the app has been running.
- **Health:** ok, warning or problem, with the number of warnings and
  problems.
- **Vehicles:** how many vehicles are set up.
- **Footage:** its total size, how many recordings, its total length in
  hours, and the space saved by conversions.
- **Distance driven:** one total across all your footage. No routes or
  places.
- **Storage:** free and total size.
- **Converting:** whether a conversion is running, and how many jobs are
  waiting.
- **Features:** CAN on or off, a Sentry USB info file on a share or not, GPU available or not.
- **Clips:** how many arrived in the last 24 hours, Sentry and dashcam
  counted separately.
- **Crashes:** how many in the last 24 hours.
- **Conversion speed:** frames per second, with the encoder, API, codec and
  device used.
- **Hardware:** the CPU model, the GPU models, the OS type (`linux`) and the
  architecture (for example `x64`).
- **Host type:** one word, such as TrueNAS, Unraid, Synology, Ubuntu or
  Raspberry Pi, and whether the app runs in Docker. Never a host name or
  version.
- **Car models:** one of Model 3, Model Y, Model S, Model X or Cybertruck for
  each car, or empty if unknown.
- **Encoding nodes:** for each paired node, only its CPU and GPU models and
  its conversion speed. Never its name or address.

## Never sent

These are never in any report, anonymous or not:

- footage, video frames and thumbnails;
- passwords, tokens, API keys, cookies, link keys and webhook URLs;
- share credentials and TLS private keys.

Values stored under such names become `[removed]`. Secrets written inside
text are cut out too: PEM blocks, `user:password@` in URLs, Bearer headers,
`password=` pairs, session cookies and tokens.

## Where reports go and how long they are kept

On a server with a configured receiver, Manager encrypts each report to that receiver’s public key before sending it over HTTPS. The receiver operator controls who can read a report, where it is stored, and when it is deleted. Ask the operator for their privacy and retention policy before sharing.

## Your choices

- **Turn sharing off** at any time in Settings → Help & feedback. Nothing more
  is sent, and anything still waiting is deleted.
- **Send anonymously** so that reports can't be tied to your install.
- **Check before sending:** **What will be sent** and **Show a heartbeat**
  show the exact JSON.
- **Ask for deletion.** Settings → Help & feedback → **Your data** shows
  this install's **install code** (8 characters, with a Copy button) and the
  reference codes (`SR-…`) of the reports it sent. Quote either one, and ask the
  receiver operator to remove that install's reports and heartbeat history.
  Heartbeats have no reference code, so for a server that only shares
  heartbeats the install code is the way. Anonymous reports and heartbeats
  can't be tied to an install: an anonymous report can only be found by its
  own reference code.

The full technical description is in [reports-api.md](reports-api.md), and
the settings are explained in
[security.md](security.md#reports-to-the-developers-off-by-default).
