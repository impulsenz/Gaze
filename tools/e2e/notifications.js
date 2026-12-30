// Notifications, from an alert to the phone (a stand-in ntfy server), a stand-in mail server and the list for Windows: a
// person who comes into view long after motion began the alert is told, and one who came too long ago is not; while the
// mail server refuses, the phone isn't told again and again, and Settings says what is wrong; once it is back the email
// goes, then the one with the video, which shows the person; and a restart tells nothing twice and keeps a camera snoozed.
//
//   cargo build && node tools/e2e/notifications.js          # about 45 s (an email is tried again after 30), needs ffmpeg
const { PORT, SHOTS, X264, cam, ffmpeg, must, recording, sleep, start, test, until } = require('./common');
const fs = require('fs'), http = require('http'), net = require('net'), path = require('path');
const NTFY = PORT + 2, MAIL = PORT + 3, now = Date.now();
const env = { NO_PROXY: '127.0.0.1', no_proxy: '127.0.0.1' };

// The phone: what is sent to it.
const phone = [];
http.createServer((q, r) => {
  const parts = [];
  q.on('data', (d) => parts.push(d)).on('end', () => { phone.push({ to: q.url, title: q.headers.title, text: q.headers.message, bytes: Buffer.concat(parts).length }); r.end('{}'); });
}).listen(NTFY, '127.0.0.1');

// The mail server: "not now" until `open`, then it takes everything.
const mails = []; let open = false, refused = 0;
net.createServer((s) => {
  s.on('error', () => {});
  if (!open) { refused++; s.end('421 busy, come back later\r\n'); return; }
  let got = '', data = null;
  s.write('220 stand-in\r\n');
  s.on('data', (d) => {
    got += d.toString('latin1');
    for (;;) {
      const end = data === null ? '\r\n' : '\r\n.\r\n', i = got.indexOf(end);
      if (i < 0) return;
      const line = got.slice(0, i); got = got.slice(i + end.length);
      if (data !== null) { mails.push(line); data = null; s.write('250 taken\r\n'); }
      else if (/^DATA/i.test(line)) { data = ''; s.write('354 go on\r\n'); }
      else if (/^QUIT/i.test(line)) s.end('221 bye\r\n');
      else s.write('250 ok\r\n');
    }
  });
}).listen(MAIL, '127.0.0.1');
/** The first attachment of this kind in an email. */
const attached = (mail, kind) => { const m = mail.match(new RegExp(`Content-Type: ${kind}[\\s\\S]*?\\r\\n\\r\\n([A-Za-z0-9+/=\\r\\n]+)`)); return m && Buffer.from(m[1], 'base64'); };

const toml = `${cam('front', 'record_mode = "off"\n', { name: 'Front' })}${cam('yard', 'record_mode = "off"\n', { name: 'Yard' })}
[ai]
faces = false
plates = false
[notify]
enabled = true
desktop = true
health = false
server = "http://127.0.0.1:${NTFY}"
topic = "page-test"
night_from = "00:00"
night_to = "00:00"
[notify.email]
enabled = true
host = "127.0.0.1"
port = ${MAIL}
security = "none"
from = "gaze@example.com"
to = "me@example.com"
[notify.per_camera.front]
phone = ["person"]
email = ["person"]
[notify.per_camera.yard]
phone = ["vehicle"]
windows = ["person"]
`;
/** An alert that began with motion this many seconds ago, and is just over; a person came into view at `person`. */
function alert(dir, camera, id, began, person) {
  const at = path.join(dir, 'recordings', camera, 'events'), t = (s) => new Date(now + s * 1000).toISOString();
  fs.mkdirSync(at, { recursive: true });
  ffmpeg('-f', 'lavfi', '-i', 'testsrc2=size=640x360:duration=1', '-frames:v', '1', path.join(at, `${id}.jpg`));
  fs.appendFileSync(path.join(at, 'events.jsonl'), JSON.stringify({ id, camera, start: t(-began), end: t(-1), motion: true, thumb: `${id}.jpg`,
    labels: [{ label: 'person', score: 0.9, first: t(person) }], boxes: [{ label: 'person', score: 0.9, x: 0.4, y: 0.2, w: 0.1, h: 0.4 }] }) + '\n');
}
function files(dir) {
  alert(dir, 'front', 'late', 480, -8);
  alert(dir, 'front', 'old', 600, -400);
  // (Windows is told only about what comes into view after GAZE was started.)
  alert(dir, 'yard', 'windows', 300, 90);
  const film = path.join(dir, 'film.mp4');
  ffmpeg('-f', 'lavfi', '-i', 'testsrc2=size=320x180:rate=2:duration=720', ...X264, '-g', '2', film);
  recording(path.join(dir, 'recordings', 'front'), 'front', film, now - 660000, now + 60000);
}

