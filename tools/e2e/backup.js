// The backup, from the page to a file that arrives: Google Drive and OneDrive (stand-ins for both: GAZE_TEST_CLOUD), a NAS
// over FTP (a small one here), a folder, and rclone where GAZE_TEST_RCLONE names the program.
//
// - Connecting with a code, ticking what to back up and saving; a new alert of a (stand-in) camera arrives, with nothing
//   from before; older ones once that is ticked, only of the ticked cameras and kinds, HD and SD, cut from 24/7
//   recordings where an alert has no clip.
// - Copies older than chosen are deleted there again, but only those, not one backed up by hand (☁), and not sent anew;
//   and no faster than the chosen speed. Where the place is full or has a limit, the oldest make room for new ones.
// - An upload that breaks off goes on; a sign-in that ends early is renewed; a service that is down or full is said on the
//   page, and tried again. After a restart nothing is sent twice.
//
//   cargo build && node tools/e2e/backup.js        (needs ffmpeg; about 4 minutes)
// Options (environment): GAZE_BIN, GAZE_PORT (default 18210; the four after it are used too), GAZE_TEST_RCLONE.
const { chromium } = require('playwright');
const { spawn, spawnSync, execFileSync } = require('child_process');
const crypto = require('crypto');
const fs = require('fs');
const http = require('http');
const net = require('net');
const os = require('os');
const path = require('path');

const WIN = process.platform === 'win32';
const BIN = process.env.GAZE_BIN || path.join(__dirname, '..', '..', 'target', 'debug', WIN ? 'nvr.exe' : 'nvr');
const PORT = +(process.env.GAZE_PORT || 18210);
const [CLOUD, FTP, CAMERA] = [PORT + 1, PORT + 2, PORT + 3];
const BASE = `http://127.0.0.1:${PORT}`;
const STAND_IN = `http://127.0.0.1:${CLOUD}`;
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-backup-'));
const rec = path.join(dir, 'rec');

const began = Date.now();
const say = (m) => console.log(`${String(Math.round((Date.now() - began) / 1000)).padStart(4)} s  ${m}`);
const sleep = (s) => new Promise((r) => setTimeout(r, s * 1000));
const must = (ok, m) => { if (!ok) throw new Error(m); };
async function until(what, secs, f) {
  for (const t = Date.now(); Date.now() - t < secs * 1000; await sleep(0.3)) {
    const r = await Promise.resolve().then(f).catch(() => null);
    if (r) return r;
  }
  throw new Error(`${what}: not within ${secs} s`);
}

// ---- stand-ins for Google Drive and OneDrive ----

