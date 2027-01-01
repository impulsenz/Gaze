// The program itself, from outside: GAZE records a stand-in camera while things go wrong around it, and must go on
// recording each time.
//
// - Another program has its web port: it records, its page is on https, and it takes the port once that is free.
// - It is started a second time: that one ends, the first records on.
// - It asks Windows to stay awake (powercfg /requests).
// - Windows shuts down (its window is told so): it closes by itself, in time.
// - It is ended by force: the ffmpeg programs it started end with it, and its log says so at the next start.
// - It is closed while it waits for a camera: that doesn't take long.
// - As a Windows service: it records. An update that can't start changes nothing. One that starts takes its place; ended by
//   force three times just after that (Windows starts it again each time), the version before is back, and records.
//   ("The version before" is GAZE under a lower number, its bytes changed; the update is GAZE as it was built.)
//
// - The watchdog looks after it: ended by force it is opened again; restarted from its page it closes by itself first. An
//   update of the watchdog that can't start changes nothing, one that starts takes its place. The same as a Windows
//   service, which Windows starts again after the update; removed, nothing of it is left in Windows.
// - It is uninstalled as Windows' Installed apps does: it closes, and the program goes. Keeping the recordings and settings
//   (and the desktop shortcut made in Settings is gone) first; then, put back, with everything ticked in its window, and only a file that isn't GAZE's stays. (UNINSTALL_SHOT: a
//   picture of that window.)
//
// With GAZE_RELEASED (the program of the newest release) it tries the step that every installation takes instead: that
// one updates itself to this one, as a program and as a service. It records on, and the account, the sign-in, the
// camera, the alerts and the recordings are still there.
//
//   cargo build && GAZE_TEST_FFMPEG=<ffmpeg.exe> node tools/e2e/program.js      (as administrator; 4 minutes)
//
// Only Windows has the service, the updates and the sleep; elsewhere those parts are left out (with GAZE_RELEASED, the
// new program is put in place by hand). A computer that has a GAZE service already is left alone. Options
// (environment): GAZE_BIN (default target/debug/nvr).
const { spawn, spawnSync } = require('child_process');
const crypto = require('crypto');
const fs = require('fs');
const http = require('http');
const https = require('https');
const os = require('os');
const path = require('path');

const WIN = process.platform === 'win32';
const BIN = process.env.GAZE_BIN || path.join(__dirname, '..', '..', 'target', 'debug', WIN ? 'nvr.exe' : 'nvr');
const WATCHDOG = path.join(path.dirname(BIN), WIN ? 'gaze-watchdog.exe' : 'gaze-watchdog');
const RELEASED = process.env.GAZE_RELEASED;
const FFMPEG = process.env.GAZE_TEST_FFMPEG || 'ffmpeg';
const [PORT, SECURE, CAMERA, GITHUB] = [18200, 18201, 18202, 18203];
const PAGE = `http://127.0.0.1:${PORT}`;
const LENGTH = 900; // seconds of video: longer than this test

// (By its full name, as Windows writes it in a shortcut: the temporary folder may come as C:\Users\RUNNER~1.)
const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-program-')));
const data = path.join(dir, 'nvr-data');
const config = path.join(dir, 'nvr.toml');
const footage = path.join(dir, 'rec');
const EXE = path.join(dir, WIN ? 'GAZE.exe' : 'GAZE');

const began = Date.now();
const say = (m) => console.log(`${String(Math.round((Date.now() - began) / 1000)).padStart(4)} s  ${m}`);
const sleep = (s) => new Promise((r) => setTimeout(r, s * 1000));
const must = (ok, m) => { if (!ok) throw new Error(m); };
/** Ask `f` again and again until it gives something. */
async function until(what, secs, f) {
  for (const t = Date.now(); Date.now() - t < secs * 1000; await sleep(0.5)) {
    const r = await Promise.resolve().then(f).catch(() => null);
    if (r) return r;
  }
  throw new Error(`${what}: not within ${secs} s`);
}
/** Run a program to its end. */
function run(program, args, secs = 60) {
  const r = spawnSync(program, args, { encoding: 'utf8', timeout: secs * 1000, windowsHide: true, maxBuffer: 1 << 26 });
  return { code: r.status, out: `${r.stdout || ''}${r.stderr || ''}${r.error ? r.error.message : ''}`.trim() };
}
const powershell = (command) => run('powershell', ['-NoProfile', '-NonInteractive', '-Command', command]);

// ---- the stand-in camera, and a stand-in for GitHub ----

function camera(video) {
  http.createServer((q, r) => {
    r.writeHead(200, { 'Content-Type': 'video/mp2t' });
    // From where the picture is now, at its own pace.
    const now = () => Math.floor((Math.min((Date.now() - began) / 1000 / LENGTH, 1) * video.length) / 188) * 188;
    let sent = now();
    const t = setInterval(() => { const to = now(); if (to > sent) r.write(video.subarray(sent, to)); sent = to; }, 50);
    r.on('close', () => clearInterval(t)).on('error', () => clearInterval(t));
  }).listen(CAMERA, '127.0.0.1');
}

