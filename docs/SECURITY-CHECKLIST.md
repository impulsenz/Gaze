# Security checklist

Run through this when a change touches routes, accounts, files, processes or
the page. Findings and history: `AUDIT-2026-11.md` (section E). Still open: S8, SIG-1 and
X-1 in `TECH-DEBT.md`.

## Every new or changed route

- [ ] Which roles may call it? Add it to `allowed()` in `web/access.rs` (admin-only
      is the default for anything that isn't a read). A read (GET) is
      admin-only too until its address is listed in `READS`: list it only
      once it shows a restricted account nothing of other cameras
      (`every_read_route_is_admin_only_or_listed` fails for a GET route in
      neither `READS` nor `admin_path()`). Confirming faces is a
      per-account permission instead (`User::faces`, on by default;
      `faces_path()`): only teaching a face and naming a new person, and
      `known_learn` still checks the camera.
- [ ] Does it take a **camera id** (path, query, body, or inside a case/alert)?
      The central `camera_in_path()` covers path shapes only. The handler must
      also call `visible(&user)` — and a test in `camera_ids_are_found_in_every_camera_path`
      style must name the shape. A restricted account must never read, change
      or delete anything of a camera it can't see (evidence cases and alerts
      included).
- [ ] File names from the client go through `valid_component` /
      `storage::resolve` (never `dir.join(name)` on raw input).
- [ ] No shell strings: processes get an argument list.
- [ ] Anything shown back to the page goes through `esc()` in the page, or
      `textContent`; never raw into `innerHTML`.
- [ ] No inline event handlers (`onclick="…"`, `onerror="…"`) or
      `javascript:` links: the Content-Security-Policy (`web/access.rs` `CSP`)
      blocks them. Bind handlers in `app.js`; for `<img>` failures use
      `data-err="hide"` / `"drop"`. A new outside host the page talks to
      (fetch, WebSocket) must be added to `connect-src`.
- [ ] Responses don't contain passwords/tokens (`mask_url`, `has_password`). The one exception is `POST /api/auth/notifier`: the GAZE Windows Notifier download carries a new access token of the signed-in account, by design (it is that account's own, listed under its tokens and removable).
- [ ] `GET /api/desktop/alerts` and `/api/desktop/pic/{name}` filter by the account's cameras (`desktop::for_viewer` / `picture_for_viewer`; a notification of no camera only for accounts that see all); a picture is served only if it is listed, never by a path.

## Anything that reaches ffmpeg, go2rtc or a URL

- [ ] Stream addresses: `config::stream_url_ok` (streaming schemes only); the talk address may also be a Tapo speaker, `config::talk_url_ok` (`tapo://…`, only ever opened by `talk::Talk::open`, never given to ffmpeg or go2rtc).
- [ ] Live video streams (`share.rs`): the addresses (`/api/streams`) are for
      administrators only, as an address goes on working when an account ends.
      A stream's key opens `/live/{id}/stream.ts` of its camera, from this
      computer, and nothing else (it crosses the
      network unencrypted, so it isn't the key of the camera's private link).
      Keys stay out of the log (`Job::secret_names`). Unless
      `share.anyone` is ticked, an address isn't enough: the port lets in
      only the computer that asks for the addresses with a good API token
      (`share::may_watch`), and what is open ends with that token.
- [ ] Home Assistant's web socket (`/api/home/ws`) carries out commands, so
      it is for administrators only, and closes when their access ends or
      changes. An administrator can be limited to some cameras too: nothing
      of the others goes over it, either way (`home::unseen`). No template or code goes over it, only values.
- [ ] API tokens are made by administrators only. One made for Home Assistant
      (`only_home`) opens just `access::HOME`: reading, never a setting, an
      account, or a deletion. A new address the integration needs goes on that
      list; a test checks that everything else is refused.
