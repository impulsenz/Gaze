// People & vehicles → To check: going through many faces fast. The buttons are in the same place on every card, whatever
// it says; a click takes the card away at once and the next one's button is under the pointer; and every answer is saved,
// however fast they come. One that can't be saved comes back.
//
//   cargo build && node tools/e2e/faces.js          # a few seconds
const { SHOTS, cam, must, sleep, test } = require('./common');
const fs = require('fs'), path = require('path');
const PX = Buffer.from('/9j/4AAQSkZJRgABAQEASABIAAD/2wBDAAMCAgMCAgMDAwMEAwMEBQgFBQQEBQoHBwYIDAoMDAsKCwsNDhIQDQ4RDgsLEBYQERMUFRUVDA8XGBYUGBIUFRT/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AVN//2Q==', 'base64');

// Two people, whose faceprints have nothing in common; the faces to check are close to one of them.
const print = (who, i) => { const v = new Int8Array(64); v[who] = 127; v[10 + (i % 50)] = 20; return Buffer.from(v.buffer).toString('base64'); };
const NAMES = ['Grandmother from next door with the long name', 'Al'];
const CAMS = [['a', 'Gate'], ['b', 'The side of the garage, looking at the lane']];
function files(dir) {
  fs.writeFileSync(path.join(dir, 'nvr-data', 'known.json'), JSON.stringify(NAMES.map((name, i) => ({ id: `p${i}`, kind: 'person', name, faces: [print(i, 0)] }))));
  CAMS.forEach(([id], c) => {
    const at = path.join(dir, 'recordings', id, 'events');
    fs.mkdirSync(at, { recursive: true });
    fs.writeFileSync(path.join(at, 'events.jsonl'), Array.from({ length: 15 }, (_, i) => {
      const t = Date.now() - (i * 2 + c) * 600000 - 600000, e = `ev-${id}${i}`, who = (i + c) % 2;
      // (Two in each alert: answers about the same alert must not undo each other.)
      const faces = [0, 1].map((n) => ({ file: `${e}-face${n}.jpg`, print: print(who, i + n), name: NAMES[who], quality: 1 }));
      for (const f of [`${e}.jpg`, ...faces.map((x) => x.file)]) fs.writeFileSync(path.join(at, f), PX);
      return JSON.stringify({ id: e, camera: id, start: new Date(t).toISOString(), end: new Date(t + 9000).toISOString(), motion: true, labels: [{ label: 'person', score: 0.9 }], thumb: `${e}.jpg`, identified: true, notified: 9, faces }) + '\n';
    }).join(''));
  });
}