const cloud = { files: new Map(), sessions: new Map(), n: 0, tokens: new Set(), asked: 0, uploads: 0, down: false, cut: 0, free: 5e9, wrong: [] };
const md5 = (b) => crypto.createHash('md5').update(b).digest('hex');
/** How big a file is said to be (`big`: a stand-in for one of some GB). */
const bytes = (f) => f.big || f.data.length;
/** Delete a file: its room is free again. */
const drop = (f) => { cloud.free += bytes(f); cloud.files.delete(f.id); };
const newId = () => `id${++cloud.n}`;
const names3 = () => ['google', 'onedrive'].map((s) => [...there(s).keys()].join(', ')).join(' | ');
/** Everything there, by path: "GAZE/Front door/2026-12-27/ev-1.mp4" (OneDrive: without the first part). */
function there(service) {
  const at = (f) => (f.parent ? `${at(cloud.files.get(f.parent))}/${f.name}` : f.name);
  return new Map([...cloud.files.values()].filter((f) => f.service === service && !f.folder).map((f) => [at(f), f.data]));
}
function services() {
  http.createServer((q, r) => {
    const parts = [];
    let had = 0;
    const url = new URL(q.url, STAND_IN);
    const say2 = (code, v, headers = {}) => { const t = v === undefined ? '' : JSON.stringify(v); r.writeHead(code, { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(t), ...headers }); r.end(t); };
    if (cloud.down) return q.socket.destroy();
    const session = cloud.sessions.get(url.pathname.split('/session/')[1]);
    const range = /bytes (\d+)-(\d+)\/(\d+)/.exec(q.headers['content-range'] || '');
    q.on('data', (d) => {
      parts.push(d); had += d.length;
      // Broken off in the middle: what came so far is kept, in steps of 256 KB.
      if (session && range && cloud.cut > 0 && had >= Math.min(+q.headers['content-length'] / 2, 300000)) {
        cloud.cut--;
        session.data = Buffer.concat([session.data, Buffer.concat(parts).subarray(0, had - (had % 262144))]);
        q.removeAllListeners('data'); q.socket.destroy();
      }
    });
    q.on('error', () => {});
    q.on('end', () => {
      const body = Buffer.concat(parts), p = url.pathname, form = new URLSearchParams(body.toString());
      if (session) {
        const google = session.service === 'google', partly = () => (google ? say2(308, undefined, session.data.length ? { Range: `bytes=0-${session.data.length - 1}` } : {})
          : say2(q.method === 'GET' ? 200 : 202, { nextExpectedRanges: [`${session.data.length}-`] }));
        if (range) {
          if (+range[1] !== session.data.length || body.length !== range[2] - range[1] + 1) cloud.wrong.push(`a piece ${range[0]} of ${body.length} bytes while there are ${session.data.length}`);
          session.data = Buffer.concat([session.data, body]);
        }
        if (session.data.length < session.size) return partly();
        const id = session.id || newId();
        cloud.files.set(id, { id, service: session.service, name: session.name, parent: session.parent, data: session.data });
        cloud.uploads++;
        return say2(201 - google, google ? { id, size: String(session.data.length), md5Checksum: md5(session.data) } : { id, name: session.name, size: session.data.length });
      }
      if (/\/device\/?code$/.test(p)) { cloud.asked = 0; return say2(200, { device_code: 'dev', user_code: 'ABCD-EFGH', verification_url: 'https://www.google.com/device', expires_in: 900, interval: 1 }); }
      if (/\/token$/.test(p)) {
        const google = p.includes('googleapis');
        if (form.get('device_code') && !cloud.asked++) return say2(428, { error: 'authorization_pending' });
        if (!form.get('device_code') && form.get('refresh_token') !== cloud.refresh) return say2(400, { error: 'invalid_grant', error_description: 'Bad token' });
        const t = `access-${++cloud.n}`;
        cloud.tokens.add(t);
        if (form.get('device_code') || !google) cloud.refresh = `refresh-${cloud.n}`;
        const id = Buffer.from(JSON.stringify({ email: 'someone@example.com' })).toString('base64url');
        return say2(200, { access_token: t, expires_in: 3600, ...((form.get('device_code') || !google) && { refresh_token: cloud.refresh }), ...(google && { scope: 'openid https://www.googleapis.com/auth/drive.file', id_token: `x.${id}.y` }) });
      }
      if (!cloud.tokens.has((q.headers.authorization || '').replace('Bearer ', ''))) return say2(401, { error: { code: 401, message: 'Invalid Credentials' } });
      const open = (s) => { const id = newId(); cloud.sessions.set(id, { data: Buffer.alloc(0), ...s }); return `${STAND_IN}/session/${id}`; };
      if (p.startsWith('/graph.microsoft.com/v1.0/me')) {
        if (p.endsWith('/me')) return say2(200, { mail: 'someone@example.com' });
        if (p.endsWith('/me/drive')) return say2(200, { quota: { remaining: cloud.free } });
        const gone = q.method === 'DELETE' && /approot:\/(.+)$/.exec(p);
        if (gone) {
          const f = [...cloud.files.values()].find((x) => x.service === 'onedrive' && x.name === decodeURIComponent(gone[1]));
          if (!f) return say2(404, { error: { code: 'itemNotFound', message: 'The resource could not be found.' } });
          drop(f);
          return r.writeHead(204).end();
        }
        const list = /approot:\/(.+):\/children$/.exec(p);
        if (list) {
          const at = `${decodeURIComponent(list[1])}/`, its = [...cloud.files.values()].filter((f) => f.service === 'onedrive' && f.name.startsWith(at) && !f.name.slice(at.length).includes('/'));
          return its.length ? say2(200, { value: its.map((f) => ({ name: f.name.slice(at.length), size: bytes(f), file: {} })) }) : say2(404, { error: { code: 'itemNotFound', message: 'The resource could not be found.' } });
        }
        const up = /approot:\/(.+):\/createUploadSession$/.exec(p);
        if (up) {
          const name = decodeURIComponent(up[1]), old = [...cloud.files.values()].find((f) => f.service === 'onedrive' && f.name === name);
          return say2(200, { uploadUrl: open({ service: 'onedrive', name, id: old && old.id, size: null }) });
        }
        if (q.method === 'DELETE') { cloud.files.delete(p.split('/').pop()); return r.writeHead(204).end(); }
      }
      if (p === '/www.googleapis.com/drive/v3/about') return say2(200, { storageQuota: { limit: String(15e9), usage: String(15e9 - cloud.free) } });
      if (p === '/www.googleapis.com/drive/v3/files' && q.method === 'GET') {
        const s = url.searchParams.get('q');
        // (All that GAZE put there, in pages of a few.)
        if (s === 'trashed = false') {
          const all = [...cloud.files.values()].filter((f) => f.service === 'google'), from = +(url.searchParams.get('pageToken') || 0);
          return say2(200, { files: all.slice(from, from + 5).map((f) => ({ id: f.id, name: f.name, parents: [f.parent || 'root'], ...(!f.folder && { size: String(bytes(f)) }) })), ...(from + 5 < all.length && { nextPageToken: String(from + 5) }) });
        }
        const name = /name = '((?:[^'\\]|\\.)*)'/.exec(s)[1].replace(/\\(.)/g, '$1'), parent = (/and '([^']*)' in parents/.exec(s) || [])[1];
        const found = [...cloud.files.values()].filter((f) => f.service === 'google' && f.name === name && (!parent || f.parent === parent) && !!f.folder === s.includes('mimeType ='));
        return say2(200, { files: found.map((f) => ({ id: f.id, ...(!f.folder && { size: String(f.data.length), md5Checksum: md5(f.data) }) })) });
      }
      if (p === '/www.googleapis.com/drive/v3/files' && q.method === 'POST') {
        const v = JSON.parse(body), id = newId();
        cloud.files.set(id, { id, service: 'google', name: v.name, parent: (v.parents || [])[0], folder: true });
        return say2(200, { id });
      }
      if (p.startsWith('/www.googleapis.com/upload/drive/v3/files')) {
        const old = q.method === 'PATCH' && cloud.files.get(p.split('/').pop()), v = JSON.parse(body);
        return say2(200, undefined, { Location: open({ service: 'google', name: old ? old.name : v.name, parent: old ? old.parent : v.parents[0], id: old && old.id, size: +q.headers['x-upload-content-length'] }) });
      }
      if (p.startsWith('/www.googleapis.com/drive/v3/files/') && q.method === 'DELETE') { drop(cloud.files.get(p.split('/').pop())); return r.writeHead(204).end(); }
      cloud.wrong.push(`${q.method} ${q.url}`);
      say2(404, { error: { code: 404, message: 'not known here' } });
    });
    // (OneDrive isn't told the size before the first piece.)
    if (session && range && session.size === null) session.size = +range[3];
  }).listen(CLOUD, '127.0.0.1');
}