const offer = { version: '', program: Buffer.alloc(0), watchdog: '', watchdogProgram: Buffer.alloc(0) };
/** Where GAZE looks for updates in this test. */
const FROM_HERE = { GAZE_UPDATE_WEB: `http://127.0.0.1:${GITHUB}`, GAZE_UPDATE_API: `http://127.0.0.1:${GITHUB}` };
function github() {
  http.createServer((q, r) => {
    if (q.url.endsWith('/releases/latest')) return r.writeHead(302, { Location: `http://127.0.0.1:${GITHUB}/impulsenz/Gaze/releases/tag/v${offer.version}` }).end();
    if (q.url.endsWith('/GAZE.exe.sha256')) return r.end(`${crypto.createHash('sha256').update(offer.program).digest('hex')}  GAZE.exe\n`);
    if (q.url.endsWith('/GAZE.exe')) return r.writeHead(200, { 'Content-Length': offer.program.length }).end(offer.program);
    if (q.url.endsWith('/GAZE-Watchdog.version')) return r.end(`${offer.watchdog}\n`);
    if (q.url.endsWith('/GAZE-Watchdog.exe.sha256')) return r.end(`${crypto.createHash('sha256').update(offer.watchdogProgram).digest('hex')}\n`);
    if (q.url.endsWith('/GAZE-Watchdog.exe')) return r.end(offer.watchdogProgram);
    r.writeHead(404).end();
  }).listen(GITHUB, '127.0.0.1');
}

// ---- what is seen of GAZE from outside ----

let cookie = '';
/** Ask GAZE's page something. */
function ask(base, url, body) {
  return new Promise((done, fail) => {
    const o = { method: body ? 'POST' : 'GET', rejectUnauthorized: false, timeout: 20000, headers: { cookie, ...(body && { 'Content-Type': 'application/json' }) } };
    const q = (base.startsWith('https') ? https : http).request(base + url, o, (r) => {
      let t = '';
      r.on('data', (d) => (t += d)).on('end', () => {
        if (r.headers['set-cookie']) cookie = r.headers['set-cookie'][0].split(';')[0];
        try { r.statusCode < 300 ? done(JSON.parse(t)) : fail(new Error(`${url}: ${r.statusCode} ${t.slice(0, 200)}`)); } catch (e) { fail(e); }
      });
    });
    q.on('error', fail).on('timeout', () => q.destroy(new Error('no answer'))).end(body && JSON.stringify(body));
  });
}
const answers = (base, secs) => until(`the page at ${base}`, secs, () => ask(base, '/api/auth/state'));

/** All that is recorded so far, in bytes. */
function recorded(at = footage) {
  let n = 0;
  for (const e of fs.existsSync(at) ? fs.readdirSync(at, { withFileTypes: true }) : []) {
    const p = path.join(at, e.name);
    try { n += e.isDirectory() ? recorded(p) : e.name.endsWith('.mp4') ? fs.statSync(p).size : 0; } catch { /* just renamed */ }
  }
  return n;
}
async function records(when) {
  const before = recorded();
  await until(`${when}: recording`, 40, () => recorded() > before + 40000);
  say(`${when}: it records`);
}

/** The ffmpeg programs that work for this GAZE. */
function ffmpegs() {
  const all = WIN ? powershell(`Get-CimInstance Win32_Process -Filter "Name='ffmpeg.exe'" | ForEach-Object { "$($_.ProcessId) $($_.CommandLine)" }`) : run('ps', ['-eo', 'pid,args']);
  return all.out.split('\n').filter((l) => /ffmpeg/.test(l) && (l.includes(dir) || l.includes(`:${CAMERA}/`)));
}
/** GAZE's own log says it. */
function logged(what) {
  must(fs.readFileSync(path.join(data, 'nvr.log'), 'utf8').includes(what), `not in GAZE's log: ${what}`);
  say(`in its log: ${what} …`);
}
const kill = (pid) => (WIN ? run('taskkill', ['/f', '/pid', String(pid)]) : process.kill(pid, 'SIGKILL'));

/** The service's process, while it runs. */
function service() {
  const { out } = run('sc.exe', ['queryex', 'GAZE']);
  const pid = Number((out.match(/PID\s*:\s*(\d+)/) || [])[1]);
  return /STATE\s*:\s*4/.test(out) && pid > 0 ? pid : 0;
}
/** Who may change a file or folder, beside Windows (also its installer, S-1-5-80-…) and administrators. */
const changers = (p) => powershell(`(Get-Acl -LiteralPath '${p}').Access | Where-Object { $_.AccessControlType -eq 'Allow' -and ([int]$_.FileSystemRights -band 0x500D0156) } | ForEach-Object { $_.IdentityReference.Translate([System.Security.Principal.SecurityIdentifier]).Value } | Where-Object { $_ -notin 'S-1-5-18', 'S-1-5-32-544' -and $_ -notlike 'S-1-5-80-*' } | Sort-Object -Unique`).out.split(/\s+/).join(' ');
/** What of GAZE's only administrators may change while it is a service. */
const LOCKED = () => [dir, EXE, config, data, path.join(data, 'nvr.log')];
const version = (program = EXE) => run(program, ['--check']).out;
/** A program under another version number (of the same length). */
function numbered(program, from, to) {
  const b = Buffer.from(program);
  for (let i = b.indexOf(from); i >= 0; i = b.indexOf(from, i + 1)) b.write(to, i);
  return b;
}

// ---- the test ----

