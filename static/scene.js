'use strict';
// The sign-in page's background: what GAZE's cameras might be watching. Four places take turns (a backyard,
// a street of houses, an estate and an office front), by day and by night. People,
// pets and cars come and go at random, each followed by a detection box in GAZE's colours, watched by
// cameras fixed on the buildings. At night someone up to no good may turn up and raise an alert.
//
// Drawn on a canvas; it talks to nobody (nothing here can affect recording). It runs only while the sign-in
// screen shows and the tab is visible; with reduced motion it draws one still picture. Every colour is a
// --sc-* token in app.css (the detection boxes use --cat-*), read again when the theme changes.
(() => {
  const auth = document.getElementById('auth');
  const cv = auth && auth.querySelector('canvas.scene');
  if (!cv || !cv.getContext) return;
  const ctx = cv.getContext('2d');
  const W = 1600, H = 900, TAU = Math.PI * 2, SCENE_SECS = 30;
  const reduce = matchMedia('(prefers-reduced-motion: reduce)');

  // ---------- colours ----------
  const NAMES = ('skyd1 skyd2 skyn1 skyn2 sun sunglow moon moonglow star cloud cloud2 gateopen gateshut dusk spring spring2 spring3 autumn autumn2 autumn3 snow snow2 snow3 veil lit lit2 lamp beam torch ir ' +
    'hill hill2 grass grass2 grass3 soil path pave pave2 kerb road line ' +
    'brick brick2 board board2 render render2 roof roof2 tile trim glass glass2 frame door door2 metal metal2 dark sign signink awning awning2 ' +
    'leaf leaf2 leaf3 trunk flower flower2 flower3 hedge water water2 stone ' +
    'skin1 skin2 skin3 skin4 hair1 hair2 hair3 hair4 cloth1 cloth2 cloth3 cloth4 cloth5 cloth6 cloth7 cloth8 denim black ' +
    'car1 car2 car3 car4 car5 car6 tyre rim headlamp taillamp amber dog dog2 cat cat2 fox bird ink shadow white alert').split(' ');
  const P = {};
  const shades = new Map();
  function readPalette() {
    const cs = getComputedStyle(document.documentElement);
    for (const n of NAMES) P[n] = cs.getPropertyValue('--sc-' + n).trim() || cs.getPropertyValue('--muted').trim();
    for (const k of ['person', 'vehicle', 'animal', 'package']) P[k] = cs.getPropertyValue('--cat-' + k).trim();
    shades.clear();
  }
  // A token made lighter (f > 0) or darker (f < 0); tokens that aren't #rrggbb come back as they are.
  function shade(c, f) {
    const k = c + f;
    let v = shades.get(k);
    if (v) return v;
    const m = /^#([0-9a-f]{6})$/i.exec(c);
    if (!m) return c;
    const n = parseInt(m[1], 16);
    const ch = [n >> 16, (n >> 8) & 255, n & 255].map((x) => Math.round(f < 0 ? x * (1 + f) : x + (255 - x) * f));
    v = `rgb(${ch[0]},${ch[1]},${ch[2]})`;
    shades.set(k, v);
    return v;
  }
  // The same colour, fully transparent (the outer stop of a glow).
  const clear = (c) => (/^rgba?\(/.test(c) ? c.replace(/rgba?\(([^,]+),([^,]+),([^,)]+)(,[^)]*)?\)/, 'rgba($1,$2,$3,0)') : c + '00');

  // ---------- small helpers ----------
  const R = Math.random, rnd = (a, b) => a + R() * (b - a), pick = (a) => a[(R() * a.length) | 0];
  function seeded(s) {
    return () => { s = (s + 0x6d2b79f5) | 0; let t = Math.imul(s ^ (s >>> 15), 1 | s); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  }
  const fill = (g, c) => { g.fillStyle = c; g.fill(); };
  const rect = (g, c, x, y, w, h) => { g.fillStyle = c; g.fillRect(x, y, w, h); };
  function rrect(g, c, x, y, w, h, r) { g.beginPath(); g.roundRect(x, y, w, h, r); fill(g, c); }
  function circ(g, c, x, y, r) { g.beginPath(); g.arc(x, y, r, 0, TAU); fill(g, c); }
  function ell(g, c, x, y, rx, ry, rot = 0) { g.beginPath(); g.ellipse(x, y, rx, ry, rot, 0, TAU); fill(g, c); }
  function path(g, p) { g.beginPath(); g.moveTo(p[0], p[1]); for (let i = 2; i < p.length; i += 2) g.lineTo(p[i], p[i + 1]); }
  function poly(g, c, p) { path(g, p); g.closePath(); fill(g, c); }
  function line(g, c, w, p) { path(g, p); g.strokeStyle = c; g.lineWidth = w; g.lineCap = 'round'; g.lineJoin = 'round'; g.stroke(); }
  function rpath(g, pts, r) {
    g.beginPath();
    const n = pts.length, a = pts[n - 1], b = pts[0];
    g.moveTo((a[0] + b[0]) / 2, (a[1] + b[1]) / 2);
    for (let i = 0; i < n; i++) { const p = pts[i], q = pts[(i + 1) % n]; g.arcTo(p[0], p[1], (p[0] + q[0]) / 2, (p[1] + q[1]) / 2, r); }
    g.closePath();
  }
  function text(g, c, s, x, y, size, weight = 700, align = 'left') {
    g.fillStyle = c; g.font = `${weight} ${size}px system-ui, -apple-system, "Segoe UI", sans-serif`; g.textBaseline = 'alphabetic';
    // On a mirrored drawing (a vehicle heading left) the words still read the right way round, in the same place.
    if (g.getTransform().a < 0) { g.save(); g.translate(x, y); g.scale(-1, 1); g.textAlign = align === 'left' ? 'right' : align === 'right' ? 'left' : align; g.fillText(s, 0, 0); g.restore(); return; }
    g.textAlign = align; g.fillText(s, x, y);
  }
  function glow(g, x, y, r, c) {
    const gr = g.createRadialGradient(x, y, 0, x, y, r);
    gr.addColorStop(0, c); gr.addColorStop(1, clear(c));
    g.fillStyle = gr; g.fillRect(x - r, y - r, 2 * r, 2 * r);
  }
  // How big something looks at a depth (its feet's height on the picture).
  const sc = (y) => 0.48 + ((y - 400) / 500) * 0.66;
  // Two-bone reach: the elbow for a hand going from (sx,sy) towards (tx,ty).
  function reach(sx, sy, tx, ty, l1, l2) {
    const dx = tx - sx, dy = ty - sy, d = Math.min(Math.hypot(dx, dy), l1 + l2 - 0.01) || 0.01;
    const a = Math.atan2(dy, dx), c = Math.acos(Math.max(-1, Math.min(1, (l1 * l1 + d * d - l2 * l2) / (2 * l1 * d))));
    const ex = sx + Math.cos(a + c) * l1, ey = sy + Math.sin(a + c) * l1;
    const hx = tx - ex, hy = ty - ey, hd = Math.hypot(hx, hy) || 1;
    return [ex, ey, ex + (hx / hd) * l2, ey + (hy / hd) * l2];
  }

  // ---------- moving along a path ----------
  // pts: [x, y, wait seconds, pose while waiting, function called on arrival]. Vehicles (accel) slow down for stops.
  function follow(a, dt) {
    if (a.wait > 0) {
      a.wait -= dt; a.waitT += dt; a.still = true;
      if (a.pose === 'look') a.dir = Math.floor(a.waitT / 0.9) % 2 ? -a.dir0 : a.dir0;
      if (a.wait <= 0) { a.still = false; a.pose = null; a.dir = a.dir0; }
      return;
    }
    const q = a.pts[a.i];
    if (!q) { a.gone = true; return; }
    if (q[5] === 'jump') {
      if (a.jt == null) { a.jt = 0; a.jx = a.x; a.jy = a.y; }
      a.jt += dt; const k = Math.min(1, a.jt / 0.55);
      a.x = a.jx + (q[0] - a.jx) * k; a.y = a.jy + (q[1] - a.jy) * k - Math.sin(k * Math.PI) * 55; a.air = k < 1; a.tilt = 0; a.still = false;
      if (k >= 1) { a.jt = null; a.i++; }
      return;
    }
    const dx = q[0] - a.x, dy = q[1] - a.y, d = Math.hypot(dx, dy);
    let v = a.speed;
    if (a.accel) {
      let want = q[2] ? Math.min(v, Math.sqrt(2 * a.accel * d) + 3) : v;
      a.cur = a.cur ?? v;
      // Keep a gap behind the next vehicle ahead in the same lane going the same way (never drive through it).
      const len = (b) => (CARS[b.type] ? CARS[b.type].len : 300) * b.s / 2;
      let gap = Infinity, lead = null;
      for (const b of actors) {
        if (b === a || b.kind !== 'vehicle' || b.gone || Math.abs(b.y - a.y) > 14) continue;
        const ahead = (b.x - a.x) * a.dir;
        if (ahead <= 0 || (b.dir !== a.dir && !b.still)) continue;
        const gp = ahead - len(a) - len(b);
        if (gp < gap) { gap = gp; lead = b; }
      }
      if (lead) {
        const room = Math.max(0, gap - 30);
        want = Math.min(want, Math.sqrt(2 * a.accel * room));
        if (gap < 12) a.cur = Math.min(a.cur, lead.still ? 0 : lead.cur ?? 0);
      }
      a.braking = want < a.cur - 2;
      a.cur += Math.max(-a.accel * 2 * dt, Math.min(a.accel * dt, want - a.cur));
      v = a.cur;
    }
    const step = v * dt;
    if (Math.abs(dx) > 0.5) a.dir = dx > 0 ? 1 : -1;
    a.still = step < 0.01;
    if (d <= step + 0.01) {
      a.x = q[0]; a.y = q[1]; a.i++;
      if (q[2]) { a.wait = q[2]; a.waitT = 0; a.pose = q[3] || null; a.dir0 = a.dir; a.still = true; if (a.accel) a.cur = 0; }
      if (q[4]) q[4](a);
    } else { a.x += (dx / d) * step; a.y += (dy / d) * step; }
    if (a.tilts) a.tilt = Math.abs(dx) < 0.5 ? 0 : dx > 0 ? Math.atan2(dy, dx) : Math.atan2(-dy, -dx);
    a.ph += step * (a.stride || 0.085);
    a.rot = (a.rot || 0) + step / (a.wheelR || 17);
    if (!a.fixS) a.s = sc(a.y) * (a.size || 1);
    if (a.zf == null) a.z = a.y;
  }
  function actor(kind, o) {
    const a = { kind, x: o.pts[0][0], y: o.pts[0][1], i: 1, dir: 1, dir0: 1, ph: R() * TAU, wait: 0, waitT: 0, still: false, seen: 0, conf: 86 + ((R() * 12) | 0), ...o };
    if (a.pts[1]) a.dir = a.dir0 = a.pts[1][0] >= a.x ? 1 : -1;
    a.s = a.fixS || sc(a.y) * (a.size || 1); a.z = a.zf ?? a.y;
    return a;
  }

  // ---------- people ----------
  const HAIR = ['short', 'short', 'long', 'bun', 'pony', 'curly', 'bald', 'cap', 'beanie'];
  function look(o = {}) {
    const top = pick(['cloth1', 'cloth2', 'cloth3', 'cloth4', 'cloth5', 'cloth6', 'cloth7', 'cloth8', 'white']);
    const hair = pick(HAIR);
    return {
      skin: P[pick(['skin1', 'skin2', 'skin3', 'skin4'])], hairC: P[pick(['hair1', 'hair2', 'hair3', 'hair4', 'hair1'])], hair,
      top: P[top], pants: P[pick(['denim', 'black', 'cloth8', 'denim', 'soil'])], shoe: P[pick(['black', 'white', 'dark'])],
      hat: P[pick(['cloth1', 'cloth2', 'cloth3', 'cloth8', 'black'])], long: R() < 0.5, glasses: R() < 0.22, beard: hair !== 'long' && R() < 0.22,
      jacket: R() < 0.25 ? P[pick(['denim', 'cloth8', 'black', 'cloth6'])] : null, pack: R() < 0.2 ? P[pick(['cloth1', 'cloth2', 'black', 'cloth5'])] : null,
      bag: P[pick(['soil', 'cloth7', 'cloth6', 'cloth3'])], ...o,
    };
  }
  function person(o) {
    const p = actor('person', { cat: 'person', label: 'PERSON', speed: rnd(48, 64), act: 'walk', item: null, look: look(o.lookAs), ...o });
    if (p.act === 'jog') { p.speed = o.speed || rnd(105, 130); p.stride = 0.06; }
    if (p.item === 'trolley' || p.item === 'pram') p.goods = [0, 1, 2, 3].map(() => [rnd(34, 80), rnd(8, 16), rnd(10, 22), P[pick(['cloth1', 'cloth3', 'cloth4', 'cloth5', 'cloth7', 'white'])]]);
    return p;
  }
  function legD(g, hy, a, c, col, shoe, crouch, jog) {
    const bend = crouch ? 0.95 : 0.1 + Math.max(0, c) * (jog ? 1.2 : 0.65), a1 = a + (crouch ? 0.55 : 0), a2 = a1 - bend;
    const kx = Math.sin(a1) * 27, ky = hy + Math.cos(a1) * 27, fx = kx + Math.sin(a2) * 27, fy = ky + Math.cos(a2) * 27;
    line(g, col, 11, [0, hy, kx, ky]);
    line(g, col, 9.5, [kx, ky, fx, fy]);
    rrect(g, shoe, fx - 5, fy - 3.5, 15, 6.5, [3, 5, 2, 2]);
  }
  function drawHead(g, x, y, L, p) {
    const r = 12;
    if (L.hair === 'long') rrect(g, shade(L.hairC, -0.1), x - 14, y - 8, 14, 29, 7);
    if (L.hair === 'pony') ell(g, L.hairC, x - 15, y + 3, 4.5, 11, 0.35);
    if (L.hair === 'bun') circ(g, L.hairC, x - 8, y - 12, 6);
    circ(g, L.skin, x, y, r);
    ell(g, shade(L.skin, -0.06), x + 2, y + 6, 8, 5);
    if (L.hair !== 'bald' && L.hair !== 'beanie' && L.hair !== 'cap' && L.hair !== 'hood') ell(g, L.hairC, x - 6, y - 1, 7, 9.5);
    ell(g, shade(L.skin, -0.14), x - 3, y + 1, 2.8, 3.8);
    if (L.mask) rrect(g, P.black, x - 1, y - 6, 15, 6, 2);
    circ(g, P.white, x + 6.4, y - 2.2, 2.4);
    circ(g, P.ink, x + 6.9, y - 2.2, 1.5);
    ell(g, shade(L.skin, -0.1), x + 11.8, y + 1.2, 2.6, 2.2);
    line(g, shade(L.skin, -0.42), 1.3, [x + 6, y + 6.5, x + 9.5, y + 6]);
    g.beginPath();
    switch (L.hair) {
      case 'short': case 'long': case 'pony': case 'bun':
        g.arc(x, y, r + 0.8, Math.PI * 0.95, Math.PI * 1.97); g.lineTo(x + 7, y - 7); g.lineTo(x + 1, y - 5); g.lineTo(x - 7, y - 2); g.closePath(); fill(g, L.hairC); break;
      case 'curly':
        for (let a = 0.9; a <= 2.05; a += 0.16) { g.moveTo(x + Math.cos(a * Math.PI) * 11, y + Math.sin(a * Math.PI) * 11); g.arc(x + Math.cos(a * Math.PI) * 11, y + Math.sin(a * Math.PI) * 11, 5, 0, TAU); }
        fill(g, L.hairC); break;
      case 'cap':
        g.arc(x, y - 1, r + 1, Math.PI, TAU); g.closePath(); fill(g, L.hat);
        rrect(g, shade(L.hat, -0.18), x + 5, y - 4.5, 15, 4, 2); circ(g, shade(L.hat, -0.2), x, y - r - 1, 1.6); break;
      case 'beanie':
        g.arc(x, y - 1, r + 1.6, Math.PI * 0.96, Math.PI * 2.04); g.closePath(); fill(g, L.hat);
        rrect(g, shade(L.hat, -0.22), x - r - 2, y - 5, 2 * r + 4, 5, 2); break;
      case 'hood':
        g.arc(x - 1, y + 1, r + 3.5, Math.PI * 0.55, Math.PI * 1.98); g.lineTo(x + 8, y - 6); g.lineTo(x + 3, y - 2); g.lineTo(x + 2, y + 12); g.closePath(); fill(g, L.top); break;
      case 'bald': ell(g, shade(L.skin, 0.25), x + 3, y - 8, 4, 2); break;
    }
    if (L.beard) { g.beginPath(); g.arc(x + 2, y + 1, 11.5, 0.05 * Math.PI, 0.78 * Math.PI); g.lineTo(x - 3, y + 4); g.closePath(); fill(g, shade(L.hairC, 0.05)); }
    if (L.glasses) { g.beginPath(); g.arc(x + 6.6, y - 2.2, 3.8, 0, TAU); g.strokeStyle = P.ink; g.lineWidth = 1.3; g.stroke(); line(g, P.ink, 1.3, [x + 2.8, y - 2.6, x - 3, y - 3.4]); }
    if (L.headset) { g.beginPath(); g.arc(x, y, r + 1.5, Math.PI * 1.05, Math.PI * 1.95); g.strokeStyle = P.dark; g.lineWidth = 2.2; g.stroke(); }
  }
  function drawPushed(g, p) {
    const it = p.item;
    if (it === 'trolley') {
      for (const gd of p.goods) rrect(g, gd[3], gd[0], -60 - gd[2] + 8, gd[1], gd[2], 2);
      g.strokeStyle = P.metal; g.lineWidth = 1.5; g.beginPath();
      for (let i = 0; i <= 7; i++) { const t = i / 7; g.moveTo(30 + t * 62, -62); g.lineTo(38 + t * 52, -30); }
      for (let j = 0; j <= 3; j++) { const t = j / 3; g.moveTo(30 + t * 8, -62 + t * 32); g.lineTo(92 - t * 2, -62 + t * 32); }
      g.stroke();
      line(g, P.metal2, 2.6, [31, -62, 36, -8, 90, -8, 90, -30]);
      line(g, P.metal2, 2, [40, -20, 88, -20]);
      line(g, P.awning, 4.5, [23, -64, 31, -64]);
      for (const x of [38, 84]) { line(g, P.metal2, 2, [x, -8, x, -4]); circ(g, P.tyre, x, -4, 4); }
    } else if (it === 'pram') {
      line(g, P.metal2, 2.5, [24, -64, 40, -30, 74, -30, 80, -10]); line(g, P.metal2, 2.5, [40, -30, 44, -10]);
      g.beginPath(); g.moveTo(36, -38); g.quadraticCurveTo(58, -18, 88, -38); g.lineTo(88, -44); g.lineTo(36, -44); g.closePath(); fill(g, p.look.bag);
      g.beginPath(); g.moveTo(70, -44); g.arc(76, -44, 18, Math.PI, Math.PI * 1.6); g.lineTo(76, -44); g.closePath(); fill(g, shade(p.look.bag, -0.2));
      for (const x of [44, 80]) { circ(g, P.tyre, x, -9, 9); circ(g, P.rim, x, -9, 4); }
    } else if (it === 'mower') {
      rrect(g, P.cloth5, 30, -30, 16, 20, 4);
      line(g, P.metal2, 2.8, [26, -60, 34, -40, 50, -14]); line(g, P.ink, 4, [23, -61, 29, -59]);
      rrect(g, P.cloth1, 42, -20, 54, 16, [8, 10, 3, 3]); rrect(g, shade(P.cloth1, -0.25), 42, -8, 54, 4, 2);
      rrect(g, P.metal, 58, -30, 22, 11, 4); circ(g, P.dark, 69, -31, 3);
      for (const x of [50, 88]) { circ(g, P.tyre, x, -5, 6); circ(g, P.rim, x, -5, 2.5); }
      if (!p.still) for (let i = 0; i < 4; i++) { const k = (p.ph * 3 + i * 0.25) % 1; circ(g, P.grass3, 96 + k * 18, -6 - Math.sin(k * Math.PI) * 10 + i * 2, 1.6); }
    } else if (it === 'cart') {
      rrect(g, P.cloth2, 30, -50, 46, 40, 4); rrect(g, P.cloth3, 36, -60, 12, 14, 3); line(g, P.metal2, 3, [24, -62, 32, -50]);
      for (const x of [36, 70]) circ(g, P.tyre, x, -5, 5);
    }
  }
  function drawPerson(g, p) {
    const L = p.look, act = p.act, it = p.item, moving = !p.still;
    const sw = moving ? Math.sin(p.ph) : 0, cw = moving ? Math.cos(p.ph) : 0;
    const jog = act === 'jog', crouch = act === 'sneak' || p.pose === 'crouch';
    const push = it === 'trolley' || it === 'pram' || it === 'mower' || it === 'cart';
    const amp = jog ? 0.85 : crouch ? 0.4 : 0.5;
    const bob = moving ? Math.abs(cw) * (jog ? 4 : 1.5) : 0;
    const lean = jog ? 0.16 : crouch ? 0.55 : push ? 0.12 : 0;
    const hipY = -51 + (crouch ? 6 : 0) - bob;
    const cs = Math.cos(lean), sn = Math.sin(lean);
    const shx = 32 * sn, shy = hipY - 32 * cs;
    g.save(); g.translate(p.x, p.y); g.scale(p.s * p.dir, p.s);
    ell(g, P.shadow, push ? 30 : 2, 0, push ? 52 : 22, 5);
    let fT = null, bT = null;
    if (push) { fT = [26, -61]; bT = [24, -63]; }
    else if (it === 'box') { fT = [32, -60]; bT = [12, -58]; }
    else if (it === 'phone') fT = [15, -82];
    else if (it === 'coffee') fT = [20, -66];
    else if (it === 'leash') fT = [24, -56];
    else if (it === 'torch') fT = [36, -66];
    if (p.pose === 'post') fT = [38, -72];
    if (p.pose === 'crouch' && it !== 'torch') fT = [34, -40];
    if (p.pose === 'windup') fT = [-14, -118];   // arm back, about to throw
    if (p.pose === 'release') fT = [32, -104];   // arm forward, just thrown
    const sleeve = L.long ? L.top : L.skin;
    const fk = (a, bend) => { const ex = shx + Math.sin(a) * 21, ey = shy + Math.cos(a) * 21, b = a + bend; return [ex, ey, ex + Math.sin(b) * 19, ey + Math.cos(b) * 19]; };
    const bend = jog ? 1.6 : 0.3;
    const back = bT ? reach(shx, shy, bT[0], bT[1], 21, 19) : fk(-sw * amp * 0.9, bend);
    const front = fT ? reach(shx, shy, fT[0], fT[1], 21, 19) : fk(sw * amp * 0.9 + (it === 'can' || it === 'bag' ? -sw * amp * 0.6 : 0), bend);
    const arm = (a, dark) => {
      const t = dark ? shade(L.jacket || L.top, -0.18) : L.jacket || L.top;
      line(g, t, 8.5, [shx, shy, a[0], a[1]]);
      line(g, dark ? shade(L.jacket || sleeve, -0.12) : L.jacket || sleeve, 7.5, [a[0], a[1], a[2], a[3]]);
      circ(g, dark ? shade(L.skin, -0.12) : L.skin, a[2], a[3], 4.4);
    };
    arm(back, true);
    legD(g, hipY, sw * amp, cw, shade(L.pants, -0.22), shade(L.shoe, -0.15), crouch, jog);
    legD(g, hipY, -sw * amp, -cw, L.pants, L.shoe, crouch, jog);
    g.save(); g.translate(0, hipY); g.rotate(lean);
    if (L.pack) { rrect(g, L.pack, -22, -34, 12, 27, 4); rrect(g, shade(L.pack, -0.2), -22, -20, 12, 4, 1); }
    if (it === 'sack' || p.sack) { ell(g, P.board2, -21, -24, 13, 17, -0.2); line(g, shade(P.board2, -0.35), 2, [-18, -40, -12, -36]); }
    rrect(g, L.top, -11.5, -37, 23, 40, [9, 9, 5, 5]);
    if (L.stripes) { g.save(); g.beginPath(); g.roundRect(-11.5, -37, 23, 40, [9, 9, 5, 5]); g.clip(); for (let y = -33; y < 4; y += 7) rect(g, L.stripes, -12, y, 24, 3); g.restore(); }
    if (L.vest) { rrect(g, L.vest, -11.5, -34, 23, 30, [6, 6, 3, 3]); rect(g, P.white, -11.5, -16, 23, 3); }
    rect(g, shade(L.top, -0.12), -11.5, -30, 4, 32);
    if (L.jacket) rrect(g, L.jacket, -12.5, -38, 19, 42, [9, 3, 3, 5]);
    rrect(g, shade(L.pants, -0.35), -11.5, -1, 23, 4, 1);
    if (it === 'satchel') { line(g, shade(L.bag, -0.25), 2.4, [-7, -35, 10, -3]); rrect(g, L.bag, 3, -10, 17, 14, 3); rect(g, shade(L.bag, -0.15), 3, -10, 17, 4); }
    rect(g, shade(L.skin, -0.1), -3, -44, 7, 9);
    drawHead(g, 2, -55, L, p);
    g.restore();
    if (push) drawPushed(g, p);
    if (it === 'box') { rrect(g, P.board2, 6, -78, 32, 26, 2); rect(g, shade(P.board2, -0.18), 20, -78, 4, 26); rect(g, P.white, 9, -70, 9, 6); }
    arm(front, false);
    const hx = front[2], hy = front[3];
    if (it === 'bag') { line(g, shade(L.bag, -0.3), 1.6, [hx - 4, hy + 1, hx - 4, hy + 6]); line(g, shade(L.bag, -0.3), 1.6, [hx + 4, hy + 1, hx + 4, hy + 6]); rrect(g, L.bag, hx - 8, hy + 5, 16, 19, 2); }
    else if (it === 'can') { rrect(g, P.cloth5, hx - 2, hy + 3, 18, 15, 3); line(g, P.cloth5, 3, [hx + 14, hy + 8, hx + 26, hy + 1]); circ(g, shade(P.cloth5, -0.2), hx + 27, hy + 1, 3); }
    else if (it === 'phone') { rrect(g, P.ink, hx - 1, hy - 10, 6, 11, 1.5); }
    else if (it === 'coffee') { rrect(g, P.white, hx - 4, hy - 13, 9, 13, [1, 1, 3, 3]); rect(g, P.soil, hx - 4, hy - 9, 9, 4); rect(g, P.dark, hx - 5, hy - 15, 11, 3); }
    else if (it === 'torch') { g.save(); g.translate(hx, hy); g.rotate(0.15); rrect(g, P.dark, -3, -3, 14, 6, 2); rect(g, P.lamp, 10, -3, 2, 6); g.restore(); }
    else if (p.pose === 'post') rect(g, P.white, hx + 2, hy - 8, 10, 7);
    if (it === 'leash' || it === 'torch') p.hand = g.getTransform().transformPoint(new DOMPoint(hx + (it === 'torch' ? 12 : 0), hy));
    g.restore();
  }
  const personBox = (p) => {
    const h = (p.act === 'sneak' || p.pose === 'crouch' ? 106 : 120) * p.s, w = 44 * p.s, x = p.x + (p.act === 'sneak' ? p.dir * 8 * p.s : 0);
    return [x - w / 2, p.y - h, x + w / 2, p.y + 2 * p.s];
  };

  // ---------- vehicles ----------
  // Drawn in the same units as people (a person is 120 tall, about 1.75 m); CAR_SCALE brings them to real
  // size (a hatchback about 1.5 m tall and 4 m long).
  const CAR_SCALE = 1.35;
  const CARS = {
    hatch: { len: 192, h: 76, r: 17, wb: [-58, 62],
      body: [[-95, -12], [-97, -46], [-74, -73], [8, -75], [46, -50], [90, -44], [95, -14]], win: [[-83, -50], [-68, -68], [6, -70], [38, -50]], pil: [-24], seam: [-24, 38], lamp: [87, -45], tail: [-97, -47] },
    sedan: { len: 222, h: 74, r: 17, wb: [-70, 70],
      body: [[-111, -14], [-112, -45], [-82, -49], [-50, -73], [26, -74], [60, -49], [106, -43], [111, -15]], win: [[-74, -50], [-48, -69], [23, -70], [52, -50]], pil: [-14], seam: [-14, 50], lamp: [103, -42], tail: [-112, -44] },
    suv: { len: 226, h: 92, r: 20, wb: [-70, 72], rack: 1,
      body: [[-112, -16], [-113, -63], [-98, -89], [36, -91], [66, -61], [108, -55], [113, -18]], win: [[-101, -63], [-90, -83], [32, -84], [56, -63]], pil: [-30, -66], seam: [-30, 42], lamp: [105, -53], tail: [-113, -61] },
    ute: { len: 244, h: 88, r: 19, wb: [-82, 78], tray: 1,
      body: [[-124, -16], [-124, -52], [-22, -52], [-16, -87], [30, -88], [62, -57], [116, -51], [121, -17]], win: [[-9, -57], [-5, -81], [27, -82], [52, -57]], pil: [], seam: [-16, 52], lamp: [113, -49], tail: [-124, -50] },
    sports: { len: 212, h: 64, r: 17, wb: [-66, 68], spoiler: 1,
      body: [[-107, -14], [-106, -40], [-60, -47], [-28, -64], [20, -64], [58, -42], [104, -34], [108, -14]], win: [[-52, -47], [-26, -60], [16, -60], [46, -44]], pil: [-6], seam: [-6], lamp: [99, -33], tail: [-107, -38] },
    van: { len: 278, h: 122, r: 20, wb: [-92, 94],
      body: [[-139, -16], [-139, -120], [58, -121], [95, -84], [134, -64], [139, -18]], win: [[66, -113], [93, -84], [122, -66], [66, -66]], pil: [], seam: [], lamp: [130, -60], tail: [-139, -70] },
    truck: { len: 350, h: 150, r: 21, wb: [-120, -64, 118],
      body: [[78, -16], [78, -118], [130, -118], [162, -84], [172, -60], [175, -18]], win: [[96, -112], [128, -112], [156, -82], [96, -82]], pil: [], seam: [126], lamp: [168, -56], tail: [-176, -60] },
    bus: { len: 400, h: 128, r: 21, wb: [-130, 128],
      body: [[-200, -16], [-200, -124], [190, -126], [200, -110], [200, -18]], win: [], pil: [], seam: [], lamp: [194, -40], tail: [-200, -46] },
  };
  function vehicle(type, o) {
    const S = CARS[type];
    const v = actor('vehicle', { size: CAR_SCALE, cat: 'vehicle', label: 'VEHICLE', type, speed: rnd(150, 210), accel: 120, wheelR: S.r, stride: 0, color: P[pick(['car1', 'car2', 'car3', 'car4', 'car5', 'car6', 'car3', 'car4'])], driver: P[pick(['skin1', 'skin2', 'skin3', 'skin4'])], ...o });
    v.cur = v.speed;
    if (!v.color) v.color = P[pick(['car1', 'car2', 'car3', 'car4', 'car5', 'car6', 'car3', 'car4'])];
    return v;
  }
  function drawWheel(g, x, y, r, rot) {
    circ(g, P.ink, x, y, r + 3.5);
    circ(g, P.tyre, x, y, r);
    circ(g, P.rim, x, y, r * 0.62);
    circ(g, shade(P.rim, -0.2), x, y, r * 0.48);
    g.save(); g.translate(x, y); g.rotate(rot); g.strokeStyle = P.rim; g.lineWidth = r * 0.16;
    g.beginPath(); for (let i = 0; i < 5; i++) { const a = (i * TAU) / 5; g.moveTo(Math.cos(a) * r * 0.12, Math.sin(a) * r * 0.12); g.lineTo(Math.cos(a) * r * 0.5, Math.sin(a) * r * 0.5); } g.stroke();
    g.restore(); circ(g, shade(P.rim, -0.45), x, y, r * 0.14);
  }
  function drawVehicle(g, v, t) {
    const S = CARS[v.type], c = v.color, dark = shade(c, -0.28);
    g.save(); g.translate(v.x, v.y); g.scale(v.s * v.dir, v.s);
    ell(g, P.shadow, 0, 0, S.len * 0.56, 8);
    if (v.type === 'truck') {
      rrect(g, P.dark, -178, -30, 260, 14, 3);
      rrect(g, v.box || P.white, -178, -152, 252, 122, 5);
      rect(g, shade(v.box || P.white, -0.08), -178, -46, 252, 16);
      for (let x = -170; x < 70; x += 28) rect(g, shade(v.box || P.white, -0.05), x, -150, 2, 104);
      if (v.sign) { rrect(g, v.signC || P.sign, -150, -128, 196, 50, 6); text(g, P.signink, v.sign, -52, -94, 26, 800, 'center'); }
      rect(g, shade(P.metal2, -0.2), -176, -24, 6, 12);
    }
    if (v.type === 'bus') {
      rpath(g, S.body, 10); fill(g, c);
      g.save(); g.clip();
      rect(g, P.glass2, -196, -112, 380, 44); rect(g, shade(c, -0.15), -200, -40, 400, 24); rect(g, P.white, -200, -62, 400, 6);
      for (let x = -150; x < 180; x += 56) rect(g, c, x, -112, 6, 44);
      g.globalAlpha = 0.3; for (let x = -170; x < 190; x += 56) poly(g, P.white, [x, -68, x + 22, -112, x + 34, -112, x + 12, -68]); g.globalAlpha = 1;
      if (v.driver) for (let x = -140; x < 170; x += 56) circ(g, shade(v.driver, -0.2), x + 20, -80, 6);
      rect(g, P.glass, 178, -112, 22, 70); rrect(g, P.ink, 120, -110, 48, 92, 3); rect(g, P.glass2, 124, -106, 18, 60); rect(g, P.glass2, 146, -106, 18, 60);
      g.restore();
      rrect(g, P.ink, -60, -124, 120, 10, 3); text(g, P.amber, v.route || '42 CITY', 0, -116, 9, 800, 'center');
    } else {
      rpath(g, S.body, 7); fill(g, c);
      g.save(); g.clip();
      rect(g, dark, -300, -26, 600, 30);
      rect(g, shade(c, 0.22), -300, (S.win[0] ? S.win[0][1] : -60) + 3, 600, 3);
      const gr = g.createLinearGradient(0, -S.h, 0, -20); gr.addColorStop(0, shade(c, 0.12)); gr.addColorStop(1, clear(c));
      g.fillStyle = gr; g.fillRect(-300, -S.h, 600, S.h);
      if (v.type === 'van') {
        rect(g, v.stripe || P.cloth1, -150, -48, 300, 9); rect(g, shade(v.stripe || P.cloth1, 0.3), -150, -39, 300, 3);
        line(g, shade(c, -0.18), 1.4, [-6, -112, -6, -22]); line(g, shade(c, -0.18), 1.4, [56, -112, 56, -22]); line(g, shade(c, -0.28), 2.2, [-60, -100, 56, -100]);
        line(g, shade(c, -0.18), 1.4, [-134, -116, -134, -20]); rrect(g, shade(c, -0.3), 44, -66, 8, 3, 1.5);
        if (v.livery) { rrect(g, v.stripe || P.cloth1, -124, -102, 30, 26, 4); line(g, P.white, 2.2, [-117, -90, -109, -82, -101, -96]); text(g, v.stripe || P.cloth1, v.livery, -88, -80, 22, 800); text(g, shade(c, -0.45), 'ON TIME · EVERY TIME', -88, -64, 9, 700); }
      }
      if (S.tray) { rect(g, shade(c, -0.12), -124, -52, 102, 4); line(g, dark, 1.5, [-124, -36, -22, -36]); }
      g.restore();
      if (S.win.length) {
        rpath(g, S.win, 4); fill(g, P.glass2);
        g.save(); g.clip();
        const wy = Math.min(...S.win.map((p) => p[1])), wb = Math.max(...S.win.map((p) => p[1]));
        const xs = S.win.map((p) => p[0]), wx = (Math.min(...xs) + Math.max(...xs)) / 2;
        if (v.driver) { circ(g, shade(v.driver, -0.25), wx + (v.type === 'van' || v.type === 'truck' ? 0 : 6), wb - 12, 8); rect(g, shade(P.dark, 0.1), wx - 4, wb - 6, 16, 8); }
        g.globalAlpha = 0.35; poly(g, P.white, [wx - 40, wb, wx - 16, wy, wx - 4, wy, wx - 28, wb]); poly(g, P.white, [wx + 2, wb, wx + 26, wy, wx + 32, wy, wx + 8, wb]); g.globalAlpha = 1;
        for (const x of S.pil) rect(g, c, x - 3, wy - 2, 6, wb - wy + 4);
        g.restore();
      }
      for (const x of S.seam) { const wb = S.win.length ? Math.max(...S.win.map((p) => p[1])) : -60; line(g, shade(c, -0.3), 1.3, [x, wb + 2, x, -15]); rrect(g, shade(c, -0.35), x - 15, wb + 8, 10, 3, 1.5); }
      if (S.win.length) { const p0 = S.win[S.win.length - 1]; poly(g, dark, [p0[0] - 2, p0[1] + 1, p0[0] - 12, p0[1] - 6, p0[0] - 12, p0[1] + 3]); }
      if (S.rack) { line(g, P.metal2, 3, [-96, -95, 30, -96]); for (const x of [-80, -30, 16]) line(g, P.metal2, 2, [x, -95, x, -90]); }
      if (S.spoiler) { line(g, dark, 3, [-108, -46, -88, -46]); line(g, dark, 2, [-96, -46, -96, -41]); }
    }
    // bumpers, lamps
    const fx = S.body.reduce((m, p) => Math.max(m, p[0]), -999), rx = S.body.reduce((m, p) => Math.min(m, p[0]), 999);
    rrect(g, P.dark, fx - 8, -24, 12, 10, 3); rrect(g, P.dark, rx - 4, -24, 12, 10, 3);
    rrect(g, P.headlamp, S.lamp[0] - 3, S.lamp[1], 10, 7, 3);
    rrect(g, v.braking ? shade(P.taillamp, 0.35) : P.taillamp, S.tail[0] - 2, S.tail[1], 6, 12, 2);
    if (v.wait > 0 && Math.floor(t * 2.4) % 2) { rrect(g, P.amber, S.lamp[0] - 10, S.lamp[1] + 1, 5, 5, 2); rrect(g, P.amber, S.tail[0] - 2, S.tail[1] + 13, 6, 4, 1); }
    for (const x of S.wb) drawWheel(g, x, -S.r, S.r, v.rot || 0);
    g.restore();
  }
  const vehicleBox = (v) => { const S = CARS[v.type], w = S.len * v.s * 1.02, h = (S.h + (v.type === 'truck' ? 34 : 6)) * v.s; return [v.x - w / 2, v.y - h, v.x + w / 2, v.y + 4 * v.s]; };

  // ---------- animals ----------
  function animal(kind, o) {
    const a = actor('animal', { cat: 'animal', label: kind.toUpperCase(), sp: kind, speed: kind === 'dog' ? rnd(120, 170) : kind === 'cat' ? 42 : 70, stride: kind === 'dog' ? 0.11 : 0.12, ...o });
    if (kind === 'fox') a.label = 'ANIMAL';
    return a;
  }
  function legs4(g, xs, y0, sw, col, len, w) {
    xs.forEach((x, i) => { const a = (i % 2 ? sw : -sw) * 0.5; line(g, col, w, [x, y0, x + Math.sin(a) * len, y0 + Math.cos(a) * len]); });
  }
  function drawAnimal(g, a, t) {
    const sw = a.still ? 0 : Math.sin(a.ph);
    g.save(); g.translate(a.x, a.y);
    if (a.tilt) g.rotate(a.tilt);
    g.scale(a.s * a.dir, a.s);
    if (!a.air) ell(g, P.shadow, 0, 0, 26, 4);
    if (a.sp === 'dog') {
      const c = a.col || P.dog, c2 = shade(c, -0.25);
      legs4(g, [-14, 16], -20, sw, c2, 20, 6);
      line(g, c, 5, [-22, -28, -30, -40 + Math.sin(t * 14) * 5]);
      ell(g, c, 0, -27, 25, 11.5); ell(g, shade(c, 0.25), 2, -21, 18, 5);
      legs4(g, [-20, 10], -20, -sw, c, 20, 6.5);
      ell(g, c, 21, -36, 9, 10, 0.3); circ(g, c, 26, -43, 9.5); ell(g, shade(c, 0.15), 34, -40, 8, 5.5);
      circ(g, P.ink, 41, -42, 2.6); circ(g, P.ink, 28, -46, 1.6);
      ell(g, a.col2 || P.dog2, 21, -43, 4, 8.5, 0.35);
      line(g, P.cloth1, 3, [17, -38, 25, -33]);
      if (!a.still) ell(g, P.flower, 36, -35, 3, 2);
    } else if (a.sp === 'cat') {
      const c = a.col || P.cat, c2 = shade(c, -0.25);
      if (a.still) {
        ell(g, c, 0, -14, 11, 14);
        g.beginPath(); g.moveTo(-8, -3); g.quadraticCurveTo(-24, 2, -20 + Math.sin(t * 2) * 3, -14); g.strokeStyle = c; g.lineWidth = 4; g.lineCap = 'round'; g.stroke();
        circ(g, c, 4, -31, 8);
        poly(g, c, [-1, -36, 1, -45, 6, -38]); poly(g, c, [6, -38, 10, -45, 12, -35]);
        circ(g, P.cloth3, 7, -32, 1.6);
      } else {
        legs4(g, [-12, 12], -14, sw, c2, 15, 4);
        g.beginPath(); g.moveTo(-17, -17); g.bezierCurveTo(-30, -18, -28, -40, -24 + Math.sin(t * 3) * 4, -44); g.strokeStyle = c; g.lineWidth = 4.5; g.lineCap = 'round'; g.stroke();
        ell(g, c, 0, -18, 19, 7.5);
        legs4(g, [-16, 8], -14, -sw, c, 15, 4.5);
        circ(g, c, 19, -25, 7.5);
        poly(g, c, [14, -29, 15, -38, 20, -31]); poly(g, c, [19, -31, 24, -38, 25, -28]);
        poly(g, P.flower, [16, -30, 16.5, -35, 19, -31]);
        circ(g, P.cloth3, 23, -26, 1.7); circ(g, P.ink, 23.4, -26, 0.8);
        line(g, shade(c, 0.4), 0.8, [26, -23, 34, -24]); line(g, shade(c, 0.4), 0.8, [26, -22, 34, -20]);
        if (a.col === P.cat2) { ell(g, P.ink, -6, -21, 5, 3); ell(g, P.ink, 6, -22, 4, 3); }
      }
      if (a.night) a.eye = g.getTransform().transformPoint(new DOMPoint(a.still ? 7 : 23, a.still ? -32 : -26));
    } else if (a.sp === 'fox') {
      const c = P.fox;
      legs4(g, [-14, 14], -16, sw, P.ink, 17, 5);
      g.beginPath(); g.moveTo(-18, -24); g.quadraticCurveTo(-40, -30, -48, -16); g.quadraticCurveTo(-36, -14, -18, -18); fill(g, c);
      circ(g, P.white, -46, -17, 4);
      ell(g, c, 0, -24, 21, 9); ell(g, P.white, 8, -20, 10, 5);
      legs4(g, [-18, 10], -16, -sw, P.ink, 17, 5.5);
      circ(g, c, 22, -30, 8); poly(g, c, [26, -33, 38, -27, 26, -24]); circ(g, P.ink, 38, -27.5, 1.8);
      poly(g, c, [16, -34, 17, -45, 23, -36]); poly(g, c, [21, -36, 25, -45, 28, -33]); circ(g, P.ink, 25, -32, 1.5);
      if (a.night) a.eye = g.getTransform().transformPoint(new DOMPoint(25, -32));
    }
    g.restore();
  }
  const animalBox = (a) => {
    const [w, h, up] = a.sp === 'dog' ? [74, 58, 0] : a.sp === 'cat' ? (a.still ? [32, 50, 0] : [62, 50, 0]) : [86, 50, 0];
    const cx = a.x + (a.sp === 'fox' ? -8 : a.sp === 'dog' ? 6 : 2) * a.dir * a.s;
    return [cx - (w / 2) * a.s, a.y - (h + up) * a.s, cx + (w / 2) * a.s, a.y + 2 * a.s];
  };
  // Birds crossing the sky (by day only).
  function flock(night) {
    if (night) return null;
    const dir = R() < 0.5 ? 1 : -1, n = night ? 2 + ((R() * 3) | 0) : 3 + ((R() * 5) | 0);
    return { kind: 'flock', night, z: -1000, x: dir > 0 ? -120 : W + 120, y: rnd(90, 300), dir, speed: night ? rnd(90, 130) : rnd(120, 190), t: 0,
      members: Array.from({ length: n }, (_, i) => ({ dx: -i * rnd(26, 40) * dir + rnd(-10, 10), dy: (i % 2 ? 1 : -1) * Math.ceil(i / 2) * rnd(10, 18), ph: R() * TAU, s: rnd(0.8, 1.15), glide: 0 })),
      upd(dt) {
        this.t += dt; this.x += this.dir * this.speed * dt;
        for (const m of this.members) {
          if (m.glide > 0) m.glide -= dt; else if (R() < dt * 0.25) m.glide = rnd(0.8, 1.8);
          m.ph += dt * (this.night ? 22 : m.glide > 0 ? 0 : 11);
        }
        if (this.x < -400 || this.x > W + 400) this.gone = true;
      },
      draw(g) { for (const m of this.members) bird(g, this.x + m.dx, this.y + m.dy + Math.sin(this.t * (this.night ? 5 : 1.4) + m.ph * 0.1) * (this.night ? 12 : 6), m.s, m.glide > 0 ? 1.2 : m.ph, this.dir); },
    };
  }
  function bird(g, x, y, s, ph, dir) {
    const f = Math.sin(ph);
    g.save(); g.translate(x, y); g.scale(s * dir, s);
    const c = P.bird, cl = shade(c, 0.25);
    poly(g, shade(c, -0.25), [-1, -2, -7 + f * 2, -4 - f * 12, -14 + f * 4, -2 - f * 17, -6, 0]);
    g.beginPath(); g.ellipse(0, 0, 10, 3.6, -0.05, 0, TAU); fill(g, c);
    poly(g, c, [-9, -1, -17, -4, -16, 2]);
    circ(g, c, 9, -1.5, 3.4); poly(g, P.amber, [12, -2, 16.5, -0.6, 12, 0]); circ(g, P.white, 10, -2.4, 0.9);
    ell(g, cl, 1, 1.4, 6, 1.6);
    poly(g, cl, [1, -1, -4 + f * 2, -3 - f * 13, -12 + f * 5, -1 - f * 19, -4, 1]);
    g.restore();
  }

  // ---------- cameras on the buildings ----------
  function cam(x, y, o = {}) { return { x, y, side: o.side || 1, aim: o.aim ?? (o.side === -1 ? 2.4 : 0.7), dome: !!o.dome, flood: o.flood || 0, lit: 0, tgt: null }; }
  function drawCam(g, c, t) {
    g.save(); g.translate(c.x, c.y);
    if (c.dome) {
      rrect(g, P.white, -13, -4, 26, 6, 2);
      g.beginPath(); g.arc(0, 2, 11, 0, Math.PI); fill(g, P.dark);
      const lx = Math.cos(c.aim) * 6, ly = 2 + Math.max(2, Math.sin(c.aim) * 6);
      circ(g, P.glass2, lx, ly, 3); circ(g, P.white, lx - 1, ly - 1, 1);
      c.lens = g.getTransform().transformPoint(new DOMPoint(lx, ly));
    } else {
      rrect(g, P.metal2, -4, -7, 8, 14, 2);
      line(g, P.metal2, 4, [0, 0, c.side * 9, 5]);
      g.translate(c.side * 9, 5);
      if (c.flood) { rrect(g, P.dark, -10, -14, 20, 7, 2); rect(g, c.lit > 0 ? P.lamp : P.metal, -8, -9, 16, 2); }
      g.rotate(c.aim);
      if (Math.cos(c.aim) < 0) g.scale(1, -1);
      rrect(g, shade(P.white, -0.12), -7, -10, 34, 5, 2);
      rrect(g, P.white, -5, -7, 30, 13, 5);
      rect(g, shade(P.white, -0.1), -5, 2, 30, 4);
      rrect(g, P.dark, 22, -6, 6, 12, 3);
      circ(g, P.glass2, 26, 0, 3.6); circ(g, P.white, 25, -1.3, 1.1);
      circ(g, Math.floor(t * 1.2) % 2 ? P.alert : shade(P.alert, -0.5), 15, 3.2, 1.4);
      c.lens = g.getTransform().transformPoint(new DOMPoint(28, 0));
      c.led = g.getTransform().transformPoint(new DOMPoint(15, 3.2));
    }
    g.restore();
  }

  // ---------- trees, hedges and other things ----------
  function makeTree(x, y, s, seed, o = {}) {
    const r = seeded(seed), cl = [];
    for (let i = 0; i < 16; i++) { const a = r() * TAU, d = Math.sqrt(r()) * 1; cl.push([Math.cos(a) * d * 95, -180 + Math.sin(a) * d * 70 - (r() * 30), 34 + r() * 26]); }
    cl.sort((a, b) => a[1] - b[1]);
    const fruit = o.fruit ? Array.from({ length: 9 }, () => cl[(r() * cl.length) | 0]).map((c) => [c[0] + (r() - 0.5) * c[2], c[1] + (r() - 0.5) * c[2]]) : [];
    return { z: y, draw(g, t) {
      g.save(); g.translate(x, y); g.scale(s, s);
      ell(g, P.shadow, 0, 0, 90, 12);
      poly(g, P.trunk, [-13, 0, -9, -110, -30, -150, -24, -154, -5, -125, -2, -170, 4, -170, 6, -120, 26, -158, 32, -152, 10, -108, 14, 0]);
      line(g, shade(P.trunk, -0.2), 2, [-4, -10, -2, -90]);
      const sway = Math.sin(t * 0.9 + x) * 3;
      for (const [cx, cy, cr] of cl) {
        const dx = sway * (-cy / 220);
        circ(g, P.leaf3, cx + dx + 4, cy + 6, cr);
      }
      for (const [cx, cy, cr] of cl) { const dx = sway * (-cy / 220); circ(g, P.leaf, cx + dx, cy, cr); }
      for (const [cx, cy, cr] of cl) { const dx = sway * (-cy / 220); circ(g, P.leaf2, cx + dx - cr * 0.3, cy - cr * 0.35, cr * 0.5); }
      for (const [fx, fy] of fruit) { circ(g, P.cloth1, fx + sway * (-fy / 220), fy, 6); circ(g, shade(P.cloth1, 0.4), fx - 2 + sway * (-fy / 220), fy - 2, 1.8); }
      g.restore();
    } };
  }
  function bushes(g, r, x0, x1, y, h, flowers) {
    for (let x = x0; x < x1; x += h * 0.7) {
      const rr = h * (0.5 + r() * 0.3);
      circ(g, P.hedge, x, y - rr * 0.6, rr);
      circ(g, shade(P.hedge, 0.18), x - rr * 0.3, y - rr * 0.9, rr * 0.45);
    }
    if (flowers) for (let i = 0; i < (x1 - x0) / 9; i++) circ(g, P[pick(['flower', 'flower2', 'flower3', 'white'])], x0 + r() * (x1 - x0), y - r() * h * 0.9, 2.6);
  }
  function hills(g, r, y, c, h) {
    g.beginPath(); g.moveTo(0, y);
    for (let x = 0; x <= W; x += 40) g.lineTo(x, y - h * (0.5 + 0.5 * Math.sin(x / 180 + r() * 0.4)) - r() * 14);
    g.lineTo(W, y); g.closePath(); fill(g, c);
  }
  // Grass tufts, only where the picture is already grass (never on a drive, path or paving); `len` < 1: mowed short.
  function tufts(g, r, x0, x1, y0, y1, n, c, len = 1) {
    const cw = g.canvas.width, ch = g.canvas.height, img = g.getImageData(0, 0, cw, ch).data, T = g.getTransform();
    const lawn = [P.grass, P.grass2].map((h) => { const m = /^#([0-9a-f]{6})$/i.exec(h); return m ? [0, 8, 16].map((b) => (parseInt(m[1], 16) >> (16 - b)) & 255) : null; }).filter(Boolean);
    const onGrass = (x, y) => {
      const px = Math.round(T.a * x + T.e), py = Math.round(T.d * y + T.f);
      if (px < 0 || py < 0 || px >= cw || py >= ch) return false;
      const k = (py * cw + px) * 4;
      return lawn.some(([R0, G0, B0]) => Math.abs(img[k] - R0) + Math.abs(img[k + 1] - G0) + Math.abs(img[k + 2] - B0) < 12);
    };
    g.strokeStyle = c; g.lineWidth = 1.6; g.beginPath();
    for (let i = 0; i < n; i++) { const x = x0 + r() * (x1 - x0), y = y0 + r() * (y1 - y0), s = sc(y) * 7 * len; if (!onGrass(x, y) || !onGrass(x - s * 0.6, y - s) || !onGrass(x + s * 0.5, y - s * 1.1)) continue; g.moveTo(x - s * 0.6, y - s); g.lineTo(x, y); g.lineTo(x + s * 0.5, y - s * 1.1); }
    g.stroke();
  }
  // Where a lawn has been mowed: a grid of 8-px cells over its rows, filled in under the mower as it goes; the
  // picture shows the short-grass copy of the lawn there (bgMowed).
  function mowMap(y0, y1) { const cols = Math.ceil(W / 8), rows = Math.ceil((y1 - y0) / 8); return { y0, y1, cols, rows, cut: new Uint8Array(cols * rows), any: false }; }
  function mowCut(m, a) {
    // The cut runs from under the person to the front of the deck, 98 px ahead (as drawn), and half a row (16 px)
    // either side, so the turns at the ends of the rows join up. Every bit of the way since the last frame is cut,
    // however far he went in it (a time-lapse, a slow frame).
    const x0 = a.mx ?? a.x, y0 = a.my ?? a.y, n = Math.max(1, Math.ceil(Math.hypot(a.x - x0, a.y - y0) / 12));
    a.mx = a.x; a.my = a.y;
    for (let k = 1; k <= n; k++) {
      const x = x0 + ((a.x - x0) * k) / n, y = y0 + ((a.y - y0) * k) / n, xa = x - a.dir * 20 * a.s, xb = x + a.dir * 98 * a.s;
      const c0 = Math.max(0, Math.floor(Math.min(xa, xb) / 8)), c1 = Math.min(m.cols - 1, Math.floor(Math.max(xa, xb) / 8));
      const r0 = Math.max(0, Math.floor((y - 16 - m.y0) / 8)), r1 = Math.min(m.rows - 1, Math.floor((y + 16 - m.y0) / 8));
      for (let r = r0; r <= r1; r++) for (let c = c0; c <= c1; c++) { m.cut[r * m.cols + c] = 1; m.any = true; }
    }
  }
  function road(g, r, y) {
    rect(g, P.pave, 0, y, W, 32);
    for (let x = 0; x < W; x += 64) rect(g, P.pave2, x, y, 2, 32);
    rect(g, P.kerb, 0, y + 32, W, 7); rect(g, shade(P.kerb, -0.18), 0, y + 38, W, 3);
    rect(g, P.road, 0, y + 41, W, H - y - 41);
    for (let i = 0; i < 18; i++) ell(g, shade(P.road, -0.07), r() * W, y + 50 + r() * (H - y - 50), 30 + r() * 40, 4 + r() * 4);
    const my = y + 41 + (H - y - 41) * 0.46;
    for (let x = 10; x < W; x += 96) rect(g, P.line, x, my, 54, 5);
  }
  function win(g, x, y, w, h, o, L) {
    const fr = o.frame || P.trim;
    rect(g, fr, x - 4, y - 4, w + 8, h + 8);
    rect(g, P.glass, x, y, w, h);
    g.save(); g.beginPath(); g.rect(x, y, w, h); g.clip();
    rect(g, P.glass2, x, y + h * 0.55, w, h * 0.45);
    g.globalAlpha = 0.35; poly(g, P.white, [x + w * 0.1, y + h, x + w * 0.42, y, x + w * 0.58, y, x + w * 0.26, y + h]); g.globalAlpha = 1;
    if (o.curtain) { rect(g, o.curtain, x, y, w * 0.2, h); rect(g, o.curtain, x + w * 0.8, y, w * 0.2, h); for (let k = 0; k < 3; k++) { rect(g, shade(o.curtain, -0.15), x + w * 0.05 * (k + 1), y, 1.5, h); rect(g, shade(o.curtain, -0.15), x + w * (0.84 + 0.05 * k), y, 1.5, h); } }
    if (o.blind) for (let yy = y + 4; yy < y + h * 0.4; yy += 5) rect(g, shade(P.white, -0.1), x, yy, w, 2);
    g.restore();
    if (o.cross !== false) { rect(g, fr, x + w / 2 - 2, y, 4, h); if (h > w * 0.7) rect(g, fr, x, y + h / 2 - 2, w, 4); }
    if (o.sill !== false) rect(g, shade(fr, -0.15), x - 8, y + h + 3, w + 16, 6);
    if (o.shutter) { rect(g, o.shutter, x - 24, y - 4, 16, h + 8); rect(g, o.shutter, x + w + 8, y - 4, 16, h + 8); for (let yy = y; yy < y + h; yy += 7) { rect(g, shade(o.shutter, -0.2), x - 22, yy, 12, 2); rect(g, shade(o.shutter, -0.2), x + w + 10, yy, 12, 2); } }
    if (L && o.lit !== false && (o.lit || o.litP == null || R() < o.litP)) L.push({ t: 'win', x, y, w, h, fr, cross: o.cross !== false, curtain: o.curtain });
  }
  const lampGlow = (L, x, y, r = 90) => L && L.push({ t: "glow", x, y, r });
  function streetLamp(x, base, h, side = 1) {
    return { z: base, draw(g) {
      rect(g, P.metal2, x - 3, base - h, 6, h); rect(g, shade(P.metal2, -0.2), x - 5, base - 14, 10, 14);
      line(g, P.metal2, 4, [x, base - h, x + side * 34, base - h - 10]);
      rrect(g, P.dark, x + side * 34 - 14, base - h - 16, 28, 9, 4); rect(g, P.lamp, x + side * 34 - 10, base - h - 8, 20, 3);
    }, glow: [x + side * 34, base - h - 4] };
  }

  // ---------- the places ----------
  // Each: bg (the still picture, drawn once; lit windows and lamps listed in L for the night), props (still
  // things that people pass behind or in front of, by depth), cams, and who comes along (spawns, by day and night).
  const footpath = (y, x0 = -80, x1 = W + 80) => (R() < 0.5 ? [[x0, y], [x1, y]] : [[x1, y], [x0, y]]);
  const traffic = (lanes, night, types = ['hatch', 'sedan', 'suv', 'ute', 'sports', 'hatch', 'sedan']) => () => {
    const [y, dir] = pick(lanes), type = R() < 0.07 ? 'van' : R() < 0.05 ? 'bus' : pick(types), x0 = dir > 0 ? -320 : W + 320;
    return vehicle(type, { pts: [[x0, y], [W - x0, y]], speed: rnd(160, 230), livery: type === 'van' ? 'PARCELS' : null, color: type === 'van' ? P.white : type === 'bus' ? P.cloth4 : undefined, night });
  };
  const walker = (y, night, extra = {}) => () => {
    const r = R(), dir = R() < 0.5 ? 1 : -1;
    const pts = dir > 0 ? [[-80, y + rnd(-6, 6)], [W + 80, y + rnd(-6, 6)]] : [[W + 80, y + rnd(-6, 6)], [-80, y + rnd(-6, 6)]];
    if (!night && r < 0.18) {
      const p = person({ pts, item: 'leash', speed: 56 });
      const d = animal('dog', { pts: pts.map((q) => [q[0] + dir * 70, q[1] + 4]), speed: 56, stride: 0.07, col: P[pick(['dog', 'white', 'black', 'dog2'])] });
      p.pet = d; return [p, d];
    }
    if (!night && r < 0.3) return person({ pts, act: 'jog', lookAs: { hair: pick(['pony', 'short', 'cap', 'bald']), long: false } });
    if (!night && r < 0.4 && extra.pram !== false) return person({ pts, item: 'pram', speed: 44 });
    if (!night && r < 0.5) { const a = person({ pts, size: 0.68, lookAs: { pack: P[pick(['cloth1', 'cloth2', 'cloth3'])] }, speed: 58 }), b = person({ pts: pts.map((q) => [q[0] - dir * 46, q[1] + 3]), size: 0.72, lookAs: { pack: P[pick(['cloth5', 'cloth6'])] }, speed: 58 }); return [a, b]; }
    return person({ pts, item: pick([null, null, 'phone', 'bag', 'coffee', 'satchel']), speed: night ? rnd(60, 75) : rnd(46, 62), ...extra });
  };

  function backyard() {
    const tree = makeTree(1170, 478, 1.15, 5, { fruit: true });
    const line_ = { z: 600, draw(g, t) {
      const x = 840, y = 600;
      line(g, P.metal2, 4, [x, y, x, y - 150]); line(g, P.metal2, 3, [x - 120, y - 140, x + 120, y - 140]); line(g, P.metal2, 2, [x - 120, y - 140, x, y - 150, x + 120, y - 140]);
      const cl = [[-110, P.cloth1, 26, 34], [-80, P.white, 30, 40], [-44, P.cloth2, 28, 30], [10, P.cloth3, 34, 44], [52, P.cloth6, 24, 28], [84, P.white, 30, 22]];
      for (const [dx, c, w, h] of cl) {
        const s = Math.sin(t * 1.6 + dx) * 4;
        poly(g, c, [x + dx, y - 140, x + dx + w, y - 140, x + dx + w + s, y - 140 + h, x + dx + s, y - 140 + h]);
        rect(g, P.amber, x + dx + 2, y - 143, 3, 6); rect(g, P.amber, x + dx + w - 5, y - 143, 3, 6);
      }
      ell(g, P.shadow, x, y, 30, 5);
    } };
    const cams = [cam(456, 246, { side: -1, aim: 0.9 }), cam(240, 246, { side: 1, aim: 0.8, dome: 1 }), cam(1344, 392, { side: -1, flood: 1, aim: 2.6 })];
    return { name: 'BACKYARD', lawn: [470, 770], mow: mowMap(496, 770), cams, props: [tree, line_], alert: 'Person in the backyard',
      bg(g, L, mowed) {
        const r = seeded(11);
        hills(g, r, 470, P.hill2, 150); hills(g, r, 470, P.hill, 100);
        for (let i = 0; i < 6; i++) { const x = 560 + i * 170 + r() * 40; poly(g, P.roof2, [x, 360, x + 60, 300, x + 120, 360]); rect(g, P.render2, x + 10, 360, 100, 20); }
        // house
        rect(g, P.brick, 40, 64, 46, 60); rect(g, shade(P.brick, -0.2), 34, 58, 58, 10); rect(g, P.soil, 48, 44, 12, 16); rect(g, P.soil, 66, 46, 12, 14);
        rect(g, P.board, -150, 228, 620, 242);
        for (let y = 240; y < 470; y += 14) rect(g, P.board2, -150, y, 620, 2);
        g.save(); path(g, [-180, 236, 500, 236, 342, 104, -42, 104]); g.closePath(); g.clip();
        rect(g, P.tile, -200, 90, 720, 150);
        for (let y = 112, k = 0; y < 240; y += 15, k++) { rect(g, shade(P.tile, -0.18), -200, y, 720, 2.5); for (let x = -200 + (k % 2) * 13; x < 520; x += 26) rect(g, shade(P.tile, -0.12), x, y - 13, 2, 13); }
        g.restore();
        line(g, shade(P.tile, -0.3), 6, [-42, 104, 342, 104]); line(g, shade(P.tile, -0.2), 4, [342, 104, 500, 236]);
        rect(g, P.trim, -180, 232, 690, 9); rect(g, P.metal, -180, 241, 690, 6); rect(g, P.metal, 462, 247, 6, 223);
        win(g, -70, 290, 120, 112, { curtain: P.cloth4, lit: true }, L); win(g, 108, 290, 120, 112, { curtain: P.cloth3, lit: true }, L);
        rect(g, P.trim, 286, 300, 74, 170); rect(g, P.door, 292, 306, 62, 164); rect(g, P.glass2, 302, 318, 42, 64); rect(g, shade(P.door, -0.2), 302, 396, 42, 4); circ(g, P.metal, 344, 404, 3.5);
        rrect(g, P.dark, 384, 318, 14, 22, 4); rect(g, P.lamp, 387, 324, 8, 10); lampGlow(L, 391, 330, 70);
        // deck, BBQ, chairs
        rect(g, P.board2, -150, 470, 640, 26); for (let x = -150; x < 490; x += 22) rect(g, shade(P.board2, -0.12), x, 470, 2, 26); rect(g, shade(P.board2, -0.3), -150, 494, 640, 5);
        rrect(g, P.dark, 30, 412, 86, 34, 8); rect(g, shade(P.dark, 0.2), 30, 430, 86, 4); rect(g, P.metal2, 24, 444, 98, 6); line(g, P.metal2, 4, [40, 450, 36, 476]); line(g, P.metal2, 4, [106, 450, 110, 476]); line(g, P.metal, 3, [44, 412, 102, 412]);
        for (const x of [170, 232]) { rrect(g, P.cloth4, x, 430, 40, 8, 3); line(g, shade(P.cloth4, -0.3), 4, [x + 2, 438, x + 2, 474]); line(g, shade(P.cloth4, -0.3), 4, [x + 38, 438, x + 38, 474]); rrect(g, P.cloth4, x + 34, 396, 7, 40, 3); }
        rect(g, P.grass, 0, 470, W, 300);
        // fence and garden bed
        for (let x = 470, k = 0; x < W; x += 18, k++) { poly(g, k % 2 ? P.board2 : shade(P.board2, -0.06), [x, 470, x, 358, x + 8, 350, x + 17, 358, x + 17, 470]); rect(g, shade(P.board2, -0.2), x + 16, 358, 2, 112); }
        rect(g, shade(P.board2, -0.25), 470, 380, W, 6); rect(g, shade(P.board2, -0.25), 470, 440, W, 6);
        rect(g, P.soil, 470, 470, 850, 30); for (let i = 0; i < 70; i++) circ(g, shade(P.soil, -0.2), 470 + r() * 850, 474 + r() * 24, 2);
        for (let x = 500; x < 1300; x += 44) { circ(g, P.leaf3, x, 470, 14); circ(g, P.leaf2, x - 4, 464, 8); if (r() < 0.5) { circ(g, P.cloth1, x + 6, 466, 4); circ(g, P.cloth1, x - 6, 472, 3.5); } }
        for (const x of [560, 760, 1010]) { line(g, P.leaf3, 4, [x, 480, x, 370]); ell(g, P.leaf2, x + 10, 420, 12, 5, -0.5); ell(g, P.leaf2, x - 10, 440, 12, 5, 0.5); circ(g, P.flower2, x, 364, 18); for (let a = 0; a < TAU; a += TAU / 12) circ(g, shade(P.flower2, -0.1), x + Math.cos(a) * 16, 364 + Math.sin(a) * 16, 5); circ(g, P.soil, x, 364, 9); }
        // shed
        rect(g, P.render2, 1336, 392, 186, 78); for (let x = 1336; x < 1522; x += 12) rect(g, shade(P.render2, -0.08), x, 392, 2, 78);
        poly(g, P.roof2, [1320, 396, 1538, 396, 1429, 336]); for (let k = 0; k < 9; k++) line(g, shade(P.roof2, -0.2), 1.5, [1429, 338, 1330 + k * 25, 396]);
        rect(g, P.door2, 1400, 408, 58, 62); rect(g, shade(P.door2, -0.2), 1428, 408, 2, 62); circ(g, P.metal, 1420, 440, 2.5);
        win(g, 1474, 412, 32, 26, { frame: P.trim, sill: false }, null);
        // lawn
        rect(g, P.grass, 0, 496, W, 274); rect(g, P.grass, 470, 498, W, 10);
        for (let k = 0; k < 9; k++) poly(g, P.grass2, [480 + k * 130, 500, 545 + k * 130, 500, 545 + k * 150 - 160, 770, 480 + k * 150 - 160, 770]);
        tufts(g, r, 0, W, 520, 760, 260, P.grass3, mowed ? 0.35 : 1);
        if (mowed) { g.globalAlpha = 0.12; rect(g, P.white, 0, 496, W, 274); g.globalAlpha = 1; }
        for (const [x, y] of [[360, 520], [420, 560], [470, 606], [520, 652], [560, 700]]) { ell(g, shade(P.stone, -0.15), x, y + 3, 30 * sc(y), 9 * sc(y)); ell(g, P.stone, x, y, 30 * sc(y), 9 * sc(y)); }
        circ(g, P.cloth1, 650, 660, 9); rect(g, P.white, 643, 658, 14, 3);
        road(g, r, 770);
      },
      spawns: [
        { day: 1, every: [70, 999], first: 0, make: () => {
          // Up and down the whole lawn, a row at a time, from the front row to the back.
          const ys = [760, 728, 696, 664, 632, 600, 568, 536], pts = [[-90, ys[0]]];
          ys.forEach((y, i) => { if (i) pts.push([i % 2 ? 1500 : 70, y]); pts.push([i % 2 ? 70 : 1500, y]); });
          pts.push([-120, 520]);
          // In the 24-hour time-lapse he goes faster still, so the whole lawn is done in the day (by about 16:00).
          return person({ pts, item: 'mower', speed: mode === 'tl24' ? 320 : 46, homeAtDusk: true, lookAs: { hair: 'cap', hat: P.cloth3, top: P.cloth2, long: false } });
        } },
        { day: 1, every: [26, 50], first: 8, make: () => person({ pts: [[W + 80, 512], [1200, 506, 3], [960, 506, 3], [700, 506, 3], [-80, 512]], item: 'can', speed: 40, lookAs: { hair: pick(['bun', 'short', 'long']) } }) },
        { day: 1, every: [40, 70], first: 12, make: fetchGame },
        { every: [36, 60], first: 3, make: (night) => animal('cat', { night, fixS: 0.82, zf: 470, tilts: true, col: pick([P.cat2, P.black, P.fox, P.cat2]),
          // along the fence (behind the tree), a pause, a leap onto the roof, up the slope, a sit on the ridge, then away
          pts: [[W + 60, 352], [560, 352], [524, 352, 1.1], [478, 224, 0, null, null, 'jump'], [344, 108], [160, 106, 2.8], [-120, 106]] }) },
        { night: 1, every: [26, 40], first: 2, make: () => person({ act: 'sneak', speed: 46, item: 'torch', alert: true, lookAs: { hair: 'beanie', hat: P.black, top: P.black, stripes: P.cloth8, pants: P.black, mask: true, jacket: null, pack: null, long: true, glasses: false, beard: false },
          pts: [[W + 80, 640], [1450, 520], [1440, 486, 3.2, 'crouch'], [1250, 560, 1.4, 'look'], [-140, 700, 0, null, (a) => { a.act = 'jog'; a.speed = 150; a.item = null; }]],
          sack: true }) },
        { night: 1, every: [30, 60], make: () => animal('fox', { night: true, pts: footpath(rnd(560, 720)), speed: 85 }) },
        { every: [8, 18], make: walkerAt(786) },
        { every: [5, 12], make: trafficAt([[842, -1], [884, 1]]) },
        { every: [18, 40], first: 4, make: (night) => flock(night) },
      ] };
  }
  // A game of fetch: someone walks in with a dog and throws a ball; the ball bounces and rolls to a stop,
  // the dog brings it back, and after a few throws they walk off the other side together.
  function fetchGame() {
    const dir = R() < 0.5 ? 1 : -1, x0 = dir > 0 ? -70 : W + 70, y = rnd(640, 700), sx = dir > 0 ? rnd(200, 420) : W - rnd(200, 420);
    const owner = person({ pts: [[x0, y], [sx, y, 1e9]], item: null, speed: 52, lookAs: { hair: pick(['short', 'bun', 'cap', 'long']) } });
    const dog = animal('dog', { pts: [[x0 - dir * 50, y + 14], [sx + dir * 46, y + 14, 1e9]], speed: 240, stride: 0.07, col: P[pick(['dog', 'white', 'dog2'])] });
    const go = (a, pts) => { const l = pts[pts.length - 1]; if (l[2] == null) l[2] = 1e9; a.pts = pts; a.i = 0; a.wait = 0; a.still = false; a.pose = null; };
    const hold = (a) => go(a, [[a.x, a.y, 1e9]]);
    const arrived = (a) => a.i >= a.pts.length;
    const hand = (p, t) => [p.x + p.dir * t[0] * p.s, p.y + t[1] * p.s];   // the person's front hand for an arm target
    let phase = 'enter', throws = 2 + ((R() * 3) | 0), pause = 0;
    const ball = { kind: 'ball', z: y, x: x0, y, h: 0, vx: 0, vy: 0, gy: 0, held: 'dog', at: null,
      upd(dt) {
        if (this.held === 'dog') { this.at = [dog.x + dog.dir * 42 * dog.s, dog.y - 36 * dog.s]; this.x = this.at[0]; this.y = dog.y + 1; }
        else if (this.held === 'owner') { const t = owner.pose === 'crouch' ? [34, -40] : owner.pose === 'windup' ? [-14, -118] : [24, -70]; this.at = hand(owner, t); this.x = this.at[0]; this.y = owner.y + 1; }
        else {
          this.at = null;
          this.x += this.vx * dt; this.y += this.gy * dt; this.vy += 900 * dt; this.h -= this.vy * dt;
          if (this.h <= 0) { this.h = 0; this.vy = Math.abs(this.vy) > 70 ? -Math.abs(this.vy) * 0.5 : 0; const f = Math.max(0, 1 - 2.4 * dt); this.vx *= f; this.gy *= f; }
          if (this.x < 60 || this.x > W - 60) { this.x = Math.max(60, Math.min(W - 60, this.x)); this.vx = -this.vx * 0.4; }
          this.y = Math.max(600, Math.min(745, this.y));
        }
        this.z = this.y + 2;
        pause -= dt;
        if (phase === 'enter' && arrived(owner) && arrived(dog)) { hold(owner); hold(dog); this.held = 'dog'; phase = 'give'; pause = 0; }
        else if (phase === 'give') {
          // the dog drops the ball into the owner's hand: crouch, take it, stand up
          dog.dir = dog.dir0 = owner.x > dog.x ? 1 : -1;
          if (!owner.pose) { owner.dir = owner.dir0 = dog.x > owner.x ? 1 : -1; owner.pose = 'crouch'; pause = 0.9; }
          else if (owner.pose === 'crouch' && pause < 0.45 && this.held === 'dog') this.held = 'owner';
          else if (owner.pose === 'crouch' && pause <= 0) { owner.pose = 'stand'; pause = 0.4; }
          else if (owner.pose === 'stand' && pause <= 0) {
            if (throws > 0) { phase = 'windup'; owner.dir = owner.dir0 = owner.x < W / 2 ? 1 : -1; owner.pose = 'windup'; pause = 0.5; }
            else { owner.pose = null; this.held = 'owner'; const out = owner.x < W / 2 ? W + 90 : -90; go(owner, [[out, owner.y, 0]]); go(dog, [[out + Math.sign(out - owner.x) * 50, dog.y, 0]]); phase = 'leave'; }
          }
        } else if (phase === 'windup' && pause <= 0) {
          const tdir = owner.dir; owner.pose = 'release';
          this.held = null; [this.x] = hand(owner, [32, -104]); this.y = owner.y; this.h = 95; this.vx = tdir * rnd(320, 440); this.vy = -rnd(240, 340); this.gy = rnd(-50, 50);
          phase = 'flying'; throws--; pause = 0.35;
        } else if (phase === 'flying') {
          if (owner.pose === 'release' && pause <= 0) owner.pose = null;
          if (this.h === 0 && this.vy === 0 && Math.abs(this.vx) < 10) { this.vx = 0; this.gy = 0; go(dog, [[this.x - Math.sign(this.x - dog.x) * 40 * dog.s, this.y - 1]]); phase = 'fetch'; }
        } else if (phase === 'fetch' && arrived(dog)) { owner.pose = null; this.held = 'dog'; const side = dog.x > owner.x ? 1 : -1; go(dog, [[owner.x + side * 50 * owner.s, owner.y + 6]]); phase = 'back'; }
        else if (phase === 'back' && arrived(dog)) { dog.dir = dog.dir0 = owner.x > dog.x ? 1 : -1; hold(dog); phase = 'give'; owner.pose = null; }
        if (owner.gone && dog.gone) this.gone = true;
      },
      draw(g) {
        const s = sc(this.y);
        if (this.at) { circ(g, P.cloth3, this.at[0], this.at[1], 6 * s); line(g, P.white, 1.3 * s, [this.at[0] - 4.5 * s, this.at[1], this.at[0] + 4.5 * s, this.at[1]]); return; }
        ell(g, P.shadow, this.x, this.y, 8 * s, 2.5 * s); const by = this.y - (this.h + 8) * s; circ(g, P.cloth3, this.x, by, 8 * s); line(g, P.white, 1.6 * s, [this.x - 6 * s, by, this.x + 6 * s, by]);
      } };
    return [ball, owner, dog];
  }
  // A learned state GAZE watches (a gate, a window): a dashed area and a tag with its state, flashing when it
  // changes. st: { name, on, off, area: [x, y, w, h], open, changed }.
  function stateTag(g, st) {
    const col = st.open ? P.gateopen : P.gateshut, fresh = sceneT - st.changed < 1.2, [ax, ay, aw, ah] = st.area, cx = ax + aw / 2;
    g.save(); g.setLineDash([6, 5]); g.strokeStyle = col; g.lineWidth = fresh ? 3 : 2; g.strokeRect(ax, ay, aw, ah); g.restore();
    const label = `◆ ${st.name} · ${st.open ? st.on || 'OPEN' : st.off || 'CLOSED'}`;
    g.font = '800 13px system-ui, -apple-system, "Segoe UI", sans-serif'; const tw = g.measureText(label).width + 14, ty = ay - 26;
    if (fresh) { g.globalAlpha = 0.35; rrect(g, col, cx - tw / 2 - 4, ty - 4, tw + 8, 26, 6); g.globalAlpha = 1; }
    rrect(g, col, cx - tw / 2, ty, tw, 18, 4); text(g, P.ink, label, cx, ty + 13, 13, 800, 'center');
  }
  function setState(st, open) { if (open !== st.open) { st.open = open; st.changed = sceneT; } }
  function walkerAt(y, extra) { return (night) => walker(y, night, extra)(); }
  function trafficAt(lanes, types) { return (night) => (night && R() < 0.4 ? null : traffic(lanes, night, types)()); }

  function street() {
    const trees = [makeTree(566, 796, 0.62, 21), makeTree(1066, 796, 0.6, 22)];
    const pole = (x) => ({ z: 794, draw(g) { rect(g, P.trunk, x - 5, 150, 10, 646); rect(g, shade(P.trunk, -0.2), x - 50, 172, 100, 7); for (const dx of [-40, -10, 30]) rect(g, P.white, x + dx, 164, 6, 9); } });
    // Parked along the kerb, nose to the traffic's direction in the near lane (not across the drives).
    const parked = { z: 826, draw(g, t) { drawVehicle(g, { type: 'suv', x: 165, y: 826, s: sc(826) * CAR_SCALE, dir: -1, color: P.car6, driver: null, rot: 0 }, t); } };
    const parked2 = { z: 826, draw(g, t) { drawVehicle(g, { type: 'sports', x: 1560, y: 826, s: sc(826) * CAR_SCALE, dir: -1, color: P.car1, driver: null, rot: 0 }, t); } };
    const letter = (x) => ({ z: 744, draw(g) { rect(g, P.brick, x - 12, 704, 24, 40); rect(g, shade(P.brick, -0.25), x - 14, 700, 28, 6); rect(g, P.dark, x - 7, 714, 14, 4); } });
    // A picket fence along the front gardens (gaps for the drives) with a gate on the path to the middle house.
    const gaps = [[322, 560], [784, 842], [1290, 1412]];
    const gateSt = { name: 'FRONT GATE', area: [772, 664, 82, 68], open: false, changed: -9 };
    // fences between the properties, from the houses down to the front fence (cats jump them)
    const sideFence = (xa, xb) => ({ z: 600, draw(g) {
      const n = 22, top = [];
      for (let i = 0; i <= n; i++) { const k = i / n, y = 474 + (724 - 474) * k, x = xa + (xb - xa) * k, s2 = sc(y) / sc(724), h = 44 * s2; rect(g, P.white, x - 6 * s2, y - h, 12 * s2, h); rect(g, shade(P.white, -0.18), x + 4 * s2, y - h, 2 * s2, h); top.push([x, y - h * 0.8, y - h * 0.35]); }
      for (const j of [1, 2]) { g.beginPath(); top.forEach((q, i) => (i ? g.lineTo(q[0], q[j]) : g.moveTo(q[0], q[j]))); g.strokeStyle = shade(P.white, -0.14); g.lineWidth = 6; g.stroke(); }
    } });
    const fences = [sideFence(604, 556), sideFence(1000, 1060)];
    // the bedroom window: opened and closed now and then, a learned state GAZE watches
    const winSt = { name: 'BEDROOM WINDOW', area: [634, 236, 94, 86], open: false, changed: -9, next: rnd(4, 9), k: 0 };
    const sash = { z: -40, draw(g, t) {
      const k = winSt.k; if (k < 0.02) return;
      const gap = 30 * k;
      rect(g, night ? P.lit : shade(P.dark, 0.15), 645, 312 - gap, 72, gap);
      rect(g, P.trim, 643, 312 - gap - 4, 76, 5);
      g.globalAlpha = 0.9; poly(g, P.cloth2, [650, 312 - gap, 664, 312 - gap, 662 + Math.sin(t * 3) * 4, 312 + 8 * k, 648 + Math.sin(t * 3 + 1) * 3, 312 + 4 * k]); g.globalAlpha = 1;
    } };
    // a parcel left on the porch: GAZE sees the package and keeps track of it until it's collected
    const parcelSt = { name: 'PARCEL', on: 'DELIVERED', off: 'COLLECTED', area: [764, 446, 62, 50], open: false, changed: -99 };
    let parcel = null, collector = null;
    const dropParcel = () => {
      parcel = { kind: 'parcel', cat: 'package', label: 'PACKAGE', x: 792, y: 490, z: 490, s: sc(490), seen: 0, conf: 88 + ((R() * 9) | 0), t: sceneT, upd() {},
        draw(g) { const s2 = this.s; rect(g, shade(P.trunk, 0.35), this.x - 14 * s2, this.y - 20 * s2, 28 * s2, 20 * s2); rect(g, shade(P.trunk, 0.15), this.x - 14 * s2, this.y - 20 * s2, 28 * s2, 4 * s2); rect(g, P.white, this.x - 2 * s2, this.y - 20 * s2, 4 * s2, 20 * s2); } };
      pending.push(parcel); setState(parcelSt, true);
    };
    const toDoor = (onDoor, wait = 1.1) => [[813, 766], [813, 700], [792, 500, wait, 'crouch', onDoor], [813, 700], [813, 766]];
    const gate = { z: 726, k: 0, draw(g) {
      for (let x = 0; x < W; x += 13) if (!gaps.some(([a, b]) => x + 8 > a && x < b)) poly(g, P.white, [x, 726, x, 684, x + 4, 678, x + 8, 684, x + 8, 726]);
      for (const y of [692, 712]) { let x0 = 0; for (const [a, b] of gaps) { rect(g, P.white, x0, y, a - x0, 4); x0 = b; } rect(g, P.white, x0, y, W - x0, 4); }
      for (const x of [780, 842]) { rect(g, shade(P.white, -0.12), x - 2, 674, 8, 54); rect(g, P.white, x - 3, 670, 10, 5); }
      // the gate swings in towards the house: narrower and lifted at its free end as it opens
      const w = 54 * (1 - 0.82 * this.k), lift = 10 * this.k, n = 4;
      for (let i = 0; i < n; i++) { const x = 786 + (i / n) * w, up = lift * (i / n); poly(g, shade(P.white, -0.06 * this.k), [x, 726 - up, x, 686 - up, x + 2.5, 681 - up, x + w / n - 3, 686 - up, x + w / n - 3, 726 - up]); }
      line(g, P.white, 4, [786, 694, 786 + w, 694 - lift]); line(g, P.white, 4, [786, 714, 786 + w, 714 - lift]);
    } };
    const cams = [cam(504, 334, { side: -1, aim: 1.6, flood: 1 }), cam(848, 414, { side: 1, aim: 0.6, dome: 1 }), cam(1554, 274, { side: -1, aim: 2.2 }), cam(1114, 274, { side: 1, aim: 0.9 })];
    return { name: 'STREET', lawn: [470, 746], cams, props: [...trees, pole(286), pole(1306), parked, parked2, letter(342), letter(1160), gate, ...fences, sash], alert: 'Person trying car doors',
      tick(dt) {
        const near = actors.some((a) => a.kind === 'person' && Math.abs(a.x - 813) < 40 && a.y > 676 && a.y < 752);
        gate.k = Math.max(0, Math.min(1, gate.k + (near ? dt * 2.2 : -dt * 0.9)));
        setState(gateSt, gate.k > 0.35);
        if (sceneT > winSt.next) { setState(winSt, !winSt.open); winSt.next = sceneT + (winSt.open ? rnd(7, 12) : rnd(6, 11)); }
        winSt.k = Math.max(0, Math.min(1, winSt.k + (winSt.open ? dt : -dt) * 1.5));
        // someone comes home a little after the parcel arrives and takes it in
        if (parcel && !collector && sceneT - parcel.t > 7) {
          const pts = footpath(768);
          collector = person({ pts: [pts[0], ...toDoor((a) => { parcel.gone = true; a.item = 'box'; setState(parcelSt, false); }), pts[1]], speed: rnd(50, 58), item: null });
          pending.push(collector);
        }
        if (parcel && parcel.gone && collector && collector.gone) { parcel = null; collector = null; }
      },
      overlay(g) { stateTag(g, gateSt); stateTag(g, winSt); if (parcel || sceneT - parcelSt.changed < 4) stateTag(g, parcelSt); },
      bg(g, L) {
        const r = seeded(23);
        hills(g, r, 470, P.hill2, 130); hills(g, r, 470, P.hill, 70);
        for (const x of [286, 1306]) { g.beginPath(); g.moveTo(-10, 180); g.quadraticCurveTo(x / 2, 230, x, 172); g.quadraticCurveTo((x + 1306) / 2, 222, 1306, 172); g.quadraticCurveTo(1460, 220, W + 10, 186); g.strokeStyle = P.ink; g.lineWidth = 1.5; g.stroke(); }
        // brick bungalow
        rect(g, P.brick, 30, 306, 490, 164); for (let y = 312, k = 0; y < 470; y += 10, k++) { rect(g, P.brick2, 30, y, 490, 1.5); for (let x = 30 + (k % 2) * 14; x < 520; x += 28) rect(g, P.brick2, x, y - 9, 1.5, 9); }
        poly(g, P.roof, [6, 312, 544, 312, 444, 218, 106, 218]); for (let y = 230; y < 312; y += 13) line(g, shade(P.roof, -0.15), 1.5, [106 - (y - 218) * 1.06, y, 444 + (y - 218) * 1.06, y]);
        rect(g, P.trim, 4, 308, 542, 7);
        win(g, 60, 346, 100, 80, { curtain: P.cloth6, litP: 0.8 }, L); win(g, 196, 346, 90, 80, { blind: 1, litP: 0.6 }, L);
        rect(g, P.trim, 306, 360, 46, 110); rect(g, P.door2, 310, 364, 38, 106); circ(g, P.metal, 342, 418, 3); rrect(g, P.dark, 296, 370, 8, 14, 3); lampGlow(L, 300, 378, 60);
        rect(g, P.metal, 362, 360, 140, 110); for (let y = 366; y < 470; y += 9) rect(g, shade(P.metal, -0.15), 362, y, 140, 2);
        poly(g, P.pave2, [362, 470, 502, 470, 568, 800, 318, 800]);
        // two-storey weatherboard
        rect(g, P.board, 610, 214, 400, 256); for (let y = 226; y < 470; y += 13) rect(g, P.board2, 610, y, 400, 2);
        poly(g, P.roof2, [588, 220, 1032, 220, 810, 108]); line(g, shade(P.roof2, -0.3), 5, [588, 220, 810, 108, 1032, 220]);
        circ(g, P.trim, 810, 170, 18); circ(g, P.glass2, 810, 170, 13);
        for (const x of [640, 760, 880]) win(g, x, 240, 82, 76, { curtain: P.cloth2, litP: 0.5 }, L);
        win(g, 640, 360, 96, 80, { curtain: P.cloth7, litP: 0.7 }, L); win(g, 890, 360, 96, 80, { blind: 1, litP: 0.7 }, L);
        rect(g, P.trim, 780, 362, 58, 108); rect(g, P.cloth1, 785, 367, 48, 103); for (const yy of [376, 420]) rect(g, shade(P.cloth1, -0.15), 792, yy, 34, 34); circ(g, P.amber, 826, 420, 3);
        rect(g, P.roof2, 750, 344, 118, 12); rect(g, P.trim, 756, 356, 6, 114); rect(g, P.trim, 856, 356, 6, 114); lampGlow(L, 809, 362, 70);
        // modern house
        rect(g, P.render, 1110, 262, 440, 208); for (let x = 1112; x < 1246; x += 10) rect(g, x % 20 ? P.trunk : shade(P.trunk, 0.15), x, 262, 10, 208);
        rect(g, P.dark, 1090, 248, 480, 16);
        for (const x of [1272, 1420]) { win(g, x, 288, 104, 64, { frame: P.dark, cross: false, litP: 0.6 }, L); win(g, x, 378, 104, 70, { frame: P.dark, blind: x > 1300, litP: 0.7 }, L); }
        rect(g, P.dark, 1180, 340, 48, 130); rect(g, P.glass2, 1186, 348, 8, 110);
        poly(g, P.pave2, [1240, 470, 1460, 470, 1500, 690, 1200, 690]); poly(g, P.pave2, [1300, 690, 1400, 690, 1420, 800, 1290, 800]);
        // lawns, paths, footpath
        rect(g, P.grass, 0, 470, W, 276); poly(g, P.pave2, [362, 470, 502, 470, 568, 800, 318, 800]); poly(g, P.pave2, [1240, 470, 1460, 470, 1500, 690, 1200, 690]); poly(g, P.pave2, [1300, 690, 1400, 690, 1420, 746, 1290, 746]);
        poly(g, P.path, [790, 470, 830, 470, 846, 746, 780, 746]);
        bushes(g, r, 20, 300, 480, 34, true); bushes(g, r, 620, 770, 478, 30, true); bushes(g, r, 850, 1010, 478, 30, true); bushes(g, r, 1110, 1240, 480, 26, false);
        tufts(g, r, 0, W, 500, 740, 160, P.grass3);
        rect(g, P.pave, 0, 746, W, 40); for (let x = 0; x < W; x += 56) rect(g, P.pave2, x, 746, 2, 40);
        rect(g, P.grass2, 0, 786, W, 14); rect(g, P.kerb, 0, 800, W, 7); rect(g, P.road, 0, 807, W, H - 807);
        for (let i = 0; i < 14; i++) ell(g, shade(P.road, -0.07), r() * W, 820 + r() * 70, 30 + r() * 40, 4 + r() * 4);
        for (let x = 10; x < W; x += 96) rect(g, P.line, x, 851, 54, 5);
      },
      spawns: [
        { day: 1, every: [50, 80], first: 6, make: () => person({ pts: [[W + 80, 766], [1160, 762, 1.6, 'post'], [800, 764, 1.6, 'post'], [342, 762, 1.6, 'post'], [-80, 766]], item: 'satchel', speed: 52, lookAs: { hair: 'cap', hat: P.cloth1, top: P.cloth3, vest: null, bag: P.cloth1 } }) },
        { day: 1, every: [22, 40], first: 3, make: () => { const pts = footpath(768); return person({ pts: [pts[0], [813, 768], [813, 700], [811, 478, rnd(2.5, 4), 'look'], [813, 700], [813, 768], pts[1]], item: pick(['bag', null, 'phone']), speed: rnd(46, 58) }); } },
        { night: 1, every: [40, 70], first: 6, make: () => { const pts = footpath(768); return person({ pts: [pts[0], [813, 768], [813, 700], [811, 478, 2, 'look'], [813, 700], [813, 768], pts[1]], item: 'phone', speed: 52 }); } },
        { day: 1, every: [45, 70], first: 5, make: () => parcel ? null : vehicle('van', { livery: 'PARCELS', color: P.white, speed: 180, pts: [[W + 380, 846], [1320, 846], [900, 826, 17, null, () => {
          pending.push(person({ item: 'box', speed: 58, lookAs: { hair: 'cap', hat: P.cloth1, top: P.cloth1, pants: P.black }, pts: [[900, 812], [860, 790], [840, 772], ...toDoor((a) => { a.item = null; dropParcel(); }), [860, 790], [900, 812, 0, null, (a) => { a.gone = true; }]] }));
        }], [760, 846], [-380, 846]] }) },
        { day: 1, every: [30, 55], first: 9, make: () => { const y = 652, rl = [[W + 60, y], [1098, y], [1000, y, 0, null, null, 'jump'], [626, y], [516, y, 0, null, null, 'jump'], [-60, y]], lr = [[-60, y], [516, y], [626, y, 0, null, null, 'jump'], [1000, y], [1098, y, 0, null, null, 'jump'], [W + 60, y]]; return animal('cat', { pts: R() < 0.5 ? rl : lr, col: pick([P.cat2, P.black, P.fox, P.cat]), fixS: 0.7 }); } },
        { every: [6, 12], make: walkerAt(768) },
        { every: [5, 11], make: trafficAt([[846, -1], [886, 1]]) },
        { day: 1, every: [60, 120], make: () => vehicle('truck', { pts: [[W + 400, 846], [-400, 846]], speed: 95, sign: 'RECYCLING', signC: P.sign, box: P.cloth5 }) },
        { night: 1, every: [28, 44], first: 2, make: () => person({ act: 'sneak', speed: 44, item: 'torch', alert: true, lookAs: { hair: 'hood', top: P.black, pants: P.black, jacket: null, pack: null, long: true, mask: false, glasses: false, beard: false },
          pts: [[W + 80, 770], [1560, 794, 2.6, 'crouch'], [1100, 780, 1.2, 'look'], [700, 792], [230, 794, 3, 'crouch'], [130, 770, 1.2, 'look'], [-100, 770, 0, null, (a) => { a.act = 'jog'; a.speed = 150; }]] }) },
        { night: 1, every: [24, 50], make: (night) => animal('cat', { night, pts: footpath(rnd(700, 740)), col: pick([P.cat2, P.fox, P.cat]) }) },
        { every: [20, 40], first: 3, make: (night) => flock(night) },
      ] };
  }

  function estate() {
    const fountain = { z: 600, draw(g, t) {
      const x = 800, y = 600;
      ell(g, shade(P.stone, -0.2), x, y + 4, 128, 30); ell(g, P.stone, x, y, 124, 28); ell(g, P.water, x, y - 4, 110, 20); ell(g, P.water2, x - 30, y - 8, 40, 5);
      rect(g, P.stone, x - 10, y - 90, 20, 86); ell(g, P.stone, x, y - 90, 46, 10); ell(g, P.water, x, y - 92, 38, 6);
      rect(g, P.stone, x - 6, y - 140, 12, 50); ell(g, P.stone, x, y - 140, 22, 6);
      g.strokeStyle = P.water2; g.lineWidth = 2.5; g.setLineDash([10, 8]); g.lineDashOffset = -t * 40;
      for (const d of [-1, 1]) for (const k of [0.6, 1]) { g.beginPath(); g.moveTo(x, y - 142); g.quadraticCurveTo(x + d * 34 * k, y - 190, x + d * 44 * k, y - 94); g.stroke(); g.beginPath(); g.moveTo(x + d * 40, y - 92); g.quadraticCurveTo(x + d * 90 * k, y - 110, x + d * 100 * k, y - 8); g.stroke(); }
      g.setLineDash([]);
    } };
    const gateSt = { name: 'DRIVEWAY GATE', area: [684, 690, 232, 146], open: false, changed: -9 };
    const wall = { z: 832, k: 0, draw(g) {
      const k = this.k;
      for (const [x0, x1] of [[0, 690], [910, W]]) { rect(g, P.stone, x0, 752, x1 - x0, 80); rect(g, shade(P.stone, 0.1), x0 - 4, 744, x1 - x0 + 8, 11); for (let y = 772; y < 832; y += 20) rect(g, shade(P.stone, -0.1), x0, y, x1 - x0, 2); for (let x = x0, j = 0; x < x1; x += 34, j++) for (let y = 755; y < 832; y += 20) rect(g, shade(P.stone, -0.12), x + ((y / 20) % 2 ? 17 : 0), y, 2, 18); }
      for (const x of [668, 912]) { rect(g, P.stone, x - 24, 690, 48, 142); rect(g, shade(P.stone, 0.12), x - 28, 680, 56, 12); rect(g, shade(P.stone, -0.12), x + 12, 692, 10, 140); rrect(g, P.dark, x - 10, 656, 20, 24, 4); rect(g, P.lamp, x - 6, 662, 12, 12); }
      g.strokeStyle = P.ink; g.lineWidth = 3;
      for (const [x0, d] of [[692, 1], [888, -1]]) { const w = 108 * (1 - 0.85 * k); g.beginPath(); for (let x = 0; x <= w; x += w / 10) { g.moveTo(x0 + d * x, 832); g.lineTo(x0 + d * x, 742 - Math.sin((x / w) * Math.PI) * 16 * (1 - 0.6 * k)); } g.moveTo(x0, 800); g.lineTo(x0 + d * w, 800); g.moveTo(x0, 768); g.lineTo(x0 + d * w, 768); g.stroke(); }
    } };
    const flag = { z: 160, draw(g, t) { rect(g, P.metal2, 798, 92, 4, 82); g.beginPath(); g.moveTo(802, 96); for (let x = 0; x <= 56; x += 8) g.lineTo(802 + x, 96 + Math.sin(t * 4 - x / 10) * 4); for (let x = 56; x >= 0; x -= 8) g.lineTo(802 + x, 128 + Math.sin(t * 4 - x / 10) * 4); g.closePath(); fill(g, P.cloth2); } };
    const limo = { z: 640, draw(g, t) { drawVehicle(g, { type: 'sedan', x: 470, y: 640, s: sc(640) * CAR_SCALE, dir: 1, color: P.car4, driver: null, rot: 0 }, t); } };
    const cams = [cam(196, 262, { side: 1, aim: 0.8 }), cam(1404, 262, { side: -1, aim: 2.3 }), cam(668, 694, { dome: 1 }), cam(912, 694, { dome: 1 }), cam(570, 190, { side: 1, aim: 1.1 })];
    const lamps = [{ glow: [668, 668] }, { glow: [912, 668] }];
    const cypress = [260, 420, 1180, 1340].map((x) => ({ z: 474, draw(g) { poly(g, P.hedge, [x - 22, 474, x, 380, x + 22, 474]); ell(g, shade(P.hedge, 0.2), x - 6, 430, 5, 30); } }));
    return { name: 'ESTATE', cams, props: [fountain, wall, flag, limo, ...cypress], alert: 'Person in the grounds at night', lights: lamps,
      tick(dt) {
        const near = actors.some((a) => (a.visitor && Math.abs(a.x - 800) < 90 && a.y > 730) || (a.kind === 'vehicle' && a.visitor));
        wall.k = Math.max(0, Math.min(1, wall.k + (near ? dt * 1.4 : -dt * 0.7)));
        setState(gateSt, wall.k > 0.3);
      },
      overlay(g) { stateTag(g, gateSt); },
      bg(g, L) {
        const r = seeded(41);
        hills(g, r, 470, P.hill2, 170); hills(g, r, 470, P.hill, 90);
        for (const x of [80, 1520]) for (let k = 0; k < 2; k++) { ell(g, P.leaf3, x + k * 46, 380, 22, 100); ell(g, P.leaf, x + k * 46 - 5, 370, 12, 86); }
        for (const [x0, x1] of [[180, 560], [1040, 1420]]) {
          rect(g, P.render, x0, 252, x1 - x0, 218); poly(g, P.roof2, [x0 - 14, 258, x1 + 14, 258, x1 - 40, 190, x0 + 40, 190]);
          rect(g, P.trim, x0 - 14, 254, x1 - x0 + 28, 8);
          for (let x = x0 + 36; x < x1 - 50; x += 96) { win(g, x, 284, 48, 66, { shutter: P.door2, litP: 0.55 }, L); win(g, x, 384, 48, 70, { shutter: P.door2, litP: 0.5 }, L); }
        }
        for (const x of [640, 940]) { rect(g, P.brick, x, 70, 34, 70); rect(g, shade(P.brick, -0.2), x - 4, 64, 42, 8); }
        poly(g, P.roof2, [540, 184, 1060, 184, 980, 96, 620, 96]);
        for (const x of [660, 776, 892]) { poly(g, P.render, [x, 150, x + 48, 150, x + 24, 120]); rect(g, P.render, x + 4, 150, 40, 28); win(g, x + 12, 152, 24, 22, { sill: false, litP: 0.5 }, L); }
        rect(g, P.render, 560, 180, 480, 290); rect(g, P.trim, 548, 178, 504, 10);
        for (let x = 586; x < 1020; x += 82) if (x < 630 || x > 960) { win(g, x, 210, 44, 64, { shutter: P.door2, litP: 0.6 }, L); win(g, x, 330, 44, 74, { shutter: P.door2, litP: 0.6 }, L); }
        rect(g, P.render2, 620, 248, 360, 12); poly(g, P.trim, [610, 252, 990, 252, 800, 172]); poly(g, P.render2, [640, 246, 960, 246, 800, 186]); circ(g, P.trim, 800, 222, 14); circ(g, P.glass2, 800, 222, 9);
        win(g, 680, 270, 40, 56, { litP: 0.7 }, L); win(g, 880, 270, 40, 56, { litP: 0.7 }, L);
        rect(g, P.door, 764, 360, 72, 110); g.beginPath(); g.arc(800, 360, 36, Math.PI, TAU); fill(g, P.trim); g.beginPath(); g.arc(800, 360, 30, Math.PI, TAU); fill(g, P.glass2);
        rect(g, shade(P.door, -0.25), 799, 360, 2, 110); for (const x of [774, 808]) for (const y of [372, 418]) rect(g, shade(P.door, -0.15), x, y, 18, 36); circ(g, P.amber, 794, 420, 3); circ(g, P.amber, 806, 420, 3);
        if (L) L.push({ t: 'win', x: 770, y: 330, w: 60, h: 28, cross: false });
        for (const x of [648, 728, 872, 952]) { rect(g, P.trim, x - 11, 262, 22, 208); rect(g, shade(P.trim, -0.12), x + 5, 262, 6, 208); rect(g, P.trim, x - 15, 256, 30, 8); rect(g, P.trim, x - 15, 462, 30, 8); }
        rect(g, P.stone, 700, 470, 200, 10); rect(g, shade(P.stone, -0.1), 690, 480, 220, 10);
        rect(g, P.grass, 0, 470, W, 330);
        for (let k = 0; k < 10; k++) rect(g, k % 2 ? P.grass : P.grass2, k * 160, 470, 160, 330);
        ell(g, P.stone, 800, 610, 440, 96); ell(g, P.grass2, 800, 610, 300, 56); poly(g, P.stone, [720, 690, 880, 690, 900, 800, 700, 800]);
        for (let i = 0; i < 160; i++) { const a = r() * TAU, d = 300 + r() * 140; circ(g, shade(P.stone, -0.12), 800 + Math.cos(a) * d, 610 + Math.sin(a) * d * 0.218, 1.6); }
        bushes(g, r, 190, 560, 488, 26, true); bushes(g, r, 1040, 1410, 488, 26, true);
        tufts(g, r, 0, W, 500, 780, 120, P.grass3);
        // the public footpath outside the wall, then the road
        rect(g, P.pave, 0, 832, W, 30); for (let x = 0; x < W; x += 60) rect(g, P.pave2, x, 832, 2, 30); rect(g, P.kerb, 0, 862, W, 5); rect(g, P.road, 0, 867, W, H - 867);
        for (let x = 10; x < W; x += 96) rect(g, P.line, x, 884, 54, 4);
      },
      spawns: [
        { every: [22, 36], first: 3, make: (night) => person({ pts: footpath(rnd(520, 560)), item: night ? 'torch' : null, speed: 42, lookAs: { vest: night ? null : null, hair: 'cap', hat: P.black, top: P.dark, pants: P.black, headset: true } }) },
        { day: 1, every: [26, 44], make: () => person({ pts: [[-80, 514], [300, 514, 4], [520, 512, 4], [1180, 512, 4], [W + 80, 514]], item: 'can', speed: 40, lookAs: { hair: pick(['cap', 'beanie']), hat: P.cloth5, top: P.cloth5 } }) },
        { every: [4, 9], make: walkerAt(850) },
        { every: [18, 32], first: 4, make: (night) => { if (night && R() < 0.6) return null; const pts = footpath(850); return person({ visitor: true, item: pick(['bag', 'phone', null]), speed: rnd(44, 54),
          pts: [pts[0], [800, 850, 1.4, 'look'], [800, 760], [930, 690], [880, 540, rnd(2.5, 4), 'look'], [930, 690], [800, 760], [800, 850], pts[1]] }); } },
        { day: 1, every: [30, 50], make: () => { const y = rnd(844, 852); const a = person({ pts: footpath(y) }); const b = person({ pts: a.pts.map((q) => [q[0] - a.dir * 40, q[1] - 6]) }); return [a, b]; } },
        { every: [6, 14], make: trafficAt([[890, 1]], ['sports', 'sedan', 'suv', 'sports']) },
        { night: 1, every: [28, 44], first: 2, make: () => person({ act: 'sneak', speed: 40, alert: true, item: null, lookAs: { hair: 'beanie', hat: P.black, top: P.black, pants: P.black, mask: true, jacket: null, pack: null, long: true, glasses: false, beard: false },
          pts: [[W + 80, 508], [1180, 506, 2.2, 'crouch'], [700, 506, 1.5, 'look'], [420, 508, 2.4, 'crouch'], [-90, 520, 0, null, (a) => { a.act = 'jog'; a.speed = 150; }]] }) },
        { night: 1, every: [30, 60], make: () => animal('fox', { night: true, pts: footpath(rnd(660, 760)), speed: 80 }) },
        { every: [20, 40], first: 6, make: (night) => flock(night) },
      ] };
  }

  function office() {
    const tables = [1300, 1480].map((x) => ({ z: 520, draw(g) { rect(g, P.metal2, x - 2, 420, 4, 96); poly(g, P.cloth4, [x - 64, 430, x + 64, 430, x + 40, 404, x - 40, 404]); rect(g, P.white, x - 30, 470, 60, 5); rect(g, P.metal2, x - 2, 470, 4, 50); for (const d of [-44, 44]) { rect(g, P.metal2, x + d - 10, 488, 20, 4); line(g, P.metal2, 2, [x + d - 8, 492, x + d - 10, 520]); line(g, P.metal2, 2, [x + d + 8, 492, x + d + 10, 520]); line(g, P.metal2, 2, [x + d + (d > 0 ? 10 : -10), 492, x + d + (d > 0 ? 10 : -10), 470]); } } }));
    const board = { z: 534, draw(g) { poly(g, P.dark, [1168, 534, 1181, 470, 1219, 470, 1232, 534]); text(g, P.white, 'COFFEE', 1200, 498, 11, 800, 'center'); text(g, P.cloth3, '$4', 1200, 516, 13, 800, 'center'); } };
    const lamps = [streetLamp(80, 760, 300, 1), streetLamp(1080, 760, 300, -1)];
    const cams = [cam(708, 374, { side: -1, aim: 1.9 }), cam(892, 374, { side: 1, aim: 1.2 }), cam(1196, 270, { side: 1, aim: 0.8 }), cam(432, 392, { side: 1, aim: 0.7, dome: 1 })];
    const verge = [makeTree(300, 712, 0.5, 61), makeTree(1330, 712, 0.5, 62), makeTree(60, 460, 0.55, 60), makeTree(340, 460, 0.55, 340)];
    return { name: 'OFFICE', cams, props: [...tables, board, ...lamps, ...verge], alert: 'Person at the bike rack', lights: lamps,
      bg(g, L) {
        const r = seeded(51);
        // the city behind: towers in stone, render, brick and glass, paler with distance
        const tones = [P.render, P.render2, P.stone, P.brick, P.glass2, P.metal];
        const towers = Array.from({ length: 12 }, (_, i) => { const x = i * 140 - 40 + r() * 30, w = 90 + r() * 60; return { x, w, top: 120 + r() * 190, col: shade(tones[(r() * tones.length) | 0], 0.22), plant: r() < 0.6, mast: r() < 0.5 }; });
        // what stands in front of each tower: the towers drawn after it and the buildings of the street
        const front = [[410, 30, 1190, 470], [0, 228, 420, 470], [1180, 252, W, 470]];
        const hidden = (i, x, y, w, h) => front.concat(towers.slice(i + 1).map((o) => [o.x, o.top - 14, o.x + o.w, 470])).some(([a, b, c, d]) => x < c && x + w > a && y < d && y + h > b);
        towers.forEach((o, i) => {
          const dk = shade(o.col, -0.16);
          rect(g, o.col, o.x, o.top, o.w, 470 - o.top); rect(g, dk, o.x + o.w - 10, o.top, 10, 470 - o.top);
          if (o.plant) { rect(g, dk, o.x + o.w * 0.3, o.top - 14, o.w * 0.4, 14); if (o.mast) line(g, dk, 2, [o.x + o.w * 0.5, o.top - 14, o.x + o.w * 0.5, o.top - 44]); }
          for (let yy = o.top + 12; yy < 450; yy += 18) for (let xx = o.x + 8; xx < o.x + o.w - 16; xx += 14) { rect(g, dk, xx, yy, 8, 10); if (L && r() < 0.35 && !hidden(i, xx, yy, 8, 10)) L.push({ t: 'dot', x: xx, y: yy, w: 8, h: 10 }); }
        });
        // a sandstone corner building (bookshop below, offices above)
        rect(g, P.stone, 0, 236, 410, 234); rect(g, shade(P.stone, -0.18), 0, 228, 420, 12); rect(g, shade(P.stone, -0.1), 0, 330, 410, 6);
        for (let x = 24; x < 400; x += 64) win(g, x, 254, 40, 64, { frame: P.trim, litP: 0.5 }, L);
        rect(g, P.dark, 10, 352, 390, 118); win(g, 20, 362, 170, 100, { frame: P.dark, cross: false, lit: true }, L); rect(g, P.door2, 206, 370, 46, 100); win(g, 268, 362, 122, 100, { frame: P.dark, cross: false, lit: true }, L);
        rrect(g, P.sign, 120, 338, 170, 20, 3); text(g, P.signink, 'BOOKS & PAPERS', 205, 353, 13, 800, 'center');
        rect(g, P.glass2, 420, 40, 760, 430);
        const gr = g.createLinearGradient(420, 40, 1180, 470); gr.addColorStop(0, P.glass); gr.addColorStop(1, P.glass2); g.fillStyle = gr; g.fillRect(420, 40, 760, 340);
        g.save(); g.beginPath(); g.rect(420, 40, 760, 340); g.clip(); g.globalAlpha = 0.22; for (let x = 300; x < 1300; x += 260) poly(g, P.white, [x, 380, x + 200, 40, x + 280, 40, x + 80, 380]); g.globalAlpha = 1; g.restore();
        for (let y = 40, k = 0; y < 380; y += 34, k++) { rect(g, P.frame, 420, y, 760, 3); for (let x = 420, j = 0; x < 1180; x += 47.5, j++) { rect(g, P.frame, x, y, 2, 34); if (L && r() < 0.34) L.push({ t: 'win', x: x + 2, y: y + 3, w: 45, h: 31, cross: false, plain: 1 }); } }
        rect(g, P.frame, 410, 30, 780, 12);
        rect(g, shade(P.frame, 0.2), 420, 380, 760, 90); for (let x = 420; x < 1180; x += 95) rect(g, P.frame, x, 380, 4, 90);
        rect(g, P.glass, 430, 392, 740, 76); if (L) L.push({ t: 'win', x: 430, y: 392, w: 740, h: 76, cross: false, shop: 1 });
        rect(g, P.dark, 690, 364, 220, 16); rrect(g, P.dark, 640, 330, 320, 30, 4); text(g, P.white, 'HARBOUR HOUSE', 800, 352, 20, 800, 'center');
        circ(g, P.frame, 800, 430, 38); circ(g, P.glass2, 800, 430, 33); line(g, P.frame, 3, [800, 397, 800, 463]); line(g, P.frame, 3, [770, 416, 830, 444]);
        rect(g, P.brick, 1180, 252, 420, 218); for (let y = 258, k = 0; y < 470; y += 10, k++) { rect(g, P.brick2, 1180, y, 420, 1.5); for (let x = 1180 + (k % 2) * 14; x < W; x += 28) rect(g, P.brick2, x, y - 9, 1.5, 9); }
        win(g, 1220, 290, 150, 60, { frame: P.dark, litP: 0.8 }, L); win(g, 1410, 290, 150, 60, { frame: P.dark, litP: 0.8 }, L);
        win(g, 1215, 388, 160, 80, { frame: P.dark, cross: false, lit: true }, L); rect(g, P.dark, 1400, 388, 56, 82); win(g, 1470, 388, 100, 80, { frame: P.dark, cross: false, lit: true }, L);
        for (let i = 0; i < 17; i++) { const x = 1196 + i * 24; poly(g, i % 2 ? P.awning2 : P.cloth4, [x, 362, x + 24, 362, x + 24, 382, x + 12, 388, x, 382]); }
        rect(g, P.pave, 0, 470, W, 120); for (let y = 470; y < 590; y += 30) rect(g, P.pave2, 0, y, W, 2); for (let x = 0; x < W; x += 72) rect(g, P.pave2, x, 470, 2, 120);
        rect(g, shade(P.kerb, -0.05), 0, 590, W, 6);
        rect(g, P.grass, 0, 596, W, 164); for (let k = 0; k < 10; k++) rect(g, k % 2 ? P.grass : P.grass2, k * 160, 596, 160, 164);
        poly(g, P.pave, [770, 596, 830, 596, 842, 760, 758, 760]); for (let y = 616; y < 760; y += 24) rect(g, P.pave2, 762, y, 76, 2);
        bushes(g, r, 20, 720, 618, 22, true); bushes(g, r, 880, 1580, 618, 22, true);
        tufts(g, r, 0, W, 640, 756, 90, P.grass3);
        for (const x of [60, 340]) rrect(g, P.stone, x - 40, 456, 80, 40, 4);
        for (let k = 0; k < 3; k++) { const x = 150 + k * 60; circ(g, P.ink, x, 500, 16); circ(g, P.ink, x + 44, 500, 16); circ(g, P.metal, x, 500, 13); circ(g, P.metal, x + 44, 500, 13); line(g, P[pick(['cloth1', 'cloth2', 'cloth5'])], 3.5, [x, 500, x + 18, 474, x + 38, 474, x + 44, 500, x + 22, 500, x + 18, 474]); line(g, P.ink, 3, [x + 14, 470, x + 22, 470]); line(g, P.ink, 3, [x + 36, 470, x + 40, 466]); }
        line(g, P.metal2, 4, [130, 520, 130, 486, 330, 486, 330, 520]);
        rect(g, P.trunk, 520, 520, 110, 7); rect(g, P.trunk, 520, 504, 110, 6); for (const x of [526, 618]) rect(g, P.dark, x, 527, 6, 18);
        for (const x of [680, 760, 840, 920]) { rrect(g, P.dark, x, 484, 12, 36, 4); rect(g, P.white, x, 490, 12, 3); }
        road(g, r, 760);
      },
      spawns: [
        { every: [3, 7], make: (night) => {
          if (night && R() < 0.6) return null;
          const y = rnd(500, 580), r = R();
          // Everyone walks in from an edge: some stop at the doors or the coffee board on the way across.
          if (r < 0.45) { const pts = footpath(y), stop = R() < 0.6 ? [800, 500, rnd(1.5, 3), 'look'] : [1200, 540, rnd(1.5, 3), 'look']; return person({ pts: [pts[0], [stop[0], y], stop, [stop[0], y], pts[pts.length - 1]], item: pick(['satchel', 'coffee', 'phone', null]), speed: rnd(50, 64) }); }
          return person({ pts: footpath(y), item: pick(['satchel', 'coffee', 'phone', null, 'bag']), speed: rnd(46, 62) });
        } },
        { every: [6, 12], make: walkerAt(776, { pram: false }) },
        { every: [4, 9], make: trafficAt([[842, -1], [884, 1]]) },
        { every: [45, 80], first: 5, make: (night) => vehicle('van', { pts: [[-340, 884], [800, 884, 16, null, () => { pending.push(person({ pts: [[860, 850], [800, 770], [800, 500, 1.5, null, (a) => { a.item = null; }], [800, 770], [860, 850, 0, null, (a) => { a.gone = true; }]], item: 'box', speed: 58, lookAs: { hair: 'cap', hat: P.cloth1, top: P.cloth1, pants: P.black } })); }], [W + 340, 884]], speed: 180, livery: 'PARCELS', color: P.white, night }) },
        { night: 1, every: [20, 34], make: () => person({ pts: footpath(560), item: 'cart', speed: 34, lookAs: { top: P.cloth2, hair: pick(['bun', 'short']) } }) },
        { night: 1, every: [30, 44], first: 2, make: () => person({ speed: 42, alert: true, lookAs: { hair: 'hood', top: P.black, pants: P.black, jacket: null, pack: null, long: true, glasses: false, beard: false },
          pts: [[-80, 540], [230, 524, 4, 'crouch'], [520, 560, 1.4, 'look'], [W + 80, 570, 0, null, (a) => { a.act = 'jog'; a.speed = 150; }]] }) },
        { every: [18, 36], make: (night) => flock(night) },
      ] };
  }

  // ---------- the running picture ----------
  const SCENES = [backyard, street, estate, office];
  let order = [], cur = null, curI = 0, night = false, liveNight = false, actors = [], pending = [], clouds = [], t = 0, sceneT = 0, simT = 0, flash = 0;
  // How a place is shown: 'live', 'tl24' (a time-lapse of 24 hours in 30 s) or 'tlyear' (a long-term time-lapse:
  // one picture a day for a year, with the seasons changing). Only the backyard and the street have the trees for it.
  let mode = 'live', day = -1, flick = 0;
  const TL_SPEED = 5, SEASONS = ['SPRING', 'SUMMER', 'AUTUMN', 'WINTER'];
  let sky = null, bg = null, bgMowed = null, layer = null, lctx = null, S = 1, OX = 0, OY = 0, cacheS = 1, raf = 0, last = 0, running = false;
  const hudCam = auth.querySelector('.hud-cam'), hudAi = auth.querySelector('.hud.ai'), hudAlert = auth.querySelector('.hud.alert');

  // The time-lapse's clock: 10:00 when a 24-hour time-lapse starts, round to 10:00 the next day.
  const tlHour = () => (10 + (sceneT / SCENE_SECS) * 24) % 24;
  function sunAt(g, x, y) { glow(g, x, y, 190, P.sunglow); circ(g, P.sun, x, y, 44); circ(g, shade(P.sun, 0.35), x - 10, y - 10, 20); }
  function moonAt(g, x, y) {
    glow(g, x, y, 150, P.moonglow); circ(g, P.moon, x, y, 40);
    for (const [dx, dy, rr] of [[-12, -8, 8], [10, 6, 6], [-4, 16, 4], [14, -14, 3]]) circ(g, shade(P.moon, -0.08), x + dx, y + dy, rr);
  }
  // Across the sky from the left (p = 0, low behind the houses) over the top to the right (p = 1).
  const skyArc = (p, top) => [W * 0.06 + p * W * 0.88, 470 - (470 - top) * Math.sin(Math.PI * Math.min(1, Math.max(0, p)))];
  // The time-lapse's stars turn about a pole far above the picture, a little each hour, as the night goes by.
  const POLE = [W / 2, -1400], TURN = 0.7;
  let STARS = null;
  const stars = () => STARS || (STARS = (() => {
    const r = seeded(7), out = [];
    for (let i = 0; i < 300; i++) out.push({ d: 1400 + r() * 360, a: -0.52 - TURN + r() * (1.04 + TURN), al: 0.25 + r() * 0.75, sz: r() < 0.08 ? 1.9 : 1.1 });
    return out;
  })());
  // The sun, or the moon and the stars, where the time-lapse's clock puts them (drawn each frame).
  function skyBodies(g) {
    const h = tlHour();
    if (!night) { const [x, y] = skyArc((h - 6) / 12, 90); sunAt(g, x, y); return; }
    const p = ((h < 12 ? h + 24 : h) - 18) / 12;   // 0 at dusk, 1 at dawn
    for (const st of stars()) {
      const a = st.a + p * TURN, x = POLE[0] + st.d * Math.sin(a), y = POLE[1] + st.d * Math.cos(a);
      if (x < -4 || x > W + 4 || y < -4 || y > 364) continue;
      g.globalAlpha = st.al; circ(g, P.star, x, y, st.sz);
    }
    g.globalAlpha = 1;
    const [x, y] = skyArc(p, 120); moonAt(g, x, y);
  }
  function buildSky() {
    const c = document.createElement('canvas'); c.width = Math.ceil(W * cacheS); c.height = Math.ceil(H * cacheS);
    const g = c.getContext('2d'); g.scale(cacheS, cacheS);
    const gr = g.createLinearGradient(0, 0, 0, 480); gr.addColorStop(0, night ? P.skyn1 : P.skyd1); gr.addColorStop(1, night ? P.skyn2 : P.skyd2);
    g.fillStyle = gr; g.fillRect(0, 0, W, H);
    // In the 24-hour time-lapse they move (skyBodies); otherwise they stand still, drawn here once.
    if (mode === 'tl24') return c;
    if (night) {
      const r = seeded(7);
      for (let i = 0; i < 170; i++) { g.globalAlpha = 0.25 + r() * 0.75; circ(g, P.star, r() * W, r() * 360, r() < 0.08 ? 1.9 : 1.1); }
      g.globalAlpha = 1; moonAt(g, 1290, 118);
    } else sunAt(g, 1290, 118);
    return c;
  }
  function buildBg(mowed = false) {
    const c = document.createElement('canvas'); c.width = Math.ceil(W * cacheS); c.height = Math.ceil(H * cacheS);
    const g = c.getContext('2d'); g.scale(cacheS, cacheS);
    const L = night ? [] : null;
    cur.bg(g, L, mowed);
    if (night) {
      g.globalCompositeOperation = 'source-atop'; g.fillStyle = P.veil; g.fillRect(0, 0, W, H); g.globalCompositeOperation = 'source-over';
      for (const l of L) {
        if (l.t === 'win') {
          const gr = g.createLinearGradient(0, l.y, 0, l.y + l.h); gr.addColorStop(0, P.lit); gr.addColorStop(1, shade(P.lit, -0.25));
          g.fillStyle = gr; g.fillRect(l.x, l.y, l.w, l.h);
          if (l.shop) { g.globalAlpha = 0.5; for (let yy = l.y + 30; yy < l.y + l.h; yy += 30) rect(g, P.dark, l.x, yy, l.w, 4); g.globalAlpha = 1; }
          if (l.curtain) { const cc = shade(l.curtain, -0.35); rect(g, cc, l.x, l.y, l.w * 0.2, l.h); rect(g, cc, l.x + l.w * 0.8, l.y, l.w * 0.2, l.h); }
          if (l.cross) { const fr = shade(l.fr, -0.55); rect(g, fr, l.x + l.w / 2 - 2, l.y, 4, l.h); if (l.h > l.w * 0.7) rect(g, fr, l.x, l.y + l.h / 2 - 2, l.w, 4); }
          if (!l.plain) { g.globalCompositeOperation = 'lighter'; g.globalAlpha = 0.6; glow(g, l.x + l.w / 2, l.y + l.h / 2, Math.min(130, Math.max(l.w, l.h) * 0.75), P.lit2); g.globalAlpha = 1; g.globalCompositeOperation = 'source-over'; }
        } else if (l.t === 'dot') rect(g, P.lit, l.x, l.y, l.w, l.h);
        else if (l.t === 'sign') { g.globalCompositeOperation = 'lighter'; glow(g, l.x + l.w / 2, l.y + l.h / 2, l.w * 0.6, P.lit2); g.globalCompositeOperation = 'source-over'; }
        else if (l.t === 'glow') { g.globalCompositeOperation = 'lighter'; glow(g, l.x, l.y, l.r, P.lit2); g.globalCompositeOperation = 'source-over'; circ(g, P.lamp, l.x, l.y, 4); }
      }
    }
    return c;
  }
  // (The mowed copy of a lawn is made when the mower first cuts.)
  function rebuild() { if (!cur) return; sky = buildSky(); bg = buildBg(); bgMowed = null; }

  function populate() {
    for (const sp of cur.spawns) {
      sp.next = simT + (sp.first != null ? sp.first : rnd(0, sp.every[0] * 0.6));
      if ((sp.day && night) || (sp.night && !night)) continue;
      if (sp.first == null && sp.every[0] < 20) for (let k = 0; k < 2; k++) addSpawn(sp, rnd(4, 30));
    }
  }
  function addSpawn(sp, warm = 0) {
    let out = sp.make(night);
    if (!out) return;
    out = Array.isArray(out) ? out : [out];
    for (const a of out) {
      if (a.upd == null) a.upd = (dt) => follow(a, dt);
      if (warm) for (let s = 0; s < warm && !a.gone; s += 0.1) a.upd(0.1);
      if (!a.gone) actors.push(a);
    }
  }
  function startScene(i) {
    cur = SCENES[i](); curI = i;
    actors = []; pending = []; sceneT = 0; simT = 0; flash = 1; day = -1;
    rebuild();
    if (mode !== 'tlyear') populate();
    hud();
  }
  function hud() {
    if (!hudCam) return;
    let txt = `LIVE · CAM ${curI + 1} · ${cur.name}`;
    if (mode === 'tl24') { const h = tlHour(), m = Math.floor((h % 1) * 6) * 10; txt = `TIME-LAPSE · 24 HOURS · ${String(Math.floor(h)).padStart(2, '0')}:${String(m).padStart(2, '0')} · CAM ${curI + 1}`; }
    else if (mode === 'tlyear') txt = `LONG-TERM TIME-LAPSE · 1 PICTURE A DAY · DAY ${Math.max(1, day + 1)} · ${SEASONS[Math.min(3, Math.floor(Math.max(0, day) / 91.25))]}`;
    if (hudCam.textContent !== txt) hudCam.textContent = txt;
  }
  function nextScene(first) {
    if (!order.length) { order = SCENES.map((_, i) => i).sort(() => R() - 0.5); }
    const i = order.shift(), r = R(), was = mode;
    mode = first || reduce.matches ? 'live' : r < 0.2 && was !== 'tl24' ? 'tl24' : r < 0.38 && i < 2 && was !== 'tlyear' ? 'tlyear' : 'live';
    if (mode === 'live') { liveNight = !liveNight; night = liveNight; } else night = false;
    startScene(i);
  }
  // Cartoon clouds: puffs piled highest in the middle on a flat base, a shaded underside and sunlit tops,
  // each drawn once to its own small picture. Bigger clouds are nearer: lower, faster, more solid.
  function cloudSprite(r, w) {
    const n = 5 + ((w / 60) | 0), puffs = [];
    for (let i = 0; i < n; i++) {
      const u = n === 1 ? 0.5 : i / (n - 1), bell = Math.sin(u * Math.PI);
      puffs.push([(u - 0.5) * w + (r() - 0.5) * 18, -bell * w * 0.16 - r() * 10, w * (0.11 + bell * 0.13) + r() * 8]);
    }
    for (let i = 0; i < 3; i++) puffs.push([(r() - 0.5) * w * 0.5, -w * 0.22 - r() * w * 0.08, w * (0.12 + r() * 0.06)]);
    const pad = 12, top = Math.min(...puffs.map(([, y, rr]) => y - rr)) - pad, left = -w / 2 - w * 0.25 - pad, cw = w * 1.5 + pad * 2, chh = -top + pad;
    const k = 2, c = document.createElement('canvas'); c.width = Math.ceil(cw * k); c.height = Math.ceil(chh * k);
    const g = c.getContext('2d'); g.scale(k, k); g.translate(-left, -top);
    g.save(); g.beginPath(); g.rect(left, top, cw, -top); g.clip();   // the flat base at y = 0
    for (const [x, y, rr] of puffs) circ(g, P.cloud2, x, y + 4, rr);                       // underside
    for (const [x, y, rr] of puffs) circ(g, P.cloud, x - 2, y - 5, rr * 0.93);            // body
    g.globalAlpha = 0.9; for (const [x, y, rr] of puffs) if (y < -w * 0.05) circ(g, P.white, x - rr * 0.28, y - rr * 0.32, rr * 0.5); // sunlit tops
    g.restore();
    g.globalAlpha = 0.55; rrect(g, P.cloud2, -w * 0.45, -5, w * 0.9, 5, 2.5);             // a darker line along the base
    return { c, left, top, cw, chh };
  }
  function makeClouds() {
    clouds = Array.from({ length: 7 }, (_, i) => {
      const r = seeded(60 + i), near = i < 3, w = near ? 150 + r() * 130 : 60 + r() * 70;
      return { x: rnd(-100, W + 100), y: near ? rnd(120, 230) : rnd(50, 130), v: near ? rnd(9, 15) : rnd(3, 6), a: near ? 1 : 0.75, w, spr: cloudSprite(r, w) };
    }).sort((p, q) => p.w - q.w);
  }

  function step(dt) {
    t += dt; sceneT += dt; flash = Math.max(0, flash - dt * 2.2);
    if (sceneT > SCENE_SECS && !reduce.matches) nextScene();
    const sdt = mode === 'tl24' ? dt * TL_SPEED : dt;   // a time-lapse runs everything faster
    simT += sdt;
    if (mode === 'tl24') {
      const h = tlHour(), dark = h >= 18 || h < 6;
      if (dark !== night) { night = dark; rebuild(); }
      // No mowing in the dark: late in the afternoon the mower is pushed briskly away to the nearer side.
      if (h >= 16.5 || h < 6) for (const a of actors) if (a.homeAtDusk && !a.home) { a.home = true; a.speed = Math.max(a.speed, 100); a.pts = [[a.x < W / 2 ? -160 : W + 160, a.y]]; a.i = 0; a.wait = 0; a.still = false; }
      hud();
    } else if (mode === 'tlyear') {
      // a new picture every 1/12 s: the clouds and the light differ each day
      const d = Math.floor((sceneT / SCENE_SECS) * 365);
      if (d !== day) { day = d; flick = R() * 0.1; for (const c of clouds) c.x = rnd(-200, W + 100); hud(); }
    }
    if (mode !== 'tlyear') for (const sp of cur.spawns) {
      if ((sp.day && night) || (sp.night && !night)) continue;
      if (simT >= sp.next) { sp.next = simT + rnd(sp.every[0], sp.every[1]); if (actors.length < 22) addSpawn(sp); }
    }
    dt = sdt;
    for (const a of actors) { a.upd(dt); if (a.cat && !a.gone) { a.seen += dt; if ((a.confT = (a.confT || 0) + dt) > 0.7) { a.confT = 0; a.conf = Math.max(80, Math.min(99, a.conf + Math.round(rnd(-1.6, 1.6)))); } } }
    if (cur.tick) cur.tick(dt);
    if (cur.mow) for (const a of actors) if (a.item === 'mower' && !a.gone && !a.still) mowCut(cur.mow, a);
    if (pending.length) { for (const a of pending) if (a.upd == null) a.upd = (d) => follow(a, d); actors.push(...pending); pending = []; }
    actors = actors.filter((a) => !a.gone);
    if (mode !== 'tlyear') for (const c of clouds) { c.x += c.v * dt * (mode === 'tl24' ? 3 : 1); if (c.x + c.spr.left > W + 20) c.x = -c.spr.left - c.spr.cw - 20; }
    const seen = actors.filter((a) => a.cat && a.x > -40 && a.x < W + 40);
    const alert = seen.find((a) => a.alert);
    for (const c of cur.cams) {
      if (!c.tgt || c.tgt.gone || !seen.includes(c.tgt) || (alert && c.tgt !== alert)) c.tgt = alert || seen.slice().sort((a, b) => Math.hypot(a.x - c.x, a.y - c.y) - Math.hypot(b.x - c.x, b.y - c.y))[(R() * Math.min(2, seen.length)) | 0] || null;
      c.lit = night && c.flood && c.tgt && Math.hypot(c.tgt.x - c.x, c.tgt.y - c.y) < 420 ? 1 : 0;
    }
    if (hudAi) { const n = seen.length, txt = n ? `AI · ${n} ${n === 1 ? 'object' : 'objects'}` : 'AI · watching'; if (hudAi.textContent !== txt) hudAi.textContent = txt; }
    if (hudAlert) { const show = !!(alert && alert.seen > 0.6); if (hudAlert.hidden === show) { hudAlert.hidden = !show; if (show) hudAlert.textContent = `⚠ ${cur.alert}`; } }
  }
  const box = (a) => (a.kind === 'person' ? personBox(a) : a.kind === 'vehicle' ? vehicleBox(a) : a.kind === 'parcel' ? [a.x - 16 * a.s, a.y - 24 * a.s, a.x + 16 * a.s, a.y + 3 * a.s] : animalBox(a));

  function drawActor(g, a) {
    if (a.kind === 'person') drawPerson(g, a);
    else if (a.kind === 'vehicle') drawVehicle(g, a, t);
    else if (a.kind === 'animal') drawAnimal(g, a, t);
    else a.draw(g, t);
  }
  function worldOn(g) { g.setTransform(S, 0, 0, S, OX, OY); }
  function draw() {
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.drawImage(sky, OX, OY, W * S, H * S);
    worldOn(ctx);
    if (mode === 'tl24') skyBodies(ctx);
    for (const c of clouds) {
      const sp = c.spr;
      ctx.globalAlpha = night ? 0.1 * c.a : c.a;
      ctx.drawImage(sp.c, c.x + sp.left, c.y + sp.top, sp.cw, sp.chh);
    }
    ctx.globalAlpha = 1;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.drawImage(bg, OX, OY, W * S, H * S);
    const mw = cur.mow;
    if (mw && mw.any) {
      if (!bgMowed) bgMowed = buildBg(true);
      ctx.save(); worldOn(ctx); ctx.beginPath();
      for (let r = 0; r < mw.rows; r++) {
        for (let c = 0; c < mw.cols; c++) {
          if (!mw.cut[r * mw.cols + c]) continue;
          let e = c; while (e + 1 < mw.cols && mw.cut[r * mw.cols + e + 1]) e++;
          ctx.rect(c * 8, mw.y0 + r * 8, (e - c + 1) * 8, Math.min(8, mw.y1 - mw.y0 - r * 8)); c = e;
        }
      }
      ctx.clip(); ctx.setTransform(1, 0, 0, 1, 0, 0); ctx.drawImage(bgMowed, OX, OY, W * S, H * S); ctx.restore();
    }
    const season = mode === 'tlyear' ? Math.min(3, Math.floor(Math.max(0, day) / 91.25)) : 1, keep = { leaf: P.leaf, leaf2: P.leaf2, leaf3: P.leaf3 };
    if (mode === 'tlyear') {
      worldOn(ctx);
      const [g0, g1] = cur.lawn || [470, 760];
      if (season === 2) { ctx.globalAlpha = 0.16; rect(ctx, P.autumn2, 0, g0, W, g1 - g0); }
      if (season === 3) { ctx.globalAlpha = 0.72; rect(ctx, P.snow, 0, g0, W, g1 - g0); }
      ctx.globalAlpha = 1;
      const set = season === 0 ? ['spring', 'spring2', 'spring3'] : season === 2 ? ['autumn', 'autumn2', 'autumn3'] : season === 3 ? ['snow', 'snow2', 'snow3'] : null;
      if (set) [P.leaf, P.leaf2, P.leaf3] = set.map((k) => P[k]);
    }
    const g = night ? lctx : ctx;
    if (night) { g.setTransform(1, 0, 0, 1, 0, 0); g.clearRect(0, 0, layer.width, layer.height); }
    worldOn(g);
    const items = [...cur.cams.map((c) => ({ z: -500, cam: c })), ...cur.props, ...actors].sort((a, b) => a.z - b.z);
    for (const it of items) {
      if (it.cam) drawCam(g, it.cam, t);
      else if (it.kind) drawActor(g, it);
      else it.draw(g, t, actors);
    }
    Object.assign(P, keep);
    if (night) {
      g.setTransform(1, 0, 0, 1, 0, 0); g.globalCompositeOperation = 'source-atop'; g.fillStyle = P.veil; g.fillRect(0, 0, layer.width, layer.height); g.globalCompositeOperation = 'source-over';
      ctx.setTransform(1, 0, 0, 1, 0, 0); ctx.drawImage(layer, 0, 0);
    }
    // lights (the cameras themselves stay fixed and draw no beam)
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.globalCompositeOperation = night ? 'lighter' : 'source-over';
    for (const c of cur.cams) {
      if (night && c.lit) { const fx = c.x * S + OX + c.side * 9 * S, fy = (c.y - 6) * S + OY; glow(ctx, fx, fy + 20 * S, 260 * S, P.lit2); }
    }
    if (night) {
      for (const a of actors) {
        if (a.kind === 'vehicle') {
          const Sx = CARS[a.type], lx = (a.x + a.dir * a.s * (Sx.lamp[0] + 6)) * S + OX, ly = (a.y + a.s * (Sx.lamp[1] + 4)) * S + OY, len = 420 * a.s * S;
          const gr = ctx.createLinearGradient(lx, ly, lx + a.dir * len, ly); gr.addColorStop(0, P.beam); gr.addColorStop(1, clear(P.beam)); ctx.fillStyle = gr;
          path(ctx, [lx, ly - 4 * S * a.s, lx + a.dir * len, ly - 70 * a.s * S, lx + a.dir * len, ly + 60 * a.s * S, lx, ly + 6 * S * a.s]); ctx.closePath(); ctx.fill();
          ctx.globalAlpha = 0.55; glow(ctx, (a.x - a.dir * a.s * (Sx.len / 2)) * S + OX, (a.y + a.s * (Sx.tail[1] + 6)) * S + OY, 30 * a.s * S, P.taillamp); ctx.globalAlpha = 1;
        } else if (a.item === 'torch' && a.hand) {
          const len = 300 * a.s * S, hx = a.hand.x, hy = a.hand.y, d = a.dir;
          const gr = ctx.createLinearGradient(hx, hy, hx + d * len, hy + len * 0.3); gr.addColorStop(0, P.torch); gr.addColorStop(1, clear(P.torch)); ctx.fillStyle = gr;
          path(ctx, [hx, hy - 2, hx + d * len, hy + len * 0.05, hx + d * len, hy + len * 0.55, hx, hy + 3]); ctx.closePath(); ctx.fill();
        } else if (a.eye) { glow(ctx, a.eye.x, a.eye.y, 5 * S, P.lit); }
      }
      for (const p of cur.props) if (p.glow) glow(ctx, p.glow[0] * S + OX, p.glow[1] * S + OY, 120 * S, P.lit2);
      for (const c of cur.cams) if (c.led && Math.floor(t * 1.2) % 2) glow(ctx, c.led.x, c.led.y, 6 * S, P.alert);
    }
    ctx.globalCompositeOperation = 'source-over';
    // leashes (between a walker's hand and the dog's collar)
    for (const a of actors) if (a.pet && a.hand && !a.pet.gone) {
      const d = a.pet, cx = (d.x + d.dir * 20 * d.s) * S + OX, cy = (d.y - 36 * d.s) * S + OY;
      ctx.beginPath(); ctx.moveTo(a.hand.x, a.hand.y); ctx.quadraticCurveTo((a.hand.x + cx) / 2, Math.max(a.hand.y, cy) + 18 * S * a.s, cx, cy);
      ctx.strokeStyle = night ? shade(P.cloth1, -0.5) : P.cloth1; ctx.lineWidth = 1.6 * S; ctx.stroke();
    }
    if (mode === 'tlyear') {
      worldOn(ctx);
      if (season === 3) for (let i = 0; i < 160; i++) { const x = (i * 97.3 + day * 13) % W, y = (i * 53.7 + day * 41) % H; circ(ctx, P.white, x, y, 1.5 + (i % 3)); }
      ctx.globalAlpha = flick; rect(ctx, P.ink, 0, 0, W, H); ctx.globalAlpha = 1;
    }
    if (mode === 'tl24') {
      // dusk and dawn: the light fades before night and comes back after it, warm at the edges
      const h = tlHour(), dk = h >= 17 && h < 18 ? (h - 17) : h >= 6 && h < 7 ? 7 - h : 0, warm = Math.max(0, 1 - Math.abs(h - 18) / 1.5, 1 - Math.abs(h - 6) / 1.5);
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      if (warm > 0) { ctx.globalAlpha = warm * 0.5; ctx.fillStyle = P.dusk; ctx.fillRect(0, 0, cv.width, cv.height); }
      if (dk > 0) { ctx.globalAlpha = dk * 0.9; ctx.fillStyle = P.veil; ctx.fillRect(0, 0, cv.width, cv.height); }
      ctx.globalAlpha = 1;
    }
    // detection boxes
    worldOn(ctx);
    for (const a of actors) {
      if (!a.cat) continue;
      const b = box(a);
      if (b[2] < 0 || b[0] > W) continue;
      const k = Math.min(1, a.seen / 0.4), e = 1 - (1 - k) ** 3, pad = (1 - e) * 26;
      const x0 = b[0] - pad, y0 = b[1] - pad, w = b[2] - b[0] + 2 * pad, h = b[3] - b[1] + 2 * pad;
      const col = a.alert && Math.floor(t * 3) % 2 ? P.alert : P[a.cat];
      ctx.globalAlpha = 0.1 * e; rect(ctx, col, x0, y0, w, h); ctx.globalAlpha = e;
      ctx.strokeStyle = col; ctx.lineWidth = 2; ctx.strokeRect(x0, y0, w, h);
      const cl = Math.min(14, w / 3, h / 3); ctx.lineWidth = 4;
      for (const [x, y, dx, dy] of [[x0, y0, 1, 1], [x0 + w, y0, -1, 1], [x0, y0 + h, 1, -1], [x0 + w, y0 + h, -1, -1]]) { path(ctx, [x + dx * cl, y, x, y, x, y + dy * cl]); ctx.stroke(); }
      const label = `${a.label} ${a.conf}%`;
      ctx.font = '800 13px system-ui, -apple-system, "Segoe UI", sans-serif';
      const tw = ctx.measureText(label).width + 12;
      rrect(ctx, col, x0 - 1, y0 - 19, tw, 18, [4, 4, 0, 4]);
      text(ctx, P.ink, label, x0 + 5, y0 - 6, 13, 800);
      ctx.globalAlpha = 1;
    }
    // what the place's learned states show (the street's gate)
    if (cur.overlay) cur.overlay(ctx, t);
    // switching cameras: a burst of static
    if (flash > 0) {
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.globalAlpha = Math.min(1, flash * 1.3);
      for (let y = 0; y < cv.height; y += 6 + R() * 16) { ctx.fillStyle = R() < 0.5 ? P.ink : shade(P.white, -R() * 0.5); ctx.fillRect(0, y, cv.width, 2 + R() * 9); }
      ctx.globalAlpha = 1;
    }
  }

  function resize() {
    const dpr = Math.min(2, devicePixelRatio || 1), cw = auth.clientWidth || innerWidth, ch = auth.clientHeight || innerHeight;
    cv.width = Math.round(cw * dpr); cv.height = Math.round(ch * dpr);
    S = Math.max(cv.width / W, cv.height / H);
    OX = (cv.width - W * S) / 2; OY = (cv.height - H * S) * 0.7;
    const want = Math.min(S, 2.4);
    if (Math.abs(want - cacheS) > 0.01 || !sky) { cacheS = want; rebuild(); }
    if (!layer) { layer = document.createElement('canvas'); lctx = layer.getContext('2d'); }
    layer.width = cv.width; layer.height = cv.height;
    if (cur && !running) draw();
  }
  function frame(now) {
    raf = requestAnimationFrame(frame);
    const dt = Math.min(0.05, (now - last) / 1000 || 0);
    last = now;
    // A mistake in one frame must not stop the picture: start the next place instead.
    try { step(dt); draw(); } catch (e) { console.warn('sign-in scene:', e); try { nextScene(); } catch (_) { stop(); } }
  }
  function visible() { return !auth.hidden && !document.hidden; }
  function start() {
    if (running || !visible()) return;
    if (!cur) { readPalette(); makeClouds(); const th = document.documentElement.dataset.theme; liveNight = th === 'light' || (th !== 'dark' && matchMedia('(prefers-color-scheme: light)').matches); resize(); nextScene(true); }
    if (reduce.matches) { for (let i = 0; i < 60; i++) step(0.1); flash = 0; draw(); return; }
    running = true; last = performance.now(); raf = requestAnimationFrame(frame);
  }
  function stop() { running = false; cancelAnimationFrame(raf); }
  function check() { if (visible()) start(); else stop(); }
  new MutationObserver(check).observe(auth, { attributes: true, attributeFilter: ['hidden'] });
  document.addEventListener('visibilitychange', check);
  addEventListener('resize', () => { if (cur) resize(); });
  const retheme = () => { if (!cur) return; readPalette(); rebuild(); if (!running) draw(); };
  new MutationObserver(retheme).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
  matchMedia('(prefers-color-scheme: light)').addEventListener('change', retheme);
  reduce.addEventListener('change', () => { stop(); check(); });
  // For checking the picture by hand (and the page tests): gazeScene.show(index, night).
  window.gazeScene = { get actors() { return actors; }, show(i, n, m) { mode = m || 'live'; night = !!n; startScene(i); flash = 0; if (!running) draw(); }, step(s) { for (let k = 0; k < s * 10; k++) step(0.1); flash = 0; draw(); } };
  check();
})();
