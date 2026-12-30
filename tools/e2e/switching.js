// Going from one camera to another, live and recorded, in a browser: the picture is always the camera's that was asked
// for, it moves, and nothing of the camera before stays on it.
//
// The stand-in cameras (and their recordings) are each one plain colour, so a look at the screen tells whose picture it is.
//
// - A camera opened, another page, then another camera: live, playing a recording, and Recordings in Live.
// - Straight from one camera to the next, faster than they can load, also with a slow and with a silent connection.
// - Dragging one camera's timeline, or a recording just asked for, while going to the next camera.
// - Recordings: one camera, another one, all of them, faster than they can load.
// - The menu of a right-click on a live picture: standard or HD, and the rest of it.
//
//   cargo build && node tools/e2e/switching.js          # GAZE_BIN, GAZE_PORT (18240, and the next one); about 2 minutes, less with PART=live, recorded or menu; needs ffmpeg
const { chromium } = require('playwright');
const { spawn, spawnSync, execFileSync } = require('child_process');
const fs = require('fs'), http = require('http'), os = require('os'), path = require('path'), zlib = require('zlib');
const BIN = process.env.GAZE_BIN || path.join(__dirname, '..', '..', 'target', 'debug', process.platform === 'win32' ? 'nvr.exe' : 'nvr');
const PORT = +(process.env.GAZE_PORT || 18240), CAMERA = PORT + 1, BASE = `http://127.0.0.1:${PORT}`;
const PART = process.env.PART, part = (p) => !PART || PART === p; // (only that part: live, recorded or menu)
const problems = [], must = (ok, what) => { if (!ok) problems.push(what); }, sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (ms, f) => { for (const t = Date.now(); Date.now() - t < ms; await sleep(150)) if (await f()) return true; return false; };
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-switch-')), rec = path.join(dir, 'footage');
const ffmpeg = (args) => { const r = spawnSync('ffmpeg', ['-v', 'error', '-y', ...args]); if (r.status !== 0) throw new Error(`ffmpeg ${args.join(' ')}: ${r.stderr || r.error}`); };
const x264 = '-c:v libx264 -preset ultrafast -pix_fmt yuv420p'.split(' ');
const CAMS = { red: 'red', green: 'lime', blue: 'blue' };

function cameras() {
  const file = (n, q) => path.join(dir, `${n}-${q}.ts`);
  for (const [n, colour] of Object.entries(CAMS)) for (const [q, size] of [['main', '1280x720'], ['sub', '320x180']])
    ffmpeg(['-f', 'lavfi', '-i', `color=${colour}:size=${size}:rate=10:duration=10`, ...x264, '-g', '10', file(n, q)]);
  http.createServer((q, r) => {
    const [, n, s] = q.url.split('/'), f = spawn('ffmpeg', ['-v', 'error', '-re', '-stream_loop', '-1', '-i', file(n, s), '-c', 'copy', '-f', 'mpegts', 'pipe:1'], { stdio: ['ignore', 'pipe', 'ignore'] });
    r.writeHead(200, { 'Content-Type': 'video/mp2t' });
    f.stdout.pipe(r); r.on('close', () => f.kill()).on('error', () => f.kill()); process.on('exit', () => f.kill());
  }).listen(CAMERA, '127.0.0.1');
}
const p2 = (n) => String(n).padStart(2, '0');
const utc = (d) => `${d.getUTCFullYear()}-${p2(d.getUTCMonth() + 1)}-${p2(d.getUTCDate())}_${p2(d.getUTCHours())}-${p2(d.getUTCMinutes())}-${p2(d.getUTCSeconds())}Z`;
/** The last hour of each camera, in files of ten minutes, as GAZE records them. */
function footage() {
  for (const [n, colour] of Object.entries(CAMS)) {
    const at = path.join(rec, n), one = path.join(dir, `${n}.mp4`), now = Math.floor(Date.now() / 1000) * 1000;
    fs.mkdirSync(at, { recursive: true });
    ffmpeg(['-f', 'lavfi', '-i', `color=${colour}:size=320x180:rate=2:duration=600`, ...x264, '-g', '2', '-movflags', '+frag_keyframe+empty_moov+default_base_moof', one]);
    for (let i = 6; i > 0; i--) {
      const from = new Date(now - i * 600000), f = path.join(at, `${n}_${utc(from)}.mp4`), end = new Date(from.getTime() + 600000);
      fs.copyFileSync(one, f); fs.utimesSync(f, end, end);
    }
    // Its time-lapse pictures, one every 10 s.
    const sheet = path.join(dir, `${n}.jpg`); fs.mkdirSync(path.join(at, '.scrub'));
    ffmpeg(['-f', 'lavfi', '-i', `color=${colour}:size=2560x1440`, '-frames:v', '1', sheet]);
    for (let h = Math.floor(now / 3600000) * 3600000, i = 0; i < 3; i++, h -= 3600000) {
      for (let k = 0; k < 4; k++) fs.copyFileSync(sheet, path.join(at, '.scrub', `${h}-${k}.jpg`));
      fs.writeFileSync(path.join(at, '.scrub', `${h}.json`), JSON.stringify({ h, interval: 10, tw: 256, th: 144, slots: 360, pages: 4, aspect: 16 / 9, have: [[0, 359]], pv: [1, 2, 3, 4] }));
    }
  }
}

