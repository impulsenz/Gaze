// Another GAZE server's cameras, used like this one's own (Settings → Other GAZE servers, and the Live page).
//
// - Adding a server (address and token) brings all its cameras: live in both streams, the timeline, a recording that
//   plays, its alerts and the calendar. Nothing of them is recorded here. A camera added there later comes by itself.
// - Live shows them apart from this GAZE's own cameras, under a heading for each site; one site alone, another order, all
//   in one grid, and back, each kept after the page is loaded again.
// - A camera taken off stays off. A server that is off holds nothing up and says so. Two servers that have each other's
//   cameras don't pass them to and fro. Removing a server takes its cameras away here and changes nothing there.
//
//   cargo build && node tools/e2e/sites.js          # about 70 s, needs ffmpeg
const { LOGIN, PORT, SHOTS, X264, cam, cameras, fail, ffmpeg, folder, must, recording, signIn, sleep, start, test, until } = require('./common');
const fs = require('fs'), path = require('path');
const HOME = PORT, CABIN = PORT + 1, CAMERA = PORT + 2, at = (port) => `http://127.0.0.1:${port}`;
const sorted = (o) => Object.fromEntries(Object.entries(o).sort());
const same = (a, b, what) => must(JSON.stringify(a) === JSON.stringify(b), `${what}: ${JSON.stringify(a)}, not ${JSON.stringify(b)}`);
/** At the cabin: the gate's last 20 minutes, and an alert. */
function footage(dir) {
  const at = path.join(dir, 'recordings', 'gate'), ev = path.join(at, 'events'), film = path.join(dir, 'ten-minutes.mp4');
  fs.mkdirSync(ev, { recursive: true });
  ffmpeg('-f', 'lavfi', '-i', 'testsrc2=size=320x180:rate=2:duration=600', ...X264, '-g', '2', '-movflags', '+faststart', film);
  for (const ago of [21, 11]) recording(at, 'gate', film, Date.now() - ago * 60000, Date.now() - (ago - 10) * 60000);
  const start = Date.now() - 8 * 60000;
  ffmpeg('-f', 'lavfi', '-i', 'testsrc2=size=1280x720:rate=10:duration=8', ...X264, '-g', '10', '-movflags', '+faststart', path.join(ev, 'a.mp4'));
  ffmpeg('-f', 'lavfi', '-i', 'testsrc2=size=320x180', '-frames:v', '1', path.join(ev, 'a.jpg'));
  fs.writeFileSync(path.join(ev, 'events.jsonl'), `${JSON.stringify({ id: 'a', camera: 'gate', start: new Date(start), end: new Date(start + 5000), motion: true, labels: [{ label: 'person', score: 0.9 }], thumb: 'a.jpg', clip: 'a.mp4', clip_start: new Date(start) })}\n`);
}
const one = (n) => cam(n, `live_url = "${at(CAMERA)}/${n}/sub"\nrecord_mode = "off"\n`, { name: n[0].toUpperCase() + n.slice(1), url: `${at(CAMERA)}/${n}/main` });
const files = (dir) => cameras(dir, CAMERA, { front: 'steelblue', yard: 'olive', gate: 'sienna', shed: 'purple' });

test('sites', { toml: one('front') + one('yard'), files }, async ({ dir, browser, ctx, page }) => {
  const cabinDir = folder('cabin', { port: CABIN, toml: one('gate') + one('shed') });
  footage(cabinDir);
  let cabin = await start(cabinDir, {}, CABIN);
  const far = await browser.newContext(); await signIn(far, at(CABIN));
  const PW = LOGIN.password, say = async (r, what) => { must(r.ok(), `${what}: ${r.status()} ${(await r.text()).slice(0, 200)}`); return r.json().catch(() => ({})); };
  const token = async (c, port) => (await say(await c.request.post(`${at(port)}/api/auth/tokens`, { data: { name: 'other', password: PW } }), 'a token')).token;
  const there = await token(far, CABIN), here = await token(ctx, HOME);
  const get = async (p) => say(await ctx.request.get(`${at(HOME)}/${p}`), p);
  page.setDefaultTimeout(10000);
  const shot = async (n) => { if (SHOTS) await page.screenshot({ path: path.join(SHOTS, `sites-${n}.png`) }); };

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
  must(!fs.existsSync(path.join(dir, 'recordings', 'Cabin – Gate')) || !fs.readdirSync(path.join(dir, 'recordings', 'Cabin – Gate')).some((f) => /\.mp4$/.test(f)), 'it was recorded here');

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
  await cabin.stop();
  await until('home notices', 75000, async () => (await get('api/status')).sites[0].ok === false);
  const t = Date.now(); await get(`api/recordings?from=${from}&to=${to}`); await get(`api/timeline?from=${from}&to=${to}`);
  must(Date.now() - t < 1500, `alerts and the timeline took ${Date.now() - t} ms with the cabin off`);
  await page.waitForFunction(() => /can’t be reached/.test((document.querySelector('.site-h[data-site=s1]') || {}).textContent || ''));
  await shot('off');
  cabin = await start(cabinDir, {}, CABIN);

  // ---- a phone, and by day ----
  const phone = await browser.newContext({ viewport: { width: 390, height: 800 }, hasTouch: true, isMobile: true, colorScheme: 'light', storageState: await ctx.storageState() }), ph = await phone.newPage();
  ph.on('pageerror', (e) => fail('script error on a phone: ' + e.message));
  await ph.goto(`${at(HOME)}/#live`); await ph.waitForSelector('.site-h'); await sleep(1000);
  const order = await ph.evaluate(() => [...document.querySelectorAll('.site-h, #dash .tile')].map((e) => [e.dataset.site || e.dataset.id, Math.round(e.getBoundingClientRect().top)]).sort((a, b) => a[1] - b[1]).map((x) => x[0]));
  must(order.indexOf('own') === 0 && order.indexOf('s1') === 3, `on a phone the headings are at ${order}`);
  if (SHOTS) await ph.screenshot({ path: path.join(SHOTS, 'sites-phone.png') });

  // ---- removing it ----
  await page.goto(`${at(HOME)}/#settings/cameras`); await page.waitForSelector('.cam-site'); await sleep(500); await shot('cameras');
  await page.goto(`${at(HOME)}/#settings/servers`); await page.click('#y-remotes [data-del]');
  await page.click('dialog.ask-dlg .primary, dialog.ask-dlg .danger');
  await until('its cameras go', 10000, async () => (await cams()).length === 2);
  const kept = path.join(cabinDir, 'recordings', 'Gate');
  must(fs.existsSync(path.join(kept, 'events', 'a.mp4')) && fs.readdirSync(kept).filter((f) => /\.mp4$/.test(f)).length === 2, 'footage there is gone');
  await page.goto(`${at(HOME)}/#live`); await page.waitForSelector('#dash .tile'); await sleep(500);
  same(await heads(), [], 'headings with only its own cameras');
});
