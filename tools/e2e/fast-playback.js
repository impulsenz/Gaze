// Recordings, played fast: when the video comes too slowly the camera plays its time-lapse pictures instead, one after
// the other and marked as time-lapse all the time; the video comes back by itself once it keeps up, and at once when
// the speed is turned down or playing is paused. And NOW shows the camera live in full quality.
//
//   cargo build && node tools/e2e/fast-playback.js          # about 30 s, needs ffmpeg
const { SHOTS, X264, cam, ffmpeg, lapse, must, problems, recording, sleep, test, until } = require('./common');
const path = require('path');
const HOUR = 3600000, now = Math.floor(Date.now() / 1000) * 1000;
// Three hours of recordings, ten minutes each, and their time-lapse pictures (one every 10 s).
function files(dir) {
  const at = path.join(dir, 'recordings', 'front'), film = path.join(dir, 'film.mp4'), sheet = path.join(dir, 'sheet.jpg');
  ffmpeg('-f', 'lavfi', '-i', 'testsrc2=size=320x180:rate=2:duration=600', ...X264, '-g', '4', '-movflags', '+frag_keyframe+empty_moov+default_base_moof', film);
  ffmpeg('-f', 'lavfi', '-i', 'testsrc2=size=256x144:rate=10', '-vf', 'tile=10x10', '-frames:v', '1', sheet);
  for (let i = 1; i <= 18; i++) recording(at, 'front', film, now - i * 600000, now - (i - 1) * 600000);
  for (let h = Math.floor(now / HOUR) * HOUR, n = 0; n < 5; n++, h -= HOUR) lapse(at, h, sheet);
}

const front = cam('front', 'live_url = "rtsp://127.0.0.1:1/sub"\nrecord_mode = "off"\n');
test('fast playback', { toml: front, files }, async ({ base, page }) => {
  // The storage: every piece of video takes `wait` ms to come.
  let wait = 0;
  await page.route(/\/media\/front\/.*\.mp4/, async (r) => { if (wait) await sleep(wait); await r.continue().catch(() => {}); });
  await page.goto(`${base}/#recordings`);
  await page.waitForSelector('#tl-videos .surface');
  await page.evaluate(() => { $('tl-zoom').value = 21600; $('tl-zoom').dispatchEvent(new Event('change')); });
  await sleep(1500);
  await page.evaluate((T) => jumpTo(T), now - 125 * 60000 + 3000);
  const look = () => page.evaluate(() => { const el = document.querySelector('#tl-videos .surface'), sp = el.querySelector('.sprite'), v = activeVideo(el); return { lapse: el.classList.contains('lapse'), tl: el.classList.contains('src-tl'), pic: !sp.hidden, T: tl.T, moving: !!v && !v.paused && v.readyState > 2, key: el._lapse && el._lapse.key }; });
  const speed = (x) => page.evaluate((s) => { $('tl-speed').value = s; $('tl-speed').onchange({ target: { value: s } }); }, x);
  await until('the video is there', 20000, () => page.evaluate(() => { const v = activeVideo(document.querySelector('#tl-videos .surface')); return v && v.readyState > 2; }));
  // Fast enough: the video plays.
  await page.evaluate(() => tlPlay(true)); await speed(4); await sleep(5000);
  must(!(await look()).lapse, `at 4×, with nothing slow, it plays as a time-lapse: ${JSON.stringify(await look())}`);
  // Too slow: the time-lapse, steadily.
  wait = 6000; await speed(32);
  await until('32× from slow storage plays as a time-lapse', 20000, async () => { const x = await look(); return x.lapse && x.pic; });
  const seen = new Set(), a = await look(), t0 = Date.now(); let marked = 0, n = 0;
  while (Date.now() - t0 < 6000) { const x = await look(); n++; if (x.tl && x.pic) marked++; if (x.key) seen.add(x.key); await sleep(50); }
  const b = await look(), rate = (b.T - a.T) / (Date.now() - t0);
  must(marked === n, `it was not marked as a time-lapse all the time: ${marked} of ${n}`);
  must(seen.size >= 14, `only ${seen.size} pictures in 6 s at 32× (one every 10 s of footage: about 19)`);
  must(rate > 27 && rate < 36, `it plays at ${rate.toFixed(1)}×, not 32×`);
  if (SHOTS) await page.screenshot({ path: path.join(SHOTS, 'fast-lapse.png') });
  // Slower: the video again.
  wait = 0; await speed(1);
  await until('at 1× the video plays again', 10000, async () => { const x = await look(); return !x.lapse && x.moving && !x.pic; });
  // It keeps up again by itself.
  wait = 6000; await page.evaluate(() => jumpTo(tl.T - 25 * 60000)); await speed(8);
  if (await until('slow storage again', 20000, async () => (await look()).lapse)) {
    wait = 0; await page.evaluate(() => { document.querySelector('#tl-videos .surface')._lapse.at -= 60000; });   // (it tries every 20 s)
    await until('the video comes back by itself', 15000, async () => { const x = await look(); return !x.lapse && x.moving && !x.pic; });
  }
  await page.evaluate(() => tlPlay(false)); await sleep(600);
  must(!(await look()).lapse, 'paused, it is still a time-lapse');
  // NOW: live, in full quality.
  await page.evaluate(() => tlGoLive());
  await until('NOW asks for the main stream', 5000, () => page.evaluate(() => tl.live && !!document.querySelector('#tl-videos img')));
  must(await page.evaluate(() => !!(Live.imgs.get('front|main') || []).size), 'NOW shows the sub-stream');
  if (problems.length) console.log(JSON.stringify(await look()));
});
