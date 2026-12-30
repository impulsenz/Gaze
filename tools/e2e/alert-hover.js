// Alerts: putting the pointer on a card plays the alert there, with the speeds along the bottom, whatever the alert has to
// play: its light footage, only a full-quality clip this browser can't play (H.265: GAZE converts it), light footage that
// is damaged. One that nothing can play says so. Opened, the picture over its bar can't be selected.
//
//   cargo build && node tools/e2e/alert-hover.js          # about 10 s, needs ffmpeg
const { SHOTS, X264, cam, ffmpeg, must, sleep, stamp, test, until } = require('./common');
const fs = require('fs'), path = require('path');
const video = (at, seconds, codec) => ffmpeg('-f', 'lavfi', '-i', `testsrc2=size=320x180:rate=10:duration=${seconds}`, ...X264, '-c:v', codec, '-g', '10',
  ...(codec === 'libx265' ? ['-tag:v', 'hvc1', '-x265-params', 'log-level=none'] : []), '-movflags', '+faststart', at);
const now = Math.floor(Date.now() / 1000) * 1000;
// id, how long, its clip ("hevc", "h264", "bad"), its light footage ("h264", "bad" or none)
const ALERTS = [['short', 1, 'hevc'], ['light', 6, 'hevc', 'h264'], ['longer', 8, 'hevc'], ['damaged', 5, 'h264', 'bad'], ['nothing', 4, 'bad']];
function files(dir) {
  const events = path.join(dir, 'recordings', 'front', 'events'), light = path.join(dir, 'recordings', 'front', 'timeline');
  for (const d of [events, light]) fs.mkdirSync(d, { recursive: true });
  fs.writeFileSync(path.join(events, 'events.jsonl'), ALERTS.map(([id, secs, clip, sub], i) => {
    const t = now - (i + 1) * 3600000, file = path.join(events, `${id}.mp4`);
    if (clip === 'bad') fs.writeFileSync(file, 'not a video'.repeat(500)); else video(file, secs + 6, clip === 'hevc' ? 'libx265' : 'libx264');
    if (sub) {
      const f = path.join(light, `front_${stamp(t - 60000)}.mp4`);
      if (sub === 'bad') fs.writeFileSync(f, 'not a video'.repeat(500)); else video(f, 120, 'libx264');
      fs.utimesSync(f, new Date(t + 60000), new Date(t + 60000));
    }
    return JSON.stringify({ id, camera: 'front', start: new Date(t).toISOString(), end: new Date(t + secs * 1000).toISOString(), motion: true, labels: [{ label: 'person', score: 0.9 }], clip: `${id}.mp4`, clip_start: new Date(t - 3000).toISOString(), identified: true, notified: 9 }) + '\n';
  }).join(''));
}

test('alert hover', { toml: cam('front'), files, view: { width: 1400, height: 900 } }, async ({ base, page }) => {
  await page.goto(`${base}/#alerts`);
  await page.waitForSelector('.rc[data-eid=short]');
  if (await page.evaluate(() => document.createElement('video').canPlayType('video/mp4; codecs="hvc1.1.6.L120.90"'))) console.log('(this browser plays H.265 itself: nothing had to be converted)');
  for (const [id, secs] of ALERTS) {
    const th = page.locator(`.rc[data-eid=${id}] .thumb`), b = await th.boundingBox();
    const see = () => th.evaluate((el) => { const v = el.querySelector('video'), g = el.querySelector('.scrub-guide'); return { speeds: !!g && !g.hidden && g.offsetHeight > 0, on: g ? [...g.children].findIndex((x) => x.classList.contains('on')) : -1, t: v && v.videoWidth ? v.currentTime : -1, says: [...el.querySelectorAll('.pov-hold')].filter((x) => !x.hidden).map((x) => x.textContent).join() }; });
    const seen = (ok, ms) => until('', ms, async () => { const s = await see(); return ok(s) && s; });
    await page.mouse.move(b.x + b.width * 0.6, b.y + b.height / 2);
    if (id === 'nothing') {
      must(await seen((s) => /play here/.test(s.says), 8000), `${id}: nothing says that it can't be played: ${JSON.stringify(await see())}`);
    } else {
      const a = await seen((s) => s.t >= 0, 12000);
      must(a, `${id} (${secs} s): not played on its card: ${JSON.stringify(await see())}`);
      const on = a && await seen((s) => s.t !== a.t && s.t >= 0, 3000);
      must(on && on.speeds && on.on === 3, `${id} (${secs} s): doesn't run, or no speeds along the bottom: ${JSON.stringify(on || await see())}`);
      // Backwards at once towards the left (through its start, round to its end).
      await page.mouse.move(b.x + b.width * 0.05, b.y + b.height / 2);
      const from = await see(), back = await seen((s) => s.t !== from.t && s.on === 0, 3000);
      must(back && /10/.test(back.says), `${id} (${secs} s): not 10× backwards at the left: ${JSON.stringify(back || await see())}`);
      if (SHOTS && id === 'short') await page.screenshot({ path: path.join(SHOTS, 'alert-hover.png') });
    }
    await page.mouse.move(5, 5);
    await sleep(150);
    must(await th.evaluate((el) => !el.querySelector('video, .scrub-guide')), `${id}: still playing after the pointer left`);
  }
  // From before the activity to after it: 20% of the alert's whole video (24 s: 3 before, 6 of activity, 15 after) on each
  // side, as chosen under View; none: the activity alone, all of it.
  const part = (percent) => page.evaluate((n) => {
    if (n != null) { $('rec-around').value = n; $('rec-around').onchange({ target: $('rec-around') }); }
    const it = document.querySelector('.rc[data-eid=light]')._it;
    return [previewPart(it, it.preview), previewPart(it, it.play)].map((x) => x.map((y) => Math.round(y * 10) / 10).join());
  }, percent);
  for (const [percent, light, clip] of [[null, '55.2,15.6', '0,13.8'], ['0', '60,6', '3,6'], ['50', '48,30', '0,21']]) {
    const got = await part(percent);
    must(got[0] === light && got[1] === clip, `the part played with ${percent ?? 'the usual'} %: ${got.join(' and ')}, not ${light} and ${clip}`);
  }
  await part('20');
  const lit = await page.locator('.rc[data-eid=light] .thumb').boundingBox();
  await page.mouse.move(lit.x + lit.width * 0.5, lit.y + lit.height / 2);
  const first = await until('the light footage is not played', 8000, () => page.evaluate(() => { const v = document.querySelector('.rc[data-eid=light] video'); return v && v.videoWidth && v.currentTime > 1 && v.currentTime; }));
  must(first >= 55 && first < 60, `played from ${first} s, not from before the activity (55.2)`);
  await page.mouse.move(5, 5);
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
  if (SHOTS) fs.writeFileSync(path.join(SHOTS, 'alert-preview.png'), selected);
  must(plain.equals(selected), 'the picture over the bar changes when the page around it is selected');
});
