// (For a while.) GAZE as a service, stopped just after its page answers: what do its threads do 3 and 8 seconds later?
//   node closing.js <GAZE.exe> <cdb.exe> <ffmpeg> [<another ffmpeg> …]
const { spawn, spawnSync } = require('child_process');
const fs = require('fs');
const http = require('http');
const os = require('os');
const path = require('path');
const [, , BIN, CDB, ...FFMPEGS] = process.argv;
const sleep = (s) => new Promise((r) => setTimeout(r, s * 1000));
const run = (p, a, secs = 60) => { const r = spawnSync(p, a, { encoding: 'utf8', timeout: secs * 1000, windowsHide: true, maxBuffer: 1 << 28 }); return `${r.stdout || ''}${r.stderr || ''}${r.error || ''}`; };
const later = (p, a) => new Promise((r) => { const c = spawn(p, a, { windowsHide: true }); let o = ''; c.stdout.on('data', (d) => { o += d; }); c.stderr.on('data', (d) => { o += d; }); c.on('error', (e) => r(String(e))); c.on('exit', () => r(o)); });
const service = () => { const o = run('sc.exe', ['queryex', 'GAZE']); return { pid: Number((o.match(/PID\s*:\s*(\d+)/) || [])[1]), state: Number((o.match(/STATE\s*:\s*(\d)/) || [])[1]) }; };
(async () => {
  const video = spawnSync(FFMPEGS[0], '-v error -f lavfi -i testsrc2=size=320x180:rate=10:duration=300 -c:v libx264 -preset ultrafast -g 10 -pix_fmt yuv420p -f mpegts pipe:1'.split(' '), { maxBuffer: 1 << 30 }).stdout;
  const t0 = Date.now();
  http.createServer((q, r) => {
    r.writeHead(200, { 'Content-Type': 'video/mp2t' });
    const at = () => Math.floor(Math.min((Date.now() - t0) / 300000, 1) * video.length / 188) * 188;
    let s = at();
    const t = setInterval(() => { const n = at(); if (n > s) r.write(video.subarray(s, n)); s = n; }, 50);
    r.on('close', () => clearInterval(t)).on('error', () => clearInterval(t));
  }).listen(18302, '127.0.0.1');
  for (const FFMPEG of FFMPEGS) {
  console.log(`\n\n################ with ${FFMPEG}`);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gaze-closing-'));
  fs.writeFileSync(path.join(dir, 'nvr.toml'), ['[server]', 'listen = "127.0.0.1:18300"', 'https_port = 18301', `ffmpeg_path = '${FFMPEG}'`, '[storage]', `dir = '${path.join(dir, 'rec')}'`, 'min_free_gb = 0.0', '[[cameras]]', 'id = "front"', 'name = "Front Door"', 'url = "http://127.0.0.1:18302/video"', ''].join('\n'));
  console.log(run(BIN, ['--install-service', path.join(dir, 'nvr.toml'), '--dir', dir], 120) || 'installed');
  for (const wait of [0, 3, 14]) {
    if (service().state === 1) console.log(run('sc.exe', ['start', 'GAZE']).split('\n')[1]);
    for (let i = 0; i < 120 && !(await fetch('http://127.0.0.1:18300/api/auth/state').catch(() => null)); i++) await sleep(0.25);
    await sleep(wait);
    const { pid } = service();
    const stop = Date.now();
    run('sc.exe', ['stop', 'GAZE']);
    const looks = (async () => {
      for (const at of [3, 8]) {
        await sleep(Math.max(0, at - (Date.now() - stop) / 1000));
        if (service().state !== 3) return;
        console.log(`\n===== ${at} s after the stop (stopped ${wait} s after its page answered): its programs`);
        console.log(await later('powershell', ['-NoProfile', '-Command', `Get-CimInstance Win32_Process | Where-Object { $_.ParentProcessId -eq ${pid} -or $_.Name -match 'ffmpeg|ffprobe|typeperf|nvidia' } | ForEach-Object { "$($_.ProcessId) (of $($_.ParentProcessId)) $($_.Name) $($_.CommandLine)" }`]));
        if (at === 3) {
          const o = await later(CDB, ['-pv', '-p', String(pid), '-lines', '-c', '~*kn 45; qd']);
          // (The threads that only wait for work aren't interesting.)
          const threads = o.split(/\n(?=\s*[.#]?\s*\d+\s+Id: )/);
          console.log(`${threads.length} threads`);
          for (const t of threads) if (!/blocking::pool.*(wait_timeout|park)|Condvar.*wait_timeout.*\n.*blocking::pool::Inner::run/s.test(t)) console.log(t.slice(0, 6000));
        }
      }
    })();
    while (service().state !== 1 && Date.now() - stop < 60000) await sleep(0.1);
    console.log(`\n##### stopped ${wait} s after its page answered: closed in ${((Date.now() - stop) / 1000).toFixed(1)} s`);
    await looks;
  }
  console.log(run(BIN, ['--uninstall-service'], 120) || 'uninstalled');
  console.log(fs.readFileSync(path.join(dir, 'nvr-data', 'nvr.log'), 'utf8'));
  }
  process.exit(0);
})();
