# GAZE

GAZE is a video recorder for home IP cameras. It records around the clock or on alerts, uses AI on
your own computer to tell people, vehicles and animals from trees and headlights, and puts live view,
footage, alerts and settings in one web page. No account and no cloud: pictures leave the computer only
if you turn on notifications, cloud backup or live streaming.

One Windows program, written in Rust. It installs itself, sits in the tray, can run as a service and
updates itself.

## Features

**Live view** — a camera grid with groups and a full-screen wall, using sub-streams so it stays light.
Pan / tilt / zoom with presets, roaming and follow; push-to-talk, a spoken warning and a siren on cameras
with a speaker; sound on and off per camera.

**Recording** — per camera: HD 24/7, sub-stream 24/7, either one plus HD alert clips, alerts only, or off.
Alert clips start a few seconds before the alert. A power cut loses a second or two at most. Each camera
can have its own folder (another drive, a NAS), keep-for time and size limit; older footage can move to
deep storage, and copies can go to cloud or FTP backup.

**Alerts** — motion (with painted ignore areas), then object recognition (people, vehicles, bicycles,
dogs, cats; on the graphics card or processor). Also:
- zones, line crossing and loitering; parked vehicles stay quiet until they move;
- faces and number plates, so an alert says who it was or whose car; new faces to name;
- sounds: glass breaking, smoke alarms, screams, barking and more;
- parcels left at or taken from a spot you paint;
- learned states: teach GAZE what "garage open" or "gate shut" looks like, with a history of each change; it finds the pictures to learn from in your recordings;
- your own things: teach it your dog, your car or the courier's van by name, and what not to notify you about;
- search alerts in words ("red car at night").

**Recordings** — a timeline per camera or merged, with alerts and a time-lapse strip to scrub through;
playback starts fast and runs across files. Mark a clip and download it, or export several cameras.

**Home, Away and Night** — choose which cameras notify, and whether speakers warn or sound the siren, in
each mode. Switch with a button, at night by itself, or by who is home: phones on the Wi-Fi, Home
Assistant, or the API.

**Notifications** — phone (ntfy), email and Windows notifications, set in one table of cameras × kinds
(people, vehicles, known and unknown people, sounds …), with a picture and the HD clip. A daily report
each morning.

**Insights** — daily summaries (one short video of the day's people, vehicles, dogs and cats), statistics
(the alerts of all cameras, in numbers), a heat map of where things happen, a floor plan that follows people
from camera to camera, long-term time-lapses (one picture a day for months or years), and storage: what is
kept, where and for how long, in graphs, with an easy way to delete what you no longer need.

**Evidence Locker** — cases that keep copies of important clips and pictures safe from clean-up, with notes,
and an export that opens in any browser.

**Smart home** — a [GAZE integration for Home Assistant](https://github.com/impulsenz/gaze-home-assistant): a page
with your cameras in its sidebar, full-speed live video, camera groups, alerts on your phone with live video a tap
away, and sensors and controls for automations (motion, who is there by face, parcels, sounds, learned states,
statistics, the mode, the siren, private, speaking through and moving cameras, its own events as alerts). MQTT for
other systems, and webhooks.

**System** — processor, graphics card, memory and disk history, drive health, how many days fit, logs,
background tasks, users with per-camera access and two-step sign-in, API tokens, the cameras of
other GAZE servers with your own (live, recordings and alerts, site by site), settings backup, and a watchdog that restarts GAZE if it stops.

## Requirements

- A 64-bit Windows 10 or 11 PC. Nothing else: ffmpeg and the AI parts download themselves on first run (without internet, GAZE's page says which two files to copy where).
- IP cameras with RTSP. A sub-stream is strongly recommended (grid, motion and AI use it).

## Installing

**Windows:** download `GAZE.exe` from the [latest release](https://github.com/impulsenz/Gaze/releases/latest)
and run it. It installs itself and adds Start menu and desktop shortcuts that open GAZE in your browser.
`GAZE-Watchdog.exe` (optional, same page) keeps it running.

**From source:** install [Rust](https://rustup.rs) (with the Visual Studio C++ build tools it asks for), then:

```bash
git clone https://github.com/impulsenz/Gaze.git
```
```bash
cd Gaze
```
```bash
cargo build --release
```

The program is `target\release\nvr.exe`. Run it from the folder that should hold its settings and
recordings.

## First run

Open <https://localhost:8443> (or `https://<computer-ip>:8443`) and create the admin account. GAZE
is always opened on this secure address; the browser warns once about GAZE's own certificate
(*Advanced → Continue*), or use a Tailscale certificate (Settings → Network & system) for no warning. Then
**Settings → Cameras → Add camera** (or *Scan network*): enter the address
and login and press **Detect camera**. GAZE finds out what camera it is, fills in its stream addresses and
what pan / tilt / zoom and two-way audio need, and shows its picture. You can also pick the brand yourself
and press **Test connection**.

A good start for most homes:
1. Give each camera its main stream and sub-stream.
2. Record **Sub-stream 24/7 plus HD alerts**: small continuous footage, sharp alerts.
3. Turn on **Settings → AI & models** and pick what each camera alerts on.
4. Paint ignore areas over trees and roads.
5. After a day, check **System** for space used and days that fit.

## Files

Everything is kept next to the program:

| Path | Contents |
|---|---|
| `nvr.toml` | Settings (edited from the page; can be exported and imported). |
| `nvr-data/` | Accounts, logs, history, AI models, faces, learned states, cases. |
| `recordings/<camera>/` | Recordings; alert clips and pictures in `events/`. |

## Notes

- **Camera connections.** GAZE opens one connection per stream and shares it. Many cameras allow only two
  or three: close other apps viewing a camera that reports "Not Enough Bandwidth".
- **H.265** plays where the browser can; elsewhere GAZE converts it for viewing. Recording is unaffected.
- **Security.** Keep the login on, and use HTTPS (built in, or a reverse proxy) or a VPN before opening
  GAZE to the internet. Push-to-talk needs HTTPS or localhost.
- **Virus scanners** read every file as it is written, and with several cameras that never stops. If the
  computer is slow or recordings have gaps, leave out the recordings folder, and only that one: Windows
  Security → Virus & threat protection → Manage settings → Exclusions → Add or remove exclusions → Add an
  exclusion → Folder.
- **Sleep.** While a camera is set to record and the computer is plugged in, GAZE asks Windows to stay awake
  (Settings → Recording & storage → Keep this computer awake). On battery it can go to sleep, and then nothing
  is recorded.
- **Something doesn't work?** The camera's window, the live picture and Settings → Logs say why, as far as GAZE
  can find out. **Settings → Logs → Download report** puts everything that helps to find the cause into one file to
  send on. Passwords aren't in it, but your cameras' names and addresses in your network are.
  [docs/LOGS.md](docs/LOGS.md) explains the lines.
- **Updates**: see [UPDATES.md](UPDATES.md). How it's built: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Testing without a camera

A video file works as a camera address and loops:

```bash
ffmpeg -f lavfi -i testsrc2=size=1280x720:rate=15 -t 30 -c:v libx264 -pix_fmt yuv420p test.mp4
```

`static/vendor/hls.min.js` is [hls.js](https://github.com/video-dev/hls.js) 1.5.20, under the Apache
License 2.0 (see `static/vendor/hls.js-LICENSE.txt`).

`src/teach/mobilenet.onnx` is MobileNetV2 with the weights published by Google's TensorFlow authors, put in
another file format by `tools/teach/mobilenet_onnx.py`, under the same license.
