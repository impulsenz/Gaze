// The Evidence Locker page, end to end: a case with videos and a picture is shown like the Alerts page (day headings, cards
// that play while pointed at), its items open in the alert window (◀ ▶, notes, lock, remove), and a phone plays them in place.
// Needs ffmpeg, Node and Playwright; `cargo build` first.
const { chromium, devices } = require('playwright');
const { spawn, execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const BIN = process.env.GAZE_BIN || path.join(__dirname, '..', '..', 'target', 'debug', process.platform === 'win32' ? 'nvr.exe' : 'nvr');
const PORT = process.env.GAZE_PORT || '18199';
const BASE = `http://127.0.0.1:${PORT}`;
const SHOTS = process.env.SHOTS;
const USER = { username: 'admin', password: 'smoke-test-password-1' };
const ok = (yes, m) => { console.log(`${yes ? 'ok  ' : 'FAIL'} ${m}`); if (!yes) process.exitCode = 1; };
(async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-evid-'));
  // Not offered the watchdog (as if its "Don't ask me again" was ticked): its box would cover the page.
  fs.mkdirSync(path.join(dir, 'nvr-data'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), '');
  // (Nothing kept free: on a drive that is nearly full GAZE would delete the older recordings.)
  fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nlisten = "127.0.0.1:${PORT}"\nhttps_port = 0\n\n[storage]\nmin_free_gb = 0.0\n\n[[cameras]]\nid = "front"\nname = "Front"\nurl = "rtsp://127.0.0.1:1/front"\n\n[[cameras]]\nid = "yard"\nname = "Yard"\nurl = "rtsp://127.0.0.1:1/yard"\n`);
  const p2 = (n) => String(n).padStart(2, '0');
  // VP9 in an MP4: plays in every Chromium, also those without H.264.
  const record = (cam, start) => {
    const d = path.join(dir, 'recordings', cam); fs.mkdirSync(d, { recursive: true });
    const f = path.join(d, `${cam}_${start.getFullYear()}-${p2(start.getMonth() + 1)}-${p2(start.getDate())}_${p2(start.getHours())}-${p2(start.getMinutes())}-${p2(start.getSeconds())}.mp4`);
    execFileSync('ffmpeg', ['-v', 'error', '-y', '-f', 'lavfi', '-i', 'testsrc2=size=640x360:rate=10', '-t', '12', '-c:v', 'libvpx-vp9', '-deadline', 'realtime', '-cpu-used', '8', '-g', '10', '-pix_fmt', 'yuv420p', f]);
    fs.utimesSync(f, new Date(start.getTime() + 14000), new Date(start.getTime() + 14000));
  };
  const now = Date.now(), older = new Date(now - 26 * 3600000), newer = new Date(now - 20 * 60000);
  record('front', older); record('yard', newer);
  const server = spawn(BIN, ['--dir', dir], { stdio: 'ignore' });
  const stop = () => { try { if (server.exitCode === null && server.signalCode === null) { if (process.platform === 'win32') execFileSync('taskkill', ['/pid', String(server.pid), '/t', '/f'], { stdio: 'ignore' }); else server.kill(); } } catch {} };
  process.on('exit', stop);
  for (let i = 0; i < 60; i++) { try { if ((await fetch(`${BASE}/api/auth/state`)).ok) break; } catch {} await new Promise((r) => setTimeout(r, 500)); }
  const browser = await chromium.launch();
  try {
    const ctx = await browser.newContext({ viewport: { width: 1400, height: 900 }, deviceScaleFactor: SHOTS ? 2 : 1 });
    await ctx.request.post(`${BASE}/api/auth/setup`, { data: USER });
    const c = await (await ctx.request.post(`${BASE}/api/cases`, { data: { name: 'Shed break-in', notes: '' } })).json();
    const at = (t, s) => new Date(t.getTime() + s * 1000).toISOString();
    for (const data of [
      { kind: 'clip', camera: 'front', from: at(older, 1), to: at(older, 11), title: 'Front clip' },
      { kind: 'clip', camera: 'yard', from: at(newer, 1), to: at(newer, 11), title: 'Yard clip' },
      { kind: 'image', camera: 'yard', at: at(newer, 5), title: 'Yard picture' },
    ]) { const r = await ctx.request.post(`${BASE}/api/cases/${c.id}/items`, { data }); if (!r.ok()) throw new Error(`adding ${data.title}: ${await r.text()}`); }
    const items = async () => (await (await ctx.request.get(`${BASE}/api/cases`)).json())[0].items;
    let got = [];
    for (let i = 0; i < 60; i++) { got = await items(); if (!got.some((x) => x.copying)) break; await new Promise((r) => setTimeout(r, 500)); }
    ok(got.length === 3 && got.every((x) => !x.copying && !x.error), 'three things copied into the case');

    const page = await ctx.newPage();
    const errors = []; page.on('pageerror', (e) => errors.push(e.message));
    await page.goto(`${BASE}/#evidence`);
    await page.waitForSelector('.ev-cards .rc');
    const heads = () => page.$$eval('.ev-cards .dayhead', (l) => l.map((x) => x.textContent));
    const titles = () => page.$$eval('.ev-cards .rc', (l) => l.map((x) => x.title));
    ok((await heads()).length === 2 && /2 items/.test((await heads())[0]), `under its days: ${(await heads()).join(' | ')}`);
    ok((await titles()).join() === 'Yard picture,Yard clip,Front clip', `newest first: ${(await titles()).join()}`);
    ok(await page.$$eval('.ev-cards video', (l) => l.length) === 0, 'no rows of players: only pictures');
    if (SHOTS) for (const th of ['dark', 'light']) { await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, th); await page.waitForTimeout(400); await page.screenshot({ path: path.join(SHOTS, `evid-${th}.png`) }); }

    const card = (t) => page.locator(`.ev-cards .rc[title="${t}"]`);
    // The pointer on a card plays it; away from it the picture is back.
    const b = await card('Yard clip').locator('.thumb').boundingBox();
    await page.mouse.move(b.x + b.width * 0.6, b.y + b.height * 0.5, { steps: 4 });
    await page.waitForFunction(() => { const v = document.querySelector('.ev-cards .rc-pv'); return v && v.currentTime > 0.5; }, null, { timeout: 15000 }).then(() => ok(true, 'plays while the pointer is on it'), () => ok(false, 'plays while the pointer is on it'));
    if (SHOTS) await page.screenshot({ path: path.join(SHOTS, 'evid-hover.png') });
    await page.mouse.move(2, 2, { steps: 3 });
    await page.waitForTimeout(400);
    ok(await page.locator('.ev-cards .rc-pv').count() === 0, 'stops when it leaves');

    // Opened: the alert window with the case's copy.
    await card('Yard clip').locator('.thumb').click();
    await page.waitForFunction(() => { const v = document.querySelector('#rp-video'); return v && v.currentTime > 0.3 && v.videoWidth; }, null, { timeout: 15000 });
    const src = await page.$eval('#rp-video', (v) => v.currentSrc);
    ok(src.includes(`/api/cases/${c.id}/files/`), 'the window plays the copy in the case');
    for (const id of ['ad-del', 'ad-share', 'ad-case', 'ad-unseen']) ok(!await page.isVisible('#' + id), `no ${id} there`);
    ok(await page.$eval('.p-time', (e) => !/Invalid|NaN/.test(e.textContent)), 'time: ' + await page.textContent('.p-time'));
    if (SHOTS) for (const th of ['dark', 'light']) { await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, th); await page.waitForTimeout(300); await page.screenshot({ path: path.join(SHOTS, `evid-open-${th}.png`) }); }
    await page.click('#rp-controls .p-full'); await page.waitForFunction(() => document.fullscreenElement, null, { timeout: 5000 });
    ok(true, 'full screen'); await page.evaluate(() => document.exitFullscreen()); await page.waitForTimeout(300);
    // Its notes are saved as they are typed.
    await page.fill('#rp-info .ev-ta', 'Red van, two people');
    for (let i = 0; i < 20 && (await items()).find((x) => x.title === 'Yard clip').notes !== 'Red van, two people'; i++) await page.waitForTimeout(200);
    ok((await items()).find((x) => x.title === 'Yard clip').notes === 'Red van, two people', 'notes saved');
    // ◀ ▶ go through the case, pictures too.
    await page.click('#ad-prev');
    await page.waitForSelector('#ad-pic', { state: 'visible', timeout: 10000 }).catch(() => {});  // (it has to load first)
    ok(await page.textContent('#ad-title') === 'Yard picture' && await page.isVisible('#ad-pic') && !await page.isVisible('#rp-video'), 'a picture is shown as one');
    ok(await page.isDisabled('#ad-prev'), 'nothing newer than the first');
    if (SHOTS) await page.screenshot({ path: path.join(SHOTS, 'evid-pic.png') });
    await page.click('#ad-next'); await page.click('#ad-next');
    ok(await page.textContent('#ad-title') === 'Front clip' && await page.isVisible('#rp-video'), 'and on to the next video');
    // Unprotected and removed from the window.
    ok(await page.isDisabled('#rp-info [data-a=rm]'), 'a protected one can’t be removed');
    await page.click('#rp-info [data-a=lock]');
    const yes = page.locator('dialog[open]:not(#alert-dialog) button.primary, dialog[open]:not(#alert-dialog) button.danger').last();
    await yes.click();
    await page.waitForSelector('#rp-info [data-a=rm]:not([disabled])');
    ok((await items()).find((x) => x.title === 'Front clip').protected === false, 'unprotected from the window');
    const [dl] = await Promise.all([page.waitForEvent('download'), page.click('#ad-dl')]);
    ok(/\.mp4$/.test(dl.suggestedFilename()), `downloaded: ${dl.suggestedFilename()}`);
    await page.click('#rp-info [data-a=rm]'); await yes.click();
    await page.waitForFunction(() => !document.querySelector('#alert-dialog').open && document.querySelectorAll('.ev-cards .rc').length === 2);
    ok((await items()).length === 2, 'removed from the case');
    ok((await page.textContent('.ev-note-pv')).includes('Red van'), 'the note shows under its card');
    // A day folded away, and the filter.
    await page.click('.ev-cards .dayhead'); ok((await titles()).length === 0, 'a day folds away'); await page.click('.ev-cards .dayhead');
    await page.click('.ev-filter [data-s=pictures]'); ok((await titles()).join() === 'Yard picture', 'only the pictures');
    // The Alerts page has its own list back and the window its own buttons.
    await page.evaluate(() => { location.hash = '#alerts'; }); await page.waitForTimeout(800);
    ok(await page.evaluate(() => !rec.listItems && !rec.items.some((i) => i.kept)), 'the Alerts list is its own');

    // A phone: tapped, it plays where it is.
    const phone = await browser.newContext({ ...devices['Pixel 5'] });
    await phone.request.post(`${BASE}/api/auth/login`, { data: USER });
    const ph = await phone.newPage(); ph.on('pageerror', (e) => errors.push('phone: ' + e.message));
    await ph.goto(`${BASE}/#evidence`); await ph.waitForSelector('.ev-cards .rc');
    await ph.locator('.ev-cards .rc[title="Yard clip"] .thumb').tap();
    await ph.waitForFunction(() => { const v = document.querySelector('.ev-cards .rc-pv'); return v && v.currentTime > 0.3; }, null, { timeout: 15000 }).then(() => ok(true, 'phone: plays in place'), () => ok(false, 'phone: plays in place'));
    ok(await ph.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), 'phone: nothing wider than the screen');
    if (SHOTS) await ph.screenshot({ path: path.join(SHOTS, 'evid-phone.png') });
    ok(errors.length === 0, 'no page errors ' + errors.join(' | '));
  } catch (e) { ok(false, e.stack); }
  await browser.close(); stop();
  try { fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }); } catch { /* still in use as GAZE stops: leave the temp folder */ }
  if (!process.exitCode) console.log('evidence e2e ok');
})();
