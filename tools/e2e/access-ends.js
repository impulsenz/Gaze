// What is open ends with the access it was opened with: live video and sound, the page's status, the private links.
//
// - From outside: every kind of live connection is opened with a sign-in, an API token or a private link; then that
//   access is taken away in every way there is. It has to end at once, and everybody else's has to go on.
// - In a browser: the sign-in screen comes up (in front of windows and full-screen pictures), nothing is asked for or
//   connected while it is up, and after signing in again every window carries on. A new password chosen in the page
//   doesn't bring it up.
//
//   cargo build && node tools/e2e/access-ends.js          # GAZE_BIN, GAZE_PORT (18197); about a minute, no camera needed
const { chromium } = require('playwright');
const { spawn, execFileSync } = require('child_process');
const fs = require('fs');
const http = require('http');
const os = require('os');
const path = require('path');
const BIN = process.env.GAZE_BIN || path.join(__dirname, '..', '..', 'target', 'debug', process.platform === 'win32' ? 'nvr.exe' : 'nvr');
const PORT = +(process.env.GAZE_PORT || 18197);
const BASE = `http://127.0.0.1:${PORT}`;
const PW = 'access-test-password-1';
const problems = [];
const must = (ok, what) => { if (!ok) problems.push(what); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
/** Waits until `f` gives something true (or the time is up: false). */
async function until(ms, f) { for (const t = Date.now(); Date.now() - t < ms; await sleep(100)) if (await f()) return true; return false; }

/** A request; `as`: {cookie} or {token}. Gives {status, json, cookie}. */
async function ask(method, url, as = {}, body) {
  const headers = { ...(as.cookie && { Cookie: as.cookie }), ...(as.token && { Authorization: 'Bearer ' + as.token }), ...(body && { 'Content-Type': 'application/json' }) };
  const r = await fetch(`${BASE}/${url}`, { method, headers, body: body && JSON.stringify(body), signal: AbortSignal.timeout(20000) });
  const set = (r.headers.get('set-cookie') || '').split(';')[0];
  return { status: r.status, json: await r.json().catch(() => null), cookie: set || null };
}
const good = async (...a) => { const r = await ask(...a); if (r.status >= 300) throw new Error(`${a[0]} ${a[1]}: ${r.status} ${JSON.stringify(r.json)}`); return r; };
const signIn = async (username, password = PW) => ({ cookie: (await good('POST', 'api/auth/login', {}, { username, password, remember: false })).cookie });

/** Opens something that goes on, a WebSocket or an endless answer, and watches whether it ends. */
function open(url, as = {}) {
  const socket = /\/(video|ws|talk)(\?|$)/.test(url);
  const headers = { ...(as.cookie && { Cookie: as.cookie }), ...(as.token && { Authorization: 'Bearer ' + as.token }) };
  if (socket) Object.assign(headers, { Connection: 'Upgrade', Upgrade: 'websocket', 'Sec-WebSocket-Version': '13', 'Sec-WebSocket-Key': 'R0FaRSBhY2Nlc3MgdGVzdA==' });
  const it = { url, open: false, status: 0, ended: null };
  it.ready = new Promise((ready) => {
    const q = http.request(`${BASE}/${url}`, { headers, agent: false });
    const on = (s) => { it.open = true; s.on('close', () => { it.open = false; it.ended = Date.now(); }).on('error', () => {}); s.resume(); it.close = () => s.destroy(); ready(it); };
    q.on('upgrade', (r, s) => { it.status = r.statusCode; on(s); });
    q.on('response', (r) => { it.status = r.statusCode; if (r.statusCode === 200) on(r); else { r.resume(); ready(it); } });
    q.on('error', () => ready(it));
    q.end();
  });
  return it.ready;
}

(async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-access-'));
  fs.mkdirSync(path.join(dir, 'nvr-data'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), ''); // (its offer would cover the page)
  // Two cameras that can't be reached: what is open to them stays open, waiting for a picture.
  const cam = (id) => `\n[[cameras]]\nid = "${id}"\nname = "${id}"\nurl = "rtsp://127.0.0.1:9/${id}"\nrecord_mode = "off"\n`;
  // (With the video encoder chosen: finding the best one restarts the cameras once, after a first start, and what is open to them.)
  fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nlisten = "127.0.0.1:${PORT}"\nhttps_port = 0\n[hardware]\nauto = false\nencoder = "libx264"\nhwaccel = "none"\n${cam('front')}${cam('back')}`);
  const server = spawn(BIN, ['--dir', dir], { stdio: 'ignore' });
  // (On Windows the programs GAZE started are ended with it: left running, they keep its folder in use.
  // Only while it runs: a finished program's number can be given to another.)
  const stop = () => { try { if (server.exitCode === null && server.signalCode === null) { if (process.platform === 'win32') execFileSync('taskkill', ['/pid', String(server.pid), '/t', '/f'], { stdio: 'ignore' }); else server.kill(); } } catch {} };
  process.on('exit', stop);
  if (!await until(60000, () => fetch(`${BASE}/api/auth/state`).then((r) => r.ok, () => false))) { console.error('GAZE did not start'); stop(); process.exit(2); }
  const admin = { cookie: (await good('POST', 'api/auth/setup', {}, { username: 'admin', password: PW })).cookie };

  // ---- from outside ----
  const live = (as) => [open('api/live/ws?device=desktop', as), open('overview.mjpeg', as), ...['front', 'back'].flatMap((c) => [open(`live/${c}/video?q=main`, as), open(`live/${c}/stream.mjpeg?q=main`, as)])];
  // Somebody else, all the time: nothing of theirs may end.
  await good('POST', 'api/users', admin, { your_password: PW, username: 'wanda', password: PW, role: 'viewer', cameras: [] });
  const wanda = await signIn('wanda');
  const others = await Promise.all([...live(wanda), ...live(admin)]);
  must(others.every((x) => x.open), `not everything opened: ${others.filter((x) => !x.open).map((x) => `${x.url} (${x.status})`).join(', ')}`);

  /** An account with two sign-ins and a token, all it can open open; `how` takes something away; `ends(way, url)`: what must end by that. */
  async function away(what, how, ends, within = 3000) {
    const name = `vera${away.n = (away.n || 0) + 1}`;
    await good('POST', 'api/users', admin, { your_password: PW, username: name, password: PW, role: 'operator', cameras: [] });
    const [one, two] = [await signIn(name), await signIn(name)];
    const { id, token } = (await good('POST', 'api/auth/tokens', one, { name: 'another GAZE', password: PW })).json;
    const all = (await Promise.all([['one', one], ['two', two], ['token', { token }]].map(async ([way, as]) => (await Promise.all(live(as))).map((x) => Object.assign(x, { way }))))).flat();
    must(all.every((x) => x.open), `${what}: not everything opened`);
    await sleep(300);
    must(all.every((x) => x.open), `${what}: something ended before anything was taken away`);
    const at = Date.now();
    await how({ name, one, two, token, id });
    const to = all.filter((x) => ends(x.way, x.url));
    await until(within, () => to.every((x) => !x.open));
    const slow = Math.max(0, ...to.map((x) => (x.ended || 0) - at));
    await sleep(500);
    const still = to.filter((x) => x.open), wrong = all.filter((x) => !x.open && !to.includes(x));
    must(!still.length, `${what}: still open: ${still.map((x) => `${x.url} (${x.way})`).join(', ')}`);
    must(!wrong.length, `${what}: ended too: ${wrong.map((x) => `${x.url} (${x.way})`).join(', ')}`);
    console.log(`  ${still.length || wrong.length ? 'WRONG' : 'ok   '} ${what}: ${to.length} of ${all.length} end${to.length ? ` (the last after ${slow} ms)` : ''}`);
    for (const x of all) if (x.close) x.close();
  }
  const user = (who, change) => good('PUT', `api/users/${who.name}`, admin, { your_password: PW, ...change });
  const everything = () => true, several = (url) => /^(api\/live|overview)/.test(url);
  await away('signed out in one browser', (w) => good('POST', 'api/auth/logout', w.one), (way) => way === 'one');
  await away('a new password, chosen by them', (w) => good('POST', 'api/auth/password', w.one, { current: PW, new: PW + '2' }), (way) => way !== 'token');
  await away('a new password and the tokens removed', (w) => good('POST', 'api/auth/password', w.one, { current: PW, new: PW + '2', remove_tokens: true }), everything);
  await away('a new password, set by an administrator', (w) => user(w, { password: PW + '3' }), (way) => way !== 'token');
  await away('a camera taken away', (w) => user(w, { cameras: ['front'] }), (way, url) => /back/.test(url) || several(url));
  await away('a lower role', (w) => user(w, { role: 'viewer' }), (way, url) => several(url));
  await away('its last day has passed', (w) => user(w, { expires: new Date(Date.now() - 1000).toISOString() }), everything);
  await away('the token removed', (w) => good('DELETE', `api/auth/tokens/${w.id}`, w.one), (way) => way === 'token');
  await away('the account deleted', (w) => good('DELETE', `api/users/${w.name}`, admin, { your_password: PW }), everything);
  await away('nothing taken away (faces, the layout of the page)', async (w) => { await user(w, { faces: false }); await good('PUT', 'api/dashboard?device=desktop', w.one, { tiles: [] }); }, () => false, 0);
  // By the clock, with nothing else changing: it is looked at every 20 s.
  await away('its last day passes', (w) => user(w, { expires: new Date(Date.now() + 1500).toISOString() }), everything, 25000);

  // Accounts are only made, changed or deleted, and a setup imported, with the administrator's own password.
  const names = async () => (await good('GET', 'api/users', admin)).json.map((u) => `${u.username} ${u.role}`).join(', '), before = await names();
  for (const [method, url, body] of [['POST', 'api/users', { username: 'mallory', password: PW, role: 'admin', cameras: [] }], ['PUT', 'api/users/wanda', { role: 'admin' }], ['PUT', 'api/users/wanda', { password: PW + '9' }],
    ['DELETE', 'api/users/wanda', {}], ['DELETE', 'api/users/wanda', null], ['POST', 'api/users/wanda/two-step-off', {}], ['POST', 'api/config/import', {}]]) {
    const r = await ask(method, url, admin, body);
    must(r.status === 400 && /password/.test(r.json.error), `${method} ${url} without the password: ${r.status} ${JSON.stringify(r.json)}`);
  }
  const wrong = await ask('PUT', 'api/users/wanda', admin, { role: 'admin', your_password: 'not-the-password' });
  must(wrong.status === 400 && /isn't your password/.test(wrong.json.error), `with a wrong password: ${wrong.status}`);
  must(await names() === before, `accounts changed without the password: ${await names()}`);
  await good('POST', 'api/users/wanda/two-step-off', admin, { your_password: PW });
  console.log('  ok    other accounts and importing a setup need the administrator\'s password');

  // The private links.
  const keys = async () => (await good('GET', 'api/overview/key', admin)).json;
  const k = await keys(), linked = await Promise.all([open(`overview.mjpeg?k=${k.key}`), open(`live/front/stream.mjpeg?k=${k.cameras.front}`)]);
  must(linked.every((x) => x.open), 'a private link did not open');
  await good('POST', 'api/overview/key', admin);
  must(await until(3000, () => linked.every((x) => !x.open)), 'a private link goes on after a new one was made');
  must((await open(`overview.mjpeg?k=${k.key}`)).status === 401, 'the old private link still opens');
  const k2 = await keys(), again = await open(`live/front/stream.mjpeg?k=${k2.cameras.front}`);
  must(again.open, 'the new private link does not open');
  if (again.close) again.close();
  const gone = others.filter((x) => !x.open);
  must(!gone.length, `somebody else's ended: ${gone.map((x) => x.url).join(', ')}`);
  console.log(`  ${gone.length ? 'WRONG' : 'ok   '} private links renewed; the other accounts' ${others.length} connections went on all the time`);
  for (const x of others) if (x.close) x.close();

  // ---- in a browser ----
  const browser = await chromium.launch();
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  await ctx.request.post(`${BASE}/api/auth/login`, { data: { username: 'admin', password: PW, remember: true } });
  const asked = [];
  const window_ = async (hash) => {
    const p = await ctx.newPage();
    p.on('pageerror', (e) => problems.push(`script error: ${e.message}`));
    p.on('request', (r) => { const u = new URL(r.url()); if (u.pathname !== '/api/auth/state') asked.push(u.pathname); });
    p.on('websocket', (w) => asked.push(new URL(w.url()).pathname));
    await p.goto(`${BASE}/${hash}`);
    await p.waitForFunction(() => typeof Live !== 'undefined' && Live.connected && Live.statusFresh(), null, { timeout: 20000 });
    return p;
  };
  const main = await window_('#live'), second = await window_('?win=test#live');
  const signedOut = (p) => p.evaluate(() => !document.getElementById('auth').hidden);
  const carriesOn = (p) => p.evaluate(() => document.getElementById('auth').hidden && Live.connected && Live.statusFresh() && ![...liveVideos].some((v) => v.asleep) && !Live.noMse.size);
  must(!await signedOut(main) && !await signedOut(second), 'a window opened at the sign-in screen');

  // An account made, changed and deleted in the page: it asks for the password each time.
  const third = await window_('#settings/users');
  const answer = async (what) => { await third.waitForSelector('.ask-dlg input'); must((await third.locator('.ask-dlg .ask-text').innerText()).startsWith('Your password'), `${what}: it doesn't ask for the password`); await third.fill('.ask-dlg input', PW); await third.click('.ask-dlg button.primary'); };
  const row = third.locator('tr[data-u="nora"]');
  await third.fill('#un-name', 'nora'); await third.fill('#un-pass', PW); await third.click('#u-new button.primary');
  await answer('adding'); await row.waitFor();
  await row.locator('.u-role').selectOption('operator'); await row.locator('.u-save').click();
  await answer('changing');
  must(await until(5000, async () => (await names()).includes('nora operator')), 'the change was not saved');
  await sleep(500); await row.locator('.u-del').click();
  await third.locator('dialog [data-k=yes]').click(); await answer('deleting');
  await row.waitFor({ state: 'detached' });
  await third.close();

  // The password is changed in the page: this browser's windows stay signed in and connect again by themselves.
  await main.evaluate(([a, b]) => api('api/auth/password', { method: 'POST', json: { current: a, new: b } }), [PW, PW + '4']);
  let flashed = false;
  await until(5000, async () => { flashed ||= await signedOut(main) || await signedOut(second); return false; });
  must(!flashed, 'a new password chosen in the page brought up the sign-in screen');
  must(await until(4000, async () => await carriesOn(main) && await carriesOn(second)), 'after a new password a window did not connect again');

  // The same, on so slow a line that the windows are at the sign-in screen when the new sign-in arrives.
  for (const p of [main, second]) await p.evaluate(() => showAuth('login'));
  must(await signedOut(main) && await signedOut(second), 'the sign-in screen did not come up');
  await main.evaluate(([a, b]) => api('api/auth/password', { method: 'POST', json: { current: a, new: b } }), [PW + '4', PW + '5']);
  must(await until(8000, async () => await carriesOn(main) && await carriesOn(second)), 'after a new password a window stayed at the sign-in screen');

  // Signed out from elsewhere, with a window open in front and a picture in full screen.
  await main.evaluate(() => { const d = document.createElement('dialog'); d.id = 'in-front'; d.textContent = 'Something open'; document.body.append(d); d.showModal(); });
  await second.evaluate(() => document.querySelector('main').requestFullscreen().catch(() => {}));
  await good('PUT', 'api/users/admin', { cookie: (await signIn('admin', PW + '5')).cookie }, { your_password: PW + '5', password: PW });
  must(await until(8000, async () => await signedOut(main) && await signedOut(second)), 'the sign-in screen did not come up in every window');
  must(await main.evaluate(() => !document.getElementById('in-front').open && document.elementFromPoint(innerWidth / 2, innerHeight / 2).closest('#auth') !== null), 'a window stayed in front of the sign-in screen');
  must(await until(2000, () => second.evaluate(() => !document.fullscreenElement)), 'a full-screen picture stayed in front of the sign-in screen');
  await sleep(1000);
  asked.length = 0;
  await sleep(6000);
  must(!asked.length, `while the sign-in screen is up the page still asks: ${[...new Set(asked)].join(', ')} (${asked.length} times in 6 s)`);
  // Signed in again in one window: every window carries on.
  await main.fill('#auth-user', 'admin'); await main.fill('#auth-pass', PW); await main.click('#auth-go');
  must(await until(8000, async () => await carriesOn(main) && await carriesOn(second)), 'after signing in again a window did not carry on');
  console.log('  browser: sign-in screen, quiet while it is up, every window back after signing in');
  await browser.close();
  stop();
  await sleep(500);
  try { fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 }); } catch {}
  for (const p of problems) console.log('PROBLEM: ' + p);
  console.log(problems.length ? `${problems.length} problem(s)` : 'What is open ends with its access: all right');
  process.exit(problems.length ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(2); });
