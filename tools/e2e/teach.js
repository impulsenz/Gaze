// Teaching GAZE: a learned state (a window, open or shut) and one of your own things ("Rex" among the dogs), as a person
// does it. GAZE finds the pictures in the recordings and the alerts by itself; some are sorted, it learns, and answers.
//
// - Made and its area painted: pictures from the recordings wait to be sorted. Sorted, it learns within half a minute, tests
//   itself, and says what the (stand-in) camera shows now.
// - Your own thing: pictures come from the alerts; one more is named from an opened alert, not to be notified.
// - The parcel spot: answers in its history, until it has learned the spot.
// - One sorted wrongly is moved in the window with all pictures of a name.
//
//   cargo build && node tools/e2e/teach.js          # about a minute; needs ffmpeg
const { PORT, SHOTS, X264, broadcast, cam, ffmpeg, must, recording, sleep, test, until } = require('./common');
const fs = require('fs'), http = require('http'), path = require('path');
const MIN = 60000, START = Math.floor(Date.now() / MIN) * MIN - 250 * MIN;
// Every 20 minutes the window is open for 10, then shut for 10.
const open = (t) => Math.floor((t - START) / (10 * MIN)) % 2 === 0;
// A house wall with a window: dark with a frame when open, light when shut. The light changes all the time.
const wall = (isOpen) => `drawbox=x=0:y=230:w=640:h=130:color=0x3a5a30:t=fill,drawbox=x=240:y=90:w=120:h=110:color=${isOpen ? '0x181818' : '0xd8e0e8'}:t=fill,drawbox=x=240:y=90:w=120:h=110:color=white:t=5${isOpen ? ',drawbox=x=360:y=90:w=50:h=110:color=0xc0c8d0:t=fill' : ''},eq=brightness='0.18*sin(t/45)':eval=frame`;
const film = (to, isOpen, secs, rate) => ffmpeg('-f', 'lavfi', '-i', `color=0x907860:size=640x360:rate=${rate}:duration=${secs}`, '-vf', wall(isOpen), ...X264, '-crf', '35', '-g', String(rate * 2), to);

// Dogs in the alerts: Rex is light with a dark saddle; the others are dark.
const DOGS = Array.from({ length: 24 }, (_, i) => ({ id: `ev-${i}`, rex: i % 2 === 0, x: 60 + (i * 97) % 420, y: 170 + (i * 31) % 70, light: ((i * 7) % 10) / 30 - 0.15 }));
const dog = (d) => `drawbox=x=${d.x}:y=${d.y}:w=100:h=60:color=${d.rex ? '0xd8b070' : '0x201c1c'}:t=fill,drawbox=x=${d.x + 75}:y=${d.y - 25}:w=40:h=40:color=${d.rex ? '0xe0bc80' : '0x2a2424'}:t=fill${d.rex ? `,drawbox=x=${d.x + 20}:y=${d.y}:w=45:h=22:color=0x503018:t=fill` : ''},eq=brightness=${d.light},noise=alls=10`;
const VISITS = Array.from({ length: 8 }, (_, i) => ({ parcel: i % 2 === 0, pic: `parcel-${i}-after.jpg` }));

