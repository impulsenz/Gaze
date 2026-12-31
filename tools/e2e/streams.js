// Live video streams for Home Assistant and other programs (Settings → Smart home): each camera over RTSP.
//
// - On without being asked for: the page shows each camera's addresses, and they play: the whole picture, every frame,
//   the sound.
// - They cost the camera no further connection.
// - Until "Let other programs watch too" is ticked they play only where a program is signed in to GAZE with an API token
//   (Home Assistant), and end when that token is removed.
// - Only with the camera's own key, which opens nothing else; "New link" ends the old addresses.
// - A private camera sends nothing. With another port, the old one closes.
//
//   cargo build && node tools/e2e/streams.js          # about 45 s; needs ffmpeg
//
// go2rtc: on Windows GAZE fetches it by itself; elsewhere GAZE_GO2RTC=<the program>.
const { LOGIN, PORT, SHOTS, WIN, X264, broadcast, cam, ffmpeg, must, sleep, test, until } = require('./common');
const { spawn } = require('child_process'), http = require('http'), net = require('net'), path = require('path');
const CAMS = PORT + 1, OUT = PORT + 2, G2R = process.env.GAZE_GO2RTC || '';
if (!WIN && !G2R) { console.error('GAZE_GO2RTC=<go2rtc> is needed here'); process.exit(1); }
const url = (q) => `http://127.0.0.1:${CAMS}/front/${q}`;
const toml = `[share]\nport = ${OUT}\n[streaming]\ngo2rtc_path = '${G2R}'\n` + cam('front', `live_url = "${url('sub')}"\nrecord_mode = "continuous"\n`, { name: 'Front door', url: url('main') });

/** Runs a program for at most `ms`: what it printed, and how it ended. */
const run = (prog, args, ms) => new Promise((done) => {
  const p = spawn(prog, args, { stdio: ['ignore', 'pipe', 'pipe'] }); let out = '', err = '';
  p.stdout.on('data', (d) => { out += d; }); p.stderr.on('data', (d) => { err += d; });
  const t = setTimeout(() => p.kill(), ms);
  p.on('close', (code) => { clearTimeout(t); done({ code, out, err }); });
});
/** What a stream is, and how many frames came in 4 seconds of it (null: it doesn't play). */
const look = async (address) => {
  const r = await run('ffprobe', ['-v', 'error', '-rtsp_transport', 'tcp', '-read_intervals', '%+4', '-count_packets', '-show_entries', 'stream=codec_name,width,nb_read_packets', '-of', 'json', address], 15000);
  const s = r.code === 0 ? JSON.parse(r.out).streams : [], v = s.find((x) => x.width);
  return v ? { width: v.width, frames: +v.nb_read_packets, sound: s.some((x) => x.codec_name === 'aac') } : null;
};
const opens = () => new Promise((r) => { const s = net.connect(OUT, '127.0.0.1'); s.on('connect', () => { s.destroy(); r(true); }).on('error', () => r(false)); });

/** The stand-in camera, which counts who is connected. */
const cameras = { dir: '', now: { main: 0, sub: 0 }, most: { main: 0, sub: 0 } };
http.createServer((q, r) => {
  const which = q.url.split('/').pop();
  cameras.most[which] = Math.max(cameras.most[which], ++cameras.now[which]);
  r.on('close', () => { cameras.now[which]--; });
  broadcast(path.join(cameras.dir, `${which}.ts`), r);
}).listen(CAMS, '127.0.0.1');

