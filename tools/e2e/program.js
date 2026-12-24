// The program itself, from outside: GAZE records a stand-in camera while things go wrong around it, and must go on
// recording each time.
//
// - Another program has its web port: it records, its page is on https, and it takes the port once that is free.
// - It is started a second time: that one ends, the first records on.
// - It asks Windows to stay awake (powercfg /requests).
// - It is ended by force: the ffmpeg programs it started end with it.
// - It is closed while it waits for a camera: that doesn't take long.
// - As a Windows service: it records. An update that can't start changes nothing. One that starts takes its place; ended by
//   force three times just after that (Windows starts it again each time), the version before is back, and records.
//   ("The version before" is GAZE under a lower number, its bytes changed; the update is GAZE as it was built.)
//
//   cargo build && GAZE_TEST_FFMPEG=<ffmpeg.exe> node tools/e2e/program.js      (as administrator; 4 minutes)
//
// Only Windows has the service, the updates and the sleep; elsewhere those parts are left out. A computer that has a GAZE
// service already is left alone. Options (environment): GAZE_BIN (default target/debug/nvr).
const { spawn, spawnSync } = require('child_process');
const crypto = require('crypto');
const fs = require('fs');
const http = require('http');
const https = require('https');
const os = require('os');
const path = require('path');

const WIN = process.platform === 'win32';
const BIN = process.env.GAZE_BIN || path.join(__dirname, '..', '..', 'target', 'debug', WIN ? 'nvr.exe' : 'nvr');
const FFMPEG = process.env.GAZE_TEST_FFMPEG || 'ffmpeg';
const [PORT, SECURE, CAMERA, GITHUB] = [18200, 18201, 18202, 18203];
const PAGE = `http://127.0.0.1:${PORT}`;
const LENGTH = 900; // seconds of video: longer than this test

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-program-'));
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

const offer = { version: '', program: Buffer.alloc(0) };
function github() {
  http.createServer((q, r) => {
    if (q.url.endsWith('/releases/latest')) return r.writeHead(302, { Location: `http://127.0.0.1:${GITHUB}/impulsenz/Gaze/releases/tag/v${offer.version}` }).end();
    if (q.url.endsWith('/GAZE.exe.sha256')) return r.end(`${crypto.createHash('sha256').update(offer.program).digest('hex')}  GAZE.exe\n`);
    if (q.url.endsWith('/GAZE.exe')) return r.writeHead(200, { 'Content-Length': offer.program.length }).end(offer.program);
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
const kill = (pid) => (WIN ? run('taskkill', ['/f', '/pid', String(pid)]) : process.kill(pid, 'SIGKILL'));

/** The service's process, while it runs. */
function service() {
  const { out } = run('sc.exe', ['queryex', 'GAZE']);
  const pid = Number((out.match(/PID\s*:\s*(\d+)/) || [])[1]);
  return /STATE\s*:\s*4/.test(out) && pid > 0 ? pid : 0;
}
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
  const p = spawn(EXE, ['--dir', dir], { stdio: 'ignore', windowsHide: true });
  p.done = new Promise((r) => p.on('exit', (code) => r(code)));
  return p;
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

  if (WIN) awake();
  must(ffmpegs().length >= 2, `its ffmpeg programs: ${ffmpegs()}`);
  kill(gaze.pid);
  await gaze.done;
  await until('its ffmpeg programs ending with it', 15, () => ffmpegs().length === 0);
  say('ended by force: its ffmpeg programs ended with it');

  if (!WIN) { // (On Windows: --restart-service, below.)
    gaze = start();
    await answers(PAGE, 60);
    await closes('closed', async () => { gaze.kill('SIGINT'); await gaze.done; });
  }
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
  must(run('sc.exe', ['query', 'GAZE']).code === 1060, 'this computer has a GAZE service: the rest is not tried here');
  installed = true;
  let r = run(EXE, ['--install-service', config, '--dir', dir], 120);
  must(r.code === 0, `--install-service: ${r.code} ${r.out}`);
  await until('the service', 30, service);
  // Its updates come from this test.
  const key = 'HKLM:\\SYSTEM\\CurrentControlSet\\Services\\GAZE';
  const env = ['GAZE_UPDATE_WEB', 'GAZE_UPDATE_API'].map((n) => `'${n}=http://127.0.0.1:${GITHUB}'`).join(', ');
  powershell(`Set-ItemProperty '${key}' Environment ([string[]](@((Get-ItemProperty '${key}').Environment) + ${env})) -Type MultiString`);
  await closes('started again as a service', async () => { r = run(EXE, ['--restart-service'], 120); });
  must(r.code === 0, `--restart-service: ${r.code} ${r.out}`);
  await answers(PAGE, 60);
  await records('as a Windows service');
  awake();

  const here = version();
  await ask(PAGE, '/api/auth/setup', { username: 'admin', password: 'program-test-password-1' });
  const update = async (number, program) => {
    Object.assign(offer, { version: number, program });
    must((await ask(PAGE, '/api/update/check', {})).available, `the update to ${number} is not offered`);
    await ask(PAGE, '/api/update/install', {});
  };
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

  r = run(EXE, ['--uninstall-service'], 120);
  must(r.code === 0 && run('sc.exe', ['query', 'GAZE']).code === 1060, `--uninstall-service: ${r.code} ${r.out}`);
  installed = false;
  await until('its ffmpeg programs ending with it', 15, () => ffmpegs().length === 0);
  say('the service is stopped and gone');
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
    WIN ? fs.writeFileSync(EXE, numbered(fs.readFileSync(BIN), built, `0${built.slice(1)}`)) : fs.copyFileSync(BIN, EXE);
    fs.mkdirSync(data);
    const ffmpeg = FFMPEG.includes('/') || FFMPEG.includes('\\') ? path.resolve(FFMPEG) : FFMPEG;
    fs.writeFileSync(config, [
      '[server]', `listen = "127.0.0.1:${PORT}"`, `https_port = ${SECURE}`, `ffmpeg_path = '${ffmpeg}'`,
      '[storage]', `dir = '${footage}'`, 'segment_seconds = 10', 'min_free_gb = 0.0',
      '[[cameras]]', 'id = "front"', 'name = "Front Door"', `url = "http://127.0.0.1:${CAMERA}/video"`, '',
    ].join('\n'));
    say(`GAZE ${version()}, ${(made.stdout.length * 8 / LENGTH / 1000).toFixed(0)} kbit/s of video`);
    await asAProgram();
    if (WIN) await asAService();
    say('all right');
  } catch (e) {
    failed = e;
  }
  if (failed) {
    console.error(`FAILED: ${failed.message}\n--- nvr.log:`);
    try { console.error(fs.readFileSync(path.join(data, 'nvr.log'), 'utf8').split('\n').slice(-60).join('\n')); } catch { /* it never started */ }
    if (WIN) console.error(run('sc.exe', ['queryex', 'GAZE']).out);
  }
  if (installed) run(EXE, ['--uninstall-service'], 120);
  if (gaze && gaze.exitCode === null && gaze.signalCode === null) kill(gaze.pid);
  await sleep(2);
  try { fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 }); } catch { /* something still has a file open: left in the temporary folder */ }
  process.exit(failed ? 1 : 0);
})();
