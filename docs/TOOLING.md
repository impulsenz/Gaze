# Tooling inventory

Only tools that give a measurable benefit to GAZE. Reassess every few months
(delete what isn't used). Third-party code is treated as untrusted: read it,
prefer tools that run locally and offline, never send source, settings,
camera addresses or recordings to an outside service without the owner's say.

## Installed / used in the audit (local, not part of the repository)

| Tool | Version | Source | Purpose | Permissions / network |
|---|---|---|---|---|
| `cargo clippy` | 0.1.97 | Rust toolchain | Lints (no warnings; CI fails for those about correctness and suspicious code). CI has the newest Rust, whose clippy may say more: `rustup toolchain install 1.101.0 --profile minimal --component clippy`, then `cargo +1.101.0 clippy` with a `CARGO_TARGET_DIR` of its own | local |
| `cargo audit` | 0.23.0 | RustSec (`cargo install cargo-audit --locked`) | Known vulnerabilities / unmaintained crates in `Cargo.lock` | downloads the advisory database from github.com/RustSec; sends nothing |
| `rustup target add x86_64-pc-windows-gnu` + `gcc-mingw-w64-x86-64` | — | rustup / the system's packages | **Compile-check the Windows-only code on the development machine** (`CARGO_TARGET_DIR=/tmp/wintarget cargo check --target x86_64-pc-windows-gnu`) — catches service/tray/FFI errors before a release | local |
| Playwright (Chromium) | preinstalled | — | Screenshots of both themes, page checks with stubbed APIs | local |
| `curl`, `ps` | — | system | Running-server baseline (page weight, memory) | local |
| `tools/audit/config_usage.py` | — | this repository | Fails for a setting that nothing uses, and for a text that sends people to a settings page by a name the menu doesn't have (in CI) | local |
| `tools/audit/css_duplicates.py` | — | this repository | Fails for a rule that is written twice, a variable that is set nowhere or never used, an animation nobody uses (in CI) | local |
| `tools/icons/make_icons.py` | — | this repository | Makes the GAZE icons from the eye picture `assets/gaze-eye.png` (rendered from `assets/gaze-eye.svg`) (or, with `--drawn`, the eye drawn from code) and writes `assets/gaze.ico`, the Watchdog's tray lights (`assets/watchdog-tray-*.png`) and the `static/` icons (Pillow, numpy) | local |
| `tools/bench/` | — | this repository (1.0 audit) | Simulated cameras, CPU/memory/process counts (needs MediaMTX, Node, Playwright) | local |

## Page tests (`tools/e2e/`)

Each starts the built program in a scratch folder, signs in with a browser,
tries one thing and fails for a script error too. At its top it says what it
tries, how long that takes and whether it needs ffmpeg; no camera is needed.
What they share is in `common.js` (that one is no test). CI runs all of them.

```bash
cargo build && node tools/e2e/smoke.js   # every page and settings section, both themes: begin with this one
```

`SHOTS=/some/folder` keeps the pictures a test takes, `GAZE_BIN` is the program
to try, `GAZE_PORT` the port it gets (several at once: 10 apart).

They find what doesn't work, not what looks wrong. The smoke test reads the
settings sections from `static/app.js`, so it has a new one by itself; a new
window belongs in the list of `shared-parts.js`.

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
| `quality.yml` | Pushes to `main`, pull requests, by hand, and before a release is published, **on Windows**: formatting, recordings named in UTC with the ffmpeg GAZE downloads (all that follows uses that ffmpeg: the newest build, which can behave differently from one day to the next), tests, local times in four of Windows' time zones, stand-in cameras recorded (steady, dropping out, falling silent, set to another format, an old one with MPEG-4, with sound that comes late or stops: `src/recording_tests.rs`), the AI engines' answers compared, clippy correctness lints, the page's scripts, styles and settings (`tools/audit`), every page test in `tools/e2e/`, the Settings search list and, in a job of its own, the program test |

## Considered, not installed

| Tool | Why not now |
|---|---|
| Claude Code skills / MCP servers from the directory | None relevant to Rust/ffmpeg/NVR exist in the directory searched; the one security connector found is a hosted service that would receive source code |
| `cargo-deny` | Useful for licence/duplicate-crate policy; add when a policy is decided |
| `cargo-machete` / `cargo-udeps` | Checked unused dependencies by script instead (all used, December 2026); `udeps` needs nightly |
| `cargo-bloat`, `cargo flamegraph`, `heaptrack` | Add when a specific CPU/memory question needs profiling on real cameras |
| Bundle analysers | There is no bundler; the page is a few served files (`app.js` 454 KB gzipped, the others about 100 KB together) |

## Rule

Before adding a tool, workflow, dependency or setting: look for an existing
one (see `CLAUDE.md`). Add it to this file with its purpose and source, or
don't add it.
