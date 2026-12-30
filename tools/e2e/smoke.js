// Every page and every Settings section opens, in the day and the night theme: fails on a script error, a console error,
// a failed request (other than the ones listed as expected) or a page that shows nothing. Then the date picker, the
// daily summaries, and the first start without the video software.
//
//   cargo build && node tools/e2e/smoke.js          # about a minute
const { SHOTS, cam, fail, sections, sleep, test } = require('./common');
const path = require('path');
const PAGES = ['live', 'alerts', 'recordings', 'summaries', 'stats', 'storage', 'heat', 'plan', 'evidence', 'system', 'settings'];
// Requests that legitimately fail on an empty install (no cameras, no internet).
const EXPECTED = [/\/live\/[^/]+\/(frame\.jpg|stream\.mjpeg)/, /\/snapshot\// /* the test cameras can't be reached */, /\/api\/plan\/image/, /\/api\/watchdog/, /favicon/, /\/api\/update/, /\/api\/smart/, /\/overview\.jpg/ /* no cameras: no overview picture */];

// (Two cameras that can't be reached: enough for the pages to show their players. A page with no cameras hides layout bugs
// that only appear beside them.)
const toml = cam('front', '', { name: 'Front Door' }) + cam('garage', '', { name: 'Garage' });
test('smoke', { toml }, async ({ base, page }) => {
  let where = 'the first page';
  page.on('pageerror', (e) => fail(`${where}: script error: ${e.message}`));
  page.on('console', (m) => { if (m.type() === 'error' && !/Failed to load resource/.test(m.text())) fail(`${where}: console: ${m.text()}`); });
  page.on('response', (res) => {
    if (res.status() >= 400 && !EXPECTED.some((x) => x.test(res.url()))) fail(`${where}: ${res.status()} ${res.url().replace(base, '')}`);
  });

  const targets = [...PAGES.map((p) => `#${p}`), ...sections().map((s) => `#settings/${s}`)];
  let visited = 0;
  for (const theme of ['dark', 'light']) {
    await page.emulateMedia({ colorScheme: theme });
    for (const t of targets) {
      where = `${theme} ${t}`;
      await page.goto(`${base}/${t}`);
      await sleep(700);
      // (The first page on a busy computer can take a few seconds to start.)
      let text = '';
      for (let i = 0; i < 40 && !text; i++) { if (i) await sleep(250); text = (await page.locator('main').innerText().catch(() => '')).trim(); }
      if (!text) fail(`${where}: the page is empty`);
      if (SHOTS) await page.screenshot({ path: path.join(SHOTS, `${theme}-${t.replace(/[#/]/g, '_')}.png`) });
      visited++;
    }
  }
  // The Recordings date picker must open above everything beside and below it
  // (it was once drawn under the players, with its right half hidden).
  for (const theme of ['dark', 'light']) {
    await page.emulateMedia({ colorScheme: theme });
    where = `${theme} recordings date picker`;
    await page.goto(`${base}/?picker=${theme}#recordings`);
    await sleep(1200);
    await page.locator('#f-date-btn').click();
    await sleep(300);
    const covered = await page.evaluate(() => {
      const pop = document.getElementById('f-date-pop');
      if (!pop || pop.hidden) return 'the date picker did not open';
      const r = pop.getBoundingClientRect();
      // Points across the picker, including its far right and bottom edges.
      for (const [fx, fy] of [[0.1, 0.1], [0.5, 0.1], [0.95, 0.1], [0.95, 0.5], [0.5, 0.95], [0.95, 0.95]]) {
        const hit = document.elementFromPoint(r.left + r.width * fx, r.top + r.height * fy);
        if (!hit || !pop.contains(hit)) return `something covers the date picker at ${Math.round(fx * 100)}% across, ${Math.round(fy * 100)}% down: ${hit && (hit.tagName + '.' + hit.className)}`;
      }
      return '';
    });
    if (covered) fail(`${where}: ${covered}`);
    visited++;
  }
  // The Summaries tab shows its section, and its dialog opens.
  for (const theme of ['dark', 'light']) {
    await page.emulateMedia({ colorScheme: theme });
    where = `${theme} daily summaries`;
    await page.goto(`${base}/?syn=${theme}#summaries`);
    await sleep(1500);
    const sec = (await page.locator('#rec-sums').innerText().catch(() => '')).trim();
    if (!/Daily summaries/.test(sec)) fail(`${where}: the section is missing: ${sec.slice(0, 100)}`);
    await page.locator('#sum-new').click();
    await page.waitForSelector('dialog.syn-dlg[open]', { timeout: 5000 }).catch(() => fail(`${where}: the dialog did not open`));
    await sleep(600);
    const txt = await page.locator('dialog.syn-dlg').innerText().catch(() => '');
    if (!/Nothing made yet/.test(txt) || !/All cameras/.test(txt)) fail(`${where}: unexpected dialog text: ${txt.slice(0, 120)}`);
    visited++;
  }
  // The first start, when the video software can't be downloaded: what to do is said in the notice, and stays as it is
  // (its button, its opened explanation) while the status comes in.
  for (const theme of ['dark', 'light']) {
    await page.emulateMedia({ colorScheme: theme });
    where = `${theme} no ffmpeg`;
    await page.goto(`${base}/?ff=${theme}#live`);
    await page.waitForFunction(() => typeof status === 'object' && status && status.cameras);
    const says = () => page.evaluate(() => refreshStatus({ ...structuredClone(status), ffmpeg_missing: true, ffmpeg_trouble: { why: 'no <b>internet</b>', folder: 'C:\\GAZE\\ffmpeg' } }));
    await says();
    await page.locator('#g-banner summary').click({ timeout: 5000 }).catch(() => fail(`${where}: no way to do it by hand`));
    await says();
    const txt = await page.locator('#g-banner').innerText();
    if (!/Try again now/.test(txt) || !/ffprobe\.exe/.test(txt) || !txt.includes('C:\\GAZE\\ffmpeg') || !txt.includes('no <b>internet</b>')) fail(`${where}: it says: ${txt.slice(0, 300)}`);
    if (SHOTS) await page.screenshot({ path: path.join(SHOTS, `${theme}-no-ffmpeg.png`) });
    visited++;
  }
  console.log(`${visited} page views (${targets.length} pages x 2 themes)`);
});
