// The backup of the setup (Settings → Backup), from the page and back: the file is locked with the password of the account
// that made it.
//
// - Nothing in the file can be read, and no unlocked copy is left in GAZE's folder.
// - Importing asks for the account's password, and for the file's too when that is another one; a wrong one imports nothing.
// - A file cut short is refused, and changes nothing.
// - The settings file of an older GAZE, which has no lock, is still imported.
//
//   cargo build && node tools/e2e/setup-file.js          # about 10 s
const { LOGIN, SHOTS, cam, must, test, until } = require('./common');
const fs = require('fs'), path = require('path');
const NEW = 'page-test-password-2', SECRET = 'camera-secret-77';

test('setup file', { toml: cam('front', 'record_mode = "off"\n', { name: 'Front door', url: `rtsp://me:${SECRET}@127.0.0.1:1/front` }) + cam('yard') }, async ({ dir, base, ctx, page }) => {
  const cameras = async () => (await (await ctx.request.get(`${base}/api/status`)).json()).cameras.map((c) => c.id).sort().join();
  const send = (url, data) => page.evaluate(([u, json]) => api(u, { method: 'POST', json }), [url, data]);
  await page.goto(`${base}/#settings/backup`);
  await page.waitForSelector('#bk-export');
  await page.check('#bk-pw');
  // (Not with a wrong password.)
  await page.fill('#bk-pass', 'not my password');
  await page.click('#bk-export');
  await page.waitForSelector('text=/password isn.t right/');
  await page.fill('#bk-pass', LOGIN.password);
  const [got] = await Promise.all([page.waitForEvent('download'), page.click('#bk-export')]);
  must(/^gaze-backup-.*\.gaze$/.test(got.suggestedFilename()), `the file is called ${got.suggestedFilename()}`);
  const file = path.join(dir, 'made.gaze'); await got.saveAs(file);
  const bytes = fs.readFileSync(file);
  must(bytes.length > 500 && bytes.subarray(0, 14).toString() === 'GAZE-LOCKED-1\n', `not a locked file: ${bytes.length} bytes`);
  for (const word of ['PK', SECRET, 'settings.toml', 'Front door', 'admin']) must(word === 'PK' ? bytes.subarray(0, 2).toString() !== word : !bytes.includes(word), `"${word}" can be read in the file`);
  const left = () => fs.readdirSync(path.join(dir, 'nvr-data', 'tmp')).filter((f) => /^(backup|import)-/.test(f));
  await until('the file is still in GAZE\'s folder', 5000, () => !left().length);

  // Imports the file, giving these passwords as they are asked for. What the page says then.
  const imported = async (f, passwords, shot) => {
    await page.evaluate(() => { $('bk-result').innerHTML = ''; });
    await page.setInputFiles('#bk-file', f);
    await page.click('#bk-import');
    await page.locator('dialog[open] button.primary, dialog[open] button.danger').last().click();
    const asked = [];
    for (const p of passwords) {
      const text = page.locator('dialog[open] .ask-text');
      await until('no password asked for', 8000, async () => await text.count() === 1 && await text.innerText() !== asked.at(-1));
      asked.push(await text.innerText());
      if (SHOTS && shot && p === passwords.at(-1)) for (const theme of ['light', 'dark']) {
        await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, theme);
        await page.screenshot({ path: path.join(SHOTS, `setup-file-${theme}.png`) });
      }
      if (p === null) { await page.keyboard.press('Escape'); return { asked, says: '' }; }
      await page.fill('dialog[open] .ask-in', p); await page.keyboard.press('Enter');
    }
    await page.waitForFunction(() => $('bk-result').textContent, null, { timeout: 15000 });
    return { asked, says: await page.locator('#bk-result').innerText() };
  };
  const remove = async () => { const r = await ctx.request.delete(`${base}/api/cameras/yard`); must(r.ok() && await cameras() === 'front', `the camera isn't gone: ${r.status()} ${await cameras()}`); };

  // The same password: asked for once.
  await remove();
  let r = await imported(file, [LOGIN.password]);
  must(/Imported 2 camera/.test(r.says) && await cameras() === 'front,yard', `not imported: ${r.says} (${await cameras()})`);

  // Another password now: the file keeps the one it was made with.
  await send('api/auth/password', { current: LOGIN.password, new: NEW });
  await remove();
  r = await imported(file, [NEW, 'a wrong one', null], true);
  must(/locked with another password/.test(r.asked[1]) && /doesn.t open/.test(r.asked[2]) && await cameras() === 'front', `not asked again: ${JSON.stringify(r.asked)}`);
  r = await imported(file, [NEW, LOGIN.password]);
  must(/Imported 2 camera/.test(r.says) && await cameras() === 'front,yard', `not imported with the file's password: ${r.says}`);
  must(fs.readFileSync(path.join(dir, 'nvr.toml'), 'utf8').includes('Front door'), 'the settings are not back');

  // Cut short.
  await remove();
  const cut = path.join(dir, 'cut.gaze'); fs.writeFileSync(cut, bytes.subarray(0, bytes.length - 40));
  r = await imported(cut, [NEW, LOGIN.password]);
  must(/damaged or incomplete/.test(r.says) && await cameras() === 'front', `a file cut short: ${r.says} (${await cameras()})`);
  // By itself (no page): the file's password missing.
  const b64 = (t) => Buffer.from(t).toString('base64');
  const bare = await ctx.request.post(`${base}/api/config/import`, { data: bytes, headers: { 'Content-Type': 'application/octet-stream', 'X-Gaze-Password': b64(NEW) } });
  must(!bare.ok() && /isn't the password/.test(await bare.text()) && await cameras() === 'front', `imported without its password: ${bare.status()} ${await bare.text()}`);

  // From an older GAZE: no lock.
  const old = path.join(dir, 'old.toml'); fs.writeFileSync(old, cam('front') + cam('old-one'));
  r = await imported(old, [NEW]);
  must(/Imported 2 camera/.test(r.says) && await cameras() === 'front,old-one', `an older file: ${r.says} (${await cameras()})`);
  must(!left().length, `left in GAZE's folder: ${left()}`);
  must(!fs.readFileSync(path.join(dir, 'nvr-data', 'nvr.log'), 'utf8').includes(LOGIN.password), 'a password is in the log');
});
