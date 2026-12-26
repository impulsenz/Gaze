# Tooling inventory

Only tools that give a measurable benefit to GAZE. Reassess every few months
(delete what isn't used). Third-party code is treated as untrusted: read it,
prefer tools that run locally and offline, never send source, settings,
camera addresses or recordings to an outside service without the owner's say.

## Installed / used in the audit (local, not part of the repository)

| Tool | Version | Source | Purpose | Permissions / network |
|---|---|---|---|---|
| `cargo clippy` | 0.1.97 | Rust toolchain | Lints (29 style warnings, no correctness lints) | local |
| `cargo audit` | 0.23.0 | RustSec (`cargo install cargo-audit --locked`) | Known vulnerabilities / unmaintained crates in `Cargo.lock` | downloads the advisory database from github.com/RustSec; sends nothing |
| `rustup target add x86_64-pc-windows-gnu` + `gcc-mingw-w64-x86-64` | — | rustup / the system's packages | **Compile-check the Windows-only code on the development machine** (`CARGO_TARGET_DIR=/tmp/wintarget cargo check --target x86_64-pc-windows-gnu`) — catches service/tray/FFI errors before a release | local |
| Playwright (Chromium) | preinstalled | — | Screenshots of both themes, page checks with stubbed APIs | local |
| `curl`, `ps` | — | system | Running-server baseline (page weight, memory) | local |
| `tools/audit/config_usage.py` | — | this repository | Dead-setting scan | local |
| `tools/audit/css_duplicates.py` | — | this repository | CSS drift scan | local |
| `tools/icons/make_icons.py` | — | this repository | Makes the GAZE icons from the eye picture `assets/gaze-eye.png` (rendered from `assets/gaze-eye.svg`) (or, with `--drawn`, the eye drawn from code) and writes `assets/gaze.ico`, the Watchdog's tray lights (`assets/watchdog-tray-*.png`) and the `static/` icons and logo (Pillow, numpy) | local |
| `tools/bench/` | — | this repository (1.0 audit) | Simulated cameras, CPU/memory/process counts (needs MediaMTX, Node, Playwright) | local |

## Page smoke test (`tools/e2e/smoke.js`)

Starts the built program in a scratch folder, signs in, opens every page and
every Settings section in the day and night theme and fails on a script
error, a console error, an unexpected failed request or an empty page
(50 page views, about 40 s). Needs Node + Playwright and `cargo build`:

```bash
node tools/e2e/smoke.js            # SHOTS=/some/folder keeps a screenshot of each view
```

It runs with two unreachable cameras (so pages show their players) and also opens the Recordings date picker in both themes, failing if anything is drawn over it. It reads `SECTIONS` from `static/app.js`, so a new settings page is covered
automatically. It does **not** check how pages look or what buttons do, and
the cameras can't be reached (see the expected-failure list in the script). In
CI (Quality).

## Access test (`tools/e2e/access-ends.js`)

Opens every kind of live connection with a sign-in, an API token and a private
link, takes the access away in every way there is, and checks that exactly those
connections end at once while everybody else's go on. Then, in a browser: the
sign-in screen comes up in every window, nothing asks or connects while it is up,
and everything carries on after signing in. No camera is needed.

```bash
node tools/e2e/access-ends.js      # under a minute; needs cargo build
```

## Program test (`tools/e2e/program.js`)

Runs GAZE itself against a stand-in camera and checks that it goes on
recording when something goes wrong around it: another program has its port,
it is started twice, it is ended by force; and that closing it doesn't wait
for a camera. On Windows, as an administrator, also: it asks Windows to stay
awake, it records as a service, an update that can't start changes nothing,
one that starts takes its place, and one that ends badly three times is
replaced by the version before. In CI (Quality) with the program built as for
a release.

```bash
node tools/e2e/program.js          # about a minute; needs ffmpeg and cargo build
```

`GAZE_BIN` is the program to try, `GAZE_TEST_FFMPEG` the ffmpeg to use. It
leaves a computer that has a GAZE service already alone.

With `GAZE_RELEASED` (the program of the newest release) it tries the step
every installation takes instead: that one, as a program and as a service,
updates itself to `GAZE_BIN`, which must record on with the account, sign-in,
camera, alerts and recordings of before. In CI (Quality) too, so before each
release. (Not on Windows: the new program is put in place by hand.)

## Tests that need something (skipped unless asked for)

| Variable | Test | Needs |
|---|---|---|
| `GAZE_TEST_RECORDING=<ffmpeg>` | `recording_tests`: records nine stand-in cameras for about a minute (with `-- --test-threads 9`, or they take their turns) | ffmpeg |
| `GAZE_TEST_DOWNLOAD_FFMPEG=<folder>` | `downloaded_ffmpeg_names_files_in_utc` | Windows, a 200 MB download |
| `NVR_TEST_MODELS=<folder>` | the tests with real AI models, `every_engine_gives_the_same_answers` (with `GAZE_ORT_DYLIB` where GAZE can't download ONNX Runtime, `GAZE_TEST_DIRECTML` for the graphics card) | the model files |
| `GAZE_TEST_ZONE="<utc>=<local> …"` | `the_computers_time_zone` (`-- --ignored`) | the computer set to that time zone |
| `GAZE_TEST_CLOUD=http://127.0.0.1:…` | (a development build of GAZE itself) sends what goes to Google and Microsoft to a stand-in | `tools/e2e/backup.js` |
| `GAZE_TEST_GITHUB=impulsenz/Gaze` | `finds_latest_release_without_the_api` | the internet |

## In CI (`.github/workflows/`)

| Workflow | Does |
|---|---|
| `release.yml` | Builds `GAZE.exe`, `GAZE-Watchdog.exe` (+ `GAZE-Watchdog.version`) and `GAZE-Windows-Notifier.exe` on Windows and publishes the release (pushes to `main` and `v*` tags) once `quality.yml`, run at the same time, has passed |
| `security.yml` | `cargo audit` when `main`'s dependencies change, and weekly |
| `quality.yml` | Pushes to `main`, pull requests, by hand, and before a release is published, **on Windows**: formatting, recordings named in UTC with the ffmpeg GAZE downloads (all that follows uses that ffmpeg: the newest build, which can behave differently from one day to the next), tests, local times in four of Windows' time zones, stand-in cameras recorded (steady, dropping out, falling silent, set to another format, an old one with MPEG-4, with sound that comes late or stops: `src/recording_tests.rs`), the AI engines' answers compared, clippy correctness lints, the page tests in `tools/e2e/` (smoke, timeline scroll, evidence export, floor plan, camera brands, camera window, update wipe, access), the Settings search list and, in a job of its own, the program test |

## Considered, not installed

| Tool | Why not now |
|---|---|
| Claude Code skills / MCP servers from the directory | None relevant to Rust/ffmpeg/NVR exist in the directory searched; the one security connector found is a hosted service that would receive source code |
| `cargo-deny` | Useful for licence/duplicate-crate policy; add when a policy is decided |
| `cargo-machete` / `cargo-udeps` | Checked unused dependencies by script instead (all 35 used); `udeps` needs nightly |
| `cargo-bloat`, `cargo flamegraph`, `heaptrack` | Add when a specific CPU/memory question needs profiling on real cameras |
| Bundle analysers | There is no bundler; the page is one served file (221 KB gzipped) |

## Rule

Before adding a tool, workflow, dependency or setting: look for an existing
one (see `CLAUDE.md`). Add it to this file with its purpose and source, or
don't add it.
