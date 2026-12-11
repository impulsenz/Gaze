# What's new in GAZE

## Next version
- **Checking faces is on the People & vehicles page.** The separate Check faces tab is gone: one **Review faces & plates** card near the top has **New** (faces GAZE couldn't name and unknown plates, to name or hide), **To check** (faces GAZE named, to confirm or correct, with a count), **Confirmed** and **All faces**. Each person's card has a **Check <name>'s faces** button that shows just theirs, in place of the list that repeated it.
- **Learned states are notifications.** Settings → Notifications has a **Learned states** card: each state with 📱 phone, ✉ email and 🖥 Windows to tick, so "Garage door is now open" goes only where you want, Windows included. A state keeps what it had before (its "Notify me when it changes" box, phone and email) until you change it; the Learned states page now points there.
- **Known people and vehicles: two drop-down lists** (People, Vehicles) with a search field, so a long list of names stays short, with All / None for what the search shows.
- **Bicycles are gone from notifications** (the table and saved settings); people, vehicles, dogs, cats, sounds, known and unknown people stay.
## 1.0.20 — December 2026
- **Parcels have a history**, like learned states: a bar of when a parcel was on the spot and when it was empty over 24 hours, 7 days or 30 days, the time in each, and every decision after a visit (left, taken, or nothing it could tell) with the spot's picture and a link to the recording. Kept 90 days; it starts with this version.
- **Learned states: no gap after a restart at night.** After GAZE restarted (an update, say) a state stayed unknown until a look was sure, which at night, with a dark picture, could be morning, so the history showed nothing overnight. The last logged state now stands until a look says otherwise.
- **Recordings: Stream, Layout and the timeline buttons are back on the toolbar** instead of in a ⋯ menu.
- **Live: no flicker when the video starts.** Opening GAZE or coming back to the Live page, each picture went dark for a moment as the live video took over (the still picture was hidden at once while the video was still fading in). The still now stays under the video until it has faded in.
- **A new GAZE icon**: the same dark camera eye, redrawn so it is exactly symmetrical, with a light edge at small sizes so it shows on a dark taskbar. Used for the program and shortcut, updates, the watchdog, the browser tab, the installed app and the sign-in page.
- **About: the "Up to date" note sits to the right of Check for updates**, so the button no longer moves when the note changes.
## 1.0.19 — December 2026
- **README rewritten** to match what GAZE does today (shorter; Home / Away by who is home, learned states, sounds, Evidence Locker, insights and the rest), and the install steps no longer ask you to install ffmpeg on Windows.
- **Home and Away switch by who is home.** Settings → Home, Away and Night has a new **Switch by who is home** part: list the household's phones (their address on the home Wi-Fi) and GAZE switches to Away when none has been seen for 15 minutes (you choose) and back to Home when one returns. Home Assistant, or anything else, can do it instead: publish `home` / `not_home` to `gaze/presence/set` over MQTT, or `POST /api/presence` with an API token. Night is left alone except that leaving switches it to Away; the mode button works as before.
- **Recordings timeline: one camera on its own shows its footage again.** With a single camera, a camera recording only the sub-stream showed an empty timeline (no green bars) while it played fine; with several cameras the bars came back. The bars now follow what each camera actually plays, on both the horizontal and the vertical timeline, and the key no longer says "Recording now" in HD colours for such a camera.
- **Notifications: Unknown people instead of Doorbell.** The notification table has a new **Unknown people** column: a person whose face isn't one you've named. Untick People and tick it to hear only about strangers (it waits for the face check; with face recognition off every person counts). The **Doorbell** column (a video doorbell's own button press) is gone, and its ticks are removed from saved settings.
- **Watchdog page: how long it has been up.** Settings → Watchdog shows how long this computer and GAZE have been running ("1 week, 2 days, 1 hour", and since when), whether or not the watchdog is installed.
- **"Look for faces again" on every alert with a person**, also when a face was already found or named (to look again after teaching GAZE someone), and when only number plates are switched on.
- **AI test pictures: the boxes sit on what was found.** On Settings → AI & models → Test on this camera, the quick check's picture is the camera's small picture, and its boxes were spread out over the whole width of the card, so they looked as if the AI had found things beside the picture. The picture now fills the card, so each box is on its object; labels at the top or right edge stay on the picture.
- **Daily summaries show people, vehicles, dogs and cats only.** The list of other kinds (bicycle, bird, …) is gone; any of them chosen before are left out of new summaries.
- **Learned states keep a history.** Each state's card (Settings → Learned states) shows a coloured bar of what it was over the last 24 hours, 7 days or 30 days (hover it for when and how long), the time spent in each state ("open 3d 15h, 52%"), and a list of every change with a picture of the area at that moment and a **▶ Recording** link to the video just before it. Changes are kept 90 days. The history starts with this version.

## 1.0.18 — December 2026
- **Notifications: one table for who is told what.** Settings → Notifications now starts with a table: a row per camera, a column per kind (People, Vehicles, Bicycles, Dogs, Cats, Doorbell, Sounds, Known people), and in each cell 📱 phone, ✉ email and 🖥 Windows to switch on or off. So the phone can get people at the front door while email gets vehicles on the driveway and Windows only the doorbell. The **All cameras** row sets a whole column. This replaces the shared Kinds and Cameras choices and Windows' separate "choose for each camera" table; your current choices are copied into the table when you update, so nothing changes until you change it. A camera with nothing ticked sends nothing (parcels and the daily report included).
- **Zones: paint an area with the brush.** Camera → Motion → Zones has a new **🖌 Paint an area** button: paint the area as you paint ignore areas (Draw / Erase, brush size; Shift or the right button erases), press Done, and GAZE turns it into an area with a few corners that you can still drag. **Repaint** on an area paints over the area you already have. Painting keeps one patch and fills holes; *Area by corners* and lines work as before.
- **Recordings: the controls take one row** on a wide screen. Stream (Automatic / sub-stream / main stream, now labelled), Layout, the vertical / horizontal timeline, Merge cameras and Picture to case are in a **⋯** menu at the end of the row.
- **Home / Away / Night can warn people off.** A new row, **When a person is seen**, chooses for each mode what cameras with a speaker (two-way audio) do by themselves: nothing, a **spoken warning**, or the **siren**. For example Home = nothing, Away = siren, Night = spoken warning. It uses the cameras ticked for that mode, at most once every 3 minutes per camera, and not on a snoozed camera. The warning is the first of the siren's warnings (Settings → Voice, siren & talking). Until now the siren and spoken warnings only started from the Live view buttons; existing settings keep "nothing".
- **Changing Settings → Live view & display no longer interrupts recording.** Smoothness, picture size and picture quality used to restart every camera (recording included) and took about 8 seconds to save; now only the live pictures start again with the new values, at once, and recording carries on in the same file.
- **Zoom the Recordings timeline with the mouse wheel**: up zooms in, down zooms out, one step per notch (as the + and − buttons), keeping the moment under the pointer where it is. Touchpad swipes add up to a step. To move earlier or later, hold Shift while turning the wheel, or swipe sideways; the ◀ ▶ buttons and dragging work as before. The timeline down the side works the same way (its wheel used to move along it).

## 1.0.17 — December 2026
- **Recordings no longer hog the browser's video decoders** (a YouTube video in another tab could freeze while Recordings opened). Each camera has three players (stream, file, next file), and every one holding a picture keeps a video decoder, which Chrome shares with all its tabs: eight cameras held 11 to 24 decoders. Now only the player on screen keeps one (8 for eight cameras); Live on the Recordings page lets the recordings' decoders go; cameras hidden behind an enlarged one let theirs go; and 15 s after leaving Recordings (another page, or the window hidden) all are let go, loading again when you come back. It was not too many connections: opening Recordings with eight cameras had at most 25 requests open for a moment and about 18 MB in the first seconds, then little.
- Recordings that were playing no longer go on playing (out of sight) after you move to another page: they pause.
- **Settings groups are easier to tell apart**: each group's name is bigger and bold, with an icon and a line above it, and its pages are indented under it.
- **Settings search finds every setting**, wherever it is — 320 instead of 240, including every part of the camera window and the 👤 menu's choices for this device. It also looks in each setting's help, hints and choices, so **YouTube** finds *Stream live*, **dog** finds *Ignore pets*, **go2rtc** finds *Streaming engine*, and common other words work too (retention, fps, 2FA, theme, NAS, MQTT …). Picking a result opens the right page or camera tab (or the 👤 menu), unfolds the part it's in and highlights it.
- Email: the mail library (lettre) is updated to 0.11.26, which fixes five security advisories published this week (RUSTSEC-2026-0665 to 0669).

## 1.0.16 — December 2026
- **Settings in groups.** The list on the left is now in six groups — Cameras, Detection & AI, Alerts & notifications, Viewing, Connections, System — under a new **Overview** page, which shows at a glance what is set up and what isn't (cameras connected, recording, AI, phone and email notifications, the mode, backup, the secure address, two-step sign-in, updates, errors), each line linking to its page. Settings opens on the Overview.
- **Home / Away / Night** has its own page (it was at the bottom of Notifications), and so has **Other GAZE servers** (it was in Network & system). **Check faces** is now a tab of **People & vehicles**, and **Background tasks** a tab of **Performance & tasks** (GPU acceleration), instead of separate entries.
- The **learned states picture model** is now chosen in **AI & models**, beside the other models (Learned states says which one is used, with a link).
- The **Watchdog** page is only listed on Windows, where it works (or where one is installed).
- **Camera window: 7 tabs instead of 11.** On-screen display is now under **Picture**, Sound under **Recording**, Zones under **Motion**, and Pan / tilt / zoom with the camera's own ONVIF settings under a new **Camera control** tab; each part keeps its own heading.
- **Motion: start from a kind of place.** The Motion tab has **Quiet spot**, **Indoors**, **Garden with trees** and **Busy street**: each fills in the sensitivity, smallest movement, how long and how far something must move — a starting point to adjust, saved with the camera.
- **Insights ▾** in the top bar holds **Summaries**, **Heat map** and **Plan**, so the bar has room for the pages used most.
- **Alerts: View ▾** holds Columns and Group by, so the filters take less room.
- **Live view on this device** (smooth video or pictures) is now in the 👤 menu with Data saver and Colours, the choices made on each phone or computer itself; Settings → Live view & display no longer has them.
- Settings → Network & system: **ffmpeg program** and **Streaming engine** are under **Advanced** (open by itself when either isn't the default).
- Home / Away / Night: the texts now say what it already did — a mode chooses which cameras notify you on the phone, by email and in Windows notifications alike (not just the phone).
- **Copy to other cameras.** A button at the bottom of the camera window copies this camera's motion detection, AI, recording, sound, on-screen display or live-view smoothness settings (tick which) to the cameras you tick. Never copied: the camera's address and login, its folder, and anything drawn on its picture (ignore areas, zones, privacy areas, the parcel spot).
- **One Save for each settings page.** The Save buttons in each card are replaced by one bar at the bottom of the page that only shows when you've changed something: **Save** (everything changed on the page) or **Discard**. Ctrl+S (⌘S) saves too. Leaving the page, or closing the browser tab, with changes asks first. Notifications, Parcels and Smart home no longer have two or three Save buttons each.
- Settings: the menu on the left scrolls on its own, so Logs and About are no longer hidden behind the status bar at the bottom of the screen.
- Notifications → Kinds no longer has **Packages**: parcels are switched on the Parcels tab (the two did the same thing); a line there says whether they're on.
- "Daily digest" is now called **Daily report** (Settings → Notifications), so it isn't mixed up with the Daily summary video.
- Camera window: on the AI tab, "Ignore pets" and "Double-check in full quality" are on rows of their own, as are the camera's own detection choices; on the Recording tab, "Only record on a schedule" is back in line with the other settings. Texts that still spoke of a "Motion & AI" tab or a "Timeline tab" now name the right places.

## 1.0.15 — December 2026
- **Learned states: paint the area** with a brush, as for motion areas: **Paint** / **Erase**, a brush size and **Clear: the whole picture**, on the camera's live picture. Only what is painted is looked at (the rest of the box around it is greyed out before the picture model sees it), so an odd shape — a doorway, a strip of driveway — no longer drags in what is beside it. An area drawn as a box before is shown painted and keeps working.
- **Learned states: every example picture counts.** A state is now matched by its closest example and the ones that look about as alike, rather than the average of its three closest. Before, a state taught mostly by day with one night picture could lose at night to another state that had more night pictures, because its night picture was averaged with two day pictures that looked nothing like the night. Add pictures of each state in every light it's seen in (day, night, infrared, rain…): no setting needed. As each picture now counts more on its own, remove any that were saved under the wrong state.
- **Learned states: changing the area keeps your example pictures.** Each example is now cut again to the new area instead of all of them being deleted. Examples added from now on keep the camera's whole picture, so they can be cut to any new area. Older examples only have the old area's picture, so they can be cut to an area inside the old one; if the new area reaches outside it, GAZE says how many of them can't be kept before you save.
- **Learned states: adding an example shows the live picture first** (with the area marked) so you can check what's there, then **Save** or **Cancel**. The same goes for Settings → Parcels → *Add a picture of it empty now*, and the Parcels painting picture is now live too (it was a still picture).
- **Parcels: notification settings** on the Parcels tab: whether to be told at all, about which decisions (**parcel left**, **parcel taken**, **not sure which**), and where to — **phone**, **email**, **Windows** — each with a link to set it up when it isn't. A parcel notification is sent once GAZE has decided (after the left / taken time), with the picture of the spot, and follows the Notifications page's camera choice, modes and snooze.
- **Windows notifications per camera and kind**: Settings → Notifications → Windows can now have its own choice — a table of cameras and kinds (person, car, animal, doorbell, sound, …) — instead of the same alerts as the phone and email.
- **Choose the AI models.** Settings → Object recognition lists the models to pick from: GAZE's own YOLOX models (**Tiny** recommended, as before), the newer **YOLOv10** models from Hugging Face (Nano to Extra large; AGPL licence), and **＋ Add a model…** for one of your own — a Hugging Face model by its name (e.g. `onnx-community/yolov10n`) or the https address of an .onnx file, with its picture size and class names if its settings don't say. A new **Description model** under *Search alerts by description*, and a **Picture model** at the top of Settings → Learned states, choose the CLIP model each uses: **ViT-B/32** (recommended, as before), **B/16** (finer detail, slower), **L/14** (most accurate, 1.3 GB), the others Hugging Face lists, or one you add. The lists come from Hugging Face once a day and still work offline. A chosen model downloads by itself. After changing the description model, alert pictures are read again in the background, newest first; after changing the learned-states model, your examples are made again from their pictures, so you don't have to teach it again.
- Two-step sign-in (a 6-digit code from an authenticator app after the password) is now in **Settings → Users** too: a column shows who has it on, you can turn it on or off for yourself on your own row, and an admin can turn it off for someone who lost their phone. The 👤 menu at the top right says whether it's on (**🔐 Two-step sign-in: on / off**).
- No more browser pop-ups: every question GAZE asks (delete this alert?, a name for a person, a new password, restart the camera?, …) now opens in the page, in the theme, with buttons named after what they do — **Delete** in red, **Cancel** beside it. The two questions that used to say "OK = … / Cancel = …" (delete a camera's recordings too; move recordings to a new folder) now have a button for each answer. The same goes for the exported Evidence Locker viewer.
- Alert cards have one download button, at the top right beside ✕ (the one along the bottom is gone). It downloads the alert's clip, or the recordings of its time when it has none.
- Alert window, Faces: **✎ Wrong?** is now the same size as **✓ Right**, with its text inside the button.
- Recordings: letting go of the timeline slider no longer leaves a camera stuck on its red loading outline when footage comes slowly (a NAS, a busy disk). A camera that showed no picture for 8 s was started again from scratch even while its footage was still arriving, which threw that away; with slow footage it never got there until the slider was moved again. Now it is only started again when nothing at all has come in for 8 s.

## 1.0.14 — December 2026
- Alerts play straight from the file again, as they did before 1.0.12. A damaged stretch in a clip (a decode error after the picture had shown) used to switch the whole video to "Converting for this browser…" and mark that camera as unplayable for three days, so every later alert from it converted too, often badly. Now the player skips a second past the damage and carries on; a camera is only marked when its file never shows a picture at all, and never for H.264, or H.265 the browser plays. Earlier marks are forgotten.
- The sign-in page no longer has **Keep me signed in on this device**: it was always ticked, and with the sign-out after a few idle minutes it promised more than it did. Signing in works as it did with the box ticked: how long a sign-in lasts and when an idle one ends are set in Settings → Users → Signing in.

## 1.0.13 — December 2026
- Recordings → the calendar (the date button) is bigger and shows what each day holds: a **green** line for sub-stream recordings and a **purple** line for HD, as on the timeline, and an amber badge with the **number of alerts**. It follows the cameras chosen; hover a day for the details. Deep storage counts too.
- Settings → Parcels shows **what the parcel watch sees**, like a learned state: the painted spot as it looks right now, whether it **looks empty** or **something is on it** (how different it is from the nearest picture of it empty), a visit going on, the change it's waiting on (and until when), and the **last decision** with its time: parcel left, parcel taken, unchanged, a person or animal still there, or a change that didn't stay. It updates every few seconds; ↻ Check now looks at once. Without a picture of the spot empty, it says it can't tell empty from not yet.
- **Delete all footage** missed things: the page could show deleted recordings again straight away, because GAZE answered from the folder lists it had read a moment before, and the page only asked for new footage after that. A NAS's list could even come back an hour later. Those lists are now forgotten when footage is deleted, and a folder read that began before the delete no longer puts the old files back. Footage moved to deep storage is now deleted also for a camera whose deep storage was switched off since (or with deep storage switched off altogether). The message now says when the NAS couldn't be reached (its footage stays), and how many files the cameras are recording into at that moment (Windows won't delete an open file: delete again once they're finished).

## 1.0.12 — December 2026
- **Playback quality removed** (the 720p / 480p / 360p choice in the player, above the Recordings timeline and in Settings → Live view & display). A level chosen there stayed saved in the browser after 1.0.11, so GAZE kept re-encoding every recording and alert as it played. Only a few conversions run at once, shared by every camera, local disk and NAS alike, so one camera's footage waited for another's: slow on the local disk, and the NAS's not loading at all while the local disk's did (alerts too). Recordings and alerts play as the files themselves again, and the saved choice is forgotten. The data saver (phones) is as it was in 1.0.8: the light copy of recordings, and still pictures for live view.

## 1.0.11 — December 2026
- **Video loads at full speed again.** 1.0.9's automatic playback quality could switch a computer to a converted copy of every recording without anything being wrong (it went by the browser's speed estimate, which often reads low on a good home network, and stepped down after short pauses while seeking): GAZE then re-encoded the video as it played and restarted that on every jump, which made playback and the timeline slow. **Auto** is back to what it was before: the recording as it is, or the light 480p copy with the data saver on (phones). A level Auto had settled on is forgotten. Choosing 720p, 480p or 360p by hand still works as in 1.0.9.
- Learned states: the notification of a change (garage door open / shut…) comes with the camera's picture of that moment, the state's area boxed and labelled ("Garage door: open"), by phone and by email.
- Time-lapse video (Recordings → 🎞 Time-lapse video): **Made from** the time-lapse pictures (quick, as before) or the **recorded video** — a frame taken from the sub-stream recording (the main stream where there is none) every 2 s, 5 s, 10 s, 30 s, minute or 5 minutes. Smoother and often sharper; the footage is read through, so a long stretch takes a few minutes to start.
- Recordings timeline: right-click inside the clip for **⇩ Download clip** (each camera on the timeline its own). The clip's orange edges now show over the alert pictures, and the playhead over both.
- An opened camera's timeline (Live) has the same right-click menu: clip start / end here, download clip, play from here, clear. The clip shows on that timeline, and the bar's Clip start / Clip end buttons and ⇩ Download clip use the same one.
- Recordings: the "Time-lapse / Loading / Loaded" label on each camera's coloured outline is at the bottom right, clear of the camera's name.
- Every notification says it's from GAZE: phone notifications start "GAZE:" as email subjects already did, emails come from "GAZE" (unless the From address has a name of its own) and end "Sent by GAZE".

## 1.0.10 — December 2026
- Recordings: **right-click the timeline** for **[ Clip start here**, **Clip end ] here**, **▶ Play from here** and **✕ Clear clip** at the moment under the pointer (both the horizontal and the vertical timeline). A right-click no longer moves the playhead.

## 1.0.9 — December 2026
- **Playback quality for slow connections** (phones over Tailscale or weak Wi-Fi): recordings and alerts can play as a lighter copy that GAZE makes as they play — **720p** (about 1.5 Mbit/s), **480p** (about 0.6) or **360p** (about 0.3), always H.264. Choose it in the player next to the time, above the Recordings timeline, or in Settings → Live view & display → Playback quality (this browser). **Auto** (the default) goes by how playback actually goes on that device, not by whether it looks like a phone (which the browser's "Desktop site" mode hid): it starts small when the browser reports a slow link or the data saver is on, drops a level when the picture keeps stopping to wait for footage (and carries on from the same moment), and tries a level better after a few smooth minutes. On the Recordings page a slow level plays the camera's sub-stream recording where there is one (small already, nothing to convert) and converts HD footage only where there isn't. Recording itself is unchanged.
- Data saver: live view now plays the cameras' sub-stream as smooth video instead of a few still pictures a second (usually no more data), and opens a camera on its sub-stream unless HD is chosen with the S1/S2 button. HD live stays pictures on the data saver.
- The alert window on phones: the video is at the top with the details straight under it on any upright screen, also in the browser's "Desktop site" mode (it used to show the desktop's two columns there, with the video floating halfway down an empty column). On narrow phones the title and ✕ share the first line and the actions (◀ ▶ share, case, mark new, delete) are a row of even icon buttons — their words no longer get cut off. On a computer the video sits at the top of its column.

## 1.0.8 — December 2026
- Alert and recording videos on phones (and other browsers that can't play the camera's H.265): when the converted copy couldn't be made — most often the graphics card's encoder failing to start, e.g. in a virtual machine without the card passed through — the player said "No recorded footage here" though the recording was there. GAZE now falls back to the processor when the graphics card fails, and otherwise shows (and logs, Settings → Logs) why the video couldn't be converted.

## 1.0.7 — December 2026
- Fixed: downloading a long video that mixes HD and sub-stream footage could fail with "Not made: Impossible to open … .part0.mp4". The Downloads clean-up removed the pieces the video is made from while it was still being made; it now leaves a video's own pieces alone until it is done.

## 1.0.6 — December 2026
- Settings → Cameras: the talk 🎙, sound 🔊, privacy 🙈 and PTZ marks sit next to AI on the camera's name line (hover for what each means) instead of on a line of their own, so a card is no taller for them.
- Settings → About → Check for updates: the button says "Checking…", then a green **✓ Up to date — checked just now** (or the new version to install), like the ⟳ Updates button at the top.
- Security: serde_json updated to 1.0.157 (fixes RUSTSEC-2026-0649, -0650 and -0659: deeply nested JSON sent to GAZE, the sign-in page included, could overflow the stack and stop it); pin-project-lite moved off a yanked version.

## 1.0.5 — December 2026
- Windows: network traffic (bottom bar and System graphs) is read from the adapters' own counters. It stayed at 0 on some virtual machines (a Proxmox VM's VirtIO adapter), whose adapter the old reading left out.
- Export / import setup: **learned states** (garage door open / shut…) now go in the backup with their example pictures, so a new computer knows them without teaching again ("Learned states", ticked by default). Two example pictures taught in the same millisecond no longer share one file.
- Logs: two new kinds, **Sign-ins & accounts** (signed in, failed sign-in with the address it came from, signed out, password changed, users added, changed or deleted, API tokens, two-step sign-in) and **Notifications sent** (each phone notification and email, to whom, with or without the video, and each one that failed; webhooks and "camera offline"/"disk full" warnings, which were never shown in the log before). New filters: how far back (last hour, 24 hours, 7 days) and "About an alert". Lines about an alert (found, confirmed in full quality, who it was, notification sent) have **Open alert ›**.
- New installs download every AI and voice model in the background (faces & number plates, sound detection, description search and all the Piper voices), shown as one task on the Tasks page, so nothing waits for a download the first time it is used. If it's cut short (no internet, GAZE closed), it carries on at the next start. Existing installs are unchanged: models still download when first needed.
- First run: next to scanning the network and adding a camera by hand, **Import settings** brings in a backup from another GAZE (cameras and settings; the account you just made stays).
- Streaming live (camera → General → Broadcast live): choose YouTube, Facebook or Twitch and paste only the stream key; "Other" still takes a whole rtmp:// address. Saved addresses are read back into the right service.
- Live view & display: "Keep HD streams ready in the background" is gone (it made the computer decode every camera's full-quality video all the time). A settings file that has it still loads; the value is ignored. The shared on-screen display no longer offers "Extra text" (the same words on every camera); each camera's own extra text stays, and a shared one already set can still be cleared there.
- Daily summary: the kinds to show are person, vehicle, dog and cat, with every other kind under "More kinds" (opened by itself when one of them is chosen). New setups show those four.
- Smart home is reorganised: a strip at the top jumps to Home Assistant, Camera links or Webhooks; the overview picture sits beside its link; webhooks come last.
- Camera links: asking for more pictures a second than the live view makes (up to 30) now really gives them: the camera's live stream runs that fast while the link is open. Before, a link was capped at the live view's rate (5 a second for the sub-stream by default). 20, 25 and 30 fps were added to the choices.
- Windows notifications: when the AI confirms an alert of a kind you chose (Notifications → What to be told about), Windows shows "Front Door — Person detected" (or who it was) with a small picture of what was seen, from the GAZE icon next to the clock. Clicking it opens that alert in the browser. Works when GAZE runs as a Windows service too (the icon of the signed-in user shows it). Switch: Settings → Notifications → Windows.
- The alert player marks when the AI first and last saw a person and a vehicle (green and amber marks on its bar; click one to go there), for alerts made from this version on.
- Faces: when a person was seen but no face found, GAZE now looks through the full-quality video while the person was actually in view, with more pictures (10) when not even an unknown face was found. An opened alert with a person and nobody recognised has **Look for faces again**, which looks once more and updates the alert.
- Parcels have their own tab: Settings → Parcels (it was at the bottom of Learned states). Each camera now has **Delivered after** (how many seconds something new must stand on the spot) and **Picked up after** (how many seconds the spot must stay empty, when GAZE has been shown it empty); both were fixed at a minute and still are by default.
- Learned states: a **Check now** button looks at the camera straight away and shows the answer (a clear answer counts at once). Each state shows when it was last checked, how long the look took and which picture it used; the page keeps this up to date by itself.
- Learned states change in seconds: once a change has been seen, it is looked at again two seconds later to confirm it, instead of after the whole interval (10 s by default), so a change used to take 20 s or more.
- Learned states: a small area (smaller than the picture model's 224 × 224 pixels in the 640-pixel analysis picture) is cut from the camera's full-quality main stream, so a bin or a light stays sharp. Examples are taken the same way. A large area or the whole picture still uses the analysis picture, which costs nothing extra.
- Home Assistant (MQTT): each learned state is a sensor with its possible states listed, its score and last check as attributes, and a "check now" button. States added, renamed or removed after GAZE connected now appear in (or leave) Home Assistant by themselves. Settings → Smart home has a "Send learned states" switch and lists each state's topic.

## 1.0.4 — December 2026
- Notifications: email alerts are now sent by themselves as soon as email is switched on and set up. Before, they also needed the phone's "Send notifications" switch, so email-only setups sent nothing. Each channel (phone, email) now has its own switch, and every channel that is switched on gets every notification.
- Notifications say plainly what it was: "Front Door: Person", "Driveway: Vehicle", or the name of a known person ("Front Door: Mum") or of a known vehicle read from its number plate. The AI's description of the picture ("what was seen") is no longer sent. The second message after an alert is sent only when it adds who it was.
- Notifications → What to be told about: known people and vehicles can be chosen, so you are told when they are recognised even if their kind isn't ticked (for example only Mum, and not every person).
- Email subjects all start with "GAZE:", for mail filters (Gmail and others).
- Email: once an alert is over and its full-quality checks are done, a second email brings the alert's video (HD when it was recorded, up to a minute, under about 17 MB). Can be switched off under Notifications → Email.
- The Copy buttons (Smart Home camera links, the phone topic, tokens, recovery codes, share links) now work when GAZE is opened at an http:// address; before, they did nothing there.
- Settings → Notifications is laid out by what to be told about, then the phone, then email.
- System: the graph's pop-up shows every reading of the moment (CPU with GAZE's share and the peak, GPU with its peak and memory, memory with GAZE's share, network in and out), and it is readable in the day theme (it was dark on dark).
- System: "Where GAZE's share goes" stays open once opened; before, it closed again within a second.
- A video being made is shown under Tasks, and appears in Downloads once it is ready.
- Download video: the window says how long the video will be ("4 minutes 30 seconds").
- Alerts: naming or correcting a person in an opened alert updates its card straight away, and known vehicles (by number plate) are named on the card like people. The card no longer shows the description of the picture at the bottom: it is in the opened alert.
- Camera window → Sound: the sounds to choose appear straight away (they came up to 2 seconds late).
- Settings: the page you are on is clearly marked in the list.
- Sound: every camera starts muted, on Live and in Recordings, and nothing is remembered for next time. Several cameras can play their sound at once: turning one on no longer mutes the others. Alert videos also start muted.
- Camera window: moving to the previous or next camera saves the changes by itself (no question). Closing it (✕, Cancel or Esc) with unsaved changes asks in the middle of the window: Save, Don't save, or Keep editing. The title is the camera's name.
- Camera window: the mouse wheel no longer zooms the picture used to paint ignored areas, privacy areas and zones, so it stays fixed under the brush.
- Camera window → ONVIF → Picture: backlight compensation, wide dynamic range (WDR) and white balance, for cameras that offer them over ONVIF (with their strength where the camera has one).
- Recordings: a volume control next to the Sound button (the same volume as the live sound, remembered).
- Voice: "Say…" makes the speech while it connects to the camera's speaker, instead of one after the other, and phrases said before (ready phrases, the siren's spoken warnings) play straight away the next time.
- Security: on Windows, the passwords saved in the settings file (camera logins, email, MQTT, NAS and other GAZE servers' passwords and tokens, live-stream keys) are now stored encrypted with Windows' own data protection, so a copy of the file on another computer doesn't give them away. Account passwords were already stored only as Argon2 hashes. GAZE's backup (Settings → Backup) still works on another computer.
- Security: a user limited to some cameras now only sees those cameras' alerts in the count of alerts still to review.
- Administrators are signed out after 5 minutes with no activity (Settings → Users → Signing in → Administrators; other users keep their own setting).
- Fixed: videos exported from the timeline that mix HD and the sub-stream showed the HD parts as coloured blocks. Each stretch of the same stream is now re-encoded on its own and the stretches are then joined, so the whole video plays cleanly, with sound throughout.

## 1.0.3 — December 2026
- Cameras that refuse the username or password: the camera's card now says so ("wrong username or password: the camera at 192.168.1.51 refused the login") instead of a follow-on error such as "could not find codec parameters", and GAZE tries again every 5 minutes instead of every few seconds, so the camera doesn't lock its account for repeated wrong passwords.
- Fixed: a camera's grid picture sometimes went wrong and stayed wrong until the camera reconnected: the picture shifted and wrapped round inside its frame, with its colours swapped (red showing as green). Part of a picture was lost when GAZE was busy with something else at the moment it arrived, and every later picture then started at the wrong place. The same pictures feed motion detection, the AI, alert pictures and the time-lapse, which were affected in the same way.

## 1.0.2 — December 2026
- Updates: when the GitHub repository has been renamed or moved, GAZE follows it to the new address and updates from there (before, it said "no releases yet"). The repository is now `impulsenz/Gaze`.

## 1.0.1 — December 2026
A test of automatic updates: no changes to how GAZE works. A GAZE running 1.0.0 should offer this update in Settings → About and install it.

## 1.0.0 — December 2026
The first release of GAZE: a network video recorder for home IP cameras that runs on your own computer, with no account and no cloud service.

**Installing.** Download `GAZE.exe` and run it. It installs itself in its own program folder and adds GAZE to the Start menu and the desktop. The shortcut opens GAZE in your browser and starts it first if it isn't running. After that GAZE updates itself (Settings → About). It can also run as a Windows service, with a separate watchdog (`GAZE-Watchdog.exe`) that restarts it if it stops.

**Live view.**
- A grid of cameras with groups, layouts and a full-screen video wall, using each camera's light sub-stream.
- Opening a camera switches to full quality.
- ONVIF pan, tilt, zoom and presets.
- Push-to-talk, typed messages spoken through the camera, and a siren with a choice of sounds.

**Recording.**
- Per camera: 24/7 (main or sub-stream), sub-stream with full-quality alert clips, alert clips only, or off.
- Alert clips include what happened just before the alert.
- Recordings are fragmented MP4, so a power cut costs a second or two at most.
- Storage folders per camera (other drives, a NAS, a synced cloud folder), with retention and size limits and deep storage for older footage.

**Detection and alerts.**
- Motion detection with ignore areas, then on-device object detection (people, vehicles, animals, packages), on the graphics card or the processor.
- Zones, line crossing and loitering.
- Parked vehicles stay quiet until they move.
- Faces and number plates, sounds, and the cameras' own (ONVIF) alerts.
- An alert list with filters, a calendar, descriptions of what was seen, and search by description.

**Reviewing footage.**
- A multi-camera timeline, along the bottom or down the side, with alert pictures and a time-lapse strip.
- Scrub every camera at once, play at up to 32×, step frame by frame, and mark a clip to download.
- Alerts open in their own window with details and full-quality video.
- Daily summaries, long-term time-lapse videos, a heat map and a floor plan.

**Evidence Locker.**
- Keep clips and pictures in cases, protected from deletion, with notes.
- Export a case as a ZIP with its own viewer page.
- Videos and ZIPs are made in the background and kept in System → Downloads to download again.

**Notifications and connections.** Phone notifications (ntfy) with the alert picture, email, a daily digest, MQTT, webhooks, and smart-home links.

**System.**
- Processor, graphics card and memory history.
- Disk use by kind of footage, and how many days fit.
- Drive health, logs, background tasks, user accounts with per-camera access, backups of the settings, and a day and night theme.