test('live video streams', { toml, files: (dir) => {
  for (const [q, size] of [['main', '1280x720'], ['sub', '320x180']])
    ffmpeg('-f', 'lavfi', '-i', `testsrc2=size=${size}:rate=15:duration=10`, '-f', 'lavfi', '-i', 'sine=duration=10', ...X264, '-g', '15', '-c:a', 'aac', path.join(dir, `${q}.ts`));
  cameras.dir = dir;
} }, async ({ base, ctx, page }) => {
  const streams = async () => (await ctx.request.get(`${base}/api/streams`)).json();
  const recorder = async () => (await (await ctx.request.get(`${base}/api/status`)).json()).cameras[0].recorder;
  await page.goto(`${base}/#settings/smarthome`);
  await page.waitForSelector('#f-share');
  await until('the streams don\'t get ready', 60000, async () => (await streams()).works);
  await page.waitForSelector('#share-cams >> text=Ready');
  // Locked: a program with the right address is turned away, until Home Assistant asks from there with its token.
  const mine = (await streams()).cameras[0], sub = `rtsp://127.0.0.1:${OUT}/${mine.sub}`;
  must(await page.locator('#share-cams input').count() === 0, 'addresses are shown though nothing else can use them');
  await until('the camera isn\'t recorded', 30000, async () => (await recorder())?.state === 'recording');
  must(!await look(sub), 'a stream plays for anyone who has its address');
  const made = await (await ctx.request.post(`${base}/api/auth/tokens`, { data: { name: 'ha', password: LOGIN.password, home: true } })).json();
  must((await fetch(`${base}/api/streams`, { headers: { authorization: `Bearer ${made.token}` } })).ok, 'the token isn\'t taken');
  must(await look(sub), 'it doesn\'t play where Home Assistant is signed in');
  let over = false; run('ffmpeg', ['-v', 'error', '-rtsp_transport', 'tcp', '-i', sub, '-f', 'null', '-'], 40000).then(() => { over = true; });
  await sleep(2500); must(!over, 'a stream ends by itself');
  for (const t of await (await ctx.request.get(`${base}/api/auth/tokens`)).json()) await ctx.request.delete(`${base}/api/auth/tokens/${t.id}`);
  await until('it still plays though the token was removed', 15000, () => over);
  must(!await look(sub), 'it plays again though the token was removed');
  if (SHOTS) await page.locator('#f-share').screenshot({ path: path.join(SHOTS, 'streams-locked.png') });

  // Open to other programs.
  await page.check('#q-share-anyone'); await page.click('#sb-save');
  await page.waitForSelector('#share-cams input');
  const shown = await page.locator('#share-cams input').evaluateAll((l) => l.map((i) => i.value));
  must(shown.length === 2 && shown.every((a) => new RegExp(`^rtsp://[^/]+:${OUT}/front/[0-9a-f]{32}(/sub)?$`).test(a)), `addresses shown: ${shown}`);
  await until('the page goes on saying that there are unsaved changes', 8000, async () => !await page.locator('#save-bar').isVisible());
  if (SHOTS) for (const theme of ['light', 'dark']) {
    await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, theme);
    await sleep(400); await page.locator('#f-share').screenshot({ path: path.join(SHOTS, `streams-${theme}.png`) });
  }
  const at = shown.map((a) => a.replace(/\/\/[^/]+/, `//127.0.0.1:${OUT}`));

  // (Live: when the camera has just been connected, the seconds that waited for that come all at once, the sound ahead of
  // the picture. 4 s of it says nothing about the frames then.)
  await sleep(3000);
  const got = await Promise.all(at.map(look));
  // (4 s at 15 a second; what the program already had when it began to count can be missing.)
  for (const [i, width] of [[0, 1280], [1, 320]]) must(got[i] && got[i].width === width && got[i].frames >= 45 && got[i].sound, `stream ${i}: ${JSON.stringify(got[i])}`);
  must(cameras.most.main === 1 && cameras.most.sub <= 1, `connections to the camera at a time: ${JSON.stringify(cameras.most)}`);

  // Another key, another camera's name, no key.
  for (const wrong of [at[0].replace(/[0-9a-f]{32}/, '0'.repeat(32)), at[0].replace('/front/', '/yard/'), `rtsp://127.0.0.1:${OUT}/front`]) must(!await look(wrong), `${wrong.replace(/\/\/.*?\//, '//…/')} plays`);
  const key = at[0].split('/').pop(), web = (p) => fetch(`${base}${p}`).then((r) => r.body.cancel().then(() => r.status));
  must(await web(`/live/front/stream.mjpeg?k=${key}`) === 401 && await web(`/live/front/frame.jpg?k=${key}`) === 401, 'the key of a stream opens the page\'s pictures too');

  // Private: nothing comes, and what is watched ends. Then as before.
  const watched = run('ffmpeg', ['-v', 'error', '-rtsp_transport', 'tcp', '-i', at[1], '-f', 'null', '-'], 40000); let ended = false; watched.then(() => { ended = true; });
  await sleep(2500); must(!ended, 'a stream ends by itself');
  const cams = async (enabled) => { const l = await (await ctx.request.get(`${base}/api/cameras`)).json(); const r = await ctx.request.put(`${base}/api/cameras/front`, { data: { ...(l.cameras || l)[0], enabled } }); must(r.ok(), `camera ${enabled}: ${r.status()} ${await r.text()}`); };
  await cams(false);
  await until('a camera that was switched off is still watched', 15000, () => ended);
  must(!await look(at[1]), 'a camera that is off plays');
  await cams(true);
  await until('the camera doesn\'t play again', 30000, () => look(at[1]));

  // New links: the old address ends.
  await ctx.request.post(`${base}/api/overview/key`);
  await until('an old address still plays', 30000, async () => !await look(at[1]));
  const now = (await streams()).cameras[0];
  await until('the new address doesn\'t play', 30000, () => look(`rtsp://127.0.0.1:${OUT}/${now.sub}`));

  // Another port.
  await page.fill('#q-share-port', String(OUT + 1)); await page.click('#sb-save');
  await until('the old port stays open', 15000, async () => !await opens());
  const rec = await recorder();
  must(rec && rec.state === 'recording', `the camera isn't recorded: ${JSON.stringify(rec)}`);
});
