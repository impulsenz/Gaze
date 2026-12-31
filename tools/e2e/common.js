// What the page tests share: GAZE in a folder of its own, a browser that is signed in to it, and the end: everything
// stopped, the folder removed, what was wrong printed. Not a test; each of the others runs by itself:
//
//   cargo build && node tools/e2e/<name>.js          # needs Node + Playwright, some also ffmpeg
//
// Options (environment): GAZE_BIN (the program under test, else target/debug), SHOTS=<folder> to keep the pictures they take,
// GAZE_PORT (else 18181; some use the next ones too): for several at once, numbers 10 apart.
const { chromium } = require('playwright');
const { spawn, spawnSync, execFileSync } = require('child_process');
const fs = require('fs'), http = require('http'), os = require('os'), path = require('path');

const ROOT = path.join(__dirname, '..', '..'), WIN = process.platform === 'win32';
const BIN = process.env.GAZE_BIN || path.join(ROOT, 'target', 'debug', WIN ? 'nvr.exe' : 'nvr');
const PORT = +(process.env.GAZE_PORT || 18181);
const SHOTS = process.env.SHOTS || '';
if (SHOTS) fs.mkdirSync(SHOTS, { recursive: true });
/** The first account of every test. */
const LOGIN = { username: 'admin', password: 'page-test-password-1' };

/** What was wrong: the test goes on, and fails at its end (one whose steps build on each other, `strict`, ends at once). */
const problems = []; let strict = false;
const fail = (what) => { if (strict) throw new Error(what); problems.push(what); };
const must = (ok, what) => { if (!ok) fail(what); return !!ok; };
// (Stopped by hand or for taking too long: what it started ends too, see `start`.)
for (const s of ['SIGINT', 'SIGTERM']) process.on(s, () => process.exit(1));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
/** Waits until `f` gives something true, and gives that; after `ms` false, and a problem (without `what`: none). */
async function until(what, ms, f) {
  let why = '';
  for (const t = Date.now(); Date.now() - t < ms; await sleep(100)) {
    try { const r = await f(); if (r) return r; why = ''; } catch (e) { why = `: ${e.message.split('\n')[0]}`; }
  }
  if (what) fail(`${what}: not within ${ms / 1000} s${why}`);
  return false;
}

/** The sections of Settings, as the page has them. */
const sections = () => fs.readFileSync(path.join(ROOT, 'static', 'app.js'), 'utf8').match(/const SECTIONS = \[([^\]]*)\]/)[1].match(/[\w-]+/g);

// ---- footage ----

function ffmpeg(...args) {
  const r = spawnSync('ffmpeg', ['-v', 'error', '-y', ...args], { maxBuffer: 1 << 30 });
  if (r.status !== 0) throw new Error(`ffmpeg ${args.join(' ')}: ${r.stderr || r.error}`);
}
const X264 = ['-c:v', 'libx264', '-preset', 'ultrafast', '-pix_fmt', 'yuv420p'];
/** The time in a recording's file name: "2026-12-27_08-00-00Z". */
const stamp = (t) => `${new Date(t).toISOString().slice(0, 19).replace('T', '_').replace(/:/g, '-')}Z`;
/** A recording in the folder `at`: a copy of `film` as the file of the camera `id` from `from` to `to` (GAZE goes by its date). */
function recording(at, id, film, from, to) {
  fs.mkdirSync(at, { recursive: true });
  const f = path.join(at, `${id}_${stamp(from)}.mp4`);
  fs.copyFileSync(film, f); fs.utimesSync(f, new Date(to), new Date(to));
}
/** The time-lapse pictures of the hour from `h` (one every 10 s) in a camera's folder: copies of one sheet of 10 × 10. */
function lapse(at, h, sheet, have = [[0, 359]]) {
  const dir = path.join(at, '.scrub'); fs.mkdirSync(dir, { recursive: true });
  for (let k = 0; k < 4; k++) fs.copyFileSync(sheet, path.join(dir, `${h}-${k}.jpg`));
  fs.writeFileSync(path.join(dir, `${h}.json`), JSON.stringify({ h, interval: 10, tw: 256, th: 144, slots: 360, pages: 4, aspect: 16 / 9, have, pv: [1, 2, 3, 4] }));
}

/** Answers a request with this video, over and over, for as long as somebody watches. */
function broadcast(file, r) {
  const f = spawn('ffmpeg', ['-v', 'error', '-re', '-stream_loop', '-1', '-i', file, '-c', 'copy', '-f', 'mpegts', 'pipe:1'], { stdio: ['ignore', 'pipe', 'ignore'] });
  const end = () => f.kill();
  r.writeHead(200, { 'Content-Type': 'video/mp2t' });
  f.stdout.pipe(r); r.on('close', end).on('error', end);
  process.on('exit', end); f.on('exit', () => process.off('exit', end));
}
/** Stand-in cameras, each a colour: http://127.0.0.1:<port>/<name>/<main or sub>. `other(q, r)` answers what is not video (true). */
function cameras(dir, port, colours, other = () => false) {
  const file = (n, q) => path.join(dir, `${n}-${q}.ts`);
  for (const [n, colour] of Object.entries(colours)) for (const [q, size] of [['main', '1280x720'], ['sub', '320x180']])
    ffmpeg('-f', 'lavfi', '-i', `color=${colour}:size=${size}:rate=10:duration=10`, ...X264, '-g', '10', file(n, q));
  http.createServer((q, r) => { if (!other(q, r)) broadcast(file(...q.url.split('/').slice(1)), r); }).listen(port, '127.0.0.1');
}

