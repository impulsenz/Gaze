# GAZE architecture

Verified against the code in the November 2026 audit, and kept up since. The performance
record (`ARCHITECTURE-AND-PERFORMANCE.md`) has the benchmarks; this file is the
map. **Update it when the structure changes** (see `CLAUDE.md`).

## Programs

| Program | Source | Role |
|---|---|---|
| `GAZE.exe` (`nvr`) | `src/main.rs` + modules | The NVR: web server, supervision of ffmpeg, recording, detection, storage |
| `GAZE-Windows-Notifier.exe` (`gaze-notifier`) | `src/notifier/` | GAZE Windows Notifier ("GAZE Notifier" before 1.0.30): GAZE's Windows notifications on another computer (the one you watch from): handed out by GAZE with the address and an access token added at its end (`notifier/pack.rs`, `notifier.rs`, `POST /api/auth/notifier`), installs itself per user (`%LOCALAPPDATA%\GAZE Windows Notifier`, HKCU Run; an install under the old name is removed), polls `GET /api/desktop/alerts` (`desktop::for_viewer`: only the account's cameras) every 3 s and shows them as tray notifications; Remove gives its token back |
| `GAZE-Watchdog.exe` (`gaze-watchdog`) | `src/watchdog/` | Optional separate program (and Windows service, with its own tray icon) that reopens GAZE if it stops or hangs; talks to GAZE only through files in `nvr-data/watchdog/` |
| ffmpeg | external | One process per job (relay, recorder, buffer, timeline copy, live decode, live repackage, motion decode) |
| go2rtc | external, optional | Camera connection layer instead of direct connections (for the addresses it can read: cameras from another GAZE, `gaze://`, are always read directly, `go2rtc::source`) |
| Browser | `static/` (served from the binary) | Plain JavaScript page, no framework, no build step |

The programs GAZE runs and keeps running (ffmpeg's recorders, relays, live and motion decoders, live streaming; go2rtc; Piper; the readings) are started with `load::SpawnTied::spawn_tied`: `kill_on_drop` ends them when GAZE closes normally, and on Windows they also join one job object of GAZE's (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, `load::tie`), so Windows ends them, and any program they started (go2rtc's own ffmpeg), when GAZE ends any other way (a crash, Task Manager, the watchdog's restart). Inside that job each program has one of its own, closed when the program itself has ended (`load::job::end_with`), so what it had started ends with it too: the `ffmpeg.exe` of Chocolatey and Scoop only starts the real one, which otherwise stayed connected to the camera. Before, an old recorder kept writing the same clock-aligned files beside the new one after a restart. What must outlive GAZE is started with plain `spawn`: the watchdog, the restart helper (`--restart-service`), GAZE starting itself again (`launch.rs`, `main.rs`), the uninstaller, Explorer and the browser. Programs GAZE waits for (`output()`: probes, finishing a file under a temporary name) aren't tied: they end on their own. A program that can't join runs on as before, with one warning in the log; the test `load::tied_tests` ends a stand-in GAZE by force on Windows and checks its programs end too.

## Camera → disk and browser

```
camera ─RTSP─▶ relay (src/relay.rs): ONE connection per stream, bounded queue per consumer
                 ├─▶ recorder.rs      -c:v copy → MP4 segments  ─▶ storage.rs / finalize.rs / mp4fix.rs
                 ├─▶ buffer.rs        pre-event HD segments (event modes)
                 ├─▶ timeline copy    sub-stream copy for fast scrubbing
                 ├─▶ detect.rs        sub-stream decode → motion → ai.rs (YOLOX via infer.rs) → events.rs
                 │        │                                   └▶ identify.rs (faces/plates after an alert), clip.rs (CLIP index)
                 │        └▶ live.rs   JPEG frames → web page grid (one WebSocket)
                 └─▶ livemux.rs       fragmented MP4 over WebSocket → MSE (one shared repackager per stream)
recordings ─▶ hls.rs (playlists from MP4 files) / vstore.rs (block reader for slow disks and NAS) ─▶ browser
```

Everything that looks into a recording or a piece of live video reads its boxes with `mp4.rs` (repair, playlists, live video, finished files, picture height); everything that reads a camera's XML answers (ONVIF, network search) or Windows' own log uses `xml.rs`.

Every consumer that **decodes** the relay into pictures (detection, live grid, snapshots, `grab_rgb*`) drops damaged frames and gives each frame out as soon as it is decoded (`low_delay`: no frame threads holding pictures back, so AI boxes match the moment shown) (`Relay::decode_input_args`, `relay::DISCARD_DAMAGED`); consumers that copy (recorder, livemux, RTMP) never use it. Live pictures (live view as stills, the preview of a camera being added) are encoded by one thread (`ffmpeg::LIVE_JPEG`: several hold pictures back), and no video is read with ffmpeg's `nobuffer`, which throws away its start, the keyframe too. An angle the camera writes into its video itself (H.264 display orientation) is left alone, as browsers do (`ffmpeg::NO_AUTOROTATE`; from recordings `ffmpeg::angle_args`, which asks the file with `hls::turned`): only "Rotate picture" turns pictures. **Any new ffmpeg that decodes camera video needs this too**, and one that encodes it `ffmpeg::NO_ANGLE` first in its filters.

**Recordings playback** (`static/app.js`, `tlHls`): every camera plays its recordings as one HLS stream of byte ranges (`hls.rs`, `/api/hls/<camera>/<stream>.m3u8`), loading only about 20 s ahead, and nothing once paused with the picture shown. Recordings are **never** played as whole files in place of the stream: a fragmented MP4 played as a file has no index the browser can use, so finding a moment meant reading the file through (hundreds of MB per click). Files are only for HD alert clips, converted playback, browsers without Media Source Extensions, files the server can't index, and a minute after the stream failed three times; then with `preload="metadata"`. A moment the playlist doesn't cover shows "no footage". Recording ends on the timeline come from `library::true_ends`: no later than the next file of the same stream, nor than the length in the file's index (the listing's end is the file's modified time, which a copy can get wrong). Stream choice *Automatic* (default, per device): HD for one camera on screen or enlarged, the sub-stream for several; cameras hidden behind an enlarged one load nothing. **Video decoders** (shared by every tab of the browser) are held only by the player on screen: `showHls` empties the file players, `freeSurface` / `freeTimelinePlayers` empty a camera's players for Live on Recordings, cameras hidden behind an enlarged one, and 15 s after Recordings is out of sight (`tlAway`); `tlSync` loads them again.

Recording never reads `ai`, `detect` or `infer` (checked). AI failure degrades
alerts only.

**When a camera drops out** (`Relay::run`, `Recorder::camera_sends`): a connection that had worked for 10 s (`WORKED`) is made again after 2 s. While the camera can't be reached, each try waits twice as long as the one before, up to 15 s in the first 10 minutes and a minute after that (5 minutes after a refused login). A connected camera that sends no video for 20 s counts as gone, whatever its kind of address and whether or not its sound goes on (`SILENT`; 45 s for a connection's first video). The recorder subscribes before the camera is there and hands its ffmpeg the connection's very first bytes, so nothing of a new connection is lost; a file that was cut short is repaired during the wait (`mp4fix::repair_recent`). `recording_tests.rs` really records a stand-in camera that is steady, drops out, falls silent, changes its format, or whose sound comes late or stops, and checks how much there is of it and that every file can be played (`GAZE_TEST_RECORDING` names the ffmpeg; the Quality checks run it on Windows).

**What kind of video it is** is learned anew with every connection, before anybody gets the first of it (`Relay::it_sends`): the camera's own settings may have been changed since the last one, and live view and recordings are marked with it (`hvc1` for H.265; ffmpeg makes no live video with the wrong mark, and Apple's devices play no recording without it). GAZE takes H.264, H.265 and the MPEG-4 of old cameras (`cant_take`). There is no place for MJPEG, VP9 or AV1 in MPEG-TS, which is what a connection hands on: such a camera counts as offline at once, with the format and what to do about it as the reason. How large a picture in MPEG-4 is often stands only in the stream's description, which MPEG-TS has no place for either, so ffmpeg puts that into the video (`dump_extra`): the first connection ends as soon as it is known to be MPEG-4, and the next does so. No browser plays it: live view shows still pictures, and recordings are converted while they play.

**A camera's sound never holds up its video.** ffmpeg hands nothing on before it has the first of every stream that a camera announces, and whoever plays or records video waits for the sound that belongs to it. So:

* *Sound that is announced but doesn't come, or that ffmpeg can't read* (`relay.rs`, `SoundPlan`). After 10 s without any (`SOUND_COMES`) the connection is made again for the video alone, while that ffmpeg listens for the sound; as soon as three seconds of it have come, it is taken along. Sound in a format ffmpeg doesn't know is left out at once, and tried again after 10 minutes (each time twice as long, up to a day), or as soon as the camera announces another format. `Relay::no_sound` has the reason, for the log, the speaker button and **Test connection**.
* *Sound that stops while the video goes on* (`silence.rs`). After 5 s of video without any, packets of silence are put in its place in what the connection hands on. Sound that comes back goes on where it belongs, also if its clock stood still meanwhile. The log says so after 30 s.
* *Sound that comes before the first picture* is left out (`TsParser::skip_to_video`): a recording that begins with it shows everything too late.

**A recording's header** is written with its first piece (`recorder.rs`, `delay_moov`), as ffmpeg only knows then how the sound is encoded. Until 1.0.55 the first file after each start lacked that, and browsers refused it.

**Test connection** (`web/cameras.rs`, `probe`) uses the connection GAZE has to a camera, if it was made the same way (address, TCP or UDP), and ends as soon as that comes to something (`Relay::outcome`). If GAZE's connection has failed, the camera is asked afresh, and if it works now, GAZE's own next try is made at once (`Relay::try_again`).

**What else must not stop recording:**

* *Another GAZE.* One runs per data folder: it holds `nvr-data/gaze.lock` until it has ended (`launch::only_one`). A second one started by hand opens the page of the first and ends.
* *The web port.* If another program has the plain port, the page answers this computer on a free port, the https port is as always, and the plain one is taken as soon as it is free (`launch::page_port`; `address.json` in the data folder says where the page is, for the tray icon and the shortcut). The https port is tried again too (`tls.rs`).
* *Sleep.* While a camera is set to record and the computer is plugged in, Windows is asked not to sleep (`awake.rs`, a power request; `storage.keep_awake`, on).
* *A fault in GAZE.* A panic is written to the log with its place (`logs::catch_crashes`), and what it hit starts again after 2 s, later each time while it keeps happening (`sync::keep_running`): each camera's connection, recorder, buffer and detection (`manager::kept`), and every background job (`main.rs`, `job`).
* *A full drive.* A recording that ends because its drive is full asks for the clean-up at once (`storage::ROOM_NEEDED`, `Manager::housekeeping`; otherwise it runs every 5 minutes) and tries again after 2 s. If the clean-up can't make enough room, the log says what GAZE has there and why it may not delete more (`storage::short_of_room`).
* *A drive that gives no answer* (asleep, failing, its network down). Its ffmpeg can't even be ended then. The recorder says so, waits for the drive instead of starting one ffmpeg after the other, and goes on when it answers (`recorder.rs`).
* *Closing* (Quit, a restart, an update, the service being stopped, Windows shutting down: `tray.rs`, `WM_ENDSESSION`). The recordings are finished first (`Manager::shutdown`, 8 s at most) and the lists saved; what is still busy and can't be interrupted then gets 2 s (`run_until_closed`). After 10 s GAZE ends whatever happens.

## The log (`logs.rs`): failures on computers nobody can look at

GAZE runs on hardware, cameras and networks it was never tried on. So whatever fails is written down with everything that helps to understand it from afar.

