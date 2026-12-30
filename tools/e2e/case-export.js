// Evidence export, end to end: a case with an H.265 clip (what many cameras record, and Chrome can't play) is
// exported with and without "play in any web browser"; the review page is opened from the extracted folder and the
// video must play in the first, and say why it can't in the second.
//
//   cargo build && node tools/e2e/case-export.js          # about 10 s, needs ffmpeg (with libx265) and Python 3
const { WIN, cam, fail, ffmpeg, recording, sleep, test } = require('./common');
const { execFileSync } = require('child_process');
const fs = require('fs'), path = require('path');
const { pathToFileURL } = require('url');
const start = Date.now() - 10 * 60000;
function files(dir) {
  const film = path.join(dir, 'film.mp4');
  ffmpeg('-f', 'lavfi', '-i', 'testsrc2=size=320x180:rate=10', '-t', '6', '-c:v', 'libx265', '-pix_fmt', 'yuv420p', '-tag:v', 'hvc1', film);
  recording(path.join(dir, 'recordings', 'front'), 'front', film, start, start + 8000);
}

test('case export', { toml: cam('front'), files, view: { width: 1300, height: 800 } }, async ({ dir, base, ctx }) => {
  const c = await (await ctx.request.post(`${base}/api/cases`, { data: { name: 'Codec test', notes: '' } })).json();
  const it = await ctx.request.post(`${base}/api/cases/${c.id}/items`, { data: { kind: 'clip', camera: 'front', from: new Date(start + 1000), to: new Date(start + 6000), title: 'Clip' } });
  if (!it.ok()) throw new Error('adding the clip: ' + (await it.text()));
  const run = async (form, label) => {
    // The export is a background job (System → Tasks); its ZIP appears in Downloads when it is ready.
    const st = await ctx.request.post(`${base}/api/cases/${c.id}/export`, { data: form });
    if (!st.ok()) { fail(label + ': export ' + st.status() + ' ' + (await st.text())); return null; }
    const { id } = await st.json();
    let d = null;
    for (let i = 0; i < 240; i++) {
      d = ((await (await ctx.request.get(`${base}/api/downloads`)).json()).downloads || []).find((x) => x.id === id);
      if (!d || d.state !== 'making') break;
      await sleep(500);
    }
    if (!d || d.state !== 'ready') { fail(label + ': export ' + (d ? d.state + ' ' + (d.error || '') : 'missing from Downloads')); return null; }
    const r = await ctx.request.get(`${base}/api/downloads/${id}`, { timeout: 120000 });
    if (!r.ok()) { fail(label + ': download ' + r.status()); return null; }
    const out = path.join(dir, label);
    fs.mkdirSync(out);
    fs.writeFileSync(out + '.zip', await r.body());
    execFileSync(WIN ? 'python' : 'python3', ['-I', '-c', 'import zipfile,sys; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])', out + '.zip', out]);
    return out;
  };
  const check = async (out, label, expectPlay) => {
    const files = fs.readdirSync(out, { recursive: true });
    const web = files.filter((n) => /\.web\.mp4$/.test(n));
    if (expectPlay !== web.length > 0) fail(`${label}: browser copy ${web.length ? 'present' : 'missing'}`);
    const page = await ctx.newPage();
    await page.goto(pathToFileURL(path.join(out, 'Start Here.html')).href);
    await page.click('.card');
    await sleep(2500);
    const st = await page.evaluate(() => { const v = document.querySelector('#screen video'); return v ? { w: v.videoWidth, ready: v.readyState, err: !!v.error, note: !!document.querySelector('.noplay') } : null; });
    console.log(label, JSON.stringify(st), 'files:', files.filter((n) => /\.mp4$/.test(n)).join(', '));
    if (!st) fail(label + ': no video element');
    else if (expectPlay && !(st.w > 0 && !st.err)) fail(label + ': the video did not play ' + JSON.stringify(st));
    else if (!expectPlay && !st.note) fail(label + ': no explanation shown for a video that cannot play ' + JSON.stringify(st));
    await page.close();
  };
  const a = await run({ playable: true }, 'with-copy'); if (a) await check(a, 'with copy', true);
  const b = await run({}, 'original-only'); if (b) await check(b, 'original only', false);
});
