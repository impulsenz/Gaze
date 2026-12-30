// What GAZE's pages share, and what only opening them doesn't show:
//
// - a window the page makes is gone from it after Esc (left behind, hidden, it would be found by its ids in place of the
//   next one: a window opened again had buttons that did nothing), and closing it before what it looks up has come does no
//   harm;
// - a settings page whose look-up fails says so, and "Try again" shows it (drawn as if there was nothing, saving it would
//   lose what there is);
// - the timelines' hours are those of this computer's clock: in any time zone, and on the days it is changed.
//
//   cargo build && node tools/e2e/shared-parts.js          # about 25 s
const { LOGIN, cam, fail, problems, must, sleep, test, until } = require('./common');

// The window's name, the page it is opened from, and what opens it.
const WINDOWS = [
  ['a question', 'live', () => { askOk('Delete this?'); }],
  ['layouts', 'live', () => { openLayouts(); }],
  ['install the watchdog', 'live', () => { askInstallWatchdog(); }],
  ['API tokens', 'live', () => { $('um-tokens').onclick(); }],
  ['two-step sign-in', 'live', () => { twoStepDialog(); }],
  ['the notifier', 'live', () => { $('um-notifier').onclick(); }],
  ['add to a case', 'recordings', () => { addToCase([{ kind: 'clip', camera: 'front', from: new Date(Date.now() - 60000).toISOString(), to: new Date().toISOString() }], [{ label: 'x' }]); }],
  ['time-lapse video', 'recordings', () => { $('f-tlx').onclick(); }],
  ['daily summary', 'summaries', () => { openSummaries(); }],
  ['delete footage', 'storage', () => { storageDelete(); }],
  ['a GAZE server', 'settings/servers', () => { serverDialog(null); }],
  ['copy settings', 'settings/cameras', () => { copyToCameras('front'); }],
  ['uninstall', 'settings/overview', () => { uninstallDialog(); }],
];

// Settings pages, what they look up first, and what they show once they have it.
const LOOK_UPS = [['notify', '/api/states', '#settings-body table'], ['longlapse', '/api/longlapse', '#settings-body .card'], ['users', '/api/users', '#settings-body .card']];

// Where the clock is not whole hours from UTC, or changes; and the ends of the timelines looked at, by the clock there.
const ZONES = [
  ['Europe/London', ['2026-12-30T15:20', '2026-03-29T15:00', '2026-10-25T15:00', '2026-10-28T09:10']],
  ['Pacific/Auckland', ['2026-12-30T15:20', '2026-04-05T13:00', '2026-09-30T08:40']],
  ['Asia/Kolkata', ['2026-12-30T15:20']],
  ['America/St_Johns', ['2026-12-30T15:20', '2026-03-08T12:00', '2026-11-03T18:00']],
];
/** (In the page.) What is wrong with the timelines' marks up to each of `ends`, from an hour to a month long. */
const wrongTimes = (ends) => ends.flatMap((end) => [1, 6, 24, 72, 168, 720].flatMap((hours) => {
  const wrong = [], b = new Date(end).getTime(), a = b - hours * 3600000, { marks } = axisMarks(a, b, b - a, 12), named = marks.filter((m) => m.time);
  // (A month: each day, as many of them as there is room for.)
  if (named.length < 4 || named.length > (hours < 720 ? 13 : 31)) wrong.push(`${named.length} times`);
  for (const m of named) { const is = new Date(m.t).toTimeString().slice(0, 5); if (is !== m.time) wrong.push(`${m.time} stands at ${is}`); }
  if (hours >= 24 && named.some((m) => !m.time.endsWith(':00'))) wrong.push('times that are not whole hours');
  const days = marks.filter((m) => m.midnight).map((m) => m.t), d = new Date(a);
  for (d.setHours(24, 0, 0, 0); d.getTime() <= b; d.setDate(d.getDate() + 1)) if (!days.includes(d.getTime())) wrong.push(`no mark at midnight, ${d.toDateString()}`);
  return wrong.map((w) => `${hours} h to ${end}: ${w}`);
}));

test('shared parts', { toml: cam('front', undefined, { name: 'Front Door' }) + cam('garage', undefined, { name: 'Garage' }) }, async ({ base, browser, page }) => {
  await page.goto(`${base}/#live`);
  await page.waitForFunction(() => typeof status === 'object' && status && status.cameras);
  // (Every answer a little late: the windows are closed while they wait for theirs.)
  await page.route('**/api/**', async (r) => { await sleep(300); await r.continue().catch(() => {}); });
  for (const [name, hash, open] of WINDOWS) {
    await page.evaluate((h) => { location.hash = h; }, hash);
    await page.waitForFunction((p) => page === p && (p !== 'storage' || storageUI.data), hash.split('/')[0]);
    const windows = () => page.evaluate(() => [document.querySelectorAll('dialog').length, document.querySelectorAll('dialog[open]').length]);
    const [before] = await windows();
    await page.evaluate(`(${open})()`);
    if (!await until(`${name}: opened`, 5000, async () => (await windows())[1] === 1)) continue;
    await page.keyboard.press('Escape');
    if (!await until('', 2000, async () => (await windows()).join() === `${before},0`)) fail(`${name}: after Esc it is still in the page (${await windows()}, before: ${before})`);
  }
  await sleep(1000);
  await page.unroute('**/api/**');

  for (const [section, url, shows] of LOOK_UPS) {
    await page.route(`**${url}`, (r) => r.fulfill({ status: 500, json: { error: 'no answer today' } }));
    await page.evaluate((s) => { location.hash = `settings/${s}`; }, section);
    const says = () => page.evaluate(() => $('settings-body').innerText);
    await until(`${section}: says that it can't be shown`, 5000, async () => /can't be shown: .*no answer today/.test(await says()));
    await page.unroute(`**${url}`);
    await page.click('#settings-body button:has-text("Try again")');
    await until(`${section}: shown after "Try again"`, 5000, async () => !/can't be shown/.test(await says()) && await page.locator(shows).count() > 0);
  }
  // (It passes the failed look-up on, for the log.)
  for (let i = problems.length - 1; i >= 0; i--) if (/^script error: .*no answer today/.test(problems[i])) problems.splice(i, 1);

  for (const [zone, ends] of ZONES) {
    const there = await browser.newContext({ timezoneId: zone });
    must((await there.request.post(`${base}/api/auth/login`, { data: LOGIN })).ok(), `${zone}: not signed in`);
    const p = await there.newPage();
    await p.goto(`${base}/#live`);
    await p.waitForFunction(() => typeof status === 'object' && status && status.cameras);
    for (const what of await p.evaluate(wrongTimes, ends)) fail(`${zone}, ${what}`);
    await there.close();
  }
});
