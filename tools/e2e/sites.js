// Another GAZE server's cameras, used like this one's own (Settings → Other GAZE servers, and the Live page).
//
// - Adding a server (address and token) brings all its cameras: live in both streams, the timeline, a recording that
//   plays, its alerts and the calendar. Nothing of them is recorded here. A camera added there later comes by itself.
// - Live shows them apart from this GAZE's own cameras, under a heading for each site; one site alone, another order, all
//   in one grid, and back, each kept after the page is loaded again.
// - A camera taken off stays off. A server that is off holds nothing up and says so. Two servers that have each other's
//   cameras don't pass them to and fro. Removing a server takes its cameras away here and changes nothing there.
//
//   cargo build && node tools/e2e/sites.js          # GAZE_BIN, GAZE_PORT (18230, and the next two); about 60 s, needs ffmpeg
const { chromium } = require('playwright');
const { spawn, spawnSync, execFileSync } = require('child_process');
const fs = require('fs'), http = require('http'), os = require('os'), path = require('path');
const BIN = process.env.GAZE_BIN || path.join(__dirname, '..', '..', 'target', 'debug', process.platform === 'win32' ? 'nvr.exe' : 'nvr');
const HOME = +(process.env.GAZE_PORT || 18230), CABIN = HOME + 1, CAMERA = HOME + 2, at = (port) => `http://127.0.0.1:${port}`;
const problems = [], must = (ok, what) => { if (!ok) problems.push(what); }, sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const sorted = (o) => Object.fromEntries(Object.entries(o).sort());
const same = (a, b, what) => must(JSON.stringify(a) === JSON.stringify(b), `${what}: ${JSON.stringify(a)}, not ${JSON.stringify(b)}`);
const until = async (what, ms, f) => { for (const t = Date.now(); Date.now() - t < ms; await sleep(150)) if (await f()) return true; problems.push(`${what}: not within ${ms / 1000} s`); return false; };
const top = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-sites-'));
const ffmpeg = (args) => { const r = spawnSync('ffmpeg', ['-v', 'error', '-y', ...args]); if (r.status !== 0) throw new Error(`ffmpeg ${args.join(' ')}: ${r.stderr || r.error}`); };
const x264 = '-c:v libx264 -preset ultrafast -pix_fmt yuv420p'.split(' ');

