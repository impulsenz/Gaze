// After an update the page wipes what this browser kept for GAZE and signs it out (`wipeAfterUpdate` in app.js,
// `auth_wipe` in web/accounts.rs): a browser that never ran GAZE only records the build; one that last ran another build
// loses its storage, cookies and sign-in, keeps its address, and still learns which version it came from (What's
// new); a reload afterwards doesn't wipe again; the endpoint refuses a call without the page's header.
// Needs Node and Playwright; `cargo build` first.
const { chromium } = require('playwright');
const { spawn, execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const BIN = process.env.GAZE_BIN || path.join(__dirname, '..', '..', 'target', 'debug', process.platform === 'win32' ? 'nvr.exe' : 'nvr');
const PORT = process.env.GAZE_PORT || '18198';
const BASE = `http://127.0.0.1:${PORT}`;
const fail = (m) => { console.error('FAIL: ' + m); process.exitCode = 1; };
(async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-wipe-'));
  // Not offered the watchdog (as if its "Don't ask me again" was ticked): its box would cover the page.
  fs.mkdirSync(path.join(dir, 'nvr-data'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), '');
  fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nlisten = "127.0.0.1:${PORT}"\nhttps_port = 0\n`);
  const server = spawn(BIN, ['--dir', dir], { stdio: ['ignore', 'pipe', 'pipe'] });
  // (On Windows the ffmpeg programs GAZE started are ended with it: left running, they keep its folder in use.
  // Only while it runs: a finished program's number can be given to another.)
  const stop = () => { try { if (server.exitCode === null && server.signalCode === null) { if (process.platform === 'win32') execFileSync('taskkill', ['/pid', String(server.pid), '/t', '/f'], { stdio: 'ignore' }); else server.kill(); } } catch {} };
  process.on('exit', stop);
  for (let i = 0; i < 60; i++) { try { if ((await fetch(`${BASE}/api/auth/state`)).ok) break; } catch {} await new Promise((r) => setTimeout(r, 500)); }
  const browser = await chromium.launch();
  const ctx = await browser.newContext();
  const login = { data: { username: 'admin', password: 'smoke-test-password-1' } };
  await ctx.request.post(`${BASE}/api/auth/setup`, login);
  await ctx.request.post(`${BASE}/api/auth/login`, login);
  const signedIn = async () => !!(await (await ctx.request.get(`${BASE}/api/auth/state`)).json()).user;
  const page = await ctx.newPage();
  const errs = [];
  page.on('pageerror', (e) => errs.push(e.message));
  await page.goto(`${BASE}/#alerts`);
  await page.waitForTimeout(2500);
  const build = await page.evaluate(() => document.documentElement.dataset.build);
  if (!build) fail('the page has no data-build');
  if ((await page.evaluate(() => localStorage.getItem('gaze-build'))) !== build) fail('a new browser did not record the build');
  if (!(await signedIn())) fail('a new browser was signed out');
  if (errs.length) fail('errors on a new browser: ' + errs.join('; '));
  // As if the browser last ran an older version.
  await page.evaluate(() => {
    localStorage.setItem('gaze-build', '0.0.1'); localStorage.setItem('nvr-seen-version', '"0.0.1"'); localStorage.setItem('nvr-theme', '"light"');
    sessionStorage.setItem('left', '1'); document.cookie = 'leftover=1; Path=/';
  });
  await page.reload();
  await page.waitForTimeout(4000);
  const st = await page.evaluate(() => ({ url: location.href, build: localStorage.getItem('gaze-build'), seen: localStorage.getItem('nvr-seen-version'), theme: localStorage.getItem('nvr-theme'), sess: sessionStorage.length, cookie: document.cookie }));
  if (st.build !== build) fail('the build was not recorded after the wipe: ' + st.build);
  if (st.theme !== null || st.sess || st.cookie) fail('something was left after the wipe: ' + JSON.stringify(st));
  if (st.seen !== '"0.0.1"') fail('the version it came from was lost: ' + st.seen);
  if (!st.url.endsWith('/#alerts')) fail('the address was not kept: ' + st.url);
  if (await signedIn()) fail('still signed in after the wipe');
  await page.reload();
  await page.waitForTimeout(2000);
  if ((await page.evaluate(() => localStorage.getItem('gaze-build'))) !== build || page.url().includes('wiped')) fail('a second reload wiped again');
  if ((await fetch(`${BASE}/api/auth/wipe`, { method: 'POST' })).status !== 403) fail('the wipe endpoint answered without the page\'s header');
  const r = await fetch(`${BASE}/api/auth/wipe`, { method: 'POST', headers: { 'x-gaze-wipe': '1' } });
  if (r.status !== 200 || !(r.headers.get('clear-site-data') || '').includes('storage')) fail('the wipe endpoint did not ask the browser to clear its data');
  await browser.close();
  // (The server is still writing its data folder until it has exited.)
  await new Promise((r) => { server.once('exit', r); stop(); setTimeout(r, 5000); });
  try { fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }); } catch { /* still in use as GAZE stops: leave the temp folder */ }
  if (!process.exitCode) console.log('update wipe e2e ok');
})().catch((e) => { fail(e.message); process.exit(1); });
