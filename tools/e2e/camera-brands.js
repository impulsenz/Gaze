// The camera window, with every brand and type of static/camera-brands.json: choosing one fills in its stream addresses
// (with the address, login and channel typed), control port, connection type and speaker address; no password shows;
// what was typed by hand stays; and a camera that is set up opens unchanged. No camera is needed.
//
//   cargo build && node tools/e2e/camera-brands.js          # a few seconds
const { ROOT, cam, fail, must, sleep, test } = require('./common');
const fs = require('fs'), path = require('path');
const same = (got, want, what) => must(JSON.stringify(got) === JSON.stringify(want), `${what}\n     got ${JSON.stringify(got)}\n    want ${JSON.stringify(want)}`);

// What the table says, worked out here on its own.
const IP = '10.0.0.5', USER = 'admin', PASS = 'p@ss/w:rd', LOGIN = 'admin:p%40ss%2Fw%3Ard@';
const table = JSON.parse(fs.readFileSync(path.join(ROOT, 'static', 'camera-brands.json'), 'utf8')).groups.flatMap((g) => g.brands);
const brands = table.map((b) => ({ ...table.find((x) => x.id === b.as), ...b }));
const address = (b, t, ch) => {
  if (!t) return '';
  const is = { ch, ch2: String(ch).padStart(2, '0'), ch0: ch - 1, ip: IP, user: USER, pass: encodeURIComponent(PASS) };
  const x = t.replace(/\{(\w+)\}/g, (_, k) => is[k]);
  return x[0] === '/' ? `rtsp://${LOGIN}${IP}:${b.port || 554}${x}` : x[0] === ':' ? `rtsp://${LOGIN}${IP}${x}` : x;
};

const own = (id, brand, url, more) => cam(id, `enabled = false\nbrand = "${brand}"\n${more}`, { url });
const toml = own('tapo', 'tapo', 'rtsp://cam:pw@10.0.0.4:554/stream1', 'rtsp_transport = "tcp"\ntalk_url = "tapo://admin:secret@10.0.0.4"\n[cameras.ptz]\nport = 2020\n')
  + own('own', 'a-brand-of-before', 'rtsp://admin:old@10.0.0.9:8554/my/path?x=1', '[cameras.ptz]\nport = 81\n');