/** Stand-in cameras: /<name>/<main or sub>. */
function cameras() {
  const file = (n, q) => path.join(top, `${n}-${q}.ts`);
  for (const [n, colour] of [['front', 'steelblue'], ['yard', 'olive'], ['gate', 'sienna'], ['shed', 'purple']]) for (const [q, size] of [['main', '1280x720'], ['sub', '320x180']])
    ffmpeg(['-f', 'lavfi', '-i', `color=${colour}:size=${size}:rate=10:duration=10`, ...x264, '-g', '10', file(n, q)]);
  const running = new Set(); process.on('exit', () => running.forEach((f) => f.kill()));
  http.createServer((q, r) => {
    const [, n, s] = q.url.split('/'), f = spawn('ffmpeg', ['-v', 'error', '-re', '-stream_loop', '-1', '-i', file(n, s), '-c', 'copy', '-f', 'mpegts', 'pipe:1'], { stdio: ['ignore', 'pipe', 'ignore'] });
    r.writeHead(200, { 'Content-Type': 'video/mp2t' });
    f.stdout.pipe(r); running.add(f); f.on('exit', () => running.delete(f)); r.on('close', () => f.kill()).on('error', () => f.kill());
  }).listen(CAMERA, '127.0.0.1');
}
const p2 = (n) => String(n).padStart(2, '0');
const utc = (d) => `${d.getUTCFullYear()}-${p2(d.getUTCMonth() + 1)}-${p2(d.getUTCDate())}_${p2(d.getUTCHours())}-${p2(d.getUTCMinutes())}-${p2(d.getUTCSeconds())}Z`;
/** At the cabin: the gate's last 20 minutes, and an alert. */
function footage(rec) {
  const dir = path.join(rec, 'gate'), ev = path.join(dir, 'events'), one = path.join(top, 'ten-minutes.mp4');
  fs.mkdirSync(ev, { recursive: true });
  ffmpeg(['-f', 'lavfi', '-i', 'testsrc2=size=320x180:rate=2:duration=600', ...x264, '-g', '2', '-movflags', '+faststart', one]);
  for (const ago of [21, 11]) {
    const from = new Date(Date.now() - ago * 60000), f = path.join(dir, `gate_${utc(from)}.mp4`), end = new Date(from.getTime() + 600000);
    fs.copyFileSync(one, f); fs.utimesSync(f, end, end);
  }
  const start = new Date(Date.now() - 8 * 60000);
  ffmpeg(['-f', 'lavfi', '-i', 'testsrc2=size=1280x720:rate=10:duration=8', ...x264, '-g', '10', '-movflags', '+faststart', path.join(ev, 'a.mp4')]);
  ffmpeg(['-f', 'lavfi', '-i', 'testsrc2=size=320x180', '-frames:v', '1', path.join(ev, 'a.jpg')]);
  fs.writeFileSync(path.join(ev, 'events.jsonl'), `${JSON.stringify({ id: 'a', camera: 'gate', start, end: new Date(start.getTime() + 5000), motion: true, labels: [{ label: 'person', score: 0.9 }], thumb: 'a.jpg', clip: 'a.mp4', clip_start: start })}\n`);
}
/** A GAZE of its own. */
function gaze(name, port, cams) {
  const dir = path.join(top, name), rec = path.join(dir, 'footage');
  if (!fs.existsSync(dir)) {
    fs.mkdirSync(path.join(dir, 'nvr-data'), { recursive: true });
    fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), '');
    if (name === 'cabin') footage(rec);
    const cam = (n) => `\n[[cameras]]\nid = "${n}"\nname = "${n[0].toUpperCase() + n.slice(1)}"\nurl = "${at(CAMERA)}/${n}/main"\nlive_url = "${at(CAMERA)}/${n}/sub"\nrecord_mode = "off"\n`;
    fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nname = "${name}"\nlisten = "127.0.0.1:${port}"\nhttps_port = 0\n[hardware]\nauto = false\nencoder = "libx264"\nhwaccel = "none"\n[storage]\ndir = ${JSON.stringify(rec)}\nmin_free_gb = 0.0\n${cams.map(cam).join('')}`);
  }
  const p = spawn(BIN, ['--dir', dir], { stdio: 'ignore' });
  // (On Windows the programs GAZE started are ended with it, and only while it runs: a finished program's number can be another's.)
  const stop = () => { try { if (p.exitCode === null && p.signalCode === null) { if (process.platform === 'win32') execFileSync('taskkill', ['/pid', String(p.pid), '/t', '/f'], { stdio: 'ignore' }); else p.kill(); } } catch {} };
  process.on('exit', stop);
  return { dir, rec, stop, gone: () => p.exitCode !== null || p.signalCode !== null };
}
const answers = (port) => fetch(`${at(port)}/api/auth/state`).then((r) => r.ok, () => false);

(async () => {
  cameras();
  let cabin = gaze('cabin', CABIN, ['gate', 'shed']);
  const home = gaze('home', HOME, ['front', 'yard']);
  if (!await until('both start', 60000, async () => await answers(HOME) && await answers(CABIN))) { console.error('GAZE did not start'); process.exit(2); }
  const browser = await chromium.launch(), ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } }), far = await browser.newContext();
  const PW = 'sites-test-password-1', say = async (r, what) => { if (!r.ok()) problems.push(`${what}: ${r.status()} ${(await r.text()).slice(0, 200)}`); return r.json().catch(() => ({})); };
  for (const [c, port] of [[ctx, HOME], [far, CABIN]]) await say(await c.request.post(`${at(port)}/api/auth/setup`, { data: { username: 'admin', password: PW } }), 'the first account');
  const token = async (c, port) => (await say(await c.request.post(`${at(port)}/api/auth/tokens`, { data: { name: 'other', password: PW } }), 'a token')).token;
  const there = await token(far, CABIN), here = await token(ctx, HOME);
  const get = async (p) => say(await ctx.request.get(`${at(HOME)}/${p}`), p);
  const page = await ctx.newPage();
  page.setDefaultTimeout(10000);
  page.on('pageerror', (e) => problems.push('script error: ' + e.message));
  const shot = async (n) => { if (process.env.SHOTS) await page.screenshot({ path: path.join(process.env.SHOTS, `sites-${n}.png`) }); };

  // ---- adding it ----
  await page.goto(`${at(HOME)}/#settings/servers`);
  await page.click('#y-remote-add');
  await page.fill('#rm-h', '192.168.1.20'); same(await page.textContent('#rm-addr'), 'https://192.168.1.20:8443', 'an address typed short');
  await page.fill('#rm-h', at(HOME)); await page.fill('#rm-token', here); await page.click('#rm-go');
  await page.waitForSelector('#rm-err:not([hidden])'); must(/this GAZE itself/i.test(await page.textContent('#rm-err')), 'it can be added to itself');
  await page.fill('#rm-h', at(CABIN)); await page.fill('#rm-token', 'wrong'); await page.click('#rm-go');
  await page.waitForFunction(() => /refused/.test(document.getElementById('rm-err').textContent));
  await shot('add');
  await page.fill('#rm-token', there); await page.fill('#rm-name', 'Cabin'); await page.click('#rm-go');
  await page.waitForSelector('#y-remotes .rm-cam');
  same(await page.$$eval('#y-remotes .rm-cam input:checked', (l) => l.length), 2, 'its cameras ticked');
  await shot('settings');
  const cams = async () => (await get('api/status')).cameras.map((c) => c.name);
  same(await cams(), ['Front', 'Yard', 'Cabin – Gate', 'Cabin – Shed'], 'the cameras here');
  const gate = (await get('api/status')).cameras[2].id;

  // ---- live, apart ----
  const heads = () => page.$$eval('.site-h', (l) => l.map((h) => h.dataset.site));
  const under = () => page.evaluate(() => { const y = (e) => e.getBoundingClientRect().top, h = [...document.querySelectorAll('.site-h')]; return [...document.querySelectorAll('#dash .tile')].map((t) => [t.dataset.id, (h.filter((x) => y(x) <= y(t)).sort((a, b) => y(b) - y(a))[0] || { dataset: {} }).dataset.site]); });
  const sites = { front: 'own', yard: 'own', [gate]: 's1', 'cabin-shed': 's1' };
  await page.goto(`${at(HOME)}/#live`); await page.waitForSelector('.site-h');
  same(await heads(), ['own', 's1'], 'the headings');
  same(sorted(Object.fromEntries(await under())), sorted(sites), 'which camera is under which heading');
  const moving = (sel) => page.evaluate((s) => { const x = document.querySelector(s), v = x.querySelector('video'), i = x.querySelector('img'); return v && v.videoWidth && !v.paused ? v.videoWidth : i && i.naturalWidth || 0; }, sel);
  await until('its small stream is on Live', 30000, async () => (await moving(`.tile[data-id="${gate}"]`)) > 0);
  await sleep(1500); await shot('apart');
  await page.click(`.tile[data-id="${gate}"]`, { position: { x: 40, y: 60 } });
  await until('its full stream when it is opened', 30000, async () => (await moving('#focus-surface')) >= 1280);
  await page.mouse.move(400, 500); await page.mouse.move(420, 520);
  await until('its timeline with the alert under the picture', 15000, () => page.evaluate(() => !!document.querySelector('#ctl-lane .evt')));
  await sleep(500); await shot('open');

  // ---- recordings, alerts, calendar ----
  const from = new Date(Date.now() - 3600000).toISOString(), to = new Date().toISOString(), q = `cameras=${gate}&from=${from}&to=${to}`;
  const tl = (await get(`api/timeline?${q}`))[0];
  same([tl.camera, tl.name, tl.segments.length, tl.events.length], [gate, 'Cabin – Gate', 3, 1], 'its timeline (two recordings and the clip)');
  const video = await ctx.request.get(`${at(HOME)}/media/${gate}/rec/${tl.segments[0].name}`, { headers: { Range: 'bytes=0-99' } });
  same([video.status(), (await video.body()).length], [206, 100], 'a recording from there');
  same((await get(`api/calendar?${q}`)).days.map((d) => d.alerts).reduce((a, b) => a + b, 0), 1, 'alerts in the calendar');
  await page.goto(`${at(HOME)}/#alerts`);
  await page.waitForSelector('.rc', { timeout: 15000 });
  await until('the picture of its alert', 10000, () => page.evaluate(() => [...document.querySelectorAll('.rc img')].some((i) => i.naturalWidth > 0)));
  await shot('alerts');
  must(!fs.existsSync(path.join(home.rec, 'Cabin – Gate')) || !fs.readdirSync(path.join(home.rec, 'Cabin – Gate')).some((f) => /\.mp4$/.test(f)), 'it was recorded here');

  // ---- an account that may only see the yard ----
  await say(await ctx.request.post(`${at(HOME)}/api/users`, { data: { your_password: PW, username: 'vera', password: PW, role: 'viewer', cameras: ['yard'] } }), 'a second account');
  const vera = await browser.newContext(), ask = (p) => vera.request.get(`${at(HOME)}/${p}`);
  await say(await vera.request.post(`${at(HOME)}/api/auth/login`, { data: { username: 'vera', password: PW } }), 'signing in');
  const sees = await (await ask('api/status')).text();
  must(/Yard/.test(sees) && !/Cabin|cabin|Gate|Shed/.test(sees), 'an account for the yard only hears of the cabin');
  for (const p of ['api/remotes', `media/${gate}/rec/${tl.segments[0].name}`, `media/${gate}/events/a.jpg`, `api/cameras/${gate}/snapshot`]) must((await ask(p)).status() === 403, `an account for the yard only: ${p} answers ${(await ask(p)).status()}`);
  same(await (await ask(`api/timeline?${q}`)).json(), [], 'the timeline for an account for the yard only');

  // ---- one site, another order, all in one grid ----
  await page.goto(`${at(HOME)}/#live`); await page.waitForSelector('.site-h');
  await page.click('.site-h[data-site=s1] [data-only]');
  same(await page.$$eval('#dash .tile', (l) => l.map((t) => t.dataset.id)), [gate, 'cabin-shed'], 'only the cabin');
  await page.click('.site-h[data-site=s1] [data-only]');
  await page.click('.site-h[data-site=s1] [data-mv="-1"]');
  await page.waitForFunction(() => document.querySelector('.site-h').dataset.site === 's1');
  await page.reload(); await page.waitForSelector('.site-h');
  same(await heads(), ['s1', 'own'], 'the order after loading the page again');
  await page.click('.site-h[data-site=s1] [data-mv="1"]');
  await page.click('#grp-sel');
  await until('the pictures in the cameras menu', 15000, () => page.evaluate(() => [...document.querySelectorAll('#cam-pick-menu .fc-pic img')].filter((i) => i.naturalWidth > 0).length === 4));
  await shot('menu');
  const inGrid = () => page.$$eval('#dash .tile', (l) => l.map((t) => t.dataset.id).sort());
  await page.click('#cam-pick-menu .fc-site[data-site=s1]');
  same((await inGrid()).filter((id) => id.startsWith('cabin')), [], 'the cabin taken out by its heading'); same((await inGrid()).length, 2, 'cameras without the cabin');
  await page.click('#cam-pick-menu .fc-tile[data-id="cabin-shed"] .fc-pick');
  same((await inGrid()).length, 3, 'one camera of the cabin added');
  await page.click('#cam-pick-menu [data-act=all]'); same((await inGrid()).length, 4, 'all cameras again');
  await page.uncheck('#cp-apart'); await page.waitForFunction(() => !document.querySelector('.site-h'));
  same(await page.$$eval('#dash .tile', (l) => l.length), 4, 'cameras in one grid');
  await page.keyboard.press('Escape'); await page.mouse.click(700, 5);
  await page.reload(); await page.waitForSelector('#dash .tile');
  same(await heads(), [], 'still in one grid after loading the page again');
  await shot('merged');
  // A layout of all in one grid, and one of a site, don't touch each other.
  await page.evaluate(async () => { layout = defaultLayout([...status.cameras].reverse()); await saveLayout(layout); await saveSites({ merged: false }); renderDash(); });
  await page.click('#dash-edit');
  const box = await page.locator(`.tile[data-id="cabin-shed"]`).boundingBox(), g = await page.locator(`.tile[data-id="${gate}"]`).boundingBox();
  await page.mouse.move(box.x + 60, box.y + 60); await page.mouse.down(); await page.mouse.move(g.x + 80, g.y + 70, { steps: 5 }); await page.mouse.move(g.x + 60, g.y + 60); await page.mouse.up();
  await sleep(500); // (the click at the end of the drag has been seen to)
  await page.click('#dash-save'); await page.waitForSelector('#dash:not(.editing) .tile');
  const s = (await page.evaluate(() => status.dashboard));
  same([s.sites.tiles.s1.find((t) => t.camera === 'cabin-shed').x, s.tiles[0].camera], [0, 'cabin-shed'], 'the layouts');
  same(sorted(Object.fromEntries(await under())), sorted(sites), 'after moving a camera at the cabin');
  await page.click('#dash-layouts'); await page.selectOption('.lay-site select', 's1'); await page.click('.lay[data-id=auto]'); await page.click('#lay-go');
  await page.waitForSelector('.lay-dlg', { state: 'detached' });
  same(sorted(Object.fromEntries(await under())), sorted(sites), 'after a ready-made layout for the cabin');
  await shot('layout');
  await page.click('#wall-btn'); await sleep(800); await shot('wall');
  must(await page.evaluate(() => [...document.querySelectorAll('#dash .tile, .site-h')].every((t) => { const r = t.getBoundingClientRect(); return r.top >= -1 && r.bottom <= innerHeight + 1; })), 'full screen: something is off the screen');
  await page.keyboard.press('Escape');

  // ---- each other's cameras; taken off; new ones; off ----
  await say(await far.request.post(`${at(CABIN)}/api/remotes`, { data: { url: at(HOME), token: here, name: 'Home' } }), 'home at the cabin');
  same((await say(await far.request.get(`${at(CABIN)}/api/status`), 'status')).cameras.map((c) => c.name), ['Gate', 'Shed', 'Home – Front', 'Home – Yard'], 'the cameras at the cabin');
  const change = async (camera, what) => say(await ctx.request.post(`${at(HOME)}/api/remotes/s1/camera`, { data: { camera, what } }), what);
  await change('shed', 'hide');
  // Moved to another address, named otherwise: the same cameras. (And asked again: nothing new.)
  const edit = await say(await ctx.request.post(`${at(HOME)}/api/remotes`, { data: { id: 's1', url: `http://localhost:${CABIN}/`, token: '', name: 'Lake' } }), 'another address');
  same([edit.new, await cams()], [0, ['Front', 'Yard', 'Lake – Gate']], 'after another address, and with one taken off');
  same((await get(`api/timeline?${q}`))[0].segments.length, 3, 'its timeline after that');
  await change('shed', 'show');
  same(await cams(), ['Front', 'Yard', 'Lake – Gate', 'Lake – Shed'], 'one shown again');
  cabin.stop(); await until('the cabin is off', 10000, async () => cabin.gone());
  await until('home notices', 75000, async () => (await get('api/status')).sites[0].ok === false);
  const t = Date.now(); await get(`api/recordings?from=${from}&to=${to}`); await get(`api/timeline?from=${from}&to=${to}`);
  must(Date.now() - t < 1500, `alerts and the timeline took ${Date.now() - t} ms with the cabin off`);
  await page.waitForFunction(() => /can’t be reached/.test((document.querySelector('.site-h[data-site=s1]') || {}).textContent || ''));
  await shot('off');
  cabin = gaze('cabin', CABIN); await until('the cabin is back', 30000, () => answers(CABIN));

  // ---- a phone, and by day ----
  const phone = await browser.newContext({ viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true, colorScheme: 'light', storageState: await ctx.storageState() }), ph = await phone.newPage();
  ph.on('pageerror', (e) => problems.push('script error on a phone: ' + e.message));
  await ph.goto(`${at(HOME)}/#live`); await ph.waitForSelector('.site-h'); await sleep(1000);
  const order = await ph.evaluate(() => [...document.querySelectorAll('.site-h, #dash .tile')].map((e) => [e.dataset.site || e.dataset.id, Math.round(e.getBoundingClientRect().top)]).sort((a, b) => a[1] - b[1]).map((x) => x[0]));
  must(order.indexOf('own') === 0 && order.indexOf('s1') === 3, `on a phone the headings are at ${order}`);
  if (process.env.SHOTS) await ph.screenshot({ path: path.join(process.env.SHOTS, 'sites-phone.png') });

  // ---- removing it ----
  await page.goto(`${at(HOME)}/#settings/cameras`); await page.waitForSelector('.cam-site'); await sleep(500); await shot('cameras');
  await page.goto(`${at(HOME)}/#settings/servers`); await page.click('#y-remotes [data-del]');
  await page.click('dialog.ask-dlg .primary, dialog.ask-dlg .danger');
  await until('its cameras go', 10000, async () => (await cams()).length === 2);
  must(fs.existsSync(path.join(cabin.rec, 'Gate', 'events', 'a.mp4')) && fs.readdirSync(path.join(cabin.rec, 'Gate')).filter((f) => /\.mp4$/.test(f)).length === 2, 'footage there is gone');
  await page.goto(`${at(HOME)}/#live`); await page.waitForSelector('#dash .tile'); await sleep(500);
  same(await heads(), [], 'headings with only its own cameras');
  await browser.close();
  cabin.stop(); home.stop(); await sleep(500);
  try { fs.rmSync(top, { recursive: true, force: true }); } catch {} // (Windows may still hold a file)
  console.log(problems.length ? problems.map((p) => 'FAIL: ' + p).join('\n') : 'ok');
  process.exit(problems.length ? 1 : 0);
})().catch((e) => { console.error(problems.join('\n')); console.error(e.message.split('\n')[0], (e.stack.match(/sites\.js:\d+/) || [])[0]); process.exit(1); });