function files(dir) {
  const at = path.join(dir, 'recordings', 'front'), events = path.join(at, 'events');
  fs.mkdirSync(events, { recursive: true });
  for (const o of [true, false]) film(path.join(dir, `${o}.mp4`), o, 600, 2);
  for (let t = START; t + 10 * MIN < Date.now() - 2 * MIN; t += 10 * MIN) recording(at, 'front', path.join(dir, `${open(t)}.mp4`), t, t + 10 * MIN);
  film(path.join(dir, 'live.ts'), true, 20, 10);
  http.createServer((q, r) => broadcast(path.join(dir, 'live.ts'), r)).listen(PORT + 5, '127.0.0.1');
  // ("-hd": GAZE takes the picture for the recording's own, and leaves it.)
  fs.writeFileSync(path.join(events, 'events.jsonl'), DOGS.map((d, i) => {
    ffmpeg('-f', 'lavfi', '-i', 'color=0x7c8c70:size=640x360:rate=1:duration=1', '-vf', dog(d), '-frames:v', '1', path.join(events, `${d.id}-hd.jpg`));
    const t = START + i * 9 * MIN, box = { label: 'dog', score: 0.9, x: d.x / 640, y: (d.y - 25) / 360, w: 115 / 640, h: 85 / 360 };
    return JSON.stringify({ id: d.id, camera: 'front', start: new Date(t), end: new Date(t + 9000), motion: true, labels: [{ label: 'dog', score: 0.9 }], boxes: [box], thumb: `${d.id}-hd.jpg`, identified: true, notified: 9 }) + '\n';
  }).join(''));
  // The parcel spot after eight visits: a brown box on the step, or nothing.
  fs.writeFileSync(path.join(at, 'parcel-history.jsonl'), VISITS.map((v, i) => {
    ffmpeg('-f', 'lavfi', '-i', 'color=0x9a958c:size=320x240:rate=1:duration=1', '-vf', `drawbox=x=0:y=160:w=320:h=80:color=0x6c675f:t=fill${v.parcel ? `,drawbox=x=${90 + i * 6}:y=90:w=110:h=90:color=0xb07c42:t=fill,drawbox=x=${140 + i * 6}:y=90:w=10:h=90:color=0xe0c890:t=fill` : ''},eq=brightness=${i / 30 - 0.15}`, '-frames:v', '1', path.join(events, v.pic));
    return JSON.stringify({ at: new Date(START + i * 20 * MIN), text: 'Parcel left or taken', parcel: null, event: '', pic: v.pic }) + '\n';
  }).join(''));
}

