# Reading GAZE's log

For whoever has to find out why GAZE has trouble on a computer, with a camera or in a network that nobody else has. How the log works inside: [ARCHITECTURE.md](ARCHITECTURE.md), "The log".

## Get the report

**Settings → Logs → Download report** makes one ZIP: the log, the computer, the settings that aren't the usual ones, how every camera is doing, the health of the drives, and what Windows noted itself. Passwords and keys are not in it (`****`). It does hold camera names, addresses in the home network and folder names, so look into it before passing it on.

Does the page not open at all? The log is `nvr-data\nvr.log` in GAZE's folder, with the older ones beside it (`nvr.log.1` … `.5`).

## Where to begin

1. **Look for `ERROR` and `WARN`.** A line that starts with a camera's name in brackets is about that camera. The lines under it that start with spaces are its details.
2. **On the Logs page, click the line.** It shows its details and *What happened around it*: everything GAZE noted in the minute before and after, also what it otherwise leaves out.
3. **What was different before?** `settings changed: …` says what somebody changed, old and new. The first lines after each start say which computer and which version it is.

| The line says | What it means |
| --- | --- |
| `… main stream: a closer look: …` | After three failures GAZE looked for the reason itself. This is what it found, its details say everything it tried. |
| `… main stream: …; retrying in 4s` | One connection ended. The details have the whole command, all that ffmpeg said, and how long the video had been coming. |
| `… main stream: the camera now sends hevc 2560×1440 (before: …)` | Somebody changed the camera's own settings. |
| `… main stream: the camera sends MJPEG video, which GAZE can't record: …` | Also VP9 or AV1. GAZE records H.264 and H.265, and the MPEG-4 of old cameras. The camera counts as offline until another format is chosen in its own settings; GAZE tries again every minute and notices by itself. |
| `… main stream: it is MPEG-4, and what is needed to read that has to be put into its video: connecting again` | An old camera. Nothing is wrong, it comes once after each start. |
| `… main stream: the camera announces sound (…), but none comes: …`, `… GAZE can't read the camera's sound (…): …` | It is recorded, but without sound. The first: its microphone is switched off or broken, and `its sound comes now: connecting again` ends it. The second: it uses a format ffmpeg doesn't know, so another one has to be chosen in the camera's own settings. |
| `… main stream: the camera's sound has stopped, its video goes on: silence takes its place` | From then on its recordings have silence. `the camera's sound is back, after …` ends it. |
| `… main stream: the other GAZE …` | This camera belongs to another GAZE (Settings → Other GAZE servers), and that one says why it sends no video. Look into its log too: `video for another GAZE (address): …` and `GET /live/… failed (503): …` are its side of it. |
| `… it couldn't keep up with the camera's video and lost some`, for a recording first `it can't keep up …: what comes now is lost` | Not the camera: whoever is named (a recording, detection, `live video for` a browser's address …) took the video slower than it came. The details say how far behind it was, how busy the computer is and, for a recording, how fast its drive writes. |
| `… the camera's video ended; it goes on when that is back` | Nothing is wrong with this part of GAZE: it waits for the camera. The line about its stream says why. |
| `… recording: ffmpeg ended with code …` | The recording program failed although the camera was there: its code and its last words say why. |
| `… recording: the drive is full: …`, `… gives no answer: …`, `GAZE can't save in …` | The same, and GAZE found the reason at the place it records to. The rest of the line is what ffmpeg said. |
| `D:\Recordings: only 1.2 GB of 931 GB are free after the clean-up, …` | GAZE may not delete more of what it has there. All else on the drive is other files. `there is enough room again` ends it. |
| `this file couldn't be written since …: …. The lines from then on:` | The drive with the log was full or away. What came meanwhile was kept and follows here (1 MB at most; the rest was counted). |
| `go2rtc: …` | go2rtc doesn't run: another program has its port, or it ended. The cameras are connected to directly meanwhile. |
| `… (os error 32: another program is using it) (in use by OneDrive (process 4711))` | Windows refused something: its number, what it means, and what GAZE found out about it. |
| `… can't be saved: …`, later `… can be saved again` | GAZE couldn't write one of its own files. It says so once, and once more when it is over. |
| `camera at …: found its stream`, `no stream at 12 addresses …` | The camera window's **Find the streams**. The details have every address that was tried and what the camera answered. |
| `…, but footage is missing in it: …` | An evidence ZIP was made without something that belongs in it, and why. The ZIP says so too. |
| `GAZE crashed the last time (…): … at nvwgf2umx.dll+0x1a2b` | The whole program ended, in this part. A name such as `nvwgf2umx.dll`, `atidxx64.dll` or `igd…` is a graphics driver: update it, or choose the processor (CPU) for video under Settings → GPU acceleration. For `nvr.exe+0x…` see below. |
| `GAZE wasn't closed the last time (…)` | There was no crash that left a trace: a power cut, or something ended it. A line from Windows' own log may say more. |
| `a fault in GAZE at src/…` | A fault in GAZE's own code. The job it hit started again by itself. The details say how it got there. |
| `GAZE hangs: none of its jobs has had a turn for …` | Something held everything up, mostly a drive or network folder that doesn't answer. |
| `this computer was asleep for …`, `this computer stood still for …` | GAZE could do nothing in that time. That explains a gap in the recordings. |
| `this computer's clock was put back by …` | Recordings and alerts have their times from it. |
| `Windows' own log: …` | Taken over from there: a power cut, a graphics driver that was started again, a drive with errors, an antivirus. |
| `slow to answer: /api/… took 4.2 s (the disk or network drive may be busy)` | It worked, but what GAZE had to read for the page took long. Now and then is harmless; often means a drive or network folder that is too slow or too busy. |
| `GET /api/… from … failed (500): …` | The page asked for something and got an error. |
| `the page in Chrome 143 on Windows: …` | A fault in the page itself, or a video this browser couldn't play. |

## Which line of the code is `nvr.exe+0x1a2b3c`?

Every release build keeps its symbols for 90 days: in GitHub → Actions → Release → the run of that version, as **symbols**. Put `nvr.pdb` beside that version's `GAZE.exe`, then:

```bash
llvm-symbolizer --obj=GAZE.exe --relative-address 0x1a2b3c
```

It prints the function and `src\….rs:line`. (In the list of calls every address but the first is where the program goes on *after* the call: the line may be the next one.)

## When you add a line

* **Say what failed, for whom, and why:** `warn!("[{camera}] recording: {reason}")`, not "error in recorder". Never `let _ =` for something the owner would miss.
* **Which level?** `error!`: something stopped working. `warn!`: it goes wrong, but GAZE goes on. `info!`: what the owner may want to know. `debug!`: only of interest once something is wrong; it is kept in the file and in the report, the page leaves it out until asked.
* **Everything else goes into the details:** `warn!(detail = text, "…")`.
* **Other programs** are started with `ran::start` or `ran::output`, which note the command, the output and the meaning of the code.
* **Files:** `oswhy::file(&e, path)` in a line, `.map_err(oswhy::failed("saving the list", path))?` for an error that is passed on. To save: `sync::write_atomic`, `write` or `append`, which log by themselves.
* **Looking must not change anything.** What gathers facts for the log runs on every computer at every start.
* **What is asked again and again** (a drive that is away, a device that doesn't answer) goes through `logs::changed`: one line when it begins, one when it is over.
* **A new password or key in the settings** has to be known to `hide.rs` (`secrets::found`), so that it is taken out of every line.
