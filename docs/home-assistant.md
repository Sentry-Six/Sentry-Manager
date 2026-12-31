# Home Assistant

[← Back to the README](../README.md)

Sentry Manager can show itself in [Home Assistant](https://www.home-assistant.io/)
through MQTT. The server and each vehicle appear as devices by themselves (MQTT
discovery), with their footage, shares, conversions, alerts and updates. The
controls you allow work from Home Assistant: dashboards, automations, voice.
It is off until you set it up.

## Setting it up

1. In Home Assistant, install an MQTT broker. Most people use the **Mosquitto
   broker** add-on (Settings → Add-ons → Add-on store). Then add the **MQTT**
   integration (Settings → Devices & services). Home Assistant then sets up
   discovery for you.
2. Make a Home Assistant user for Sentry Manager to sign in to the broker with
   (Settings → People → Users, for example `sentry-manager`). The Mosquitto add-on
   accepts Home Assistant users.
3. In Sentry Manager, open **Settings → Home Assistant** (admins only) and fill in:
   - **Broker**: Home Assistant's address, for example `homeassistant.local` or
     `192.168.1.20`, **port** `1883`;
   - **User name** and **password** of that user.
4. Tick **Connect to Home Assistant** and **Save**. The panel says
   *Connected: N entities on M devices in Home Assistant* within a few seconds,
   and the devices show up in Home Assistant under the MQTT integration.

**Use TLS** is for a broker with a certificate from a public authority (usually
port 8883). Leave it off for the Mosquitto add-on on your own network.

## What Home Assistant shows

**Sentry Manager** (the server):

- open alerts (with how many are critical, warning or info), health checks
  failing, a *Health problem* sensor;
- footage and Recycle Bin size over every vehicle, shares down, memory used;
- the conversion: its state (idle, encoding, paused…), progress in %, clips
  done and failed, *Converting*, *Automatic conversion*, *Clips at once*;
- an **Update** entity: the build you run and the newest, with what it brings.
  Home Assistant can't install it: update as you always do (see
  [Updates](updates.md));
- *Critical update*;
- an **Alert** event, each time Sentry Manager raises an alert, with its level
  (`critical`, `warning`, `info`), title, message and vehicle. Use it in
  automations, for example to notify your phone when a share goes down. Alerts
  raised while the broker can't be reached, also right after a start, are sent
  once it can, if they are still open.

**Each vehicle**:

- the footage share connected or not (and why not), *Scanning*;
- footage size, recordings, days kept, oldest and newest footage, last scan,
  Recycle Bin, free space on the share and days until it is full
  (unknown while a cleanup policy keeps it from filling);
- **Sentry USB**: idle, transferring or waiting, with its summary;
- **the car's data** from the [CAN Bridge](can-bridge-api.md), when it sends
  any: speed, battery, range, charging and charging power, temperatures,
  tires, 12 V system, odometer, and the car's **location** on the map (when the
  GPS is heard). Untick *Send the car's data* to keep it out of Home Assistant.
  While the car doesn't send a value, battery, range, energy, odometer, tires
  and location keep their last one; the others show *unknown*.

When you untick the car's data, turn the connection off, or change the topic or
the broker, the car's last location and values are removed from the broker too
(as long as it can be reached). What Home Assistant already keeps in its own
history stays there. Changing the broker's address or port, or turning TLS off,
asks for the broker's password again.

Values are sent when they change, and read again every 30 seconds (sooner after
a change in the app). When the server stops, Home Assistant marks every entity
unavailable.

## What Home Assistant may do

Everything is shown either way; each group of controls is off until you tick
it:

| Group | Controls |
| --- | --- |
| Conversions | *Conversion paused* (pause and resume the running conversion), *Automatic conversion* on or off, *Clips at once* for the running conversion, *Check for new footage to convert* |
| Vehicles | *Scan now*, *Reconnect share* |
| Maintenance | *Run health check*, *Check for updates*, *Clear finished jobs* |

*Automatic conversion* off stops it for every vehicle; on brings back the
vehicles it turned off, with their settings. Once you have turned automatic
conversion on yourself in the Encoder page, that choice counts and the earlier
one is forgotten. With nothing to bring back, on works only when exactly one
vehicle has saved settings: otherwise turn it on once in the Encoder page.

Nothing that deletes footage, empties the Recycle Bin or changes the cleanup
policies is ever a control. Every command is in the server log; the ones that
change something (pausing, automatic conversion, clips at once, clearing jobs,
reconnecting a share) are also in the audit log as *by Home Assistant (MQTT)*.
A command for a control that is off is refused and logged.

## Topics

Discovery goes to `homeassistant/…` (Home Assistant's default prefix; change it
under *Topics* if you changed it in Home Assistant). This server's own topics
are under `sentry-manager/…`:

- `sentry-manager/status`: `online` / `offline`;
- `sentry-manager/<device>/<entity>/state` and `/attributes`;
- `sentry-manager/<device>/<entity>/set`: commands;
- `sentry-manager/server/alert/state`: the alert events (not retained).

`<device>` is `server` or `vehicle_<the vehicle's id>`. When two servers share a
broker, give each its own topic.

## When it doesn't connect

The panel says why, and the server log has the same line:

- *cannot reach …* / *did not answer*: the address or port is wrong, or a
  firewall is in the way. From Docker, `localhost` is the container itself: use
  Home Assistant's address.
- *the broker refused the user name or password*: check the Home Assistant user.
- *TLS: …*: the broker has no certificate from a public authority. Turn off
  **Use TLS** and use port 1883 on your own network.

It tries again by itself, from 5 seconds up to every 2 minutes.

## Privacy

Only your broker gets anything, and only while this is on: the figures above,
and the car's data and location unless you untick it. See [Privacy](privacy.md).
