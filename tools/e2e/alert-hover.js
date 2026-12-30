// Alerts: putting the pointer on a card plays the alert there, with the speeds along the bottom, whatever the alert has to
// play: its light footage, only a full-quality clip this browser can't play (H.265: GAZE converts it), light footage that
// is damaged. One that nothing can play says so. Opened, the picture over its bar can't be selected.
//
//   cargo build && node tools/e2e/alert-hover.js          # GAZE_BIN, GAZE_PORT (18197); about 20 s, no camera needed
const { chromium } = require('playwright');
const { spawn, execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const BIN = process.env.GAZE_BIN || path.join(__dirname, '..', '..', 'target', 'debug', process.platform === 'win32' ? 'nvr.exe' : 'nvr');
const PORT = +(process.env.GAZE_PORT || 18197);
const BASE = `http://127.0.0.1:${PORT}`;
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-alert-hover-'));
const problems = [];
const must = (ok, what) => { if (!ok) problems.push(what); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const events = path.join(dir, 'recordings', 'front', 'events'), light = path.join(dir, 'recordings', 'front', 'timeline');
for (const d of [path.join(dir, 'nvr-data'), events, light]) fs.mkdirSync(d, { recursive: true });
fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), '');
fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nlisten = "127.0.0.1:${PORT}"\nhttps_port = 0\n[storage]\nmin_free_gb = 0.0\n[hardware]\nauto = false\nencoder = "libx264"\nhwaccel = "none"\n`
  + '\n[[cameras]]\nid = "front"\nname = "Front"\nurl = "rtsp://127.0.0.1:1/x"\nrecord_mode = "off"\n');

const video = (at, seconds, codec) => execFileSync('ffmpeg', ['-v', 'error', '-y', '-f', 'lavfi', '-i', `testsrc2=size=320x180:rate=10:duration=${seconds}`, '-c:v', codec, '-preset', 'ultrafast', '-g', '10', '-pix_fmt', 'yuv420p',
  ...(codec === 'libx265' ? ['-tag:v', 'hvc1', '-x265-params', 'log-level=none'] : []), '-movflags', '+faststart', at]);
const p2 = (n) => String(n).padStart(2, '0');
const stamp = (d) => `${d.getUTCFullYear()}-${p2(d.getUTCMonth() + 1)}-${p2(d.getUTCDate())}_${p2(d.getUTCHours())}-${p2(d.getUTCMinutes())}-${p2(d.getUTCSeconds())}Z`;
const now = Math.floor(Date.now() / 1000) * 1000;
// id, how long, its clip ("hevc", "h264", "bad"), its light footage ("h264", "bad" or none)
const ALERTS = [['short', 1, 'hevc'], ['light', 6, 'hevc', 'h264'], ['longer', 8, 'hevc'], ['damaged', 5, 'h264', 'bad'], ['nothing', 4, 'bad']];
fs.writeFileSync(path.join(events, 'events.jsonl'), ALERTS.map(([id, secs, clip, sub], i) => {
  const t = now - (i + 1) * 3600000, file = path.join(events, `${id}.mp4`);
  if (clip === 'bad') fs.writeFileSync(file, 'not a video'.repeat(500)); else video(file, secs + 6, clip === 'hevc' ? 'libx265' : 'libx264');
  if (sub) {
    const f = path.join(light, `front_${stamp(new Date(t - 60000))}.mp4`);
    if (sub === 'bad') fs.writeFileSync(f, 'not a video'.repeat(500)); else video(f, 120, 'libx264');
    fs.utimesSync(f, new Date(t + 60000), new Date(t + 60000));
  }
  return JSON.stringify({ id, camera: 'front', start: new Date(t).toISOString(), end: new Date(t + secs * 1000).toISOString(), motion: true, labels: [{ label: 'person', score: 0.9 }], clip: `${id}.mp4`, clip_start: new Date(t - 3000).toISOString(), identified: true, notified: 9 }) + '\n';
}).join(''));

const gaze = spawn(BIN, ['--dir', dir], { stdio: 'ignore' });
// (On Windows the ffmpeg programs GAZE started are ended with it. Only while it runs: a finished program's number can be given to another.)
const stop = () => { try { if (gaze.exitCode === null && gaze.signalCode === null) { if (process.platform === 'win32') execFileSync('taskkill', ['/pid', String(gaze.pid), '/t', '/f'], { stdio: 'ignore' }); else gaze.kill(); } } catch { /* already gone */ } };
process.on('exit', stop);

(async () => {
  let browser = null;
  try {
    for (let i = 0; ; i++) { try { if ((await fetch(`${BASE}/api/auth/state`)).ok) break; } catch { /* not yet */ } if (i > 120) throw new Error('GAZE did not start'); await sleep(500); }
    browser = await chromium.launch();
    const ctx = await browser.newContext({ viewport: { width: 1400, height: 900 } });
    await ctx.request.post(`${BASE}/api/auth/setup`, { data: { username: 'admin', password: 'hover-test-password-1' } });
    const page = await ctx.newPage();
    page.setDefaultTimeout(10000);
    page.on('pageerror', (e) => problems.push('page error: ' + e.message));
    await page.goto(`${BASE}/#alerts`);
    await page.waitForSelector('.rc[data-eid=short]');
    if (await page.evaluate(() => document.createElement('video').canPlayType('video/mp4; codecs="hvc1.1.6.L120.90"'))) console.log('(this browser plays H.265 itself: nothing had to be converted)');
    for (const [id, secs] of ALERTS) {
      const th = page.locator(`.rc[data-eid=${id}] .thumb`), b = await th.boundingBox();
      const see = () => th.evaluate((el) => { const v = el.querySelector('video'), g = el.querySelector('.scrub-guide'); return { speeds: !!g && !g.hidden && g.offsetHeight > 0, on: g ? [...g.children].findIndex((x) => x.classList.contains('on')) : -1, t: v && v.videoWidth ? v.currentTime : -1, says: [...el.querySelectorAll('.pov-hold')].filter((x) => !x.hidden).map((x) => x.textContent).join() }; });
      const until = async (ok, ms) => { let s; for (const end = Date.now() + ms; Date.now() < end; await sleep(100)) { s = await see(); if (ok(s)) return s; } return null; };
      await page.mouse.move(b.x + b.width * 0.6, b.y + b.height / 2);
      if (id === 'nothing') {
        must(await until((s) => /play here/.test(s.says), 8000), `${id}: nothing says that it can't be played: ${JSON.stringify(await see())}`);
      } else {
        const a = await until((s) => s.t >= 0, 12000);
        must(a, `${id} (${secs} s): not played on its card: ${JSON.stringify(await see())}`);
        const on = a && await until((s) => s.t !== a.t && s.t >= 0, 3000);
        must(on && on.speeds && on.on === 3, `${id} (${secs} s): doesn't run, or no speeds along the bottom: ${JSON.stringify(on || await see())}`);
        // Backwards at once towards the left (through its start, round to its end).
        await page.mouse.move(b.x + b.width * 0.05, b.y + b.height / 2);
        const from = await see(), back = await until((s) => s.t !== from.t && s.on === 0, 3000);
        must(back && /10/.test(back.says), `${id} (${secs} s): not 10× backwards at the left: ${JSON.stringify(back || await see())}`);
        if (process.env.SHOTS && id === 'short') await page.screenshot({ path: path.join(process.env.SHOTS, 'alert-hover.png') });
      }
      await page.mouse.move(5, 5);
      await sleep(150);
      must(await th.evaluate((el) => !el.querySelector('video, .scrub-guide')), `${id}: still playing after the pointer left`);
    }
    // Opened: the picture over its bar stays as it is when a drag, or Ctrl + A, selects what is around it (it went blue).
    await page.locator('.rc[data-eid=damaged] .thumb').click();
    const bar = page.locator('#rp-controls .scrub'), look = bar.locator('.preview');
    await page.waitForFunction(() => document.getElementById('rp-video').readyState >= 2);
    await page.evaluate(() => document.getElementById('rp-video').pause());
    const r = await bar.boundingBox(), at = r.x + r.width / 2;
    await page.mouse.move(at, r.y + 17);
    await page.waitForFunction(() => { const v = document.querySelector('#rp-controls .pv-v'); return v && v.style.visibility !== 'hidden' && v.readyState >= 2 && !v.seeking; });
    await sleep(500);
    const plain = await look.screenshot();
    await page.keyboard.press('Control+a'); await sleep(200);
    const selected = await look.screenshot();
    if (process.env.SHOTS) fs.writeFileSync(path.join(process.env.SHOTS, 'alert-preview.png'), selected);
    must(plain.equals(selected), 'the picture over the bar changes when the page around it is selected');
  } catch (e) {
    problems.push(e.message);
  }
  if (browser) await browser.close();
  stop(); await sleep(500);
  try { fs.rmSync(dir, { recursive: true, force: true }); } catch { /* still closing */ }
  console.log(problems.length ? 'FAIL\n- ' + problems.join('\n- ') : 'ok: every alert plays on its card with its speeds');
  process.exit(problems.length ? 1 : 0);
})();
