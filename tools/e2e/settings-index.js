// Builds the list the Settings search uses (static/settings-index.json) from the pages themselves: opens every Settings
// section and every part of the camera window, and writes down each setting's name (labels, ticks, headings) with the
// words that help find it — its ⓘ help, its hint and its choices — so "YouTube" finds "Stream live".
//
//   cargo build
//   node tools/e2e/settings-index.js           # writes static/settings-index.json
//   node tools/e2e/settings-index.js --check   # fails when the pages and the list differ (CI)
//
// Settings the test install can't show (only once something is set up, such as the watchdog) are listed in EXTRA below;
// keep them up to date by hand.
const { ROOT, cam, fail, must, sections, sleep, test } = require('./common');
const fs = require('fs'), path = require('path');
const OUT = path.join(ROOT, 'static', 'settings-index.json'), CHECK = process.argv.includes('--check');

// [section, name, camera window part, words that also find it]. Section
// "menu" is the 👤 menu at the top right (choices kept on each device).
const EXTRA = [
  ['modes', 'When a person is seen (spoken warning or siren)', '', 'siren spoken warning voice speaker deter scare automatic answer intruder'],
  ['menu', 'Colours on this device', '', 'theme dark light day night colors'],
  ['menu', 'Change password', '', 'password account'],
  ['menu', 'Two-step sign-in', '', '2fa two factor authenticator code totp'],
  ['menu', 'API tokens', '', 'token api home assistant other gaze servers'],
  // Only once the watchdog is installed.
  ['watchdog', 'Nothing is recorded', '', 'watchdog recording restart'],
  ['watchdog', 'When GAZE was restarted', '', 'watchdog history restarts log'],
  ['watchdog', 'Restart after', '', 'watchdog crash hang stall restart answer'],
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

const toml = cam('front', '', { name: 'Front Door' }) + cam('garage', '', { name: 'Garage' });
test('settings index', { toml }, async ({ base, page }) => {
  await page.goto(`${base}/#live`);
  await sleep(2500);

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
      if (seen.has(el) || el.closest('.cl-list, #z-list, #y-remotes, .so-list, dialog.ask-dlg') || choice(el)) continue;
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
  // The list as it is: what of it is not on the pages any more is looked for a little longer (some come late).
  const key = (e) => `${e[0]}|${e[2]}|${e[1].toLowerCase()}`;
  const old = JSON.parse(fs.readFileSync(OUT, 'utf8')), extra = new Set(EXTRA.map(key));
  async function add(sec, tab, root) {
    const known = old.map(key).filter((k) => k.startsWith(`${sec}|${tab}|`) && !extra.has(k));
    let got = [];
    for (let i = 0; i < 12; i++) {
      await sleep(500);
      // (Folded parts too.)
      await page.evaluate(() => document.querySelectorAll('#settings-body details').forEach((d) => { d.open = true; }));
      const before = got.length;
      got = (await harvest(root)).map(([n, w]) => [sec, n, tab, w]);
      const there = new Set(got.map(key));
      if (i && got.length === before && known.every((k) => there.has(k))) break;
    }
    entries.push(...got);
  }
  for (const s of sections()) {
    await page.goto(`${base}/#settings/${s}`);
    await add(s, '', '#settings-body');
  }
  // The camera window, part by part.
  await page.goto(`${base}/#settings/cameras`);
  await page.waitForSelector('#scan-cams');
  await page.evaluate(() => openCameraDialog('front'));
  await page.waitForSelector('#q-brand option:nth-child(20)', { state: 'attached' });
  const parts = await page.$$eval('#f-cam div[data-tab]', (a) => a.map((x) => x.dataset.tab).filter((t) => t !== 'log'));
  for (const t of parts) {
    await page.evaluate((t) => { const b = document.querySelector(`#c-tabs button[data-t="${camTabOf(t)}"]`); if (b) b.click(); }, t);
    await add('camera', t, `#f-cam div[data-tab="${t}"]`);
  }
  // (The 👤 menu is always there: its entries can be looked up.)
  const menu = await page.$$eval('#um-pop label, #um-pop button', (l) => l.map((x) => x.textContent.replace(/^[^\p{L}]+/u, '').trim().toLowerCase()));
  for (const e of EXTRA) if (e[0] === 'menu') must(menu.some((x) => x.startsWith(e[1].toLowerCase())), `"${e[1]}" is not in the 👤 menu: take it out of EXTRA`);

  // One entry per name and place; EXTRA added where the pages didn't show it.
  const out = new Map();
  for (const e of [...entries, ...EXTRA]) if (!out.has(key(e))) out.set(key(e), e);
  const list = [...out.values()];
  if (CHECK) {
    const have = new Set(old.map(key));
    const say = (list, what) => { for (const e of list) fail(`${e[0]}${e[2] ? ' › ' + e[2] : ''}: "${e[1]}" ${what}: run node tools/e2e/settings-index.js`); };
    say(list.filter((e) => !have.has(key(e))), 'is on the pages but not in static/settings-index.json');
    say(old.filter((e) => !out.has(key(e))), 'is in static/settings-index.json but not on the pages');
  } else {
    fs.writeFileSync(OUT, '[\n' + list.map((e) => JSON.stringify(e)).join(',\n') + '\n]\n');
  }
  console.log(`${list.length} settings ${CHECK ? 'looked up' : 'written to static/settings-index.json'}`);
});
