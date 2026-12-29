// Recordings fills the window at any size: nothing to scroll, the controls in one line and all of them in sight, the
// cameras as large as the room allows; with the timeline along the bottom and at the side, with a clip chosen, with one
// camera, and as the window changes.
//
//   cargo build && node tools/e2e/recordings-fit.js          # GAZE_BIN, GAZE_PORT (18198), SHOTS; about 20 s, no camera needed
const { chromium } = require('playwright');
const { spawn, execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const BIN = process.env.GAZE_BIN || path.join(__dirname, '..', '..', 'target', 'debug', process.platform === 'win32' ? 'nvr.exe' : 'nvr');
const PORT = +(process.env.GAZE_PORT || 18198);
const BASE = `http://127.0.0.1:${PORT}`;
const SHOTS = process.env.SHOTS || '';
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-rec-fit-'));
const problems = [];
const must = (ok, what) => { if (!ok) problems.push(what); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const CAMS = ['front', 'gate', 'shed', 'yard'];
fs.mkdirSync(path.join(dir, 'nvr-data'));
fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), '');
fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nlisten = "127.0.0.1:${PORT}"\nhttps_port = 0\n[storage]\nmin_free_gb = 0.0\n[hardware]\nauto = false\nencoder = "libx264"\nhwaccel = "none"\n`
  + CAMS.map((c) => `\n[[cameras]]\nid = "${c}"\nname = "${c}"\nurl = "rtsp://127.0.0.1:1/${c}"\nrecord_mode = "off"\n`).join(''));
const film = path.join(dir, 'film.mp4');
execFileSync('ffmpeg', ['-v', 'error', '-y', '-f', 'lavfi', '-i', 'testsrc2=size=320x180:rate=1:duration=600', '-c:v', 'libx264', '-preset', 'ultrafast', '-g', '4', '-pix_fmt', 'yuv420p', '-movflags', '+faststart', film]);
const now = Math.floor(Date.now() / 1000) * 1000, stamp = (t) => new Date(t).toISOString().replace('T', '_').replace(/:/g, '-').slice(0, 19) + 'Z';
for (const c of CAMS) {
  const at = path.join(dir, 'recordings', c);
  fs.mkdirSync(at, { recursive: true });
  for (let i = 1; i < 12; i++) { const f = path.join(at, `${c}_${stamp(now - i * 600000)}.mp4`); fs.copyFileSync(film, f); fs.utimesSync(f, new Date(now - (i - 1) * 600000), new Date(now - (i - 1) * 600000)); }
}

const gaze = spawn(BIN, ['--dir', dir], { stdio: 'ignore' });
// (On Windows the ffmpeg programs GAZE started are ended with it. Only while it runs: a finished program's number can be given to another.)
const stop = () => { try { if (gaze.exitCode === null && gaze.signalCode === null) { if (process.platform === 'win32') execFileSync('taskkill', ['/pid', String(gaze.pid), '/t', '/f'], { stdio: 'ignore' }); else gaze.kill(); } } catch { /* already gone */ } };
process.on('exit', stop);

const look = () => {
  const c = document.querySelector('#rec-timeline .controls'), R = (e) => e.getBoundingClientRect(), kids = [...c.children].filter((x) => x.offsetWidth);
  const mid = kids.map((x) => (R(x).top + R(x).bottom) / 2), v = [...document.querySelectorAll('#tl-videos .surface')].filter((x) => x.offsetWidth), box = R($('tl-videos'));
  const bar = $('hw-bar'), end = bar && bar.offsetHeight ? R(bar).top : innerHeight;
  return {
    line: Math.max(...mid) - Math.min(...mid) < 6, out: Math.round(Math.max(...kids.map((x) => R(x).right)) - R(c).right), small: Math.round(Math.min(...[...c.querySelectorAll('button')].filter((x) => x.offsetWidth).map((x) => R(x).height))),
    scroll: document.documentElement.scrollHeight - innerHeight, below: Math.round(end - R($('rec-timeline')).bottom),
    cut: v.some((x) => R(x).bottom > box.bottom + 1 || R(x).right > box.right + 1), one: Math.round(R(v[0]).width), n: v.length, W: box.width, H: box.height,
  };
};
// (The readings change every second, and in a narrow window their bar gets a second line now and then: measured again
// when it was caught in between.)
const settled = async (page) => { let r; for (let i = 0; i < 5; i++) { r = await page.evaluate(look); if (r.line && r.out <= 0 && r.scroll <= 0 && Math.abs(r.below) <= 14) break; await sleep(150); } return r; };
// The widest `n` pictures (16:9) can be in W × H.
const best = (n, W, H) => Math.max(...Array.from({ length: n }, (_, i) => { const c = i + 1, r = Math.ceil(n / c); return Math.min((W - 8 * (c - 1)) / c, ((H - 8 * (r - 1)) / r) * 16 / 9); }));

(async () => {
  let browser = null;
  try {
    for (let i = 0; ; i++) { try { if ((await fetch(`${BASE}/api/auth/state`)).ok) break; } catch { /* not yet */ } if (i > 120) throw new Error('GAZE did not start'); await sleep(500); }
    browser = await chromium.launch();
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    await ctx.request.post(`${BASE}/api/auth/setup`, { data: { username: 'admin', password: 'fit-test-password-1' } });
    const page = await ctx.newPage();
    page.setDefaultTimeout(15000);
    page.on('pageerror', (e) => problems.push('page error: ' + e.message));
    await page.goto(`${BASE}/#recordings`);
    await page.waitForSelector('#tl-videos .surface');
    await sleep(1000);
    const ways = [
      ['along the bottom', async () => {}],
      ['at the side', () => page.evaluate(() => $('tl-orient').click())],
      ['with a clip', async () => { await page.evaluate(() => { $('tl-orient').click(); tl.inT = tl.T - 600000; tl.outT = tl.T; drawTimeline(); }); }],
      ['one camera, day', async () => { await page.evaluate(() => { $('tl-clear').click(); applyTheme('light'); return tlOnlyCamera('front'); }); await sleep(600); }],
    ];
    for (const [way, go] of ways) {
      await go();
      for (const [width, height] of [[1920, 940], [1366, 640], [1024, 700], [3840, 2000], [800, 900]]) {
        await page.setViewportSize({ width, height });
        await sleep(350);
        const r = await settled(page), at = `${way}, ${width} × ${height}: `;
        must(r.line && r.out <= 0, `${at}the controls are not in one line, all in sight: ${JSON.stringify(r)}`);
        must(r.small >= 18, `${at}the controls are too small to use (${r.small} px)`);
        must(r.scroll <= 0 && Math.abs(r.below) <= 14, `${at}the page is not as tall as the window: ${JSON.stringify(r)}`);
        must(!r.cut && r.one >= best(r.n, r.W, r.H) * 0.97 - 1, `${at}the cameras don't use their room: ${JSON.stringify(r)}`);
        if (SHOTS && width < 2000) await page.screenshot({ path: path.join(SHOTS, `rec-fit-${ways.findIndex((w) => w[0] === way)}-${width}.png`) });
      }
    }
    // Something above or below the page gets taller, then goes, without the window changing (a notice, the readings bar).
    await page.setViewportSize({ width: 1366, height: 800 });
    for (const [what, find] of [['the top bar', "document.querySelector('header')"], ['the readings bar', "$('hw-bar')"], ["Recordings' bar", "$('f-tlx').parentElement"]]) {
      for (const pad of ['60px', '']) {
        const did = await page.evaluate(([f, p]) => { const e = eval(f); if (!e || !e.offsetHeight) return false; e.style.paddingBottom = p; return true; }, [find, pad]);
        await sleep(350);
        const r = await settled(page);
        must(did && r.scroll <= 0 && Math.abs(r.below) <= 14, `${what} ${pad ? 'taller' : 'as before'}: the page is not as tall as the window: ${did} ${JSON.stringify(r)}`);
      }
    }
  } catch (e) {
    problems.push(e.message);
  }
  if (browser) await browser.close();
  stop(); await sleep(500);
  try { fs.rmSync(dir, { recursive: true, force: true }); } catch { /* still closing */ }
  console.log(problems.length ? 'FAIL\n- ' + problems.join('\n- ') : 'ok: Recordings fits every window');
  process.exit(problems.length ? 1 : 0);
})();