let gaze = null;
let installed = false;
function start() {
  const p = spawn(EXE, ['--dir', dir], { stdio: 'ignore', windowsHide: true, env: { ...process.env, ...FROM_HERE } });
  p.done = new Promise((r) => p.on('exit', (code) => r(code)));
  return p;
}
const LOGIN = { username: 'admin', password: 'program-test-password-1' };
const setup = () => ask(PAGE, '/api/auth/setup', LOGIN);
/** An update is found and installed, from GAZE's page. */
async function update(number, program) {
  Object.assign(offer, { version: number, program });
  must((await ask(PAGE, '/api/update/check', {})).available, `the update to ${number} is not offered`);
  await ask(PAGE, '/api/update/install', {});
}
async function installService() {
  must(run('sc.exe', ['query', 'GAZE']).code === 1060, 'this computer has a GAZE service: the rest is not tried here');
  installed = true;
  const r = run(EXE, ['--install-service', config, '--dir', dir], 120);
  must(r.code === 0, `--install-service: ${r.code} ${r.out}`);
  await until('the service', 30, service);
  const key = 'HKLM:\\SYSTEM\\CurrentControlSet\\Services\\GAZE';
  const env = Object.entries(FROM_HERE).map(([k, v]) => `'${k}=${v}'`).join(', ');
  powershell(`Set-ItemProperty '${key}' Environment ([string[]](@((Get-ItemProperty '${key}').Environment) + ${env})) -Type MultiString`);
}
function restartService() {
  const r = run(EXE, ['--restart-service'], 120);
  must(r.code === 0, `--restart-service: ${r.code} ${r.out}`);
}
async function uninstallService() {
  const r = run(EXE, ['--uninstall-service'], 120);
  must(LOCKED().every((p) => changers(p)) && !fs.existsSync(path.join(dir, 'gaze-locked.json')), "GAZE's folder is still locked");
  must(r.code === 0 && run('sc.exe', ['query', 'GAZE']).code === 1060, `--uninstall-service: ${r.code} ${r.out}`);
  installed = false;
  await until('its ffmpeg programs ending with it', 15, () => ffmpegs().length === 0);
  say('the service is stopped and gone');
}

async function asAProgram() {
  const other = http.createServer((q, r) => r.end('another program'));
  await new Promise((r) => other.listen(PORT, '127.0.0.1', r));
  gaze = start();
  await answers(`https://127.0.0.1:${SECURE}`, 60);
  await records('another program has its port');
  const at = JSON.parse(fs.readFileSync(path.join(data, 'address.json')));
  must(at.port !== PORT && at.https_port === SECURE, `it says it is at ${JSON.stringify(at)}`);
  other.close();
  other.closeAllConnections();
  await answers(PAGE, 45);
  await records('the port is free: it has it again');

  const second = start();
  must((await Promise.race([second.done, sleep(40).then(() => 'none')])) === 0, 'a second GAZE did not end by itself');
  must(gaze.exitCode === null, 'the first GAZE ended when a second was started');
  await records('started a second time');

  if (WIN) {
    awake();
    const t = Date.now();
    const told = shutsDown();
    must((await Promise.race([gaze.done, sleep(10).then(() => 'none')])) === 0, `GAZE did not close when Windows shut down: ${told}`);
    await until('its ffmpeg programs ending with it', 15, () => ffmpegs().length === 0);
    say(`Windows shuts down: it closed by itself (${told}, ${((Date.now() - t) / 1000).toFixed(1)} s with asking)`);
    logged('Windows is shutting down: GAZE closes');
    gaze = start();
    await answers(PAGE, 60);
    await records('started again');
  }
  must(ffmpegs().length >= 2, `its ffmpeg programs: ${ffmpegs()}`);
  kill(gaze.pid);
  await gaze.done;
  await until('its ffmpeg programs ending with it', 15, () => ffmpegs().length === 0);
  say('ended by force: its ffmpeg programs ended with it');

  if (!WIN) { // (On Windows: --restart-service, below.)
    gaze = start();
    await answers(PAGE, 60);
    logged(ENDED);
    await closes('closed', async () => { gaze.kill('SIGINT'); await gaze.done; });
  }
}

const ENDED = "GAZE wasn't closed the last time";

/** Does what a person does in the "Uninstall GAZE" window that is there now: clicks its buttons and boxes, by their names. */
function press(controls, shot) {
  const r = powershell(`Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms, System.Drawing
    $a = [System.Windows.Automation.AutomationElement]; $named = New-Object System.Windows.Automation.PropertyCondition($a::NameProperty, 'Uninstall GAZE')
    Add-Type -Namespace Gaze -Name Click -MemberDefinition '[DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);'
    $picture = {
      $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds; $m = New-Object System.Drawing.Bitmap($b.Width, $b.Height)
      [System.Drawing.Graphics]::FromImage($m).CopyFromScreen(0, 0, 0, 0, $m.Size); $m.Save('${shot || ''}', [System.Drawing.Imaging.ImageFormat]::Jpeg)
    }
    $first = $true
    foreach ($c in ${controls.map((n) => `'${n}'`).join(', ')}) {
      $e = $null
      for ($i = 0; $i -lt 90 -and -not $e; $i++) {
        foreach ($w in $a::RootElement.FindAll('Children', $named)) { foreach ($x in $w.FindAll('Descendants', [System.Windows.Automation.Condition]::TrueCondition)) { if ($x.Current.ClassName -match 'button' -and ($x.Current.Name -replace '&') -eq $c) { $e = $x } } }
        if (-not $e) { Start-Sleep -Milliseconds 500 }
      }
      if (-not $e) {
        "no '$c' (a desktop: $([Environment]::UserInteractive)). The windows there are:"
        foreach ($w in $a::RootElement.FindAll('Children', [System.Windows.Automation.Condition]::TrueCondition)) {
          "  '$($w.Current.Name)' $($w.Current.ClassName)"
          if ($w.Current.Name -match 'GAZE') { foreach ($x in $w.FindAll('Descendants', [System.Windows.Automation.Condition]::TrueCondition)) { "    $($x.Current.ControlType.ProgrammaticName) '$($x.Current.Name)'" } }
        }
        if ('${shot || ''}') { & $picture }
        exit 1
      }
      [void][Gaze.Click]::PostMessage([IntPtr]$e.Current.NativeWindowHandle, 0xF5, [IntPtr]0, [IntPtr]0) # BM_CLICK
      if ($first -and '${shot || ''}') { Start-Sleep -Seconds 1; & $picture }
      $first = $false
    }`);
  must(r.code === 0, `the uninstall window: ${r.out}`);
}