- [ ] Whoever may publish on the MQTT broker can make a camera private (it then
      doesn't record), sound its siren, move it and speak through it: the
      broker needs a login of its own. The camera's picture, its log and the
      log say that Home Assistant did it. Nothing over MQTT deletes footage or
      changes a recording setting. On the page it is for operators
      (`/api/cameras/{id}/private`), for their own cameras.
- [ ] Other GAZE servers (`/api/remotes/**`) are for administrators only, and no answer has their token. Their cameras are cameras here, so the camera check covers them; `status` names a site only to who may see a camera of it, and layouts leave out cameras the account may not see.
- [ ] A camera's own address may also be a camera of another GAZE (`config::camera_url_ok`: `gaze(s)://`, host and camera id checked). ffmpeg gets it translated (`ffmpeg::input_args`), go2rtc never.
- [ ] Certificates: a camera's is taken as it is (`ffmpeg::input_args`, `go2rtc::source_for`), because cameras make their own and nobody vouches for them. For another GAZE the owner decides (*trust its own certificate*, `remote::way`). Everything else (updates, models, cloud, notifications) needs a certificate that an authority vouches for.
- [ ] Addresses from discovery or from another device are *untrusted input*. Of a stream address a camera gives over ONVIF only the path is used, at the host and with the login the administrator typed (`camcheck::own_address`; some cameras put an account of their own in it, CVE-2025-65857: never kept or shown).
- [ ] `POST /api/camera-check` and `/api/camera-find` connect to the camera address that was typed: administrators only (not in `allowed()`), streaming schemes only, at most 200 addresses a call, all at the first one's host, and they stop at a refused login. With `look` no login is sent at all, and what the camera's pages say is cut to 120 characters a line and only ever compared, never shown.
- [ ] A login can also stand in an address's path (`/user=…_password=…`, `?token=…`, `/0/admin:…/main`): hide it with `address::mask_url` and, in what a program says, `address::redact`; on the page with `maskUrlInput`. A test in `address.rs` lists the forms.
- [ ] Outbound requests to user-set URLs (webhooks, ntfy, remote GAZE) are
      admin-set; don't add one an operator can set.

## Accounts and sessions

- [ ] Passwords hashed with Argon2 only; sessions are random tokens; cookies
      stay `HttpOnly; SameSite=Lax` (+ `Secure` on https).
- [ ] Other devices reach GAZE over https only: the plain port answers only
      this computer (`web::https_only`) unless https isn't working. Nothing
      new may serve another device over plain http.
- [ ] Other secrets (camera logins, email/MQTT/NAS passwords, tokens, stream
      keys) stay in `nvr.toml` under a key `secrets.rs` seals (`password`,
      `token`, or an address with a login): a new secret setting with another
      name must be added there.
- [ ] Counts and lists shown to a user cover only the cameras they may see
      (`visible()`), alert counts included (`unseen_count`).
- [ ] State shared by every account (which alerts are viewed: `alerts_seen`,
      `alerts_seen_all`) is changed by a restricted account only for its own cameras.
- [ ] Administrators are signed out after `admin_idle_minutes` with no activity.
- [ ] A new way into an account, or a change to how one signs in, asks for
      the account's password again (`web::password_again`): the password,
      two-step sign-in on or off, an API token, the GAZE Windows Notifier
      download (it holds a token). So does an administrator's own (`web::Admin`)
      for making, changing or deleting any account, and for importing a setup
      (it can bring accounts along). A stolen session or an unlocked browser
      alone can't keep access after the owner changes the password. The test
      `new_ways_into_an_account_need_the_password_again` finds the handlers.
      A password change signs out every other session; API tokens stay
      unless the owner removes them too (another GAZE may record with one).
- [ ] The exported setup leaves GAZE only locked with the password of the
      account that exports it (`locked.rs`), and is never written unlocked while
      it is made. Neither password is logged. A new export of settings does the same.
- [ ] An account whose access has ended (`User::expires`, Settings → Users) is
      refused everywhere a user is looked up: password sign-in (`Users::check`,
      told only with the right password), sessions (`session_user`) and API
      tokens (`token_user`). A new way to find the user must check `expired()`.
      At least one admin's access never ends (`lasting_admins`).
- [ ] What stays open (live video, sound, a WebSocket) was checked only when it was
      opened: it must end with its access. A new endless answer goes into
      `goes_on`, a new WebSocket takes `Access` and has `ended()` in its loop (the
      test `everything_that_stays_open_watches_its_access` finds them); a new way
      to end or narrow an access calls `Users::look_again`.
- [ ] The client address used for the sign-in lock-out comes from `client_ip`: the
      connection's own address, or, from a proxy on this computer, the **last**
      `X-Forwarded-For` address. IPv6 is counted per /64 (`users::ip_bucket`).
- [ ] State-changing requests must pass the origin check (including WebSocket
      upgrades). Don't add routes before the `auth` layer.
- [ ] Open (no sign-in) paths are listed in `check_access`: keep that list
      minimal; each needs a reason (page assets, sign-in API, signed links).
- [ ] A `users.json` that can't be read (and has no good copy) never reopens
      first-time setup: `Users::damaged`. A new admin account then needs a
      request from GAZE's own computer (`client_ip` loopback) **and** the
      one-time code in `nvr-data/new-admin-code.txt` (`users::reset_code_file`),
      because a reverse proxy on the same computer makes every visitor look
      local.

## Build and supply chain

- [ ] `cargo audit` clean (the Security workflow, weekly and on dependency
      changes).
- [ ] New dependency? First check that nothing existing does the job
      (`CLAUDE.md`), then its maintenance status.
- [ ] A program or library GAZE downloads and then runs or loads (go2rtc, Piper,
      the DirectML runtime) is checked against a SHA-256 pinned in the code
      **before** it is unpacked (`jobs::verify_sha256`; a failing file is
      deleted). Pins are for a fixed version; a floating "latest" URL can't be
      pinned (ffmpeg: checked against the list BtbN publishes next to it, see
      TECH-DEBT X-1). Models: pinned where that is possible (as `clip.rs` does).
- [ ] No page lets a browser choose a program, its arguments or a Windows service
      to run (`watchdog_ctl::checked`).
- [ ] Nothing that a Windows service runs may be changed by an ordinary program:
      the watchdog's is in Program Files (`home`, `settle` in `watchdog/main.rs`),
      GAZE's folder is locked while it is one (`folder_lock.rs`). The watchdog's
      service opens GAZE as its user, never as itself (`watchdog/as_user.rs`).
- [ ] Updates (GAZE, the watchdog, GAZE Windows Notifier) are checked against
      the release's `.sha256`, and in builds made with a release key also
      against its signature (`signing.rs`, UPDATES.md "Signed releases"): a new
      downloaded program goes through `update::checksum` too.
- [ ] No secrets in the repository, logs or error messages.

## The log and the report

- [ ] `/api/logs`, its download and `/api/logs/report` are for administrators only: lines name every camera, addresses in the network and folders. So is the reason why a camera is offline (`RelayStatus.hint`, left out of the status for others): it names this computer's networks.
- [ ] A new secret in the settings is known to `hide.rs` (`secrets::found`), so that it is taken out of every line, the details and the report.
- [ ] What a camera, another program or a browser said is data: into the details, cut to a length, on the page only through `esc()`. `POST /api/playback-report` (the page's own faults) may come from any account: at most 40 an hour from each.

## Heat map

- [ ] `GET /api/stats` counts only the cameras in `visible(&user)` and only learned states on those cameras (known people and plates come from those cameras' alerts); a `cameras=` choice only narrows that (a camera the account can't see gives nothing).
- [ ] `GET /api/heatmaps` filters cameras by `visible(&user)`; the `camera=` filter can only narrow. The log holds boxes and counts only (no pictures) in `nvr-data/heat/<camera id>/<day>.json`; the camera id is checked by `valid_folder`.

## Daily summary

- [ ] `/api/cameras/{id}/synopsis*` are under `camera_in_path`; `/api/summaries` (list) filters by `visible(&user)` and `/api/summaries/make` limits cameras with `allowed_cameras`, so a restricted account only sees and makes its own cameras' summaries.
- [ ] Output is `nvr-data/synopsis/<camera id>/<id>.{mp4,json,jpg}`: the camera id is checked by `valid_folder` and the id only by `parse_id` (a day or `date_HHMM_Nh`), so no user text reaches a path.
- [ ] Operators may make and delete summaries (CPU cost; derived data only); viewers only watch. Nothing is deleted except summary files (past `keep_days`, or by the user). Footage is only read.

## Sharing an alert

- [ ] `/api/share/email` and `/api/share/cloud` are refused for viewers (`allowed`) and check the camera with `camera_denied`. They only send what the page uploads (the alert picture it drew, the video it downloaded through the camera-checked media routes); they read no footage themselves.
- [ ] `POST /api/cameras/{id}/events/{eid}/backup` (and `GET`, its progress) is refused for viewers (`allowed`), the camera is checked by the camera-in-path rule, and the event ID is checked (`backup::event_id_ok`) before it names a file. Shared copies deleted after 24 h are only the ones listed in `cloud-shared.json`; old copies deleted from the backup (`backup::clean`) only those on the camera's `.cloud-uploaded` list for that place, with a name that `backup::when` can read and that stays in the camera's folder.
- [ ] Email goes through the administrator's notification account to at most ten typed addresses (logged with the account name). The cloud file name is cleaned of path characters and must end `.mp4`; it lands only in `<backup destination>/GAZE shared/`. An rclone link can be opened by anyone who has it — the page says so.

## Cancelling tasks and downloads

- [ ] `POST /api/jobs/{id}/cancel` is administrators only (`/api/jobs/` is in `admin_path`, with the pause switch). Task titles name cameras, so restricted accounts see no tasks at all.
- [ ] `DELETE /api/downloads/{id}` on a download still being made cancels its task instead of deleting: the handler first checks the account may see it (`download_for` = `downloads::may_see`: its own, or an administrator; never a camera it can't see), so one account can't stop another's video.
- [ ] Cancelling removes only what that task was making (its partial file, the pieces beside it in `nvr-data/downloads/`, its temporary copies); it never touches recordings, a kept download or a case's files.

## Insights → Storage

- [ ] `GET /api/storage` and `POST /api/storage/delete` are administrators only (`/api/storage` is in `admin_path`): the counts name every camera, and the delete reaches every camera's footage.
- [ ] The delete takes no path from the request: cameras by id (an unknown one gives 400), kinds from a fixed list (`space::KINDS`), a time. It removes only files it listed itself: recordings (`storage::delete_recording`), alerts (`EventStore::remove_where`, with their files), day files under `nvr-data/heat|boxes/<camera id>` (only for an id that is one safe folder name, `storage::valid_folder`), push-to-talk files, the change records of learned states and parcel log lines (each through its own tidy), and left-overs (media files in the alerts folder that no alert and no log line names, older than an hour).
- [ ] It never deletes what an Evidence Locker case holds (`cases::locks_time` for recordings, deep storage and learned-state changes; `locks_event` / `locks_time` for alerts and parcel log lines), a file changed in the last 20 s, an alert still going on, or a deep-storage file whose name is still on this computer (being moved there). A dry run changes nothing; a real delete is logged with what went and what was kept.

## Live AI boxes

* `/api/live/boxes` takes camera ids from the query: each is checked against the account's cameras (`visible`) and skipped if not allowed, at most 64; it returns only boxes (label, score, position), no pictures.
* `/api/cameras/{id}/boxes` (the AI boxes logged for recorded video) names the camera in its address: the camera-in-path rule checks it for restricted accounts (listed in `READS`). It returns only boxes and times, at most a quarter of an hour per question; the camera id must be one safe folder name (`storage::valid_folder`) before it names a folder under `nvr-data/boxes`. **Delete all footage** removes the whole log.

## Floor plan and following people

- [ ] GAZE's server fetches no map imagery: the *browser* loads tiles from the chosen provider (the address you type in the search box goes to Nominatim; custom tile URLs must be http(s) and are used only by the page).
- [ ] It is **off by default** and says what it keeps: positions and times of
      walks (never pictures) for `keep_days`; *Delete all walks* removes them.
- [ ] Restricted accounts: `/api/plan` returns only their cameras and the links
      between them (`restrict_plan`), `/api/plan/journeys` only walks on their
      cameras, `/api/plan/live` only their cameras. Writing (plan, picture, delete
      walks) is admin only (non-GET falls to `allowed()`).
- [ ] The picture upload accepts only a JPEG, at most 12 MB and 8000 px on a side,
      checked by decoding its header, and is stored under a fixed name (never a
      name from the request). The page re-encodes pictures, which drops hidden
      data such as location.
- [ ] The pictures waiting to be sorted (`GET /api/states/{id}/recent[/{file}]`) go through `state_for` too; the file is looked up in the list, never joined from the request. Sorting, collecting, `/api/things` and everything of a thing (its pictures come from every camera's alerts) are for administrators only. `parcel-answer` takes an alert file's name only without `/`, `\`, `:` and only a parcel picture's.
- [ ] `GET /api/states/{id}/picture?at=` (the learned-state pop-up's picture of the recording) goes through `state_for`, so a restricted account only gets pictures of its own cameras; it only reads (`states::picture_jpeg_at`; `quick` only changes which copy of the footage is read).