// ---- a small NAS with FTP ----

const nas = path.join(dir, 'nas');
function ftp() {
  net.createServer((c) => {
    let cwd = nas, data = null, from = null, buf = '';
    const say2 = (t) => c.write(`${t}\r\n`);
    c.on('error', () => {});
    say2('220 a small NAS');
    const run = (line) => {
      const [, cmd, arg] = /^(\S+) ?(.*)$/.exec(line), at = path.join(cwd, arg);
      switch (cmd) {
        case 'USER': return say2('331 password');
        case 'PASS': return say2(arg === 'nas-pw' ? '230 in' : '530 Login incorrect');
        case 'CWD': if (fs.existsSync(at)) { cwd = at; return say2('250 ok'); } return say2('550 no such folder');
        case 'CDUP': cwd = path.dirname(cwd); return say2('250 ok');
        case 'MKD': fs.mkdirSync(at); return say2('257 made');
        case 'EPSV': { const s = net.createServer((d) => { data = d; d.pause(); s.close(); }).listen(0, '127.0.0.1', () => say2(`229 Extended (|||${s.address().port}|)`)); return; }
        case 'STOR': {
          const go = () => { if (!data) return setTimeout(go, 5); say2('150 go on'); const d = data; data = null; d.pipe(fs.createWriteStream(at)).on('finish', () => say2('226 done')); };
          return go();
        }
        case 'MLSD': {
          const go = () => {
            if (!data) return setTimeout(go, 5);
            say2('150 here it comes');
            data.end(fs.readdirSync(cwd, { withFileTypes: true }).map((f) => `type=${f.isFile() ? 'file' : 'dir'};size=${fs.statSync(path.join(cwd, f.name)).size}; ${f.name}\r\n`).join(''), () => { data = null; say2('226 done'); });
          };
          return go();
        }
        case 'SIZE': return fs.existsSync(at) ? say2(`213 ${fs.statSync(at).size}`) : say2('550 no such file');
        case 'DELE': if (fs.existsSync(at)) { fs.unlinkSync(at); return say2('250 gone'); } return say2('550 no such file');
        case 'RNFR': from = at; return say2('350 to?');
        case 'RNTO': fs.renameSync(from, at); return say2('250 ok');
        case 'QUIT': say2('221 bye'); return c.end();
        default: return say2('200 ok');
      }
    };
    c.on('data', (d) => { buf += d; let i; while ((i = buf.indexOf('\r\n')) >= 0) { run(buf.slice(0, i)); buf = buf.slice(i + 2); } });
  }).listen(FTP, '127.0.0.1');
}

// ---- cameras and footage ----

const ffmpeg = (args) => {
  const r = spawnSync('ffmpeg', ['-v', 'error', '-y', ...args], { maxBuffer: 1 << 30 });
  must(r.status === 0, `ffmpeg ${args.join(' ')}: ${r.stderr || r.error}`);
};
/** A stand-in camera: a grey picture, through which a white box goes for 8 seconds of every 60. */
function camera() {
  const box = "[0][1]overlay=x='if(between(t,20,28),40+(t-20)*60,-100)':y=140:shortest=1", file = path.join(dir, 'camera.ts');
  ffmpeg(['-f', 'lavfi', '-i', 'color=gray:size=640x360:rate=10:duration=60', '-f', 'lavfi', '-i', 'color=white:size=70x90:rate=10:duration=60', '-filter_complex', box, ...'-c:v libx264 -preset ultrafast -g 10 -pix_fmt yuv420p'.split(' '), file]);
  http.createServer((q, r) => {
    r.writeHead(200, { 'Content-Type': 'video/mp2t' });
    const f = spawn('ffmpeg', ['-v', 'error', '-re', '-stream_loop', '-1', '-i', file, '-c', 'copy', '-f', 'mpegts', 'pipe:1'], { stdio: ['ignore', 'pipe', 'ignore'] });
    f.stdout.pipe(r);
    r.on('close', () => f.kill()).on('error', () => f.kill());
    process.on('exit', () => f.kill());
  }).listen(CAMERA, '127.0.0.1');
}