/** Settings → About → Create a desktop shortcut: it is on that desktop, and opens this GAZE. */
const onDesktop = (which) => powershell(`$f = Join-Path ([Environment]::GetFolderPath('${which}')) 'GAZE.lnk'; if (Test-Path -LiteralPath $f) { (New-Object -ComObject WScript.Shell).CreateShortcut($f).TargetPath }`).out.trim();
async function shortcut(which) {
  await ask(PAGE, '/api/desktop-shortcut', {});
  must(onDesktop(which).toLowerCase() === EXE.toLowerCase(), `no shortcut on the desktop (${which}): ${onDesktop(which)}`);
  say(`a shortcut on the desktop (${which})`);
}

/** Uninstalled the way Windows' Installed apps does it: without the questions first (`--quiet`), then through its window. */
async function uninstalls() {
  const go = async (what, uninstall) => {
    gaze = start();
    await answers(PAGE, 60);
    await records('before it is uninstalled');
    await ask(PAGE, '/api/auth/login', LOGIN);
    await shortcut('Desktop');
    const key = await until('GAZE among the installed apps', 30, () => powershell("(Get-ItemProperty 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\GAZE').QuietUninstallString").out);
    must(key.toLowerCase().startsWith(`"${EXE.toLowerCase()}" --uninstall --dir "`), `Windows would run: ${key}`);
    const t = Date.now();
    await uninstall();
    must((await Promise.race([gaze.done, sleep(60).then(() => 'none')])) === 0, 'GAZE did not close by itself to be uninstalled');
    await until('the program being gone', 60, () => !fs.existsSync(EXE));
    must(!/GAZE/.test(powershell("Get-ChildItem 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall' -Name").out.split('\n').filter((l) => l.trim() === 'GAZE').join()), 'it is still among the installed apps');
    say(`uninstalled ${what}: ${((Date.now() - t) / 1000).toFixed(0)} s`);
  };
  const program = fs.readFileSync(EXE);
  const before = recorded();
  await go('keeping the recordings', () => {
    const r = run(EXE, ['--uninstall', '--dir', dir, config, '--quiet'], 120);
    must(r.code === 0, `--uninstall: ${r.code} ${r.out}`);
  });
  must(!onDesktop('Desktop') && !onDesktop('CommonDesktopDirectory'), 'its shortcut is still on the desktop');
  must(recorded() >= before && fs.existsSync(config) && fs.existsSync(path.join(data, 'nvr.log')), 'recordings or settings are gone, though they were to be kept');
  logged('GAZE closes: it is being uninstalled');
  fs.writeFileSync(EXE, program);
  fs.writeFileSync(path.join(footage, 'mine.txt'), "not GAZE's");
  await go('with everything ticked', async () => {
    const p = spawn(EXE, ['--uninstall', '--dir', dir, config], { stdio: 'ignore' });
    const ended = new Promise((r) => p.on('exit', r));
    press(['Delete everything, to start again fresh', 'Uninstall'], process.env.UNINSTALL_SHOT);
    press(['Yes']);
    must((await ended) === 0, 'the uninstall window: not done');
  });
  await until('everything of GAZE being gone', 60, () => fs.readdirSync(dir).join() === path.basename(footage) && fs.readdirSync(footage).join() === 'mine.txt')
    .catch((e) => { throw new Error(`${e.message}: ${fs.readdirSync(dir)} / ${fs.readdirSync(footage)}`); });
  press(['OK']);
}

/** Windows shuts down, as far as GAZE can tell: its window is asked (WM_QUERYENDSESSION) and told (WM_ENDSESSION). */
function shutsDown() {
  const calls = '[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string c, string t); '
    + '[DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, IntPtr l);';
  const { out } = powershell(`Add-Type -Namespace Gaze -Name Ends -MemberDefinition '${calls}'; $h = [Gaze.Ends]::FindWindow('GAZE.tray', 'GAZE'); `
    + 'if ($h -eq [IntPtr]::Zero) { "it has no window" } else { $a = [Gaze.Ends]::SendMessage($h, 0x11, [IntPtr]0, [IntPtr]0); $t = Get-Date; [void][Gaze.Ends]::SendMessage($h, 0x16, [IntPtr]1, [IntPtr]0); "asked: $a, answered in $([int]((Get-Date) - $t).TotalMilliseconds) ms" }');
  return out;
}

/** It was started a moment ago and waits for its camera, which takes seconds to answer: `close` doesn't. */
async function closes(what, close) {
  const t = Date.now();
  await close();
  const took = (Date.now() - t) / 1000;
  must(took < 6, `${what} while it waited for its camera: that took ${took.toFixed(1)} s`);
  say(`${what} while it waited for its camera: ${took.toFixed(1)} s`);
}

function awake() {
  const { out } = run('powercfg', ['/requests']);
  must(/GAZE is recording cameras/.test(out), `Windows has no request from GAZE to stay awake:\n${out}`);
  say('Windows is asked to stay awake');
}

