// GAZE and Home Assistant: over the web socket of the GAZE integration, and over MQTT with a stand-in broker. What GAZE announces; an event told by Home Assistant is an
// alert on the cameras chosen for it under Settings → Smart home, and on no other; a camera switched to private from there
// is neither shown nor recorded, says who did it, and comes back with the button on its picture; commands kept by the
// broker aren't carried out. A viewer can't switch a camera to private, make
// a token or open the web socket; a token for Home Assistant is good for nothing else. A camera that says when it last started is told of.
//
//   cargo build && node tools/e2e/home-assistant.js          # half a minute; needs ffmpeg too
const { LOGIN, PORT, SHOTS, cam, cameras, must, sleep, test, until } = require('./common');
const net = require('net'), path = require('path');
const [CAMERA, BROKER] = [PORT + 1, PORT + 2];

// ---- the broker: just enough of MQTT 3.1.1 for one client ----
const topics = new Map(), orders = []; let gaze = null;
const len = (n) => { const b = []; do { b.push((n % 128) | (n > 127 ? 128 : 0)); n = Math.floor(n / 128); } while (n); return Buffer.from(b); };
const str = (s) => { const b = Buffer.from(s); return Buffer.concat([Buffer.from([b.length >> 8, b.length & 255]), b]); };
/** Sends GAZE a message. `kept`: as the broker sends one it had kept. */
const tell = (topic, text, kept = false) => { const b = Buffer.concat([str(topic), Buffer.from(text)]); gaze.write(Buffer.concat([Buffer.from([0x30 | (kept ? 1 : 0)]), len(b.length), b])); };
net.createServer((s) => {
  let d = Buffer.alloc(0);
  s.on('error', () => {}).on('data', (x) => {
    d = Buffer.concat([d, x]);
    for (;;) {
      let n = 0, i = 1;
      for (; ; i++) { if (i >= d.length) return; n += (d[i] & 127) * 128 ** (i - 1); if (!(d[i] & 128)) break; }
      if (d.length < i + 1 + n) return;
      const kind = d[0] >> 4, qos = (d[0] >> 1) & 3, b = d.subarray(i + 1, i + 1 + n);
      d = d.subarray(i + 1 + n);
      if (kind === 1) { gaze = s; s.write(Buffer.from([0x20, 2, 0, 0])); }
      if (kind === 3) {
        const t = b.readUInt16BE(0), topic = b.toString('utf8', 2, 2 + t), at = 2 + t + (qos ? 2 : 0);
        topics.set(topic, b.toString('utf8', at));
        if (qos) s.write(Buffer.from([0x40, 2, b[2 + t], b[3 + t]]));
      }
      if (kind === 8) { orders.push(b.toString('utf8', 4, 4 + b.readUInt16BE(2))); s.write(Buffer.from([0x90, 3, b[0], b[1], 1])); }
      if (kind === 12) s.write(Buffer.from([0xd0, 0]));
    }
  });
}).listen(BROKER, '127.0.0.1');

// ---- a camera's ONVIF side: it tells when it last started, to whoever begins to listen ----
const STARTED = `${new Date(Date.now() - 3 * 864e5).toISOString().slice(0, 19)}Z`; let listeners = 0;
function onvif(q, r) {
  if (!q.url.startsWith('/onvif/')) return false;
  let body = '';
  q.on('data', (d) => { body += d; }).on('end', () => {
    const now = new Date(), at = `http://127.0.0.1:${CAMERA}/onvif/events`;
    if (/<\w*:?CreatePull/.test(body)) listeners++;
    if (/<\w*:?Unsubscribe/.test(body)) listeners--;
    r.writeHead(200, { 'Content-Type': 'application/soap+xml' });
    r.end(`<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body>${/GetSystemDateAndTime/.test(body) ? `<tt:UTCDateTime><tt:Time><tt:Hour>${now.getUTCHours()}</tt:Hour><tt:Minute>${now.getUTCMinutes()}</tt:Minute><tt:Second>${now.getUTCSeconds()}</tt:Second></tt:Time><tt:Date><tt:Year>${now.getUTCFullYear()}</tt:Year><tt:Month>${now.getUTCMonth() + 1}</tt:Month><tt:Day>${now.getUTCDate()}</tt:Day></tt:Date></tt:UTCDateTime>`
      : /GetCapabilities/.test(body) ? `<tt:Events><tt:XAddr>${at}</tt:XAddr></tt:Events>` : /CreatePull/.test(body) ? `<wsa5:Address>${at}</wsa5:Address>`
        : /PullMessages/.test(body) ? `<wsnt:NotificationMessage><wsnt:Topic>tns1:Monitoring/OperatingTime/LastReboot</wsnt:Topic><wsnt:Message><tt:Message PropertyOperation="Initialized"><tt:Data><tt:SimpleItem Name="Status" Value="${STARTED}"/></tt:Data></tt:Message></wsnt:Message></wsnt:NotificationMessage>` : ''}</s:Body></s:Envelope>`);
  });
  return true;
}