* **Lines and details.** `error!`, `warn!`, `info!` and `debug!` (the *detail* level: what is only of interest once something is wrong). A line carries more than itself with a `detail` field: `warn!(detail = text, "[Garage] main stream: …")`. Warnings and errors also get how busy the computer was (`load::now`). A line that keeps coming is written three times, then once in ten minutes with how often it came. For what is asked again and again: `logs::changed`.
* **Where.** `nvr-data/nvr.log` and `.1` … `.5`, 10 MB each (`logfile.rs`: a thread of its own, so a drive that has stopped answering holds nobody up; what can't be written waits in memory, 1 MB at most, and follows). In memory the last 10,000 lines, and apart from them as many details. The end of the file is read back at the start.
* **No secrets** (`hide.rs`). Every password, token, stream key and webhook address of the settings is known there and replaced wherever it turns up, and so is what looks like one.
* **Other programs** (`ran.rs`). Every ffmpeg, go2rtc, piper … is started through it. If one doesn't start or ends badly, the log has its whole command, how long it ran, what it said (its first 12 and last 30 lines) and what its code means (`0xC0000135`: a DLL is missing).
* **What Windows says** (`oswhy.rs`). Its error numbers are explained in GAZE's own words, whatever language the computer speaks (`explained`, for every line and every answer to the page). For a file GAZE also looks at what is there (`oswhy::file`, `failed`): is the drive or the folder missing, is it full, is it marked as read-only, which program has the file open. When a recording breaks off and the camera isn't the reason, its folder is looked at the same way (`oswhy::place`, 3 s at most), and all goes into one warning.
* **What can't be saved** (`sync.rs` `write_atomic`, `write`, `append`). Whatever the caller does with the failure, the log has one warning when it begins and one line when it is over.
* **Cameras** (`relay.rs`, `whynot.rs`). Each connection leaves an account: how long until the first picture, how much came, what ffmpeg said. After the third failure in a row GAZE looks for the reason itself (`whynot::look`: is the camera there, is the port open, what does it answer, does it want a sign-in ffmpeg doesn't know, TCP or UDP) and says it in plain words in the log, on the page and in the warning that the camera is offline. What a camera answers that GAZE can't use is kept word for word at the detail level: ONVIF (`onvif::unusual`), the search in the network (`discover.rs`), and each address that was tried (`camcheck.rs`). For a camera of another GAZE it asks that one for the video itself and passes on what it says (`remote::no_video`).
* **Who can't keep up** (`relay::Consumer`, `relay::feed`). Whoever takes a camera's video has a queue of 1024 pieces (half a minute to a minute and a half). When it is full the relay lets go of it, not of the camera, and what fed its ffmpeg says so (`relay::TOO_SLOW`, with how far behind it was in the details; `oswhy::speed` measures the drive for a recording). Two kinds: `feed_all` for what is kept (a recording gets all that waits for it), `feed` for what is live (it starts again with what comes now). Before a program is started that needs the video, `Relay::video` waits until there is some, so an offline camera isn't taken for a fault of each of them.
* **The computer** (`computer.rs`). At every start: Windows, processor, graphics cards with their drivers, drives, networks, antivirus, power, and every setting that isn't the usual one. Later each change of a setting, old and new.
  What looks only (this, a settings file being checked, a backup) must never change anything on the drives: `Config::migrate` changes settings and nothing else; folders get their names in `Config::name_folders`, at the start alone.
* **How GAZE ended** (`crash.rs`). `running.json` is made at the start, touched every minute and removed when GAZE closes. If it is still there at the next start, GAZE says so, and whether the computer had started again since. A crash writes `crash.txt` in its last moment: what happened, in which DLL, and the calls that led there. A fault in GAZE's own code (a panic) goes into the log with its calls.
* **Does all go on?** (`pulse.rs`). Every 5 s a thread of its own looks whether GAZE's jobs get their turn and whether the clock goes on as before. The log then has: GAZE hung, the computer slept or stood still, its clock was put right. Every quarter of an hour it notes how the computer is doing (detail level).
* **The page** (`pageFault` in `app.js`). A fault of the script, live video or a recording that the browser can't play, a microphone that isn't given: the page sends them along with its playback report (`POST /api/playback-report`), at most 40 an hour per account. `index.html` keeps what goes wrong before `app.js` runs, and says so on the page if it never does (a browser that is too old).
* **Requests** (`web/faults.rs` `note_failure`). An answer of 500 and above is a warning with its reason (`Reason`, set by `err()`) and how long it took, a refused one (400 …) a detail; of the same kind at most one every 10 s. Slow answers that worked are noted by `slow_requests`: a warning for what GAZE reads itself (a drive may be busy), a detail for what asks a camera, another GAZE or the internet, or is work somebody started (`takes_its_time`).
* **Windows' own log** (`winlog.rs`, with `wevtutil`). At the start and every ten minutes, what bears on recording: power cut or blue screen, a graphics driver that was started again, a drive with errors, an antivirus that stopped GAZE, a program that crashed, the network card.

**To read it:** Settings → Logs opens a line with its details and what happened around it (`GET /api/logs?around=…&seconds=60`, all levels). **Download report** (`report.rs`, `GET /api/logs/report`, administrators only) puts the log, the computer, the settings, the cameras' state, the drives and Windows' own log into one ZIP; every line goes through `hide.rs` once more. [LOGS.md](LOGS.md) says what the lines mean, how an address in a crash becomes a line of the code, and what to keep to when adding a line.

**A camera that went away is not a fault of what was fed with its video.** Detection, live view and recording ask `Relay::dropped` before they blame the graphics card or warn, and wait with `Relay::video` until there is video again instead of starting ffmpeg over and over.

## Adding a camera (`camera-brands.json`, `camcheck.rs`, `address.rs`, `rtsp.rs`)

**The table.** `static/camera-brands.json` (read by the camera window only) has every brand and type GAZE knows: its stream addresses (a main stream with its sub-stream; the first pair is the usual one, the others are named under *Model or type*), the control port (`onvif`: 80 if left out, 0 if it has none), `udp`, the speaker address (`talk`, or `tapo`), the words such a camera says about itself on the network (`words`), the ids the entry had before (`was`) and the entry it is otherwise the same as (`as`). Its `about` line explains the placeholders. A new brand is a new line; `camcheck::tests::every_brand_can_be_filled_in` checks them all, and `tools/e2e/camera-brands.js` chooses each of them in the window. Where the addresses come from: `CAMERA-SOURCES.md`.

**What choosing a brand sets** (`setupBrand` in `app.js`): the streams, the control port, TCP or UDP and the speaker address. Boxes changed by hand (`camHand`) stay, and in a camera set up before only what was still as usual for its former brand changes. The settings file keeps the addresses themselves and the brand's id as a label, so a change to the table never touches a camera that is set up.

**Asking the camera.** Both ways change nothing on the camera, save nothing and stop at a refused login, before the camera locks the account:

* `POST /api/camera-check` (`camcheck::check`, *Test connection*): the port ONVIF answers on (the one typed, the one it announces, the usual ones), make and model, its own stream addresses, whether it pans, tilts and zooms, and whether it has a speaker GAZE can talk through. Of an address the camera gives, only the path is used, at the host and with the login typed (`own_address`).
* The same with `look` (`camcheck::signs`, as soon as a new camera's address is typed): only what the camera shows without a login: its ONVIF announcement, the `Server`, realm, title and first redirect of its web page, the `Server` and realm of its video server. `signs` in the table says how each brand's begin; `guessBrand` in the page weighs them (a maker's name counts most, then a sign, then a name in a title, then the words for its models). *Test connection* and *Detect camera* get them too when the camera names no maker GAZE knows.
* `POST /api/camera-find` (`camcheck::find`, *Detect camera* once the camera itself didn't help): tries the addresses the page sends, likeliest first, over one RTSP connection and at the ports that answer in RTSP, until the camera has one. First it asks for an address no camera has, as some answer to anything.

**Time online** (`camup.rs`). While MQTT is on, each camera is asked over ONVIF when it last started (the event `Monitoring/OperatingTime/LastReboot`, which has a state, so a short subscription brings it), at start, hourly and after it was away; `onvif_events.rs` passes it on where it listens anyway. Corrected by how far the camera's clock is off; unknown when it doesn't say.

**Clocks** (`camclock.rs`). For cameras with `set_clock`, one job looks at each address (host and ONVIF port: a recorder once, however many of its cameras are used) at start, hourly, a minute after it is back and after a daylight saving change; failures are tried again after ten minutes and logged once. `Onvif::clock` reads how far it is off and how far the time it shows is from UTC; `Onvif::set_clock` sets it (always *Manual*: a time server that gave the wrong time would put it back). The camera's time zone is only replaced when the time it shows is wrong, by the offset of now (`posix`), and given back if it doesn't take it. `status` is shown in the camera window.

**Recorders, and cameras with several lenses.** The channel is part of the stream's address. Where more than one can move, pan / tilt / zoom asks the device which of its profiles shows that stream and moves that one (`Onvif::moving_profile`, `address::same_stream`); if none has the same address, the channel's number is read from it with the table (`camcheck::channel`).

## AI placement (`infer.rs`)

ONNX Runtime runs every model: on the graphics card with DirectML (any DirectX 12 card), or on the processor (`ai.device`: `gpu` or `cpu`; `Place`). Both come from NuGet, pinned by version and SHA-256, into `nvr-data/runtime/` (`prepare`: ONNX Runtime, 12 MB; `prepare_gpu`: DirectML, 200 MB, only when the graphics card is wanted). A model the graphics card can't run runs on the processor. The built-in engine (tract) is the spare: it runs models until ONNX Runtime is there, or if it can't be used, with the same answers in about three times the processor time (measured: yolox_s 757 ms against 223 on one thread). Each model keeps where models ran best when it was loaded (`Net.wanted`); once that place changes (`Net::misplaced`: the graphics card became ready or was reset, or the setting changed) it loads again, the object detector from `infer::run`, the others at their next use. Right after the start, models wait a moment for the engine (`settled`; never for a download), so that each loads once. On the processor a look uses a quarter of the threads (1–4), which sleep between looks. ONNX Runtime's telemetry is off. Recording never depends on any of this. Tests: `every_engine_gives_the_same_answers` (`NVR_TEST_MODELS`, `GAZE_TEST_DIRECTML`; `GAZE_ORT_DYLIB` names the library where GAZE can't download one).

## Choosing models (`models.rs`)

`GET /api/ai/models?kind=detect|picture` lists GAZE's own models (YOLOX; the CLIP models it was tested with, the recommended one marked), the ones Hugging Face lists in a layout GAZE runs (YOLOv10 end-to-end from onnx-community; CLIP in the transformers.js layout), asked at most once a day and kept in `models/hub/list-<kind>.json` so the lists work offline, and the ones you added (`ai.added_models`, saved with the usual settings route). A detection model from the web (`hf:` / `url:`) is downloaded to `models/hub/<owner>__<name>/` (`ai::fetch_hub`) and run by `Yolox::load_custom`, its size and class names from what you gave, else its `preprocessor_config.json` / `config.json`; `decode_custom` reads YOLOv8/11, YOLOX and end-to-end [boxes, 6] answers. Picture models other than the recommended one go to `models/hub/<owner>__<name>/` (`clip::files_of`). An alert's `Meaning.model` and a learned-state `Example.m` say which picture model made their numbers ("" = the recommended one): description search reads alerts again with a new model, newest first, and skips numbers of another model meanwhile; learned states make their examples again from their pictures (`StateStore::renew_examples`) and leave out any whose picture is gone.

## Learned states (`states.rs`)

The page hears of a changed answer through the status it gets every second (`states_v`, `StateStore::changes`) and asks `/api/states` at once; a change is stored before its notification is sent (in the background). A state ("garage door": open / closed) is a camera, an optional area, and labelled examples, each stored as CLIP numbers (`Clip::region`, the picture squeezed to a square so nothing is cut off). A background loop (idle until a state has two labels with examples) takes the detector's latest frame (or a fresh grab; `picture`: the main stream's full-quality picture, one per camera per round, when the area would be under 224 px in the analysis picture, `wants_hd`), crops the area (`piece`: the `region` box, the unpainted cells of `mask` greyed) and scores it against each label (`classify`, see below); a change needs two agreeing looks (`Debounce`), the second taken on the next 2-s round rather than after the interval. `StateStore::check_now` (page `POST /api/states/{id}/check`, MQTT `…/check`) wakes the loop and lets a clear answer count at once. The result goes to the page, MQTT (`<prefix>/<camera>/state/<name>`, `…/attributes`; Home Assistant enum sensor and check button, re-announced when the states change) and the channels chosen for it in `notify.states` (`states::channels_for`: phone and email through `notify::send_some`, Windows through `desktop::tell`; a state not listed falls back to its own `notify` switch, phone + email). The page sets them in Settings → Notifications → Learned states. Recording, detection and alerts never read it. Every timeline (Recordings across and down, and the camera view's) gets each camera's changes in its window (`library::state_marks`, `CameraTimeline.states`, always sent whole, not cut by `since`) and draws them as ◆ marks (`stateMarks`, colours `ST_COLOURS` by label position; down the side, a line across the lane under the alert bars); a click plays from `stateLead` before the change (the state's interval plus 5 s, at most a minute); a recording opened from a state's history remembers the settings page (`rec.backPage`) for the Back button.

History: when the loop confirms a new state it appends a `Change` (time, from, to, a 240-px picture of the area) to `states/<id>/history.jsonl` (`StateStore::record_change`, which drops changes older than `HISTORY_DAYS` = 90 and their pictures; `StateStore::tidy_history`, hourly from `Manager::tidy_others`, also drops those older than the camera's footage, see *Storage tiers*). After a restart the last logged state stands until a look says otherwise (`StateStore::carry_on_from_history`, so a restart at night, when the picture is too dark to be sure, leaves no gap), and a first answer that agrees adds no line. `GET /api/states/{id}/history?days=` (the changes in the span plus the one before it) and `…/history/{pic}` check the camera like the other state routes. The page (`stHistory` → `histDraw`, shared with parcels) draws a bar of the span (24 h / 7 / 30 days) coloured per state, the time in each, and the changes with a link to the recording just before each. Not in the setup export.

`classify` scores a label by its closest example, averaged with up to two more of its examples that are within `NEAR` (0.03) of that one: a label taught in several kinds of light (day, night, infrared) is scored by the examples of the light it is in now, not averaged with the others; the best label must reach `MIN_SCORE` and lead by `MIN_MARGIN`. Every example with the current model's numbers is used (at most `MAX_EXAMPLES`, 20, per label; ones made by another model are made again first, `renew_examples`).

Each example keeps its cut picture and, since the painted areas, the camera's whole picture (`<t>.full.jpg`, at most 1920 px). Changing the area (`StateStore::update`) cuts every example again (`cut`): from the whole picture, or, for older examples, from the old cut when the new area lies inside the old one; new pictures are written first, the numbers are marked `RECUT` to be made again by `renew_examples`, and only then are old files removed. `recut_preview` tells the page beforehand how many can't be kept. The page (`wantLive` / `liveCheck` in `app.js`) shows the live picture before an example or a Parcels "empty" picture is saved; each state's card shows its camera live with the area outlined (`liveWhileShown`: streamed only while on screen; `stAreaOverlay`). An example can also come from the footage: `POST /api/states/{id}/examples` with `at` takes the recording's picture at that moment (`states::picture_at`: the camera's recordings, deep storage included, then the timeline's sub-stream copy; `identify::grab`), sent by the Learned states page's **＋ From recordings** pop-up (`stFromRecordings`; the only place, since Recordings' ◆ State example was removed). The pop-up shows the moment as a JPEG made by ffmpeg in one go (`GET /api/states/{id}/picture?at=&quick=`, `states::picture_jpeg_at`, `identify::grab_jpeg`, through `state_for`): with `quick` from the sub-stream copy first while moving, then in full quality once it stays put; it keeps the pictures it has fetched and fetches the step buttons' moments ahead. A change of what a state was taught (`teaching`: area, labels, examples) makes its next clear answer a quiet new start: not logged or told.

**Live video for other programs** (`share.rs`, always on since 1.0.74; settings: the port, and whether other programs may watch; Home Assistant's fast video): camera → relay → `/live/{id}/stream.ts` (answers this computer only) → a go2rtc of its own (`go2rtc::Job`: the same supervisor as the streaming engine's, another process, ports 18555 and 11985 on this computer) → the RTSP port that GAZE itself opens (8554). No further connection to the camera, recording doesn't notice it, and nothing is converted, but for a camera whose picture GAZE changes (turned, privacy areas, lens: `CameraConfig::changes_picture`): `share::as_shown` converts that one, on the graphics card if it can, while someone watches. For phones' notifications the integration fetches `/media/{id}/alert/{event}` (`notify::phone_clip`: an alert's video, 30 s and 6 MB at most, H.264; 425 until it is ready). Each address holds the camera's key (`share::key`, made from the overview's), and the port lets in only the computer where Home Assistant is signed in to GAZE with its token (`share::may_watch`), unless `share.anyone` is ticked. `tools/e2e/streams.js` plays them.

Home Assistant (`home.rs`: what it gets and may ask for, once, for two ways out; topics in its header). The GAZE integration (its own repository, `impulsenz/gaze-home-assistant`) opens a web socket to GAZE (`GET /api/home/ws`, `home::link`): GAZE says all it has (`entities`: kind, camera, `key`, and the config as in MQTT discovery, but with places in the JSON instead of templates, `plain`), then each value as it changes, and takes commands on the same `…/set` topics (`obey`). `mqtt.rs` is only the broker: the same over MQTT, for other home automation, off until it is set up. `home::on` = either of them is there, which is when the readings below are made. Notifications: `notify::send_to` hands each phone message to `home::tell`; it goes out as `notice` with its picture where the integration has phones chosen, and to `<prefix>/notify` with `mqtt.notify`. API tokens: made by administrators only; one *For Home Assistant* (`ApiToken::home`) opens only `access::HOME`, whatever its account may.

What it gets: an object's sensor is on while `DetectStatus::in_view` has it or it was seen in the last 10 s, motion for 5 s after the last movement (30 s for a camera that only reports by itself); not for as long as the alert is kept open (`kept_open`). `inview.rs` keeps what is in the picture and how many, moving or not, from every AI look; with nothing moving and Home Assistant or a broker connected the detector takes a quiet look (`Look::Quiet`) every 10–60 s, which changes no alert, box or badge. Each analysed picture goes out about once a second (`mqtt.live`), dropped when the broker is slow. With `mqtt.notify` everything `notify::send_to` sends to the phone also goes to `<prefix>/notify`, after the alert's picture; the automation that hands it to the Home Assistant app is made by the page (`haAutomation` in `app.js`) and finds the picture by its `gaze` attribute. A camera with two-way audio also has **Say** (a text) and **Say a sentence** (a select with `tts.phrases`) there, both publishing to `<camera>/say`: `home.rs` hands it to `siren::say`, which keeps the order; at most 5 wait per camera, and a retained text is never said. `say/state` and `say/phrase` hold it while it is said and are empty again afterwards, so the same can be chosen again; `say/attributes` says how it went. `<camera>/ptz/set` moves a camera (`ptz_auto::parse` / `ask`; the page's moves go through the same functions): a step stops by itself unless another move took over, the camera's own movement isn't counted as motion, and roaming and following keep off for two minutes, as after the page. `ptz_auto::known` holds each camera's presets, asked every ten minutes while something is connected. `<camera>/stats` (`camstats.rs`) is what `stats::count` counts for one camera, today and over 7 days, once a minute; `<prefix>/system` is a 30-second average of `sysmon`, the drives as last known (`web::all_disks`) and `smart::overview`.

What a camera does in a mode (`CameraConfig::mode_use`: mode → `norecord` or `private`) is applied when it starts (`CameraRuntime::start`): `norecord` starts no recorder; `private` also ends its connections before they begin, so no page, link, broadcast, MQTT picture or other GAZE server can get at it, whatever asks. `rt.cfg.record_mode` stays what the user chose (what was recorded before is found by it); `rt.mode_use` says what it does now. `Manager::privacy_watch` starts a camera again when the mode (or the setting) makes a difference to it: at once when somebody switches, within 5 s at night. A camera can also be switched to private by hand (`Manager::set_private`: MQTT `<camera>/private/set`, `POST /api/cameras/{id}/private` for operators): kept in `Config::private` (camera id → who, when), outside `CameraConfig` so that no open form puts it back, and it goes before the mode (`Config::use_now`).

Number plates now (`inplate.rs`): while a vehicle is in view of a camera that reads plates, and Home Assistant or a broker is connected (with `mqtt.plates`) or someone watches its AI boxes, the main stream is looked at twice a second while vehicles move, every 5 s to every minute once they are parked; at most four cameras at once. The plates are boxes on Live (`live_boxes`) and `<camera>/plate` over MQTT. Alerts read their plates as before (`recog.rs`).

Who is there now (`inface.rs`): the same job and the same pictures as the number plates, for cameras that look for people, with `ai.faces`, Home Assistant or a broker connected and `mqtt.faces`. Twice a second for up to 20 s when somebody comes or until everyone is known, then every 5 s to every minute. A face is kept as a person until nobody is there (or 2 minutes unseen), and is unknown only after three clear looks that match nobody. Goes to `<camera>/who` and `<camera>/unknown`; nothing is saved, and alerts name their faces afterwards as before (`identify.rs`).

Home Assistant events (`mqtt.events`: a name and cameras): a message on `<prefix>/event/set` with the name goes to those cameras' detectors as `Detector::external("event", …)`, which makes an alert (or adds to the one going on) with the note `events::TOLD_EVENT` + name. It needs a detector with video: otherwise nothing is made and the log says so. Commands the broker had kept (retained) are never carried out, here or on the other `…/set` topics that do something (`home::DOES`).

Network traffic (`sysmon.rs`, Windows): the adapters' own counters (`win_adapters`, `moved`), but never less than what GAZE itself had with cameras (`RECEIVED`, counted in `relay.rs`), viewers over https (`SERVED`, `tls.rs`) and backups (`cloud::SENT`): some virtual machines' adapters don't count. The log then lists the adapters once.

Who is home (`presence.rs`): every 30 s, when `modes.presence.devices` lists phones, it tries a TCP connection to each (port 62078; an answer or a refusal both mean the phone is there). Someone seen within `away_minutes` = home. MQTT `<prefix>/presence/set` and `POST /api/presence` report the same way. Each source switches only when its answer changes (`presence::report` → `Manager::set_mode`): Away → Home on arrival, Home or Night → Away on leaving. It only changes the mode: recording never depends on it.

Loudness: `tts.rs` `LOUD` (ffmpeg filters) and `siren::tone` bring the sound near the top of what it can carry; `siren::full_volume` sets the camera's speaker to its loudest over ONVIF (`speaker_to_full`, at most hourly, never held up by it for long).

Saying something (`siren::say`) needs the speech (`tts::speak`; the ready phrases and the siren's warnings are made ahead by `siren::prepare`) and the camera's speaker (`talk::Talk::open`). The page's *Say…* box asks `POST /api/cameras/{id}/say/ready` every 10 s while it is open: `talk::warm` connects and keeps the speaker, `open` takes it over and `keep` hands it back; it is let go when the box closes or 20 s after the last ask, so that others can talk. Answering a person (`siren::respond`, its own loop every 2 s): in the current mode, a camera the mode includes, with two-way audio and not snoozed, where a person comes into view (in a new alert or one going on) says the first siren warning (`siren::say`) or sounds the siren (`siren::sound`), at most every 3 minutes; the Live view's Say and Siren buttons use the same two functions. It only reads alerts: recording never depends on it.

Sharing an alert by email (`POST /api/share/email`, not for viewers): the page sends the picture it made and the video (at most `SHARE_VIDEO_MAX`, 18 MB) and GAZE sends them through `mail::send_to` with the notification email account. A bigger video goes first to `POST /api/share/cloud` → `cloud::share_file`, which puts it in the backup destination's `GAZE shared` folder (rclone: `copyto` then `rclone link`; a folder: copied; FTP: refused) and the email carries the link. Neither touches recording.

Live AI boxes and following (Live page, **AI boxes** button): `GET /api/live/boxes?cameras=` (`web::live_boxes`, cameras limited to what the account may see) returns `Detector::live_boxes`: the boxes of the last AI look if under 2.5 s old, each followed from look to look by the camera's `boxes::Tracker` (a number per thing, kept while it moves: same kind, best overlap with where the thing was heading, else the nearest; a speed measured over about the last second; a thing one look misses keeps its box for `SHOW_MS`), with the moment of its picture (`t`, carried with the frame through the AI channel as `shot_ms`) and `age` (how old that picture is when sent). It also marks the camera watched for `FOLLOW_SECS`. The page (`liveBoxesTick` / `drawLiveBoxes` / `paintBoxes`) asks 4 times a second, keeps one element per number (so two of a kind never swap boxes; a new one appears in place), and moves each box on by its speed × (age + time since the answer + the 0.25 s glide − the picture's own delay, `liveDelay`: about 0.15 s for pictures, 0.25 s plus what the smooth video has buffered), at most 1.5 s ahead. The box layer (`boxLayer`) sits over the picture as its object-fit shows it and takes the picture's digital zoom (`.surface.dz > .live-boxes`, its transform origin at the picture's corner). In the detection loop, while something watched for was seen in the last `FOLLOW_SECS` or the camera is watched, the AI looks as often as it can (the smaller of `ai_interval` and one analysed frame; `load::ai_slowdown` still applies); watched with nothing moving, it still looks (at most once a second with nobody seen) for the boxes only: `handle_ai(…, boxes_only)` updates `seen_now` and the followed boxes and returns before anything touches the alert, floor plan or heat map.

AI boxes on recorded video (`boxes.rs`; Recordings → **▢ AI boxes**, remembered per browser as `rec-boxes`): every look's followed boxes are also logged (`boxes::log`, at most 5 looks a second while the same things are in view, an empty look where the boxes end) to `nvr-data/boxes/<camera>/<UTC day>/<UTC hour>.jsonl`, one line per look `[ms, [[number, kind, score, x, y, w, h], …]]` in thousandths, written every 5 s by `boxes::run` (lines wait in `WAITING`, which `read` also serves; a line cut short is skipped). Every hour the days before each camera's oldest recording or alert (`EventStore::oldest_start`) are deleted, a camera without footage keeps a day, and **Delete all footage** removes the folder. `GET /api/cameras/{id}/boxes?from=&to=` (`web::camera_boxes`, the camera checked by the camera-in-path rule, at most a quarter of an hour; a camera from another server is asked there) returns the looks. The page (`recBoxesFrame`) works out, every frame, the moment of the picture each camera shows (`shownAt`: the file's start plus the video's time, or the stream's fragment map) and draws `boxesAt` that moment: a thing found before and after it (at most 1.5 s apart) where it was in between, one found only before for 0.4 s. The same frame loop draws an opened alert's video (`recPlayer`: an **▢ AI boxes** button in its player bar, the same `rec-boxes` setting) and the camera view's recorded playback (`focusPlayer`, while that view's own **AI boxes** switch, `live-boxes`, is on; its live boxes stop while it plays a recording, `liveBoxSurfaces`). Their moment is `playerShownAt`: the file's start plus the video's time, none while the drag preview or a time-lapse picture covers the video. Looks are kept per place and camera (`recBoxCache`). Exported clips have no boxes. Recording, detection and alerts never read the log.

Live streaming (`rtmp.rs`): passed through when the camera sends H.264 and has no privacy areas; otherwise converted, on the graphics card of Settings → Performance & tasks when `ffmpeg::gpu_encoder` finds it working (`stream_encoder`: constant 3 Mbit/s, keyframes every 2 s; decoded with `ffmpeg::decode_args` too), falling back to libx264 for that camera (`GPU_FAILED`) when the card's own error stops it within 30 s. The page keeps each service's key (`stream_saved`, `rtmpKeys` / `rtmpSaved`). Learned states on the live pictures: the on-screen display item `states` (`statesHtml`, `/api/states` every 10 s while Live is open).

Graphics card choice (`ffmpeg::auto_hardware`, at start when Settings → Performance & tasks → GPU acceleration is automatic): each Windows decoder this ffmpeg has (`Capabilities::hwaccels`, `candidates`: cuda, d3d11va, qsv, dxva2) decodes a test clip, and the one costing the processor least is kept if it saves at least 10%; then the first encoder that makes a test clip (nvenc, amf, qsv, mf) is kept. A saved decoder or encoder Windows doesn't have (from a settings file older than 1.0.54) is reset by `Config::migrate`. Recording copies the camera's video and never needs any of it.

The parcel watch (`parcel.rs`, since 1.0.26) runs beside the alerts on every analysed frame (`Detector::parcel_step`), not inside an alert: it keeps the spot's empty look (`Spot::base`, refreshed every 5 s while calm so light follows along), treats anything moving on the spot or a person / animal the AI saw there in the last 4 s (`spot_living`, set by every AI look) as a visit, waits until the spot has stayed the same for `package_left_seconds` (or `package_taken_seconds` once a parcel is there), then compares with the look before the visit. A lasting change goes to the picture model (`Clip::parcel_chance` on the spot with 20% of its surroundings, `Watched::context`; `parcel::ai_yes` / `ai_no`); a person who reached the spot makes a lukewarm answer count; not downloaded: the change alone decides. A parcel left is remembered (`Spot::present`, in the camera folder's `parcel-state.json`), so the next visit decides taken (back to the empty look, like a taught empty picture, or the model no longer sure) or still there. A change with no visit seen counts only when the model is sure (`unseen_change`), otherwise it becomes the new empty look. Teaching an empty picture resets the watch (`Detector::parcel_reset`). Decisions (`Detector::parcel_verdict`) are logged with their measurements (`detect::ParcelWhy`) in `parcel-history.jsonl`, and a change is added to the alert of the visit (before / after pictures as an `ItemChange`, the note, the `package` label); the page shows **Why?** (`pkgWhy`). Only a decision whose text starts "Parcel left" / "Parcel taken" / "Parcel left or taken" is told (`notify::parcel_wanted`).

Parcel notifications (`notify::parcels`, a loop of its own): a parcel decision (`detect::PackageDecision`, left / taken / unsure) is told once, with the spot's picture, to the channels in `notify.parcels` (Windows through `desktop::tell`), when `objects` holds "package"; it goes to cameras told about anything (`NotifyConfig::camera_told`), follows modes and snooze but not the "how often" gap, and the messages about alerts leave parcels out (`notify::wanted`).

Who is told what (`notify.per_camera`, the table on Settings → Notifications): per camera, the kinds for each channel (`ChannelKinds` phone / email / windows; "known" = the chosen known people and vehicles). `NotifyConfig::kinds_for(camera, Channel)` reads a camera's row, or for a camera without one (added since the page last saved) the older shared choice (`objects`, `cameras`, `desktop_own` / `desktop_kinds`), which `Config::migrate` also used to fill the table. The phone, email (a `notify::Notifier` each) and Windows (`desktop::run`) go through the alerts of the last 20 minutes (`EventStore::recent`) by themselves every few seconds, so one that is slow or down holds up neither of the others. `notify::wanted` finds what a channel is told about in an alert (a kind, a chosen known name, an unknown person) and since when that is in view, which can be minutes after movement or a car began the alert; `notify::next` decides: tell it, with a picture of that moment, tell it again because something else came, send the follow-up (names; by email the video, `alert_clip`), or wait. A warning (a crossed line, loitering, a person at night) goes at once; anything else that comes into view within "how often" (per camera and channel) isn't told later. What each was told is kept with the alert (`Event::notified`: four bits for the phone, four for email), so a restart tells nothing twice. Webhooks, the MQTT alert and the spoken answer look at when a thing came into view too, once per alert. The Test buttons under the table (and on the Parcels page and each learned state) post the unsaved form to `POST /api/notify/test-kind?kind=…` (`notify::test_kind`): a made-up notification of that kind, with the newest picture of it, to the ticked channels. Phone pictures are shrunk under 900 KB (`notify::phone_picture`) because the ntfy app only downloads attachments up to 1 MB by itself.

## Drive health (`smart.rs`)

Runs `smartctl --scan -j`, then `smartctl -a -j` per drive (the program is optional and external; nothing is linked). `parse` turns one drive's JSON into `Drive` (health `ok` / `warning` / `failing` / `unknown`); `run` rescans every 6 h and tells `notify::send` once per new problem. Shown in Settings → Network & system; `/api/smart` is admin only. Read-only: recording and storage never consult it.

Backup (Settings → Backup, `export_config` / `import_config` in `web/setup.rs`): a .zip of settings, users, people, learned data and, optionally, the **Evidence Locker** (`locker/cases.json` + `locker/<case>/<file>`, stored not compressed), inside a file locked with the password of the account that exports it (`.gaze`, `locked.rs`: Argon2id, ChaCha20-Poly1305 in pieces of 64 KB; its first 46 bytes tell whether a password is the right one, which the page asks `POST /api/config/import/check` before it sends the file). An import takes two passwords, the account's and the file's (`X-Gaze-Password`, `X-Gaze-File-Password`); the page asks for the second only when the first doesn't open the file. It is unlocked into `nvr-data/tmp/`, removed afterwards. The .zip and .toml files of older versions, without a lock, are still imported. With "Keep this NVR's login" the account that imports keeps its password, two-step sign-in, tokens and role (`Users::import`, `keep`). The export is written to `nvr-data/tmp/` and streamed (a locker can be many gigabytes); the import streams the upload to a file first. Importing adds cases that aren't here and never replaces or changes one that is (`cases::import_case`).

Recordings timeline (`drawTimeline`, `drawVTimeline`, `tlMerged`): merged by default (one lane of every camera's footage and alerts, along the bottom or down the side), or one lane per camera; the choice is `localStorage` `tl-merge`. The per-camera blue time-lapse strip exists only in the by-camera lanes.

Backup straight to Google Drive or OneDrive (`cloudlink.rs`, since 1.0.26; `cloud.service`): Connect uses the OAuth device flow (`cloudlink::connect` asks for a code, polls in the background, saves `cloud.token` / `account` through `Manager::edit_cloud`; the page polls `GET /api/cloud/connect`); access tokens are renewed from the sealed refresh token (`access`, a new refresh token from Microsoft is saved). Uploads are resumable sessions in 10 MB pieces (`in_pieces`: a break is asked about and gone on from; Google: folders `GAZE/<camera>/…` found or made once, a file of that name is replaced, size and MD5 checked; OneDrive: the app folder, size checked). `cloud::send`, `cloud::test` and `cloud::share_file` hand over to it when `service` is set. With `GAZE_TEST_CLOUD` a build for development asks a stand-in instead (`tools/e2e/backup.js`). Scopes: `drive.file` and `Files.ReadWrite.AppFolder` only. App IDs: built in (empty until registered, docs/CLOUD-CONNECT.md) or `cloud.google_app_id`…. Videos go as a copy their web players show at once (`cloudlink::WebCopy` → `ffmpeg::web_copy`, in `nvr-data/cloud-web/`, removed after the upload): H.264 picture, AAC sound, index at the front. Alert clips and shared videos are re-encoded when the camera records H.265 (graphics card encoder when set up, otherwise libx264 at low priority); 24/7 recordings only get the cheap parts (sound, index), so backing up everything never keeps the processor busy. The recording itself is never changed; if the copy fails the original is sent. Shares (`cloud::share_file`, the `GAZE shared` folder) are listed in `nvr-data/cloud-shared.json` (service + file ID, rclone path or folder path) and `cloud::sweep_shared` deletes them after `SHARE_HOURS` (24) — `cloudlink::delete` by ID; only listed files are deleted, a local one only inside the shared folder. An alert's Back up button (`POST /api/cameras/{id}/events/{eid}/backup` → `backup::start`) sends its video (its picture only if it has none) to `<camera>/<date>/` through the same `cloud::send` the background work uses and marks them in `.cloud-uploaded`.

Camera logs (`camlog.rs`): per camera, what the camera itself reported over ONVIF (`onvif_events.rs` writes each activation, notes unused topics at most every 10 minutes per topic, and connection changes) in `nvr-data/camlog/<camera id>.jsonl` (last 1,000). `GET /api/cameras/{id}/log` (admin only) merges them with that camera's lines of the system log (`logs.rs`, by camera name). The system log's kind comes from the tracing target: `event` (alerts), `access` (sign-ins and accounts, `web/accounts.rs`), `notify`/`webhook`/`health` (notifications sent, one line per channel from `notify::send_to`), anything else of GAZE's own is `system`; a field `alert = "<camera>~<id>"` links the line to its alert on the Logs page. Shown on Edit camera → Log. Package delivery (`detect.packages`, `detect.package_mask`, and how long the spot must stay quiet and changed: `package_left_seconds` / `package_taken_seconds`, `parcel.rs`) is set up under Settings → Parcels (`renderParcels` → `packageSection`).

Drive health (`smart.rs`): `POST /api/smart/install` (Windows) downloads smartmontools' own installer, runs it only if its SHA-256 matches `WIN_INSTALLER_SHA256`, installs it silently and rescans. The daily summary (`synopsis.rs`) decodes with the Hardware settings' decoder (`Decoder::open`, processor if the card can't read the file) and encodes with its GPU encoder (`encoder_works` tries it once), libx264 otherwise.

Alert words (`describe.rs`): `detect.rs` `save_thumb` writes `Event.seen` (kinds as the AI named them, colours — a person's top and trousers — day or night) for every alert; the page shows `meaning.text` when description search made one (it adds recognised names and plates), else `seen`. Description search (`clip.rs`, `describe.rs`): an alert's `Meaning` (version 2) holds the picture's CLIP vector, close-up vectors (each detected object, or both sides of the picture) and the words `describe.rs` wrote (objects, colours, night, recognised names, plates, camera). `clip::search` takes the best of the picture and the close-ups, then lets the question's plain facts (`describe::match_terms`) confirm or rule out. Live layouts (`fitSpots` in `app.js`): each layout's own spots, then full-width rows (`restRows`), then `growInto` for gaps.

## Statistics page (`stats.rs`)

**Statistics** (Insights → Statistics, `#stats`): `GET /api/stats?days=1..90[&cameras=a,b]` (`web::stats`) counts, each time it is asked, the alerts of the cameras the account may see (`visible`), or of those of them chosen on the page (`chosen_cameras`; the page's cameras menu is Alerts' own, `camsMenu`, kept in the browser as `stats-cams`), and the learned states on them (`stats::count`): per day and kind (the kind of an alert is its best label's group, as the page's `evCat`), per camera (and per day), per weekday and hour, the known people (once per alert) and number plates seen most, and how often each state changed (a first look with no "from" isn't counted). No store of its own; recording never reads it. The page (`showStats`, `renderStats`) draws tiles, a stacked bar per day, a weekday × hour grid, a row per camera and the lists, in the `--cat-*` colours (both themes), and asks again every 2 minutes while open.

## Storage page (`space.rs`)

**Storage** (Insights → Storage, `#storage`, administrators only: `/api/storage` is in `admin_path`): `GET /api/storage[?fresh=true]` (`space::cached`: counted again at most every 3 minutes, or once the cameras are others, in a blocking task) returns for each camera on this computer the bytes, files and oldest time of its HD and sub-stream recordings (`library::recording_stream`; the timeline's light copy counts as sub-stream), its alerts (each alert's `Event::files`, on the day it is from), its deep storage (`storage::list` + `trim_ends` in its folder; `deep_unreachable` when the archive root can't be read), previews (`.thumbs`, the scrub folder), what is kept beside the footage (push-to-talk sound, the parcel log, its heat maps and AI boxes in `nvr-data`, its learned states' change records), left-over pictures and clips (media in its alerts folder that no alert, no `events.jsonl` line and no parcel log line names, older than an hour) and the rest; its bytes per day and kind; its keep times (`storage::footage_days`, `alert_days`); then GAZE's own data by part (downloads, long-term time-lapses, summaries, Evidence Locker, models, programs, indexes, learned states, the rest: folders holding footage are left out, being counted per camera) and the disks (`sysmon::disk_space`; folders on one drive or network share are one disk, `disk_id`) with what GAZE keeps on each; and what is left of cameras taken out of the settings (`removed::left`, see *Storage tiers*; its 🗑 sends `{removed: <folder>}`). `POST /api/storage/delete` (`space::delete`: `{cameras, kinds, before, dry_run}`, kinds `main sub alerts deep beside leftover`) counts first (the page shows that dry run before anything goes), then deletes, one at a time (`ONE`), never: what an Evidence Locker case holds (`cases::locks_time`, `locks_event`), a file changed in the last 20 s, an alert in its last 90 s, a deep-storage file whose name is still on this computer (being moved), or anything but the files it listed. The parcel log is gone through once per camera (`take_parcels`, with the spot pictures only its lines keep: `detect::parcel_pictures`). A real delete is logged (warn) with what went and what was kept. Recording never reads any of it. The page (`showStorage`, `renderStoragePage`, `storageDelete` in `app.js`) draws tiles, a stacked column per day (per week past 4 months, per month past 2 years; a table view; a dashed line where the keep time begins), ranked lists, a bar per camera and per disk in the `--sp-*` colours (both themes, checked for colour-blind readers; System → Space by kind uses them too), and System → Downloads' list (`loadDownloads(box, keepEl)`), and asks again every 3 minutes while open; its cameras menu is Alerts' own (`camsMenu`, kept as `storage-cams`).

On a **phone**, a tap on an alert card plays the alert on the card (`phonePlay`: the hover preview, `startHoverPreview(th, it, true)`, at normal speed with the alert window's remembered sound and controls on the picture); `phoneStep` moves to the card before or after (⏮ ⏭ or a swipe). The list isn't redrawn while it plays (`HOVER_PV.on` / `later`).

The **cameras menu** (`camsMenu` in `app.js`: Recordings, Alerts, Statistics, Storage) shows each camera as a picture, chosen ones outlined. The pictures come from `GET /snapshot/{id}?q=sub` (one sub-stream frame through the shared relay, as a snapshot; without `q` it is HD) and are fetched only for tiles in sight (an `IntersectionObserver`), three at a time, and kept 5 minutes in the browser (`CAM_PICS`). `popOnScreen` keeps the open menu on screen (pinned edge to edge on a phone).

## Heat map page and daily digest (`heatmap.rs`, `digest.rs`)

**Heat map** (the *Heat map* tab; a function, not a setting): `detect.rs` hands `heatmap::motion` every look of the motion detector (`MotionResult.raw`: the moving areas **before** ignore areas apply) and `heatmap::objects` every look of the AI (every recognised object with score ≥ 0.4, whether or not it alerts or is wanted; vehicle kinds as "vehicle"). They are added into a per-camera, per-hour 64×36 grid per kind (`ACC`) and written once a minute by `heatmap::run` to `nvr-data/heat/<camera>/<day>.json` (only the cells that counted; the last cell of a grid counts boxes), kept 30 days, or less when the camera's footage is kept for less (`tidy`, with `storage::others_kept_from_all`). `GET /api/heatmaps?days=&kind=&camera=&include_ignored=` (`heatmap::read` + `select`) returns each visible camera's grid for a kind (plus boxes by hour of day, how many of each object, and `ignored_share`). **The areas painted as ignore in the camera's Motion settings are never applied when logging**; when reading, the cells they cover (`ignore_cells`, ≥ half painted) are left out unless `include_ignored=true` (page default: off), using the camera's *current* mask, so nothing is lost by ignoring and the box counts are estimates (scaled to the cells kept) whenever something is left out. Kinds: `motion`, `objects`, `people`, `vehicles`, `animals`, `other`, `label:<name>`, or `unexplained` (motion minus what recognised objects account for: where to paint ignore areas; every recognised object counts as an explanation). The page offers only `heatmap::SHOWN` (person, vehicle, cat, dog): `objects` and the list of objects seen are limited to them, with the camera's ignore mask. Hours before the log existed are filled from the boxes stored with alerts (`Event.boxes`). The page (`showHeat`, `renderHeat`, `drawHeat`; a controls card, a card per camera with a 24-hour strip, and a one-camera view with the object breakdown) smooths: a small blur of the numbers, bilinear scaling and a CSS blur, a square-root curve and a colour ramp from the `--heat-*` tokens scaled to the 95th-percentile level so one hot spot doesn't wash out the rest. Counts are looks (about one per second of something being there), so dwell time weighs. Recording, detection and alerts never read it.

**Zones** stay polygons (`ZoneConfig.points`, `zones.rs`); the page offers two ways to draw an area. *Area by corners* clicks the points. *Paint an area* (`paintZone`) reuses the mask brush (`wirePainter`, 160×90 cells) on a canvas over the picture, and on Done `traceCells` turns the paint into a polygon: the biggest connected patch, its outline (holes filled), turning points only, then Douglas–Peucker until at most 30 corners. *Repaint* rasterises an existing area (`pointInPoly`) so it can be added to or erased from. Nothing on the server changed.

**Daily digest**: `digest::compose` (pure) turns the last 24 hours of alerts plus current problems (offline cameras, `health::drive_low`, `smart::overview`) into a message ("Worth a look": lines crossed and loitering, `notify::zone_alarm`); `digest::run` sends it once a day through `notify::send` (a marker file `nvr-data/digest-last` prevents a second send the same day; a missed time is caught up for 6 hours).

## Floor plan and following people (`plan.rs`, `tracks.rs`, `geo.rs`)

```
detect.rs handle_ai ──▶ tracks::observe (no-op unless switched on)
      │                    └▶ Tracker per camera: looks → walks (nearest match, radius, gap)
      │                         clothing-colour Sig per walk (imgutil crop; weak clue)
      ▼                              │ closed walks
(recording and alerts unchanged)     ▼ DONE queue ──▶ tracks::run ──▶ Store: nvr-data/tracks/<day>.jsonl
                                                                        │ (picture coordinates only)
 GET /api/plan/journeys ◀── tracks::link(walks, plan) ◀── read ◀────────┘
      │      homography per camera (geo.rs, 4 calibration spots) → plan coordinates, metres (px_per_m)
      ▼      join score = weighted timing + distance/speed + colour; one-to-one, best first
 page: map (SVG over plan.jpg), journeys, playback, live dots (GET /api/plan/live)
```

* Walks are stored in **picture** coordinates; journeys and plan paths are
  computed when read, so re-calibrating a camera fixes old walks too.
* `plan.json` holds the picture's size, scale, cameras (position, facing, field
  of view, calibration), neighbour links and the `Tuning` settings (validated
  on save; off by default). `plan.jpg` is the picture, re-encoded to JPEG by the
  page. Restricted accounts get only their cameras and the links between them
  (`restrict_plan`), and only walks on their cameras.
* `plan.json` also holds **walls** (segments in plan fractions, `plan::Wall`, at most 1500). The page's `planSight` ray-casts each camera's view against them for drawing only; tracking and linking ignore walls.
* The **map picker** (`planMapPicker` in `app.js`) draws slippy-map tiles from a provider onto a canvas in the browser (Web-Mercator maths, rotation), snapshots it with the credit line, and uploads it like any picture; `px_per_m` comes from the latitude and zoom. GAZE's server never fetches imagery.
* The detector's only involvement is one call after each AI look. A busy or
  broken tracker drops data; it never delays recording, detection or alerts.

## Daily summary (`synopsis.rs`)

A camera's day or last N hours as a short video of **AI-recognised** objects. Shown and asked for on the Summaries tab (`#summaries`, `loadSummaries` in app.js; `POST /api/summaries/make`, one or all cameras, or `POST /api/cameras/{id}/synopsis?when=`) or by `synopsis::run` at the time set in `[summary]` (Settings → Daily summary; marker `nvr-data/summary-last`, up to 6 h catch-up like the digest). A summary is named by an **id**: a day (`2026-11-18`) or a window (`2026-11-19_0630_24h`), checked by `parse_id` so ids are always safe file names. Requests join `QUEUE`; one worker thread makes them one after another at low priority (below-normal class; waits while `load::cpu()` is high).

Footage is the light timeline copy where it covers a recording, else the recordings and deep storage (`pick_sources`); ffmpeg decodes to raw 640×360 pictures.

1. `backgrounds`: keyframes (one per ~90 s, at most 15 per hour kept) → per-pixel median per hour = the empty scene; the hour of middle brightness is the one shown.
2. `Detector` (6 pictures/s): 320×180 sample, a slowly adapting copy of the scene (stopped things fade in about a minute), brightness drift removed, changed cells joined into boxes. `Tracker` joins boxes over pictures into **tubes** (RGBA cut-outs, memory capped).
3. Recognition: while a tube is unnamed, about every 1.5 s the picture goes to `Ai::detect` (the same model the detector uses, called from the worker thread via the runtime handle, at most 20,000 looks). A tube takes the name of the wanted kind (`[summary].objects`, vehicles as "vehicle") found where it is; after 3 looks with none its pictures are dropped. Unnamed tubes never reach the video. So it does **not** depend on what alerts or clips exist.
4. `plan` / `schedule`: tubes on a 16×9 footprint grid, each **as early as it fits anywhere on the new timeline** (so objects in different parts of the picture play together whatever time they really were); from the asked speed (`[summary].speed`, default 2×) with no overlap, then with more overlap, then faster (up to 8×) only while longer than `[summary].seconds`.
5. `render` (24 pictures/s): between two seen moments an object is drawn as both, each shifted towards where it is now and cross-faded (`blit_between`), cut-outs have a feathered edge and are lightened to the shown scene (`relight`). → ffmpeg (libx264) → `nvr-data/synopsis/<camera>/<id>.mp4` + `.json` (objects: name, real times, boxes twice a second for the click-through) + `.jpg` (busiest moment, the card picture). **One summary per camera**: once a new one is made, `keep_only` deletes that camera's other summaries (never footage, never a `.part.mp4` being written), and `list` shows only the newest per camera (older folders may hold more until the next one). `tidy` removes files past `keep_days`.

`GET /api/summaries` lists cards and what is queued or running (restricted accounts see only their cameras). Camera routes are under `camera_in_path`; operators may make summaries (CPU cost), viewers only watch. Recording, detection and alerts never read any of it.

## Timeline previews (`scrub.rs`) and long-term time-lapse (`longlapse.rs`)
Scrub pictures live in `<camera folder>/.scrub/<hour>.json` and `<hour>-<page>.jpg` (hour = a multiple of 3 600 000 ms; slot n = the picture nearest hour + n × interval; pages of 10 × 10). `scrub::run` fills them: (1) every 15 s from `picturelog` (pictures kept by motion detection), (2) older recordings one at a time through `ffmpeg::sprite`, newest first, only while quiet. The page asks `GET /api/scrub/{camera}?from&to` (which slots exist, a version per page) and loads `/media/{camera}/scrub/{hour}/{page}?v=`; `scrubFind/scrubStyle` in `static/app.js` do the lookup. The timeline's pictures (`.sprite`: Recordings and the camera view) are not CSS backgrounds: `scrubBitmap` decodes a downloaded page in a worker (`bmDecode`: fetch from the browser cache, `createImageBitmap`, shrunk to half size past 3 h of zoom on an `OffscreenCanvas`, where the page's own thread would do the shrinking itself) and `bmDraw` draws its picture on a canvas inside the sprite. The previous picture stays until the next one is decoded. Decoded pages are kept within `SCRUB_BM_BUDGET` (320 MB, less on a device with little memory), least recently used first. Dragging faster than a page per 150 ms (`scrubFast`) asks for nothing new: `scrubStandIn` draws the picture of an overview sheet, or the nearest decoded page (within an hour), else leaves the picture on screen; the page under the pointer is asked for once it slows (120 ms). **Overview sheets** (`scrub::overview`, `/media/{camera}/scrub-ov/<step>-<start>-<version>.json|jpg`, kept as `ov-…` beside the pages): 96 pictures of the pages' own size, one every 150 s (4 hours a sheet, made from the pages) or every 900 s (a day, made from the finer sheets). `describe` names the versions there are; a new hour of pictures makes a new version. `ovStep(zoom)` chooses: past 12 h of zoom the days' sheets, from 30 min the 4-hour ones, closer the pages alone; `ovFetch` asks for those in view, nearest the playhead first, two at a time (`ovPump`). `make_overviews` makes the last 31 days' in the background (4 s of work at a time, not while the processor is busy or recordings are watched), older ones are made when asked for; `prune` removes them with their footage. Other previews (hover pop-ups, the alert player) still use backgrounds. The blue line (`scrubRuns`) is dark (`s-ready`) where a picture is in the browser, the page or an overview sheet (`ovCovers`); `s-fetch` (pulsing) while a page downloads; `s-server` otherwise. Recording never depends on it.
`longlapse.rs`: Settings entries (`Config.longlapse`: camera + time of day) → one JPEG a day in `nvr-data/longlapse/<id>/YYYY-MM-DD.jpg`, tried again every 5 minutes for 3 hours, videos built with ffmpeg on request (`POST /api/longlapse/{id}/video`): a `longlapse` task with the frames done (ffmpeg's `-progress`) and Cancel, and a download (`downloads.rs`, kind `timelapse`; the finished video is hard-linked into the downloads folder, or copied where linking fails) that the page downloads when ready (`watchDownload`).

## Timeline freshness (`library::timeline`, `hls.rs`, `storage.rs`)
Each camera's timeline answer carries the server's clock (`now`, the page asks for updates from it, not the browser's) and `settling` when some recordings' picture heights (HD or sub) aren't known yet; the page (`tlNoteServer`) then asks again every 5 s, up to 6 times. `hls::known_seconds` only trusts a length indexed from a finished file. `storage::list_store` keeps recordings added in the last 10 minutes (`RECENT_ADDED`) that a listing begun before they arrived missed. Delete all footage (`delete_all_footage`) ends with `storage::forget_lists`: the kept folder lists go, and `LIST_GEN` stops a folder read begun before it from storing the deleted files again (`read_and_store`). Parcel watch status (Settings → Parcels, `/api/cameras/<id>/package-status`): `detect::package_spot_now` compares the spot now with the pictures of it empty; `Detector::package_watch` gives the visit going on, when the quiet spot will be checked, since when a parcel is there (kept over a restart) and the last decision (in memory). Each decision is also appended to the camera folder's `parcel-history.jsonl` (`detect::record_parcel`, 90 days, with the "after" picture of the alert when the spot changed); `/api/cameras/<id>/parcel-history?days=` serves it and the Parcels page draws it with `histDraw` (Parcel there / Empty, other decisions as visit marks). The Recordings calendar (`/api/calendar`, `library::calendar`) sums up each day from the same kept lists and known picture heights (green sub-stream, purple HD, alert count), never waiting for the drive; with `settling` the page asks again (`Calendar.marks`). Data use per stream for System: `storage::split_usage` (heights via `library::heights_of`; kept out of `camera_usage`, which clean-up calls often).

## Alert video markers (`alertMarks` in `app.js`, `events::Label.first` / `.last`)

Detection stamps each kind's first and last sighting in an alert on its label (`detect.rs`; merged kinds keep the earliest and latest, `canon_labels`). The alert player draws them on its scrub bar (green: first seen, amber: last seen, for person and vehicle; clickable) next to the alert's start. Faces are looked for again in that person window (`identify::person_window`, 10 pictures when no face at all was found); an alert can be looked at again on its own (`POST /api/cameras/{id}/events/{eid}/look-again` → `identify::forget_identity`). Each face found gets a `FaceSeen.quality` (`recog::face_quality`: how sure, how big, how square-on to the camera; 0 for faces from before 1.0.31), and its picture is cut at 224 px; when the same unconfirmed person turns up again in the same alert with a look at least 15% better, that picture replaces the first (the old file is deleted only after the alert is saved). Removing an alert removes every file it names (`Event::files`: picture, clip, HD snapshot, face pictures, parcel before/after pictures; names with a path in them are left alone).

## Alert pictures on the timelines (`evMarks`, `drawVTimeline`, `alertTileHtml` in `app.js`)
Both timelines (along the bottom: `evMarks`; down the side: `drawVTimeline`) draw alert pictures as fixed-size cards at their moment. Walking the alerts in time order, an alert whose card would overlap the previous card joins it; a pass from the end then pulls cards inside the lane and merges any that now overlap. `alertTileHtml` draws one picture, or a mosaic of up to four with the count (a click opens `openAlertPicker`). Side cards are sized from the timeline's width (`--vt-w` / `--vt-h`). On a computer Recordings is exactly as tall as the window (`layoutTlVideos`: `#rec-timeline.page-fit`, a column, or a grid with the timeline at the side): the controls, timeline and key take what they need at the bottom, the cameras the rest, and the timeline's own heights follow the window (`--tl-one`, `--tl-each`). `fitControls` keeps the controls in one line: smaller, then `tight1`–`tight4` drop words, then smaller still; measured again only when the width or the buttons change (a `MutationObserver`). A `ResizeObserver` on what is above the page and on the readings bar arranges it again when one of them changes height. The side timeline's width can be dragged with `#vtl-split`; `vtlChosen()` reads it (`tl-vside-w` in local storage, 0 = automatic) and `layoutTlVideos` gives the cameras the rest.

## Live view settings (`live.rs` `Live::set_live`, `Live::set_view`)

Settings → Live view & display (rate, width, picture quality) and each camera's own live-view options are not part of `RuntimeEnv`: `manager::apply` hands new values to the running `Live` streams, which start their ffmpeg (or detector-frame encoder) again; recording, detection and the camera connection carry on.

These rates are only for **still pictures** (JPEG), shown where the browser can't play the video (`Live.noMse` in `app.js`); smooth video is the camera's own stream and always has its rate. 0, the default since 1.0.70 (`Config::migrate`, settings 3), means the camera's own rate: `Live::target_fps` then stays at an easy 5 (opened: 15) until somebody watches and asks for more through `Live::boost` (the page's socket, `web::feed`, or a camera link), so a single picture or the moment before the video plays starts nothing heavy. Where the camera sends no more than is asked for, every picture is passed on (no `fps` filter). `Pace` thins them out evenly for each viewer.

**How far behind live smooth video is** (`LiveVideo.watch` and `inHand` in `app.js`): the player keeps as much in hand as the longest wait between two pieces in the last 20–40 s and a little over (0.3–2 s; 0.8 s until that is known, more after it ran out). It jumps there when the video starts, then plays 5–10 % faster or 5 % slower to get back to it.

## Camera links (`/live/{id}/stream.mjpeg?k=…&fps=`, `live.rs` `Live::boost`)

A private camera link (Settings → Smart home) streams the same JPEG frames as the Live grid, at the view's own rate where it asks for none. A link asking for more pictures a second than the camera's live view makes holds a `Boost` guard while it is open: `Live::target_fps` is then the fastest of the view's rate and every open link's (up to `BOOST_MAX`, 30), and the live decoder restarts at that rate; it drops back when the link closes.

## Stalled-picture clock (`tickLiveClock`, `Live.lastFrame` in `app.js`)
Live clocks (`.ov-clock`, and `.tl-t` on Live in Recordings) show the time now while pictures arrive; when the camera's last picture from either stream (`Live.stats` / `vstats`) is older than `LIVE_STALL_MS` (4 s) the clock stops at that picture's time and gets the `stalled` class (red). Grace after the page or connection resumes (`Live.resumedAt`); disabled cameras never count. Recorded footage: `tlSync` leaves the clock alone while the surface is `.stalled`, and the `Player` marks `.p-clock` stalled on the video's `waiting`.

## Video downloads (`library::export_plan`, `ffmpeg::export_progress`, `web/exports.rs` `export_start`)
The page asks which footage (`exportVideo` in `app.js`: HD, sub-stream, or HD with the sub-stream filling the gaps, each with how much of the clip it covers), then `POST /api/export` plans the pieces and makes the video as a task (`jobs` kind `export`; `GET /api/export/{id}` for progress, `?download=1` for the file, kept in `nvr-data/tmp/` for an hour). HD = main-stream recordings, then alert clips in their gaps; sub-stream = sub-stream recordings and the timeline copy (`timeline/`); a recording's stream is told by its picture size (`recording_stream_in`, sizes read as the timeline does). One stream: joined as it is (`-c copy`, quick). Both: re-encoded (the graphics card's encoder when `ffmpeg::gpu_encoder` finds one that works — `encoder_works`, shared with `synopsis.rs` — else libx264 at low priority; a failed GPU run is retried on the processor; the sub-stream stretched to the HD size), with progress from ffmpeg's `-progress`. The file is kept in System → Downloads (below). Cameras from another GAZE use their own `GET /api/export` (one HD/sub file, no choice). Alert videos shared from the page still use `GET /api/export` (HD where there is any). Time-lapse videos (`GET /api/timelapse-export`) stream to the browser as they are made, from the time-lapse pictures, the sub-stream (`source=video`) or the camera's own full-quality 24/7 recording (`source=hd`, offered by the page only for `continuous` / `continuous_plus_events` cameras), and show in System → Tasks (`jobs` kind `export`, one step per file or picture; stopping the download fails the task; Cancel there ends the download as failed and stops ffmpeg). Daily summaries mirror their `synopsis::Progress` into a task too; cloud shares and the alert Back up button are `cloud` tasks.

## Downloads kept to download again (`downloads.rs`)
Videos from `POST /api/export`, Evidence Locker ZIPs from `POST /api/cases/{id}/export` (and `/api/cases/export`, every case) and long-term time-lapse videos are made in the background as tasks and written to `nvr-data/downloads/`, listed in `downloads.json` (`begin` → `set_job`/`progress`/`step` → `finish`; one still *making* at a stop is marked failed; `finish` with an error removes the file and the pieces made beside it). `DELETE /api/downloads/{id}` on one still being made cancels its task (`Download::job`) instead: it ends as failed with the error `Cancelled`, which the page shows as cancelled. The page downloads it when it's ready (`watchDownload` in `app.js`, wherever you are in GAZE) and System → Downloads lists them to download again (`GET /api/downloads`, `GET|DELETE /api/downloads/{id}`; `GET /api/export/{id}` is the same entry). An account sees its own (administrators everyone's), never one with a camera it can't see (`downloads::may_see`). `downloads::tidy` (housekeeping, every 5 minutes) removes them after `storage.downloads_keep_days`, the oldest first over `storage.downloads_max_gb`, failed ones after a day, and stray files. `GET /api/cases/{id}/export` still builds and streams a ZIP directly (links from outside the page).

## Evidence Locker page (`showEvidence`, `evCards` in `app.js`)
What is in a case is drawn with the Alerts page's own pieces: `.rc` cards under day headings (`groupOf`), `hoverPreview` / `phonePlay`, and the alert window (`openKept`: `.alert-dlg.kept`, `.pic` for a picture). An item there is `{kept, c, camera, start, end, play, thumb, card, list}`; `play.kept` tells the player that it is a copy (`api/cases/<case>/files/…`), whose first moment isn't known to the second, so it shows no clock and asks for nothing else of that camera. While the window is open `rec.items` is the case and `rec.listItems` the Alerts list, as when it is opened from the timeline.

## Evidence Locker export (`cases.rs`, `src/case_viewer.html`)
`export_zip` writes one ZIP: `Start Here.html` at the top (`case_viewer.html` with the cases' data embedded as JSON; times as text, so filters have no time-zone surprises), `Footage/NN <item>/` with each item's files (SHA-256 computed while streaming) and notes, and `Case details/` with `case-notes.txt` and `manifest.txt`, kept apart so the person receiving it opens the page. The page has two views: an overview of every item as a card (by day, with filters and a camera timeline) and a viewer that fills the window (controls over the picture that fade while playing, zoom and pan, hold-to-wind, full screen on the player, a strip of items to move between). With a password every entry is AES-256 (`zip` crate `aes-crypto`); the page sends it in the body (never in an address) and it is not kept. The ZIP is made in the background into the downloads (above).

The page is laid out like GAZE itself (its colour tokens, day and night themes, the logo embedded by `viewer_html` as a data URL at `/*ICON*/`): the case's items down the left (filters, cards grouped by day, thumbnails loaded as they scroll in), the player in the middle (the video fills it; Fill crops to the edges), a timeline of the case under it (one lane per camera, the whole case or zoomed; clicking a bar opens that item at that moment), and the details on the right (a drawer below 1250 px; everything stacks on a phone). The chosen item is `#item=<id>` (replaced, not pushed); the first item opens when there is none. Press and hold the video to scrub with the same whole-number speed zones as GAZE's alert player and alert-card hover (`scrubSpeed` in `app.js`: each half is three bands from the middle outwards, 1× (plain playing), 5×, 10× forwards to the right and 1×, 5×, 10× backwards to the left; a thin bar along the bottom of the picture shows the bands; backwards is `playBackwards`, wall-clock steps on `requestAnimationFrame` that seek again only once the last seek finished). Pictures and clips are drawn from the `<video>` onto a canvas (stamped with camera and time); clips are the canvas's `captureStream` plus the video's audio through `MediaRecorder` (MP4 where the browser can, else WebM), played once at 1×. A page opened from `file://` gets a tainted canvas and no `video.captureStream`, so the page asks for its folder once (`<input webkitdirectory>`) and plays the files from same-origin `blob:` URLs. The reviewer's notes are kept in `localStorage` and pictures in IndexedDB (key: export time + case names), and *My notes & pictures* saves them as one self-contained HTML report or text.

## Storage tiers

```
local disk  <storage>/<camera folder>/*.mp4          recorder → storage::cleanup (limits, retention)
    │  after N hours (archive.rs; verified copy, then remove)
    ▼
deep storage <archive dir>/<camera folder>/*.mp4     archive::retention (days, GB); read in place
```

* **What is kept beside the footage goes with it.** `storage::footage_days`
  (the camera's days, the default, or deep storage's when its footage moves
  there) and `storage::others_kept_from` (that many days back; with no age
  limit, the start of the oldest footage still there; None for a camera of
  another server, no footage, or deep storage out of reach) bound: the record
  of learned-state changes (`StateStore::tidy_history`, hourly in
  `Manager::tidy_others`), heat maps (`heatmap::tidy`), push-to-talk sound
  (`talkmix::round`) and floor-plan walks (`tracks.rs`: the longest of the
  cameras' days, when all have one). The parcel log follows the alerts
  (`storage::alert_days`, `detect::tidy_parcel_history`), and the spot pictures
  of a decision with no alert go with its line (`detect::parcel_pictures`); an
  alert's own parcel pictures go with the alert (`Event::files`). AI boxes and the
  scrubbing pictures already follow the footage there is (`boxes::tidy`,
  `scrub::prune`); daily summaries, the long-term time-lapse and Downloads keep
  their own settings. Changes at a time an Evidence Locker case holds stay.
* Delete all footage (`web::delete_all_footage`) empties the same: recordings
  (local and deep storage), alerts, previews, time-lapses, heat maps, AI boxes,
  walks, summaries, the change records of learned states and the parcel log;
  the states and their examples stay, as does what a case holds (all of a held
  alert's files, `Event::files`). Insights → Storage deletes the same parts
  chosen by camera, kind and time (`space::delete`, above). A deep-storage
  file's end is taken from the next file (`storage::trim_ends`; the newest ends
  where the local footage starts at the latest), so a file copied by an older
  version (dated at the copy) doesn't seem to reach into a time a case holds.

* **Cameras taken out of the settings** (`removed.rs`): the settings keep a
  short entry of such a camera (`Config.removed`: id, name, folder, keep
  times) for as long as footage of it is left. With it the clean-up and the
  mover go on as before: its recordings and alerts go when their days are over
  (the newest file too), or move to deep storage and go from there, and what a
  case holds stays (a case knows footage by the camera's id, which the folder's
  name doesn't tell). *Delete them* (`removed::delete_footage`) deletes it at
  once, deep storage included, and says what stayed: held by a case, being
  played, or on a drive that can't be reached; the last two go at a later
  clean-up. Folders of cameras removed before 1.0.55 are told by the names of
  their recordings (`removed::unlisted`). **Any other folder beside the
  cameras' isn't GAZE's: nothing in it is touched.**
* Which folders are on one drive is asked of the system (`sysmon::disk_id`:
  the volume, or the network share), never guessed from the drive's size, and
  the clean-up asks for free space once per drive (`storage::cleanup`), not
  once per file.
* `storage::resolve(dir, name)` falls back to the camera's deep-storage folder
  (registry kept by `archive::sync_registry` and `library::timeline`), so
  playback, thumbnails, HLS, exports find moved files; `library::recordings_all`
  merges both lists for the Alerts/Recordings list.
* `archive::move_one` returns `Ok(false)` for a recording that left the local
  disk after it was listed (nothing to move: skipped, not a failure that stops
  the mover); every step of `cloud::copy_local` names its file in its error.
* The hardware bar shows deep storage's and a folder backup's free space
  (`web::other_disks`), like the recordings drive's in the status: read in the background (`disk_known`), never waited for,
  "not reachable" while the folder isn't there. For a backup to Google Drive, OneDrive or with rclone it shows what is free and
  used in the account (`cloud_space`, `cloud::space_known`: asked every 5 minutes while a page is open, and whenever the
  backup itself asks, `cloud::room`); nothing for FTP, which can't tell.
* GPU readings (`sysmon.rs`): the reader (nvidia-smi, or Windows' GPU
  counters) is found at start and again every minute while it gives no
  reading (`redetect_gpu`); a kept-running reader that nobody has read for
  2 minutes stops (`STREAM_UNUSED`).
* System → Server load (`plotGraph` in `static/app.js`, readings from `sysmon.rs`):
  two graphs over the same time, each with its own scale (never two scales on
  one graph): CPU/GPU/memory in %, and the network's download and upload
  (`net_in`, `net_out`, bytes/s, drawn in bit/s in `--g-net-in`/`--g-net-out`).
* Recordings outlines (`srcMark` in `static/app.js`, kept up to date by
  `paintLoaded`): red *loading*, green *loaded* for 2 s then `src-quiet` (no
  outline), blue *time-lapse*. `srcSeeked` (slider let go) makes every camera
  show loading → loaded again (`seekFresh`: no video picture since then, even
  with the time-lapse picture still up); once loaded, a late time-lapse
  picture neither covers the video nor turns the outline blue.
* Storage diagram (`flow` in `renderStorage`): drawn from the form's fields as
  they change, the cameras' own rules (`archive_mode`) and `/api/usage`.
* Backup *copies* and keeps the originals; deep storage *moves*. `cloud.rs` is
  the place (folder, FTP, rclone, or `cloudlink.rs`): sending one file, testing,
  the room left. `backup.rs` is what goes there and when: two workers side by
  side, alerts (looked at every 10 s) and 24/7 recordings (every minute), each
  with a list of what is ticked (`CloudConfig`: `what`, `kinds`, `quality`,
  `cameras`; nothing older than `since` without `older`) and not yet in the
  camera folder's `.cloud-uploaded`. That list has a `# <place>` heading for each
  place, so another place starts from nothing, and under it `@ <folder>`: the
  folder there of the files that follow (`cloud::camera_folder`, the camera's
  name; none = its ID, as before 1.0.58), so files are found again after the
  camera was renamed. An alert goes when it is over
  (`over`), its first picture before that; without a clip its video is cut from
  the recordings (`footage` → `library::export_plan`). A file that fails is
  tried again later and given up until the next start; a place that fails is
  left alone for 1 minute, then longer. `backup::status` is what the page,
  Overview and `health.rs` show; `cloud::SENT` counts what goes over the network
  (`net_backup` in `sysmon.rs`: never above what went out).
  With `keep_days` nothing older is copied, and every hour `backup::clean`
  deletes what is on the list for this place and older, by the time in its name
  (`too_old`, a day later for time zones), then takes it off the list (`forget`).
  Only what is on the list is ever deleted; an alert copied by ☁ (`*id` on the
  list) or held in a case (`cases::locks_*`) stays, and a place that can't be
  reached isn't taken for an empty one. A copy that can't be deleted holds up only
  the 25 it is deleted with; after 3 such in a row (`GIVE_UP_AFTER`) the rest waits
  for the next hour. `limit_mbps`: `cloud::turn` gives each
  piece its time, for all copies over the network together (rclone:
  `--bwlimit`); Share isn't held back.
  With `make_room`, `max_gb` (0 = all there is) is a limit on GAZE's own copies: before
  a file goes, and when the place says it is full, `backup::make_room` deletes the
  oldest on the list (sizes from the place's own listing), with the same
  exceptions. The time up to which it deleted is kept in `backup-room.json`, and
  nothing before it is copied again (`began`: an alert's time by its ID).
  ☁ on an alert (`backup::start`, `POST`/`GET /api/cameras/{id}/events/{eid}/backup`)
  runs in the background, also with the backup off; how far a file has got is
  read from `cloud::Sending` (rclone reports none) and the page polls the state
  (`backupAlert`, `bkMark`). Alert list items carry `backed_up`, for the place
  that is chosen now. The status JSON says only whether a backup is set up
  (`cloud_backup`).
* An alert card's hover preview (`hoverPreview`, starting on `pointerenter`; `hoverSources` lists the ways to play it, each tried when the one before fails: light footage, full-quality clip, the clip converted by the server as a whole, `play_converted` with `len`; the card's own `pointerenter` warms the HLS playlist) plays the alert's
  `preview` (`library::preview_at`: the sub-stream timeline copy, else a local
  sub-stream continuous recording) and falls back to `play` (the HD clip); opening
  the alert always plays `play`. Which part: the activity and, on each side, a
  share of the alert's whole video (`previewPart`; `Item::video_secs`; View →
  extra before and after, this browser's `rec-around`, 20 %, at most 30 s). Light
  footage whose file ends before the alert does (`preview_short`) comes after the clip.
* Recordings timeline drawing (`drawTimeline`): while it slides (drag past the edge, wheel), `slideDraw` →
  `tlSlideFrame` moves a drawing three views wide (`drawTimeline(true)`: `.lw` / `.axw`, `--slide`) and redraws
  only when half the margin is used; the drag's end draws it normally. Alert cards (`evMarks`) are grouped by
  absolute time so scrolling doesn't regroup them. `declutterAxis(axis, width)` places labels by arithmetic.
* Live AI boxes: `detect.rs` analyses frames after `ANALYSIS_DELAY_WATCHED` (0.3 s) instead of
  `ANALYSIS_DELAY` (0.7 s) while `/api/live/boxes` is being asked (`watched`).
* Alert window: `playItem(it, card, keep)` redraws the panel without reloading the video (face confirmed);
  the digital zoom takes the wheel alone there (`wheelZooms`).
* Evidence Locker (`cases.rs`): copies of footage in `nvr-data/cases/`;
  protected items block every delete path (`locks_time`, `locks_event`).
  File names in a case are plain names only (`cases::plain_file_name`): a
  backup naming a folder, `..` or a drive is refused on import.
* No ffmpeg on the computer (`getffmpeg.rs`): GAZE starts without it, downloads it, and starts again with it. A failed
  download is tried again after 1, 5 and then every 15 minutes, and meanwhile an `ffmpeg.exe` put in GAZE's `ffmpeg`
  folder by hand is taken (`get`). Status `ffmpeg_missing` and `ffmpeg_trouble` (admins) are the notice (`#g-banner`).
* Recording names are in UTC (`<camera>_YYYY-MM-DD_HH-MM-SSZ.mp4`, 1.0.30):
  ffmpeg runs with `TZ=UTC0`, so a clock change (daylight saving) can never
  make a new recording take an existing one's name. `storage::utc_names`
  checks once at start that this ffmpeg follows `TZ` (`tz_followed`) and
  otherwise keeps local names; `storage::parse_start` reads both forms and
  lists sort by start time, not by name, so older local names mix in. On
  Windows the Quality checks download ffmpeg as GAZE does on first start
  (`getffmpeg::fetch_into`) and run `tz_followed` on it, in a step of their
  own (test `downloaded_ffmpeg_names_files_in_utc`, run only when
  `GAZE_TEST_DOWNLOAD_FFMPEG` is set).

## State (no database)

| What | Where |
|---|---|
| Settings | `nvr.toml` (`config.rs`; migrations in `Config::migrate`); every good start and save also writes `nvr.toml.good`. Unreadable: safe mode (nothing saved over it), the cameras recording with `nvr.toml.good` (`Config::set_safe_mode_on_good_copy`), or with no cameras when there is no good copy |
| Alerts | JSON lines per camera in `events/`, all held in memory (`events.rs`) and saved by a thread of their own. A list that can't be read is never taken for an empty one or written over: it is read when the drive is back and joined with what came in since; a damaged line costs that line (the file as it was is kept beside it); the whole list is written as a new file that then takes the old one's place. Whoever changes an alert already saved does it with `EventStore::edit`, on the alert as it is at that moment, so two changes at once can't undo each other |
| Recordings | files; listing cached 5 s (`storage::list`) |
| Cameras taken out, with footage left | `removed` in `nvr.toml` (`removed.rs`) |
| This GAZE | `nvr-data/gaze.lock` (held while it runs), `address.json` (where its page answers; `launch.rs`), `update.json` (the last update: what it replaced and how its starts went; `update.rs`) |
| Time-lapse previews | `.thumbs/` beside each camera folder |
| Users, sessions, tokens | `users.rs` (Argon2), files in `nvr-data/` with a last good copy `users.json.good`; per account `faces` (may confirm faces, any role; on by default, `faces_path` in `web/access.rs`) and `expires` (access ends: `Users::set_expiry`; after it `check`, `session_user` and `token_user` refuse the account; at least one admin's never ends, `lasting_admins`). The password is asked again (`web::password_again`) for a password change, two-step on or off, a new API token and the Windows Notifier download; a password change ends every other session and removes the API tokens only when asked (`Users::remove_all_tokens`). What is open when an access ends is closed (`Access` in `web/access.rs`, see *Live connections and access*). An unreadable `users.json` with no good copy is kept aside and never taken for "no accounts" (`Users::damaged`): nobody can sign in, and a new admin account can be made only from GAZE's own computer with the one-time code written to `nvr-data/new-admin-code.txt` (`users::reset_code_file`, new at each start, deleted once used) |
| Cases | `nvr-data/cases/cases.json` + files |
| Windows notifications | `nvr-data/desktop/alerts.json` (last 20) + `<seq>.jpg` (`desktop.rs`, read by `tray.rs`) |
| Learned states | `nvr-data/states.json` (CLIP numbers per example) + `nvr-data/states/<id>/` example pictures and the change log `history.jsonl` with `h-<ms>.jpg` area pictures, as long as the camera's footage and at most 90 days (`states.rs`); in backups as `states.json` + `states/<id>/<file>` |
| Parcel decisions | `recordings/<camera>/parcel-history.jsonl` (each decision after a visit, as long as the alerts and at most 90 days; `detect.rs`) |
| Snoozed cameras | `nvr-data/snooze.json` (until when; `notify.rs`) |
| Collected emails | `nvr-data/mail-queue/queue.json` + `<id>.jpg` / `<id>.mp4` (notifications waiting for the collected email, at most 300; emptied when it is sent, `mail.rs`) |
| Watchdog | `nvr-data/watchdog/{settings.toml,status.json,commands/,watchdog.log}`; `gaze-quit` (GAZE was quit), `close-gaze` (the watchdog asks GAZE to close, `watchdog_ctl::close_when_asked`), `stopped-on-purpose` (GAZE doesn't start the watchdog again), `watchdog.lock` and `tray.lock` (held while it runs); `recording.json` (GAZE every 15 s: is anything recorded, and for how long not; the watchdog restarts a GAZE that records nothing, `Monitor::look_at_recording`), `history.json` (the watchdog: the last 30 times it opened GAZE, with the end of `nvr.log`), `told` (GAZE: the last of them you were notified of, `watchdog_ctl::tell_news`) |
| AI boxes for recorded video | `nvr-data/boxes/<camera>/<UTC day>/<UTC hour>.jsonl` (`boxes.rs`, see above) |
| Durable writes | `sync::write_atomic` (a new file, flushed to disk, then renamed over the old one) for every data file a power cut must not cut short; `sync::read_json` keeps a file it can't read aside (`<name>.unreadable-<time>`, `keep_aside`) instead of starting over it |
| Global runtime state | `static` Mutex/LazyLock/OnceLock (jobs, cloud/archive status, registries …); locked through `sync.rs` (`.locked()`, `.reader()`, `.writer()`), which ignores poisoning |

## Dates and times (`clock.rs`)

GAZE and the watchdog tell the time with their own small module (since 1.0.55;
chrono before, which has no maintainer any more; the names are chrono's). How
far local time is from UTC at a moment is asked of Windows
(`SystemTimeToTzSpecificLocalTimeEx`; the answer is kept for 10 seconds per
UTC day), so GAZE always agrees with the clock in the taskbar: Windows'
time-zone updates count, and so does "Adjust for daylight saving time
automatically" being off. A time on the clock can mean one moment, two (the
clocks go back) or none (they go forward). The first second that is skipped
means the moment they change: where that is midnight (Egypt, Chile …), the day
still has a beginning (`TimeZone::from_local_datetime`). Texts in files are as
chrono wrote them (test `the_texts_in_saved_files`); the patterns are the few
GAZE uses, checked against every `.format("…")` in `src/` (test `patterns`).
The Quality checks set the Windows computer to four time zones and compare
(`the_computers_time_zone`, `GAZE_TEST_ZONE`).

It was compared with chrono in all 142 time zones Windows has (December 2026:
410,000 moments from 1970 to 2100 and every quarter of an hour from 1990 to
2036 in each). Two things differ. A day whose midnight is skipped has a
beginning (above). And in the hours around a New Year between two years with
different rules GAZE gives Windows' answer, where chrono was an hour out.
(Windows was wrong itself in Volgograd at New Year 2020 and in Samoa at New
Year 2012, going by the IANA time-zone data.)

## Web layer (`src/web.rs`, `src/web/`)

`web.rs` has the list of addresses (`router`), the answers they share (`err`,
`bad`, `failed`, `done` …) and the page's own files; what each address does is
in `web/`, one file for each feature: `access` (who may do what: every request
goes through it), `accounts`, `alerts`, `cameras`, `cases`, `exports`, `faults`
(what goes wrong, for the log), `insights`, `live`, `longlapse`, `media` (the
files for the player), `notices`, `people`, `settings`, `setup` (export and
import), `speak`, `states`, `status` and `system`. They see each other's
functions through `web.rs` (`use super::*`), so a new handler needs a file of
these and a line in `router`. `web/tests.rs` reads the source of them all: a
new address that nobody decided about fails it.

GAZE is opened on its secure (https) port (`tls.rs`, `server.https_port`,
always on since 1.0.53). The plain port (`server.listen`) wraps the same
router in `https_only`: a request from another device gets a temporary
redirect (307) to the same address on the https port; this computer
(loopback: the watchdog's check, the launcher's `running`, a tunnel or proxy
running here) is answered as before, and so is everyone while https isn't
working (`tls::status().on` false: a certificate or port problem), so nobody
is locked out. Other GAZE servers are asked without following redirects
(`remote::builder`), so a token never follows one; one to https is reported
as "change its address to https://…" (`remote::refused`).

**A camera of another GAZE** has the address
`gazes://gaze:TOKEN@host:port/CAMERA?q=main` (`gaze://` for http), made by
`remote::camera_url`. `remote::way` says how to fetch it just now: the MP4 without
an end at `/live/CAMERA/stream.mp4` (`live_stream_mp4`,
`ffmpeg::FOR_ANOTHER_GAZE`), with the token and the rule for certificates that
the settings have for that server today. That GAZE answers once it has the
camera's video, or after 10 s with 503 and the reason. ffmpeg may not connect
again by itself (`-reconnect`): it would go on in the middle of one MP4 with
another, whose clock starts at zero. The relay does it, with a new recording.

**Other GAZE servers** (`Config.remotes`, `remote.rs`; Settings → Other GAZE
servers, `/api/remotes`). Every camera of an added server is a camera here
(`CameraConfig` with `remote`, `record_mode = "off"`), so live, layouts,
accounts and the camera view need nothing of their own; its recordings, alerts
and calendar are asked there when someone looks. `remote::keep_in_step` looks
at all servers once a minute, side by side: cameras new there are added, unless
taken off here (`RemoteServer.hidden`) or themselves from another GAZE; a
server in trouble isn't asked again until the next look, so it holds nothing
up. `save` changes a server (address, token and name go on to its cameras,
`follow`), `remove` takes its cameras away, except those also recorded here.
Nothing is ever changed on the other server.

On the Live page a *site* is a server (`own` for this GAZE's cameras). While
sites are apart (the default, `DashboardConfig.sites.merged` false) each has a
heading (`siteHead`) and a layout of its own (`sites.tiles`; the own cameras
use the old `tiles`), in the order `sites.order`; `placeTiles` puts them below
each other. Merged, everything is one grid with `tiles`.

axum router → `auth` middleware (origin check, security headers: `harden`,
including the Content-Security-Policy `CSP`, whose script hash for the inline
theme script in `index.html` is worked out from the page at start) →
`check_access` (open paths, private-link keys, bearer token or session cookie,
`allowed()` role check, `camera_in_path()` camera check) → handler. Handlers
that take a camera **also** check `visible(&user)` (35 do). Admin-only
prefixes are listed in `admin_path()`. Reads are deny-by-default for
accounts that aren't administrators (1.0.30): a GET is allowed only when its
address matches an entry of `READS` (`route_matches`: `*` one part, `/**`
the address and below), each checked to show a restricted account only its
own cameras; the test `every_read_route_is_admin_only_or_listed` scans the
router and fails for a readable route that is in neither list.

The Alerts page asks for its list every few seconds with the `mark` of the one
it has (`GET /api/recordings?mark=`) and gets only what is new, changed or gone
since (`library::changes`; the whole list the first time, and when GAZE no
longer knows the mark or the account sees other cameras). It draws 60 cards,
more as you scroll, and makes a card again only when something on it changed
(`renderRecordings`, `cardSig` in `static/app.js`).

Static assets: `app.js`, `app.css`, `hls.min.js`, index page — gzipped once,
ETag, 304 (`pack`, `static_text`).

## Background workers (`job` in `main.rs`)

Each is started with `job`: a fault in it is logged and it starts again (`sync::keep_running`).

notifications (ntfy push and email, `notify.rs` + `mail.rs`: every channel switched on gets each message; Windows notifications, `desktop.rs`: alerts with one of the chosen kinds go to `nvr-data/desktop/alerts.json` with a 96-px picture, and the tray icon — in-process or the service's companion — polls it every 3 s and shows a balloon/toast whose click opens `#alerts?open=…`; after an alert, email can carry its video, cut from the recordings with `library::export_plan` + `ffmpeg::export_progress` into `nvr-data/tmp`; with `notify.email.collect_minutes` set, an email that may wait (not a warning, a test or the daily report: `mail::collects`) goes into `nvr-data/mail-queue/` instead (`mail::collect`; a later message with the same alert key takes its place, and a warning about that alert sent at once removes it, `mail::forget`), and `mail::run_collected` sends everything in one email once the first has waited that long — a numbered list, the pictures with the same numbers, the videos while it stays under 17 MB; a send refused for good goes again as text only, one refused for now is tried again 5 minutes later), housekeeping (retention), system monitor, cloud backup, **archive mover**,
watchdog sync, prebuilt time-lapse, finalize, discovery, identify, talk mixing,
notifications, health, MQTT, hooks, ONVIF events, voices, sound detection,
CLIP indexing, PTZ auto, RTMP restream, updates, first-install model download (`prefetch.rs`: while `nvr-data/models/.prefetch-pending` exists — written when the settings file didn't exist at start — it fetches faces & plates, sound, CLIP and every Piper voice as one task, with each module's own download function, then removes the marker). Work for each camera that wants it (sound detection, the camera's own alerts, live streaming) is started, stopped and tried again by `manager::each_camera`. The others have their own backoff;
work that can wait pauses for CPU (`load.rs`) and can be paused by the user
(System → Tasks).

Tasks (`jobs.rs`): `jobs::start` gives a handle that reports progress; dropping
it finishes the task. Work the user may stop calls `can_cancel` and then checks
`cancelled()` / `stop_point()` between steps, `stop_check()` from a thread, or
runs inside `unless_cancelled(…)`, which drops the work when asked (ffmpeg and
rclone are started with `kill_on_drop`, so they stop with it); each removes what
it left half made. `POST /api/jobs/{id}/cancel` (administrators) asks; the list
shows `cancelling`, then `cancelled`. Cancellable: video exports, time-lapses
(streamed: the download ends as failed), long-term time-lapse videos, Evidence
Locker ZIPs, daily summaries (through `synopsis::Progress::cancel`), video
shares, sharper alert pictures, the first-install model task (not tried again
until the next start) and downloads (`jobs::download`, the model and update
downloads). Background work that comes back by itself has Pause instead.
The page shows the tasks someone waits for (kinds `export`, `files`, `download`
but GAZE's own update, `scan`: `TASKBAR_KINDS`) in a bar like the update notice
(`pollTaskBar` / `paintTaskBar`, `/api/jobs` every 5 s, every 2 s while one shows);
clicking it hides that task's notice (kept per task in the browser), never the task.

## Page (`static/`)

`app.js` (every page: Live, Alerts / Recordings, Evidence, Insights, System,
Settings), `app.css`, `index.html`, `scene.js` (behind the sign-in box) and
`sw.js` (says so when GAZE can't be reached). One WebSocket for the status and live
JPEG, one per watched video stream.

What several places need is there once. Use it, don't write another:

* `openDialog(cls, html, closed)` makes a window. Esc and its `[data-x]`
  buttons close it, and however it is closed it leaves the page: what is in it
  is found by its ids, so one left behind would be found in place of the next.
  Once an answer has been waited for it may be closed: look in the window
  (`dlg.querySelector`, `dlg.isConnected`), not in the page.
* `drawSection(body)` draws the open Settings page. What it can't fetch it says
  ("This page can't be shown", *Try again*): drawn as if there was nothing, a
  save would lose what there is. After an answer, `drawnHere(body, section)`
  asks whether that page is still the open one.
* `axisMarks(a, b, view, most)` places the hours and midnights of both
  timelines by this computer's clock, in any time zone and when it is changed.
  `fmtTime`, `fmtDate`, `fmtAgo` and `isoDay` write times and days.
* `cam`, `camName` and `camCfg` find a camera by its id, `isAdmin` and `mayAct`
  say what the account may do, and `store` keeps a choice in this browser.

`tools/e2e/shared-parts.js` tries the first three.

Colours are tokens in `:root`, those of the day theme in one block under
`:root[data-theme="light"]` (the timelines' are `--tl-*`). `data-theme` is always
`light` or `dark`: `applyTheme`, and before anything is drawn a line in
`index.html`, work out what *Automatic* (👤 menu) means on this device.
`tools/audit/css_duplicates.py` fails for a rule written twice and for a colour
that is set nowhere.

**Sign-in scene** (`static/scene.js`, served at `/scene.js`, one of the paths open before sign-in in `check_access`): a canvas behind the sign-in box drawing four cartoon places (backyard, street, estate, office) by day and night, changing every 30 s. Actors come from per-place spawners and move along waypoints; detection boxes and the HUD follow them (the cameras on the buildings stay fixed). Colours are the `--sc-*` tokens in `:root` (the same in both themes, like a camera's picture). Some places carry learned-state tags (`stateTag`/`setState`: a gate or window open/closed) and the street a parcel that GAZE boxes as PACKAGE. A place may instead be shown as a 24-hour time-lapse (`mode` `tl24`: everything runs faster and the clock goes round, night from 18:00; the sun, moon and stars are drawn each frame where the clock puts them, `skyBodies`, instead of in the cached sky) or a long-term one (`tlyear`: one picture a day through the seasons, no actors). The backyard's lawn has a `mow` map: cells the mower has cut show a short-grass copy of the background (`bgMowed`, made at the first cut). Anything that must hide the night lights (which are drawn over the cached background) is a prop, not part of the background. It runs only while `#auth` is shown and the tab is visible; with reduced motion it draws one still picture. Nothing else depends on it.

**Live connections and access.** `check_access` (`web/access.rs`) lets a request in by a private link, an API token or a sign-in, and puts how on it (`Access`). What stays open was let in once, so it asks the same question again: the endless answers named in `goes_on` (moving pictures, sound, a camera's stream for another GAZE) are cut there by `Access::ended`, the three WebSockets (the page's status and pictures, smooth video, talking) have it in their loops. `Users::changes` wakes them at every change to an account, sign-in, token or link (`Users::look_again`); every 20 s they look by themselves, for what ends by the clock. That look is no activity (`Users::session_still`), so a picture left running doesn't keep a forgotten sign-in going. A camera's own video goes on while the account may see that camera (another GAZE may be recording from it); what shows several cameras ends when the role or the cameras change, because it took them over when it was opened. Downloads and videos being made end by themselves and are not cut. In the page, a refused request asks a second later whether this browser is signed out (`signInGone`: a new password brings a new sign-in); if so `showAuth` closes windows, sound and full screen, nothing asks or connects while it is up (`signedOut`), and a sign-in in one window brings back the others (`storage` event). *No activity* counts the mouse and keyboard of all windows of a browser together (`watchIdle`). Tested from outside by `tools/e2e/access-ends.js`.

**After an update every browser starts clean.** `index` marks the page with its build (`<html data-build>`). The first thing `app.js` runs (`wipeAfterUpdate`) compares it with the build this browser last ran (`localStorage` `gaze-build`); when they differ (or none is recorded but something of GAZE's is), it clears local and session storage, IndexedDB, Cache Storage, service workers and the cookies it can see, and calls `POST /api/auth/wipe` (open without signing in, but only with the page's `x-gaze-wipe` header): that ends the sign-in, expires both sign-in cookies and sends `Clear-Site-Data: "cache", "cookies", "storage"` (browsers honour it over https and on localhost; over plain http the page's own clearing covers storage and cookies, and every page file is asked for with its version anyway). It then reloads to the same address with `?wiped=<build>&from=<old version>`, which records the build (so a reload doesn't wipe again, and a browser that can't keep it wipes once per visit at most) and keeps What's new. A browser that never ran GAZE only records the build. Pages already open reload when GAZE restarts (`status.boot`), so they are wiped then. Test: `tools/e2e/update-wipe.js`.

Questions are asked in the page, never with the browser's `confirm` / `prompt` / `alert`: `askOk(text, ok?)` (yes / no; the yes button is named after the action, red for deleting), `askText(text, value, {password, current, ok})` (typed answer, `null` when cancelled; `current`: the account's own password, filled by password managers; `askPassword` asks for it before making a token or a Notifier download) and `askChoice(title, html, buttons)` (several answers). The exported case viewer (`src/case_viewer.html`) has its own small `ask()`.

Settings pages are grouped in `index.html`'s side list (`.side-h` headings); `SECTIONS` lists every page `#settings/<name>` can open and `SECTION_PAGES` the `render…` function of each. Two pages that share one side link (`SECTION_TABS`: GPU acceleration / Background tasks) are drawn under a tab strip, and `sideOf` says which link to highlight. `renderOverview` only reads what the page already has. People & vehicles holds the review of faces and plates (`renderReview`: New = the inbox, `inbox.rs`; To check / Confirmed / All = `/api/faces`); the old `#settings/faces` opens it. Each face group shows its best look (`FaceGroup.best`, the member with the highest quality) and each plate lists its alerts (`PlateGroup.alerts`); a picture opens the alert it is from and "N alerts" opens all of them, newest first (`openAlertsHere`: `GET /api/recordings?events=<ids>&cameras=`, where `events` keeps only those alerts and no recordings, still within the cameras the account may see), in the alert window over the page, ◀ ▶ through just those; closing it reloads the review. The Alerts page's 🆕 New faces & plates view does the same (`ibFace` / `ibPlate`); a Ctrl-click opens the `#alerts?open=` link in a new tab.

The camera window's tabs are `CAM_GROUPS` (each shows one or more `data-tab` parts; `camTabOf` finds a part's tab). What a page sends of a camera goes onto what is saved (`CameraConfig::with`), so a setting that the window doesn't show, or that an older page doesn't know, stays as it is, and a page that changes one thing sends only that; for a clone the window takes along what it doesn't show (`camKeep`). `tools/e2e/camera-window.js` opens and saves a camera with an unusual value in every setting. "Copy to other cameras" posts to `/api/cameras/{id}/copy`, which applies `CameraConfig::copy_parts_from` (`COPY_PARTS`) to each target and saves it through `update_camera`. "Copy from another camera" (also in a new camera's window) fills the same groups into the boxes (`fillCamera`), and nothing changes until the camera is saved; `copyDialog` is the window of both. A setting added to a group goes in both places: the camera window test compares what the two save.

Pop-out windows (Live → ⧉ Pop out, `newPopWindow` / `openPopWindow`): the page opened as `?win=<id>#live` (`POP`). `store` keeps that window's `group`, `pick-cams` and `tiles` under `pop-<id>-…` (`POP_KEYS`), so its camera choice and its layout (`currentLayout` reads its own `tiles` per view first; `saveLayout` writes there instead of the server's dashboard) are its own; `body.popout` hides the header and Groups… (the readings bar stays), `route` keeps it on `#live`, and a tile click fills the window (`wallSolo`). A double-click puts the whole window in full screen (`enterWall`) and back; its pictures stay the sub-stream unless Stream 1 is chosen; only a camera by itself is the main stream (`tileCtx`). `camTray` works here too: it ticks the cameras shown, and a click adds or takes away one (`choose`). The windows made are listed in `pop-list` (this browser, 40 at most) to open again, as pictures in their layout (`paintPopMenu`, `popPicture`); a window updates its name there and in its title (`popNoteView`), and one that is given a group or site leaves what it showed before as an entry of its own. `wipeAfterUpdate` keeps the `pop-` keys. Same session and camera permissions as the page. Groups are the saved sets of cameras: `paintPopMenu` lists them above the windows (`groupTiles`, `openGroupWindow`), ✎ opens `openGroupDialog(id)`, *Save a set of cameras* and 💾 make a group.

**Layouts** (`openLayouts`): `layoutRooms` gives the rooms to fill (`screen`, and the page in this window), `layoutsFor(n, W, H)` the layouts for them, the fullest first: the ready-made `LAYOUTS` and those `fillings` finds (n squares on the 12-column grid that together fill it, tried one by one with a limit), mirrored too. `gridIn` fits a grid into a room, on the page, in full screen and in the little pictures alike; it may make pictures up to `STRETCH` wider or taller than 16:9. What is saved is the same tiles as always.

The top bar's **Insights ▾** (`#ins-btn`, `#ins-pop`) holds Statistics, Storage, Summaries, Heat map and Plan; its menu sits outside the scrolling `nav`. A button that opens its own popover and stops the click calls `closeOtherPops`. Choices kept in the browser (colours) are in the 👤 menu only; live view is always smooth video where the browser can play it (`liveVideoOn`; the data saver and the pictures-only choice were removed in 1.0.44).

Settings search reads `static/settings-index.json` (served at `/settings-index.json`, loaded on first use): every setting's name, page, camera-window part and the words of its help, hint and choices. `tools/e2e/settings-index.js` builds it by opening every page and camera tab (settings the test install can't show are in its `EXTRA` list), and CI fails when a setting on the pages is missing from it, or one in it is no longer on the pages. Section `menu` is the 👤 menu; `SEARCH_ALSO` holds other words for the same thing.

A settings page up to about a sixth taller than the window is shown smaller (CSS `zoom` on `#settings-body`, down to `SET_FIT_MIN` = 0.84) so it fits without scrolling (`fitSettings`, run on resize and, through a MutationObserver, whenever the page changes); taller pages scroll at full size, and phones, the logs and pages with a paint surface open are left alone.

Settings pages save through one bar (`SaveBar`, `wireSaveBar` in `app.js`): each card's Save button (a `.primary` or submit button labelled Save) is hidden and covers its card plus the cards just before it without a Save of their own (`data-own` keeps a card out, `data-nosave` a control: this browser's own choices). A part counts as changed once something in it was changed by hand and its fields differ from when it was drawn (or a canvas was painted, an on-screen item dragged, or a button marked `data-touch` pressed, such as a painter's Clear). The bar's Save runs each changed part's own handler in turn and stops at the first error message; `route` asks before leaving a page with changes, and the background refresh of the settings doesn't redraw it meanwhile.

Live sound (`warmSound` / `startSound` / `playSound`): opening a camera
(or hovering its sound button) starts its MP3 stream muted, fed to the
`<audio>` element through Media Source in small pieces (old sound trimmed);
the sound button only unmutes and jumps to the newest sound, so it starts in
about 0.1 s (about 1 s if not prepared). A 60 s timer stops prepared sound
nobody turned on; cameras with no sound (`has_sound` in the
status) prepare nothing.

Playback: a recording plays as the file itself (HLS by byte ranges, `hls.rs`); converted on the fly by `play_converted` only when the browser can't play its format (`noNativePlayback`, until the page is loaded anew: a stream is marked only when the file never showed a picture, and never when it is H.264 or H.265 the browser plays, `playsHevc`). (1.0.9–1.0.11's playback quality choice was removed: a saved level kept every recording converted, and the few conversion slots, `CONVERSIONS`, are shared by every camera.) A decode error after the picture has shown is damage in the file, not a format the browser lacks: the player reopens it a second further on (`Player.skipDamage`, at most five times per video) instead of converting.

Phones (`max-width: 760px`, `narrow()` in `app.js`) are view-only: for watching live, reviewing alerts and recordings. The header becomes a bottom tab bar (Live, Alerts, Recordings, Cameras, on Recordings the day, More). `barTabs` names the *Cameras* and day tabs (`#cam-tab`, `#day-tab`) after what is chosen; they open the same menus as the buttons on a computer (`#cam-pick-menu`, `#f-cams-pop`, `#f-date-pop`) as a sheet above the bar (class `sheet`); *More* is the account menu (`#um-pop`) cut down to what a phone needs: a phone-only part (`.um-more`: Summaries, Evidence, Home / Away / Night), the colours and Sign out (the insights and System pages, the password, two-step, Windows Notifier and the role line are left to the computer). Settings shows a note instead (`phoneSettingsNote`: "changed on a computer", with *Open settings anyway* remembered in `sessionStorage` for the tab); behind it `#settings` with no section shows the section list (`.set-index`), a section has `‹ Settings` (`#set-back`). Hidden on phones (CSS only; the server's permissions are unchanged): layout editing, groups, the stream and AI-box switches, full screen, list tools (View, Refresh, time-lapse video, the badge key), updates, delete footage, API tokens, restart, and on alerts Delete, Add to case and Mark new. The readings bar, the update bar and the tasks bar are hidden. Wide tables scroll inside themselves. A camera's own page keeps sound, talk, snapshot, its recordings and the notifications choice (stream, motion and AI-box switches, Edit, the details list and Pause recording are hidden; *Resume recording* still shows for a paused camera). Alerts: no page title (the tab bar names the page); which alerts, the cameras and the day on one row (the day button is just 📅, outlined when a day other than the last 24 hours is chosen: `.set`), *Dismiss all new* under it while there are new ones, then the kinds in a row that scrolls sideways.

**An opened camera on a phone held upright** (CSS `(max-width: 760px) and (min-height: 501px)`, `uprightPhone` in `app.js`) fits one screen too: name and notifications on top, the picture, the timeline (small: `#cam-tl`), the camera's controls, one row of buttons, and its alerts in the room left (a list, or a row of pictures to swipe where that is under 170 px: a container query). The controls are the same `.ptz-ov` panel that is on the picture everywhere else: `dockControls` moves it to `#focus-dock` and back for full screen or a phone turned sideways. The `#focus-talk`, `#focus-say` and `#focus-siren` buttons are hidden there, being in the panel. While a recording plays only its talk buttons show, and its own buttons are one row between the picture and the timeline (`Player` option `below`, for every screen without a mouse: `touchOnly`; there `buildInlineBar` puts nothing on the picture).

**Recordings on a phone** fits one screen with nothing to scroll (`#rec-timeline.ph`): nothing at the top (the cameras and the day are in the tab bar), the videos in a grid (`layoutTlVideos`: 1, 2, 3 or 4 columns by count), the vertical timeline (`tlVertical()` is always true on a phone, merged into one lane, `tlMerged`), and one row of buttons (play, previous / next alert, speed, zoom out / in, Live). The timeline moves under a fixed line half way down (`PH_AT`; `drawVTimeline` sets `tl.winStart` from `tl.T`, `drawVHead` redraws when they drift apart, the line's label is `phWhen`: the time, with the day when it isn't today); later than now is hatched (`.vfuture`). How far every camera shown is loaded is drawn from the line on, and said beside it (`loadedTo`, `paintAhead`); Pause pressed on a phone (`tl.fill`) goes on loading up to `tlFillGoal` seconds, for three minutes at most, where any other pause stops loading. Its gestures are in `wirePhoneTimeline` (the desktop handlers of `wireVTimeline` step aside on a phone): drag to move, a flick carries on and slows down (friction `0.997^ms`), two fingers pinch to zoom (`tlZoomStep` per ×1.35 change in their distance), a tap glides to that moment (260 ms), a tap on an alert picture opens it (a stack opens the picker), a tap on a ◆ opens the state change. Letting go shares the desktop's steps (`tlLetGo`: load, play from there, or go live when at now). Earlier is at the top, as on the computer.

**The display in saved videos** (`osd.rs`). `Osd` writes the camera's name, text and clock as subtitles (one line a second, from `ExportPlan::starts`, the time each piece begins) and `ffmpeg::export_progress(…, osd, …)` draws them with the `ass` filter, which re-encodes. A click on an alert's own video (`drawnDownload` in the page, caught for every such link) makes it as a task with a notice (`ExportStart::file`); `?plain=1` is the file as recorded. Used by the download window (`ExportStart::osd`) and, with `display.osd_videos`, by `web::with_display` (alert files with `?download`, `GET /api/export`; at most 10 minutes, else as recorded) and `notify::alert_clip`. Never for recordings, the backup or cases. Re-encoding trims with `-copyts` and `trim`, so a cut is exact and the clock right.

**Full screen** nests: the page (`#app-fs`), Live's grid (`enterWall`) and one picture (`goFullscreen`) can be on top of each other, and the browser takes no clicks outside the topmost, even when that isn't shown. So never ask for one and leave another in the same step (going in takes a moment), check for the element you mean rather than for none at all in `fullscreenchange`, and see the guard at `leaveWall`. Live stays in full screen until *Exit full screen* or Esc (`leaveFullscreen`, out of every level but the page's own): a double-click goes from the cameras to one (`fsCamera`) and back (`fsOverview`); a pop-out window does it with `wallSolo`.

**An opened camera** (`showLive`, page and full screen alike). Every live picture gets its controls from `cameraControls(surf, c)` (turning, zoom, presets, talk, say, siren), placed and sized by `wireControlsPlace` (remembered per camera in `ptz-pos`, as shares of the picture; at first left, half way down). `camTray` is the side tray with all cameras in their fixed order (the opened one outlined; one column or two, `cam-tray-wide`): one element, moved into `#focus-surface` for full screen and back to `body` after (`follow`, also called when another camera is opened); it streams stream 2 only for the pictures in sight, and `body.tray-on` gives it room of its own. In Live's full screen (`wall`) a click enlarges a camera (`wallSolo`). It comes when the pointer rests in the last `NEAR` (80) pixels: with another monitor on the right nothing stops the pointer at the edge itself. Changing the camera in full screen rebuilds the bottom panel (`rebuildFsBar`; the timeline element itself is lent and given back, `fsLent`). On its timeline `camTl.playAlert` plays the clip, and `Player.following` finds what goes on after it. `camTl.prefetch` waits for a steady live picture before it loads the time-lapse of all that is in view.

Controls (1.0.30) are the same on every page: the wheel moves a timeline, Ctrl (⌘) + wheel or a pinch zooms it about the pointer (`wheelTimeline`, used by the Recordings timelines, `tlWheel`, and the camera view's) or zooms the picture under the pointer (`digitalZoom`; zoomed in, the wheel alone moves around it; a pan/tilt/zoom camera's wheel zooms the camera otherwise). A double-click on the Recordings timeline opens that camera there (`tlDblOpen`, `tlOpenAt`), on a picture full screen; a learned state's ◆ (across or down) opens just that camera from before the change (`tlOpenState`, `stateLead`, `StateMark.every`); on the camera view's timeline it plays that camera from there (`camTl.playAt`). Keys on Recordings: Space, ← →, `,` `.`, + −. The ⌨ buttons list what works where (`controlsPanel`, `CONTROLS`). A click that must not fire for a double-click goes through `singleClick`. Fingers (`digitalZoom`): two zoom the picture, one moves it when zoomed, a double tap shows all of it, else opens or closes the camera as a double-click does (made from two taps where the browser sends none); the side tray is moved with a finger or dragged with the mouse (`camTray.wireDrag`).

**What is written on the live pictures** can be hidden in one browser: *On screen* (`osdMenuHtml`, `OSD_VIEW`; `localStorage` `nvr-osd-off`) puts `osd-no-<kind>` on `body`, and the CSS hides `[data-osd]` of that kind on Live and an opened camera. The server's display settings are unchanged.

**A right-click on a live picture** (`contextmenu` handler beside `saveSnapshot` in `app.js`) is one menu for tiles, full screen, pop-out windows and the opened camera, made with `popMenu` like the timelines'. Its stream choice is `switchStream` (per camera, separately for "among others" and "opened": `stream-pref` in the browser).

**From one camera to the next, nothing stays behind** (`app.js`, checked by `tools/e2e/switching.js`). One picture on the page serves one camera after another, and answers, pictures and connections arrive late. So whatever ends lets go of everything it had: `stopFocus` (also when the Live page is left), `LiveVideo.hangUp` (the connection, and the one waiting to be made), `hideSprite` / `wipeSprite` (a time-lapse picture still on its way must not show itself again), `unparked` (the still that stands in while a video is let go of). And whatever waits for an answer checks afterwards that it is still wanted (`loadTimeline.n`, `playItem.n`, `camTl.id`, the question asked in `fetchRecordings`). `parkVideos` leaves videos fed by a script (`blob:`) alone: they can't be put back by their address.

**Fast playback that can't keep up** (Recordings, 4× and more). `lapseCheck` looks at each camera's video every 400 ms: with no picture, or under half a second of playing loaded, two looks in a row, the camera plays its time-lapse pictures (`el._lapse`, class `lapse`, drawn by `lapseFrame` as the playhead moves) while its video rests. The video is tried behind it after 20 s, then less often, three times at most, and comes back after six good looks; pausing, moving on the timeline or another speed starts afresh (`tl.fastAt`). Without time-lapse pictures the video goes on as it can. Test: `tools/e2e/fast-playback.js`.

## Updates and installation (Windows)

Version numbers started again at 1.0.0 (December 2026), the first public release; the development builds before it were numbered 0.5 to 1.7.50, and the version numbers in these notes and in the code's comments from before then refer to those builds (their changelog is in the git history of `CHANGELOG.md`). A copy of GAZE from before 1.0.0 doesn't update itself to 1.0.0 (its number is lower): install it once by hand.

The repository was renamed from `impulsenz/NVR` to `impulsenz/Gaze` in December 2026. GitHub forwards the old address: `update::check` follows a `releases/latest` answer that points at another repository (`moved_repo`, up to three steps) and downloads from there; the watchdog's client follows redirects anyway. Builds before that fix stopped at the forwarding and reported "no releases yet".

Uninstalling (`uninstall.rs`): Windows' Installed apps runs `GAZE.exe --uninstall --dir … <settings>` (`by_windows`), which asks in a window of its own (Windows Forms through PowerShell; no page, no sign-in, GAZE needn't run), closes the running GAZE through its tray window (`tray::close_running`) and calls `uninstall::start`. Settings → About → Uninstall GAZE asks the same on the page (not when GAZE runs as a service, which may not remove itself). `What` says what goes besides the program: footage, settings, evidence; all three remove the data folder whole. `start` removes the service (elevated), then hands a list of paths (`removal`, never a folder the user chose whole: each camera's own folder, its parent only if empty) to a PowerShell clean-up that waits for GAZE to exit and tells the user when it is done. `--quiet` with `--delete-footage`, `--delete-settings`, `--delete-evidence` asks nothing. `tools/e2e/program.js` does it for real on Windows, through the window too.

Installing (`launch.rs`): a downloaded `GAZE.exe` copies itself to `%LOCALAPPDATA%\Programs\GAZE` and starts from there; it puts GAZE in the Start menu and on the desktop, and the shortcut (`GAZE.exe --open`) opens the page, starting GAZE first when it isn't running. Settings → About → Create a desktop shortcut (`POST /api/desktop-shortcut`, administrators) puts it there again; a service puts it on the desktop all accounts share.

Releases on GitHub (`release.yml`, Windows only): `GAZE.exe`, `GAZE-Watchdog.exe`, `GAZE-Windows-Notifier.exe` (+ `.sha256` each) and `GAZE-Watchdog.version`. With a release key (the `GAZE_UPDATE_SIGNING_KEY` secret and `GAZE_UPDATE_PUBKEY` variable, UPDATES.md) each `.sha256` also gets a `.sha256.sig` (Ed25519), and builds made with the key install only what it signed (`signing.rs`, shared with the watchdog; `update::checksum` for GAZE and the notifier). Without one, nothing is signed and the checksum alone is checked. The watchdog has its own version (`VERSION` in `src/watchdog/main.rs`, raised only when the watchdog is changed on purpose) and updates only when that file differs from its own.
Settings → About → Updates shows only ⟳ Check for updates until it is pressed (or the daily check found a new version). **Other versions…** asks GitHub's API for the release list (`update::releases`, `/api/update/releases`, only when pressed: the API allows 60 requests an hour) and installs the chosen tag, older or newer, through `install_version` → the same `install_from` download, checksum and signature path as an update (`can_install` checks the tag first). Going back to an older version keeps the settings file; that version ignores settings it doesn't know and forgets them only if settings are saved in it (the page says so).

GAZE updates itself (`update.rs`). The downloaded program is run once first
(`try_out`: `GAZE.exe --check nvr.toml` must start, read the settings and say
its version within a minute), then changes places with the running one
(`swap_in`), and GAZE restarts. `nvr-data/update.json` notes which program it
replaced: that one stays until the new one has worked for a day, and
`went_back` (asked at every start) puts it back when the new one has ended
badly three times before it ran for ten minutes; it isn't installed by itself
again then. Both from 1.0.55 on: an older GAZE updating to it tries nothing, an
older version installed with *Other versions…* can't be asked. A release is
published only once the Quality checks have passed on Windows (`release.yml`
runs `quality.yml` beside the build). The watchdog updates
itself (`watchdog/main.rs`) or on request from GAZE's page. Every open page
reloads when the server's boot id changes.