test('notifications', { toml, files, env: () => env }, async ({ dir, base, gaze, ctx, page }) => {
  await until('the phone is not told about a person who came long after the alert began', 20000, () => phone.length);
  must(phone[0] && phone[0].to === '/page-test' && phone[0].title === 'GAZE: Front: Person' && /^Person at \d\d:\d\d:\d\d$/.test(phone[0].text) && phone[0].bytes > 5000, `the phone was sent ${JSON.stringify(phone[0])}`);
  await until('the mail server is never asked', 10000, () => refused);
  const windows = () => JSON.parse(fs.readFileSync(path.join(dir, 'nvr-data', 'desktop', 'alerts.json'), 'utf8'));
  await until('Windows is not told', 10000, () => windows().length);
  const w = windows();
  must(w.length === 1 && w[0].title === 'Yard' && /^Person detected at \d\d:\d\d$/.test(w[0].text) && w[0].open === '#alerts?open=yard~windows' && fs.existsSync(path.join(dir, 'nvr-data', 'desktop', w[0].picture)), `Windows was told ${JSON.stringify(w)}`);

  // Settings says what is wrong with the email, and that the phone was told.
  const says = async () => { await page.goto('about:blank'); await page.goto(`${base}/#settings/notify`); await page.waitForSelector('#n-test'); return page.locator('#n-test + span').innerText(); };
  must(/^1 sent since GAZE started/.test(await says()) && /busy, come back later/.test(await says()), `Settings says "${await says()}"`);
  if (SHOTS) { await page.locator('#n-test').scrollIntoViewIfNeeded(); await page.screenshot({ path: path.join(SHOTS, 'notifications.png') }); }

  // The mail server is back: the email, and the follow-up with the video from just before the person came.
  open = true;
  await until('the emails did not come once the mail server took them', 60000, () => mails.length === 2);
  must(mails.length === 2 && mails.every((m) => /^Subject: GAZE: Front: Person\r$/m.test(m)) && attached(mails[0], 'image/jpeg') && !attached(mails[0], 'video/mp4'), `${mails.length} emails: ${mails.map((m) => (m.match(/^Subject:.*$/m) || [''])[0])}`);
  const video = mails[1] && attached(mails[1], 'video/mp4'), at = path.join(dir, 'video.mp4');
  if (must(video, 'no video in the second email')) {
    fs.writeFileSync(at, video);
    const secs = +require('child_process').execFileSync('ffprobe', ['-v', 'error', '-show_entries', 'format=duration', '-of', 'csv=p=0', at]);
    must(secs > 7 && secs < 14, `the video of a person seen for 7 s takes ${secs} s`);
  }
  must(phone.length === 1, `while the email didn't go the phone was told ${phone.length} times: ${JSON.stringify(phone)}`);
  must(/^3 sent since GAZE started/.test(await says()) && !/busy/.test(await says()), `afterwards Settings says "${await says()}"`);

  // Another start: nothing again, and the snoozed camera still is.
  const r = await ctx.request.post(`${base}/api/cameras/yard/snooze`, { data: { minutes: 60 } });
  must(r.ok(), `snoozing: ${r.status()}`);
  await gaze.stop(); await start(dir, env);
  await sleep(7000);
  must(phone.length === 1 && mails.length === 2 && windows().length === 1, `after a restart: ${phone.length} to the phone, ${mails.length} emails, ${windows().length} for Windows`);
  const s = await (await ctx.request.get(`${base}/api/status`)).json(), yard = (s.cameras || []).find((c) => c.id === 'yard');
  must(yard && new Date(yard.snoozed_until) > new Date(Date.now() + 3000000), `after a restart the snoozed camera is snoozed until ${yard && yard.snoozed_until}`);
});