test('teach', { toml: cam('front', 'record_mode = "off"\n[cameras.detect]\nai = false\npackages = true\npackage_mask = "160x90:0,14400"\n', { name: 'Front', url: `http://127.0.0.1:${PORT + 5}/live` }), files }, async ({ base, ctx, page }) => {
  const get = async (p) => (await ctx.request.get(`${base}/api/${p}`)).json();
  const shot = async (name) => { if (SHOTS) for (const theme of ['light', 'dark']) { await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, theme); await sleep(400); await page.screenshot({ path: path.join(SHOTS, `teach-${name}-${theme}.png`), fullPage: true }); } };
  // Chooses the waiting pictures `is` says yes to, and says what they show.
  const sort = async (id, is, label, most = 99) => {
    const files = (await get(`states/${id}/recent`)).filter(is).slice(0, most).map((r) => r.file);
    for (const f of files) await page.locator(`.st-sort .st-tile:has(img[src$="/${f}"])`).click();
    const before = (await get(`states/${id}/recent`)).length;
    await page.locator(`.st-sort .st-is[data-l="${label}"]`).click();
    await until(`${label}: the pictures still wait`, 10000, async () => (await get(`states/${id}/recent`)).length <= before - files.length);
    // (Drawn again without them.)
    await until(`${label}: still shown`, 10000, async () => !files.length || await page.locator(`.st-sort .st-tile:has(img[src$="/${files[0]}"])`).count() === 0);
    return files.length;
  };

  await page.goto(`${base}/#settings/states`);
  await page.fill('#st-nm', 'Window'); await page.fill('#st-ls', 'open, shut');
  await page.click('#st-new');
  const canvas = page.locator('.st-paint canvas'); await canvas.waitFor();
  const b = await canvas.boundingBox(), px = (x, y) => [b.x + b.width * x / 640, b.y + b.height * y / 360];
  for (let y = 90; y <= 200; y += 10) { await page.mouse.move(...px(235, y)); await page.mouse.down(); await page.mouse.move(...px(410, y), { steps: 5 }); await page.mouse.up(); }
  await shot('area');
  await page.click('#sb-save');
  const [{ id }] = await get('states');
  await until('no pictures from the recordings', 90000, async () => await page.locator('.st-sort .st-tile').count() > 8);
  await shot('sort');
  const isOpen = (r) => open(new Date(r.at).getTime());
  const n = await sort(id, isOpen, 'open', 9) + await sort(id, (r) => !isOpen(r), 'shut', 9);
  must(n >= 8, `only ${n} pictures to sort`);
  const learned = (list) => list.learning.pictures >= n && !list.learning.now;
  await until('it did not learn', 120000, async () => learned((await get('states'))[0]));
  const l = (await get('states'))[0].learning;
  must(l.right >= 0.9 && !l.error, `it learned badly: ${JSON.stringify(l)}`);
  await until('no answer about the window now', 60000, async () => (await get('states'))[0].current.label === 'open');
  await until('the page does not say so', 10000, async () => /open/.test(await page.locator('.st-now').innerText()) && /Learned from/.test(await page.locator('.st-learn').innerText()));
  // One moved to where it doesn't belong, and back.
  const count = async () => (await get('states'))[0].labels.map((x) => x.examples.length).join();
  const was = await count();
  for (const [from, to] of [['open', 'shut'], ['shut', 'open']]) {
    await page.locator(`.st-open[data-l="${from}"]`).click();
    await page.locator('.st-lib .st-tile').first().click();
    if (from === 'open') await shot('library');
    await page.locator(`.st-lib .st-is[data-l="${to}"]`).click();
    await until('not moved', 5000, async () => (await count() === was) === (from === 'shut'));
    await page.locator('.st-lib [data-x]').click();
    await page.locator('.st-lib').waitFor({ state: 'detached' });
  }
  await shot('state');

  // Your own things.
  await page.goto(`${base}/#settings/things`);
  await page.selectOption('#th-ob', 'dog'); await page.fill('#th-ls', 'Rex');
  await page.click('#th-new');
  await until('no pictures from the alerts', 60000, async () => await page.locator('.st-sort .st-tile').count() > 8);
  const thing = (await get('things')).things[0], rex = (r) => DOGS.find((d) => d.id === r.event).rex;
  await sort(thing.id, rex, 'Rex', 6); await sort(thing.id, (r) => !rex(r), 'something else', 6);
  // From an alert, and not to be told about.
  await page.goto(`${base}/#alerts?open=front~ev-4`);
  await page.locator('.ad-name').click();
  await page.fill('.th-name', 'rex'); await page.check('.th-q');
  await shot('name');
  await page.click('.th-ok');
  await page.locator('.th-dlg').waitFor({ state: 'detached' });
  await until('it did not learn Rex', 120000, async () => { const t = (await get('things')).things[0]; return !t.learning.now && t.learning.right >= 0.9 && t.quiet.join() === 'Rex' && t.labels.length === 2; });
  await page.goto(`${base}/#settings/things`); await page.reload();
  await page.locator('.st-sort .st-tile').first().waitFor();
  must(await page.locator('.th-quiet').isChecked(), '"Don\'t notify me" is not ticked');
  await shot('things');
  // It can be asked for among the alerts by name.
  await page.goto(`${base}/#alerts`);
  await until('not among the names to filter by', 10000, async () => await page.locator('#f-who option[value="named:Rex"]').count() === 1);
  // The parcel spot.
  await page.goto(`${base}/#settings/parcels`);
  await page.locator('#pk-hist details > summary').first().click();
  for (const v of VISITS) await page.locator(`.pk-ans[data-pic="${v.pic}"] button[data-p="${v.parcel ? 1 : ''}"]`).click();
  await until('the spot was not learned', 120000, async () => /Goes by what it learned of this spot: 4 pictures with a parcel, \d without/.test(await page.locator('.pkg-st-text').innerText()));
  await shot('parcels');
});
