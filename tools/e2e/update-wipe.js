// After an update the page wipes what this browser kept for GAZE and signs it out (`wipeAfterUpdate` in app.js,
// `auth_wipe` in web/accounts.rs): a browser that never ran GAZE only records the build; one that last ran another build
// loses its storage, cookies and sign-in, keeps its address, and still learns which version it came from (What's
// new); a reload afterwards doesn't wipe again; the endpoint refuses a call without the page's header.
//
//   cargo build && node tools/e2e/update-wipe.js          # about 10 s
const { fail, problems, sleep, test } = require('./common');

test('update wipe', {}, async ({ base, ctx, page }) => {
  const signedIn = async () => !!(await (await ctx.request.get(`${base}/api/auth/state`)).json()).user;
  await page.goto(`${base}/#alerts`);
  await sleep(2500);
  const build = await page.evaluate(() => document.documentElement.dataset.build);
  if (!build) fail('the page has no data-build');
  if ((await page.evaluate(() => localStorage.getItem('gaze-build'))) !== build) fail('a new browser did not record the build');
  if (!(await signedIn())) fail('a new browser was signed out');
  // As if the browser last ran an older version.
  await page.evaluate(() => {
    localStorage.setItem('gaze-build', '0.0.1'); localStorage.setItem('nvr-seen-version', '"0.0.1"'); localStorage.setItem('nvr-theme', '"light"');
    sessionStorage.setItem('left', '1'); document.cookie = 'leftover=1; Path=/';
  });
  await page.reload();
  await sleep(4000);
  // (Its script stops there on purpose, with an error that says so.)
  const stopped = problems.findIndex((p) => p.includes('clearing this browser'));
  if (stopped < 0) fail('the page went on while its data was being wiped'); else problems.splice(stopped, 1);
  const st = await page.evaluate(() => ({ url: location.href, build: localStorage.getItem('gaze-build'), seen: localStorage.getItem('nvr-seen-version'), theme: localStorage.getItem('nvr-theme'), sess: sessionStorage.length, cookie: document.cookie }));
  if (st.build !== build) fail('the build was not recorded after the wipe: ' + st.build);
  if (st.theme !== null || st.sess || st.cookie) fail('something was left after the wipe: ' + JSON.stringify(st));
  if (st.seen !== '"0.0.1"') fail('the version it came from was lost: ' + st.seen);
  if (!st.url.endsWith('/#alerts')) fail('the address was not kept: ' + st.url);
  if (await signedIn()) fail('still signed in after the wipe');
  await page.reload();
  await sleep(2000);
  if ((await page.evaluate(() => localStorage.getItem('gaze-build'))) !== build || page.url().includes('wiped')) fail('a second reload wiped again');
  if ((await fetch(`${base}/api/auth/wipe`, { method: 'POST' })).status !== 403) fail('the wipe endpoint answered without the page\'s header');
  const r = await fetch(`${base}/api/auth/wipe`, { method: 'POST', headers: { 'x-gaze-wipe': '1' } });
  if (r.status !== 200 || !(r.headers.get('clear-site-data') || '').includes('storage')) fail('the wipe endpoint did not ask the browser to clear its data');
});