test('faces', { toml: CAMS.map(([id, name]) => cam(id, undefined, { name })).join(''), files, view: { width: 1200, height: 700 } }, async ({ base, ctx, page }) => {
  const faces = async () => (await ctx.request.get(`${base}/api/faces?days=30`)).json();
  await page.goto(`${base}/#settings/known`);
  await page.waitForSelector('#rv-tabs');
  // (In a window where the short first tab is shown a little smaller, to fit, and the long list is not: the buttons must not
  // move under the pointer just after the list is chosen. How high that window is depends on the computer's fonts.)
  let smaller = false;
  for (let height = 700; height <= 1100 && !smaller; height += 50) {
    await page.setViewportSize({ width: 1200, height });
    await sleep(500);
    smaller = await page.evaluate(() => +document.getElementById('settings-body').style.zoom > 0);
  }
  must(smaller, 'the first tab is never shown smaller to fit: this test no longer looks at what it should');
  await page.click('#rv-tabs [data-v=check]');
  const cards = () => page.locator('.fc').count();
  must(await cards() === 60, `${await cards()} faces to check instead of 60`);
  const tall = () => page.evaluate(() => Math.round(Math.max(...[...document.querySelectorAll('.fc')].map((x) => x.getBoundingClientRect().height))));
  const height = await tall();
  must(height < 420, `a card is ${height} px high`);
  // (Two left: no taller than before.)
  const few = await page.evaluate(() => { const all = [...document.querySelectorAll('.fc')], rest = all.slice(2); rest.forEach((x) => { x.style.display = 'none'; }); const h = Math.round(Math.max(...all.slice(0, 2).map((x) => x.getBoundingClientRect().height))); return h; });
  must(few <= height, `with two cards left they are ${few} px high instead of ${height}`);
  if (SHOTS) await page.screenshot({ path: path.join(SHOTS, 'faces-two.png') });
  await page.evaluate(() => document.querySelectorAll('.fc').forEach((x) => { x.style.display = ''; }));
  if (SHOTS) await page.screenshot({ path: path.join(SHOTS, 'faces-check.png') });

  // The same place on every card: long names and short ones.
  const places = await page.evaluate(() => [...new Set([...document.querySelectorAll('.fc')].map((c) => { const o = c.getBoundingClientRect(); return [...c.querySelectorAll('.fc-ok, .fc-unk, .fc-fix')].map((b) => { const r = b.getBoundingClientRect(); return [r.left - o.left, r.top - o.top, r.width].map(Math.round).join('/'); }).join(' ') + ` of ${Math.round(o.height)}`; }))]);
  must(places.length === 1, `the buttons are in different places: ${places.join(' | ')}`);
  await page.evaluate(() => document.querySelectorAll('.fc')[1].scrollIntoView({ block: 'center' }));
  const spot = async (what) => { const b = await page.locator(`.fc ${what}`).nth(1).boundingBox(); return [b.x + b.width / 2, b.y + b.height / 2]; };
  const [ok, no] = [await spot('.fc-ok'), await spot('.fc-unk')];
  must(ok[1] === no[1] && no[0] > ok[0], 'Discard is not to the right of Right');

  // As fast as it goes, without moving the pointer: each click takes one card away at once.
  await page.evaluate(() => { window.gone = []; document.querySelector('.fc-grid').addEventListener('click', () => window.gone.push(document.querySelectorAll('.fc').length)); });
  for (let i = 0; i < 20; i++) await page.mouse.click(...ok);
  for (let i = 0; i < 10; i++) await page.mouse.click(...no);
  const gone = await page.evaluate(() => window.gone);
  must(gone.length === 30 && gone.every((n, i) => n === 59 - i), `cards left after each click: ${gone}`);
  must(!/confirmed/.test(await page.locator('.fc-grid').innerText()), 'a card stays and says "confirmed"');
  must(/30/.test(await page.locator('#rv-tabs [data-v=check]').innerText()), 'the number on the tab is wrong');
  await page.locator('.fc-fix').first().selectOption('none');
  await page.evaluate(() => facesView.sending);
  // (The faces of the last 30 days are looked at again two seconds after that.)
  const all = async () => { const f = await faces(); return [f.length, f.filter((x) => x.confirmed && x.name).length, f.filter((x) => x.confirmed && !x.name).length].join(' '); };
  must(await all() === '50 20 1', `saved: ${await all()} instead of 50 20 1 (faces left, right, nobody known)`);
  await sleep(3500);
  must(await all() === '50 20 1', `a few seconds later: ${await all()} instead of 50 20 1`);

  // One that can't be saved comes back, and says so.
  const left = await cards();
  await page.route('**/learn', (r) => r.fulfill({ status: 500, contentType: 'application/json', body: '{"error":"the drive is full"}' }), { times: 1 });
  await page.mouse.click(...ok);
  await page.waitForFunction(() => /not saved.*the drive is full/.test(document.getElementById('toast').innerText));
  must(await cards() === left, 'the card did not come back');
  // To the end, with the keyboard.
  await page.locator('.fc-ok').first().focus();
  for (let i = 0; i < left; i++) await page.keyboard.press('Enter');
  must(await cards() === 0 && /Nothing to check/.test(await page.locator('#settings-body').innerText()), `${await cards()} cards left at the end`);
  await page.evaluate(() => facesView.sending);
  must((await faces()).every((f) => f.confirmed), 'not every answer was saved');
  must(!(await page.locator('#save-bar').isVisible()), 'the page says that there are unsaved changes');
});
