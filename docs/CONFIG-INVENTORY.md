# Configuration inventory

**Where a setting lives.** Settings are one TOML file (`nvr.toml`) parsed into
`src/config.rs` (`Config` and the structs in it; `tools/audit/config_usage.py` counts them). There are
no environment-variable settings for the program itself; a few variables
exist for tests and the build (`GAZE_UPDATE_REPO`, `GAZE_UPDATE_WEB`,
`GAZE_UPDATE_API`). The watchdog has its own file
(`nvr-data/watchdog/settings.toml`, 20 settings, edited from Settings →
Watchdog). Per-browser preferences (theme, layout, picture size, timeline
orientation …) are in the browser's `localStorage` through `store.get/set` in
`app.js` and are never sent to the server. Since 1.0.45 they last until the next
update only: each update wipes this browser's data for GAZE and signs it out
(`wipeAfterUpdate`), so they start again from their defaults.

**Secrets in the file.** On Windows, passwords, tokens and addresses holding a login or key are written sealed (`secrets.rs`, DPAPI machine scope: `gaze-sealed:1:…`) and opened when the file is read (`Config::from_toml`); GAZE's backup is written from memory, so it's portable.

**How a setting flows.** page form → `PUT /api/settings` (or
`/api/cameras/{id}`) → `manager.rs` (`update_settings`, `update_camera`;
`validate()`, `check_urls()`) → `Config::to_toml` → file → running parts read
`mgr.config()` (a cloned snapshot) → anything that needs a restart is in
`CameraConfig::needs_restart`; the rest applies live. Of a camera only what is
sent changes (`CameraConfig::with`): a page can send one setting, and what the
camera window doesn't show stays as it is.

**Compatibility rules.** Unknown keys in a settings file are ignored
(`#[serde(default)]`), so removing a setting never stops an old file from
loading; but removing one *silently drops the user's value* — do it only with a
migration in `Config::migrate` and a note in the changelog. Validation runs at
load (so keep it permissive) and, for stream addresses, additionally when an
address is entered (`stream_url_ok`).

## Settings only the page uses, and removed ones

Every setting is used somewhere: `python3 tools/audit/config_usage.py` fails for
one that isn't (in CI).

* **Used by the page alone** (GAZE keeps it for the page): of the on-screen
  display, `show_status`, `show_detections`, `show_states`, `states_corner` and
  `show_fps`.
* **A label:** a camera's `brand`, the id of its entry in
  `static/camera-brands.json`. An id that entry had in an older version is in its
  `was`; one the table doesn't know is shown and kept as it is.
* **Removed in 1.0.5:** `live.preload_hd_streams` ("Keep HD streams ready in the background"; a file that has it still loads, the value is ignored and dropped on the next save).
* **Removed in 1.7.43** (beta: old settings files lose these values, nothing
  else): the one-off upgrade markers `tts.phrases_version`,
  `storage.files_version`, `detect.defaults_version` and their migrations; the
  pre-0.6.50 package box `detect.package_area` and `zones.watch_items`;
  `record_mode = "scheduled"` (0.2 files: no longer load);
  `display.fullscreen_corners` (the buttons are always top right);
  `dashboard.fullscreen_tiles` and each group's `fullscreen_tiles` (never used).
* **Removed earlier:** `cloud.offload`, `cloud.local_hours` (1.1.5).

## Where to look

