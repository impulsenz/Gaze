// Builds the Settings search list (static/settings-index.json) from the pages
// themselves: starts GAZE in a scratch folder, opens every Settings section
// and every part of the camera window, and writes down each setting's name
// (labels, ticks, headings) with the words that help find it — its ⓘ help,
// its hint and its choices — so "YouTube" finds "Stream live".
//
//   cargo build
//   node tools/e2e/settings-index.js           # writes static/settings-index.json
//   node tools/e2e/settings-index.js --check   # fails if a setting on the pages is missing from it (CI)
//
// Settings the test install can't show (only once something is set up, such
// as the watchdog) are listed in EXTRA below; keep them up to date by hand.
// Options (environment): GAZE_BIN, GAZE_PORT (default 18183).
const { chromium } = require('playwright');
const { spawn, execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');

const ROOT = path.join(__dirname, '..', '..');
const OUT = path.join(ROOT, 'static', 'settings-index.json');
const BIN = process.env.GAZE_BIN || path.join(ROOT, 'target', 'debug', process.platform === 'win32' ? 'nvr.exe' : 'nvr');
const PORT = process.env.GAZE_PORT || '18183';
const BASE = `http://127.0.0.1:${PORT}`;
const CHECK = process.argv.includes('--check');
const sections = () => {
  const js = fs.readFileSync(path.join(ROOT, 'static', 'app.js'), 'utf8');
  return js.match(/const SECTIONS = \[([^\]]*)\]/)[1].split(',').map((s) => s.trim().replace(/['"]/g, '')).filter(Boolean);
};

// [section, name, camera window part, words that also find it]. Section
// "menu" is the 👤 menu at the top right (choices kept on each device).
const EXTRA = [
  ['modes', 'When a person is seen (spoken warning or siren)', '', 'siren spoken warning voice speaker deter scare automatic answer intruder'],
  ['menu', 'Data saver on this device', '', 'phone mobile data smaller pictures bandwidth'],
  ['menu', 'Live view on this device', '', 'smooth video pictures mjpeg mse browser'],
  ['menu', 'Colours on this device', '', 'theme dark light day night colors'],
  ['menu', 'Change password', '', 'password account'],
  ['menu', 'Two-step sign-in', '', '2fa two factor authenticator code totp'],
  ['menu', 'API tokens', '', 'token api home assistant other gaze servers'],
  // Only once the watchdog is installed.
  ['watchdog', 'Restart GAZE if it crashes or stalls', '', 'watchdog crash hang restart'],
  ['watchdog', 'Start with Windows', '', 'watchdog startup boot service'],
  ['watchdog', 'Checks every', '', 'watchdog interval'],
  ['watchdog', 'Wait before opening GAZE', '', 'watchdog delay'],
  ['watchdog', 'Leave GAZE closed when I quit it myself', '', 'watchdog quit'],
  ['watchdog', 'Too many restarts', '', 'watchdog cooldown'],
  ['watchdog', 'Watchdog updates', '', 'watchdog update version'],
  // Only on a row once one is added.
  ['servers', 'Trust its own certificate', '', 'https certificate self-signed warning'],
  ['smarthome', 'Include the alert picture', '', 'webhook picture image snapshot'],
  // The camera's own settings over ONVIF: only shown when the camera answers.
  ['camera', 'ONVIF camera settings', 'device', 'onvif camera own settings'],
  ['camera', 'Camera IP address and network (ONVIF)', 'device', 'dhcp static address network gateway dns'],
  ['camera', 'Camera date & time / time zone', 'device', 'clock time zone ntp'],
  ['camera', 'Camera video streams: resolution, frame rate, bitrate', 'device', 'resolution fps bitrate h264 h265 codec quality'],
  ['camera', 'Camera picture: brightness, contrast, day / night', 'device', 'brightness contrast saturation sharpness infrared day night ir'],
  ['camera', 'Backlight compensation', 'device', 'blc backlight'],
  ['camera', 'Wide dynamic range (WDR)', 'device', 'wdr dynamic range'],
  ['camera', 'White balance', 'device', 'white balance colour color'],
  ['camera', "Open the camera's web page", 'device', 'web page browser camera settings'],
];
// Names on the pages that aren't settings (the test cameras, list headings).
const SKIP = /^(front door|garage|admin|i|×|✕|…|\d+)$/i;
const STOP = new Set('the and for with this that from you your are can its not but when what which into than then them they there their these those have has was were will would each also only more most other some such very just one two all any how out off own about after before over under between while where who why yes use used uses using it’s it\'s don’t doesn’t isn’t gaze'.split(' '));

(async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-index-'));
  // Not offered the watchdog (as if its "Don't ask me again" was ticked): its box would cover the page.
  fs.mkdirSync(path.join(dir, 'nvr-data'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), '');
  const cam = (id, name) => `\n[[cameras]]\nid = "${id}"\nname = "${name}"\nurl = "rtsp://127.0.0.1:1/${id}"\n`;
  fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nlisten = "127.0.0.1:${PORT}"\nhttps_port = 0\n` + cam('front', 'Front Door') + cam('garage', 'Garage'));
  const server = spawn(BIN, ['--dir', dir], { stdio: 'ignore' });
  // (On Windows the ffmpeg programs GAZE started are ended with it: left running, they keep its folder in use.
  // Only while it runs: a finished program's number can be given to another.)
  const stop = () => { try { if (server.exitCode === null && server.signalCode === null) { if (process.platform === 'win32') execFileSync('taskkill', ['/pid', String(server.pid), '/t', '/f'], { stdio: 'ignore' }); else server.kill(); } } catch {} try { fs.rmSync(dir, { recursive: true, force: true }); } catch {} };
  process.on('exit', stop);
  for (let i = 0; i < 60; i++) {
    try { if ((await fetch(`${BASE}/api/auth/state`)).ok) break; } catch {}
    await new Promise((r) => setTimeout(r, 500));
    if (i === 59) { console.error('GAZE did not start'); process.exit(2); }
  }
  const browser = await chromium.launch();
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  await ctx.request.post(`${BASE}/api/auth/setup`, { data: { username: 'admin', password: 'index-test-password-1' } });
  const page = await ctx.newPage();
  await page.goto(`${BASE}/#live`);
  await page.waitForTimeout(2500);

  // In the page: every setting under `root` → [name, words].
  const harvest = (root) => page.evaluate(({ sel, skip, stop }) => {
    const skipRe = new RegExp(skip.slice(1, skip.lastIndexOf('/')), 'i');
    const stopSet = new Set(stop);
    const text = (el) => {
      const c = el.cloneNode(true);
      c.querySelectorAll('select, input, textarea, button, .info, .hint, option, svg, canvas, img, .badge').forEach((x) => x.remove());
      return c.textContent.replace(/\s+/g, ' ').trim();
    };
    const out = [];
    const seen = new Set();
    // One choice among others (a kind of object, a weekday, a mode, a
    // radio card): not a setting of its own; its words go to the setting.
    const tick = (l) => l.matches('label') && l.querySelector(':scope > input[type=checkbox], :scope > input[type=radio]');
    const choice = (el) => {
      const i = tick(el); if (!i) return false;
      if (i.type === 'radio') return true;
      const n = [...el.parentElement.children].filter(tick).length;
      return n >= 2 && text(el).split(/\s+/).length <= 3;
    };
    for (const el of document.querySelector(sel).querySelectorAll('label, h2, h3, .check')) {
      if (seen.has(el) || el.closest('.cl-list, #z-list, .ov-list, #y-remotes, .so-list, dialog.ask-dlg') || choice(el)) continue;
      seen.add(el);
      let name = text(el).replace(/[:：]$/, '').replace(/(\s*:\s*[\d.,]+|[\d.,]+\s*[°%])$/, '');
      const bits = [...el.querySelectorAll('.info')].map((i) => i.dataset.tip || '');
      // "Email — email isn't set up": the name is before the dash.
      const dash = name.indexOf(' — ');
      if (dash > 1) { bits.push(name.slice(dash + 3)); name = name.slice(0, dash); }
      if (!name || name.length < 2 || skipRe.test(name)) continue;
      if (name.length > 90) name = name.slice(0, 90).replace(/\s+\S*$/, '') + '…';
      // Where its control and hint are: the cell beside a label in a form
      // grid, else the box it's in.
      const cell = el.parentElement && el.parentElement.classList.contains('form') ? el.nextElementSibling : el.parentElement;
      const ctrl = el.htmlFor ? document.getElementById(el.htmlFor) : null;
      for (const box of [cell, ctrl && ctrl.parentElement].filter(Boolean)) {
        if (/^H[23]$/.test(el.tagName)) break;
        box.querySelectorAll(':scope > .hint, :scope > div > .hint').forEach((h) => bits.push(h.textContent));
        box.querySelectorAll('option').forEach((o) => bits.push(o.textContent));
        box.querySelectorAll('label').forEach((l) => { if (choice(l)) bits.push(l.textContent); });
        box.querySelectorAll('input[placeholder], textarea[placeholder]').forEach((i) => bits.push(i.placeholder));
      }
      el.querySelectorAll('option').forEach((o) => bits.push(o.textContent));
      const own = new Set(name.toLowerCase().split(/[^\p{L}\p{N}]+/u));
      const words = [...new Set(bits.join(' ').toLowerCase().split(/[^\p{L}\p{N}]+/u))]
        .filter((w) => w.length >= 3 && !stopSet.has(w) && !own.has(w) && !/^\d+$/.test(w)).slice(0, 60);
      out.push([name, words.join(' ')]);
    }
    return out;
  }, { sel: root, skip: SKIP.toString(), stop: [...STOP] });

  const entries = [];
  const add = (sec, tab, list) => { for (const [n, w] of list) entries.push([sec, n, tab, w]); };
  for (const s of sections()) {
    await page.goto(`${BASE}/#settings/${s}`);
    await page.waitForTimeout(2000);
    // Folded parts too.
    await page.evaluate(() => document.querySelectorAll('#settings-body details').forEach((d) => { d.open = true; }));
    add(s, '', await harvest('#settings-body'));
  }
  // The camera window, part by part.
  await page.goto(`${BASE}/#settings/cameras`);
  await page.waitForTimeout(1500);
  await page.evaluate(() => openCameraDialog('front'));
  await page.waitForTimeout(1500);
  const parts = await page.$$eval('#f-cam div[data-tab]', (a) => a.map((x) => x.dataset.tab).filter((t) => t !== 'log'));
  for (const t of parts) {
    await page.evaluate((t) => { const b = document.querySelector(`#c-tabs button[data-t="${camTabOf(t)}"]`); if (b) b.click(); }, t);
    await page.waitForTimeout(t === 'device' ? 2500 : 400);
    add('camera', t, await harvest(`#f-cam div[data-tab="${t}"]`));
  }
  await browser.close();

  // One entry per name and place; EXTRA added where the pages didn't show it.
  const key = (e) => `${e[0]}|${e[2]}|${e[1].toLowerCase()}`;
  const out = new Map();
  for (const e of [...entries, ...EXTRA]) if (!out.has(key(e))) out.set(key(e), e);
  const list = [...out.values()];
  const json = '[\n' + list.map((e) => JSON.stringify(e)).join(',\n') + '\n]\n';
  if (CHECK) {
    const have = new Set(JSON.parse(fs.readFileSync(OUT, 'utf8')).map(key));
    const missing = list.filter((e) => !have.has(key(e)));
    if (missing.length) {
      console.error(`${missing.length} setting(s) on the pages are not in static/settings-index.json — run node tools/e2e/settings-index.js:`);
      for (const e of missing.slice(0, 40)) console.error(`  ${e[0]}${e[2] ? ' › ' + e[2] : ''}: ${e[1]}`);
      process.exit(1);
    }
    console.log(`settings-index.json is up to date (${list.length} settings)`);
  } else {
    fs.writeFileSync(OUT, json);
    console.log(`wrote ${list.length} settings to static/settings-index.json`);
  }
  process.exit(0);
})();