const p2 = (n) => String(n).padStart(2, '0');
const utc = (d) => `${d.getUTCFullYear()}-${p2(d.getUTCMonth() + 1)}-${p2(d.getUTCDate())}_${p2(d.getUTCHours())}-${p2(d.getUTCMinutes())}-${p2(d.getUTCSeconds())}Z`;
const DAYS10 = 14400; // minutes
const eventId = (d) => `ev-${d.getFullYear()}${p2(d.getMonth() + 1)}${p2(d.getDate())}-${p2(d.getHours())}${p2(d.getMinutes())}${p2(d.getSeconds())}-000`;
const START = Date.now(); // (once: names worked out twice are the same, also when a second passes in between)
const ago = (min, s = 0) => new Date(START - min * 60000 + s * 1000);
/** The folder of an alert's day, by when it began. */
const day = (d) => [d.getFullYear(), d.getMonth() + 1, d.getDate()].map((n) => String(n).padStart(2, '0')).join('-');
const [OLD, BY_HAND] = [ago(DAYS10), ago(DAYS10 + 60)].map(eventId);
const OLD_REC = `yard/yard_${utc(ago(DAYS10))}.mp4`;
/** What was there before the backup was turned on: a camera that records around the clock, and one with clips. */
function before() {
  const video = (f, size, end) => { fs.mkdirSync(path.dirname(f), { recursive: true }); ffmpeg(['-f', 'lavfi', '-i', `testsrc2=size=${size}:rate=5:duration=60`, ...'-c:v libx264 -preset ultrafast -g 5 -pix_fmt yuv420p'.split(' '), f]); fs.utimesSync(f, end, end); };
  for (const m of [DAYS10, 62, 61, 60]) {
    video(path.join(rec, 'yard', `yard_${utc(ago(m))}.mp4`), '1280x720', ago(m - 1));
    video(path.join(rec, 'yard', 'timeline', `yard_${utc(ago(m))}.mp4`), '320x180', ago(m - 1));
  }
  const alerts = (cam, list) => {
    const at = path.join(rec, cam, 'events');
    fs.mkdirSync(at, { recursive: true });
    fs.writeFileSync(path.join(at, 'events.jsonl'), list.map(({ id, label, min, clip }) => {
      ffmpeg(['-f', 'lavfi', '-i', 'testsrc2=size=640x360', '-frames:v', '1', path.join(at, `${id}.jpg`)]);
      if (clip) ffmpeg(['-f', 'lavfi', '-i', 'testsrc2=size=640x360:rate=10:duration=12', ...'-c:v libx264 -b:v 3M -pix_fmt yuv420p'.split(' '), path.join(at, `${id}.mp4`)]);
      return `${JSON.stringify({ id, camera: cam, start: ago(min, 20), end: ago(min, 30), motion: true, labels: label ? [{ label, score: 0.9 }] : [], thumb: `${id}.jpg`, ...(clip && { clip: `${id}.mp4` }) })}\n`;
    }).join(''));
  };
  alerts('yard', [{ id: 'yard-person', label: 'person', min: 61 }, { id: 'yard-truck', label: 'truck', min: 61 }, { id: 'yard-motion', min: 61 }]);
  alerts('shed', [{ id: 'shed-person', label: 'person', min: 90, clip: true }, { id: 'shed-cat', label: 'cat', min: 95, clip: true }, { id: OLD, label: 'person', min: DAYS10, clip: true }, { id: BY_HAND, label: 'dog', min: DAYS10 + 60 }]);
}

let gaze = null;
const rclone = process.env.GAZE_TEST_RCLONE;
async function start() {
  const env = { ...process.env, GAZE_TEST_CLOUD: STAND_IN, RCLONE_CONFIG: path.join(dir, 'rclone.conf') };
  gaze = spawn(BIN, ['--dir', dir], { stdio: 'ignore', env });
  for (let i = 0; ; i++) {
    try { if ((await fetch(`${BASE}/api/auth/state`)).ok) return; } catch { /* not yet */ }
    must(i < 120, 'GAZE did not start');
    await sleep(0.5);
  }
}
// (On Windows the ffmpeg programs GAZE started are ended with it. Only while it runs: a finished program's number can be given to another.)
const stop = () => { try { if (gaze && gaze.exitCode === null && gaze.signalCode === null) { if (WIN) execFileSync('taskkill', ['/pid', String(gaze.pid), '/t', '/f'], { stdio: 'ignore' }); else gaze.kill(); } } catch { /* already gone */ } };
process.on('exit', stop);