// ---- GAZE ----

/** A camera in the settings file. Without `url` it isn't there: enough for a page to show its place. */
const cam = (id, more = 'record_mode = "off"\n', { name = id, url = `rtsp://127.0.0.1:1/${id}` } = {}) => `\n[[cameras]]\nid = "${id}"\nname = "${name}"\nurl = "${url}"\n${more}`;

// (Stopped and removed at the end.)
const running = new Set(), folders = [];

/** A folder for GAZE, with its settings: `toml` after what they all need, `storage` more lines for that part. */
function folder(name, { port = PORT, toml = '', storage = '' }) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), `gaze-${name.replace(/\W/g, '-')}-`));
  folders.push(dir);
  fs.mkdirSync(path.join(dir, 'nvr-data'));
  // Not offered the watchdog (as if its "Don't ask me again" was ticked): its box would cover the page.
  fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), '');
  // (The video streams have one port: off, but for the test that is about them.)
  // (https is always on, and has a port of its own too. Nothing kept free: on a drive that is nearly full GAZE would delete
  // the older recordings. The encoder chosen: finding the best one, after a first start, starts the cameras again.)
  fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nlisten = "127.0.0.1:${port}"\nhttps_port = ${port + 1000}\n[storage]\nmin_free_gb = 0.0\n${storage}[hardware]\nauto = false\nencoder = "libx264"\nhwaccel = "none"\n${toml.includes('[share]') ? '' : '[share]\nport = 0\n'}${toml}`);
  return dir;
}

/** Starts GAZE in `dir`, and gives it once it answers: `stop()` ends it and waits until it has written everything. */
async function start(dir, env = {}, port = PORT) {
  const p = spawn(BIN, ['--dir', dir], { stdio: ['ignore', 'pipe', 'pipe'], detached: !WIN, env: { ...process.env, ...env } });
  let said = '';
  for (const s of [p.stdout, p.stderr]) s.on('data', (d) => { said = (said + d).slice(-2000); });
  p.on('error', (e) => { said += e.message; });
  const gone = () => !p.pid || p.exitCode !== null || p.signalCode !== null;
  // (The programs GAZE started are ended with it: left running, they keep its folder and their ports in use. Only while
  // it runs: a finished program's number can be given to another.)
  const end = () => { try { if (gone()) return; if (WIN) execFileSync('taskkill', ['/pid', String(p.pid), '/t', '/f'], { stdio: 'ignore' }); else process.kill(-p.pid); } catch { /* gone in between */ } };
  process.on('exit', end);
  const gaze = { stop: () => new Promise((r) => { running.delete(gaze); if (gone()) return r(); p.once('exit', r); end(); setTimeout(r, 5000); }) };
  running.add(gaze);
  const answers = () => fetch(`http://127.0.0.1:${port}/api/auth/state`).then((r) => r.ok, () => false);
  if (!await until('', 60000, async () => gone() || await answers()) || gone()) throw new Error(`GAZE did not start:\n${said}`);
  return gaze;
}

/** Makes the first account in this browser, and opens a page whose script errors are problems. */
async function signIn(ctx, base) {
  const r = await ctx.request.post(`${base}/api/auth/setup`, { data: LOGIN });
  if (!r.ok()) throw new Error(`the first account: ${r.status()} ${await r.text()}`);
  const page = await ctx.newPage();
  page.on('pageerror', (e) => problems.push(`script error: ${e.message}${((e.stack || '').match(/\n\s+at .*/g) || []).slice(0, 4).join('')}`));
  return page;
}

/**
 * A whole test: GAZE on PORT with the settings `toml` and `storage`, what `files(dir)` puts in its folder,
 * and more environment (`env(dir)`); then `body({ dir, base, gaze, browser, ctx, page })`, signed in, in a window of `view`.
 * At the end: what was wrong, with the end of GAZE's log.
 */
async function test(name, { toml, storage, files, env = () => ({}), view = { width: 1440, height: 900 }, strict: atOnce = false }, body) {
  const base = `http://127.0.0.1:${PORT}`, dir = folder(name, { toml, storage });
  let browser = null;
  try {
    if (files) await files(dir);
    const gaze = await start(dir, env(dir));
    browser = await chromium.launch();
    const ctx = await browser.newContext({ viewport: view }), page = await signIn(ctx, base);
    strict = atOnce;
    await body({ dir, base, gaze, browser, ctx, page });
  } catch (e) { problems.push(e.stack); }
  if (browser) await browser.close();
  for (const g of running) await g.stop();
  const wrong = [...new Set(problems)];
  for (const p of wrong.slice(0, 40)) console.error(`FAIL: ${p}`);
  if (wrong.length > 40) console.error(`… and ${wrong.length - 40} more`);
  if (wrong.length) try { console.error(`--- nvr.log:\n${fs.readFileSync(path.join(dir, 'nvr-data', 'nvr.log'), 'utf8').split('\n').slice(-100).join('\n')}`); } catch { /* it never started */ }
  // (Windows may still hold a file: then the temporary folder stays.)
  for (const d of folders) try { fs.rmSync(d, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }); } catch { /* left */ }
  if (!wrong.length) console.log(`${name} e2e ok`);
  process.exit(wrong.length ? 1 : 0);
}

module.exports = { ROOT, WIN, PORT, SHOTS, LOGIN, problems, fail, must, sleep, until, sections, ffmpeg, X264, recording, lapse, stamp, broadcast, cameras, cam, folder, start, signIn, test };
