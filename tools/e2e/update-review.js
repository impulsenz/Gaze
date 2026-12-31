// Before an update: what's new in every version since the one running, to scroll through; nothing is installed until
// Update now is pressed there. (The releases and the update are stand-ins: only Windows has updates.)
//
//   cargo build && node tools/e2e/update-review.js          # a few seconds
const { SHOTS, must, sleep, test, until } = require('./common');
const path = require('path');

test('update review', { toml: '' }, async ({ base, page }) => {
  const now = (await (await page.request.get(`${base}/api/update`)).json()).current;
  const lines = (n) => Array.from({ length: n }, (_, i) => `* **Change ${i + 1}.** Something that is better than it was before, said in a sentence or two.`).join('\n');
  let listed = true, installs = 0;
  const found = { current: now, latest: '99.0.2', notes: '* **Only from the check.**', available: true, state: 'idle', done: 0, total: 0, error: null };
  const release = (version, notes) => ({ version, tag: `v${version}`, published: '2027-01-05T10:00:00Z', current: version === now, ready: true, notes });
  await page.route('**/api/update/check', (r) => r.fulfill({ json: found }));
  await page.route('**/api/update/releases', (r) => (listed ? r.fulfill({ json: { current: now, releases: [release('99.0.3', '* Later'), release('99.0.2', lines(25)), release('99.0.1', '* **In between** <img src=x onerror=alert(1)>'), release(now, '* Mine'), release('0.0.1', '* The first')] } }) : r.fulfill({ status: 502, json: { error: 'no' } })));
  await page.route('**/api/update/install', (r) => { installs++; return r.fulfill({ json: { ok: true } }); });
  const box = page.locator('dialog.upd-dlg'), body = box.locator('.body');

  // From the bar: both versions since, not the later one or this one; it scrolls, and the buttons stay in view.
  await page.goto(`${base}/#live`);
  // (GAZE itself knows of no update, so its next status takes the bar away: pressed as soon as it is there.)
  const open = async () => {
    await page.locator('#upd-btn').click();
    await page.waitForFunction(() => { const b = document.querySelector('#ub-go'); if (!b || b.closest('[hidden]')) return false; b.click(); return true; });
    await box.waitFor();
  };
  await open();
  await until('what’s new', 5000, async () => /Change 25/.test(await body.innerText()));
  const text = await body.innerText();
  must(/GAZE 99\.0\.2[\s\S]*GAZE 99\.0\.1[\s\S]*In between/.test(text) && !/Later|Mine|The first/.test(text), `the versions shown: ${text.slice(0, 200)}`);
  must(!await body.locator('img').count(), 'a release’s text is put in as HTML');
  must(await body.evaluate((b) => b.scrollHeight > b.clientHeight + 50 && b.scrollTop === 0), 'it doesn’t scroll from the top');
  must(await box.locator('[data-k=yes]').isVisible(), 'the button is out of sight');
  if (SHOTS) for (const th of ['dark', 'light']) { await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, th); await sleep(400); await page.screenshot({ path: path.join(SHOTS, `update-${th}.png`) }); }
  await box.getByText('Not now').click();
  await sleep(500);
  must(installs === 0, 'Not now installed it');

  // GitHub doesn't give the list: what the check found; and Esc is a no.
  listed = false;
  await open();
  await until('the check’s text', 5000, async () => /Only from the check/.test(await body.innerText()));
  await page.keyboard.press('Escape');
  await sleep(500);
  must(installs === 0, 'Esc installed it');
  await open();
  await box.locator('[data-k=yes]').click();
  await until('installing', 5000, () => installs === 1);
});
