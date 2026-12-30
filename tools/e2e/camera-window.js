// The camera window keeps what it is given: a camera with an unusual value in every setting is opened and saved, and
// nothing about it changes, also not what the window doesn't show (its rule for deep storage, the times for parcels).
// A clone has all of it, and the pages that change one thing leave the rest. "Copy from another camera" fills in the
// same settings as "Copy to other cameras" copies on the server, and changes nothing before the camera is saved.
// No camera is needed.
//
//   cargo build && node tools/e2e/camera-window.js        # GAZE_BIN, GAZE_PORT (18198)
const { chromium } = require('playwright');
const { spawn, execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const ROOT = path.join(__dirname, '..', '..');
const BIN = process.env.GAZE_BIN || path.join(ROOT, 'target', 'debug', process.platform === 'win32' ? 'nvr.exe' : 'nvr');
const PORT = process.env.GAZE_PORT || '18198';
const BASE = `http://127.0.0.1:${PORT}`;
const problems = [];
// Where two camera settings differ: ["detect.fps: 3 → 5", …]
const differ = (a, b, at = '') => {
  if (a && b && typeof a === 'object' && typeof b === 'object' && !Array.isArray(a) && !Array.isArray(b))
    return [...new Set([...Object.keys(a), ...Object.keys(b)])].flatMap((k) => differ(a[k], b[k], at ? `${at}.${k}` : k));
  return JSON.stringify(a) === JSON.stringify(b) ? [] : [`${at}: ${JSON.stringify(a)} → ${JSON.stringify(b)}`];
};

// No setting as it is in a new camera. (What the program adds later is found by `untouched` below.)
const UNUSUAL = {
  enabled: false, url: 'rtsp://me:pw@10.0.0.9:8554/my/main', live_url: 'rtsp://me:pw@10.0.0.9:8554/my/sub', brand: 'reolink', rtsp_transport: 'udp',
  record_mode: 'sub_plus_events', schedule_enabled: true, schedule: { days: [1, 3], start: '06:10', end: '21:40' }, record_audio: false, live_sound: false,
  talk: true, talk_url: 'rtsp://me:pw@10.0.0.9:8554/speaker', talk_chime: false, transcode: true, record_fps: 12, segment_seconds: 900, retention_days: 33, max_storage_gb: 77.5,
  timeline_copy: false, dewarp: { enabled: true, lens: 200, yaw: 20, pitch: -10, width: 80 }, sound: { enabled: true, kinds: ['glass', 'dog'], sensitivity: 3 },
  stream_live: true, stream_url: 'rtmp://127.0.0.1:1/live2/abcd', stream_saved: [{ service: 'twitch', stream_url: 'rtmp://live.twitch.tv/app/efgh' }],
  privacy: [[0.1, 0.1, 0.25, 0.25]], privacy_modes: ['home'], archive_mode: 'custom', archive_after_hours: 77, archive_retention_days: 222, onvif_events: true, onvif_motion: true, set_clock: true, rotate: 180,
  zones: [{ name: 'Gate', kind: 'line', points: [[0.1, 0.2], [0.8, 0.9]], objects: ['person'], required: true, loiter_seconds: 0, direction: 'in', distance_m: 0 }],
  detect: { motion: true, mask: '160x90:10,5,14385', min_contrast: 31, min_object_px: 444, make_time_ms: 900, min_travel_px: 60, ai: true, objects: ['person'], min_confidence: 0.55, confidence: { person: 0.45 }, trigger: 'motion',
    pre_seconds: 7, post_seconds: 21, join_seconds: 99, fps: 4, ai_interval: 0.9, ignore_parked: false, ignore_animals: false, ignore_pets: true, ai_ignores_mask: false,
    parked_seconds: 88, parked_objects: ['vehicle', 'dog'], packages: true, package_mask: '160x90:500,9,13891', package_left_seconds: 44, package_taken_seconds: 55 },
  osd: { custom: true, show_name: false, name_corner: 'tr', show_clock: false, clock_corner: 'bl', clock_format: 'DD/MM/YYYY HH:mm:ss', show_status: false, status_corner: 'br', show_detections: false,
    detections_corner: 'bc', show_states: false, states_corner: 'tc', show_fps: true, fps_corner: 'ml', text: 'North side', text_corner: 'mr' },
  view: { grid_fps: 5, hd_fps: 15 }, mode_use: { night: 'private' },
  ptz: { enabled: true, host: '10.0.0.99', port: 8123, username: 'mover', password: 'move-pw', speed: 0.7, invert_pan: true, invert_tilt: true, patrol: ['1', '2'], patrol_seconds: 44, roam: false, follow: true,
    follow_objects: ['vehicle'] },
};

(async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-window-'));
  // Not offered the watchdog (as if its "Don't ask me again" was ticked): its box would cover the page.
  fs.mkdirSync(path.join(dir, 'nvr-data'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), '');
  const cam = (id) => `\n[[cameras]]\nid = "${id}"\nname = "${id}"\nenabled = false\nurl = "rtsp://127.0.0.1:1/${id}"\n`;
  fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nlisten = "127.0.0.1:${PORT}"\nhttps_port = 0\n[hardware]\nauto = false\nencoder = "libx264"\nhwaccel = "none"\n` + ['plain', 'special', 'by-server', 'by-page', 'twin', 'twin-2'].map(cam).join('').replace('name = "twin-2"', 'name = "twin"'));
  const server = spawn(BIN, ['--dir', dir], { stdio: 'ignore' });
  // (On Windows the ffmpeg programs GAZE started are ended with it: left running, they keep its folder in use.
  // Only while it runs: a finished program's number can be given to another.)
  const stop = () => { try { if (server.exitCode === null && server.signalCode === null) { if (process.platform === 'win32') execFileSync('taskkill', ['/pid', String(server.pid), '/t', '/f'], { stdio: 'ignore' }); else server.kill(); } } catch { /* already gone */ } };
  process.on('exit', stop);
  for (let i = 0; ; i++) {
    try { if ((await fetch(`${BASE}/api/auth/state`)).ok) break; } catch {}
    if (i > 60) { console.error('GAZE did not start'); stop(); process.exit(2); }
    await new Promise((r) => setTimeout(r, 500));
  }
  const browser = await chromium.launch();
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  const req = ctx.request;
  await req.post(`${BASE}/api/auth/setup`, { data: { username: 'admin', password: 'window-test-password-1' } });
  const camera = async (id) => (await (await req.get(`${BASE}/api/cameras`)).json()).find((c) => c.id === id);
  const put = async (id, c) => { const r = await req.put(`${BASE}/api/cameras/${id}`, { data: c }); if (!r.ok()) throw new Error(`${id} not saved: ${await r.text()}`); };
  // (Two settings are written out by the window: roaming that was never chosen, and what is followed when nothing is.)
  const means = (c) => ({ ...c, ptz: { ...c.ptz, roam: c.ptz.roam ?? c.ptz.patrol.length > 0, follow_objects: c.ptz.follow_objects.length ? c.ptz.follow_objects : ['person'] } });
  const check = (what, before, after) => { const d = differ(means(before), means(after)); if (d.length) problems.push(`${what}:\n     ${d.join('\n     ')}`); };

  const plain = await camera('plain');
  await put('special', { ...UNUSUAL, storage_dir: path.join(dir, 'another place') });
  const special = await camera('special');
  // Every setting is another one than in a new camera: this test would miss what it doesn't change. (Both are switched
  // off, the AI needs the detection of movement, and the resolution isn't shown any more: PB-1 in docs/TECH-DEBT.md.)
  const usual = (a, b, at = '') => Object.keys(a).flatMap((k) => a[k] && typeof a[k] === 'object' && !Array.isArray(a[k]) ? usual(a[k], b[k] || {}, `${at}${k}.`) : JSON.stringify(a[k]) === JSON.stringify(b[k]) ? [`${at}${k}`] : []);
  const missed = usual(plain, special).filter((k) => !['enabled', 'detect.motion'].includes(k));
  if (missed.length) problems.push(`this test has to change these too (UNUSUAL): ${missed.join(', ')}`);

  const page = await ctx.newPage();
  page.setDefaultTimeout(10000);
  page.on('pageerror', (e) => problems.push('script error: ' + e.message));
  await page.goto(`${BASE}/#settings/cameras`);
  await page.waitForSelector('#scan-cams');
  const open = async (id, clone) => {
    // (With the settings as they are now: this test also changes them outside the page.)
    await page.evaluate(async ([i, c]) => { camDirty = false; closeCameraDialog(); await loadSettings(); return openCameraDialog(i, c); }, [id, clone]);
    await page.waitForSelector('#q-brand option:nth-child(20)', { state: 'attached' });
  };
  const save = async () => { await page.click('#c-save-stay'); await page.waitForFunction(() => $('c-save-stay').textContent === 'Save' && !$('c-save-stay').disabled); };

  for (const [id, before] of [['special', special], ['plain', plain]]) {
    await open(id);
    await save();
    check(`${id}: opened and saved, and it has changed`, before, await camera(id));
  }

  // Private at night no more.
  await open('special');
  await page.evaluate(() => { $('c-use-night').value = ''; $('c-use-night').dispatchEvent(new Event('change', { bubbles: true })); });
  await save();
  check('as always at night again', { ...special, mode_use: undefined }, await camera('special'));
  await put('special', { mode_use: special.mode_use });

  // Changed somewhere else while the window is open: what the window doesn't show is as it was set there.
  await open('special');
  await put('special', { archive_after_hours: 78 });
  await save();
  check('changed elsewhere while its window was open', { ...special, archive_after_hours: 78 }, await camera('special'));

  // The pages that change one thing of a camera leave the rest: its rule for deep storage, its folder, its parcel spot.
  const page_of = async (s) => { await page.evaluate((h) => { camDirty = false; closeCameraDialog(); location.hash = h; }, '#settings/' + s); };
  let now = { ...special, archive_after_hours: 78 };
  const changed = async (what, more) => {
    now = { ...now, ...more, detect: { ...now.detect, ...more.detect } };
    for (let i = 0; i < 50 && differ(means(now), means(await camera('special'))).length; i++) await page.waitForTimeout(100);
    check(what, now, await camera('special'));
  };
  await page_of('storage');
  await page.selectOption('.stor-cam[data-id="special"] .sc-mode', 'off');
  await changed('Deep storage: kept on this disk', { archive_mode: 'off' });
  await page.selectOption('.stor-cam[data-id="special"] .sc-mode', 'custom');
  await changed('Deep storage: a rule of its own', { archive_mode: 'custom' });
  await page.click('.stor-cam[data-id="special"] [data-reset]');
  await page.click('dialog[open] button:has-text("Leave them")');
  await changed('its folder back to the usual one', { storage_dir: '' });
  await page_of('parcels');
  await page.click('.pkg-chip[data-id="special"]');
  // (The page notes what is saved when it has drawn itself: a test types faster than that.)
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  await page.fill('#pk-left', '50');
  await page.click('#sb-save');
  await changed('Parcels', { detect: { package_left_seconds: 50 } });

  // A clone has all of it, but for the presets it moves between: those are the other camera's own.
  await open('special', true);
  await save();
  const clone = await camera('special-copy');
  if (!clone) problems.push('the clone was not saved: ' + JSON.stringify((await (await req.get(`${BASE}/api/cameras`)).json()).map((c) => c.id)));
  else check('a clone', { ...now, id: clone.id, name: clone.name, folder: clone.folder, ptz: { ...special.ptz, patrol: [] } }, clone);

  // Copying from another camera, group by group: here filled in and saved, there copied by the server.
  await put('special', { ...UNUSUAL, ptz: { ...UNUSUAL.ptz, patrol: [] } });
  const own = ({ id, name, url, live_url, folder, ...rest }) => rest;
  const fill = async (parts) => {
    await page.click('#c-copy-from');
    await page.check('.copy-dlg .cp-cams input[value="special"]');
    for (const box of await page.$$('.copy-dlg .cp-parts input')) await box.setChecked(parts.includes(await box.getAttribute('value')));
    await page.click('.copy-dlg [data-k=go]');
    await page.waitForSelector('.copy-dlg', { state: 'detached' });
  };
  const groups = await page.evaluate(() => COPY_PARTS.map(([k]) => k));
  const by_server = async (parts) => { const r = await req.post(`${BASE}/api/cameras/special/copy`, { data: { to: ['by-server'], parts } }); if (!r.ok()) throw new Error(await r.text()); return camera('by-server'); };
  const reset = async () => { for (const id of ['by-server', 'by-page']) await put(id, { ...plain, id, name: id, url: `rtsp://127.0.0.1:1/${id}` }); };
  for (const what of [...groups, 'osd not in use']) {
    // (The display settings of a camera that follows the common ones are kept, for when it no longer does.)
    if (what === 'osd not in use') await put('special', { osd: { ...UNUSUAL.osd, custom: false } });
    await reset();
    const parts = [what.split(' ')[0]], before = await camera('by-page');
    await open('by-page');
    await fill(parts);
    check(`${what}: filled in from another camera, not saved yet`, before, await camera('by-page'));
    await save();
    const there = await by_server(parts);
    if (!differ(own(before), own(there)).length) problems.push(`${what}: the server copied nothing`);
    check(`${what}: filled in from another camera (page) is not what is copied to one (server)`, own(there), own(await camera('by-page')));
  }
  // A new camera begins with everything ticked.
  await open(null);
  await page.fill('#c-name', 'brand new');
  await page.fill('#c-url', 'rtsp://127.0.0.1:1/new');
  await page.click('#c-copy-from');
  if (await page.locator('.copy-dlg .cp-parts input:not(:checked)').count()) problems.push('a new camera: not everything is ticked at first');
  await page.click('.copy-dlg [data-k=cancel]');
  await fill(groups);
  await save();
  await reset();
  const { brand, enabled, ...copied } = own(await by_server(groups)), fresh = await camera('brand-new');
  if (!fresh) problems.push('the new camera was not saved');
  else { const { brand: b, enabled: e, ...rest } = own(fresh); check('a new camera with all of another one\'s settings', copied, rest); }

  // Two cameras can't have one name: said while it's typed, not saved, and refused by the server too. Two that had one
  // before that (an older version) go on, and can be saved.
  await open('plain');
  await page.fill('#c-name', ' Special ');
  if (!/already called “special”/.test(await page.locator('#c-name-err').innerText())) problems.push('a name that is taken: not said while it is typed');
  await page.click('#c-save-stay');
  if (!/already called/.test(await page.locator('#c-err').innerText()) || (await camera('plain')).name !== 'plain') problems.push('a name that is taken was saved, or it isn\'t said that it wasn\'t');
  if (process.env.SHOT) await page.screenshot({ path: process.env.SHOT });
  await page.fill('#c-name', 'Plain');
  await save();
  if ((await camera('plain')).name !== 'Plain') problems.push('its own name in capitals was not saved');
  const again = await req.post(`${BASE}/api/cameras`, { data: { name: 'SPECIAL', url: 'rtsp://127.0.0.1:1/z' } });
  if (again.status() !== 400) problems.push(`the server took a second camera called special (${again.status()})`);
  await open('twin-2');
  await page.fill('#c-url', 'rtsp://127.0.0.1:1/changed');
  await save();
  if ((await camera('twin-2')).url !== 'rtsp://127.0.0.1:1/changed') problems.push('one of two that had the same name before can\'t be saved');
  await open('special', true);
  if (await page.inputValue('#c-name') !== 'special (copy) 2') problems.push(`a second clone is called "${await page.inputValue('#c-name')}"`);

  for (const p of problems) console.error('FAIL: ' + p);
  await browser.close();
  await new Promise((r) => { server.once('exit', r); stop(); setTimeout(r, 5000); });
  try { fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }); } catch { /* still in use as GAZE stops: leave the temp folder */ }
  if (problems.length) process.exit(1);
  console.log('camera window e2e ok');
})().catch((e) => { console.error('FAIL: ' + e.message); process.exit(1); });
