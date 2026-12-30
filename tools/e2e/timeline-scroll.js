// Moving back along the timeline without limit: the data loads days before the date filter as the window
// approaches its start, the window only ever moves back (it never snaps to a place it was before), and it stops
// where there is no more footage.
//
//   cargo build && node tools/e2e/timeline-scroll.js          # about 30 s, needs ffmpeg
const { SHOTS, cam, fail, ffmpeg, recording, sleep, test } = require('./common');
const path = require('path');
const HOUR = 3600000, oldest = Date.now() - 120 * HOUR;
function files(dir) {
  const film = path.join(dir, 'film.mp4');
  ffmpeg('-f', 'lavfi', '-i', 'testsrc2=size=160x90:rate=5', '-t', '2', '-pix_fmt', 'yuv420p', film);
  for (const t of [oldest, ...[60, 30, 2].map((h) => Date.now() - h * HOUR)]) recording(path.join(dir, 'recordings', 'front'), 'front', film, t, t + 600000);
}

test('timeline scroll', { toml: cam('front'), files, view: { width: 1500, height: 900 } }, async ({ base, page }) => {
  await page.goto(`${base}/#recordings/timeline`);
  await page.waitForSelector('#tl-videos .surface', { timeout: 20000 });
  await sleep(1500);
  // (The vertical timeline is the `tl-vertical2` setting: horizontal is the default since it was renamed.)
  await page.evaluate(() => { store.set('tl-vertical2', true); applyTlOrient(); });
  if (!(await page.$eval('#vtl', (e) => e.getBoundingClientRect().height))) fail('the vertical timeline is not shown');
  await page.evaluate(() => { $('tl-zoom').value = '86400'; $('tl-zoom').dispatchEvent(new Event('change')); });
  await sleep(1200);
  // The red NOW, on each timeline, goes to the live picture (as letting go at the end does).
  for (const [what, sel] of [['down the side', '#vtl .now-btn'], ['along the bottom', '#tl .now-btn']]) {
    if (sel.startsWith('#tl')) { await page.evaluate(() => { store.set('tl-vertical2', false); applyTlOrient(); drawTimeline(); }); await sleep(500); }
    await page.evaluate(() => { tlLeaveLive(); jumpTo(Date.now() - 3600e3); });
    await sleep(300);
    const at = await page.evaluate((q) => { const b = document.querySelector(q), r = b && b.getBoundingClientRect(); return r && r.width ? [r.x + r.width / 2, r.y + r.height / 2, tl.live] : null; }, sel);
    if (!at) { fail(`no NOW button on the timeline ${what}`); continue; }
    if (at[2]) fail('live before NOW was pressed');
    if (SHOTS) await page.screenshot({ path: path.join(SHOTS, `now-${sel.slice(1, 3)}.png`) });
    await page.mouse.click(at[0], at[1]);
    await sleep(500);
    const now = await page.evaluate(() => [tl.live, Date.now() - tl.T, getSelection().toString()]);
    if (!now[0] || now[1] > 3000) fail(`NOW on the timeline ${what} didn't go live: ${JSON.stringify(now)}`);
  }
  await page.evaluate(() => { tlLeaveLive(); store.set('tl-vertical2', true); applyTlOrient(); drawTimeline(); });
  await sleep(500);
  const from0 = await page.evaluate(() => rec.from.getTime());
  const box = await page.$eval('#vtl', (e) => { const r = e.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; });
  await page.mouse.move(box[0], box[1]);
  // Scroll back a long way (wheel up = earlier), watching that the window never goes forward.
  let prev = await page.evaluate(() => tl.winStart), wentForward = 0;
  for (let i = 0; i < 400; i++) {
    await page.mouse.wheel(0, -300);
    await sleep(25);
    const w = await page.evaluate(() => tl.winStart);
    if (w > prev + 1000) wentForward++;
    prev = w;
  }
  await sleep(2500);
  const r = await page.evaluate(() => ({ from: rec.from.getTime(), floor: tl.floor, win: tl.winStart, segs: tl.data.flatMap((c) => c.segments.map((s) => Date.parse(s.start))), label: document.getElementById('f-date-btn').textContent }));
  if (wentForward) fail(`the window went forward ${wentForward} times while scrolling back`);
  if (!(r.from < from0)) fail('the loaded range did not grow back: ' + JSON.stringify({ from0, from: r.from }));
  if (!r.segs.some((t) => Math.abs(t - oldest) < 2000)) fail('the oldest footage (5 days ago) was not loaded: ' + r.segs.length + ' segments');
  if (r.floor == null) fail('it did not find the end of the footage');
  if (r.floor != null && r.win < r.floor - 1) fail('the window went past the floor');
  console.log('days loaded back:', ((from0 - r.from) / 864e5).toFixed(1), 'floor set:', r.floor != null, 'label:', r.label, 'segments:', r.segs.length);
});