(async () => {
  let failed = null, browser = null;
  try {
    fs.mkdirSync(path.join(dir, 'nvr-data'));
    fs.mkdirSync(nas);
    fs.writeFileSync(path.join(dir, 'nvr-data', 'watchdog-dont-ask'), '');
    // (The backup's folders have the cameras' names.)
    const cam = (id, url, more) => `\n[[cameras]]\nid = "${id}"\nname = "${id === 'front' ? 'Front door' : id}"\nurl = "${url}"\n${more}`;
    fs.writeFileSync(path.join(dir, 'nvr.toml'), `[server]\nlisten = "127.0.0.1:${PORT}"\nhttps_port = 0\n[storage]\ndir = '${rec}'\nmin_free_gb = 0.0\n[hardware]\nauto = false\nencoder = "libx264"\nhwaccel = "none"\n[ai]\nprovider = "none"\n`
      + cam('front', `http://127.0.0.1:${CAMERA}/video`, 'record_mode = "events"\n[cameras.detect]\nmotion = true\nai = false\ntrigger = "motion"\npre_seconds = 2\npost_seconds = 3\njoin_seconds = 3\n')
      + cam('yard', 'rtsp://127.0.0.1:1/x', 'record_mode = "continuous"\n') + cam('shed', 'rtsp://127.0.0.1:1/y', 'record_mode = "events"\n'));
    services(); ftp(); camera(); before();
    fs.mkdirSync(path.join(dir, 'rclone-there'));
    fs.writeFileSync(path.join(dir, 'rclone.conf'), `[standin]\ntype = alias\nremote = ${path.join(dir, 'rclone-there')}\n`);
    await start();
    browser = await chromium.launch();
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 } });
    await ctx.request.post(`${BASE}/api/auth/setup`, { data: { username: 'admin', password: 'backup-test-password-1' } });
    const get = async (u) => (await ctx.request.get(`${BASE}/api/${u}`)).json();
    const alerts = async () => (await get('recordings?cameras=front&limit=50')).map((i) => i.event).filter(Boolean);
    const page = await ctx.newPage(), errors = [];
    page.setDefaultTimeout(15000);
    page.on('pageerror', (e) => errors.push(e.message));
    const open = async () => { await page.goto(`${BASE}/#settings/overview`); await page.goto(`${BASE}/#settings/cloud`); await page.waitForSelector('#f-cloud'); };
    const save = async (refused) => {
      await page.click('#sb-save');
      if (refused) return until(`refused: ${refused}`, 8, async () => (await page.locator('#toast').innerText()).match(refused) || (await page.locator('#cl-result').innerText()).match(refused));
      await until('saved', 15, async () => !(await page.locator('#save-bar').isVisible()));
      await sleep(0.3);
    };
    const status = () => page.locator('#cl-status').innerText();
    const connect = async (service) => {
      await page.check(`input[name=cl-m][value=${service}]`);
      // (Its app is only set up the first time.)
      if (service === 'google') { await page.fill('#cl-gid', 'an-app'); await page.fill('#cl-gsec', 'a-secret'); } else if (await page.locator('#cl-oid').isVisible()) await page.fill('#cl-oid', 'an-app');
      await page.click('#cl-conn');
      await until('the code on the page', 10, async () => /ABCD-EFGH/.test(await page.locator('#cl-acct').innerText()));
      await until('connected', 20, async () => /Connected as someone@example.com/.test(await page.locator('#cl-acct').innerText()));
    };
    const names = (service) => [...there(service).keys()].sort();
    const [YARD, PERSON, CAT] = [61, 90, 95].map((m) => day(ago(m, 20)));

    // (The save bar only counts what is changed by hand, which Playwright's selectOption isn't: a tick set and taken away is.)
    const choose = async (id, v) => { await page.selectOption(id, v); for (let i = 0; i < 2; i++) await page.click('#cl-q-sd'); };
    /** Copies are only kept for a week: those of 10 days ago go, once that is confirmed, and nothing else; then for ever again. */
    const cleaned = async (where, list, gone) => {
      const old = (n) => gone.some((g) => n.includes(g)), all = list(), stay = all.filter((n) => !old(n));
      must(gone.every((g) => all.some((n) => n.includes(g))), `${where}: the old ones aren't there: ${all}`);
      await choose('#cl-keep', '7');
      await page.click('#sb-save');
      await page.click('dialog [data-k=no]');
      await sleep(1);
      must(!(await get('settings')).cloud.keep_days, 'saved although it was cancelled');
      await page.click('#sb-save');
      await page.click('dialog [data-k=yes]');
      await until('saved', 15, async () => (await get('settings')).cloud.keep_days === 7);
      await until(`${where}: the old copies gone`, 30, () => !list().some(old));
      await until('everything is there', 30, async () => /everything is there/.test(await status()));
      await sleep(2);
      const now = list();
      must(stay.every((n) => now.includes(n)) && !now.some(old), `${where}: wrong ones deleted, or sent again: ${all.filter((n) => !now.includes(n))} / ${now.filter(old)}`);
      must(!(await status()).includes("couldn't be deleted"), await status());
      await choose('#cl-keep', '0');
      await save();
      say(`${where}: ${all.length - now.length} old copies deleted, ${stay.length} others stay`);
    };
    /** GAZE may use 5 GB there, and the oldest alert is said to have 6: it goes, with what is older; then without a limit it is copied again. */
    const limited = async (where, list, grow) => {
      const old = (n) => [OLD, BY_HAND].some((g) => n.includes(g)), oldest = (n) => old(n) || n.includes(OLD_REC), all = list(), stay = all.filter((n) => !oldest(n));
      grow(all.find((n) => n.includes(`${OLD}.mp4`)));
      await choose('#cl-room', '5');
      await page.click('#sb-save');
      must(/more than 5 GB/.test(await page.locator('dialog[open]').innerText()), 'the limit isn\'t explained');
      await page.click('dialog [data-k=yes]');
      await until(`${where}: the oldest gone`, 30, () => !list().some(old));
      await until('what GAZE uses there', 15, async () => /GAZE uses .* of 5 GB there/.test(await status()));
      await until('everything is there', 30, async () => /everything is there/.test(await status()));
      await sleep(1.5);
      must(stay.every((n) => list().includes(n)) && !list().some(old), `${where}: wrong ones deleted for the limit, or sent again: ${stay.filter((n) => !list().includes(n))} / ${list().filter(old)}`);
      await choose('#cl-room', 'stop');
      await save();
      await until(`${where}: without a limit all are copied again`, 60, () => all.every((n) => list().includes(n)));
      await until('everything is there', 40, async () => /everything is there/.test(await status()));
      say(`${where}: over the limit the oldest go, the others stay`);
    };
    const under = (root) => () => fs.readdirSync(root, { recursive: true, withFileTypes: true }).filter((f) => f.isFile()).map((f) => path.join(f.parentPath || f.path, f.name).slice(root.length + 1).split(path.sep).join('/')).sort();

    // Google Drive: connect, turn on, and a new alert arrives.
    await open();
    await connect('google');
    must(/Nothing is copied yet/.test(await page.locator('#cl-acct').innerText()), 'connected: the page doesn\'t say that it still has to be turned on');
    await page.click('#cl-test');
    await until('the test', 20, async () => /can save/.test(await page.locator('#cl-result').innerText()));
    await page.check('#cl-on');
    await save();
    must((await get('settings')).cloud.enabled, 'not turned on');
    say('Google Drive: connected and turned on from the page');
    const alert = await until('an alert of the camera', 90, async () => (await alerts())[0]);
    const at = `GAZE/Front door/${day(new Date(alert.start))}/${alert.id}`;
    await until('the alert in Google Drive', 60, () => there('google').has(`${at}.mp4`));
    await sleep(3);
    must(!names('google').some((n) => /jpg/.test(n)), `pictures beside the video: ${names('google')}`);
    must(names('google').every((n) => n.startsWith('GAZE/Front door/')), `also sent: ${names('google')}`);
    say(`a new alert arrived by itself: ${names('google').map((n) => path.posix.basename(n)).join(', ')}`);
    await until('the page says so', 15, async () => /everything is there/.test(await status()));

    // Older ones: of one camera, only people; HD, then SD too. The first upload breaks off twice, the sign-in ends early.
    await open();
    await page.uncheck('#cl-c-all');
    for (const c of ['front', 'shed']) await page.uncheck(`#cl-cams input[value=${c}]`);
    for (const k of ['vehicle', 'dog', 'cat', 'package', 'sound', 'other']) await page.uncheck(`#cl-kinds input[value=${k}]`);
    await page.uncheck('#cl-w-motion');
    await page.check('#cl-older');
    cloud.tokens.clear(); cloud.cut = 2;
    await save();
    await until('the older alert, cut from the recordings', 60, () => there('google').has(`GAZE/yard/${YARD}/yard-person.mp4`));
    const cutTo = path.join(dir, 'cut.mp4');
    fs.writeFileSync(cutTo, there('google').get(`GAZE/yard/${YARD}/yard-person.mp4`));
    ffmpeg(['-i', cutTo, '-f', 'null', '-']);
    must(cloud.cut === 0, 'no upload was broken off');
    await page.check('#cl-q-sd');
    await save();
    await until('in SD too', 40, () => there('google').has(`GAZE/yard/${YARD}/yard-person-sd.mp4`));
    must(!names('google').some((n) => /truck|yard-motion|shed/.test(n)), `also sent: ${names('google')}`);
    // The readings along the bottom say how much room there is in the account.
    const reading = () => page.$$eval('#hw-bar .hw-i', (l) => l.map((x) => x.textContent.trim()).find((x) => /^Google Drive/.test(x)) || '');
    await until('the room in Google Drive in the bar at the bottom', 40, async () => /^Google Drive ?[\d.]+ GB free · [\d.]+ GB used$/.test(await reading()));
    must(await page.$$eval('#hw-bar .hw-i', (l) => l.filter((x) => /^(Google Drive|Backup)/.test(x.textContent.trim())).length) === 1, 'more than one reading for the backup');
    if (process.env.SHOTS) for (const [th, n] of [['dark', 'bar-night'], ['light', 'bar-day']]) { await page.evaluate((t) => { document.documentElement.dataset.theme = t; }, th); await page.waitForTimeout(400); await page.screenshot({ path: `${process.env.SHOTS}/${n}.png` }); }
    say(`the bar at the bottom: "${await reading()}"`);
    say('only what is ticked: people of one camera, HD and SD, cut from its recordings; after breaks and an ended sign-in');

    // The service is down, then full, then fine.
    cloud.down = true;
    await page.check('#cl-kinds input[value=vehicle]');
    await save();
    await until('the page says it doesn\'t work', 40, async () => /hasn.t worked since/.test(await status()));
    await until('Tasks says it too', 15, async () => (await get('jobs')).jobs.some((j) => j.kind === 'cloud' && j.state === 'later' && /^Backup to Google Drive/.test(j.title)));
    cloud.down = false;
    await page.click('#cl-again');
    await until('the truck, once it works again', 40, () => there('google').has(`GAZE/yard/${YARD}/yard-truck.mp4`));
    cloud.free = 1e8;
    await page.check('#cl-c-all');
    await save();
    await until('the page says it is full', 30, async () => /MB left|room|full/i.test(await status()) && /hasn.t worked/.test(await status()));
    must(!names('google').some((n) => /shed/.test(n)), 'sent to a full account');
    cloud.free = 5e9;
    say(`down and full are said on the page: "${(await status()).split('\n')[1]}"`);

    // What can't be saved, and why.
    await page.uncheck('#cl-w-ai');
    await save(/at least one thing/);
    await page.check('#cl-w-ai'); await page.uncheck('#cl-q-hd'); await page.uncheck('#cl-q-sd');
    await save(/HD, SD or both/);
    await page.click('#sb-discard');

    // One of 10 days ago by hand, then old copies are cleaned up (at the other places it isn't by hand, and goes).
    await until('the older ones of the shed', 60, async () => { await page.click('#cl-test'); await sleep(1); return there('google').has(`GAZE/shed/${day(ago(DAYS10, 20))}/${OLD}.mp4`); });
    must((await ctx.request.post(`${BASE}/api/cameras/shed/events/${BY_HAND}/backup`)).ok(), '☁ was refused');
    await until('☁', 30, () => there('google').has(`GAZE/shed/${day(ago(DAYS10 + 60, 20))}/${BY_HAND}.jpg`));
    cloud.files.set('mine', { id: 'mine', service: 'google', name: `${OLD}-mine.txt`, data: Buffer.from('the user\'s own'), parent: [...cloud.files.values()].find((f) => f.name === `${OLD}.mp4`).parent });
    await until('everything is there', 40, async () => /everything is there/.test(await status()));
    // It is full, and may make room: the oldest goes for a new one (a cat), not what was backed up by hand, nor the user's own.
    const oldest = [...cloud.files.values()].find((f) => f.name === `${OLD}.mp4`), cat = () => there('google').has(`GAZE/shed/${CAT}/shed-cat.mp4`);
    oldest.big = 1e9; cloud.free = 1e8;
    await page.check('#cl-kinds input[value=cat]');
    await save();
    await until('the page says how to go on', 30, async () => /Space there/.test(await status()));
    must(!cat() && cloud.files.has(oldest.id), 'full, and yet something changed there');
    await choose('#cl-room', 'all');
    await page.click('#sb-save');
    await page.click('dialog [data-k=yes]');
    await until('the new one, in the place of the oldest', 40, () => cat() && !cloud.files.has(oldest.id));
    await until('everything is there', 40, async () => /everything is there/.test(await status()));
    await sleep(1.5);
    must(!names('google').some((n) => n.includes(OLD) && !/mine/.test(n)) && ['mine.txt', `${BY_HAND}.jpg`].every((x) => names('google').some((n) => n.endsWith(x))), `not only the oldest went, or it came back: ${names('google')}`);
    say('full: the oldest copy made room for a new one');
    cloud.free = 5e9;
    await choose('#cl-room', 'stop');
    await save();
    await until('without making room it is copied again', 60, () => names('google').some((n) => n.endsWith(`${OLD}.mp4`)));
    await until('everything is there', 40, async () => /everything is there/.test(await status()));
    await cleaned('Google Drive', () => names('google').filter((n) => !/mine/.test(n)), [OLD]);
    must(names('google').some((n) => /mine\.txt/.test(n)), 'a file GAZE didn\'t put there was deleted');
    cloud.files.delete('mine');

    // OneDrive: everything ticked, with the 24/7 recordings.
    await open();
    await connect('onedrive');
    for (const id of ['cl-w-motion', 'cl-w-rec', 'cl-q-hd', 'cl-older', 'cl-c-all', 'cl-on']) await page.check(`#${id}`);
    for (const i of await page.locator('#cl-kinds input').all()) await i.check();
    await page.uncheck('#cl-q-sd');
    await save();
    await until('all of it in OneDrive', 90, () => [`yard/${YARD}/yard-motion.mp4`, `shed/${CAT}/shed-cat.mp4`, `shed/${PERSON}/shed-person.mp4`, `Front door/${day(new Date(alert.start))}/${alert.id}.mp4`].every((n) => there('onedrive').has(n)) && names('onedrive').filter((n) => /^yard\/yard_/.test(n)).length === 4);
    say(`OneDrive: ${names('onedrive').length} files, the 24/7 recordings too`);
    await until('everything is there', 40, async () => /everything is there/.test(await status()));
    await limited('OneDrive', () => names('onedrive'), (n) => { [...cloud.files.values()].find((f) => f.service === 'onedrive' && f.name === n).big = 6e9; });
    await cleaned('OneDrive', () => names('onedrive'), [OLD, BY_HAND, OLD_REC]);

    // A NAS over FTP, a folder, rclone.
    const all = [`yard/${YARD}/yard-person.mp4`, `shed/${PERSON}/shed-person.mp4`, `shed/${CAT}/shed-cat.mp4`];
    const arrived = async (what, root) => {
      await until(`all of it ${what}`, 60, () => all.every((n) => fs.existsSync(path.join(root, n))));
      // (A file is there from its first byte: the last one may still be on its way.)
      for (const n of all.filter((x) => !/yard-person.mp4/.test(x))) await until(`${n} ${what}, the same as here`, 15, () => fs.readFileSync(path.join(rec, n.replace(/[\d-]{10}/, 'events'))).equals(fs.readFileSync(path.join(root, n))));
      say(`${what}: arrived`);
    };
    await open();
    await page.uncheck('#cl-w-rec');
    await page.check('input[name=cl-m][value=ftp]');
    await page.fill('#cl-fhost', '127.0.0.1'); await page.fill('#cl-fport', String(FTP)); await page.fill('#cl-ffold', 'Cameras/GAZE'); await page.fill('#cl-fuser', 'me'); await page.fill('#cl-fpass', 'wrong');
    await page.click('#cl-test');
    await until('a wrong password is said', 15, async () => /refused the login/.test(await page.locator('#cl-result').innerText()));
    await page.fill('#cl-fpass', 'nas-pw');
    await page.click('#cl-test');
    await until('the NAS works', 15, async () => /Connected to/.test(await page.locator('#cl-result').innerText()));
    await choose('#cl-limit', '10');
    const from = Date.now(), onNas = path.join(nas, 'Cameras', 'GAZE');
    await save();
    await arrived('on the NAS', onNas);
    await until('everything is there', 60, async () => /everything is there/.test(await status()));
    const took = (Date.now() - from) / 1000, sum = under(onNas)().reduce((n, f) => n + fs.statSync(path.join(onNas, f)).size, 0), atLeast = sum / 1.25e6;
    must(took > atLeast * 0.9, `${sum} bytes in ${took} s: faster than 10 Mbit/s`);
    say(`no faster than 10 Mbit/s: ${(sum / 1e6).toFixed(1)} MB in ${took.toFixed(0)} s (at least ${atLeast.toFixed(0)} s)`);
    await choose('#cl-limit', '0');
    // (A file with a hole: it takes no room here.)
    const hole = (root) => (n) => fs.truncateSync(path.join(root, n), 6e9);
    await limited('the NAS', under(onNas), hole(onNas));
    await cleaned('the NAS', under(onNas), [OLD, BY_HAND]);
    await open();
    await page.check('input[name=cl-m][value=folder]');
    await page.fill('#cl-dir', path.join(rec, 'copies'));
    await save(/recordings folder/);
    await page.fill('#cl-dir', path.join(dir, 'copies'));
    await save();
    await arrived('in the folder', path.join(dir, 'copies'));
    await until('everything is there', 40, async () => /everything is there/.test(await status()));
    await cleaned('the folder', under(path.join(dir, 'copies')), [OLD, BY_HAND]);
    // A copy that can't be deleted (here: a folder has its name) doesn't keep those of the other cameras there.
    const stuck = path.join(dir, 'copies', 'Front door', 'events', `${OLD}-stuck.jpg`), other = path.join(dir, 'copies', 'shed', 'events', `${OLD}-other.jpg`); // (as before 1.0.61)
    fs.mkdirSync(path.join(stuck, 'x'), { recursive: true });
    fs.mkdirSync(path.dirname(other), { recursive: true }); fs.writeFileSync(other, 'old');
    for (const [cam, f] of [['Front door', stuck], ['shed', other]]) fs.appendFileSync(path.join(rec, cam, '.cloud-uploaded'), `@ ${cam}\nevents/${path.basename(f)}\n`);
    await choose('#cl-keep', '7');
    await page.click('#sb-save');
    await page.click('dialog [data-k=yes]');
    await until("the other camera's old copy gone", 30, () => !fs.existsSync(other));
    await until('the page says what is wrong', 15, async () => (await status()).includes("couldn't be deleted"));
    must(fs.existsSync(stuck), 'the stuck one is gone');
    fs.rmSync(stuck, { recursive: true });
    await choose('#cl-keep', '0');
    await save();
    say("a copy that can't be deleted doesn't hold up the others");
    if (rclone) {
      await open();
      await page.check('input[name=cl-m][value=rclone]');
      await page.fill('#cl-path', rclone);
      await page.click('#cl-check');
      await until('rclone\'s accounts', 20, async () => /account/.test(await page.locator('#cl-result').innerText()));
      const acc = await page.locator('#cl-acc option', { hasText: 'standin' }).first().getAttribute('value');
      await page.selectOption('#cl-acc', acc ?? 'standin');
      await page.fill('#cl-sub', 'GAZE');
      await page.click('#cl-test');
      await until('rclone can save', 30, async () => /can save/.test(await page.locator('#cl-result').innerText()));
      await save();
      await arrived('through rclone', path.join(dir, 'rclone-there', 'GAZE'));
      await until('everything is there', 60, async () => /everything is there/.test(await status()));
      await cleaned('rclone', under(path.join(dir, 'rclone-there', 'GAZE')), [OLD, BY_HAND]);
    }

    // ☁ with the backup off, to Google Drive again; then a restart sends nothing twice.
    const list = path.join(rec, 'shed', '.cloud-uploaded');
    must((fs.readFileSync(list, 'utf8').match(/^# /gm) || []).length >= 3, 'the places aren\'t told apart');
    await open();
    await connect('onedrive');
    await page.check('#cl-on');
    await save();
    const sent = cloud.uploads;
    await until('everything is there', 40, async () => /everything is there/.test(await status()));
    must(cloud.uploads - sent < 6, `sent again to OneDrive: ${cloud.uploads - sent} files`);
    await page.uncheck('#cl-on');
    await save();
    cloud.files.clear();
    must((await ctx.request.post(`${BASE}/api/cameras/yard/events/yard-person/backup`)).ok(), '☁ was refused');
    await until('☁', 30, async () => (await get('cameras/yard/events/yard-person/backup')).state === 'done');
    stop(); await sleep(1.5); await start(); await sleep(1);
    must((await get('cameras/yard/events/yard-person/backup')).state === 'done', 'forgotten after a restart');
    say('back to OneDrive: nothing sent twice, ☁ works while the backup is off, remembered after a restart');

    must(!cloud.wrong.length, `asked wrongly: ${cloud.wrong.join('; ')}`);
    must(!errors.length, `page errors: ${errors.join('; ')}`);
    say('all right');
  } catch (e) { failed = e; }
  if (failed) {
    console.error(`FAILED: ${failed.stack}\nthere: ${names3()}\n--- nvr.log:`);
    try { console.error(fs.readFileSync(path.join(dir, 'nvr-data', 'nvr.log'), 'utf8').split('\n').filter((l) => /backup|panicked/.test(l)).slice(-60).join('\n')); } catch { /* it never started */ }
  }
  if (browser) await browser.close();
  stop();
  await sleep(1.5);
  try { fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }); } catch { /* still in use as GAZE stops */ }
  process.exit(failed ? 1 : 0);
})();
