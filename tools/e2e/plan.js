// Floor-plan page test: starts GAZE in a scratch folder, makes a plan from the
// satellite map picker (tiles are stubbed in the browser, no internet), then
// checks wall clipping (`planSight`), mouse-wheel zoom, wall drawing and that
// the sidebar stays compact, and camera icons can be resized.
//
//   cargo build && node tools/e2e/plan.js        # GAZE_BIN, GAZE_PORT (18182), SHOTS=<folder>
const { chromium } = require('playwright');
const { spawn, execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');

const BIN = process.env.GAZE_BIN || path.join(__dirname, '..', '..', 'target', 'debug', process.platform === 'win32' ? 'nvr.exe' : 'nvr');
const PORT = process.env.GAZE_PORT || '18182';
const BASE = `http://127.0.0.1:${PORT}`;
// A 1x1 green PNG: the picker stretches it over each tile.
const TILE = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPj/HwADBwIAMCbHYQAAAABJRU5ErkJggg==', 'base64');

(async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-plan-'));
  // Not offered the watchdog (as if its "Don't ask me again" was ticked): its box would cover the page.
  fs.mkdirSync(path.join(dir, 'nvr-data'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), '');
  fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nlisten = "127.0.0.1:${PORT}"\nhttps_port = 0\n\n[[cameras]]\nid = "cam1"\nname = "Gate"\nurl = "rtsp://127.0.0.1:1/x"\n`);
  const server = spawn(BIN, ['--dir', dir], { stdio: 'ignore' });
  // (On Windows the ffmpeg programs GAZE started are ended with it: left running, they keep its folder in use.
  // Only while it runs: a finished program's number can be given to another.)
  const stop = () => { try { if (server.exitCode === null && server.signalCode === null) { if (process.platform === 'win32') execFileSync('taskkill', ['/pid', String(server.pid), '/t', '/f'], { stdio: 'ignore' }); else server.kill(); } } catch {} };
  process.on('exit', stop);
  for (let i = 0; ; i++) {
    try { if ((await fetch(`${BASE}/api/auth/state`)).ok) break; } catch {}
    if (i > 60) { console.error('GAZE did not start'); stop(); process.exit(2); }
    await new Promise((r) => setTimeout(r, 500));
  }
  const browser = await chromium.launch();
  const problems = [];
  const check = (ok, what) => { if (!ok) problems.push(what); };
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
  const r = await ctx.request.post(`${BASE}/api/auth/setup`, { data: { username: 'admin', password: 'plan-test-password-1' } });
  if (!r.ok()) { console.error('setup failed', r.status()); stop(); process.exit(2); }
  const page = await ctx.newPage();
  page.on('pageerror', (e) => problems.push('script error: ' + e.message));
  page.on('dialog', (d) => d.accept());
  await page.route('http://tiles.test/**', (rt) => rt.fulfill({ status: 200, contentType: 'image/png', headers: { 'access-control-allow-origin': '*' }, body: TILE }));

  // 1. The map picker makes a plan picture and a scale.
  await page.goto(`${BASE}/#plan`);
  await page.waitForTimeout(1200);
  await page.locator('#pl-sat').click();
  await page.selectOption('#mp-src', 'custom');
  await page.fill('#mp-url', 'http://tiles.test/{z}/{x}/{y}.png');
  await page.fill('#mp-credit', 'Test tiles');
  await page.fill('#mp-q', '-41.2865, 174.7762');
  await page.keyboard.press('Enter');
  await page.waitForTimeout(1500);
  const v = await page.locator('#mp-view').boundingBox();
  await page.mouse.move(v.x + v.width / 2, v.y + v.height / 2);
  await page.mouse.wheel(0, -300);
  await page.locator('#mp-rot').fill('20');
  await page.waitForTimeout(1000);
  await page.locator('#mp-use').click();
  await page.waitForFunction(() => !document.getElementById('mp-view'), null, { timeout: 60000 }).catch(() => problems.push('map picker did not close'));
  await page.waitForTimeout(1500);
  const plan = await (await ctx.request.get(`${BASE}/api/plan`)).json();
  check(plan.image_w > 0 && plan.px_per_m > 0, 'the map picture did not give a plan with a scale');

  // 2. Wall clipping (planSight is the page's ray-cast).
  const los = await page.evaluate(() => {
    const cx = 500, cy = 500, R = 100, out = {};
    const far = (p) => Math.max(...p.map((q) => Math.hypot(q[0] - cx, q[1] - cy)));
    const area = (p) => { let a = 0; const all = [[cx, cy], ...p]; for (let i = 0; i < all.length; i++) { const [x1, y1] = all[i], [x2, y2] = all[(i + 1) % all.length]; a += x1 * y2 - x2 * y1; } return Math.abs(a) / 2; };
    const open = planSight(cx, cy, R, 0, 90, []);
    out.openFar = far(open); out.openArea = area(open);
    out.sector = Math.PI * R * R / 4;
    const wall = planSight(cx, cy, R, 0, 90, [[380, 460, 620, 460]]);
    out.wallStops = Math.min(...wall.map((q) => q[1])) >= 459.5;
    out.behind = Math.abs(area(planSight(cx, cy, R, 0, 90, [[380, 540, 620, 540]])) - out.openArea) < 1;
    // Doorway: beyond the wall only inside the wedge seen through the gap (x 480..520 at y 460).
    const gap = planSight(cx, cy, R, 0, 90, [[380, 460, 480, 460], [520, 460, 620, 460]]);
    out.doorway = gap.some((q) => q[1] < 455 && q[0] > 478 && q[0] < 522);
    out.nothingElseBeyond = gap.every((q) => q[1] >= 459.9 || Math.abs(q[0] - 500) <= 20 * (500 - q[1]) / 40 + 0.5);
    const room = planSight(cx, cy, R, 0, 360, [[450, 450, 550, 450], [550, 450, 550, 550], [550, 550, 450, 550], [450, 550, 450, 450]]);
    out.room = room.every((q) => q[0] >= 449.9 && q[0] <= 550.1 && q[1] >= 449.9 && q[1] <= 550.1);
    out.beyondRange = Math.abs(area(planSight(cx, cy, R, 0, 90, [[380, 300, 620, 300]])) - out.openArea) < 1;
    return out;
  });
  check(Math.abs(los.openFar - 100) < 0.5, 'open view should reach its range');
  check(Math.abs(los.openArea - los.sector) / los.sector < 0.03, 'open view is not a sector');
  check(los.wallStops, 'a wall does not stop the view');
  check(los.behind, 'a wall behind the camera changes the view');
  check(los.doorway, 'the view does not pass through a gap');
  check(los.nothingElseBeyond, 'the view leaks past a wall beside the gap');
  check(los.room, 'the view leaves a closed room');
  check(los.beyondRange, 'a wall beyond range changes the view');

  // 3. Wall drawing, then wheel zoom and a compact sidebar.
  await page.reload(); await page.waitForTimeout(1200);
  await page.locator('#pl-edit').click();
  await page.locator('.pl-tabs [data-tab="walls"]').first().click();
  await page.waitForTimeout(200);
  const st = await page.locator('#pl-stage').boundingBox();
  await page.locator('#wl-draw').click();
  await page.mouse.click(st.x + st.width * 0.3, st.y + st.height * 0.3);
  await page.mouse.click(st.x + st.width * 0.6, st.y + st.height * 0.3);
  await page.keyboard.press('Escape');
  await page.waitForTimeout(200);
  const walls = await page.locator('#pl-svg .pl-wall').count();
  check(walls >= 1, 'drawing a wall made nothing');
  const scale = () => page.evaluate(() => planUI.k);
  const k0 = await scale();
  await page.mouse.move(st.x + st.width / 2, st.y + st.height / 2);
  await page.mouse.wheel(0, -400);
  await page.waitForTimeout(300);
  const k1 = await scale();
  check(k1 > k0, 'the mouse wheel does not zoom in');
  await page.mouse.wheel(0, 800);
  await page.waitForTimeout(300);
  check((await scale()) < k1, 'the mouse wheel does not zoom out');
  const side = await page.locator('#pl-side').boundingBox();
  check(side && side.height <= 1000, `the sidebar is taller than the window (${side && Math.round(side.height)} px)`);

  // 4. Camera icons are sized in proportion to the map (they grow when you zoom in) and can be made bigger or smaller.
  const cur = await (await ctx.request.get(`${BASE}/api/plan`)).json();
  const put = await ctx.request.put(`${BASE}/api/plan`, { data: { ...cur, icon_scale: 1, cameras: [{ id: 'cam1', x: 0.5, y: 0.5, rotation_deg: 0, fov_deg: 90, range_m: 15, size: 1 }] } });
  check(put.ok(), 'could not place a camera on the plan: ' + (await put.text()));
  await page.reload();
  await page.waitForTimeout(1200);
  await page.locator('#pl-edit').click();
  await page.locator('.pl-tabs [data-tab="cams"]').click();
  const icon = () => page.evaluate(() => { const c = document.querySelector('.pl-cam circle'); return c ? { r: +c.getAttribute('r'), px: c.getBoundingClientRect().width } : null; });
  const i1 = await icon();
  check(i1 && i1.r > 0, 'no camera icon on the plan');
  if (i1) {
    await page.evaluate(() => { const e = document.getElementById('pl-isz'); e.value = 200; e.dispatchEvent(new Event('input')); });
    const i2 = await icon();
    check(Math.abs(i2.r / i1.r - 2) < 0.02 && i2.px > i1.px * 1.8, `the icon size slider does not resize the icons (${i1.px} -> ${i2.px} px)`);
    await page.locator('[data-sel="cam1"]').click();
    await page.evaluate(() => { const e = document.getElementById('pc-sz'); e.value = 50; e.dispatchEvent(new Event('input')); });
    const i3 = await icon();
    check(Math.abs(i3.r / i2.r - 0.5) < 0.02, `one camera's size does not resize its icon (${i2.r} -> ${i3.r})`);
    const st2 = await page.locator('#pl-stage').boundingBox();
    await page.mouse.move(st2.x + st2.width / 2, st2.y + st2.height / 2);
    await page.mouse.wheel(0, -500);
    await page.waitForTimeout(400);
    const i4 = await icon();
    if (process.env.SHOTS) { fs.mkdirSync(process.env.SHOTS, { recursive: true }); await page.screenshot({ path: path.join(process.env.SHOTS, 'plan-icons.png') }); }
    check(i4.px > i3.px * 1.3, `the icons do not grow with the map when zoomed in (${i3.px} -> ${i4.px} px)`);
    // Kept: saved with the plan.
    await page.evaluate(() => { const e = document.getElementById('pl-isz'); e.dispatchEvent(new Event('change')); });
    await page.waitForTimeout(500);
    const saved = await (await ctx.request.get(`${BASE}/api/plan`)).json();
    check(saved.icon_scale === 2, `the icon size was not saved (${saved.icon_scale})`);
  }

  await browser.close();
  stop();
  try { fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }); } catch { /* still in use as GAZE stops: leave the temp folder */ }
  console.log(`plan page: ${problems.length} problem(s)`);
  problems.forEach((p) => console.log('  - ' + p));
  process.exit(problems.length ? 1 : 0);
})();
