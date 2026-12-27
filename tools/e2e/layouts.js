// Live → ▦ Layouts, in a browser: layouts made for the screen.
//
// - The size the screen is set to is shown, and its layouts leave (nearly) nothing empty, on a wide and an upright screen.
// - Pointing at one shows it on the cameras; choosing one saves it, and in full screen it looks as promised.
// - The arrows beside the group's name stay where they are, however long the name is.
// - A camera chosen for the big spot is the big one, and no camera covers another.
//
//   cargo build && node tools/e2e/layouts.js          # GAZE_BIN, GAZE_PORT (18240); about 15 s
const { chromium } = require('playwright');
const { spawn, execFileSync } = require('child_process');
const fs = require('fs'), os = require('os'), path = require('path');
const BIN = process.env.GAZE_BIN || path.join(__dirname, '..', '..', 'target', 'debug', process.platform === 'win32' ? 'nvr.exe' : 'nvr');
const PORT = +(process.env.GAZE_PORT || 18240), BASE = `http://127.0.0.1:${PORT}`;
const problems = [], must = (ok, what) => { if (!ok) problems.push(what); }, sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-layouts-'));
const SHOTS = process.env.SHOTS;

(async () => {
  fs.mkdirSync(path.join(dir, 'nvr-data'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), '');
  // (Ten cameras that aren't there: only their places matter.)
  const cams = Array.from({ length: 10 }, (_, i) => `\n[[cameras]]\nid = "c${i}"\nname = "Camera ${i}"\nurl = "rtsp://127.0.0.1:1/${i}"\nrecord_mode = "off"\n`).join('');
  const groups = [['a', 'Up', 1], ['b', 'Everything on the north side of the building and the car park', 10], ['c', 'Back garden', 4]]
    .map(([id, name, n]) => `\n[[dashboard.groups]]\nid = "${id}"\nname = "${name}"\ncameras = [${Array.from({ length: n }, (_, i) => `"c${i}"`)}]\n`).join('');
  fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nlisten = "127.0.0.1:${PORT}"\nhttps_port = 0\n[storage]\ndir = ${JSON.stringify(path.join(dir, 'footage'))}\nmin_free_gb = 0.0\n${cams}${groups}`);
  const server = spawn(BIN, ['--dir', dir], { stdio: 'ignore' });
  const stop = () => { try { if (server.exitCode === null && server.signalCode === null) { if (process.platform === 'win32') execFileSync('taskkill', ['/pid', String(server.pid), '/t', '/f'], { stdio: 'ignore' }); else server.kill(); } } catch {} };
  process.on('exit', stop);
  let up = false;
  for (const t = Date.now(); !up && Date.now() - t < 60000; await sleep(200)) up = await fetch(`${BASE}/api/auth/state`).then((r) => r.ok, () => false);
  if (!up) { console.error('GAZE did not start'); process.exit(2); }
  const browser = await chromium.launch();
  /** How much of the room the pictures cover, whether any lie over another, and the camera with the biggest. */
  const seen = (page) => page.evaluate(() => {
    const t = [...document.querySelectorAll('#dash .tile')].map(e => ({ id: e.dataset.id, r: e.getBoundingClientRect() }));
    const over = t.some((a, i) => t.some((b, j) => j < i && a.r.left < b.r.right - 1 && b.r.left < a.r.right - 1 && a.r.top < b.r.bottom - 1 && b.r.top < a.r.bottom - 1));
    const size = (x) => x.r.width * x.r.height, big = [...t].sort((a, b) => size(b) - size(a))[0];
    return { n: t.length, over, big: big && big.id, share: t.reduce((a, x) => a + size(x), 0) / (innerWidth * innerHeight), out: t.some(x => x.r.right > innerWidth + 1 || x.r.bottom > innerHeight + 1) };
  });
  for (const [name, w, h] of [['wide', 1920, 1080], ['upright', 1080, 1920]]) {
    const ctx = await browser.newContext({ viewport: { width: w, height: h - 90 }, screen: { width: w, height: h }, colorScheme: name === 'wide' ? 'light' : 'dark' });
    // (The first makes the account, the second signs in.)
    const who = { data: { username: 'admin', password: 'layout-test-password-1' } };
    must((await ctx.request.post(`${BASE}/api/auth/${name === 'wide' ? 'setup' : 'login'}`, who)).ok(), `${name}: no sign-in`);
    const page = await ctx.newPage(), errors = [];
    page.on('pageerror', (e) => errors.push(String(e)));
    await page.goto(`${BASE}/#live`); await page.waitForSelector('#dash .tile');
    const before = (await seen(page)).share;
    await page.click('#dash-layouts');
    const full = page.locator('[data-room]', { hasText: 'Full screen' });
    must((await full.innerText()).includes(`${w} × ${h}`), `${name}: the screen's size isn't said: ${await full.innerText()}`);
    if (SHOTS) await page.screenshot({ path: path.join(SHOTS, `layouts-${name}-window.png`) });
    await full.click();
    const cards = await page.locator('.lay small').allInnerTexts();
    must(cards.length >= 12 && cards.filter(c => parseInt(c) >= 98).length >= 5, `${name}: few layouts fill the screen: ${cards.slice(0, 8)}`);
    must(cards.every((c, i) => !i || parseInt(c) <= parseInt(cards[i - 1]) + 2), `${name}: the fullest aren't first: ${cards}`);
    // The buttons stay in sight at the end of the list.
    must(await page.evaluate(() => { const d = document.querySelector('.lay-dlg'); d.scrollTop = d.scrollHeight; const r = document.getElementById('lay-go').getBoundingClientRect(), o = d.getBoundingClientRect(), seen = r.top >= o.top && r.bottom <= Math.min(o.bottom, innerHeight); const top = document.elementFromPoint(r.left + 5, r.top + 5); d.scrollTop = 0; return seen && top && top.id === 'lay-go'; }), `${name}: "Use this layout" is out of sight at the end of the list`);
    const one = page.locator('.lay', { hasText: '1 big' }).first();
    await one.hover(); await sleep(300);
    if (SHOTS) await page.screenshot({ path: path.join(SHOTS, `layouts-${name}.png`) });
    must((await seen(page)).over === false, `${name}: cameras cover each other while trying one`);
    const promised = parseInt(await one.locator('small').innerText());
    await one.click(); await page.selectOption('#lay-big select', 'c7'); await page.click('#lay-go');
    await page.waitForSelector('.lay-dlg', { state: 'detached' });
    await page.reload(); await page.waitForSelector('#dash .tile');
    const kept = await seen(page);
    must(kept.big === 'c7' && kept.n === 10 && !kept.over && !kept.out, `${name}: not as chosen after a reload: ${JSON.stringify(kept)}`);
    await page.setViewportSize({ width: w, height: h });
    await page.click('#wall-btn'); await page.waitForSelector('#live-grid.wall'); await sleep(500);
    const wall = await seen(page);
    must(Math.abs(wall.share * 100 - promised) < 4 && !wall.over && !wall.out, `${name}: full screen shows ${Math.round(wall.share * 100)}%, promised ${promised}%: ${JSON.stringify(wall)}`);
    if (SHOTS) await page.screenshot({ path: path.join(SHOTS, `layouts-${name}-full.png`) });
    // The groups, one after another: the arrows don't move.
    await page.mouse.move(w / 2, 2); await page.waitForSelector('#live-grid.show-bar'); await sleep(400);
    await page.selectOption('#wall-cycle-s', '60').catch(() => {});
    const arrows = () => page.evaluate(() => ['grp-prev', 'grp-next'].map(i => Math.round(document.getElementById(i).getBoundingClientRect().left)).join());
    const places = [], names = [];
    for (let i = 0; i < 4; i++) {
      await page.click('#grp-next'); await sleep(150);
      names.push(await page.innerText('#grp-sel')); places.push(await arrows());
      if (SHOTS && names[i].startsWith('Every')) await page.screenshot({ path: path.join(SHOTS, `layouts-${name}-bar.png`), clip: { x: 0, y: 0, width: w, height: 120 } });
    }
    must(new Set(names).size === 4 && new Set(places).size === 1, `${name}: the arrows move with the group's name: ${names.map((n, i) => `${n.split('\n')[0]} at ${places[i]}`).join('; ')}`);
    must(!errors.length, `${name}: ${errors}`);
    console.log(`${name}: ${cards.length} layouts, ${cards.filter(c => parseInt(c) >= 98).length} of them fill 98% or more; the page was ${Math.round(before * 100)}% covered, full screen is now ${Math.round(wall.share * 100)}%`);
    await ctx.close();
  }
  await browser.close();
  console.log(problems.length ? problems.join('\n') : 'all right');
  process.exit(problems.length ? 1 : 0);
})().catch((e) => { console.error(problems.join('\n'), e); process.exit(1); });