const detect = '\n[cameras.detect]\nmotion = true\n', url = (n) => `http://127.0.0.1:${CAMERA}/${n}/main`;
const toml = `[mqtt]\nenabled = true\nhost = "127.0.0.1"\nport = ${BROKER}\n`
  + cam('yard', `record_mode = "continuous"\ntalk = true\n${detect}`, { name: 'Yard', url: url('yard') })
  + cam('drive', `record_mode = "continuous"\n${detect}[cameras.ptz]\nenabled = false\nhost = "127.0.0.1"\nport = ${CAMERA}\nusername = "a"\npassword = "b"\n`, { name: 'Drive', url: url('drive') })
  + cam('shed', `record_mode = "continuous"\n${detect.replace('true', 'false')}`, { name: 'Shed', url: url('shed') });

test('home assistant', { toml, files: (dir) => cameras(dir, CAMERA, { yard: 'green', drive: 'blue', shed: 'gray' }, onvif) }, async ({ base, browser, ctx, page }) => {
  const status = async (id) => (await (await ctx.request.get(`${base}/api/status`)).json()).cameras.find((c) => c.id === id);
  const records = async (id) => ((await status(id)).recorder || {}).state === 'recording';
  const alerts = async () => { const j = await (await ctx.request.get(`${base}/api/recordings?types=event&limit=50&from=${new Date(Date.now() - 36e5).toISOString()}&to=${new Date(Date.now() + 36e5).toISOString()}`)).json(); return j.items || j; };
  const shot = async (name, what) => { if (SHOTS) for (const th of ['dark', 'light']) { await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, th); await sleep(400); await what.screenshot({ path: path.join(SHOTS, `${name}-${th}.png`) }); } };

  // Announced: what each camera has, and nothing it doesn't.
  await until('GAZE on the broker', 20000, () => topics.get('gaze/yard/private') === 'OFF' && orders.includes('gaze/event/set'));
  const said = (t) => topics.get(`homeassistant/${t}/config`);
  must(said('switch/gaze_yard_private') && said('siren/gaze_yard_siren'), 'the private switch or the siren isn’t announced');
  must(!said('siren/gaze_shed_siren') && !said('binary_sensor/gaze_yard_parcel') && !said('sensor/gaze_yard_who'), 'something the camera doesn’t have is announced');

  // Since when a camera itself is on, from the camera; the sensors there were before are taken out.
  await until('the camera’s last start', 20000, () => new Date(topics.get('gaze/drive/up_since')).getTime() === new Date(STARTED).getTime());
  must(topics.get('gaze/yard/up_since') === 'None' && JSON.parse(said('sensor/gaze_drive_up_since')).device_class === 'timestamp', 'a start is told for a camera that doesn’t say');
  await until('GAZE stopped listening', 5000, () => listeners === 0);
  must(said('sensor/gaze_drive_alerts_today') && !said('sensor/gaze_drive_animals_today'), 'the sensors of what was counted');

  // An event set up on the page. The camera without detection can't be ticked.
  await page.goto(`${base}/#settings/smarthome`);
  await page.locator('#ha-add').click();
  await page.locator('.ha-name').fill('Garage door opened');
  must(await page.locator('.ha-cam[value=shed]').isDisabled(), 'a camera that makes no alerts can be ticked');
  await page.locator('#f-haevents label', { hasText: 'Yard' }).click();
  await shot('events', page.locator('#f-haevents'));
  await page.locator('#save-bar button', { hasText: 'Save' }).click();
  await until('the event as a button', 15000, () => (said('button/gaze_event_garage_door_opened') || '').includes('Garage door opened'));
  await page.reload();
  must(await until('', 10000, async () => await page.locator('.ha-name').inputValue() === 'Garage door opened') && await page.locator('.ha-cam[value=yard]').isChecked(), 'the event isn’t there after a reload');
  must(await page.locator('#q-host').inputValue() === '127.0.0.1', 'saving events changed the broker');

  // It happens: an alert on that camera alone, that says so.
  await until('subscribed again', 15000, () => orders.filter((t) => t === 'gaze/event/set').length > 1);
  await until('video', 20000, () => records('yard'));
  await sleep(3000);
  tell('gaze/event/set', 'Garage door opened', true); // (kept by the broker: happened some time ago)
  tell('gaze/event/set', 'Something else');
  await sleep(2000);
  must((await alerts()).length === 0, 'an alert for an old or unknown event');
  tell('gaze/event/set', 'Garage door opened');
  await until('the alert', 15000, async () => (await alerts()).length > 0);
  const got = await alerts();
  must(got.length === 1 && got[0].camera === 'yard' && JSON.stringify(got[0].event).includes('Home Assistant: Garage door opened'), `the alerts: ${JSON.stringify(got).slice(0, 400)}`);

  // Its card says what happened, and it can be chosen to be told about.
  await page.goto(`${base}/#recordings`);
  await page.goto(`${base}/#alerts`);
  must(await until('', 15000, async () => /Garage door opened/.test(await page.locator('body').innerText())), 'the alert’s card doesn’t say what happened');
  await shot('alert', page);
  await page.goto(`${base}/#settings/notify`);
  must(await until('', 10000, () => page.locator('th', { hasText: 'Home Assistant events' }).count()), 'no column for the events under Notifications');

  // Private from Home Assistant: not shown, not recorded, and by whom. Back with the button on the picture.
  await page.goto(`${base}/#live`); await page.reload();
  tell('gaze/yard/private/set', 'ON', true);
  await sleep(1500);
  must(topics.get('gaze/yard/private') === 'OFF', 'a kept message made the camera private');
  tell('gaze/yard/private/set', 'ON');
  await until('private', 10000, () => topics.get('gaze/yard/private') === 'ON');
  const msg = page.locator('#dash .tile[data-id=yard] .msg');
  await until('the picture says who', 10000, async () => /Private since .*switched by Home Assistant/.test(await msg.innerText()));
  must(!await records('yard') && await records('drive'), 'the private camera records, or another doesn’t');
  await shot('private', page);
  await msg.locator('.unprivate').click();
  await until('back', 10000, async () => topics.get('gaze/yard/private') === 'OFF' && await records('yard'));

  // By hand, from the camera's menu.
  await page.locator('#dash .tile[data-id=drive]').click({ button: 'right' });
  await page.getByText('Private: not shown, not recorded').click();
  await page.getByRole('button', { name: 'Make private' }).click();
  await until('private by hand', 10000, async () => ((await status('drive')).private_by || {}).by === LOGIN.username);

  // Not for a viewer.
  await ctx.request.post(`${base}/api/users`, { data: { your_password: LOGIN.password, username: 'vera', password: 'viewer-password-1', role: 'viewer', cameras: [] } });
  const other = await browser.newContext();
  must((await other.request.post(`${base}/api/auth/login`, { data: { username: 'vera', password: 'viewer-password-1', remember: false } })).ok(), 'the viewer can’t sign in');
  must((await other.request.post(`${base}/api/cameras/yard/private`, { data: { on: true } })).status() === 403, 'a viewer can make a camera private');
  must((await other.request.post(`${base}/api/auth/tokens`, { data: { name: 'x', password: 'viewer-password-1' } })).status() === 403, 'a viewer can make a token');
  await other.close();

  // The integration's own way: a token that opens only what it needs, and everything over one web socket.
  await page.goto(`${base}/#settings/smarthome`);
  await page.waitForSelector('#f-ha'); must(await page.locator('#f-ha >> text=Not connected').count(), 'connected before it is');
  const { token } = await (await ctx.request.post(`${base}/api/auth/tokens`, { data: { name: 'Home Assistant', password: LOGIN.password, home: true } })).json();
  const as = (p, method = 'GET') => fetch(`${base}${p}`, { method, headers: { Authorization: `Bearer ${token}` } }).then((r) => { r.body && r.body.cancel(); return r.status; });
  must(await as('/api/status') === 200 && await as('/api/streams') === 200, 'the token isn’t good for what it is for');
  for (const [p, m] of [['/api/settings'], ['/api/users'], ['/api/cameras/yard', 'DELETE'], ['/api/recordings', 'DELETE'], ['/api/auth/tokens', 'POST'], ['/api/logs']]) must(await as(p, m) === 403, `${m || 'GET'} ${p} is open to Home Assistant's token`);
  const got2 = { entities: [], values: new Map(), notices: [] };
  const ws = new WebSocket(`${base.replace('http', 'ws')}/api/home/ws`, { headers: { Authorization: `Bearer ${token}` } });
  ws.onmessage = (m) => { const v = JSON.parse(m.data); if (v.entities) got2.entities = v.entities; if (v.topic) got2.values.set(v.topic, v.value); if (v.notice) got2.notices.push(v.notice); };
  await until('the entities', 10000, () => got2.entities.length > 20 && got2.values.get('gaze/yard/private') === 'OFF');
  const e = (camera, key) => got2.entities.find((x) => x.camera === camera && x.key === key);
  must(e('yard', 'private').kind === 'switch' && e('', 'mode').kind === 'select' && e('yard', 'alerts_today').config.at === 'today.alerts', 'an entity isn’t as it should be');
  must(!JSON.stringify(got2.entities).includes('{{'), 'a template is sent to Home Assistant');
  ws.send(JSON.stringify({ phones: true }));
  ws.send(JSON.stringify({ topic: 'gaze/yard/private/set', value: 'ON' }));
  await until('private by the web socket', 10000, () => got2.values.get('gaze/yard/private') === 'ON');
  ws.send(JSON.stringify({ topic: 'gaze/yard/private/set', value: 'OFF' }));
  await until('back by the web socket', 10000, () => got2.values.get('gaze/yard/private') === 'OFF');
  await page.reload();
  await until('the page says that it is connected', 10000, () => page.locator('#f-ha >> text=● Connected').count());
  await shot('integration', page.locator('#f-ha')); await shot('mqtt', page.locator('#f-mqtt'));
  const { notify } = await (await ctx.request.get(`${base}/api/settings`)).json();
  must((await ctx.request.post(`${base}/api/notify/test`, { data: notify })).ok(), 'the test notification doesn’t go');
  await until('the notification', 10000, () => got2.notices.some((n) => n.picture && n.camera && n.message));
  // Without its token it ends.
  const [t] = (await (await ctx.request.get(`${base}/api/auth/tokens`)).json()).filter((x) => x.home);
  await ctx.request.delete(`${base}/api/auth/tokens/${t.id}`);
  await until('the web socket ends with its token', 10000, () => ws.readyState === 3);

  // An administrator limited to one camera gets that one everywhere, not the other's sensors; and it is said why.
  const lim = 'limited-password-1', limited = await ctx.browser().newContext({ ignoreHTTPSErrors: true });
  must((await ctx.request.post(`${base}/api/users`, { data: { username: 'one-camera', password: lim, role: 'admin', cameras: ['drive'], your_password: LOGIN.password } })).ok(), 'the account isn’t made');
  await limited.request.post(`${base}/api/auth/login`, { data: { username: 'one-camera', password: lim } });
  const key = (await (await limited.request.post(`${base}/api/auth/tokens`, { data: { name: 'HA', password: lim, home: true } })).json()).token, auth = { headers: { Authorization: `Bearer ${key}` } };
  const st = await (await fetch(`${base}/api/streams`, auth)).json();
  must(st.cameras.every((c) => c.id === 'drive') && st.limited.account === 'one-camera' && st.limited.cameras >= 1, 'the streams aren’t those of its account');
  const only = [], ws2 = new WebSocket(`${base.replace('http', 'ws')}/api/home/ws`, auth); ws2.onmessage = (m) => only.push(m.data);
  await until('its camera', 10000, () => only.some((m) => m.includes('"entities"')) && only.some((m) => m.includes('gaze/drive/private')));
  ws2.send(JSON.stringify({ topic: 'gaze/yard/private/set', value: 'ON' }));
  await page.reload(); await page.waitForSelector('#f-ha .warnc'); await shot('limited', page.locator('#f-ha'));
  await sleep(2500);
  must(!only.some((m) => /yard/i.test(m)), 'it is told of a camera that its account doesn’t see');
  must(!(await (await ctx.request.get(`${base}/api/status`)).json()).cameras.find((c) => c.id === 'yard').private_by, 'it makes a camera private that its account doesn’t see');
  await ctx.request.put(`${base}/api/users/one-camera`, { data: { cameras: [], your_password: LOGIN.password } });
  await until('the web socket starts anew with the new rights', 10000, () => ws2.readyState === 3);
  must(!(await (await fetch(`${base}/api/streams`, auth)).json()).limited, 'still limited');
  await limited.close();
});