(async () => {
  cameras(); footage();
  fs.mkdirSync(path.join(dir, 'nvr-data'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), '');
  fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nlisten = "127.0.0.1:${PORT}"\nhttps_port = 0\n[hardware]\nauto = false\nencoder = "libx264"\nhwaccel = "none"\n[storage]\ndir = ${JSON.stringify(rec)}\nmin_free_gb = 0.0\ntimelapse_seconds = 10\n`
    + Object.keys(CAMS).map((n) => `\n[[cameras]]\nid = "${n}"\nname = "${n}"\nurl = "http://127.0.0.1:${CAMERA}/${n}/main"\nlive_url = "http://127.0.0.1:${CAMERA}/${n}/sub"\nrecord_mode = "off"\n`).join(''));
  const server = spawn(BIN, ['--dir', dir], { stdio: 'ignore' });
  const stop = () => { try { if (server.exitCode === null && server.signalCode === null) { if (process.platform === 'win32') execFileSync('taskkill', ['/pid', String(server.pid), '/t', '/f'], { stdio: 'ignore' }); else server.kill(); } } catch {} };
  process.on('exit', stop);
  if (!await until(60000, () => fetch(`${BASE}/api/auth/state`).then((r) => r.ok, () => false))) { console.error('GAZE did not start'); process.exit(2); }
  const browser = await chromium.launch(), ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  await ctx.request.post(`${BASE}/api/auth/setup`, { data: { username: 'admin', password: 'switch-test-password-1' } });
  const page = await ctx.newPage();
  page.setDefaultTimeout(10000);
  page.on('pageerror', (e) => problems.push('script error: ' + e.message));
  // Live video connections: as they are, late, or open without a word (a camera or a network that hangs).
  let line = () => 'ok';
  await page.routeWebSocket(/\/live\/[^/]+\/video/, (ws) => {
    const how = line(ws.url()), to = ws.connectToServer();
    if (how === 'silent') to.onMessage(() => {});
    else if (how === 'late') to.onMessage((m) => setTimeout(() => { try { ws.send(m); } catch {} }, 1200));
  });

  /** Whose colour is in the middle of the picture `sel`, as the screen shows it. */
  const colour = async (sel) => {
    const box = await page.locator(sel).first().boundingBox(); if (!box) return 'nothing';
    // (Beside the middle: a spinner or a button may be there.)
    const png = await page.screenshot({ clip: { x: box.x + box.width * 0.3, y: box.y + box.height * 0.35, width: 8, height: 8 } });
    // (The first pixel of a PNG's first line is written as it is.)
    let data = Buffer.alloc(0);
    for (let i = 8; i < png.length;) { const n = png.readUInt32BE(i); if (png.toString('latin1', i + 4, i + 8) === 'IDAT') data = Buffer.concat([data, png.subarray(i + 8, i + 8 + n)]); i += n + 12; }
    const [, r, g, b] = zlib.inflateSync(data);
    return r > 150 && g < 100 && b < 100 ? 'red' : g > 150 && r < 100 && b < 100 ? 'green' : b > 150 && r < 100 && g < 100 ? 'blue' : `rgb ${r},${g},${b}`;
  };
  /** The picture is this camera's within `ms`, and stays so. */
  const shows = async (what, id, sel = '#focus-surface', ms = 6000) => {
    let c; const ok = await until(ms, async () => (c = await colour(sel)) === id);
    if (ok) { await sleep(700); c = await colour(sel); }
    if (c !== id) { problems.push(`${what}: shows ${c}, not ${id}`); if (process.env.SHOTS) await page.screenshot({ path: path.join(process.env.SHOTS, `switch-${problems.length}.png`) }); }
    return c === id;
  };
  /** The live video of the opened camera plays (its clock goes on). */
  const plays = async (what, sel = '#focus-surface > video.live-v') => {
    const at = () => page.evaluate((s) => { const v = [...document.querySelectorAll(s)]; return v.length === 1 && v[0].parentElement.classList.contains('mse') ? v[0].currentTime : -v.length; }, sel);
    let a = 0;
    if (!await until(8000, async () => (a = await at()) > 0)) return problems.push(`${what}: no live video (${a})`);
    await sleep(900); const b = await at();
    must(b > a, `${what}: the live video stands still`);
  };
  const go = (h) => page.evaluate((x) => { location.hash = x; }, h);
  /** A recording of the opened camera, from `ago` ms ago. */
  const play = (id, ago) => page.evaluate(([i, a]) => camTl.id === i && camTl.data && camTl.data.segments.length > 0 && (camTl.playAt(Date.now() - a), true), [id, ago]);
  const step = (s) => { if (process.env.VERBOSE) console.log(`${((Date.now() - t0) / 1000).toFixed(0)} s ${s} (${problems.length})`); }, t0 = Date.now();

  await page.goto(`${BASE}/#live/red`);
  const ids = Object.keys(CAMS);
  if (part('live')) {
  // ---- another page in between ----
  // (The very first video after GAZE's start: a busy computer needs longer.)
  await shows('opened', 'red', '#focus-surface', 20000); await plays('opened');
  for (const [away, stay] of [['#settings/overview', 300], ['#recordings', 3500], ['#system', 6500]]) {
    await go(away); await sleep(stay); await go('#live/green');
    await shows(`live, ${away} for ${stay} ms, then another camera`, 'green'); await plays(`live after ${away} for ${stay} ms`);
    await go('#live/red'); await shows('and back', 'red');
  }
  step('pages');
  must(await until(8000, () => play('red', 1500000)), 'no footage of the opened camera'); await sleep(1500);
  await go('#settings/overview'); await sleep(600); await go('#live/blue');
  await shows('a recording played, another page, another camera', 'blue'); await plays('after a recording');
  }
  if (part('recorded')) {
  // ---- Recordings in Live, another page, and back ----
  await go('#recordings'); await page.waitForSelector('#tl-videos .surface[data-cam=red]'); await sleep(800);
  await page.evaluate(() => tlGoLive());
  await shows('Recordings, live', 'red', '#tl-videos .surface[data-cam=red]');
  await go('#system'); await sleep(3500); await go('#recordings');
  for (const id of ['red', 'blue']) await shows('Recordings in Live, another page, and back', id, `#tl-videos .surface[data-cam=${id}]`);
  must(await page.evaluate(() => !document.querySelector('.park-still')), 'a still is left on a picture');
  step('recordings live');
  }
  if (part('live')) {
  // ---- from camera to camera ----
  await go('#live/red'); await plays('before going round');
  for (const [name, f, gap] of [['fast', () => 'ok', 120], ['a little slower', () => 'ok', 900], ['late', () => 'late', 700]]) {
    line = f;
    for (let i = 0; i < 9; i++) { await go('#live/' + ids[i % 3]); await sleep(gap); }
    await go('#live/green'); await shows(`from camera to camera, ${name}`, 'green'); await plays(`from camera to camera, ${name}`);
  }
  step('round');
  // (A connection that says nothing: the still pictures show the camera, and a new connection is made.)
  let n = 0; line = (u) => /blue/.test(u) && n++ === 0 ? 'silent' : 'ok';
  await sleep(5500); await go('#live/blue'); await shows('a silent connection', 'blue');
  must(await until(20000, () => page.evaluate(() => document.getElementById('focus-surface').classList.contains('mse'))), 'a silent connection is never made again');
  line = () => 'ok';
  step('silent');
  }
  if (part('recorded')) {
  // ---- timelines ----
  let slow = 0;
  await page.route(/\/(scrub|scrub-ov|frame\.jpg|api\/scrub)/, async (r) => { if (slow) await sleep(slow); r.continue().catch(() => {}); });
  for (const ago of [1500000, 4000]) {
    await go('#live/red'); await until(8000, () => page.evaluate(() => camTl.id === 'red' && !!camTl.data)); slow = 900;
    await page.evaluate((a) => { camTl.dragging = true; camTl.scrubT = Date.now() - a; camTl.scrubTo(camTl.scrubT); camTl.dragging = false; }, ago);
    await go('#live/green'); await sleep(2000);
    await shows(`a time-lapse picture of ${ago / 1000} s ago still on its way`, 'green'); slow = 0;
  }
  // (Dropped there, the video plays: the picture that arrives late doesn't lie down over it.)
  await go('#live/red'); await until(8000, () => page.evaluate(() => camTl.id === 'red' && !!camTl.data)); slow = 1500;
  await page.evaluate(() => { scrub.pages.clear(); bmClear(); camTl.dragging = true; const T = camTl.scrubT = Date.now() - 1200000; camTl.scrubTo(T); camTl.dragging = false; camTl.playAt(T); });
  await sleep(3500); slow = 0;
  must(await page.evaluate(() => $('focus-sprite').hidden && focusPlayer.video.currentTime > 0), 'a late time-lapse picture covers the recording');
  await until(8000, () => play('red', 1500000)); await go('#live/blue');
  await shows('a recording just asked for', 'blue'); await plays('after a recording just asked for');
  await until(8000, () => play('blue', 1500000)); await sleep(200); await shows('its recording', 'blue');
  await page.evaluate(() => stopFocusPlayback()); await shows('back to live', 'blue'); await plays('back to live');
  step('camera timeline');
  await go('#recordings'); await page.waitForSelector('#tl-videos .surface[data-cam=red]');
  for (const gap of [60, 700]) {
    await page.evaluate(() => { tlLeaveLive(); jumpTo(Date.now() - 1500000); }); await sleep(500);
    for (let i = 0; i < 6; i++) { await page.evaluate((id) => { rec.cameras = new Set([id]); renderFilters(); loadTimeline(); }, ids[i % 3]); await sleep(gap); }
    await page.evaluate(() => { rec.cameras = new Set(['green']); renderFilters(); loadTimeline(); }); await sleep(1200);
    must(await page.evaluate(() => [...document.querySelectorAll('#tl-videos .surface')].map((x) => x.dataset.cam).join()) === 'green', 'Recordings: another camera than the one chosen');
    await shows(`Recordings, from camera to camera every ${gap} ms`, 'green', '#tl-videos .surface');
    await page.evaluate(() => tlAllCameras()); await page.waitForSelector('#tl-videos .surface[data-cam=blue]');
    for (const id of ids) await shows('Recordings, all cameras again', id, `#tl-videos .surface[data-cam=${id}]`);
  }
  // (Paused, and the footage doesn't come: it is asked for again by itself.)
  let fail = 1; await page.route(/\/api\/hls\/green\//, (r) => fail-- > 0 ? r.fulfill({ status: 404 }) : r.continue());
  await page.evaluate(() => { for (const e of document.querySelectorAll('#tl-videos .surface')) freeSurface(e); jumpTo(Date.now() - 1400000); });
  await shows('Recordings, footage that did not come at first', 'green', '#tl-videos .surface[data-cam=green]', 12000);
  must(fail < 0, 'Recordings: footage that did not come was not asked for again');
  // (The answer about the cameras chosen before arrives after the one about those chosen now.)
  await page.route(/\/api\/timeline\?/, async (r) => { if (/cameras=red/.test(r.request().url())) await sleep(1500); r.continue().catch(() => {}); });
  await page.evaluate(() => { rec.cameras = new Set(['red']); loadTimeline(); rec.cameras = new Set(['blue']); loadTimeline(); }); await sleep(2500);
  must(await page.evaluate(() => tl.data.map((c) => c.camera).join()) === 'blue', 'Recordings: a late answer brought back the camera before');
  await shows('Recordings, a late answer', 'blue', '#tl-videos .surface');
  step('recordings');
  }
  if (part('menu')) {
  // ---- a right-click on a live picture ----
  const menu = async (sel, pick) => {
    await page.locator(sel).click({ button: 'right', position: { x: 60, y: 90 } });
    const list = await page.locator('.tl-ctx button').allTextContents();
    const on = await page.locator('.tl-ctx [aria-checked=true]').allTextContents();
    if (pick) await page.locator('.tl-ctx button', { hasText: pick }).click(); else await page.keyboard.press('Escape');
    return { list: list.join('|'), on: on.join('|') };
  };
  const wide = (sel, w) => until(9000, () => page.evaluate(([q, n]) => { const v = document.querySelector(q + ' > video.live-v'); return !!v && v.videoWidth === n && v.currentTime > 0; }, [sel, w]));
  const TILE = '#dash .tile[data-id=green]', FOCUS = '#focus-surface';
  const HD = 1280, SD = 320; // (their pictures' width)
  await go('#live'); await page.waitForSelector(TILE);
  must(await wide(TILE, SD), 'among the others: not in standard quality at first');
  let m = await menu(TILE, 'HD quality');
  must(m.on === 'Standard quality' && /Snapshot|snapshot/.test(m.list) && /Camera settings/.test(m.list), `the menu of a tile: ${JSON.stringify(m)}`);
  must(await wide(TILE, HD), 'HD chosen on a tile: not shown');
  must(await wide('#dash .tile[data-id=blue]', SD), 'HD chosen on a tile: another one changed too');
  if (process.env.SHOTS) for (const theme of ['dark', 'light']) {
    await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, theme);
    await page.locator(TILE).click({ button: 'right', position: { x: 60, y: 90 } });
    await page.screenshot({ path: path.join(process.env.SHOTS, `menu-${theme}.png`) }); await page.keyboard.press('Escape');
  }
  m = await menu(TILE, 'Standard quality'); must(m.on === 'HD quality', `HD isn't ticked: ${m.on}`);
  must(await wide(TILE, SD), 'back to standard on a tile: not shown');
  const got = page.waitForEvent('download', { timeout: 8000 }).then((d) => d.suggestedFilename(), () => '');
  await menu(TILE, 'snapshot'); must(/^green_.*\.jpg$/.test(await got), `no snapshot of green: ${await got}`);
  await menu(TILE, 'No notifications'); must(await until(5000, async () => /on again/.test((await menu(TILE)).list)), 'notifications not paused');
  await menu(TILE, 'on again'); must(await until(5000, async () => /No notifications/.test((await menu(TILE)).list)), 'notifications not on again');
  await menu(TILE, 'Open this camera'); await shows('opened from the menu', 'green');
  must(await wide(FOCUS, HD), 'opened: not in HD');
  m = await menu(FOCUS, 'Standard quality'); must(m.on === 'HD quality' && await wide(FOCUS, SD), `opened: standard chosen, not shown (${JSON.stringify(m)})`);
  await menu(FOCUS, 'HD quality'); must(await wide(FOCUS, HD), 'opened: HD chosen, not shown');
  // In full screen the menu is there too, and its clicks are not the picture's.
  await menu(FOCUS, 'Full screen'); must(await until(4000, () => page.evaluate(() => document.fullscreenElement === $('focus-surface'))), 'opened: no full screen');
  m = await menu(FOCUS, 'All cameras'); must(/Exit full screen/.test(m.list), `full screen: ${m.list}`);
  must(await until(5000, () => page.evaluate(() => wall && document.fullscreenElement === $('live-grid'))), 'full screen: not back to all cameras');
  await page.waitForSelector(TILE); await menu(TILE, 'Only this camera');
  must(await until(4000, () => page.evaluate(() => wallSolo === 'green')), 'full screen: not only that camera');
  await menu(TILE, 'Recordings');
  must(await until(5000, () => page.evaluate(() => page === 'recordings' && !document.fullscreenElement && !wall)), 'Recordings from full screen: not there');
  // Someone who may only watch is offered nothing that they can't do.
  await go('#live'); await page.waitForSelector(TILE); await page.evaluate(() => { me = { ...me, role: 'viewer' }; });
  m = await menu(TILE); must(/HD quality/.test(m.list) && !/otifications|settings/.test(m.list), `offered to a viewer: ${m.list}`);
  step('menu');
  }

  for (const p of problems) console.error('FAIL: ' + p);
  await browser.close(); stop(); await sleep(500);
  try { fs.rmSync(dir, { recursive: true, force: true }); } catch {}
  console.log(problems.length ? `${problems.length} problem(s)` : 'switching e2e ok');
  process.exit(problems.length ? 1 : 0);
})().catch((e) => { console.error(problems.join('\n')); console.error(e); process.exit(1); });