test('camera brands', { toml, view: { width: 1280, height: 900 } }, async ({ base, page }) => {
  await page.goto(`${base}/#settings/cameras`);
  await page.waitForSelector('#scan-cams', { timeout: 20000 });
  const open = async (id) => {
    await page.evaluate((i) => { camDirty = false; closeCameraDialog(); openCameraDialog(i); }, id);
    await page.waitForSelector('#q-brand option:nth-child(20)', { state: 'attached' });
  };
  const type = async (sel, text) => { await page.click(sel, { clickCount: 3 }); await page.keyboard.press('Backspace'); await page.keyboard.type(text); };
  // Everything a brand can set, and what the boxes with addresses show.
  const now = () => page.evaluate(() => ({ main: val('c-url'), sub: val('c-live'), port: num('p-port'), via: val('c-transport'), talk: val('c-talk-url') }));

  // Every brand, and every type of it, for the first and the twelfth camera of a recorder.
  await open();
  const got = await page.evaluate(({ ids, ip, user, pass }) => {
    const put = (k, v) => { $(k).value = v; $(k).dispatchEvent(new Event(k === 'q-brand' || k === 'q-type' ? 'change' : 'input', { bubbles: true })); };
    const shown = (k) => Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').get.call($(k));
    put('q-ip', ip); put('q-user', user); put('q-pass', pass);
    return ids.map((id) => {
      put('q-ch', '1'); put('q-brand', id);
      const b = { port: num('p-port'), via: val('c-transport'), talk: val('c-talk-url'), said: $('q-set').textContent, types: [] };
      for (let i = 0; i < $('q-type').options.length; i++) {
        if (!brandOf(id).streams.length) break;
        put('q-type', String(i));
        const one = { main: val('c-url'), sub: val('c-live'), shown: [shown('c-url'), shown('c-live')] };
        if (!$('q-ch').closest('.q-ch').hidden) { put('q-ch', '12'); one.main12 = val('c-url'); one.sub12 = val('c-live'); put('q-ch', '1'); }
        b.types.push(one);
      }
      return b;
    });
  }, { ids: brands.map((b) => b.id), ip: IP, user: USER, pass: PASS });
  let types = 0;
  brands.forEach((b, i) => {
    const g = got[i], streams = b.streams || [];
    same([g.port, g.via, g.talk], [b.onvif || 80, b.udp ? 'udp' : 'tcp', b.talk && b.talk !== 'tapo' ? address(b, b.talk, 1) : ''], `${b.name}: control port, connection type, speaker address`);
    if (b.id !== 'generic' && streams.length && b.onvif !== 0 && !g.said.includes(`control port ${b.onvif || 80} (pan / tilt / zoom)`)) fail(`${b.name}: doesn't say which control port it set: ${g.said}`);
    // (The list for "Other" can start with a line that is no address.)
    g.types.slice(0, streams.length).forEach((x, n) => {
      const [main, sub] = streams[n];
      types++;
      same([x.main, x.sub], [address(b, main, 1), address(b, sub, 1)], `${b.name}, type ${n + 1}`);
      if (/\{ch/.test(main)) same([x.main12, x.sub12], [address(b, main, 12), address(b, sub, 12)], `${b.name}, type ${n + 1}, channel 12`);
      if (x.shown.some((s) => s.includes(encodeURIComponent(PASS)))) fail(`${b.name}, type ${n + 1}: the password shows: ${x.shown}`);
    });
  });
  if (types < 500) fail(`only ${types} types were tried`);

  // Typed by hand: stays, and the hint says so.
  await open();
  await page.evaluate(() => [...document.querySelectorAll('#c-tabs button')].find((b) => /control/i.test(b.textContent)).click());
  await type('#p-port', '8123');
  await page.evaluate(() => document.querySelector('#c-tabs button').click());
  await page.selectOption('#q-brand', 'reolink');
  same((await now()).port, 8123, 'a control port typed by hand');
  const said = await page.innerText('#q-set');
  if (!said.includes('control port 8123 instead of the usual 8000')) fail(`doesn't say that the typed port stays: ${said}`);

  // Cameras that are set up: opened as they were saved.
  await open('tapo');
  same([await now(), await page.inputValue('#q-brand'), await page.evaluate(() => camDirty)], [{ main: 'rtsp://cam:pw@10.0.0.4:554/stream1', sub: '', port: 2020, via: 'tcp', talk: 'tapo://admin:secret@10.0.0.4' }, 'tapo', false], 'a camera that is set up');
  await open('own');
  await page.selectOption('#q-brand', 'reolink');
  same([(await now()).main, (await now()).port], ['rtsp://admin:old@10.0.0.9:554/Preview_01_main', 81], 'another brand for a camera with a control port of its own');
  await open('own');
  same([await now(), await page.inputValue('#q-brand')], [{ main: 'rtsp://admin:old@10.0.0.9:8554/my/path?x=1', sub: '', port: 81, via: 'tcp', talk: '' }, 'a-brand-of-before'], 'a brand and an address GAZE does not know');

  // Told by what a camera shows without a login. (The camera's part is a stand-in here; asking a real one: `signs` in src/camcheck.rs.)
  for (const [f, want] of [
    [{ signs: ['web server: App-webs/', 'web title: index'] }, 'hikvision'],
    [{ signs: ['video server: Hipcam RealServer/V1.0'], onvif_port: 80 }, 'camhi'],
    [{ signs: ['maker: Amcrest', 'video server: Dahua Rtsp Server'] }, 'amcrest'],
    [{ manufacturer: 'ONVIF', signs: ['video realm: BC Streaming Media'] }, 'reolink'],
    [{ signs: ['web title: AXIS M1065-L'] }, 'axis'],
    [{ signs: ['video server: LIVE555 Streaming Media', 'web title: Network Camera', 'web server: nginx'] }, ''],
    [{ manufacturer: 'TP-Link', hardware: 'Tapo C200', onvif_port: 2020 }, 'tapo'],
  ]) same(await page.evaluate((x) => guessBrand(x), f), want, 'the brand of ' + JSON.stringify(f));
  let shows = [], asked = [];
  const none = { control_port: 0, control_error: 'refused', maker: '', model: '', pan: false, zoom: false, channels: 0, streams: [], main: '', sub: '', talk: false, talk_url: '', talk_codec: '', talk_error: null, refused: true };
  await page.route('**/api/discover', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/camera-check', (r) => { const b = r.request().postDataJSON(); asked.push({ look: !!b.look, host: b.camera.ptz.host, login: !!(b.camera.ptz.password || b.camera.url) }); return r.fulfill({ json: b.look ? { signs: shows } : { ...none, signs: shows } }); });
  await page.route('**/api/camera-find', (r) => r.fulfill({ json: { ports: [554], tried: 1, main: '', sub: '', codec: '', any: false, other: '', error: 'the camera refused the user name or password' } }));
  const typed = async (ip) => { await open(); await type('#q-ip', ip); await page.keyboard.press('Tab'); await page.waitForFunction(() => !document.querySelector('#q-who .spinner')); };
  shows = ['video server: Dahua Rtsp Server'];
  await typed(IP);
  same([await page.inputValue('#q-brand'), asked, (await now()).main], ['dahua', [{ look: true, host: IP, login: false }], `rtsp://admin:old@${IP}:554/cam/realmonitor?channel=1&subtype=0`], 'an address typed: its brand, without a login (the boxes begin with that of the other cameras)');
  if (!/looks like a Dahua camera/.test(await page.innerText('#q-who'))) fail('does not say what camera it looks like: ' + await page.innerText('#q-who'));
  // Nothing can be told without the login: with it, and refused, the brand and the reason show.
  shows = [];
  await typed('10.0.0.6');
  same([await page.inputValue('#q-brand'), await page.isVisible('#q-who')], ['', false], 'a camera that shows nothing');
  shows = ['video realm: BC Streaming Media'];
  await page.fill('#q-user', USER); await page.fill('#q-pass', PASS);
  await page.click('#c-find');
  await page.waitForSelector('#c-probe .err');
  same([await page.inputValue('#q-brand'), (await now()).port], ['reolink', 8000], 'Detect camera: its brand and control port');
  if (!/refused the user name/.test(await page.innerText('#c-probe'))) fail('does not say that the login was refused: ' + await page.innerText('#c-probe'));
  // A brand that was chosen stays, and nobody is asked.
  asked = [];
  await open();
  await page.selectOption('#q-brand', 'axis');
  await type('#q-ip', IP); await page.keyboard.press('Tab'); await sleep(300);
  same([await page.inputValue('#q-brand'), asked], ['axis', []], 'a brand chosen by hand');

  console.log(`${brands.length} brands, ${types} types tried`);
});