| Area | Struct | Applied in |
|---|---|---|
| Server (listen: the plain port, which since 1.0.53 only answers this computer and sends other devices to https, `web::https_only`; `https_port`: how GAZE is opened, always on since 1.0.53, an older file's 0 (off) or the plain port becomes 8443 (8444 when the plain port is 8443) in `Config::migrate`; https certificate, ffmpeg path, update repo; signing in: `remember_days`, `idle_minutes` (0 = never), `admin_idle_minutes` (5; absent in old files = 5)) | `ServerConfig`, `UpdateConfig` | `main.rs`, `tls.rs`, `update.rs`, `users.rs` (`idle_minutes_for`) |
| Other GAZE servers (`remotes`: address, token, name, `trust_own_cert`; since 1.0.58 `id`, given by `Config::name_servers` in older files, and `hidden`: cameras there that were taken off here, empty in older files; `cameras`, an older file's choice of cameras, is still kept to) and how the Live page shows them (`dashboard.sites`: `merged`, off = each site under its own heading, `order`, `tiles` per site; absent in older files = apart, the own cameras first) | `RemoteServer`, `SitesView` | `remote.rs`, `app.js` |
| Long-term time-lapse (`longlapse`: camera, time, on) | `LongLapse` | `longlapse.rs` |
| Storage (folders, retention, limits, time-lapse; how long downloads are kept: `downloads_keep_days` 7, `downloads_max_gb` 20; `keep_awake`: ask Windows not to sleep while a camera is set to record and the computer is plugged in, on, absent in files from before 1.0.55 = on). The footage's keep time (`retention_days`, a camera's own, or deep storage's) also bounds the record of learned-state changes, heat maps, push-to-talk sound and floor-plan walks (`storage::others_kept_from`); `alert_retention_days` bounds the parcel log | `StorageConfig` | `storage.rs`, `picturelog.rs`, `downloads.rs` (`Manager::housekeeping` → `downloads::tidy`, `Manager::tidy_others`), `awake.rs` |
| Cameras taken out of the settings whose footage is still kept (`removed`: id, name, folder, keep times; no setting: GAZE writes it when a camera is deleted and drops it when nothing of it is left; absent in files from before 1.0.55 = none) | `RemovedCamera` | `removed.rs`, `storage.rs`, `archive.rs`, `space.rs` |
| Deep storage | `StorageConfig.archive` (`ArchiveConfig`), `CameraConfig.archive_*` | `archive.rs`, `Config::archive_for` |
| Backup | `CloudConfig` (`service`: "google" / "onedrive" for Connect, empty = the folder / FTP / rclone `remote`; `token`: the account's sign-in, sealed, kept with its service; `account`: who signed in; `google_app_id` / `google_app_secret` / `onedrive_app_id`: app IDs when not built in — all 1.0.26, empty in older files = as before; 1.0.57: `what` ("ai", "motion", "recordings"), `kinds` and `cameras` (empty = all), `quality` ("hd", "sd"), `older`, and `since` / `since_place`, when it was turned on for this place: `Config::migrate` makes `what` from `upload` and sets `older` for a backup that was on; `upload` is still written, for older versions; 1.0.58: `keep_days` (0 = for ever) and `limit_mbps` (0 = no limit), both 0 in older files = as before; 1.0.63: `make_room` (delete the oldest copies for new ones) and `max_gb` (0 = all the space there), both off in older files = stop when full, as before) | `backup.rs`, `cloud.rs`, `cloudlink.rs` |
| Cameras (stream, recording, detection, PTZ, privacy, audio) | `Config::private` (cameras switched to private by hand: id → `PrivateBy` {`by`, `at`}, absent = none; no page saves it, only `Manager::set_private`), `CameraConfig` and children (`mode_use`: what it does at home / away / night, `norecord` or `private`, absent = as always; `detect.confidence`: how sure the AI must be of each kind, absent = `detect.min_confidence`, the one number for all kinds before 1.0.71; `set_clock`: its clock kept on this computer's time, `camclock.rs`; off, also in files from before; `stream_saved`: each live-streaming service's own address, kept while another is in use; 1.0.25, empty in older files; sealed like `stream_url` by its field name) | `manager.rs` → `recorder.rs`, `relay.rs`, `detect.rs` … |
| AI | `AiConfig` (`device`: graphics card (DirectML) or processor; `accelerator` and `openvino_device`, which Windows never used, were removed in 1.0.54 and are dropped from older files on the next save; the models: `builtin_model` may also be `hf:owner/name` or `url:https://…`, `search_model` the picture model for description search, `states_model` the sharp one that learned states, your own things and parcels use beside the one built in ("" = the recommended one, absent in old files), and `added_models`, the models you added to the lists, absent = none; the lists are `models.rs`), per camera `DetectConfig` (`hd_check` and `hd_frames`, a second look in full quality, were removed in 1.0.66 and are dropped from old settings files; incl. `package_left_seconds` / `package_taken_seconds`, Settings → Parcels, absent in old files = 60) | `ai.rs`, `infer.rs`, `detect.rs` |
| Graphics card (Settings → Performance & tasks) | `HardwareConfig` (`auto`, `hwaccel` and `encoder`: Windows' own, `HWACCELS` / `ENCODERS`; one that Windows doesn't have, in an older file, is reset by `Config::migrate`, 1.0.54; `device`, which Windows never used, was removed then), `gpu_substreams`. (`balance`, work moved off a busy graphics card, was removed on request in 1.0.63: an older file that has it still loads) | `ffmpeg.rs` |
| Live view and display | `LiveConfig` (`fps`, `hd_fps`: still pictures only; 0 = the camera's own rate, the default since 1.0.70, left out of the file because older versions can't read a 0; a saved 5 / 15, the defaults before, was moved once by `Config::migrate`), `DisplayConfig` (`osd_videos`: the display drawn into downloaded, shared and emailed videos; off), `OsdConfig` (`detections_corner`: where the live AI badge sits, "tc" top centre since 1.0.21; moved there once by `Config::migrate`; `show_states` / `states_corner`: the camera's learned states on the live picture, on at bottom centre by default since 1.0.25, absent in older files = that default), `ViewConfig`, `DashboardConfig` | page (`app.js`) and `live.rs` |
| Settings changes already made | `Config.settings_version` (0 in old files; 1 and 2 = the AI badge moved, 3 = still pictures at the camera's own rate): `Config::migrate` makes each one-time change once, so a later choice isn't undone | `config.rs` |
| Modes | `ModesConfig` (each `ModeConfig`: `notify`, `cameras`, and `respond` — what cameras with two-way audio do when a person is seen: "" nothing, "say", "siren"; absent in old files = nothing); `presence` (`devices`: phone addresses watched on the network, `away_minutes`: 15; absent in old files = no phones) | `notify.rs`, `manager.rs::privacy_watch`, `siren.rs::respond`, `presence.rs` |
| Notifications (ntfy + email), MQTT, webhooks, voice, siren | `NotifyConfig` (`enabled` = the phone (ntfy) only; email has `email.enabled`; `per_camera`: the notification table — camera id → `ChannelKinds` {`phone`, `email`, `windows`}: the kinds each channel is told about ("person", "vehicle", "dog", "cat", "sound", "event" for what Home Assistant told of, "known" for the chosen known people, "unknown" for a person whose face isn't a named one; "doorbell" was removed in 1.0.19 and "bicycle" in 1.0.21 by `Config::migrate`, also from `objects` and `desktop_kinds`); absent in old files = filled by `Config::migrate` (1.0.18) from `objects`, `cameras` and `desktop_own`/`desktop_kinds`, so nothing changes; a camera without a row follows those (`NotifyConfig::kinds_for`); a camera with nothing ticked is told nothing, parcels and the daily report included (`camera_told`). Since the table, the page saves `objects` = the kinds ticked anywhere (+ "package", the Parcels switch), `cameras` = [] and `desktop_own` = off: what a camera added later starts with. `states`: learned state id → `Channels` {`phone`, `email`, `windows`}, the channels told when it changes; absent in old files = empty, and a state not listed follows its own `notify` switch (phone + email, `states::channels_for`). `known`: ids of known people/vehicles that notify where "known" is ticked (empty in old files). `.email`: `EmailConfig` (`hd_clip`: email the alert's video afterwards, absent in old files = on; `collect_minutes`: collect email notifications for this many minutes and send them in one email, `mail::run_collected`, absent in old files = 0, each at once — warnings, tests and the daily report never wait), `.digest`: `DigestConfig`; `desktop`: Windows notifications from the tray icon, off in a new install since 1.0.53, absent in an older file = on (`desktop_in_old_files`); `desktop_own` + `desktop_kinds`: Windows's own cameras and kinds from before the table (read only for cameras without a row); `parcels`: `ParcelNotify` — `left` / `taken` / `unsure` and the channels `phone` / `email` / `windows`, absent = all on; parcels are only told when `objects` holds "package"), `MqttConfig` (`enabled`: the broker only, off unless ticked; the GAZE integration for Home Assistant needs nothing of it, but follows `states`, `plates`, `faces` and `events`; `states`: send learned states, `live`: a picture a second, `plates`: the number plates in the picture, `faces`: who is there, by face, all absent in old files = on; `notify`: phone notifications also to `<prefix>/notify`, off unless ticked; `events`: `HomeEvent` {`name`, `cameras`}, what Home Assistant tells of and which cameras make an alert of it, absent = none), `ShareConfig` (`[share]`: `port`, 8554: each camera as an RTSP stream for Home Assistant and others, always on since 1.0.74; `anyone`: other programs may watch too, without signing in, absent in old files = off; `enabled` in older files is ignored; 0 = no streams, for tests), `Webhook`, `TtsConfig` | `share.rs`, `notify.rs` (`send`: every channel switched on, the email maybe collected; `send_now`: never collected; `kind_wanted`/`tells_known` per channel; `NotifyConfig::phone`, `to_phone`, `delivers`), `mail.rs`, `digest.rs`, `mqtt.rs`, `hooks.rs`, `tts.rs`, `siren.rs` |
| Learned states (not in `nvr.toml`: their own data file `states.json`) | `states::State` (`mask`: the painted area, "160x90:" + run lengths, absent = the whole `region` box; `Example.full`: the camera's whole picture `<t>.full.jpg`, absent in older examples, which can then only be cut to an area inside their own) | `states.rs`, `web/states.rs` (`/api/states`), `mqtt.rs` |
| Your own things (not in `nvr.toml`: `things.json`, as `states.json`) | `states::State` with `object` (the kind of detection), `cameras` (empty = all) and `quiet` (names not to notify about; none) | `things.rs`, `web/states.rs` (`/api/things`) |
| Daily summary (`[summary]`: schedule on/off, time, hours covered, cameras, kinds of object, video length, speed, days kept; videos in `nvr-data/synopsis/`) | `config::SummaryConfig` (defaults: off, 06:30, 24 h, all cameras, person/vehicle/dog/cat, 60 s, 2× speed, 30 days; absent in old files = defaults; `objects` may only hold those four (`synopsis::SUMMARY_KINDS`): other kinds in older files are skipped, `wanted_kinds`) | `synopsis.rs`, `web/insights.rs` (`/api/summaries*`, `/api/cameras/{id}/synopsis*`), Settings → Daily summary |
| Heat map (no setting: always logs; `nvr-data/heat/`, 30 days) | `heatmap::KEEP_DAYS` | `heatmap.rs`, `detect.rs`, `web/insights.rs` (`/api/heatmaps`) |
| Floor plan and following people (not in `nvr.toml`: `plan.json` (incl. walls, icon sizes), `plan.jpg`, `tracks/`) | `plan::Plan`, `plan::Tuning` (off by default) | `plan.rs`, `tracks.rs`, `geo.rs`, `web/insights.rs` (`/api/plan*`) |
| Watchdog | `settings.toml` | `watchdog/settings.rs` (shared); written by `watchdog_ctl.rs`. The program, its arguments and the service name only by hand (`watchdog_ctl::checked`) |
