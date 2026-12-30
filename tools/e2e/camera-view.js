// One camera, opened from Live: on the page and in full screen, in a browser.
//
// - The controls on the picture (turning, zoom, talk, say, siren) are the same on the grid, opened and in full screen,
//   at the same place, and the camera stops turning wherever the mouse button is let go.
// - The picture over the timeline leaves the timeline readable. An alert plays in full quality, and the recording goes on
//   from there in standard quality. The time-lapse is there before anyone points at the timeline.
// - All cameras, always in the same order, come in at the right edge, go away or stay, and a click changes the camera, also in full screen,
//   with its own timeline and controls. Nothing goes on streaming behind.
// - Full screen stays until its button: a double-click goes from all cameras to one and back.
// - Groups are made, changed and opened by their cameras' pictures; what is written on the pictures can be hidden.
// - A pop-out window goes full screen and back with a double-click, several cameras in standard quality (unless switched) and one alone in full; its cameras are chosen at its side.
// - The same cameras are at the side of Live in full screen. Pop-out windows are listed by their pictures, also groups.
// - "Hardware restart" is there only for a camera that takes the ONVIF login, and restarts it.
// - On a phone held upright everything is on one screen, with the timeline and the controls under the picture; fingers zoom and move it.
// - On a phone the cameras and the day are chosen in the bar at the bottom, and nothing is left at the top of Live and Recordings.
// - The camera's name and the time are drawn into saved videos where that is ticked, and only there.
//
//   cargo build && node tools/e2e/camera-view.js          # GAZE_BIN, GAZE_PORT (18220, and the next one); about 40 s, needs ffmpeg
const { chromium } = require('playwright');
const { spawn, spawnSync, execFileSync } = require('child_process');
const fs = require('fs'), http = require('http'), os = require('os'), path = require('path');
const BIN = process.env.GAZE_BIN || path.join(__dirname, '..', '..', 'target', 'debug', process.platform === 'win32' ? 'nvr.exe' : 'nvr');
const PORT = +(process.env.GAZE_PORT || 18220), CAMERA = PORT + 1, BASE = `http://127.0.0.1:${PORT}`;
const PASSWORD = 'view-test-password-1';
const problems = [], must = (ok, what) => { if (!ok) problems.push(what); }, sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const until = async (what, ms, f) => { for (const t = Date.now(); Date.now() - t < ms; await sleep(100)) if (await f()) return true; problems.push(`${what}: not within ${ms / 1000} s`); return false; };
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-view-')), rec = path.join(dir, 'footage');
const ffmpeg = (args) => { const r = spawnSync('ffmpeg', ['-v', 'error', '-y', ...args]); if (r.status !== 0) throw new Error(`ffmpeg ${args.join(' ')}: ${r.stderr || r.error}`); };
const x264 = '-c:v libx264 -preset ultrafast -pix_fmt yuv420p'.split(' ');

let restarts = 0;
/** Stand-in cameras: /<name>/<main or sub>, each name in its own colour. */
function cameras() {
  const file = (n, q) => path.join(dir, `${n}-${q}.ts`);
  for (const [n, colour] of [['front', 'steelblue'], ['back', 'olive'], ['gate', 'sienna']]) for (const [q, size] of [['main', '1280x720'], ['sub', '320x180']])
    ffmpeg(['-f', 'lavfi', '-i', `color=${colour}:size=${size}:rate=10:duration=10`, ...x264, '-g', '10', file(n, q)]);
  http.createServer((q, r) => {
    // Their ONVIF side: one device, which knows only the user "installer".
    if (q.url.startsWith('/onvif/')) {
      let body = '';
      q.on('data', (d) => { body += d; }).on('end', () => {
        const say = (x, code = 200) => { r.writeHead(code, { 'Content-Type': 'application/soap+xml' }); r.end(`<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body>${x}</s:Body></s:Envelope>`); };
        if (/GetSystemDateAndTime/.test(body)) return say('<GetSystemDateAndTimeResponse/>');
        if (!/>installer</.test(body)) return say('<s:Fault><s:Code><s:Value>s:Sender</s:Value><s:Subcode><s:Value>ter:NotAuthorized</s:Value></s:Subcode></s:Code></s:Fault>', 400);
        if (/SystemReboot/.test(body)) { restarts++; return say('<SystemRebootResponse><Message>Rebooting</Message></SystemRebootResponse>'); }
        say('<GetDeviceInformationResponse><Manufacturer>Test</Manufacturer><Model>One</Model></GetDeviceInformationResponse>');
      });
      return;
    }
    const [, n, s] = q.url.split('/'), f = spawn('ffmpeg', ['-v', 'error', '-re', '-stream_loop', '-1', '-i', file(n, s), '-c', 'copy', '-f', 'mpegts', 'pipe:1'], { stdio: ['ignore', 'pipe', 'ignore'] });
    r.writeHead(200, { 'Content-Type': 'video/mp2t' });
    f.stdout.pipe(r); r.on('close', () => f.kill()).on('error', () => f.kill()); process.on('exit', () => f.kill());
  }).listen(CAMERA, '127.0.0.1');
}
const p2 = (n) => String(n).padStart(2, '0');
const utc = (d) => `${d.getUTCFullYear()}-${p2(d.getUTCMonth() + 1)}-${p2(d.getUTCDate())}_${p2(d.getUTCHours())}-${p2(d.getUTCMinutes())}-${p2(d.getUTCSeconds())}Z`;
const ALERT = new Date(Math.floor(Date.now() / 1000) * 1000 - 20 * 60000); // (when the alert began)
/** Standard quality of the last hour or so, and one alert with a clip of 12 seconds in full quality, from 4 s before it. */
function footage() {
  const at = path.join(rec, 'front'), ev = path.join(at, 'events');
  fs.mkdirSync(ev, { recursive: true });
  const one = path.join(dir, 'ten-minutes.mp4');
  ffmpeg(['-f', 'lavfi', '-i', 'testsrc2=size=320x180:rate=2:duration=600', ...x264, '-g', '2', '-movflags', '+faststart', one]);
  for (let i = 0; i < 6; i++) {
    const from = new Date(ALERT.getTime() - 45 * 60000 + i * 600000), f = path.join(at, `front_${utc(from)}.mp4`), end = new Date(from.getTime() + 600000);
    fs.copyFileSync(one, f); fs.utimesSync(f, end, end);
  }
  ffmpeg(['-f', 'lavfi', '-i', 'testsrc2=size=1280x720:rate=10:duration=12', ...x264, '-g', '10', '-movflags', '+faststart', path.join(ev, 'a.mp4')]);
  ffmpeg(['-f', 'lavfi', '-i', 'testsrc2=size=320x180', '-frames:v', '1', path.join(ev, 'a.jpg')]);
  fs.writeFileSync(path.join(ev, 'events.jsonl'), `${JSON.stringify({ id: 'a', camera: 'front', start: ALERT, end: new Date(ALERT.getTime() + 5000), motion: true, labels: [{ label: 'person', score: 0.9 }], thumb: 'a.jpg', clip: 'a.mp4', clip_start: new Date(ALERT.getTime() - 4000) })}\n`);
}