async function asAService() {
  const mine = changers(dir);
  must(mine, 'only administrators may change this folder: what follows would show nothing');
  await installService();
  await closes('started again as a service', async () => restartService());
  await answers(PAGE, 60);
  logged(ENDED);
  await records('as a Windows service');
  awake();
  await until("GAZE's folder being locked", 60, () => /done": true/.test(fs.readFileSync(path.join(dir, 'gaze-locked.json'), 'utf8')));
  const open = LOCKED().filter((p) => changers(p));
  must(!open.length, `others may still change ${open.map((p) => `${p} (${changers(p)})`)}`);
  must(changers(footage) === mine, `the recordings' rights changed: ${changers(footage)}, not ${mine}`);
  must(changers(path.join(data, 'watchdog', 'commands')) === mine, "the watchdog's icon can't leave commands");
  say('only administrators may change GAZE now, and the recordings are as they were');

  const here = version();
  await setup();
  await shortcut('CommonDesktopDirectory');
  // One that can't start.
  const pid = service();
  await update(`9${here.slice(1)}`, Buffer.alloc(2_000_000, 'not a program '));
  const said = await until('refusing an update that can\'t start', 60, async () => (await ask(PAGE, '/api/update')).error);
  must(/nothing was changed/.test(said) && version() === here && service() === pid, `an update that can't start: ${said}`);
  await records(`an update that can't start changes nothing ("${said}")`);

  // One that starts.
  await update(version(BIN), fs.readFileSync(BIN));
  await until('the new version', 90, () => version() === offer.version && service() && service() !== pid);
  await answers(PAGE, 60);
  await records(`updated from ${here} to ${offer.version}`);
  must(fs.existsSync(path.join(dir, 'GAZE.old.exe')), 'the version before is not kept');
  const noted = () => JSON.parse(fs.readFileSync(path.join(data, 'update.json')));
  for (let n = 1; n <= 3; n++) {
    const p = await until('the service', 90, service);
    await answers(PAGE, 60);
    must(noted().starts === n && !noted().good && !noted().back, `start ${n} of the new version, noted as ${JSON.stringify(noted())}`);
    kill(p);
    await until('Windows starting it again', 120, () => service() && service() !== p);
    say(`ended by force ${n} time(s): Windows started it again`);
  }
  await until('the version before', 90, () => version() === here && service());
  await until('its page', 60, async () => (await ask(PAGE, '/api/auth/state')) && noted().back);
  await records(`${offer.version} ended badly three times: ${here} is back`);
  await uninstallService();
}

// ---- the watchdog ----

const wd = (...p) => path.join(data, 'watchdog', ...p);
const WD_EXE = wd('GAZE-Watchdog.exe');
/** What the watchdog says of itself and of GAZE. */
const watching = () => { const s = JSON.parse(fs.readFileSync(wd('status.json'), 'utf8')); return Date.now() - s.updated < 20000 && s; };
const wdLog = () => fs.readFileSync(wd('watchdog.log'), 'utf8');
const tell = (command) => { fs.mkdirSync(wd('commands'), { recursive: true }); fs.writeFileSync(wd('commands', `1-${command}`), command); };
/** GAZE answers and the watchdog sees it, under another process than `but`. */
const wellAgain = (what, but) => until(what, 90, async () => (await ask(PAGE, '/api/auth/state')) && ((s) => s && s.state === 'watching' && s.gaze_pid && s.gaze_pid !== but && s)(watching()));

/** It opens GAZE again, and closes it the normal way when asked to restart it. */
async function looksAfter(as) {
  const told = fs.readFileSync(path.join(data, 'nvr.log'), 'utf8').split('The watchdog had to restart GAZE').length;
  const { gaze_pid: first } = await wellAgain(`the watchdog ${as}`, 0);
  kill(first);
  const { gaze_pid: second } = await wellAgain('GAZE being opened again by the watchdog', first);
  await records(`the watchdog ${as}: ended by force, GAZE is opened again`);
  const last = await until('GAZE being back noted', 30, () => ((o) => o.back && o)(JSON.parse(fs.readFileSync(wd('history.json')))[0]));
  must(!last.expected && last.well_until && last.log.length > 3, `what happened: ${JSON.stringify(last)}`);
  await until('GAZE telling it', 40, () => fs.readFileSync(path.join(data, 'nvr.log'), 'utf8').split('The watchdog had to restart GAZE').length > told);
  await until('GAZE saying that it records', 40, () => JSON.parse(fs.readFileSync(wd('recording.json'))).records);
  say('you are told that and why, and the watchdog knows that it records');
  const asked = () => fs.readFileSync(path.join(data, 'nvr.log'), 'utf8').split('the watchdog restarts GAZE: GAZE closes').length;
  const before = asked();
  tell('restart-gaze');
  await wellAgain('GAZE being restarted by the watchdog', second);
  must(asked() > before && !/by force/.test(wdLog()), `GAZE didn't close by itself:\n${wdLog()}`);
  await records(`the watchdog ${as}: GAZE closed by itself to be restarted`);
}
/** From `1.7.0` to the version that was built. */
async function watchdogUpdates(as) {
  const number = run(WATCHDOG, ['--version']).out;
  Object.assign(offer, { watchdog: number, watchdogProgram: Buffer.alloc(900_000, 'not a program ') });
  const { pid } = watching();
  tell('update');
  await until("the watchdog refusing an update that can't start", 60, () => /doesn't start on this computer/.test(watching().update_error));
  must(watching().pid === pid, "an update that can't start was put in place");
  offer.watchdogProgram = fs.readFileSync(WATCHDOG);
  tell('update');
  await until('the new watchdog', 120, () => wdLog().split('updated: starting the new version').pop().includes(`watchdog ${number} started`) && watching().pid !== pid);
  await wellAgain('the new watchdog watching', 0);
  say(`the watchdog ${as}: one that can't start is refused, ${number} took its place`);
}
async function watched() {
  const number = run(WATCHDOG, ['--version']).out;
  const old = () => fs.writeFileSync(WD_EXE, WIN ? numbered(fs.readFileSync(WATCHDOG), number, '1.7.0') : fs.readFileSync(WATCHDOG), { mode: 0o755 });
  fs.mkdirSync(wd(), { recursive: true });
  old();
  fs.writeFileSync(wd('settings.toml'), [
    `gaze_exe = '${EXE}'`, `gaze_args = ['${config}', '--dir', '${dir}']`, 'launch = "program"', `check_url = "${PAGE}/api/auth/state"`,
    'check_interval_s = 2', 'restart_delay_s = 1', 'max_restarts = 20', ''].join('\n'));
  // (GAZE isn't running: the watchdog opens it.)
  spawn(WD_EXE, ['--run', '--data', data, ...(WIN ? [] : ['--no-tray'])], { stdio: 'ignore', detached: true, env: { ...process.env, ...FROM_HERE } });
  await looksAfter('as a program');
  if (WIN) await watchdogUpdates('as a program');
  tell('stop');
  await until('the watchdog stopping', 30, () => !watching());
  kill((await until('the watchdog noting GAZE', 5, () => JSON.parse(fs.readFileSync(wd('status.json'))))).gaze_pid);
  await until('its ffmpeg programs ending with it', 15, () => ffmpegs().length === 0);
  await sleep(4);
  must(ffmpegs().length === 0, 'the watchdog was stopped, and still GAZE is opened again');
  say('the watchdog is stopped: GAZE stays closed');
  if (!WIN) return;

  must(run('sc.exe', ['query', 'GazeWatchdog']).code === 1060, 'this computer has a GAZE Watchdog service: the rest is not tried here');
  await until('putting the old watchdog back', 30, () => old() || true);
  installed = true;
  let r = run(WD_EXE, ['--install', '--mode', 'service', '--data', data], 120);
  must(r.code === 0, `--install: ${r.code} ${r.out}`);
  // (It is to look for updates here, as the GAZE service above.)
  const env = Object.entries(FROM_HERE).map(([k, v]) => `'${k}=${v}'`).join(', ');
  powershell(`Set-ItemProperty 'HKLM:\\SYSTEM\\CurrentControlSet\\Services\\GazeWatchdog' Environment ([string[]](${env})) -Type MultiString; Restart-Service GazeWatchdog`);
  await until('the watchdog as a service', 30, () => watching().startup === 'service');
  const runs = () => powershell("(Get-CimInstance Win32_Service -Filter \"Name='GazeWatchdog'\").PathName").out;
  const home = path.join(process.env.ProgramFiles, 'GAZE Watchdog');
  const inPlace = () => runs().startsWith(`"${path.join(home, 'GAZE-Watchdog.exe')}" --service --user S-1-5-21-`);
  const open = [home, path.join(home, 'GAZE-Watchdog.exe')].filter((p) => changers(p));
  must(inPlace(), `its service runs ${runs()}`);
  must(!open.length, `others may change ${open.map((p) => `${p} (${changers(p)}):\n${run('icacls', [p]).out}`).join('\n')}`);
  // One that an older version set up runs from GAZE's folder, and doesn't say whose GAZE it is.
  const serviceRuns = (program, more) => powershell(`Stop-Service GazeWatchdog; Invoke-CimMethod -InputObject (Get-CimInstance Win32_Service -Filter "Name='GazeWatchdog'") -MethodName Change -Arguments @{ PathName = '"${program}" --service ${more}--data "${data}"' }; Start-Service GazeWatchdog`);
  serviceRuns(WD_EXE, '');
  await until('the service moving to Program Files', 60, () => runs().startsWith(`"${path.join(home, 'GAZE-Watchdog.exe')}" --service --data`) && watching().startup === 'service');
  say('the watchdog service of an older version moved to Program Files');
  r = run(WD_EXE, ['--install', '--mode', 'service', '--data', data], 120);
  must(r.code === 0 && inPlace(), `--install again: ${r.code} ${r.out} ${runs()}`);
  await until('the watchdog as a service again', 30, () => watching().startup === 'service');
  await looksAfter('as a service');
  const owned = (by) => {
    const owner = powershell(`$o = Invoke-CimMethod -InputObject (Get-CimInstance Win32_Process -Filter "ProcessId=${watching().gaze_pid}") -MethodName GetOwnerSid; $o.Sid`).out.trim();
    const how = wdLog().split('\n').filter((l) => /GAZE was opened as its user|watchdog's own rights/.test(l)).pop().trim();
    must(owner.startsWith(by) && /as its user/.test(how), `GAZE runs as ${owner}: ${how}`);
    say(how);
    return how;
  };
  owned('S-1-5-21-');
  // Nobody is signed in, as after a power cut: GAZE of an administrator who isn't. (On GitHub's computer only: it makes an account.)
  if (process.env.GITHUB_ACTIONS) {
    const sid = powershell(`$p = ConvertTo-SecureString '${crypto.randomBytes(12).toString('hex')}aA1!' -AsPlainText -Force; $u = New-LocalUser gazetest -Password $p; Add-LocalGroupMember -SID S-1-5-32-544 -Member gazetest; $u.SID.Value`).out.trim();
    must(/^S-1-5-21-[\d-]+$/.test(sid), `an account for the test: ${sid}`);
    must(run('icacls', [dir, '/grant', `*${sid}:(OI)(CI)M`]).code === 0, 'the folder is not for the test account');
    const { gaze_pid: was } = watching();
    serviceRuns(path.join(home, 'GAZE-Watchdog.exe'), `--user ${sid} `);
    kill(was);
    await wellAgain('GAZE being opened for who is not signed in', was);
    must(/isn't signed in/.test(owned(sid)), 'the test account is signed in');
    // (TokenElevation: 1 for a program with an administrator's rights, such as this test.)
    const elevated = (pid) => powershell(`Add-Type -Namespace Gaze -Name Token -MemberDefinition '[DllImport("kernel32.dll")] public static extern IntPtr OpenProcess(uint a, bool i, int p); [DllImport("advapi32.dll")] public static extern bool OpenProcessToken(IntPtr p, uint a, out IntPtr t); [DllImport("advapi32.dll")] public static extern bool GetTokenInformation(IntPtr t, int c, out int v, int l, out int n);'
      $t = [IntPtr]::Zero; $v = -1; $n = 0; [void][Gaze.Token]::OpenProcessToken([Gaze.Token]::OpenProcess(0x1000, $false, ${pid}), 8, [ref]$t); [void][Gaze.Token]::GetTokenInformation($t, 20, [ref]$v, 4, [ref]$n); $v`).out.trim();
    const [here, there] = [elevated(process.pid), elevated(watching().gaze_pid)];
    must(here === '1' && there === '0', `an administrator's rights: this test ${here}, GAZE ${there}`);
    say("and without an administrator's rights");
    await records('for who is not signed in');
    r = run(WD_EXE, ['--install', '--mode', 'service', '--data', data], 120);
    must(r.code === 0 && inPlace(), `--install a third time: ${r.code} ${r.out} ${runs()}`);
    await until('the watchdog as a service once more', 30, () => watching().startup === 'service');
    const { gaze_pid: theirs } = watching();
    kill(theirs);
    await wellAgain('GAZE being opened as before', theirs);
  }
  await watchdogUpdates('as a service');
  must(fs.readFileSync(WD_EXE).equals(fs.readFileSync(WATCHDOG)), "the icon's program is still the old one");
  r = run(WD_EXE, ['--uninstall', '--data', data], 120);
  must(r.code === 0 && run('sc.exe', ['query', 'GazeWatchdog']).code === 1060, `--uninstall: ${r.code} ${r.out}`);
  must(!powershell("(Get-ItemProperty 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run').GazeWatchdog").out, 'its icon still starts when someone signs in');
  must(!fs.existsSync(home), `it left ${home}`);
  installed = false;
  say("the watchdog's service is stopped and gone");
  kill(JSON.parse(fs.readFileSync(wd('status.json'))).gaze_pid);
  await until('its ffmpeg programs ending with it', 15, () => ffmpegs().length === 0);
  // (Its icon, and what GAZE's page does when the watchdog is removed.)
  powershell(`Get-Process | Where-Object { $_.Path -like '${wd()}*' } | Stop-Process -Force`);
  await until('removing the watchdog', 30, () => fs.rmSync(wd(), { recursive: true }) || true);
}

// ---- the newest release updates itself to this version ----

/** What an update must leave as it was: the sign-in, the cameras, the alerts, the recordings (but for the newest one, still being written). */
async function kept() {
  const { user } = await ask(PAGE, '/api/auth/state');
  const { cameras } = await ask(PAGE, '/api/status');
  const list = await ask(PAGE, '/api/recordings?limit=5000');
  const alerts = list.filter((i) => i.kind === 'event').map((i) => `alert ${i.event.id}`);
  const recordings = list.filter((i) => i.kind === 'recording').map((i) => `recording ${i.name}`).slice(1);
  must(user && cameras.length && alerts.length && recordings.length, `there is not much to keep: ${JSON.stringify({ user, cameras: cameras.length, alerts, recordings })}`);
  return [`the sign-in of ${user.username}`, ...cameras.map((c) => `camera ${c.name}`), ...alerts, ...recordings];
}

/** The released GAZE runs and records: it takes the step. `replaced`: resolves once its successor has its place. */
async function takesTheStep(as, replaced) {
  const from = (await ask(PAGE, '/api/status')).version;
  await until('a second recording', 60, async () => (await ask(PAGE, '/api/recordings?types=recording')).length > 1);
  const before = await kept();
  const built = version(BIN);
  if (WIN) {
    // (This version may have the same number still, until it is raised for the next release.)
    const [number, program] = built === from ? [`9${built.slice(1)}`, numbered(fs.readFileSync(BIN), built, `9${built.slice(1)}`)] : [built, fs.readFileSync(BIN)];
    await update(number, program);
  }
  await replaced();
  await answers(PAGE, 90);
  if (WIN) must(version() === offer.version, `it is ${version()} now, not ${offer.version}`);
  await records(`${from} ${as} updated itself to ${WIN ? offer.version : built}`);
  const now = await kept();
  const lost = before.filter((x) => !now.includes(x));
  must(!lost.length, `gone after the update: ${lost.join(', ')}`);
  say(`still there: ${before.length} things (${before.slice(0, 4).join(', ')} …)`);
  // (From 1.0.55 on, GAZE keeps the program of before for a day, to go back to.)
  const old = () => fs.existsSync(path.join(dir, 'GAZE.old.exe'));
  if (WIN && fs.existsSync(path.join(data, 'update.json'))) must(old(), 'the version before is not kept');
  else await until('the program of before being tidied away', 90, () => !old());
}

async function fromTheRelease() {
  gaze = start();
  await answers(PAGE, 60);
  await records('the newest release');
  await setup();
  const old = gaze;
  await takesTheStep('as a program', async () => {
    if (!WIN) {
      old.kill('SIGINT');
      await old.done;
      fs.copyFileSync(BIN, EXE);
      gaze = start();
    }
    must((await Promise.race([old.done, sleep(90).then(() => 'none')])) !== 'none', 'the released GAZE did not end for its update');
  });
  if (!WIN) return;

  // (It was started by the one before.)
  const pid = Number(powershell(`(Get-CimInstance Win32_Process -Filter "Name='GAZE.exe'" | Where-Object ExecutablePath -like '*${path.basename(dir)}*').ProcessId`).out);
  must(pid > 0 && pid !== old.pid, `the new GAZE's process: ${pid}`);
  kill(pid);
  await until('its ffmpeg programs ending with it', 15, () => ffmpegs().length === 0);

  // The same as a service (the released one finds what the new one has written: people can go back to it by hand).
  await until('putting the released GAZE back', 30, () => fs.copyFileSync(RELEASED, EXE) || true);
  await installService();
  restartService();
  await answers(PAGE, 60);
  await records('the newest release as a Windows service');
  const was = service();
  await takesTheStep('as a service', () => until('the new version', 90, () => service() && service() !== was));
  awake();
  await uninstallService();
}

(async () => {
  let failed = null;
  try {
    const made = spawnSync(FFMPEG, ['-v', 'error', '-f', 'lavfi', '-i', `testsrc2=size=320x180:rate=10:duration=${LENGTH}`, ...'-c:v libx264 -preset ultrafast -g 10 -pix_fmt yuv420p -f mpegts pipe:1'.split(' ')], { maxBuffer: 1 << 30 });
    must(made.stdout && made.stdout.length > 1e6, `no test video: ${made.error || made.stderr}`);
    camera(made.stdout);
    github();
    const built = version(BIN);
    must(/^[1-8]\.\d+\.\d+$/.test(built), `${BIN} --check: ${built}`);
    if (RELEASED || !WIN) fs.copyFileSync(RELEASED || BIN, EXE);
    else fs.writeFileSync(EXE, numbered(fs.readFileSync(BIN), built, `0${built.slice(1)}`));
    fs.mkdirSync(data);
    const ffmpeg = FFMPEG.includes('/') || FFMPEG.includes('\\') ? path.resolve(FFMPEG) : FFMPEG;
    fs.writeFileSync(config, [
      '[server]', `listen = "127.0.0.1:${PORT}"`, `https_port = ${SECURE}`, `ffmpeg_path = '${ffmpeg}'`,
      '[storage]', `dir = '${footage}'`, 'segment_seconds = 10', 'min_free_gb = 0.0',
      '[[cameras]]', 'id = "front"', 'name = "Front Door"', `url = "http://127.0.0.1:${CAMERA}/video"`, '',
    ].join('\n'));
    say(`GAZE ${RELEASED ? 'of the newest release' : version()}, ${(made.stdout.length * 8 / LENGTH / 1000).toFixed(0)} kbit/s of video`);
    if (RELEASED) {
      const at = (min) => new Date(Date.now() - min * 60000).toISOString();
      fs.mkdirSync(path.join(footage, 'front', 'events'), { recursive: true });
      fs.writeFileSync(path.join(footage, 'front', 'events', 'events.jsonl'), `${JSON.stringify({ id: 'before-the-update', camera: 'front', start: at(30), end: at(29), labels: [{ label: 'person', score: 0.9 }] })}\n`);
      await fromTheRelease();
    } else {
      await asAProgram();
      if (WIN) await asAService();
      await watched();
      if (WIN) await uninstalls();
    }
    say('all right');
  } catch (e) {
    failed = e;
  }
  if (failed) {
    console.error(`FAILED: ${failed.message}\n--- nvr.log:`);
    try { console.error(fs.readFileSync(path.join(data, 'nvr.log'), 'utf8').split('\n').slice(-60).join('\n')); } catch { /* it never started */ }
    if (WIN) console.error(run('sc.exe', ['queryex', 'GAZE']).out);
    try { console.error(`--- watchdog.log:\n${wdLog().split('\n').slice(-40).join('\n')}\n${fs.readFileSync(wd('status.json'))}`); } catch { /* it wasn't there yet */ }
    // (What was started by the watchdog, and the watchdog.)
    if (fs.existsSync(WD_EXE)) {
      if (WIN && installed) run(WD_EXE, ['--uninstall', '--data', data], 120);
      if (WIN) powershell(`Get-Process | Where-Object { $_.Path -like '${dir}*' } | Stop-Process -Force`);
      else run('pkill', ['-KILL', '-f', dir]);
    }
  }
  if (installed) run(EXE, ['--uninstall-service'], 120);
  if (gaze && gaze.exitCode === null && gaze.signalCode === null) kill(gaze.pid);
  await sleep(2);
  try { fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 }); } catch { /* something still has a file open: left in the temporary folder */ }
  process.exit(failed ? 1 : 0);
})();