(async () => {
  cameras(); footage();
  fs.mkdirSync(path.join(dir, 'nvr-data'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), '');
  const url = (n, q) => `http://127.0.0.1:${CAMERA}/${n}/${q}`;
  const cam = (n, more = '') => `\n[[cameras]]\nid = "${n}"\nname = "${n}"\nurl = "${url(n, 'main')}"\nlive_url = "${url(n, 'sub')}"\nrecord_mode = "off"\n${more}`;
  const ptz = '[cameras.ptz]\nenabled = true\nhost = "127.0.0.1"\nport = 1\n';
  const onvif = (user) => `[cameras.ptz]\nenabled = false\nhost = "127.0.0.1"\nport = ${CAMERA}\nusername = "${user}"\npassword = "pw"\n`;
  fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nlisten = "127.0.0.1:${PORT}"\nhttps_port = 0\n[hardware]\nauto = false\nencoder = "libx264"\nhwaccel = "none"\n[storage]\ndir = ${JSON.stringify(rec)}\nmin_free_gb = 0.0\ntimelapse_seconds = 10\n`
    + cam('front', `talk = true\n${ptz}`) + cam('back', `talk = true\n${onvif('stranger')}`) + cam('gate', onvif('installer')));
  const server = spawn(BIN, ['--dir', dir], { stdio: 'ignore' });
  // (On Windows the programs GAZE started are ended with it, and only while it runs: a finished program's number can be another's.)
  const stop = () => { try { if (server.exitCode === null && server.signalCode === null) { if (process.platform === 'win32') execFileSync('taskkill', ['/pid', String(server.pid), '/t', '/f'], { stdio: 'ignore' }); else server.kill(); } } catch {} };
  process.on('exit', stop);
  if (!await until('GAZE starts', 60000, () => fetch(`${BASE}/api/auth/state`).then((r) => r.ok, () => false))) { console.error('GAZE did not start'); process.exit(2); }
  // (The browser's own H.264 is needed for the clip; where it has none the pictures come another way and the rest is still tested.)
  const browser = await chromium.launch(), ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  await ctx.request.post(`${BASE}/api/auth/setup`, { data: { username: 'admin', password: PASSWORD } });
  const page = await ctx.newPage(), asked = [];
  page.setDefaultTimeout(10000);
  page.on('pageerror', (e) => problems.push('script error: ' + e.message));
  page.on('request', (r) => asked.push(`${r.method()} ${r.url().slice(BASE.length)}`));
  const shot = async (n) => { if (process.env.SHOTS) await page.screenshot({ path: path.join(process.env.SHOTS, `view-${n}.png`) }); };
  const count = (re) => asked.filter((x) => re.test(x)).length;

  // ---- the controls ----
  /** What is on the picture `sel`: the buttons that can be seen, and where the panel is (its middle, across and down). */
  const panel = (sel) => page.evaluate((s) => {
    const surf = document.querySelector(s), p = surf.querySelector(':scope > .ptz-ov');
    if (!p || getComputedStyle(p).opacity < 0.9) return null;
    const a = surf.getBoundingClientRect(), b = p.getBoundingClientRect(), seen = (x) => x.offsetWidth > 0;
    return { buttons: [...p.querySelectorAll('button, select')].filter(seen).map((x) => x.title.split(':')[0]).join(' | '), left: Math.round(b.left - a.left), middle: Math.round((b.top + b.bottom - a.top - a.bottom) / 2), shape: (b.width / b.height).toFixed(1) };
  }, sel);
  const same = async (id) => {
    await page.goto(`${BASE}/#live`);
    const tile = `.tile[data-id=${id}]`;
    await page.hover(tile, { position: { x: 30, y: 60 } }); await sleep(300);
    const grid = await panel(tile);
    await shot(`grid-${id}`);
    await page.click(tile, { position: { x: 30, y: 60 } });
    await page.waitForFunction((i) => location.hash === `#live/${i}`, id);
    await page.hover('#focus-surface', { position: { x: 30, y: 60 } }); await sleep(3000); // (what the camera didn't answer has gone)
    const open = await panel('#focus-surface');
    await shot(`open-${id}`);
    await page.evaluate(() => document.getElementById('focus-surface').requestFullscreen()); await sleep(500);
    await page.mouse.move(200, 200); await page.mouse.move(210, 210); await sleep(300);
    const full = await panel('#focus-surface');
    await shot(`full-${id}`);
    for (const [what, x] of [['on the grid', grid], ['opened', open], ['in full screen', full]]) {
      if (!x) { problems.push(`${id}: no controls ${what}`); continue; }
      if (x.buttons !== open.buttons) problems.push(`${id}: other buttons ${what}: ${x.buttons}`);
      if (Math.abs(x.left - 12) > 3 || Math.abs(x.middle) > 3) problems.push(`${id}: at another place ${what}: ${JSON.stringify(x)}`);
      if (!/talk/i.test(x.buttons)) problems.push(`${id}: no talk button ${what}`);
    }
    await page.evaluate(() => document.exitFullscreen()); await sleep(300);
  };
  await same('back');
  await same('front');
  // Held down, moved off the button and let go there.
  await page.hover('#focus-surface', { position: { x: 60, y: 60 } });
  await page.hover('#focus-surface [data-ptz="1,0,0"]'); await page.mouse.down(); await sleep(150);
  must(count(/^POST \/api\/cameras\/front\/ptz\/move/) === 1, 'pressing an arrow did not turn the camera');
  await page.mouse.move(300, 300); await page.mouse.up(); await sleep(150);
  must(count(/^POST \/api\/cameras\/front\/ptz\/stop/) >= 1, 'let go beside the button, the camera went on turning');
  must(await page.evaluate(() => !document.fullscreenElement && location.hash === '#live/front'), 'using the controls did something to the picture under them');

  // ---- the timeline ----
  await until('the time-lapse is loaded without being asked for', 45000, () => count(/^GET \/media\/front\/scrub\/\d+\/\d+/) > 0);
  must(!count(/^GET \/media\/gate\/scrub/), 'the time-lapse of a camera that was never opened was loaded');
  const surf = await page.locator('#focus-surface').boundingBox();
  await page.mouse.move(surf.x + 300, surf.y + surf.height - 20); await sleep(400);
  const lane = await page.locator('#ctl-lane').boundingBox();
  await page.mouse.move(lane.x + lane.width * 0.9, lane.y + 20); await sleep(500);
  const over = await page.evaluate(() => { const p = document.querySelector('#ctl-lane .preview'); return { hidden: p.hidden, gap: document.getElementById('ctl-axis').getBoundingClientRect().top - p.getBoundingClientRect().bottom }; });
  must(!over.hidden && over.gap >= 0, `the picture over the timeline covers it: ${JSON.stringify(over)}`);
  await shot('preview');
  // An alert: its clip, then the recording from where the clip ends.
  await page.click('#ctl-lane .evt');
  const playing = () => page.evaluate(() => { const p = focusPlayer, i = p && p.item; return i && { kind: i.kind, name: i.name, at: p.wallAt(p.cur()).getTime(), moving: !p.video.paused && p.video.readyState > 2, err: p.video.error && p.video.error.message }; });
  await until('the alert plays', 15000, async () => { const p = await playing(); return p && p.moving; });
  const clip = await playing();
  must(clip && clip.kind === 'clip', `an alert with a full-quality clip plays ${JSON.stringify(clip)}`);
  await shot('alert');
  await until('the recording goes on after the clip', 25000, async () => { const p = await playing(); return p && p.kind !== 'clip' && p.moving; });
  const sd = await playing(), ends = ALERT.getTime() + 8000;
  must(sd && sd.at >= ends - 1500 && sd.at < ends + 6000, `after the clip it went on ${sd && (sd.at - ends) / 1000} s from its end`);

  // ---- the on-screen display in saved videos ----
  const saved = async (what, url, call) => {
    const r = call ? await call() : await ctx.request.get(`${BASE}/${url}`), f = path.join(dir, `${what}.mp4`);
    if (!r.ok()) { problems.push(`${what}: ${r.status()} ${(await r.text()).slice(0, 200)}`); return; }
    fs.writeFileSync(f, await r.body());
    const p = spawnSync('ffmpeg', ['-v', 'error', '-ss', '1', '-i', f, '-frames:v', '1', '-y', path.join(process.env.SHOTS || dir, `saved-${what}.png`)]);
    if (p.status !== 0) problems.push(`${what}: not a video: ${p.stderr}`);
    return fs.readFileSync(f);
  };
  const clipUrl = 'media/front/events/a.mp4?download=1', original = fs.readFileSync(path.join(rec, 'front', 'events', 'a.mp4'));
  must((await saved('as-recorded', clipUrl)).equals(original), 'a downloaded alert video is not the original');
  const cut = { camera: 'front', from: new Date(ALERT.getTime() - 60000).toISOString(), to: new Date(ALERT.getTime() - 50000).toISOString(), quality: 'sub', osd: true };
  const made = await (await ctx.request.post(`${BASE}/api/export`, { data: cut })).json();
  must(made.encoding && !made.mixed, `the download window's tick: ${JSON.stringify(made)}`);
  await until('the ticked video is made', 20000, async () => (await (await ctx.request.get(`${BASE}/api/export/${made.id}`)).json()).state === 'done');
  await saved('ticked', `api/export/${made.id}?download=1`);
  await page.evaluate(() => api('api/settings', {method: 'PUT', json: {display: {...status.display, osd_videos: true}}}));
  // Clicked on the page: a notice shows how far it is, with the setting and the video as it was recorded at once.
  await page.evaluate(() => loadStatus && loadStatus()).catch(() => {});
  await until('the page knows the setting', 8000, () => page.evaluate(() => status.display.osd_videos));
  const click = () => page.evaluate((u) => { const a = document.createElement('a'); a.href = u; a.download = ''; document.body.append(a); a.click(); a.remove(); }, clipUrl);
  const got = async (d, what) => { const f = path.join(dir, what + '.mp4'); await d.saveAs(f); return { name: d.suggestedFilename(), data: fs.readFileSync(f) }; };
  let ready = page.waitForEvent('download', { timeout: 30000 });
  await click();
  await page.waitForSelector('.dl-note .bar', { timeout: 3000 });
  await shot('download-note');
  must(await page.evaluate(() => document.querySelector('.dl-note').textContent.includes('Settings')), 'the notice does not lead to the setting');
  const drawn = await got(await ready, 'drawn');
  must(!drawn.data.equals(original) && /\.mp4$/.test(drawn.name), `the video from the notice is the original (${drawn.name})`);
  await until('the notice goes away', 6000, () => page.evaluate(() => !document.querySelector('.dl-note')));
  // (Held back, so it is still being made when "without it" is clicked.)
  await page.route('**/api/export', async (r) => { await sleep(700); await r.continue(); });
  const held = page.waitForResponse((r) => /\/api\/export$/.test(r.url()));
  ready = page.waitForEvent('download', { timeout: 10000 });
  await click(); await page.click('.dl-note a.primary');
  must((await got(await ready, 'plain')).data.equals(original), '"Download now without it" is not the original');
  await held; await page.unroute('**/api/export');
  await until('its task ends', 8000, async () => !(await (await ctx.request.get(`${BASE}/api/jobs`)).json()).jobs.some((j) => j.kind === 'export' && !j.finished));
  must(!(await page.$('.dl-note')), 'the notice stayed');
  must(!(await saved('alert', clipUrl)).equals(original), 'with the setting on, a downloaded alert video has no name and time in it');
  await saved('shared', await page.evaluate((t) => fsClipHref('front', t - 5000, t + 8000), ALERT.getTime()));
  must(fs.readFileSync(path.join(rec, 'front', 'events', 'a.mp4')).equals(original), 'the recording itself was changed');

  // ---- the other cameras ----
  const tray = () => page.evaluate(() => { const t = document.getElementById('cam-tray'); return { on: t.classList.contains('on'), cams: [...t.querySelectorAll('.ct-cam')].map((b) => b.dataset.tray).join(' '), pictures: [...t.querySelectorAll('.ct-cam')].filter((b) => b.querySelector('.msg').hidden).length }; });
  await page.evaluate(() => stopFocusPlayback());
  await page.mouse.move(1439, 400); await sleep(100);
  must(!(await tray()).on, 'the other cameras came at a touch of the edge');
  await until('the other cameras come', 2000, async () => (await tray()).on);
  must((await tray()).cams === 'front back gate', `cameras at the side: ${(await tray()).cams}`);
  await until('their pictures', 15000, async () => (await tray()).pictures === 3);
  await shot('tray');
  await page.mouse.move(600, 300);
  await until('they go away with the pointer', 2000, async () => !(await tray()).on);
  must(await page.evaluate(() => liveExtra.size === 0), 'their pictures were still asked for');
  // Gone again while it is still sliding in.
  await page.mouse.move(1439, 400); await until('they come again', 2000, async () => (await tray()).on);
  await page.mouse.move(600, 310);
  await until('they go away as fast', 2000, async () => !(await tray()).on);
  // With another monitor on the right the pointer doesn't stop at the edge. Playwright's can't leave the page: told instead.
  const out = () => page.evaluate(() => document.documentElement.dispatchEvent(new PointerEvent('pointerleave', { clientX: innerWidth + 5 })));
  await page.mouse.move(1370, 300); await sleep(100); await out(); await sleep(700);
  must(!(await tray()).on, 'the other cameras came although the pointer went on to the next monitor');
  await page.mouse.move(1340, 300); await sleep(500);
  must(!(await tray()).on, 'the other cameras came too far from the edge');
  await page.mouse.move(1370, 305); await until('they come some way from the edge', 2000, async () => (await tray()).on); await sleep(500);
  await page.evaluate(() => $('cam-tray').dispatchEvent(new PointerEvent('pointerleave', { clientX: innerWidth }))); await sleep(700);
  must((await tray()).on, 'they went at once when the pointer went a little too far');
  await until('they go when it stays away', 2000, async () => !(await tray()).on);
  await page.mouse.move(600, 320);
  // In full screen, and kept there.
  await page.evaluate(() => document.getElementById('focus-surface').requestFullscreen()); await sleep(400);
  await page.mouse.move(1439, 400); await until('the other cameras come in full screen', 2000, async () => (await tray()).on);
  const wide = await page.evaluate(() => $('focus-img').clientWidth);
  await page.click('.ct-pin'); await page.mouse.move(500, 300); await sleep(700);
  must((await tray()).on, '"Keep on screen" did not keep them');
  must(await page.evaluate((w) => $('focus-img').clientWidth < w - 200, wide), 'kept on screen, they cover the picture');
  await shot('tray-full');
  await page.click('.ct-cam[data-tray=back]');
  await until('the clicked camera opens', 3000, () => page.evaluate(() => focusId === 'back' && camTl.id === 'back'));
  await sleep(600);
  must(await page.evaluate(() => document.fullscreenElement === $('focus-surface')), 'full screen ended with the change of camera');
  must((await tray()).cams === 'front back gate', `the cameras moved with the change: ${(await tray()).cams}`);
  must(await page.evaluate(() => [...document.querySelectorAll('.ct-cam.now')].map((b) => b.dataset.tray).join() === 'back'), 'the opened camera is not marked');
  must(await page.evaluate(() => document.querySelector('#focus-surface > .fspov').classList.contains('away')), 'the timeline came up with the change of camera');
  must(await page.evaluate(() => { const b = document.querySelectorAll('#focus-surface > .fspov'); return b.length === 1 && b[0].dataset.cam === 'back' && b[0].querySelectorAll('#cam-tl').length === 1; }), 'the bottom panel is not the new camera\'s');
  await until('its picture in full quality', 15000, () => page.evaluate(() => mainReady('back')));
  await page.mouse.move(600, 880); await sleep(500);
  must(await page.locator('#focus-surface > .fspov #ctl-lane').isVisible(), 'the bottom panel does not come up any more');
  await shot('tray-switched');
  // Out of full screen and away: the timeline is back in its place, and nothing streams.
  await page.evaluate(() => document.exitFullscreen()); await sleep(500);
  must((await tray()).on && await page.evaluate(() => $('cam-tray').parentElement === document.body && document.querySelectorAll('#cam-tl').length === 1), 'leaving full screen lost the other cameras or the timeline');
  await shot('tray-page');
  // More cameras than fit: the wheel scrolls them, and two columns show more.
  const fits = () => page.evaluate(() => { const b = document.querySelector('.ct-list'); return { rest: b.scrollHeight - b.clientHeight, top: b.scrollTop, wide: $('cam-tray').offsetWidth, button: !document.querySelector('.ct-wide').hidden }; });
  must(!(await fits()).button, 'two columns are offered though all cameras fit');
  await page.setViewportSize({ width: 1440, height: 420 });
  await until('two columns are offered', 3000, async () => (await fits()).button);
  await page.hover('.ct-cam[data-tray=front]'); await page.mouse.wheel(0, 200);
  await until('the wheel scrolls the cameras', 3000, async () => (await fits()).top > 50);
  must(await page.evaluate(() => { const b = document.querySelector('.ct-list'); return b.offsetWidth - b.clientWidth === 0; }), 'there is a scroll bar at the cameras');
  // Dragged down again with the mouse: that opens no camera.
  { const b = await page.locator('.ct-list').boundingBox(), was = await page.evaluate(() => location.hash);
    await page.mouse.move(b.x + 100, b.y + 60); await page.mouse.down(); await page.mouse.move(b.x + 100, b.y + 330, { steps: 8 }); await page.mouse.up(); await sleep(600);
    must((await fits()).top < 5, `dragging does not move the cameras: ${JSON.stringify(await fits())}`);
    must(await page.evaluate(() => location.hash) === was, 'dragging the cameras opened one'); }
  await page.click('.ct-wide');
  await until('two columns', 3000, async () => (await fits()).wide > 450);
  must((await fits()).rest <= 1, `three cameras do not fit in two columns: ${JSON.stringify(await fits())}`);
  await shot('tray-wide');
  await page.click('.ct-wide');
  await page.setViewportSize({ width: 1440, height: 900 }); await sleep(300);
  await page.goto(`${BASE}/#system`); await sleep(500);
  must(!(await tray()).on && await page.evaluate(() => liveExtra.size === 0 && !document.body.classList.contains('tray-on')), 'the other cameras stayed on another page');

  // ---- full screen stays until it is left, and then the page works again ----
  {
    // (The browser takes its time to go into full screen, as on a real screen: what comes in between counts.)
    const slow = await ctx.newPage(); slow.setDefaultTimeout(5000);
    await slow.addInitScript(() => { const go = Element.prototype.requestFullscreen; Element.prototype.requestFullscreen = function (o) { return new Promise((yes, no) => setTimeout(() => go.call(this, o).then(yes, no), 250)); }; });
    const twice = async (sel) => { const b = await slow.locator(sel).first().boundingBox(); await slow.mouse.dblclick(b.x + b.width / 2, b.y + b.height / 3); await sleep(900); };
    const is = () => slow.evaluate(() => { const f = document.fullscreenElement; return `${f ? f.id || f.tagName : 'none'} ${location.hash} ${document.getElementById('live-grid').offsetWidth > 0 ? 'grid' : 'one'}`; });
    for (const [what, whole, wall, exit] of [['Live in full screen', false, true, '#wall-btn'], ['the page, then Live in full screen', true, true, '#wall-btn'], ['a camera', false, false, '#wall-btn'], ['the page in full screen, then a camera', true, false, '.p-exit']]) {
      await slow.goto('about:blank'); await slow.goto(`${BASE}/#live`); await slow.waitForSelector('.tile[data-id=front]'); await sleep(500);
      if (whole) { await slow.click('#app-fs'); await sleep(700); }
      if (wall) { await slow.click('#wall-btn'); await sleep(700); }
      await twice('.tile[data-id=front]');
      must((await is()) === 'focus-surface #live/front one', `${what}: a double-click did not open it in full screen: ${await is()}`);
      if (exit !== '.p-exit') {
        await twice('#focus-surface');
        must((await is()) === 'live-grid #live grid', `${what}: a double-click again did not go back to all cameras in full screen: ${await is()}`);
        await twice('.tile[data-id=back]'); must((await is()) === 'focus-surface #live/back one', `${what}: the next camera did not open in full screen: ${await is()}`);
        await twice('#focus-surface'); await slow.mouse.move(700, 300); await slow.mouse.move(700, 5); await sleep(400);
      } else { await slow.mouse.move(700, 300); await slow.mouse.move(700, 880); await sleep(400); }
      await slow.click(exit); await sleep(700);
      must(/^(none|HTML) #live grid$/.test(await is()), `${what}, and out of it by its button: ${await is()}`);
      await slow.click('header a[href="#system"]').then(() => sleep(200), () => {});
      must((await slow.evaluate(() => location.hash)).startsWith('#system'), `${what}, left by its button: the buttons on the page don't work`);
    }
    await slow.close();
  }

  // ---- Live in full screen: the same cameras at the side ----
  await page.goto(`${BASE}/#live`); await sleep(500);
  await page.evaluate(() => store.set('cam-tray', false)); await page.reload(); await sleep(1000);
  await page.click('#wall-btn');
  await until('Live fills the screen', 5000, () => page.evaluate(() => wall && document.fullscreenElement === $('live-grid')));
  await page.mouse.move(1000, 400); await page.mouse.move(1439, 400);
  await until('the cameras come in at the side of Live in full screen', 3000, async () => (await tray()).on);
  must(await page.evaluate(() => $('cam-tray').parentElement === $('live-grid')), 'they are outside what full screen shows');
  const tiles = () => page.evaluate(() => [...document.querySelectorAll('#dash .tile')].map((x) => x.dataset.id).sort().join(' '));
  await page.click('.ct-cam[data-tray=gate]');
  await until('the clicked camera fills the screen', 3000, async () => await tiles() === 'gate');
  await shot('wall-tray');
  await page.click('.ct-cam[data-tray=back]');
  await until('another one instead', 3000, async () => await tiles() === 'back');
  await page.click('.ct-cam[data-tray=back]');
  await until('all of them again', 3000, async () => await tiles() === 'back front gate');
  await page.mouse.move(500, 300); await sleep(700);
  must(!(await tray()).on, 'they stay although the mouse left');
  await page.evaluate(() => exitWall()); await sleep(500);
  must(!(await tray()).on && await page.evaluate(() => !wall && $('cam-tray').parentElement === document.body), 'out of full screen, they stayed');

  // ---- saved pop-out windows: a picture for each, also when a group was chosen in one ----
  await ctx.request.put(`${BASE}/api/dashboard?device=desktop`, { data: { groups: [{ id: 'g1', name: 'Outside', cameras: ['front', 'gate'] }] } });
  await page.reload(); await until('the group', 8000, () => page.evaluate(() => groups().some((g) => g.id === 'g1')));
  await page.click('#pop-btn');
  const [win1] = await Promise.all([page.context().waitForEvent('page'), page.click('#pop-menu [data-new]')]);
  win1.on('pageerror', (e) => problems.push(`new window: ${e.message}`));
  await until('the new window', 10000, () => win1.evaluate(() => document.querySelectorAll('#dash .tile').length === 3));
  const windows = async () => { await page.evaluate(() => paintPopMenu()); return page.evaluate(() => [...document.querySelectorAll('#pop-menu [data-open]')].map((b) => `${b.querySelector('.pm-name').textContent}: ${[...b.querySelectorAll('[data-cam]')].map((x) => x.dataset.cam).sort().join(' ')}`)); };
  const lists = (what, want) => { let l; return until(what, 5000, async () => { l = await windows(); return l.join(' | ') === want; }).then((ok) => ok || problems.push(l.join(' | '))); };
  await win1.evaluate(() => setGroup('g1'));
  await lists('a group chosen in a new window: that is under the groups', '');
  await win1.evaluate(() => { pickIds = ['back']; store.set('pick-cams', pickIds); setGroup(PICK); });
  await lists('other cameras after it', 'back: back');
  await win1.evaluate(() => setGroup(''));
  await win1.evaluate(() => setGroup('g1'));
  await until('the same group again is not in the list', 5000, async () => !(await windows()).some((x) => /^Outside/.test(x)));
  must(await page.locator('#pop-menu [data-group=g1] [data-cam]').count() === 2, 'the group is not shown by its cameras');
  await until('their pictures', 15000, () => page.evaluate(() => [...document.querySelectorAll('#pop-menu [data-open] img, #pop-menu [data-group] img')].every((i) => !i.hidden)));
  await page.evaluate(() => { $('pop-menu').hidden = false; });
  await shot('pop-menu');
  await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; }); await shot('pop-menu-day');
  await win1.close();
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  const [again] = await Promise.all([page.context().waitForEvent('page'), page.click('#pop-menu [data-group=g1]')]);
  await until('the saved group opens again', 10000, () => again.evaluate(() => [...document.querySelectorAll('#dash .tile')].map((x) => x.dataset.id).sort().join(' ') === 'front gate'));
  await again.close();
  await page.evaluate(() => { $('pop-menu').hidden = false; }); await windows();
  for (let n = await page.locator('#pop-menu [data-forget]').count(); n > 0; n--) { await page.hover('#pop-menu .pm-win:has([data-forget])'); await page.locator('#pop-menu [data-forget]').first().click(); }
  must((await windows()).length === 0, 'forgotten windows are still there');
  // A set of cameras saved under a name, there to open at once; and changed.
  await page.click('#pop-menu [data-gnew]');
  await page.fill('#f-grp .g-name', 'Yard'); await page.click('#f-grp .u-tiles [data-id=back]');
  must(await page.locator('#f-grp [data-i="1"] [data-cam]').count() === 2, 'the small screen does not follow the cameras chosen');
  await shot('groups');
  await page.click('#f-grp .foot .primary');
  await until('the set is saved', 5000, async () => (await (await ctx.request.get(`${BASE}/api/status`)).json()).dashboard.groups.some((g) => g.name === 'Yard' && g.cameras.join() === 'front,gate'));
  await page.click('#pop-btn'); await page.hover('#pop-menu .pm-win:has-text("Yard")'); await page.click('#pop-menu .pm-win:has-text("Yard") [data-gedit]');
  await page.click('#f-grp .u-tiles [data-id=gate]'); await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; }); await shot('groups-day'); await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  await page.click('#f-grp .foot .primary');
  await until('the change is saved', 5000, async () => (await (await ctx.request.get(`${BASE}/api/status`)).json()).dashboard.groups.some((g) => g.name === 'Yard' && g.cameras.join() === 'front'));
  await page.click('#grp-sel'); await shot('camera-menu'); await page.click('#cam-pick-menu [data-g=g1]');
  await until('a group chosen by its picture', 3000, async () => await tiles() === 'front gate');
  // What is written on the pictures, switched off here only.
  const seen = (k) => page.evaluate((x) => [...document.querySelectorAll(`#dash [data-osd=${x}]`)].filter((e) => e.offsetWidth).length, k);
  must(await seen('name') === 2 && await seen('clock') === 2, 'no names or clocks on the pictures');
  await page.click('.osd-btn'); await page.click('.osd-menu label:has([value=name])');
  must(await seen('name') === 0 && await seen('clock') === 2, 'the camera names are still on the pictures');
  await shot('on-screen'); await page.reload(); await until('the pictures again', 8000, async () => await seen('clock') === 2);
  must(await seen('name') === 0, 'switched off, they are back after a reload');
  await page.click('.osd-btn'); await page.click('.osd-menu label:has([value="*"])'); must(await seen('name') === 2, 'they do not come back');
  await page.click('.osd-btn'); await page.evaluate(() => setGroup(''));

  // ---- a user's cameras are chosen by their pictures ----
  await ctx.request.post(`${BASE}/api/users`, { data: { username: 'neighbour', password: 'neighbour-password-1', role: 'viewer', faces: true, cameras: ['gate'], expires: '', your_password: PASSWORD } });
  await page.goto(`${BASE}/#settings/users`);
  const of = page.locator('tr[data-u=neighbour] .u-cams'), fresh = page.locator('#un-cams .u-cams');
  await until('their pictures', 15000, async () => (await page.evaluate(() => [...document.querySelectorAll('.u-tiles img')].every((i) => i.naturalWidth > 0))));
  must(/Only 1 of 3/.test(await of.innerText()) && /All cameras/.test(await fresh.innerText()), 'which cameras a user sees is not said');
  await of.locator('.fc-tile[data-id=front]').click(); await fresh.locator('.fc-tile[data-id=back]').click();
  must(/Only 2 of 3/.test(await of.innerText()) && /Only 1 of 3/.test(await fresh.innerText()), 'a click on a picture does not choose the camera');
  await shot('users');
  await page.locator('tr[data-u=neighbour] .u-save').click();
  await page.locator('dialog[open] input[type=password]').fill(PASSWORD); await page.locator('dialog[open] button.primary').click();
  await until('the cameras are saved', 5000, async () => (await (await ctx.request.get(`${BASE}/api/users`)).json()).find((u) => u.username === 'neighbour').cameras.sort().join(' ') === 'front gate');
  await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; }); await shot('users-day'); await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });

  // ---- a pop-out window ----
  await page.evaluate(() => { localStorage.setItem('nvr-pop-w1-group', '"~pick"'); localStorage.setItem('nvr-pop-w1-pick-cams', '["front","gate"]'); });
  const win = await page.context().newPage(); await win.setViewportSize({ width: 1280, height: 720 });
  win.on('pageerror', (e) => problems.push(`pop-out window: ${e.message}`));
  await win.goto(`${BASE}/?win=w1#live`);
  const here = () => win.evaluate(() => ({ cams: [...document.querySelectorAll('#dash .tile')].map((x) => x.dataset.id).sort().join(' '), q: [...new Set([...document.querySelectorAll('#dash .tile')].map((x) => x.dataset.q))].join(), hd: [...document.querySelectorAll('#dash .tile')].every((x) => Live.urls.has(Live.key(x.dataset.id, 'main')) || Live.mse.has(Live.key(x.dataset.id, 'main'))), full: !!document.fullscreenElement, wall, ticked: [...document.querySelectorAll('.ct-cam.now')].map((b) => b.dataset.tray).join(' ') }));
  const is = async (what, want) => { let h; await until(what, 8000, async () => { h = await here(); return Object.entries(want).every(([k, v]) => h[k] === v); }) || problems.push(JSON.stringify(h)); };
  const winShot = async (n) => { if (process.env.SHOTS) { await sleep(700); await win.screenshot({ path: path.join(process.env.SHOTS, `view-${n}.png`) }); } };
  await is('the window shows its cameras', { cams: 'front gate', q: 'sub', full: false });
  await win.mouse.move(1000, 600); await win.mouse.move(1279, 400);
  await is('the cameras at its side', { ticked: 'front gate' });
  await win.click('.ct-cam[data-tray=gate]'); await win.click('.ct-cam[data-tray=back]');
  await is('another camera instead', { cams: 'back front', ticked: 'front back' });
  await winShot('pop');
  await win.mouse.move(500, 300); await sleep(700);
  await win.dblclick('#dash .tile', { position: { x: 300, y: 40 } });
  await is('a double-click: full screen, several still in standard quality', { cams: 'back front', q: 'sub', full: true, wall: true });
  await win.mouse.move(1279, 400);
  await is('the cameras at the side in full screen', { ticked: 'front back' });
  await win.click('.ct-cam[data-tray=gate]');
  await is('one more in full screen', { cams: 'back front gate', q: 'sub', full: true });
  await win.click('.ct-pin'); await win.mouse.move(400, 300);
  await winShot('pop-full');
  must(await win.evaluate(() => [...document.querySelectorAll('#dash .tile')].every((x) => x.getBoundingClientRect().right <= $('cam-tray').getBoundingClientRect().left + 1)), 'the cameras at the side cover the pictures though they stay');
  await win.dblclick('#dash .tile[data-id=front]', { position: { x: 300, y: 40 } });
  await is('a double-click: that camera alone, still in full screen', { cams: 'front', full: true, wall: true });
  await win.dblclick('#dash .tile', { position: { x: 300, y: 40 } });
  await is('and again: all of them, in full screen', { cams: 'back front gate', full: true, wall: true });
  await win.evaluate(() => exitWall());
  await is('back in the window', { cams: 'back front gate', q: 'sub', full: false, wall: false });
  await until('the readings at the bottom of the window', 5000, () => win.evaluate(() => $('hw-bar').getClientRects().length > 0 && /Storage free/.test($('hw-bar').textContent)));
  await win.click('#grid-stream [data-q=main]');
  await is('all switched to full quality', { cams: 'back front gate', q: 'main', hd: true });
  await win.dblclick('#dash .tile', { position: { x: 300, y: 40 } });
  await is('switched to full quality, in full screen too', { cams: 'back front gate', q: 'main', full: true });
  await win.evaluate(() => exitWall());
  await is('back in the window once more', { full: false, wall: false });
  await win.click('#grid-stream [data-q=sub]');
  await is('and switched back', { q: 'sub' });
  await win.mouse.move(1000, 600); await win.mouse.move(1279, 400);
  await win.click('.ct-cam[data-tray=gate]'); await win.click('.ct-cam[data-tray=back]');
  await is('a window with one camera shows it in full quality', { cams: 'front', q: 'main', hd: true, full: false });
  await win.click('.ct-cam[data-tray=gate]'); await win.click('.ct-cam[data-tray=back]');
  await is('several again: standard quality', { cams: 'back front gate', q: 'sub' });
  await win.click('#dash .tile[data-id=front]', { position: { x: 300, y: 40 } });
  await is('one camera enlarged', { cams: 'front', q: 'main', ticked: 'front' });
  // Switched while by itself: among the others it stays as it was.
  must(await win.evaluate(() => { const c = cam('front'); switchStream(document.querySelector('#dash .tile')); const a = feedQ(c, 'focus') + feedQ(c, 'grid'); switchStream(document.querySelector('#dash .tile')); return a + feedQ(c, 'focus') + feedQ(c, 'grid'); }) === 'subsubmainsub', 'switching a camera by itself changes it among the others');
  await win.click('.ct-cam[data-tray=back]');
  await is('another one enlarged instead', { cams: 'back', ticked: 'back' });
  await win.evaluate(() => store.set('cam-tray', false)); await win.close();

  // ---- restarting the camera itself ----
  const restart = page.locator('#focus-restart');
  await page.goto(`${BASE}/#live/gate`);
  await until('a camera whose login works can be restarted', 10000, () => restart.isVisible());
  await shot('restart');
  await restart.click();
  must(/not recorded.*one device with back/s.test(await page.locator('dialog[open]').innerText()), 'restarting does not say what goes off');
  await page.locator('dialog[open] button.primary').click();
  await until('the camera is told to restart', 5000, () => restarts === 1);
  for (const id of ['back', 'front']) { // (a login that is refused, and no answer at all)
    const said = page.waitForResponse((x) => x.url().endsWith(`/api/cameras/${id}/device`), { timeout: 30000 });
    await page.evaluate((i) => { location.hash = '#live/' + i; }, id);
    must(!(await (await said).json()).ok, `${id} answers over ONVIF`); await sleep(200);
    must(!await restart.isVisible(), `${id} can be restarted without a working ONVIF login`);
  }

  // ---- on a phone held upright ----
  const phone = await browser.newContext({ viewport: { width: 412, height: 730 }, isMobile: true, hasTouch: true, storageState: await ctx.storageState() });
  const ph = await phone.newPage(), sent = [];
  ph.setDefaultTimeout(10000);
  ph.on('pageerror', (e) => problems.push('script error on a phone: ' + e.message));
  ph.on('request', (r) => sent.push(`${r.method()} ${r.url().slice(BASE.length)}`));
  /** What can be tapped under the picture, whether anything of it lies on the picture, and how far the page scrolls. */
  const under = () => ph.evaluate(() => {
    const seen = (x) => x.getClientRects().length > 0, pic = $('focus-surface').getBoundingClientRect(), bar = document.querySelector('header').getBoundingClientRect().top;
    const b = [...document.querySelectorAll('.focus-head a, .focus-head select, #focus-dock button, #focus-dock select, .focus-actions button, .focus-actions a, #focus-activity, #cam-tl, #cam-tl > .row button, #cam-tl select, #focus-player-controls')].filter(seen).map((x) => ({ x, r: x.getBoundingClientRect() }));
    return { on: document.querySelectorAll('#focus-surface > .ptz-ov').length, says: b.map(({ x }) => x.textContent.trim()).join(' | '),
      over: b.filter(({ r }) => r.bottom > pic.top + 1 && r.top < pic.bottom - 1).length, out: b.filter(({ r }) => r.bottom > bar || r.right > innerWidth || r.left < 0).length,
      small: b.filter(({ r }) => r.height < 34 || r.width < 34).length, scroll: document.documentElement.scrollHeight - innerHeight, turn: document.querySelectorAll('#focus-dock .ptz-ring').length };
  });
  await ph.goto(`${BASE}/#live`);
  for (const [id, turn, talks] of [['front', 1, true], ['back', 0, true], ['gate', 0, false]]) {
    await ph.evaluate((i) => { location.hash = '#live/' + i; }, id);
    await until(`${id} opens on a phone`, 5000, () => ph.evaluate((i) => focusId === i, id)); await sleep(700);
    const u = await under();
    must(!u.on && !u.over, `${id} on a phone: controls on the picture: ${JSON.stringify(u)}`);
    must(!u.out && u.scroll <= 0, `${id} on a phone does not fit on the screen: ${JSON.stringify(u)}`);
    must(!u.small, `${id} on a phone: buttons too small to tap: ${JSON.stringify(u)}`);
    must(u.turn === turn && /Push to talk.*Say….*Start Siren/.test(u.says) === talks, `${id} on a phone: other controls than the camera has: ${JSON.stringify(u)}`);
    if (process.env.SHOTS) { await until('its picture', 15000, () => ph.evaluate(() => mainReady(focusId))); await ph.screenshot({ path: path.join(process.env.SHOTS, `view-phone-${id}.png`) }); }
  }
  await ph.evaluate(() => { location.hash = '#live/front'; }); await sleep(700);
  // Two fingers zoom into the picture, one moves it, two taps bring the whole of it back.
  const fingers = await phone.newCDPSession(ph), touch = (type, ...pts) => fingers.send('Input.dispatchTouchEvent', { type, touchPoints: pts.map(([x, y], id) => ({ x, y, id })) });
  const zoom = () => ph.evaluate(() => { const z = $('focus-surface')._zoom; return z && { s: +z.s.toFixed(1), x: Math.round(z.x) }; });
  await touch('touchStart', [180, 180]); await touch('touchStart', [180, 180], [230, 180]); await touch('touchMove', [155, 180], [255, 180]); await touch('touchMove', [130, 180], [280, 180]); await touch('touchEnd');
  const z1 = await zoom(); must(z1 && z1.s === 3, `two fingers do not zoom into the picture: ${JSON.stringify(z1)}`);
  await touch('touchStart', [200, 180]); await touch('touchMove', [230, 180]); await touch('touchMove', [260, 180]); await touch('touchEnd'); await sleep(100);
  const z2 = await zoom(); must(z2 && z1 && z2.x - z1.x === 60, `one finger does not move it: ${JSON.stringify([z1, z2])}`);
  must(!sent.some((x) => /front\/ptz\/move/.test(x)), 'fingers on a zoomed picture turned the camera');
  if (process.env.SHOTS) await ph.screenshot({ path: path.join(process.env.SHOTS, 'view-phone-zoomed.png') });
  await touch('touchStart', [200, 180]); await touch('touchEnd'); await sleep(80); await touch('touchStart', [200, 180]); await touch('touchEnd');
  await until('two taps show the whole picture again', 2000, async () => !await zoom());
  must(await ph.evaluate(() => !document.fullscreenElement && focusId === 'front'), 'the two taps did something else as well');
  // The timeline under the picture: a finger along it shows the time-lapse, letting go plays.
  { const l = await ph.locator('#ctl-lane').boundingBox();
    await touch('touchStart', [l.x + l.width * .97, l.y + 45]); await touch('touchMove', [l.x + l.width * .95, l.y + 45]); await touch('touchMove', [l.x + l.width * .9, l.y + 45]);
    await until('the time-lapse while dragging', 8000, () => ph.evaluate(() => !$('focus-sprite').hidden));
    if (process.env.SHOTS) await ph.screenshot({ path: path.join(process.env.SHOTS, 'view-phone-drag.png') });
    await touch('touchEnd');
    await until('let go, it plays', 15000, () => ph.evaluate(() => !!focusPlayback && focusPlayer.video.readyState > 2)); await sleep(500);
    const u = await under(); must(!u.over && !u.out && u.scroll <= 0, `playing on a phone, controls on the picture or off the screen: ${JSON.stringify(u)}`);
    if (process.env.SHOTS) await ph.screenshot({ path: path.join(process.env.SHOTS, 'view-phone-play.png') });
    await ph.tap('#focus-live'); await sleep(300); }
  await ph.tap('#focus-dock [data-ptz="1,0,0"]'); await sleep(200);
  must(sent.some((x) => /^POST \/api\/cameras\/front\/ptz\/move/.test(x)) && sent.some((x) => /^POST \/api\/cameras\/front\/ptz\/stop/.test(x)), 'the arrows under the picture do not turn the camera');
  // The siren sounds at one press, without a question, and stops at the next.
  const siren = []; await ph.route(/\/siren(\/stop)?$/, (r) => { siren.push(r.request().url().split('/').slice(5).join('/')); r.fulfill({ json: { seconds: 30 } }); });
  await ph.evaluate(() => { location.hash = '#live/front'; }); await ph.locator('#focus-dock .p-siren').click();
  await ph.waitForFunction(() => /Stop Siren/.test(document.querySelector('#focus-dock .p-siren').textContent), null, { timeout: 4000 }).catch(() => problems.push('the siren does not sound at one press'));
  await ph.locator('#focus-dock .p-siren').click(); await ph.waitForTimeout(300);
  must(siren.join() === 'front/siren,front/siren/stop', `the siren button asked GAZE for: ${siren}`); await ph.unroute(/\/siren(\/stop)?$/);
  // An alert plays: turning goes away, talking and the way back stay. Turned sideways and in full screen they are on the picture.
  await until('the notice that the camera does not answer goes away', 15000, () => ph.evaluate(() => $('toast').hidden));
  await ph.evaluate(() => document.querySelector('#focus-activity .act').click()); await sleep(500);
  must(/Back to live/.test((await under()).says) && !await ph.locator('#focus-dock .ptz-ring').isVisible() && await ph.locator('#focus-dock .p-talk').isVisible(), 'the wrong buttons while an alert plays on a phone');
  // (A notice may lie over the button: a tap puts it away.)
  await ph.evaluate(() => toast('Over the buttons', true)); await ph.tap('#toast');
  must(await ph.evaluate(() => $('toast').hidden), 'a tap does not put a notice away');
  for (let i = 0; ; i++) { try { await ph.tap('#focus-live', { timeout: 1500 }); break; } catch (e) { if (i > 3) throw e; await ph.evaluate(() => $('toast').click()); } }
  const where = () => ph.evaluate(() => document.querySelector('.ptz-ov').parentElement.id);
  await ph.setViewportSize({ width: 730, height: 412 });
  await until('turned sideways, the controls are on the picture', 5000, async () => await where() === 'focus-surface');
  await ph.setViewportSize({ width: 412, height: 730 });
  await until('held upright again, the controls are under the picture', 5000, async () => await where() === 'focus-dock');
  await ph.evaluate(() => document.getElementById('focus-surface').requestFullscreen());
  await until('in full screen a phone has the controls on the picture', 5000, async () => await where() === 'focus-surface');
  await ph.evaluate(() => document.exitFullscreen());
  await until('after full screen the controls are under the picture', 5000, async () => await where() === 'focus-dock' && (await under()).scroll <= 0);

  // The cameras and the day are chosen in the bar at the bottom.
  const seen2 = (s) => ph.locator(s).isVisible(), phShot = async (n) => { if (process.env.SHOTS) { await sleep(700); await ph.screenshot({ path: path.join(process.env.SHOTS, `view-phone-${n}.png`) }); } };
  /** A sheet lies wholly between the top of the screen and the bar, and is what a finger there touches. */
  const sheet = (s) => ph.evaluate((q) => { const r = document.querySelector(q).getBoundingClientRect(), bar = document.querySelector('header').getBoundingClientRect().top;
    return r.height > 80 && r.top >= 0 && r.bottom <= bar && r.left >= 0 && r.right <= innerWidth && !!document.elementFromPoint(r.left + r.width / 2, r.bottom - 6).closest(q); }, s);
  const phTiles = () => ph.evaluate(() => [...document.querySelectorAll('#dash .tile')].map((x) => x.dataset.id).sort().join(' '));
  const top = (s) => ph.evaluate((q) => Math.round(document.querySelector(q).getBoundingClientRect().top), s);
  // (A phone's groups are its own.)
  await ctx.request.put(`${BASE}/api/dashboard?device=mobile`, { data: { groups: [{ id: 'g1', name: 'Outside', cameras: ['front', 'gate'] }] } });
  await ph.reload(); await until('the group on a phone', 8000, () => ph.evaluate(() => !!status && groups().some((g) => g.id === 'g1') && !!focusId));
  await ph.tap('#cam-tab'); // (from an opened camera: Live, with the menu)
  await until('Cameras opens from an opened camera', 5000, () => seen2('#cam-pick-menu')); await sleep(300);
  must(await sheet('#cam-pick-menu'), 'the camera menu is not a sheet above the bar'); await phShot('cameras');
  await ph.tap('#cam-pick-menu [data-g=g1]');
  await until('a group chosen in the bar', 5000, async () => await phTiles() === 'front gate');
  must(!await seen2('#cam-pick-menu') && await ph.evaluate(() => $('cam-tab').innerText.includes('Outside')), 'the bar does not say which group is shown');
  must(!await seen2('#grp-sel') && await top('#dash') <= 10, 'something is left at the top of Live'); await phShot('live');
  await ph.tap('#cam-tab'); await ph.tap('#cam-tab'); must(!await seen2('#cam-pick-menu'), 'a second tap does not close the camera menu');
  await ph.tap('#cam-tab'); await ph.tap('#cam-pick-menu [data-g=""]'); await until('all cameras again', 5000, async () => await phTiles() === 'back front gate');
  must(!await seen2('#day-tab'), 'Live has a day tab');
  await ph.tap('nav a[data-page=recordings]'); await until('the day has a tab on Recordings', 5000, () => seen2('#day-tab')); await sleep(500);
  must(!await seen2('#f-date-btn') && !await seen2('#f-cams-btn') && await top('#tl-videos') <= 10, 'something is left at the top of Recordings'); await phShot('recordings');
  await ph.tap('#cam-tab'); must(await sheet('#f-cams-pop'), 'the cameras of Recordings are not a sheet above the bar'); await phShot('recordings-cameras');
  await ph.tap('#f-cams-pop .fc-only[data-id=front]'); must(/front/.test(await ph.innerText('#cam-tab')), 'the bar does not say which camera Recordings shows');
  await ph.tap('#day-tab'); must(!await seen2('#f-cams-pop') && await sheet('#f-date-pop'), 'the days are not a sheet above the bar'); await phShot('recordings-day');
  await ph.tap('#f-date-pop [data-nav="-1"]'); must(await seen2('#f-date-pop'), 'another month closes the days');
  await ph.tap('#f-date-pop [data-p="0"]'); must(!await seen2('#f-date-pop') && /Today/.test(await ph.innerText('#day-tab')), 'the bar does not say which day is shown');
  await sleep(500); must(await ph.evaluate(() => { const r = $('tl-allcams').getBoundingClientRect(); return r.top > innerHeight / 2 && r.bottom <= document.querySelector('header').getBoundingClientRect().top && document.documentElement.scrollHeight <= innerHeight; }), 'All cameras is not at the bottom of Recordings'); await phShot('recordings-one');
  await ph.tap('#tl-allcams'); await until('every camera again', 5000, async () => /Cameras/.test(await ph.innerText('#cam-tab')));
  must(await ph.evaluate(() => [...document.querySelectorAll('header nav > *, #um-btn')].filter((x) => x.offsetWidth).every((x) => x.offsetWidth >= 48 && x.scrollWidth <= x.offsetWidth + 1)), 'the tabs do not fit the bar');
  // How far the recording is loaded is on the timeline, and after Pause it goes on loading. (The stand-in footage is of "front".)
  await ph.evaluate((t) => { rec.cameras = new Set(['front']); camsLabel(); reloadRec(); return new Promise((r) => setTimeout(() => { jumpTo(t); r(); }, 1500)); }, ALERT.getTime() - 25 * 60000);
  await ph.evaluate(() => { if (!tl.playing) $('tl-play').click(); });
  const ahead = () => ph.evaluate(() => { const l = loadedTo(); return { secs: l ? (l.to - tl.T) / 1000 : 0, end: !!(l && l.end), says: $('vready-says').innerText, bar: $('vready').getBoundingClientRect().height, idle: [...document.querySelectorAll('#tl-videos .surface')].every((x) => !x._h || x._h.idle), hls: [...document.querySelectorAll('#tl-videos .surface')].map((x) => x._mode).join() }; });
  await until('it says how far the recording is loaded', 20000, async () => { const a = await ahead(); return a.secs > 5 && /loaded/.test(a.says); });
  await sleep(1500); const run1 = await ahead(); await phShot('loaded-playing');
  await ph.evaluate(() => $('tl-play').click()); await until('paused, it goes on loading', 20000, async () => (await ahead()).secs >= 118); await sleep(1000);
  const paused = await ahead(); console.log('loaded ahead:', JSON.stringify({ run1, paused })); await phShot('loaded-paused');
  must(/✓/.test(paused.says) && paused.bar > run1.bar && paused.idle && paused.secs < 200, `loading after Pause does not show or does not end: ${JSON.stringify({ run1, paused })}`);
  await ph.tap('nav a[data-page=alerts]'); await sleep(500); must(!await seen2('#day-tab'), 'Alerts has two day buttons');
  await ph.tap('#cam-tab'); must(await sheet('#f-cams-pop'), 'the cameras of Alerts are not a sheet above the bar'); await phShot('alerts-cameras');
  await phone.close();

  for (const p of problems) console.error('FAIL: ' + p);
  await browser.close(); stop(); await sleep(500);
  try { fs.rmSync(dir, { recursive: true, force: true }); } catch {}
  console.log(problems.length ? `${problems.length} problem(s)` : 'camera view e2e ok');
  process.exit(problems.length ? 1 : 0);
})().catch((e) => { console.error(problems.join('\n')); console.error(e); process.exit(1); });
