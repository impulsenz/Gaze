'use strict';
// ======================================================================
// Core helpers
// ======================================================================
const $ = (id) => document.getElementById(id);
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
// Copy text, with a toast. The clipboard API only exists on secure (https or
// localhost) pages: on http://<address> the old way is used instead.
async function copyText(t, done = 'Copied') {
  let ok = false;
  try { await navigator.clipboard.writeText(t); ok = true; } catch (_) {
    const ta = document.createElement('textarea'); ta.value = t; ta.style.position = 'fixed'; ta.style.opacity = '0';
    document.body.appendChild(ta); ta.select();
    try { ok = document.execCommand('copy'); } catch (_) {}
    ta.remove();
  }
  toast(ok ? done : 'Could not copy: select the text and copy it yourself', !ok);
  return ok;
}
const enc = encodeURIComponent;
// A little ⓘ next to a setting: hover (or tap) it for what the setting does,
// with an example when one helps. One card for the whole page.
const tip = (text) => `<span class="info" tabindex="0" role="img" aria-label="${esc(text)}" data-tip="${esc(text)}">i</span>`;
(() => {
  let card = null, at = null;
  const hide = () => { if (card) card.hidden = true; at = null; };
  const show = (el) => {
    if (!card) { card = document.createElement('div'); card.id = 'tipcard'; card.setAttribute('role', 'tooltip'); }
    // Inside the open window (or full-screen picture) the icon is in: those
    // are drawn above the page, and would hide a card on the page itself.
    const home = el.closest('dialog[open]') || (document.fullscreenElement && document.fullscreenElement.contains(el) ? document.fullscreenElement : null) || document.body;
    if (card.parentElement !== home) home.appendChild(card);
    at = el; card.textContent = el.dataset.tip; card.hidden = false;
    const r = el.getBoundingClientRect(), w = Math.min(320, innerWidth - 24);
    card.style.maxWidth = w + 'px';
    const cw = card.offsetWidth, ch = card.offsetHeight;
    card.style.left = Math.max(12, Math.min(r.left + r.width / 2 - cw / 2, innerWidth - cw - 12)) + 'px';
    card.style.top = (r.top - ch - 8 > 8 ? r.top - ch - 8 : r.bottom + 8) + 'px';
  };
  document.addEventListener('mouseover', (e) => { const el = e.target.closest && e.target.closest('.info'); if (el) show(el); else if (at) hide(); });
  document.addEventListener('focusin', (e) => { if (e.target.classList && e.target.classList.contains('info')) show(e.target); });
  document.addEventListener('focusout', (e) => { if (e.target === at) hide(); });
  // Touch: a tap shows it (and keeps the click from ticking a box it's in).
  document.addEventListener('click', (e) => { const el = e.target.closest && e.target.closest('.info'); if (el) { e.preventDefault(); e.stopPropagation(); show(el); } else hide(); }, true);
  addEventListener('scroll', hide, true);
})();
const DAYS = ['Mon','Tue','Wed','Thu','Fri','Sat','Sun'];
// Car, truck, bus and motorcycle are all one "vehicle" (as GAZE now names them).
const VEHICLE_KINDS = ['car', 'truck', 'bus', 'motorcycle', 'van'];
const canonKind = (k) => VEHICLE_KINDS.includes(k) ? 'vehicle' : k;
const canonKinds = (list) => [...new Set((list || []).map(canonKind))];
const LABEL_GROUP = {person:'person', vehicle:'vehicle', car:'vehicle', truck:'vehicle', bus:'vehicle', motorcycle:'vehicle', bicycle:'vehicle',
  dog:'animal', cat:'animal', bird:'animal', horse:'animal', cow:'animal', sheep:'animal', bear:'animal'};
// Alert types. Plain recordings aren't listed: they are on the timeline.
// The Alerts filter chips. Faces and number plates show alerts where one
// was found.
const FILTER_BASE = [['motion','Motion'],['person','Person'],['vehicle','Vehicle'],['dog','Dog'],['cat','Cat'],['package','Item left/taken'],['sound','Sound'],
  ['face','Faces'],['plate','Number plates']];
// Only the kinds some camera can raise: a camera that starts
// watching for dogs makes the Dog chip appear.
function filterTypes() {
  const cams = (status && status.cameras) || [];
  if (!cams.length) return FILTER_BASE;
  const on = new Set(cams.flatMap(c => [...(c.alerts_on || []), ...(c.enabled && c.ai ? c.watch || [] : [])]));
  const named = new Set(FILTER_BASE.map(t => t[0]));
  const extra = [...on].filter(k => !named.has(k)).sort().map(k => [k, k[0].toUpperCase() + k.slice(1)]);
  const list = FILTER_BASE.filter(t => on.has(t[0]));
  const at = list.findIndex(t => t[0] === 'package');
  list.splice(at < 0 ? list.length : at, 0, ...extra);
  return list;
}
// Every kind of alert, for "all alerts": also objects without a chip.
function allAlertTypes() {
  const base = FILTER_BASE.map(t => t[0]).filter(t => t !== 'face' && t !== 'plate');
  const extra = ((status && status.cameras) || []).flatMap(c => c.watch || []);
  return [...new Set([...base, 'bicycle', ...extra, 'other'])];
}

let status = null, settings = null, cameraCfgs = [], sysinfo = null;
let page = 'live';

const fmtBytes = (b) => {
  if (b == null || isNaN(b)) return '–';
  const u = ['B','KB','MB','GB','TB']; let i = 0;
  while (Math.abs(b) >= 1024 && i < u.length - 1) { b /= 1024; i++; }
  return b.toFixed(i ? (b < 10 ? 2 : 1) : 0) + ' ' + u[i];
};
// "3 days ago" for a date.
const ago = (d) => {
  const s = (Date.now() - new Date(d).getTime()) / 1000;
  if (!isFinite(s)) return '';
  if (s < 3600) return 'just now';
  if (s < 86400) { const h = Math.round(s / 3600); return h + (h === 1 ? ' hour ago' : ' hours ago'); }
  const n = Math.round(s / 86400); return n === 1 ? 'yesterday' : n + ' days ago';
};
// How long ago, for the alert cards: "just now", "5 min ago", "3 h ago".
const cardAgo = (d) => {
  const s = (Date.now() - new Date(d).getTime()) / 1000;
  if (!isFinite(s)) return '';
  if (s < 60) return 'just now';
  if (s < 3600) return Math.floor(s / 60) + ' min ago';
  if (s < 86400) return Math.floor(s / 3600) + ' h ago';
  const n = Math.floor(s / 86400); return n === 1 ? 'yesterday' : n + ' days ago';
};
// Keep "… ago" on the cards up to date.
setInterval(() => document.querySelectorAll('.rc .ago[data-t]').forEach(e => { e.textContent = cardAgo(e.dataset.t); }), 30000);
const fmtDur = (s) => {
  s = Math.max(0, Math.floor(s)); const d = Math.floor(s / 86400); s %= 86400;
  const h = Math.floor(s / 3600); s %= 3600; const m = Math.floor(s / 60); s %= 60;
  if (d) return `${d}d ${h}h`;
  if (h) return `${h}h ${m}m`;
  return m ? `${m}m ${s}s` : `${s}s`;
};
const fmtClock = (secs) => {
  secs = Math.max(0, secs); const h = Math.floor(secs / 3600), m = Math.floor(secs / 60) % 60, s = Math.floor(secs % 60);
  return (h ? h + ':' + String(m).padStart(2, '0') : m) + ':' + String(s).padStart(2, '0');
};

// Date/time formatting with tokens: YYYY YY MMMM MMM MM M DD D dddd ddd HH H hh h mm ss A a
const MONTHS = ['January','February','March','April','May','June','July','August','September','October','November','December'];
const WEEKDAYS = ['Sunday','Monday','Tuesday','Wednesday','Thursday','Friday','Saturday'];
function fmtDate(d, f) {
  d = d instanceof Date ? d : new Date(d);
  f = f || (status && status.display.clock_format) || 'DD/MM/YYYY HH:mm:ss';
  const p = (n) => String(n).padStart(2, '0');
  const h12 = d.getHours() % 12 || 12;
  const map = {
    YYYY: d.getFullYear(), YY: String(d.getFullYear()).slice(2), MMMM: MONTHS[d.getMonth()], MMM: MONTHS[d.getMonth()].slice(0, 3),
    MM: p(d.getMonth() + 1), M: d.getMonth() + 1, DD: p(d.getDate()), D: d.getDate(), dddd: WEEKDAYS[d.getDay()],
    ddd: WEEKDAYS[d.getDay()].slice(0, 3), HH: p(d.getHours()), H: d.getHours(), hh: p(h12), h: h12,
    mm: p(d.getMinutes()), ss: p(d.getSeconds()), A: d.getHours() < 12 ? 'AM' : 'PM', a: d.getHours() < 12 ? 'am' : 'pm',
  };
  return f.replace(/YYYY|YY|MMMM|MMM|MM|M|DD|D|dddd|ddd|HH|H|hh|h|mm|ss|A|a/g, t => map[t]);
}
// Date part / time part of the configured format.
function fmtDay(d) {
  const f = (status && status.display.clock_format) || 'DD/MM/YYYY';
  const datePart = f.replace(/\s*[Hh]{1,2}.*$/, '').trim() || 'DD/MM/YYYY';
  return fmtDate(d, 'ddd ' + datePart);
}
function fmtTime(d) {
  const f = (status && status.display.clock_format) || 'HH:mm:ss';
  const m = f.match(/[Hh]{1,2}.*$/);
  return fmtDate(d, m ? m[0] : 'HH:mm:ss');
}

// A video's frame rate, measured while it plays (15 until known): for
// stepping one frame at a time.
function videoFps(v) { return (v && v._fps) || 15; }
function watchFps(v) {
  if (!v || !v.requestVideoFrameCallback || v._fpsWatch) return;
  v._fpsWatch = true;
  let last = null;
  const cb = (now, md) => {
    if (last && md.presentedFrames > last.f && md.mediaTime > last.t) {
      const fps = (md.presentedFrames - last.f) / (md.mediaTime - last.t);
      if (fps > 1 && fps < 121) v._fps = v._fps ? v._fps * 0.8 + fps * 0.2 : fps;
    }
    last = v.paused ? null : {f: md.presentedFrames, t: md.mediaTime};
    v.requestVideoFrameCallback(cb);
  };
  v.requestVideoFrameCallback(cb);
}
// Time-lapse previews are switched off for now (making them kept the
// computer busy): scrubbing moves the video itself instead.
// Time-lapse previews on (Settings → Recording & storage; from the status).
let TIMELAPSE = true;
if (!TIMELAPSE) document.documentElement.classList.add('no-timelapse');
async function api(path, opts = {}) {
  // Sent by a save button just pressed: it shows a spinner until done.
  const m = (opts.method || 'GET').toUpperCase();
  const lb = m !== 'GET' && lastButton && lastButton.save && Date.now() - lastButton.at < 1500 && lastButton.el.isConnected ? lastButton : null;
  if (!lb) return apiCall(path, opts);
  const by = lb.el;
  clearTimeout(by._saving); by._saving = setTimeout(() => by.classList.add('saving'), 150);
  by._busy = (by._busy || 0) + 1;
  try {
    const r = await apiCall(path, opts);
    // Worked: green (on the same button if the page redrew its form).
    by._busy--;
    for (const ms of [60, 450]) setTimeout(() => { const b = liveButton(lb); if (b && !by._busy && !b.classList.contains('save-ok') && !b._okAt) { b._okAt = 1; saveDone(b, true); setTimeout(() => b._okAt = 0, 1500); } }, ms);
    return r;
  } catch (e) {
    by._busy--; saveDone(by, false); throw e;
  } finally { clearTimeout(by._saving); by.classList.remove('saving'); }
}
// A button pressed a moment ago, or the same one in a form drawn again.
function liveButton(lb) {
  if (lb.el.isConnected) return lb.el;
  const box = lb.home && document.getElementById(lb.home);
  return box && [...box.querySelectorAll('button')].find(x => x.textContent.trim().replace(/\s*✓$/, '') === lb.text);
}
async function apiCall(path, opts = {}) {
  if (opts.json !== undefined) {
    opts.body = JSON.stringify(opts.json); delete opts.json;
    opts.headers = {'Content-Type': 'application/json'};
  }
  const r = await fetch(path, opts);
  if (r.status === 401 && !path.startsWith('api/auth')) { showAuth('login'); throw new Error('Please sign in'); }
  if (!r.ok) {
    let msg = r.statusText;
    try { msg = (await r.json()).error || msg; } catch (e) {}
    throw new Error(msg);
  }
  if (r.status === 204) return null;
  const ct = r.headers.get('content-type') || '';
  return ct.includes('json') ? r.json() : r.text();
}

let toastTimer;
let lastButton = null;
// Save buttons (Save, Apply, Add, Import…, or a form's main button): a
// press pulse at once, a spinner while it's being saved, then a green flash
// and tick when it worked, or a red shake when it didn't.
const SAVE_WORDS = /\b(save|apply|add|create|import|keep|confirm|set|update|change|done|ok|bring in)\b/i;
const isSaveBtn = (b) => !!b && !b.disabled && (b.type === 'submit' || b.classList.contains('primary') || SAVE_WORDS.test(b.textContent));
document.addEventListener('click', (e) => {
  const el = e.target.closest && e.target.closest('button'); if (!el) return;
  const home = el.closest('[id]');
  const save = isSaveBtn(el);
  lastButton = {el, at: Date.now(), home: home && home.id, text: el.textContent.trim().replace(/\s*✓$/, ''), save};
  if (save) {
    el.classList.remove('save-pulse', 'save-ok', 'save-bad'); void el.offsetWidth; el.classList.add('save-pulse');
    setTimeout(() => el.classList.remove('save-pulse'), 500);
  }
}, true);
function saveDone(b, ok) {
  if (!b) return;
  clearTimeout(b._saving); b.classList.remove('saving', 'save-ok', 'save-bad'); void b.offsetWidth;
  b.classList.add(ok ? 'save-ok' : 'save-bad');
  setTimeout(() => b.classList.remove('save-ok', 'save-bad'), ok ? 1400 : 700);
}
function toast(msg, isError) {
  const recent = lastButton && Date.now() - lastButton.at < 15000 ? lastButton : null;
  if (recent && recent.save && isError) { saveDone(recent.el.isConnected ? recent.el : null, false); lastButton = null; }
  const t = $('toast'), ok = !isError && (/^saved|\bsaved\b/i.test(msg) || !!(recent && recent.save));
  t.textContent = (ok ? '✓ ' : '') + msg; t.className = isError ? 'error' : ok ? 'ok' : ''; t.hidden = false;
  // A green tick on the button that saved it, so it's clear it worked.
  const lb = ok && lastButton && Date.now() - lastButton.at < 15000 ? lastButton : null;
  if (lb) {
    lastButton = null;
    // The page may redraw the form after saving: then tick the same button
    // in the new form.
    const find = () => liveButton(lb);
    const tick = () => {
      const b = find(); if (!b || b.querySelector('.saved-tick')) return;
      if (!b.classList.contains('save-ok')) saveDone(b, true);
      const k = document.createElement('span'); k.className = 'saved-tick'; k.textContent = '✓'; b.append(k);
      setTimeout(() => k.remove(), 2200);
    };
    tick(); setTimeout(tick, 400); setTimeout(tick, 1200);
  }
  clearTimeout(toastTimer); toastTimer = setTimeout(() => t.hidden = true, isError ? Math.max(7000, msg.length * 60) : 3500);
}

function fullscreen(el) {
  if (document.fullscreenElement) document.exitFullscreen();
  else goFullscreen(el);
}
// A camera on the Live grid goes full screen as its camera view, with the
// timeline that slides up from the bottom; leaving full screen goes back
// to the grid.
function goFullscreen(el) {
  if (el.classList.contains('tile') && el.closest('#dash') && el.dataset.id && typeof route === 'function') {
    fsFromTile = true;
    location.hash = '#live/' + enc(el.dataset.id); route();
    el = $('focus-surface');
  }
  (el.requestFullscreen || el.webkitRequestFullscreen || (() => {})).call(el)?.catch?.(() => {});
}
// Double-click any video picture: full screen; double-click again: back to
// how it was (also inside the full-screen video wall or recordings view,
// which the browser returns to).
document.addEventListener('dblclick', (e) => {
  const s = e.target.closest('.surface');
  if (!s || e.target.closest('button, a, input, select, .rz') || (typeof editing !== 'undefined' && editing)) return;
  e.preventDefault();
  window.getSelection && window.getSelection().removeAllRanges();
  if (document.fullscreenElement === s) document.exitFullscreen().catch(() => {});
  else goFullscreen(s);
});
// "Connecting…" for at most 30 s, then "Camera offline" (red) until a
// picture arrives.
function offlineAfter(msg, img, secs = 30) {
  if (!msg || !msg.textContent.startsWith('Connecting')) return;
  const started = img.getAttribute('src') ? null : Date.now();
  if (!started) return;
  const t = setInterval(() => {
    if (!msg.isConnected || msg.hidden || img.getAttribute('src')) { clearInterval(t); msg.classList.remove('offline'); return; }
    if (Date.now() - started > secs * 1000) {
      msg.classList.add('offline');
      msg.innerHTML = '<span class="off-dot"></span>Camera offline<small>No picture for 30 seconds. It keeps trying to reconnect.</small>';
      clearInterval(t);
      const back = () => { msg.classList.remove('offline'); msg.hidden = true; img.removeEventListener('load', back); };
      img.addEventListener('load', back);
    }
  }, 1000);
}
// A single click that isn't the first half of a double-click.
function singleClick(fn, delay = 260) {
  let t = null;
  return (e) => {
    clearTimeout(t);
    if (e.detail > 1) return;
    t = setTimeout(() => fn(e), delay);
  };
}
// Zoom a whole-picture thumbnail into the recognized object (the box stays the same size).
// Boxes around what was detected in an alert picture, for review. The
// picture is the whole camera view, so boxes are placed in % of it.
let showBoxes = store_get('show-boxes', true);
document.body.classList.toggle('no-boxes', !showBoxes);
function boxesHtml(ev, labels) {
  if (!ev || !ev.boxes || !ev.boxes.length) return '';
  return '<div class="bxs">' + ev.boxes.map(b => {
    const motion = b.label === 'motion';
    const tip = motion ? 'motion' : `${b.label} ${Math.round(b.score * 100)}%`;
    return `<div class="bx ${motion ? 'motion' : ''} ${b.y < 0.07 ? 'top' : ''} ${b.x + b.w > 0.6 ? 'right' : ''}" title="${esc(tip)}" style="left:${(b.x * 100).toFixed(2)}%;top:${(b.y * 100).toFixed(2)}%;width:${(b.w * 100).toFixed(2)}%;height:${(b.h * 100).toFixed(2)}%">${labels ? `<span><i>${labelIcon(motion ? 'motion' : b.label)}</i>${motion ? '' : `<b>${Math.round(b.score * 100)}%</b>`}</span>` : ''}</div>`;
  }).join('') + '</div>';
}
function labelTags(labels, motion) {
  if (labels && labels.length) return labels.map(l => `<span class="tag ${LABEL_GROUP[l.label] || ''} ${hdClass(l)}" title="${hdTip(l)}">${esc(l.label)} ${Math.round(l.score * 100)}%${hdMark(l)}</span>`).join('');
  return motion ? '<span class="tag motion">motion</span>' : '';
}

// Pictures that fail to load (no inline handlers: the page's security policy allows no inline script):
// data-err="hide" hides the picture, "drop" removes its box.
document.addEventListener('error', (e) => {
  const t = e.target;
  if (!(t instanceof HTMLImageElement) || !t.dataset.err) return;
  if (t.dataset.err === 'hide') t.style.visibility = 'hidden';
  else if (t.parentElement) t.parentElement.remove();
}, true);
// Close popovers when clicking elsewhere.
document.addEventListener('click', (e) => {
  document.querySelectorAll('.popover').forEach(p => {
    if (!p.hidden && !p.parentElement.contains(e.target)) p.hidden = true;
  });
});

// ======================================================================
// Camera state helpers
// ======================================================================
function cam(id) { return status && status.cameras.find(c => c.id === id); }
// Problems connecting to the camera itself (shared connection).
function streamErrors(c) {
  const out = [];
  for (const [k, label] of [['main', 'Main stream'], ['sub', 'Sub-stream']]) {
    const s = c.streams && c.streams[k];
    if (s && s.state === 'retrying' && s.error) out.push(`${label}: ${explainError(s.error)}${s.retry_in ? ` (retrying in ${s.retry_in}s)` : ''}`);
  }
  return out;
}
// Plain-language hints for common camera replies.
function explainError(e) {
  if (/453|Not Enough Bandwidth/i.test(e)) return e + ' — the camera has too many connections open. Close other apps/NVRs viewing it, or restart the camera.';
  if (/401|Unauthorized/i.test(e) && !/wrong username/i.test(e)) return e + ' — wrong username or password.';
  if (/404|Not Found/i.test(e)) return e + ' — wrong stream path; try another URL format.';
  if (/Connection refused|timed out|No route/i.test(e)) return e + ' — camera not reachable; check the IP address and that RTSP is turned on.';
  return e;
}
function camState(c) {
  if (!c.enabled) return {cls: 'disabled', text: 'Disabled'};
  if (c.streams && c.streams.main && c.streams.main.state === 'retrying') return {cls: 'retrying', text: 'Offline'};
  const rec = c.recorder || c.buffer;
  const st = rec ? rec.state : null;
  if (st === 'connecting') return {cls: 'connecting', text: 'Connecting'};
  if (st === 'retrying') return {cls: 'retrying', text: 'Offline'};
  if (rec && rec.paused) return {cls: 'idle', text: 'Paused'};
  if (c.recorder && c.recorder.state === 'recording') return {cls: 'recording', text: 'REC'};
  if (c.buffer && c.buffer.state === 'recording') {
    return c.detect && c.detect.event_active ? {cls: 'recording', text: 'REC'} : {cls: 'armed', text: 'Armed'};
  }
  if (c.record_mode === 'off') return {cls: 'idle', text: 'Live'};
  if (rec && !rec.scheduled) return {cls: 'idle', text: 'Off schedule'};
  return {cls: 'idle', text: 'Idle'};
}
const pillHtml = (c) => { const s = camState(c); return `<span class="pill st-${s.cls}"><span class="dot"></span>${esc(s.text)}</span>`; };
const MODE_TEXT = {continuous: 'HD 24/7', continuous_plus_events: 'HD 24/7 plus HD alert clips', continuous_sub: 'Sub-stream 24/7', sub_plus_events: 'Sub-stream 24/7 plus HD alerts', events: 'HD on alerts only', off: 'Not recording'};

// ======================================================================
// Live video over one WebSocket
// ======================================================================
// Apply what changed (see json_patch in web.rs): objects key by key; a list of things with an `id` by
// its order (`~ids`) and the ones that changed (`~set`); anything else is replaced.
function applyPatch(t, p) {
  if (p === null || typeof p !== 'object' || Array.isArray(p)) return p;
  if (p['~ids']) {
    const old = new Map((Array.isArray(t) ? t : []).map(o => [o.id, o]));
    return p['~ids'].map(id => { const set = p['~set'] && p['~set'][id], base = old.get(id); return base ? (set ? applyPatch(base, set) : base) : set; });
  }
  const out = t && typeof t === 'object' && !Array.isArray(t) ? {...t} : {};
  for (const k of Object.keys(p)) out[k] = applyPatch(out[k], p[k]);
  return out;
}
const Live = {
  ws: null, wanted: [], imgs: new Map(), mseCount: new Map(), urls: new Map(), stats: new Map(), connected: false,
  key: (camId, q) => camId + '|' + q,
  connect() {
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    const ws = new WebSocket(`${proto}//${location.host}${location.pathname.replace(/[^/]*$/, '')}api/live/ws?device=${deviceKind()}`);
    ws.binaryType = 'arraybuffer';
    ws.onopen = () => { this.connected = true; this.resumedAt = performance.now(); this.send(); };
    ws.onclose = () => { this.connected = false; this.statusRaw = null; setTimeout(() => this.connect(), 2000); };
    ws.onmessage = (ev) => typeof ev.data === 'string' ? this.onStatus(ev.data) : this.onFrame(ev.data);
    this.ws = ws;
  },
  // The page's status arrives on this socket too: whole once, then only what changed (see json_patch in web.rs).
  statusRaw: null, statusAt: 0, statusUiAt: 0,
  statusFresh() { return !!this.statusRaw && Date.now() - this.statusAt < 4000; },
  onStatus(text) {
    let m; try { m = JSON.parse(text); } catch (_) { return; }
    if (m.status) this.statusRaw = m.status;
    else if (m.patch && this.statusRaw) this.statusRaw = applyPatch(this.statusRaw, m.patch);
    else return;
    this.statusAt = Date.now();
    const st = this.statusRaw;
    if (typeof hwPaint === 'function') hwPaint(st);
    // The rest of the page follows at most every 2 s (as when it asked), at once when something that matters changed.
    const big = m.status || (m.patch && ['alerts_unseen', 'sirens', 'boot', 'update', 'downloads', 'safe_mode', 'storage_unreachable', 'cameras', 'dashboard', 'display'].some(k => k in m.patch && k !== 'cameras')) || Date.now() - this.statusUiAt > 1900;
    if (big) { this.statusUiAt = Date.now(); refreshStatus(structuredClone(st)); }
  },
  onFrame(buf) {
    const b = new Uint8Array(buf);
    liveBytes += b.length;
    const q = b[0] ? 'main' : 'sub';
    const n = b[1];
    const id = new TextDecoder().decode(b.subarray(2, 2 + n));
    const url = URL.createObjectURL(new Blob([b.subarray(2 + n)], {type: 'image/jpeg'}));
    const k = this.key(id, q);
    const old = this.urls.get(k);
    this.urls.set(k, url);
    if (old) setTimeout(() => URL.revokeObjectURL(old), 2000);
    const st = this.stats.get(k) || {n: 0, t: performance.now(), fps: 0, last: 0};
    st.n++; st.last = performance.now();
    if (st.last - st.t > 2000) { st.fps = st.n * 1000 / (st.last - st.t); st.n = 0; st.t = st.last; }
    this.stats.set(k, st);
    for (const img of this.imgs.get(k) || []) { img.src = url; if (q === 'main') img.classList.remove('sd-fill'); }
    if (q === 'main' && id === focusId && typeof hideFocusLoading === 'function') hideFocusLoading();
    // The HD image also shows sub frames until its first HD frame arrives.
    if (q === 'sub') for (const img of this.imgs.get(this.key(id, 'main')) || []) if (!this.urls.has(this.key(id, 'main'))) { img.src = url; img.classList.add('sd-fill'); }
  },
  fps(id, q) {
    const k = this.key(id, q), v = this.vstats.get(k);
    if (this.mse.has(k) && v && performance.now() - v.last < 3000) return v.fps;
    const s = this.stats.get(k); return s && performance.now() - s.last < 3000 ? s.fps : 0;
  },
  vstats: new Map(),
  // When this camera's last picture arrived (performance.now(); 0 = none
  // yet), from either stream: the HD tile shows sub-stream pictures while
  // HD loads, and smooth video counts its frames in vstats.
  lastFrame(id) {
    let t = 0;
    for (const q of ['main', 'sub']) {
      const k = this.key(id, q), s = this.stats.get(k), v = this.vstats.get(k);
      t = Math.max(t, s ? s.last : 0, v ? v.last : 0);
    }
    return t;
  },
  resumedAt: 0,
  // Show a camera in an <img>; returns an unbind function.
  bind(img, id, q) {
    const k = this.key(id, q);
    if (!this.imgs.has(k)) this.imgs.set(k, new Set());
    this.imgs.get(k).add(img);
    const hd = this.urls.get(k), cur = hd || (q === 'main' && this.urls.get(this.key(id, 'sub')));
    // The low-resolution stand-in is stretched to the size the HD picture will have.
    img.classList.toggle('sd-fill', !hd && !!cur);
    if (cur) img.src = cur;
    return () => { const s = this.imgs.get(k); if (s) s.delete(img); };
  },
  setWanted(subs) {
    const j = JSON.stringify(subs);
    if (j === JSON.stringify(this.wanted)) return;
    this.wanted = subs; this.send();
  },
  send() { if (this.connected) this.ws.send(JSON.stringify({subs: document.hidden ? [] : this.wanted})); },
};
document.addEventListener('visibilitychange', () => { Live.resumedAt = performance.now(); Live.send(); });

// Installing GAZE as an app (home screen / Start menu). Browsers allow it on
// a secure (https) address; on iPhone it's Share → Add to Home Screen.
if ('serviceWorker' in navigator && window.isSecureContext) navigator.serviceWorker.register('sw.js').catch(() => {});
let installPrompt = null;
addEventListener('beforeinstallprompt', (e) => { e.preventDefault(); installPrompt = e; $('um-install').hidden = false; });
addEventListener('appinstalled', () => { installPrompt = null; $('um-install').hidden = true; toast('GAZE is installed — open it from your home screen or Start menu'); });
$('um-install').onclick = async () => { if (!installPrompt) return; installPrompt.prompt(); await installPrompt.userChoice.catch(() => {}); installPrompt = null; $('um-install').hidden = true; paintOpenApp(); };
// Installed already (the browser then stops offering to install it): open
// this page in the app instead. Asked of the browser where it can tell, and
// remembered when GAZE was installed from this browser. The app opens on a
// web+gaze: link (its manifest's protocol handler).
const inApp = () => matchMedia('(display-mode: standalone), (display-mode: window-controls-overlay), (display-mode: minimal-ui)').matches || navigator.standalone === true;
async function paintOpenApp() {
  const b = $('um-openapp'); if (!b) return;
  let installed = false;
  try { installed = store.get('app-installed', false); } catch (_) {}
  if (!installed && navigator.getInstalledRelatedApps) { try { installed = (await navigator.getInstalledRelatedApps()).length > 0; } catch (_) {} }
  b.hidden = inApp() || !installed || !window.isSecureContext;
  if (!b.hidden) $('um-install').hidden = true;
}
$('um-openapp').onclick = (e) => { e.preventDefault(); location.href = 'web+gaze:' + (location.hash || '#live'); };
addEventListener('appinstalled', () => { store.set('app-installed', true); paintOpenApp(); });
paintOpenApp();
// Opened from that link in the app: go to the page it was about.
{
  const o = new URLSearchParams(location.search).get('open');
  if (o) {
    const h = decodeURIComponent(o).replace(/^web\+gaze:/, '');
    history.replaceState(null, '', location.pathname + (/^#[\w\/~?=&.-]*$/.test(h) ? h : '#live'));
    dispatchEvent(new HashChangeEvent('hashchange'));
  }
}

// Password fields: an eye to see what was typed.
function addPasswordEyes(root = document) {
  root.querySelectorAll('input[type=password]:not([data-eye])').forEach(i => {
    i.dataset.eye = '1';
    const wrap = document.createElement('span'); wrap.className = 'pw-wrap';
    // The box keeps its place and size in the row (its width / flex move to the wrapper).
    for (const k of ['flex', 'width', 'minWidth', 'maxWidth', 'marginTop']) if (i.style[k]) { wrap.style[k] = i.style[k]; i.style[k] = ''; }
    if (wrap.style.width || wrap.style.flex) wrap.style.display = 'inline-flex';
    i.replaceWith(wrap); wrap.appendChild(i);
    const b = document.createElement('button');
    b.type = 'button'; b.className = 'pw-eye'; b.tabIndex = -1; b.title = 'Show the password'; b.textContent = '👁';
    b.onclick = () => { const show = i.type === 'password'; i.type = show ? 'text' : 'password'; b.textContent = show ? '🙈' : '👁'; b.title = show ? 'Hide the password' : 'Show the password'; i.focus(); };
    wrap.appendChild(b);
  });
}
addPasswordEyes();
new MutationObserver(ms => { for (const m of ms) for (const n of m.addedNodes) if (n.nodeType === 1) addPasswordEyes(n.matches && n.matches('input[type=password]') ? n.parentElement : n); }).observe(document.body, {childList: true, subtree: true});

// Home / Away / Night: which cameras send phone notifications (recording
// and alerts carry on in every mode).
const MODE_INFO = {home: ['🏠', 'Home', 'Only the cameras chosen for Home notify — usually none, or the outside ones.'],
  away: ['🚶', 'Away', 'Every chosen camera notifies.'], night: ['🌙', 'Night', 'The cameras chosen for Night notify.']};
function paintMode() {
  const mm = $('mode-menu'); if (!status || !status.mode) return;
  mm.hidden = false;
  const m = status.mode, eff = m.effective, [ic, name] = MODE_INFO[eff] || MODE_INFO.away;
  $('mode-ic').textContent = ic;
  $('mode-name').textContent = name + (eff !== m.current ? ' (auto)' : '');
  $('mode-btn').classList.toggle('mode-home', eff === 'home');
  const can = me && me.role !== 'viewer';
  $('mode-btn').disabled = !can;
  $('mode-pop').innerHTML = Object.entries(MODE_INFO).map(([k, [i, t, d]]) => `<button type="button" data-mode="${k}" class="${k === m.current ? 'on' : ''}"><b>${i} ${t}</b><small>${d}</small></button>`).join('')
    + (me && me.role === 'admin' ? '<a href="#settings/notify" class="small muted" style="padding:6px 10px;display:block">Choose the cameras for each mode…</a>' : '');
  // The same choice in the phone "More" sheet, as three buttons side by side.
  $('um-mode-box').hidden = false;
  $('um-mode').innerHTML = Object.entries(MODE_INFO).map(([k, [i, t]]) => `<button type="button" data-mode="${k}" class="${k === m.current ? 'on' : ''}" ${can ? '' : 'disabled'}><i>${i}</i>${t}</button>`).join('');
  document.querySelectorAll('#mode-pop [data-mode], #um-mode [data-mode]').forEach(b => b.onclick = async () => {
    $('mode-pop').hidden = true;
    try { await api('api/mode', {method: 'POST', json: {mode: b.dataset.mode}}); toast(`${MODE_INFO[b.dataset.mode][0]} ${MODE_INFO[b.dataset.mode][1]} mode`); await refreshStatus(); }
    catch (e) { toast(e.message, true); }
  });
}
$('mode-btn').onclick = (e) => { e.stopPropagation(); $('mode-pop').hidden = !$('mode-pop').hidden; };
document.addEventListener('click', (e) => { if (!e.target.closest('#mode-menu')) $('mode-pop').hidden = true; });

// Other GAZE servers' cameras, under the grid (pictures refreshed every 2 s).
let remotesAt = 0, remotesTimer = null;
async function drawRemotes() {
  const box = $('remotes');
  if (page !== 'live' || focusId || !status || !status.has_remotes) { box.hidden = true; return; }
  if (Date.now() - remotesAt > 30000) {
    remotesAt = Date.now();
    let list = []; try { list = await api('api/remotes'); } catch (_) { list = []; }
    box.hidden = !list.length;
    // View only: the picture opens bigger here (that GAZE's settings stay its own).
    box.innerHTML = list.map(r => `<div class="remote"><h3>🌐 ${esc(r.name || r.server || r.url)} <span class="muted small">view only</span></h3>
      ${r.ok ? `<div class="remote-grid">${r.cameras.map(c => `<div class="surface tile remote-tile" data-i="${r.i}" data-cam="${esc(c.id)}" data-name="${esc(c.name)}" data-server="${esc(r.name || r.server || '')}" title="${esc(c.name)} — click to watch"><img alt="" data-src="remote/${r.i}/${enc(c.id)}/frame.jpg"><div class="ov ov-tl"><span class="name">${esc(c.name)}</span></div>${c.online ? '' : '<div class="msg">Offline</div>'}</div>`).join('')}</div>`
        : `<div class="err">${esc(r.error || 'Not reachable')}</div>`}</div>`).join('');
    box.querySelectorAll('.remote-tile').forEach(t => t.onclick = () => openRemoteView(t.dataset));
  }
  box.querySelectorAll('img[data-src]').forEach(im => { if (!im.dataset.busy) { im.dataset.busy = 1; const n = new Image(); n.onload = () => { im.src = n.src; delete im.dataset.busy; }; n.onerror = () => { delete im.dataset.busy; }; n.src = im.dataset.src + '?t=' + Date.now(); } });
}
setInterval(() => { if (!document.hidden) drawRemotes(); }, 2000);
// Another GAZE's camera, big and moving (view only).
function openRemoteView(d) {
  let dlg = $('remote-view');
  if (!dlg) {
    document.body.insertAdjacentHTML('beforeend', `<dialog id="remote-view" class="remote-view"><div class="head"><h2></h2><span class="spacer"></span><button type="button" class="small" id="rv-fs">⛶ Full screen</button><button type="button" class="small" id="rv-x">✕</button></div><div class="surface"><img alt=""><div class="msg">Connecting…</div></div></dialog>`);
    dlg = $('remote-view');
    const close = () => { const im = dlg.querySelector('img'); im.removeAttribute('src'); dlg.close(); };
    $('rv-x').onclick = close;
    dlg.addEventListener('cancel', (e) => { e.preventDefault(); close(); });
    $('rv-fs').onclick = () => fullscreen(dlg.querySelector('.surface'));
  }
  dlg.querySelector('h2').textContent = `${d.name}${d.server ? ' — ' + d.server : ''}`;
  const im = dlg.querySelector('img'), msg = dlg.querySelector('.msg');
  msg.hidden = false; msg.textContent = 'Connecting…';
  im.onload = () => { msg.hidden = true; };
  im.onerror = () => { msg.hidden = false; msg.textContent = 'Can’t show it right now'; };
  im.src = `remote/${d.i}/${enc(d.cam)}/stream.mjpeg?t=${Date.now()}`;
  dlg.showModal();
}

// Snoozing a camera's notifications (from here or the notification itself).
function paintSnooze(c) {
  const sel = $('focus-snooze'); if (!sel || !c) return;
  const until = c.snoozed_until && new Date(c.snoozed_until) > new Date() ? new Date(c.snoozed_until) : null;
  sel.innerHTML = (until ? `<option value="" selected>🔕 Snoozed until ${fmtTime(until).slice(0, 5)}</option><option value="0">🔔 Notify again now</option>` : '<option value="" selected>🔔 Notifications on</option>')
    + [[30, '30 minutes'], [60, '1 hour'], [240, '4 hours'], [-1, 'Until tomorrow morning']].map(([m, t]) => `<option value="${m}">🔕 Snooze ${t}</option>`).join('');
}

// Live view as real video: the camera's own stream, repackaged by GAZE and
// played by the browser (Media Source Extensions) behind a half-second
// buffer that smooths out Wi-Fi gaps. The picture (JPEG) stream shows first
// and stays as the fallback; while the video plays it isn't sent at all.
const MSE = window.ManagedMediaSource || window.MediaSource;
const liveVideoOn = () => !!MSE && !dataSaver && store.get('live-video', true) !== false;
Live.mse = new Set();
Live.noMse = new Set();
// Every live video connection on the page (to pause them with the tab).
const liveVideos = new Set();
let liveSleepT = null;
document.addEventListener('visibilitychange', () => {
  clearTimeout(liveSleepT);
  // Hidden for 10 s (not a quick switch of tabs): connections let go.
  if (document.hidden) liveSleepT = setTimeout(() => { for (const lv of liveVideos) lv.sleep(); }, 10000);
  else for (const lv of liveVideos) lv.wake();
});
class LiveVideo {
  constructor(img, id, q) {
    this.img = img; this.id = id; this.q = q; this.key = Live.key(id, q); this.fails = 0; this.dead = false;
    const v = this.video = document.createElement('video');
    v.className = 'live-v'; v.muted = true; v.playsInline = true; v.autoplay = true; v.disableRemotePlayback = true;
    // This picture shows its stills until this video plays (another
    // camera's video may have been here a moment ago).
    if (img.parentElement) img.parentElement.classList.remove('mse');
    img.after(v);
    liveVideos.add(this);
    this.open();
  }
  // The tab is hidden: the video connection is let go (no video sent to a
  // page nobody sees), and made again when the tab is shown.
  sleep() {
    if (this.dead || this.asleep) return;
    this.asleep = true;
    if (this.ws) { this.ws.onclose = null; this.ws.close(); }
    this.stopPlaying();
  }
  wake() {
    if (this.dead || !this.asleep) return;
    this.asleep = false; this.fails = 0;
    this.open();
  }
  // Move to another picture of the same camera (a rebuilt tile): the video
  // carries on from what it has, with no new connection and no flash.
  attach(img) {
    this.img = img; img.after(this.video);
    this.lastMove = performance.now();
    const s = img.parentElement;
    if (this.playing) {
      if (s) { s.classList.add('mse'); const m = s.querySelector(':scope > .msg'); if (m) m.hidden = true; }
      this.video.play().catch(() => {});
    } else if (s) s.classList.remove('mse');
  }
  open() {
    if (this.dead || this.asleep) return;
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    const ws = this.ws = new WebSocket(`${proto}//${location.host}${location.pathname.replace(/[^/]*$/, '')}live/${enc(this.id)}/video?q=${this.q}`);
    ws.binaryType = 'arraybuffer';
    this.queue = []; this.sb = null; this.head = new Uint8Array(0);
    ws.onmessage = (e) => {
      if (typeof e.data === 'string') { this.giveUp(); return; }
      const b = new Uint8Array(e.data);
      if (!this.sb) { this.head = concatBytes(this.head, b); if (!this.ms) this.setup(); return; }
      this.queue.push(b); this.pump();
    };
    ws.onclose = () => { if (this.dead) return; this.stopPlaying(); if (++this.fails > 3) return this.giveUp(); setTimeout(() => this.open(), 2000 * this.fails); };
  }
  setup() {
    // The codec, from the MP4 header (avcC / hvcC box).
    const codec = mp4Codec(this.head);
    if (!codec) { if (this.head.length > 200000) this.giveUp(); this.ms = null; return; }
    const mime = `video/mp4; codecs="${codec}"`;
    if (!MSE.isTypeSupported(mime)) { this.giveUp(); return; }
    const ms = this.ms = new MSE();
    this.video.disableRemotePlayback = true;
    this.video.src = URL.createObjectURL(ms);
    ms.addEventListener('sourceopen', () => {
      try { this.sb = ms.addSourceBuffer(mime); } catch (_) { this.giveUp(); return; }
      this.sb.addEventListener('updateend', () => this.pump());
      this.queue.unshift(this.head); this.pump();
    }, {once: true});
    const v = this.video;
    v.addEventListener('playing', () => {
      if (this.dead || this.playing) return;
      this.fails = 0; this.playing = true;
      // Several videos of the same stream can play (a grid tile and the
      // opened camera): the stream counts as video while any of them does.
      Live.mseCount.set(this.key, (Live.mseCount.get(this.key) || 0) + 1);
      Live.mse.add(this.key);
      // Only while on show: a video set aside (just left) mustn't change
      // the picture that now shows another camera.
      if (this.video.isConnected && this.img.parentElement) {
        this.img.parentElement.classList.add('mse');
        const m = this.img.parentElement.querySelector(':scope > .msg'); if (m) m.hidden = true;
      }
      if (this.q === 'main' && this.id === focusId && typeof hideFocusLoading === 'function') hideFocusLoading();
      updateSubscriptions();
    });
    // Frames shown, for the frame-rate readout.
    if (v.requestVideoFrameCallback) {
      // Counted on the video's own clock (frames per second of video), so
      // catching up a little faster, or the still pictures that arrive
      // alongside, don't change it. Kept apart from the pictures' count.
      let w = null;
      const tick = (now, md) => {
        if (this.dead) return;
        if (!w || md.mediaTime < w.t) w = {f: md.presentedFrames, t: md.mediaTime};
        else if (md.mediaTime - w.t >= 2) {
          const fps = (md.presentedFrames - w.f) / (md.mediaTime - w.t);
          if (fps > 0 && fps < 121) Live.vstats.set(this.key, {fps, last: performance.now()});
          w = {f: md.presentedFrames, t: md.mediaTime};
        } else { const s = Live.vstats.get(this.key); if (s) s.last = performance.now(); }
        v.requestVideoFrameCallback(tick);
      };
      v.requestVideoFrameCallback(tick);
    }
    // Stay close to live: a little faster when behind, a jump only when far
    // behind. Some cameras (Tapo, many Wi-Fi ones) send video in bursts:
    // half a second in hand rides those out without skipping, and catching
    // up gently keeps motion smooth.
    this.lastT = -1; this.lastMove = performance.now();
    this.timer = setInterval(() => {
      if (!this.sb || this.dead) return;
      // Frozen video (stalled decoder, a gap in the data, an error): start
      // the video again; the still pictures stand in meanwhile.
      const now = performance.now();
      if (document.hidden || !v.isConnected || v.currentTime !== this.lastT) { this.lastT = v.currentTime; this.lastMove = now; }
      else if (v.error || now - this.lastMove > 4000) { this.restart(); return; }
      if (!v.buffered.length) return;
      // Stuck just before a gap in what's buffered: jump over it.
      let inside = false;
      for (let i = 0; i < v.buffered.length; i++) if (v.currentTime >= v.buffered.start(i) - 0.05 && v.currentTime <= v.buffered.end(i)) inside = true;
      if (!inside) for (let i = 0; i < v.buffered.length; i++) if (v.buffered.start(i) > v.currentTime) { v.currentTime = v.buffered.start(i) + 0.05; this.lastT = v.currentTime; break; }
      const end = v.buffered.end(v.buffered.length - 1), lag = end - v.currentTime;
      if (lag > 3.5) { v.currentTime = end - 0.5; v.playbackRate = 1; this.lastT = v.currentTime; }  // a jump isn't playing
      else v.playbackRate = lag > 1.6 ? 1.1 : lag > 0.9 ? 1.04 : 1;
      if (v.paused) v.play().catch(() => {});
      if (!this.sb.updating && v.currentTime - v.buffered.start(0) > 20) try { this.sb.remove(0, v.currentTime - 10); } catch (_) {}
    }, 500);
  }
  pump() {
    if (!this.sb || this.sb.updating || !this.queue.length) return;
    // Far behind (a hidden tab): drop the backlog and start again from the next fragment.
    if (this.queue.length > 120) this.queue.splice(0, this.queue.length - 30);
    const b = this.queue.length > 1 ? concatBytes(...this.queue.splice(0)) : this.queue.shift();
    try { this.sb.appendBuffer(b); } catch (e) { if (e.name === 'QuotaExceededError') { try { this.sb.remove(0, this.video.currentTime - 2); } catch (_) {} } else this.ws.close(); }
  }
  stopPlaying() {
    clearInterval(this.timer); this.timer = null;
    if (this.ms) { try { URL.revokeObjectURL(this.video.src); } catch (_) {} this.video.removeAttribute('src'); this.video.load(); }
    this.ms = null; this.sb = null;
    if (this.playing) {
      this.playing = false;
      if (this.video.isConnected && this.img.parentElement) this.img.parentElement.classList.remove('mse');
      const n = (Live.mseCount.get(this.key) || 1) - 1;
      if (n > 0) Live.mseCount.set(this.key, n); else { Live.mseCount.delete(this.key); Live.mse.delete(this.key); }
      updateSubscriptions();
    }
  }
  // Start the video connection again at once (a frozen picture); too many
  // in a short time: pictures only for this stream.
  restart() {
    const now = Date.now();
    this.restarts = (this.restarts || []).filter(t => now - t < 120000); this.restarts.push(now);
    if (this.restarts.length > 6) return this.giveUp();
    if (this.ws) { this.ws.onclose = null; this.ws.close(); }
    this.stopPlaying();
    // A fresh video element: the old one may be what's stuck.
    const old = this.video, v = this.video = document.createElement('video');
    v.className = 'live-v'; v.muted = old.muted; v.volume = old.volume; v.playsInline = true; v.autoplay = true; v.disableRemotePlayback = true;
    if (old.isConnected) old.replaceWith(v);
    this.open();
  }
  giveUp() { Live.noMse.add(this.key); this.close(); }
  close() { this.dead = true; liveVideos.delete(this); if (this.ws) { this.ws.onclose = null; this.ws.close(); } this.stopPlaying(); this.video.remove(); }
}
function concatBytes(...parts) {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0)); let o = 0;
  for (const p of parts) { out.set(p, o); o += p.length; }
  return out;
}
// "avc1.64001f" / "hvc1.1.6.L120.90" from an MP4 header, or null until the
// whole sample description has arrived.
function mp4Codec(b) {
  const find = (tag) => { for (let i = 4; i + 4 < b.length; i++) if (b[i] === tag.charCodeAt(0) && b[i + 1] === tag.charCodeAt(1) && b[i + 2] === tag.charCodeAt(2) && b[i + 3] === tag.charCodeAt(3)) return i + 4; return -1; };
  const hex = (n) => n.toString(16).padStart(2, '0');
  let i = find('avcC');
  if (i > 0 && i + 4 <= b.length) return `avc1.${hex(b[i + 1])}${hex(b[i + 2])}${hex(b[i + 3])}`;
  i = find('hvcC');
  if (i > 0 && i + 13 <= b.length) {
    const p = b[i + 1], space = ['', 'A', 'B', 'C'][p >> 6], tier = (p >> 5) & 1 ? 'H' : 'L', prof = p & 31;
    let compat = (b[i + 2] << 24 | b[i + 3] << 16 | b[i + 4] << 8 | b[i + 5]) >>> 0, rev = 0;
    for (let k = 0; k < 32; k++) { rev = (rev << 1) | (compat & 1); compat >>>= 1; }
    return `hvc1.${space}${prof}.${(rev >>> 0).toString(16)}.${tier}${b[i + 12]}.${hex(b[i + 6])}`;
  }
  return null;
}
// A live picture: the picture stream, with smooth video on top when the
// browser can play it. Returns the unbind function.
// Players of pictures just taken off the page, kept a few seconds for the
// same camera's next picture (switching pages rebuilds the tiles).
const lvParked = new Map();
function bindLive(img, id, q) {
  const un = Live.bind(img, id, q), key = Live.key(id, q);
  let lv = null;
  if (liveVideoOn() && !Live.noMse.has(key)) {
    const parked = lvParked.get(key);
    if (parked && !parked.lv.dead) { clearTimeout(parked.timer); lvParked.delete(key); lv = parked.lv; lv.attach(img); }
    else lv = new LiveVideo(img, id, q);
  }
  return () => {
    un();
    if (!lv || lv.dead) return;
    const old = lvParked.get(key); if (old) { clearTimeout(old.timer); old.lv.close(); }
    lv.video.remove();
    lvParked.set(key, {lv, timer: setTimeout(() => { if (lvParked.get(key) && lvParked.get(key).lv === lv) { lvParked.delete(key); lv.close(); } }, 5000)});
  };
}

// Which streams the page needs right now. The dashboard keeps running in the
// background on every page so switching back or opening a camera is instant.
// Which stream a picture shows: Stream 1 (main, full quality) or Stream 2
// (sub-stream). `ctx` is 'grid' (tiles) or 'focus' (an opened camera, or
// one enlarged on the video wall). The viewer can switch each one with the
// "S1/S2" button on the picture; the choice is remembered in this browser.
const streamPref = store_get('stream-pref', {});
// The Stream 1 / Stream 2 switch above the grid sets every camera at once
// (stream 2 unless chosen otherwise).
let gridStream = store_get('grid-stream', 'sub');
function feedQ(c, ctx) {
  const p = streamPref[c.id + '|' + ctx];
  if (p === 'main' || p === 'sub') return p;
  return ctx === 'focus' ? 'main' : gridStream;
}
function setGridStream(q) {
  gridStream = q;
  try { localStorage.setItem('nvr-grid-stream', JSON.stringify(q)); } catch (e) {}
  for (const k of Object.keys(streamPref)) if (k.endsWith('|grid')) delete streamPref[k];
  try { localStorage.setItem('nvr-stream-pref', JSON.stringify(streamPref)); } catch (e) {}
  paintGridStream();
  renderDash(); updateSubscriptions();
}
function paintGridStream() {
  document.querySelectorAll('#grid-stream button').forEach(b => b.classList.toggle('on', b.dataset.q === gridStream));
}
document.querySelectorAll('#grid-stream button').forEach(b => b.onclick = () => setGridStream(b.dataset.q));
paintGridStream();
function setFeedQ(c, ctx, q) {
  streamPref[c.id + '|' + ctx] = q;
  try { localStorage.setItem('nvr-stream-pref', JSON.stringify(streamPref)); } catch (e) {}
}
function updateSubscriptions() {
  if (!status) return;
  const l = status.live, subs = [];
  for (const c of status.cameras) {
    if (!c.enabled) continue;
    const v = c.view || {};
    // Data saver: at most 2 pictures a second in the grid and 4 when a camera is open.
    const gridFps = dataSaver ? Math.min(2, v.grid_fps || l.fps) : (v.grid_fps || l.fps);
    const hdFps = dataSaver ? Math.min(4, v.hd_fps || l.hd_fps) : (v.hd_fps || l.hd_fps);
    const focused = page === 'live' && ((focusId === c.id && !focusPlayback) || (wall && wallSolo === c.id));
    // Data saver: only pictures that are on screen (the grid isn't kept
    // running in the background).
    const shown = page === 'live' && !focusId
      || (page === 'settings' && typeof section !== 'undefined' && section === 'cameras')
      || ($('cam-dialog').open && editingId === c.id);
    const want = new Map();
    const add = (q, fps) => want.set(q, Math.max(want.get(q) || 0, fps));
    const gridQ = feedQ(c, 'grid'), focusQ = feedQ(c, 'focus');
    // Only what's on screen is streamed (nothing kept running in the
    // background on other pages).
    if (shown) add(gridQ, focused && gridQ === focusQ ? hdFps : gridFps);
    // The camera editor's pictures (motion mask, package spot, zones) use stream 2.
    if ($('cam-dialog').open && editingId === c.id) add('sub', gridFps);
    if (focused) {
      add(focusQ, hdFps);
      // The sub-stream stands in while the full-quality picture loads.
      if (focusQ === 'main' && !dataSaver) add('sub', gridFps);
    }
    // Live on the Recordings tab.
    let recLive = false; try { recLive = page === 'recordings' && tl.live && tl.data.some(x => x.camera === c.id); } catch (_) {}
    if (recLive) add(tl.quality === 'main' ? 'main' : 'sub', gridFps);
    for (const [q, fps] of want) subs.push({camera: c.id, q, fps});
  }
  if (dataSaver) subs.forEach(x => x.lite = true);
  // Pictures that play as video don't need the picture stream.
  Live.setWanted(subs.filter(x => !Live.mse.has(Live.key(x.camera, x.q))));
}

// Overlays (name, clock, fps, status, fullscreen) for a live surface.
// Little symbols for what was detected (also used on timelines).
const LABEL_ICON = {person: '🚶', vehicle: '🚗', car: '🚗', truck: '🚚', bus: '🚌', motorcycle: '🏍️', bicycle: '🚲', dog: '🐕', cat: '🐈', bird: '🐦',
  horse: '🐎', cow: '🐄', sheep: '🐑', bear: '🐻', backpack: '🎒', suitcase: '🧳', handbag: '👜', umbrella: '☂️', package: '📦', motion: '〰️', sound: '🔊', doorbell: '🔔'};
const labelIcon = (l) => LABEL_ICON[l] || '🔷';
// The full-quality (HD) check of what the AI found: ✓ confirmed, ? not.
const hdMark = (l) => l.hd === true ? ' <b class="hdc">HD✓</b>' : l.hd === false ? ' <b class="hdc no">HD?</b>' : '';
// On an alert, next to the camera's name: the AI's find was checked in HD.
const hdAi = (e) => !e || !e.labels ? '' : e.labels.some(l => l.hd === true) ? '<span class="hdai" title="What the AI found was confirmed in a full-quality picture">HD AI ✓</span>'
  : e.labels.some(l => l.hd === false) ? '<span class="hdai no" title="Not confirmed in a full-quality picture">HD AI ?</span>' : '';
const hdClass = (l) => l.hd === false ? 'unconfirmed' : '';
const hdTip = (l) => l.hd === true ? 'confirmed in a full-quality picture' : l.hd === false ? 'not confirmed in a full-quality picture' : 'found in the sub-stream';
// What the timeline colours and symbols mean.
// What the marks on a timeline mean: only what's on it — the kinds of
// footage shown and the objects these cameras look for.
function legendHtml(kind, data) {
  const rows = data || [], segs = rows.flatMap(c => c.segments || []), evs = rows.flatMap(c => c.events || []);
  const watched = [...new Set(rows.flatMap(c => (cam(c.camera) || {}).watch || []))];
  // Green: sub-stream footage; purple: main stream (HD), 24/7 or alert clips.
  const sm = (x) => x.stream || (x.kind === 'sub' ? 'sub' : 'main');
  const bars = [];
  if (!segs.length || segs.some(x => sm(x) === 'sub')) bars.push(['<i class="lg-bar rec"></i>', 'Sub-stream']);
  if (segs.some(x => sm(x) === 'main')) bars.push(['<i class="lg-bar clip"></i>', segs.every(x => sm(x) !== 'main' || x.kind === 'clip') ? 'HD alert clips' : 'Main stream (HD)']);
  // Recording now: purple stripes when the HD main stream is what's shown.
  if (segs.some(x => x.archived)) bars.push(['<i class="lg-bar rec arch"></i>', 'In deep storage (darker)']);
  const grow = segs.filter(isGrowing);
  const hdNow = kind === 'tl' ? tlQ() === 'main' : grow.length && grow.every(x => sm(x) === 'main');
  if (grow.length) bars.push([`<i class="lg-bar live${hdNow ? ' clip' : ''}"></i>`, 'Recording now']);
  // Alerts in the colour of their kind (only kinds that are on it).
  const cats = new Set(evs.map(evCat));
  for (const [k, t] of [['person', 'People'], ['vehicle', 'Vehicles'], ['animal', 'Animals'], ['package', 'Packages'], ['other', 'Other'], ['motion', 'Motion only']])
    if (cats.has(k)) bars.push([`<i class="lg-bar ev cat-${k}"></i>`, t]);
  if (TIMELAPSE) bars.push(['<i class="lg-bar tlr"></i>', 'Time-lapse in memory (instant)'], ['<i class="lg-bar tls"></i>', 'Time-lapse on the server (pulsing: loading from the drive or deep storage)'], ['<i class="lg-bar tlg"></i>', 'Time-lapse being generated (striped)']);
  // (The strip under the footage: what's in the browser already.)
  bars.push(['<i class="lg-bar loaded" title="Footage already loaded into this browser: ahead of the playhead it plays without waiting; behind it, what was just played"></i>', 'Loaded']);
  return bars.map(([i, t]) => `<span>${i}${t}</span>`).join('')
    + (watched.length ? '<span class="lg-sep"></span>' + watched.map(o => `<span>${labelIcon(o)} ${esc(o)}</span>`).join('') : '');
}
// On-screen display: the camera's own settings, or the global ones.
function osdFor(c) {
  if (c.osd && c.osd.custom) return c.osd;
  return {...status.display.osd, clock_format: status.display.osd.clock_format || ''};
}
// The same on-screen display on every picture, live or recorded: the
// camera's items where its display settings put them, and one cluster of
// buttons in one corner — stream (live only), sound with volume, full
// screen. `opts.rec`: a recording (the clock shows its time; no live state
// tag: the outline says loading / loaded / time-lapse); `opts.tools`: that view's own
// sound button(s) instead of the live one; `opts.extra`: a class for the boxes.
// ---------- Controls on each live tile ----------
// A camera that pans / tilts / zooms gets its controls on its tile (and in full
// screen), and one with a speaker gets Siren and a box to type what it should
// say, with the ready phrases: the same things the opened camera has, one
// click nearer. They show when the pointer is over the tile (always on a touch screen).
function wireTileControls(el, c) {
  const canPtz = !!c.ptz && me && me.role !== 'viewer', canSay = !!c.talk && me && me.role !== 'viewer';
  if (!canPtz && !canSay) return;
  const phrases = (status && status.say_phrases) || [];
  const box = document.createElement('div');
  box.className = 'tile-ctl';
  box.innerHTML = `<div class="tc-grip" title="Drag to move these controls (double-click to put them back)">⠿</div>${canPtz ? `<div class="tc-ptz"><button type="button" data-ptz="-1,0,0" title="Pan left">◀</button><span class="tc-ud"><button type="button" data-ptz="0,1,0" title="Tilt up">▲</button><button type="button" data-ptz="0,-1,0" title="Tilt down">▼</button></span><button type="button" data-ptz="1,0,0" title="Pan right">▶</button>
        <button type="button" data-ptz="0,0,1" title="Zoom in">＋</button><button type="button" data-ptz="0,0,-1" title="Zoom out">－</button>
        <select class="tc-presets" title="Go to a saved position"><option value="">Presets…</option></select></div>` : ''}
    ${canSay ? `<div class="tc-say"><button type="button" class="tc-siren siren-btn" title="Sound a loud siren with spoken warnings through the camera's speaker">🚨 Siren</button>
        <input type="text" class="tc-text" maxlength="400" placeholder="Type what ${esc(c.name)} should say…" autocomplete="off">
        <button type="button" class="tc-send primary" title="Say it through the camera's speaker">🔊</button>
        ${phrases.length ? `<select class="tc-phr" title="Ready phrases"><option value="">Phrases…</option>${phrases.map(t => `<option>${esc(t)}</option>`).join('')}</select>` : ''}</div>` : ''}`;
  el.appendChild(box);
  // Dragged by the grip to wherever suits (the resource bar slides up from the bottom edge, so they start
  // above it); the place is kept for each camera, on this device, as a fraction of the tile.
  const place = () => {
    const pos = (store.get('tile-ctl-pos', {}) || {})[c.id];
    if (!pos) { box.style.left = box.style.top = box.style.bottom = box.style.transform = ''; return; }
    const W = el.clientWidth, H = el.clientHeight, bw = box.offsetWidth, bh = box.offsetHeight;
    const cx = Math.min(Math.max(pos[0] * W, bw / 2 + 4), Math.max(bw / 2 + 4, W - bw / 2 - 4)), cy = Math.min(Math.max(pos[1] * H, bh / 2 + 4), Math.max(bh / 2 + 4, H - bh / 2 - 4));
    Object.assign(box.style, {left: cx + 'px', top: cy + 'px', bottom: 'auto', transform: 'translate(-50%, -50%)'});
  };
  const grip = box.querySelector('.tc-grip');
  grip.onpointerdown = (e) => {
    e.preventDefault(); grip.setPointerCapture(e.pointerId); box.classList.add('drag');
    const move = (m) => {
      const r = el.getBoundingClientRect();
      const all = store.get('tile-ctl-pos', {}) || {};
      all[c.id] = [Math.min(1, Math.max(0, (m.clientX - r.left) / r.width)), Math.min(1, Math.max(0, (m.clientY - r.top) / r.height))];
      store.set('tile-ctl-pos', all); place();
    };
    const up = () => { grip.removeEventListener('pointermove', move); grip.removeEventListener('pointerup', up); grip.removeEventListener('pointercancel', up); box.classList.remove('drag'); };
    grip.addEventListener('pointermove', move); grip.addEventListener('pointerup', up); grip.addEventListener('pointercancel', up);
  };
  grip.ondblclick = () => { const all = store.get('tile-ctl-pos', {}) || {}; delete all[c.id]; store.set('tile-ctl-pos', all); place(); };
  if (window.ResizeObserver) new ResizeObserver(place).observe(el);
  place();
  // The tile itself must not take these clicks (it opens the camera, or goes full screen).
  for (const ev of ['click', 'dblclick', 'pointerdown', 'wheel']) box.addEventListener(ev, (e) => e.stopPropagation());
  const err = (e) => toast(e.message, true);
  if (canPtz) {
    box.querySelectorAll('[data-ptz]').forEach(b => {
      const v = b.dataset.ptz.split(',').map(Number);
      let held = false;
      b.onpointerdown = (e) => { e.preventDefault(); held = true; b.setPointerCapture(e.pointerId); api(`api/cameras/${enc(c.id)}/ptz/move`, {method: 'POST', json: {pan: v[0], tilt: v[1], zoom: v[2]}}).catch(err); };
      b.onpointerup = b.onpointercancel = b.onlostpointercapture = () => { if (held) { held = false; api(`api/cameras/${enc(c.id)}/ptz/stop`, {method: 'POST'}).catch(() => {}); } };
    });
    const sel = box.querySelector('.tc-presets');
    let loaded = false;
    el.addEventListener('pointerenter', async () => {
      if (loaded) return; loaded = true;
      try { const p = await api(`api/cameras/${enc(c.id)}/ptz/presets`); sel.innerHTML = `<option value="">Presets (${p.length})…</option>` + p.map(x => `<option value="${esc(x.token)}">${esc(x.name)}</option>`).join(''); } catch (_) { loaded = false; }
    });
    sel.onchange = () => { const t = sel.value; sel.value = ''; if (t) api(`api/cameras/${enc(c.id)}/ptz/goto`, {method: 'POST', json: {token: t}}).catch(err); };
  }
  if (canSay) {
    setupSirenButton(c, box.querySelector('.tc-siren'));
    const inp = box.querySelector('.tc-text');
    const send = async (text) => {
      text = text.trim(); if (!text) return;
      inp.value = '';
      try { await api(`api/cameras/${enc(c.id)}/say`, {method: 'POST', json: {text}}); toast(`${c.name}: “${text.length > 40 ? text.slice(0, 40) + '…' : text}”`); } catch (e) { err(e); }
    };
    box.querySelector('.tc-send').onclick = () => send(inp.value);
    inp.onkeydown = (e) => { e.stopPropagation(); if (e.key === 'Enter') { e.preventDefault(); send(inp.value); } };
    const phr = box.querySelector('.tc-phr');
    if (phr) phr.onchange = () => { const t = phr.value; phr.value = ''; if (t) send(t); };
  }
}
function overlayHtml(c, q, noFs, opts = {}) {
  const d = status.display, o = osdFor(c), rec = !!opts.rec;
  const parts = Object.fromEntries(SPOTS.map(([k]) => [k, []]));
  // A spot that isn't one of the nine ("p:X,Y") gets its own box.
  for (const k of ['name_corner', 'text_corner', 'status_corner', 'detections_corner', 'clock_corner', 'fps_corner', 'res_corner']) if (o[k] && !parts[o[k]]) parts[o[k]] = [];
  if (o.show_name) parts[o.name_corner].push(`<span class="ovtext name" data-osd="name">${esc(c.name)}</span>`);
  if (o.text) parts[o.text_corner].push(`<span class="ovtext" data-osd="text">${esc(o.text)}</span>`);
  // Live: the camera's state (REC / armed / offline); a recording: none.
  if (!rec && o.show_status) parts[o.status_corner].push(`<span class="ov-pill" data-osd="status">${pillHtml(c)}</span>`);
  if (o.show_detections && !rec) parts[o.detections_corner].push('<span class="ov-alert" data-osd="detections"></span>');
  const fmt = o.clock_format || d.clock_format || '';
  if (o.show_clock) parts[o.clock_corner].push(rec ? `<span class="ovtext ov-rclock tl-t p-clock" data-fmt="${esc(fmt)}"></span>`
    : `<span class="ovtext ov-clock" data-osd="clock" data-cam="${esc(c.id)}" data-fmt="${esc(fmt)}">${esc(fmtDate(new Date(), fmt || undefined))}</span>`);
  if (o.show_fps && !rec) parts[o.fps_corner].push('<span class="ovtext ov-fps" data-osd="fps"></span>');
  if (o.show_res && !rec) parts[o.res_corner || 'tl'].push('<span class="ovtext ov-res" data-osd="res"></span>');
  // The buttons: live, bottom right (the top right is the recording state's:
  // REC there on its own); a recording, top right (its bottom corners hold
  // the loading outline's label and the LIVE tag).
  const sc = rec ? 'tr' : 'br';
  // One row of buttons, in the same order everywhere.
  const row = [];
  if (opts.tools) row.push(opts.tools);
  else if (opts.tools == null) {
    // Live sound: speaker (click: on/off; hover: volume).
    if (c.sound !== false) row.push(`<span class="snd-wrap"><button type="button" class="fsbtn snd" data-cam="${esc(c.id)}" title="Sound on/off">${soundOn(c.id) ? '🔊' : '🔇'}</button><input type="range" class="snd-vol" min="0" max="1" step="0.05" value="${soundVolume()}" title="Volume"></span>`);
  }
  // (No full-screen button on the pictures: double-click a picture, or use
  // Full screen at the top of the page.)
  // (In the corner itself: first at the top, last at the bottom.)
  if (row.length) parts[sc][sc === 'br' ? 'push' : 'unshift'](`<span class="ov-btns">${row.join('')}</span>`);
  return Object.entries(parts).filter(([, v]) => v.length).map(([k, v]) => ovBox(k, v.join(''), opts.extra || '')).join('');
}
// One on-screen display box: at one of the nine places, or anywhere
// ("p:X,Y", per cent of the picture; the box stays inside the picture).
function ovBox(k, inner, extra = '') {
  const m = /^p:([\d.]+),([\d.]+)$/.exec(k || '');
  if (m) return `<div class="ov free ${extra}" style="left:${m[1]}%;top:${m[2]}%;transform:translate(-${m[1]}%,-${m[2]}%)">${inner}</div>`;
  return `<div class="ov ${k} ${extra}">${inner}</div>`;
}
// The on-screen display items and their places, as form rows (`px`: id prefix).
const OSD_ITEMS = [['name', 'Camera name'], ['clock', 'Date &amp; time'], ['status', 'Recording status (REC / armed / offline)'], ['detections', 'Alert type (motion, 🚶 person, 🚗 car …)'], ['fps', 'Frame rate'], ['res', 'Resolution and video format']];
// Streaming live: the service's address is filled in, so only the stream
// key is pasted ("other": the whole rtmp:// address).
const RTMP_SERVICES = [['youtube', 'YouTube', 'rtmp://a.rtmp.youtube.com/live2/'], ['facebook', 'Facebook', 'rtmps://live-api-s.facebook.com:443/rtmp/'], ['twitch', 'Twitch', 'rtmp://live.twitch.tv/app/'], ['other', 'Other (full address)', '']];
function rtmpSplit(url) {
  url = (url || '').trim();
  if (!url) return {to: 'youtube', key: ''};
  const s = RTMP_SERVICES.find(([k, , base]) => base && url.startsWith(base) && !url.slice(base.length).includes('/'));
  return s ? {to: s[0], key: url.slice(s[2].length)} : {to: 'other', key: url};
}
function rtmpJoin(to, key) {
  key = (key || '').trim();
  if (!key) return '';
  const s = RTMP_SERVICES.find(([k]) => k === to);
  // A whole address pasted into the key box is taken as it is.
  return !s || !s[2] || /^[a-z]+:\/\//i.test(key) ? key : s[2] + key;
}
// `text`: offer the extra text (each camera's own words). The shared
// settings for every camera only show it while one is set, to clear it.
function osdItemsHtml(px, o, text = true) {
  return OSD_ITEMS.map(([k, t]) => `<span></span><div class="row osd-row"><label class="check" style="padding:0;min-width:300px"><input type="checkbox" id="${px}-${k}" ${o['show_' + k] ? 'checked' : ''}> ${t}</label>${cornerSel(`${px}-${k}-c`, o[k + '_corner'])}</div>`).join('')
    + (text || (o.text || '').trim() ? `<label for="${px}-text">Extra text</label><div class="row"><input type="text" id="${px}-text" value="${esc(o.text || '')}" maxlength="200" placeholder="e.g. Driveway – north" style="flex:1">${cornerSel(px + '-text-c', o.text_corner)}</div>` : '')
    + `<span></span><div class="hint">Drag any item on the preview and drop it where you want it, or pick one of the nine places.</div>`;
}
function readOsdItems(px) {
  const o = {};
  for (const [k] of OSD_ITEMS) { o['show_' + k] = chk(`${px}-${k}`); o[k + '_corner'] = val(`${px}-${k}-c`); }
  if ($(px + '-text')) { o.text = val(px + '-text').trim(); o.text_corner = val(px + '-text-c'); } else { o.text = ''; o.text_corner = 'br'; }
  return o;
}
// Drag the items on a preview to place them (`enabled()`: may they move now).
function wireOsdDrag(prev, px, enabled, redraw) {
  prev.onpointerdown = (e) => {
    const item = e.target.closest('[data-osd]');
    if (!item) return;
    if (!enabled()) { toast('Tick “Use settings just for this camera” to move items.'); return; }
    e.preventDefault();
    const k = item.dataset.osd, ghost = item.cloneNode(true), ir = item.getBoundingClientRect();
    // Where in the item it was picked up, so it lands exactly where it's let go.
    const gx = e.clientX - ir.left, gy = e.clientY - ir.top;
    ghost.classList.add('osd-ghost'); ghost.style.width = ir.width + 'px'; document.body.appendChild(ghost);
    const move = (ev) => { ghost.style.left = (ev.clientX - gx) + 'px'; ghost.style.top = (ev.clientY - gy) + 'px'; };
    move(e);
    item.style.opacity = .3;
    const up = (ev) => {
      document.removeEventListener('pointermove', move); document.removeEventListener('pointerup', up);
      ghost.remove(); item.style.opacity = '';
      const r = prev.getBoundingClientRect();
      if (ev.clientX < r.left - 40 || ev.clientX > r.right + 40 || ev.clientY < r.top - 40 || ev.clientY > r.bottom + 40) return;
      // The item's top-left corner where it was dropped, kept inside the
      // picture; stored so the box sits the same way on any picture size
      // (left = L·(W − w), as the box is shifted by L of its own width).
      const left = ev.clientX - gx - r.left, top = ev.clientY - gy - r.top;
      const fx = r.width > ir.width ? Math.min(1, Math.max(0, left / (r.width - ir.width))) : 0;
      const fy = r.height > ir.height ? Math.min(1, Math.max(0, top / (r.height - ir.height))) : 0;
      const spot = `p:${(fx * 100).toFixed(1)},${(fy * 100).toFixed(1)}`;
      const inp = $(`${px}-${k}-c`);
      if (inp) { inp.value = spot; paintCorners(); redraw(); }
    };
    document.addEventListener('pointermove', move); document.addEventListener('pointerup', up);
  };
}
function wireOverlay(surface) {
  surface.querySelectorAll('.snd').forEach(b => {
    b.onpointerdown = (e) => e.stopPropagation();
    b.ondblclick = (e) => e.stopPropagation();
    b.onclick = (e) => { e.stopPropagation(); toggleSound(b.dataset.cam); };
    b.onpointerenter = () => warmSound(b.dataset.cam);
  });
  surface.querySelectorAll('.snd-wrap:not(.p-tools) .snd-vol').forEach(r => {
    r.onpointerdown = (e) => e.stopPropagation();
    r.onclick = (e) => e.stopPropagation();
    r.oninput = (e) => { e.stopPropagation(); setSoundVolume(+r.value); };
  });
  surface.querySelectorAll('.fs-go').forEach(b => { if (!b.closest('.pov-osd')) b.onclick = (e) => { e.stopPropagation(); fullscreen(surface); }; });
  surface.querySelectorAll('.sbtn').forEach(b => {
    b.onpointerdown = (e) => e.stopPropagation();
    b.onclick = (e) => { e.stopPropagation(); switchStream(surface); };
  });
}
// Flip a live picture between stream 1 and stream 2.
function switchStream(surface) {
  const isFocus = surface.id === 'focus-surface';
  const c = cam(isFocus ? focusId : surface.dataset.id);
  if (!c) return;
  const ctx = isFocus || (wall && wallSolo === c.id) ? 'focus' : 'grid';
  const q = feedQ(c, ctx) === 'main' ? 'sub' : 'main';
  // The choice is the camera's, in the grid, opened and full screen alike,
  // so it doesn't flip back when going in or out of full screen.
  setFeedQ(c, 'focus', q); setFeedQ(c, 'grid', q);
  if (isFocus) bindFocusImage(c);
  else {
    // Swap the picture's stream in place: rebuilding the tiles would take
    // the picture out of full screen.
    const img = surface.querySelector(':scope > img'), u = unbinders.get(c.id);
    if (u) u();
    surface.dataset.q = q;
    if (img) unbinders.set(c.id, bindLive(img, c.id, q));
    updateOverlay(surface, c, q);
  }
  paintStreamBtns(c);
  updateSubscriptions();
  toast(`${c.name}: ${q === 'main' ? 'stream 1 (main, full quality)' : 'stream 2 (sub-stream)'}`);
}
// Every Stream 1 / Stream 2 button of a camera shows what's on screen.
function paintStreamBtns(c) {
  const q = (document.fullscreenElement && document.fullscreenElement.id === 'focus-surface') || focusId === c.id ? feedQ(c, 'focus') : feedQ(c, 'grid');
  document.querySelectorAll('.p-stream').forEach(b => {
    b.textContent = q === 'main' ? 'S1 · Stream 1' : 'S2 · Stream 2';
    b.classList.toggle('on', q === 'main');
    b.title = q === 'main' ? 'Showing stream 1 (main, full quality). Click for stream 2 (sub-stream, lighter).' : 'Showing stream 2 (sub-stream). Click for stream 1 (main, full quality).';
  });
}
function updateOverlay(surface, c, q) {
  // Rebuild when the camera's or the global on-screen display settings changed.
  const focus = surface.id === 'focus-surface';
  const sig = JSON.stringify([osdFor(c), c.name, q, ...(focus ? ['focus'] : [])]);
  if (surface.dataset.osd !== sig) {
    surface.querySelectorAll(':scope > .ov').forEach(o => o.remove());
    surface.insertAdjacentHTML('beforeend', focus ? overlayHtml(c, q, true, {tools: ''}) : overlayHtml(c, q));
    wireOverlay(surface);
    surface.dataset.osd = sig;
  }
  const clock = surface.querySelector('.ov-clock');
  if (clock) tickLiveClock(clock);
  const p = surface.querySelector('.ov-pill');
  if (p) p.innerHTML = pillHtml(c);
  const fps = surface.querySelector('.ov-fps');
  if (fps) {
    const info = c.info && (q === 'main' ? c.info.main : c.info.sub);
    const shown = Live.fps(c.id, q) || (q === 'main' ? Live.fps(c.id, 'sub') : 0);
    fps.textContent = shown ? `${shown.toFixed(1)} fps` : '– fps';
  }
  const res = surface.querySelector('.ov-res');
  if (res) {
    const info = c.info && (q === 'main' ? c.info.main : c.info.sub);
    res.textContent = info ? `${info.width}×${info.height} ${String(info.codec).toUpperCase()}` : '–';
  }
  const a = surface.querySelector('.ov-alert');
  if (a) {
    const labels = c.detect && c.detect.event_active ? c.detect.active_labels : [];
    a.innerHTML = labels.length ? `<span class="alertbadge">${labels.map(l => labelIcon(l.label) + ' ' + esc(l.label)).join(', ')}</span>`
      : (c.detect && c.detect.motion ? `<span class="alertbadge" style="background:rgba(245,158,11,.85)">${labelIcon('motion')} motion</span>` : '');
  }
  surface.classList.toggle('event', !!(c.detect && c.detect.event_active));
}

// ======================================================================
// Plan page: cameras on a picture of the property, walls, and the walks
// followed across them (plan.rs, tracks.rs).
// ======================================================================
const PLAN_W = 1000;   // the map is drawn 1000 units wide; its height follows the picture
const planUI = {plan: null, jr: null, hours: 24, sel: null, edit: false, tab: 'plan', cam: null, tool: null, scalePts: [], wallFrom: null, ortho: true, live: [], timer: null, playing: null, drag: null, all: false,
  k: 1, tx: 0, ty: 0, ptrs: new Map(), pan: null, pinch: null, raf: 0, space: false};
const planH = () => PLAN_W * (planUI.plan.image_h || 1) / (planUI.plan.image_w || 1);
const camName = (id) => { const c = ((status && status.cameras) || []).find(x => x.id === id); return c ? c.name : id; };

const TUNING_FIELDS = [
  ['Detecting', 'min_score', 'Minimum confidence', 0.05, 1, 0.05, 'Only follow detections the AI is at least this sure about. Lower finds more people, and more false ones (a coat on a chair).'],
  ['Detecting', 'match_radius', 'Match radius', 0.02, 1, 0.01, 'How far, as a fraction of the picture’s width, someone may move between two looks and still be the same person. Raise it if one walk keeps breaking into pieces; lower it if two people get mixed up.'],
  ['Detecting', 'track_gap_seconds', 'Walk gap (seconds)', 0.5, 60, 0.5, 'A walk ends when its person has not been seen for this long. Raise it if people disappear behind things and come back.'],
  ['Detecting', 'min_track_seconds', 'Shortest walk (seconds)', 0, 60, 0.5, 'Walks shorter than this are ignored: a shadow, a flicker, someone just stepping into view.'],
  ['Detecting', 'smoothing', 'Path smoothing', 0, 1, 0.05, '0 follows every detected position exactly (jittery); 1 draws a very smooth path that cuts corners.'],
  ['Joining cameras', 'max_gap_seconds', 'Longest gap between cameras (s)', 1, 600, 1, 'The longest time someone may be out of sight between leaving one camera and appearing on the next and still be counted as the same walk. Longer for a big property.'],
  ['Joining cameras', 'overlap_seconds', 'Camera overlap (s)', 0, 60, 0.5, 'Cameras whose views overlap: the next may pick someone up this long before the last one lost them.'],
  ['Joining cameras', 'max_speed_mps', 'Fastest speed (m/s)', 0.3, 15, 0.1, 'The fastest believable movement between two cameras. 1.4 is a walk, 3 a jog, 6 a run. Needs the plan’s scale and calibrated cameras; it stops two different people far apart being joined.'],
  ['Joining cameras', 'slack_m', 'Extra distance (m)', 0, 100, 0.5, 'Allowed on top of speed × time, because calibration is never perfect. Raise it if real walks are refused.'],
  ['Joining cameras', 'min_link_score', 'Minimum join score', 0, 1, 0.05, 'How well two walks must fit together to count as one person. Lower joins more (and more wrongly); higher is stricter and leaves more walks on their own.'],
  ['Joining cameras', 'time_weight', 'Timing counts', 0, 10, 0.1, 'How much “the next camera saw them soon after” counts when joining walks.'],
  ['Joining cameras', 'distance_weight', 'Distance counts', 0, 10, 0.1, 'How much “they appear close to where they were lost” counts (needs calibration and scale).'],
  ['Joining cameras', 'colour_weight', 'Clothing colour counts', 0, 10, 0.1, 'How much similar clothing colour counts. It is a weak clue (lighting differs between cameras): useful when two people are out at once, misleading at night or in infrared. 0 switches it off.'],
  ['Keeping', 'keep_days', 'Keep walks for (days)', 1, 365, 1, 'Older walks are deleted automatically.'],
];

function stopPlanPoll() { clearInterval(planUI.timer); planUI.timer = null; clearInterval(planUI.playing); planUI.playing = null; }

// ----- what a camera can see: its cone, stopped by walls -----
// Casts rays across the field of view and stops each at the nearest wall (or at
// the camera's range). Walls are [x1, y1, x2, y2] in the same units as the
// camera. A wall the camera is mounted on (closer than `eps`) is ignored, as
// cameras hang on walls. Returns the outline points (not including the camera).
function planSight(cx, cy, R, aDeg, fov, walls, eps) {
  eps = eps == null ? 1.5 : eps;
  const full = fov >= 359;
  const start = full ? 0 : aDeg - fov / 2, span = full ? 360 : fov;
  const rel = new Set([0, span]);
  for (let a = 0; a <= span; a += 2) rel.add(+a.toFixed(4));
  for (const [x1, y1, x2, y2] of walls) {
    for (const [px, py] of [[x1, y1], [x2, y2]]) {
      if (Math.hypot(px - cx, py - cy) > R * 1.02) continue;
      const th = Math.atan2(px - cx, -(py - cy)) * 180 / Math.PI;      // degrees clockwise from up
      const r = (((th - start) % 360) + 360) % 360;
      for (const d of [-0.03, 0, 0.03]) { const q = r + d; if (q >= 0 && q <= span) rel.add(+q.toFixed(4)); }
    }
  }
  const out = [];
  for (const r of [...rel].sort((a, b) => a - b)) {
    const th = (start + r) * Math.PI / 180, dx = Math.sin(th), dy = -Math.cos(th);
    let t = R;
    for (const [x1, y1, x2, y2] of walls) {
      const sx = x2 - x1, sy = y2 - y1, den = dx * sy - dy * sx;
      if (Math.abs(den) < 1e-12) continue;
      const qx = x1 - cx, qy = y1 - cy, tt = (qx * sy - qy * sx) / den, u = (qx * dy - qy * dx) / den;
      if (u >= -1e-9 && u <= 1 + 1e-9 && tt > eps && tt < t) t = tt;
    }
    out.push([cx + dx * t, cy + dy * t]);
  }
  return out;
}

const planUnitsPerM = () => { const p = planUI.plan; return p.px_per_m > 0 ? p.px_per_m * PLAN_W / p.image_w : PLAN_W / 40; };
const planWallsUnits = () => (planUI.plan.walls || []).map(w => [w.x1 * PLAN_W, w.y1 * planH(), w.x2 * PLAN_W, w.y2 * planH()]);

function coneD(c, walls) {
  const cx = c.x * PLAN_W, cy = c.y * planH(), R = Math.min(c.range_m * planUnitsPerM(), PLAN_W * 0.6);
  const pts = planSight(cx, cy, R, c.rotation_deg, Math.min(c.fov_deg, 360), walls);
  const f = (q) => q[0].toFixed(1) + ' ' + q[1].toFixed(1);
  return c.fov_deg >= 359 ? 'M ' + pts.map(f).join(' L ') + ' Z' : `M ${cx.toFixed(1)} ${cy.toFixed(1)} L ` + pts.map(f).join(' L ') + ' Z';
}

// ----- showing the page -----
async function showPlan() {
  const root = $('plan-root');
  if (!planUI.plan) root.innerHTML = '<div class="card muted">Loading the plan…</div>';
  try {
    planUI.plan = await api('api/plan');
    planUI.jr = await api(`api/plan/journeys?hours=${planUI.hours}`);
    drawableJourneys(planUI.jr);
  } catch (e) { root.innerHTML = `<div class="card errc">${esc(e.message)}</div>`; return; }
  renderPlan();
  stopPlanPoll();
  planUI.timer = setInterval(async () => {
    if (page !== 'plan') return stopPlanPoll();
    try { planUI.live = (await api('api/plan/live')).people || []; drawPlanLive(); } catch (e) {}
  }, 1500);
}

function renderPlan() {
  const root = $('plan-root'), p = planUI.plan, admin = isAdmin();
  if (!p.has_image) {
    root.innerHTML = `<div class="card"><h2>Floor plan</h2>
      <p class="muted" style="margin-top:0">Put your cameras on a picture of your home or property, and GAZE can follow a person as they walk from one camera to the next, draw their path on the map, and tell you how many people came, how long they stayed and how fast they moved.</p>
      <ol class="steps"><li><b>Add a picture</b>: pick your property on a <b>satellite map</b> right here, or use a floor plan, a sketch or any picture of your own.</li>
        <li><b>Set the scale</b> (a map picture sets it for you), <b>draw walls</b> so a camera’s view stops where a wall does, and <b>place each camera</b> facing the right way.</li>
        <li><b>Calibrate</b> each camera by clicking four spots on the ground in its picture and on the map. This turns “a person at this pixel” into “a person at this spot”.</li>
        <li>Switch on <b>Follow people</b> (it is off until you do) and fine-tune it.</li></ol>
      ${admin ? `<div class="actions"><button type="button" class="btn primary" id="pl-sat">🛰 Pick from a satellite map…</button><label class="btn" style="cursor:pointer">Choose a picture…<input type="file" id="pl-file" accept="image/*" hidden></label></div>` : '<p class="muted">Ask an administrator to set up the plan.</p>'}</div>`;
    if (admin) { $('pl-file').onchange = planUpload; $('pl-sat').onclick = planMapPicker; }
    return;
  }
  const hoursSel = [[1, 'Last hour'], [6, 'Last 6 hours'], [24, 'Last 24 hours'], [72, 'Last 3 days'], [168, 'Last 7 days']].map(([h, t]) => `<option value="${h}" ${planUI.hours === h ? 'selected' : ''}>${t}</option>`).join('');
  const ratio = p.image_w / p.image_h;
  root.innerHTML = `<div class="plan-bar">
      <h2 style="margin:0">Floor plan</h2>
      <span class="pl-badge ${planUI.jr.following ? 'on' : ''}" id="pl-chip">${planUI.jr.following ? 'Following people' : 'Not following people'}</span>
      <span class="muted small" id="pl-now"></span>
      <span style="flex:1"></span>
      <select id="pl-hours" class="small">${hoursSel}</select>
      <label class="check small"><input type="checkbox" id="pl-all" ${planUI.all ? 'checked' : ''}> Show all paths</label>
      ${admin ? `<button type="button" class="small ${planUI.edit ? 'primary' : ''}" id="pl-edit">${planUI.edit ? '✓ Done editing' : '✎ Edit plan'}</button>` : ''}</div>
    <div class="plan-grid">
      <div class="plan-stage" id="pl-stage" style="aspect-ratio:${p.image_w} / ${p.image_h}; max-width: calc((100vh - 150px) * ${ratio.toFixed(4)})">
        <div class="pl-pan" id="pl-pan"><img id="pl-img" src="api/plan/image?t=${encodeURIComponent(p.updated || '')}" alt="Floor plan" draggable="false"><svg id="pl-svg" viewBox="0 0 ${PLAN_W} ${planH().toFixed(1)}" preserveAspectRatio="none"></svg></div>
        <div class="pl-zoom"><button type="button" id="pl-zin" title="Zoom in (or use the mouse wheel)">＋</button><button type="button" id="pl-zout" title="Zoom out">−</button><button type="button" id="pl-zfit" title="Show it all">⤢</button></div>
        <div class="plan-hint" id="pl-hint" hidden></div></div>
      <div class="plan-side" id="pl-side"></div></div>`;
  $('pl-hours').onchange = async () => { planUI.hours = +val('pl-hours'); planUI.sel = null; await showPlan(); };
  $('pl-all').onchange = () => { planUI.all = chk('pl-all'); drawPlanSvg(); };
  if (admin) $('pl-edit').onclick = () => { planUI.edit = !planUI.edit; planUI.tool = null; planUI.scalePts = []; planUI.wallFrom = null; renderPlan(); };
  planStageBind();
  planApplyView();
  renderPlanSide(); planHint();
}

// ----- zoom and pan (mouse wheel, drag, pinch, buttons) -----
function planStageBind() {
  const st = $('pl-stage');
  st.onwheel = (e) => { e.preventDefault(); planZoomAt(e.clientX, e.clientY, Math.exp(-e.deltaY * (e.ctrlKey ? 0.012 : 0.0018))); };
  st.onpointerdown = planDown; st.onpointermove = planMove; st.onpointerup = st.onpointercancel = planUp;
  st.ondblclick = () => { if (planUI.tool === 'wall') planWallEnd(); };
  st.oncontextmenu = (e) => { if (planUI.edit && planUI.tool) { e.preventDefault(); if (planUI.tool === 'wall') planWallEnd(); } };
  $('pl-zin').onclick = () => { const r = st.getBoundingClientRect(); planZoomAt(r.left + r.width / 2, r.top + r.height / 2, 1.5); };
  $('pl-zout').onclick = () => { const r = st.getBoundingClientRect(); planZoomAt(r.left + r.width / 2, r.top + r.height / 2, 1 / 1.5); };
  $('pl-zfit').onclick = () => { planUI.k = 1; planUI.tx = planUI.ty = 0; planApplyView(); };
}

function planClampView() {
  const st = $('pl-stage'); if (!st) return;
  const w = st.clientWidth, h = st.clientHeight;
  planUI.k = Math.min(20, Math.max(1, planUI.k));
  planUI.tx = Math.min(0, Math.max(w * (1 - planUI.k), planUI.tx));
  planUI.ty = Math.min(0, Math.max(h * (1 - planUI.k), planUI.ty));
}

function planApplyView() {
  planClampView();
  const pan = $('pl-pan'); if (!pan) return;
  pan.style.transform = `translate(${planUI.tx}px, ${planUI.ty}px) scale(${planUI.k})`;
  // Markers and lines keep their size on screen: redraw at the new scale.
  if (!planUI.raf) planUI.raf = requestAnimationFrame(() => { planUI.raf = 0; drawPlanSvg(); });
}

function planZoomAt(clientX, clientY, factor) {
  const st = $('pl-stage'); if (!st) return;
  const r = st.getBoundingClientRect(), px = clientX - r.left, py = clientY - r.top, k0 = planUI.k;
  const k1 = Math.min(20, Math.max(1, k0 * factor));
  planUI.tx = px - (px - planUI.tx) * (k1 / k0);
  planUI.ty = py - (py - planUI.ty) * (k1 / k0);
  planUI.k = k1;
  planApplyView();
}

function planDown(e) {
  const st = $('pl-stage'); planUI.ptrs.set(e.pointerId, [e.clientX, e.clientY]);
  st.setPointerCapture?.(e.pointerId);
  if (planUI.ptrs.size === 2) { const [a, b] = [...planUI.ptrs.values()]; planUI.pinch = {d: Math.hypot(a[0] - b[0], a[1] - b[1]) || 1}; planUI.pan = null; planUI.drag = null; return; }
  const onCam = e.target.closest && e.target.closest('.pl-cam'), onHandle = e.target.classList && e.target.classList.contains('pl-handle');
  const toolOn = planUI.edit && planUI.tool, panBtn = e.button === 1 || e.button === 2 || planUI.space;
  if (!panBtn && planUI.edit && planUI.tool) return planToolDown(e);
  if (!panBtn && !planUI.edit && onCam) { planUI.cam = onCam.dataset.id; drawPlanSvg(); return; }
  if (!panBtn && planUI.edit && onHandle) { planUI.drag = {kind: 'rotate'}; return; }
  if (!panBtn && planUI.edit && onCam) { planUI.cam = onCam.dataset.id; planUI.drag = {kind: 'move'}; drawPlanSvg(); renderPlanSide(); return; }
  planUI.pan = {x: e.clientX, y: e.clientY, tx: planUI.tx, ty: planUI.ty};
  st.classList.add('panning');
}

function planMove(e) {
  if (planUI.ptrs.has(e.pointerId)) planUI.ptrs.set(e.pointerId, [e.clientX, e.clientY]);
  if (planUI.pinch && planUI.ptrs.size === 2) {
    const [a, b] = [...planUI.ptrs.values()], d = Math.hypot(a[0] - b[0], a[1] - b[1]) || 1;
    planZoomAt((a[0] + b[0]) / 2, (a[1] + b[1]) / 2, d / planUI.pinch.d); planUI.pinch.d = d; return;
  }
  if (planUI.pan) { planUI.tx = planUI.pan.tx + (e.clientX - planUI.pan.x); planUI.ty = planUI.pan.ty + (e.clientY - planUI.pan.y); planApplyView(); return; }
  const d = planUI.drag;
  if (d) {
    const c = planUI.plan.cameras.find(x => x.id === planUI.cam), at = planPt(e); if (!c || !at) return;
    if (d.kind === 'move') { c.x = at[0]; c.y = at[1]; }
    else { const [x, y] = [c.x * PLAN_W, c.y * planH()], [px, py] = [at[0] * PLAN_W, at[1] * planH()]; c.rotation_deg = Math.round(((Math.atan2(px - x, -(py - y)) * 180 / Math.PI) + 360) % 360); }
    drawPlanSvg(); return;
  }
  if (planUI.edit && planUI.tool === 'wall' && planUI.wallFrom) planWallPreview(e);
}

function planUp(e) {
  planUI.ptrs.delete(e.pointerId);
  if (planUI.ptrs.size < 2) planUI.pinch = null;
  $('pl-stage') && $('pl-stage').classList.remove('panning');
  planUI.pan = null;
  if (planUI.drag) { planUI.drag = null; planSave(); renderPlanSide(); }
}

// Client point -> plan fractions (0..1), through the zoom.
function planPt(e) {
  const svg = $('pl-svg'), m = svg.getScreenCTM(); if (!m) return null;
  const pt = svg.createSVGPoint(); pt.x = e.clientX; pt.y = e.clientY;
  const q = pt.matrixTransform(m.inverse());
  return [Math.min(1, Math.max(0, q.x / PLAN_W)), Math.min(1, Math.max(0, q.y / planH()))];
}

// ----- tools: scale, walls, erase -----
function planHint() {
  const h = $('pl-hint'); if (!h) return;
  const t = planUI.edit && planUI.tool;
  h.hidden = !t;
  h.textContent = t === 'scale' ? 'Click two points whose distance you know (a wall, a fence, a driveway).' :
    t === 'wall' ? (planUI.wallFrom ? 'Click to place the next corner. Double-click, right-click or Esc to finish this wall.' : 'Click where a wall starts. (Hold Shift to switch straight lines on or off. Drag with the right button or hold Space to move the map.)') :
    t === 'erase' ? 'Click a wall to remove it.' : '';
  const st = $('pl-stage'); if (st) st.dataset.tool = t || '';
}

function planToolDown(e) {
  const at = planPt(e); if (!at) return;
  const tool = planUI.tool, p = planUI.plan;
  if (tool === 'scale') {
    planUI.scalePts.push(at);
    drawPlanSvg();
    if (planUI.scalePts.length === 2) {
      const [a, b] = planUI.scalePts, px = Math.hypot((a[0] - b[0]) * p.image_w, (a[1] - b[1]) * p.image_h);
      const m = parseFloat(prompt('How many metres is it between the two points you clicked?', ''));
      planUI.scalePts = []; planUI.tool = null;
      if (m > 0) { p.px_per_m = px / m; planSave('Scale set'); }
      planHint(); renderPlanSide(); drawPlanSvg();
    }
    return;
  }
  if (tool === 'wall') {
    const to = planSnap(at, planUI.wallFrom, e.shiftKey);
    if (!planUI.wallFrom) { planUI.wallFrom = to; planHint(); drawPlanSvg(); return; }
    if (Math.hypot((to[0] - planUI.wallFrom[0]) * PLAN_W, (to[1] - planUI.wallFrom[1]) * planH()) < 3) return;   // a double-click's second press
    (p.walls = p.walls || []).push({x1: planUI.wallFrom[0], y1: planUI.wallFrom[1], x2: to[0], y2: to[1]});
    planUI.wallFrom = to; planSave(); drawPlanSvg(); renderPlanSide(); return;
  }
  if (tool === 'erase') {
    const u = 12 / planUI.k, [x, y] = [at[0] * PLAN_W, at[1] * planH()];
    let best = -1, bd = u;
    (p.walls || []).forEach((w, i) => { const d = planSegDist(x, y, w.x1 * PLAN_W, w.y1 * planH(), w.x2 * PLAN_W, w.y2 * planH()); if (d < bd) { bd = d; best = i; } });
    if (best >= 0) { p.walls.splice(best, 1); planSave(); drawPlanSvg(); renderPlanSide(); }
  }
}

function planSegDist(px, py, x1, y1, x2, y2) {
  const dx = x2 - x1, dy = y2 - y1, l2 = dx * dx + dy * dy;
  const t = l2 ? Math.max(0, Math.min(1, ((px - x1) * dx + (py - y1) * dy) / l2)) : 0;
  return Math.hypot(px - (x1 + t * dx), py - (y1 + t * dy));
}

// Snap a point to a nearby wall end, and (straight lines) to a horizontal or vertical run from the last point.
function planSnap(at, from, shift) {
  const walls = planUI.plan.walls || [], u = 10 / planUI.k;
  let best = null, bd = u;
  for (const w of walls) for (const [x, y] of [[w.x1, w.y1], [w.x2, w.y2]]) { const d = Math.hypot((x - at[0]) * PLAN_W, (y - at[1]) * planH()); if (d < bd) { bd = d; best = [x, y]; } }
  if (best) return best;
  if (from && (planUI.ortho !== !!shift)) {
    const dx = Math.abs(at[0] - from[0]) * PLAN_W, dy = Math.abs(at[1] - from[1]) * planH();
    return dx >= dy ? [at[0], from[1]] : [from[0], at[1]];
  }
  return at;
}

function planWallPreview(e) {
  const at = planPt(e), from = planUI.wallFrom, el = $('pl-preview'); if (!at || !from || !el) return;
  const to = planSnap(at, from, e.shiftKey);
  el.setAttribute('x2', to[0] * PLAN_W); el.setAttribute('y2', to[1] * planH());
}

function planWallEnd() { planUI.wallFrom = null; planHint(); drawPlanSvg(); }

document.addEventListener('keydown', (e) => {
  if (page !== 'plan' || !planUI.edit) return;
  if (e.key === 'Escape' && planUI.tool) { if (planUI.wallFrom) planWallEnd(); else { planUI.tool = null; planUI.scalePts = []; planHint(); renderPlanSide(); drawPlanSvg(); } }
  if (e.key === ' ' && !/INPUT|TEXTAREA|SELECT/.test(document.activeElement.tagName)) { planUI.space = true; if (planUI.tool) e.preventDefault(); }
  if ((e.ctrlKey || e.metaKey) && e.key === 'z' && planUI.plan.walls && planUI.plan.walls.length && planUI.tab === 'walls') { e.preventDefault(); planUI.plan.walls.pop(); planSave(); drawPlanSvg(); renderPlanSide(); }
});
document.addEventListener('keyup', (e) => { if (e.key === ' ') planUI.space = false; });

// ----- drawing the map -----
// A journey with no path on any calibrated camera is still listed (marked "not on the map").
function drawableJourneys(jr) {
  // Every journey is listed (the stats count them all); only those on calibrated cameras have a path to draw.
  return jr;
}
function journeyPolys(j) {
  // Pieces of a path on the map: the walks on calibrated cameras, and dotted hops between cameras.
  const p = planUI.plan, solid = [], dotted = [];
  let prev = null;
  for (const s of j.segments) {
    const cam = p.cameras.find(c => c.id === s.cam);
    const pts = s.path.length ? s.path : (cam ? [[cam.x, cam.y]] : []);
    if (!pts.length) continue;
    if (prev) dotted.push([prev, pts[0]]);
    if (s.path.length > 1) solid.push(s.path);
    prev = pts[pts.length - 1];
  }
  return {solid, dotted};
}

function drawPlanSvg() {
  const p = planUI.plan, svg = $('pl-svg'); if (!svg) return;
  const u = 1 / planUI.k, XY = (q) => [q[0] * PLAN_W, q[1] * planH()];
  const pl = (pts) => pts.map(q => XY(q).map(v => v.toFixed(1)).join(',')).join(' ');
  const walls = planWallsUnits();
  svg.style.setProperty('--u', u);
  let h = '';
  for (const l of p.links) { const a = p.cameras.find(c => c.id === l.a), b = p.cameras.find(c => c.id === l.b); if (a && b) h += `<line class="pl-link" x1="${a.x * PLAN_W}" y1="${a.y * planH()}" x2="${b.x * PLAN_W}" y2="${b.y * planH()}"/>`; }
  // What each camera looks at: two lines from it at the angle set, and the space between them,
  // fading out with distance (there is no defined distance, only a direction).
  let defs = '';
  p.cameras.forEach((c, i) => {
    const cx = c.x * PLAN_W, cy = c.y * planH(), R = Math.min(c.range_m * planUnitsPerM(), PLAN_W * 0.6), sel = planUI.cam === c.id;
    defs += `<radialGradient id="pl-g${i}" gradientUnits="userSpaceOnUse" cx="${cx.toFixed(1)}" cy="${cy.toFixed(1)}" r="${R.toFixed(1)}"><stop offset="0" class="pl-gs" stop-opacity="${sel ? .5 : .36}"/><stop offset="1" class="pl-gs" stop-opacity="0"/></radialGradient>`;
    h += `<path class="pl-cone" fill="url(#pl-g${i})" d="${coneD(c, walls)}"/>`;
    if (c.fov_deg < 359) for (const [k, sgn] of [[0, -1], [1, 1]]) {
      const th = (c.rotation_deg + sgn * c.fov_deg / 2) * Math.PI / 180, ex = cx + Math.sin(th) * R, ey = cy - Math.cos(th) * R;
      defs += `<linearGradient id="pl-l${i}-${k}" gradientUnits="userSpaceOnUse" x1="${cx.toFixed(1)}" y1="${cy.toFixed(1)}" x2="${ex.toFixed(1)}" y2="${ey.toFixed(1)}"><stop offset="0" class="pl-gs" stop-opacity="1"/><stop offset="1" class="pl-gs" stop-opacity="0"/></linearGradient>`;
      h += `<line class="pl-edge ${sel ? 'sel' : ''}" stroke="url(#pl-l${i}-${k})" x1="${cx.toFixed(1)}" y1="${cy.toFixed(1)}" x2="${ex.toFixed(1)}" y2="${ey.toFixed(1)}"/>`;
    }
  });
  h = `<defs>${defs}</defs>` + h;
  for (const w of walls) h += `<line class="pl-wall" x1="${w[0].toFixed(1)}" y1="${w[1].toFixed(1)}" x2="${w[2].toFixed(1)}" y2="${w[3].toFixed(1)}"/>`;
  const jrs = (planUI.jr && planUI.jr.journeys) || [];
  if (planUI.all) for (const j of jrs) if (j.id !== planUI.sel) { const {solid} = journeyPolys(j); for (const s of solid) h += `<polyline class="pl-path faint" points="${pl(s)}"/>`; }
  const sel = jrs.find(j => j.id === planUI.sel);
  if (sel) {
    const {solid, dotted} = journeyPolys(sel);
    for (const d of dotted) h += `<polyline class="pl-path hop" points="${pl(d)}"/>`;
    for (const s of solid) h += `<polyline class="pl-path" points="${pl(s)}"/>`;
    const first = solid[0] && solid[0][0], last = solid.length && solid[solid.length - 1][solid[solid.length - 1].length - 1];
    if (first) h += `<circle class="pl-start" r="${7 * u}" cx="${XY(first)[0]}" cy="${XY(first)[1]}"/>`;
    if (last) h += `<circle class="pl-end" r="${7 * u}" cx="${XY(last)[0]}" cy="${XY(last)[1]}"/>`;
    h += `<circle class="pl-dot" id="pl-play" r="${9 * u}" cx="-50" cy="-50"/>`;
  }
  if (planUI.edit && planUI.tool === 'wall') for (const w of walls) for (const [x, y] of [[w[0], w[1]], [w[2], w[3]]]) h += `<circle class="pl-wend" r="${3.5 * u}" cx="${x.toFixed(1)}" cy="${y.toFixed(1)}"/>`;
  for (const c of p.cameras) {
    // The icon is as big as the map makes it (it grows when you zoom in), times the plan's icon size and this camera's.
    const R0 = 13 * (p.icon_scale || 1) * (c.size || 1), [x, y] = XY([c.x, c.y]);
    // A small blue dot (half the size the old icon circle had); the larger clear circle is only there to click on.
    h += `<g class="pl-cam ${planUI.cam === c.id ? 'sel' : ''}" data-id="${esc(c.id)}"><circle class="pl-hit" r="${R0}" cx="${x}" cy="${y}"/><circle class="pl-dotcam" r="${R0 / 2}" cx="${x}" cy="${y}"/>
      <title>${esc(camName(c.id))}</title></g>`;  // (the name shows on hover only: written out it flooded the map)
    if (planUI.edit && planUI.cam === c.id) { const R = Math.min(c.range_m * planUnitsPerM(), PLAN_W * 0.6) * 0.8, a = c.rotation_deg * Math.PI / 180; h += `<circle class="pl-handle" r="${9 * u}" cx="${x + R * Math.sin(a)}" cy="${y - R * Math.cos(a)}"/>`; }
  }
  for (const q of planUI.scalePts) { const [x, y] = XY(q); h += `<circle class="pl-scale" r="${6 * u}" cx="${x}" cy="${y}"/>`; }
  if (planUI.scalePts.length === 2) { const [a, b] = planUI.scalePts.map(XY); h += `<line class="pl-scale-line" x1="${a[0]}" y1="${a[1]}" x2="${b[0]}" y2="${b[1]}"/>`; }
  if (planUI.wallFrom) { const [x, y] = XY(planUI.wallFrom); h += `<line class="pl-wall prev" id="pl-preview" x1="${x}" y1="${y}" x2="${x}" y2="${y}"/><circle class="pl-wend on" r="${5 * u}" cx="${x}" cy="${y}"/>`; }
  h += '<g id="pl-live"></g>';
  svg.innerHTML = h;
  drawPlanLive();
}

function drawPlanLive() {
  const g = $('pl-live'), p = planUI.plan; if (!g) return;
  const u = 1 / planUI.k;
  let h = '';
  for (const q of planUI.live) {
    const cam = p.cameras.find(c => c.id === q.cam);
    const at = q.plan || (cam ? [cam.x, cam.y] : null); if (!at) continue;
    h += `<circle class="pl-live ${q.plan ? '' : 'rough'}" r="${10 * u}" cx="${at[0] * PLAN_W}" cy="${at[1] * planH()}"><title>${esc(q.label)} · ${esc(camName(q.cam))}</title></circle>`;
  }
  g.innerHTML = h;
  const n = $('pl-now'); if (n) n.textContent = planUI.live.length ? `${planUI.live.length} ${planUI.live.length === 1 ? 'person' : 'people'} on camera now` : '';
}

async function planSave(msg) {
  const p = planUI.plan;
  try { await api('api/plan', {method: 'PUT', json: {px_per_m: p.px_per_m, icon_scale: p.icon_scale || 1, cameras: p.cameras, links: p.links, walls: p.walls || [], tuning: p.tuning}}); if (msg) toast(msg); }
  catch (e) { toast(e.message, true); await showPlan(); }
}

// ----- picture: from a file, or from the satellite map -----
async function planUploadBlob(blob) {
  const res = await fetch('api/plan/image', {method: 'POST', body: blob, headers: {'Content-Type': 'image/jpeg'}});
  if (!res.ok) throw new Error((await res.json().catch(() => ({}))).error || 'Upload failed');
}

async function planUpload(ev) {
  const f = ev.target.files[0]; if (!f) return;
  if (!(await planReplaceOk())) return;
  try {
    // Re-encoded as a JPEG at a sensible size: any format works, and hidden
    // data in the file (such as a location) is dropped.
    const bmp = await createImageBitmap(f), k = Math.min(1, 2400 / Math.max(bmp.width, bmp.height));
    const cv = document.createElement('canvas'); cv.width = Math.round(bmp.width * k); cv.height = Math.round(bmp.height * k);
    const cx = cv.getContext('2d'); cx.fillStyle = '#fff'; cx.fillRect(0, 0, cv.width, cv.height); cx.drawImage(bmp, 0, 0, cv.width, cv.height);
    await planUploadBlob(await new Promise(r => cv.toBlob(r, 'image/jpeg', 0.88)));
    toast('Picture added'); planUI.edit = true; planUI.tab = 'plan'; await showPlan();
  } catch (e) { toast(e.message || 'Could not read that picture', true); }
}

// A new picture of another shape clears the walls and calibrations (they belong to the old picture).
async function planReplaceOk() {
  const p = planUI.plan;
  if (!p || !p.has_image || !(p.walls.length || p.cameras.some(c => c.calib) || p.px_per_m > 0)) return true;
  return confirm('This replaces the current picture. If the new one is a different shape, the walls, the scale and the cameras’ calibrations are cleared (camera positions stay). Continue?');
}

// ----- the side panel -----
function renderPlanSide() {
  const side = $('pl-side'); if (!side) return;
  side.innerHTML = planUI.edit ? planEditPanel() : planViewPanel();
  planBindSide();
}

function planViewPanel() {
  const jr = planUI.jr, st = jr.stats, p = planUI.plan;
  const hist = st.by_hour, mx = Math.max(1, ...hist);
  const cams = st.cameras.map(c => `<tr><td>${esc(camName(c.cam))}</td><td>${c.walks}</td><td>${fmtDur(c.avg_seconds)}</td></tr>`).join('');
  const when = (t) => fmtDate(t, planUI.hours > 24 ? 'D MMM HH:mm' : 'HH:mm:ss');
  const list = jr.journeys.slice().reverse().map(j => `<button type="button" class="pl-j ${planUI.sel === j.id ? 'on' : ''}" data-id="${esc(j.id)}"><span><b>${esc(when(j.start))}</b> · ${fmtDur(j.seconds)}${journeyPolys(j).solid.length ? '' : ' · not on the map'}${j.metres ? ' · ' + j.metres.toFixed(0) + ' m' : ''}${j.speed_mps ? ' · ' + (j.speed_mps * 3.6).toFixed(1) + ' km/h' : ''}</span><span class="muted small">${j.cameras.map(camName).map(esc).join(' → ')}${j.segments.length > 1 ? ` · ${Math.round(j.confidence * 100)}% sure` : ''}</span></button>`).join('');
  const sel = jr.journeys.find(j => j.id === planUI.sel);
  const play = sel ? `<div class="pl-play"><button type="button" class="small" id="pl-playbtn">▶ Play</button><input type="range" id="pl-slider" min="0" max="${Math.round(sel.seconds * 10)}" value="0" style="flex:1"><span class="muted small" id="pl-clock">0 s</span></div>` : '';
  return `<div class="card"><h2>${planUI.hours >= 24 ? 'Activity' : 'Recent activity'}</h2>
      ${!jr.following && !st.people ? `<p class="muted" style="margin-top:0">Following people is off, so nothing is being recorded here. ${isAdmin() ? 'Turn it on under ✎ Edit plan → People.' : 'An administrator can turn it on.'}</p>` : ''}
      <div class="pl-stats"><div><b>${st.people}</b><span class="muted small">${st.people === 1 ? 'person' : 'people'}</span></div><div><b>${st.people ? fmtDur(st.avg_seconds) : '–'}</b><span class="muted small">average visit</span></div><div><b>${st.avg_speed_mps ? (st.avg_speed_mps * 3.6).toFixed(1) : '–'}</b><span class="muted small">km/h walking</span></div></div>
      <div class="pl-hist" title="Journeys started in each hour of the day">${hist.map((n, h) => `<i style="height:${Math.round(4 + 36 * n / mx)}px" title="${h}:00 · ${n}"></i>`).join('')}</div>
      ${cams ? `<table class="pl-tab"><thead><tr><th>Camera</th><th>Walks</th><th>Avg time</th></tr></thead><tbody>${cams}</tbody></table>` : ''}</div>
    <div class="card"><h2>Journeys${tip('One line per person followed. Click one to draw it on the map and play it back. Where two cameras were joined, the percentage says how sure GAZE is that it was the same person; a dotted line means a hop between cameras. Paths need calibrated cameras and a scale; without them you still get which cameras, but no path or speed.')}</h2>
      ${list ? `<div class="pl-list">${list}</div>` : `<p class="muted" style="margin:0">No journeys in this period.</p>`}${play}</div>
    ${p.cameras.some(c => !c.calib) ? `<div class="hint">Cameras marked “·” aren’t calibrated, so people on them are shown at the camera, without a path.</div>` : ''}`;
}

const PLAN_TABS = [['plan', 'Plan'], ['cams', 'Cameras'], ['walls', 'Walls'], ['people', 'People']];

function planEditPanel() {
  const p = planUI.plan;
  const tabs = `<div class="pl-tabs" role="tablist">${PLAN_TABS.map(([k, t]) => `<button type="button" role="tab" class="${planUI.tab === k ? 'on' : ''}" data-tab="${k}">${t}${k === 'walls' && p.walls.length ? ` <span class="muted small">${p.walls.length}</span>` : ''}</button>`).join('')}</div>`;
  return tabs + `<div class="pl-tabbody">${({plan: planTabPlan, cams: planTabCams, walls: planTabWalls, people: planTabPeople})[planUI.tab]()}</div>`;
}

function planTabPlan() {
  const p = planUI.plan;
  return `<div class="card"><h2>Picture</h2>
      <div class="actions" style="margin:0 0 8px"><button type="button" class="small primary" id="pl-sat">🛰 Satellite map…</button><label class="btn small" style="cursor:pointer">From a file…<input type="file" id="pl-file" accept="image/*" hidden></label><button type="button" class="small danger" id="pl-rmimg">Remove</button></div>
      <p class="muted small" style="margin:0">${p.image_w} × ${p.image_h} px. A map picture sets the scale for you; with a file, set it yourself.</p></div>
    <div class="card"><h2>Scale${tip('The plan needs to know how big it is to measure distances and speeds. A satellite-map picture sets this by itself. Otherwise click two points whose real distance you know.')}</h2>
      <div class="row"><button type="button" class="small ${planUI.tool === 'scale' ? 'primary' : ''}" id="pl-scale">${planUI.tool === 'scale' ? 'Click two points…' : 'Set the scale'}</button><span class="muted small">${p.px_per_m > 0 ? `the plan is ${(p.image_w / p.px_per_m).toFixed(0)} m wide` : 'not set — needed for distances and speeds'}</span></div></div>
    <div class="card"><h2>Moving around</h2><p class="muted small" style="margin:0">Mouse wheel zooms, dragging moves the map. With a tool active, drag with the right button or hold Space to move.</p></div>`;
}

function planTabCams() {
  const p = planUI.plan, cams = (status && status.cameras) || [];
  const on = new Set(p.cameras.map(c => c.id));
  const c = p.cameras.find(x => x.id === planUI.cam);
  const camBox = c ? `<div class="card"><h2>${esc(camName(c.id))}</h2><div class="pl-fields">
      <label for="pc-rot">Facing${tip('Which way the camera looks, in degrees clockwise from the top of the plan. You can also drag the round handle on the map.')}</label><div class="row"><input type="range" id="pc-rot" min="0" max="359" value="${Math.round(c.rotation_deg)}" style="flex:1"><span class="muted small" id="pc-rot-v">${Math.round(c.rotation_deg)}°</span></div>
      <label for="pc-fov">View width</label><div class="row"><input type="range" id="pc-fov" min="10" max="360" value="${Math.round(c.fov_deg)}" style="flex:1"><span class="muted small" id="pc-fov-v">${Math.round(c.fov_deg)}°</span></div>
      <label for="pc-rng">Range</label><div class="row"><input type="range" id="pc-rng" min="2" max="100" value="${Math.round(c.range_m)}" style="flex:1"><span class="muted small" id="pc-rng-v">${Math.round(c.range_m)} m</span></div>
      <label for="pc-sz">Icon size${tip('How big this camera’s icon is on the map, on top of the size set for all cameras above.')}</label><div class="row"><input type="range" id="pc-sz" min="30" max="400" value="${Math.round((c.size || 1) * 100)}" style="flex:1"><span class="muted small" id="pc-sz-v">${Math.round((c.size || 1) * 100)}%</span></div></div>
      <details class="pl-det"><summary>Neighbours${tip('Cameras whose views meet this one: someone leaving one may appear on the other. When any neighbours are drawn, walks are only joined between neighbours (unless you allow all pairs under People). Give the usual walking time if you know it.')}</summary>
      ${p.cameras.filter(o => o.id !== c.id).map(o => { const l = p.links.find(x => (x.a === c.id && x.b === o.id) || (x.a === o.id && x.b === c.id)); return `<div class="row"><label class="check" style="min-width:130px"><input type="checkbox" class="pc-nb" data-id="${esc(o.id)}" ${l ? 'checked' : ''}> ${esc(camName(o.id))}</label><input type="number" class="pc-tt small" data-id="${esc(o.id)}" min="0" max="3600" step="1" placeholder="walk time (s)" value="${l && l.travel_seconds != null ? l.travel_seconds : ''}" style="width:120px" ${l ? '' : 'disabled'}></div>`; }).join('') || '<span class="muted small">Place another camera to link it.</span>'}</details>
      <div class="actions"><button type="button" class="primary small" id="pc-cal" ${p.px_per_m > 0 ? '' : 'disabled title="Set the scale first"'}>${c.calib ? '✓ Calibrated — redo' : 'Calibrate…'}</button>${c.calib ? '<button type="button" class="small" id="pc-uncal">Clear</button>' : ''}<button type="button" class="small danger" id="pc-del">Remove from plan</button></div></div>` : '';
  return `<div class="card"><h2>Cameras</h2>
    <div class="pl-fields" style="margin-bottom:8px"><label for="pl-isz">Icon size${tip('How big the camera icons are drawn on the map, in proportion to the map: they grow when you zoom in. Each camera can also be made bigger or smaller below.')}</label><div class="row"><input type="range" id="pl-isz" min="30" max="400" value="${Math.round((p.icon_scale || 1) * 100)}" style="flex:1"><span class="muted small" id="pl-isz-v">${Math.round((p.icon_scale || 1) * 100)}%</span></div></div>
    <div class="pl-cams">${cams.map(k => `<div class="row"><span style="flex:1">${esc(k.name)}</span>${on.has(k.id) ? `<button type="button" class="small ${planUI.cam === k.id ? 'primary' : ''}" data-sel="${esc(k.id)}">Select</button>` : `<button type="button" class="small" data-add="${esc(k.id)}">＋ Place</button>`}</div>`).join('')}</div></div>${camBox}`;
}

function planTabWalls() {
  const p = planUI.plan;
  return `<div class="card"><h2>Walls${tip('A camera cannot see through a wall. Draw the walls of your home (and fences) and each camera’s drawn view stops at them. A gap between two walls is a door or opening: the view passes through it. A camera mounted on a wall is not blocked by that wall.')}</h2>
      <div class="actions" style="margin:0 0 8px"><button type="button" class="small ${planUI.tool === 'wall' ? 'primary' : ''}" id="wl-draw">✏ Draw walls</button><button type="button" class="small ${planUI.tool === 'erase' ? 'primary' : ''}" id="wl-erase">⌫ Erase</button><button type="button" class="small" id="wl-undo" ${p.walls.length ? '' : 'disabled'}>↶ Undo</button><button type="button" class="small danger" id="wl-clear" ${p.walls.length ? '' : 'disabled'}>Clear all</button></div>
      <label class="check small"><input type="checkbox" id="wl-ortho" ${planUI.ortho ? 'checked' : ''}> Straight lines (hold Shift to switch)</label>
      <p class="muted small" style="margin:8px 0 0">${p.walls.length} wall${p.walls.length === 1 ? '' : 's'}. Click to start, click each corner, then double-click, right-click or press Esc to finish. Corners snap to each other.</p></div>`;
}

function planTabPeople() {
  const p = planUI.plan, t = p.tuning;
  const groups = [...new Set(TUNING_FIELDS.map(f => f[0]))];
  return `<div class="card"><h2>Following people${tip('Off until you switch it on. While on, GAZE keeps where each person walked (positions and times, never pictures) for the number of days set, and can draw their paths here. It uses the AI’s person detections, so object recognition must be on.')}</h2>
      <label class="check"><input type="checkbox" id="tu-on" ${t.enabled ? 'checked' : ''}> Follow people</label>
      <div class="pl-fields" style="margin-top:8px"><label for="tu-labels">Follow${tip('What to follow, by the AI’s names: person, dog, cat, vehicle …')}</label><input type="text" id="tu-labels" value="${esc(t.labels.join(', '))}"></div></div>
    ${groups.map((g, i) => `<details class="pl-det card" ${i === 0 ? 'open' : ''}><summary>${esc(g)}</summary><div class="pl-fields">${TUNING_FIELDS.filter(f => f[0] === g).map(([, k, name, lo, hi, step, text]) => `<label for="tu-${k}">${name}${tip(text)}</label><input type="number" id="tu-${k}" min="${lo}" max="${hi}" step="${step}" value="${Math.round(t[k] * 1000) / 1000}">`).join('')}
      ${g === 'Joining cameras' ? `<label class="check" style="grid-column:1/-1"><input type="checkbox" id="tu-all" ${t.link_all_pairs ? 'checked' : ''}> Join walks between any two cameras${tip('Normally, when neighbours are drawn, walks are only joined between neighbouring cameras. Tick this to allow any pair (the distance and speed limits still apply).')}</label>` : ''}</div></details>`).join('')}
    <div class="actions"><button type="button" class="primary" id="tu-save">Save settings</button><button type="button" id="tu-reset">Defaults</button><button type="button" class="danger" id="tu-wipe" style="margin-left:auto">Delete all walks</button></div>`;
}

function planBindSide() {
  const side = $('pl-side'), p = planUI.plan;
  side.querySelectorAll('.pl-j').forEach(b => b.onclick = () => { planUI.sel = planUI.sel === b.dataset.id ? null : b.dataset.id; drawPlanSvg(); renderPlanSide(); });
  const play = $('pl-slider');
  if (play) {
    const j = planUI.jr.journeys.find(x => x.id === planUI.sel);
    const place = () => { const t = j.start + (+play.value / 10) * 1000, at = planAt(j, t), dot = $('pl-play'); $('pl-clock').textContent = Math.round(+play.value / 10) + ' s'; if (dot && at) { dot.setAttribute('cx', at[0] * PLAN_W); dot.setAttribute('cy', at[1] * planH()); } };
    play.oninput = place; place();
    $('pl-playbtn').onclick = () => { if (planUI.playing) { clearInterval(planUI.playing); planUI.playing = null; $('pl-playbtn').textContent = '▶ Play'; return; } $('pl-playbtn').textContent = '❚❚ Pause'; if (+play.value >= +play.max) play.value = 0; planUI.playing = setInterval(() => { play.value = Math.min(+play.max, +play.value + 5); place(); if (+play.value >= +play.max) { clearInterval(planUI.playing); planUI.playing = null; const b = $('pl-playbtn'); if (b) b.textContent = '▶ Play'; } }, 100); };
  }
  if (!planUI.edit) return;
  side.querySelectorAll('.pl-tabs [data-tab]').forEach(b => b.onclick = () => { planUI.tab = b.dataset.tab; planUI.tool = null; planUI.wallFrom = null; planUI.scalePts = []; planHint(); renderPlanSide(); drawPlanSvg(); });
  const tool = (id, name) => { const b = $(id); if (b) b.onclick = () => { planUI.tool = planUI.tool === name ? null : name; planUI.wallFrom = null; planUI.scalePts = []; planHint(); renderPlanSide(); drawPlanSvg(); }; };
  tool('pl-scale', 'scale'); tool('wl-draw', 'wall'); tool('wl-erase', 'erase');
  const f = $('pl-file'); if (f) f.onchange = planUpload;
  const sat = $('pl-sat'); if (sat) sat.onclick = planMapPicker;
  const rm = $('pl-rmimg'); if (rm) rm.onclick = async () => { if (!confirm('Remove the plan picture? The walls, the scale and calibrations go with it.')) return; try { await api('api/plan/image', {method: 'DELETE'}); await showPlan(); } catch (e) { toast(e.message, true); } };
  const undo = $('wl-undo'); if (undo) undo.onclick = () => { p.walls.pop(); planSave(); drawPlanSvg(); renderPlanSide(); };
  const clr = $('wl-clear'); if (clr) clr.onclick = () => { if (!confirm(`Remove all ${p.walls.length} walls?`)) return; p.walls = []; planSave(); drawPlanSvg(); renderPlanSide(); };
  const ortho = $('wl-ortho'); if (ortho) ortho.onchange = () => { planUI.ortho = ortho.checked; };
  side.querySelectorAll('[data-add]').forEach(b => b.onclick = async () => { const id = b.dataset.add; p.cameras.push({id, x: 0.5, y: 0.5, rotation_deg: 0, fov_deg: 90, range_m: 15, size: 1}); planUI.cam = id; await planSave(); renderPlanSide(); drawPlanSvg(); });
  side.querySelectorAll('[data-sel]').forEach(b => b.onclick = () => { planUI.cam = b.dataset.sel; renderPlanSide(); drawPlanSvg(); });
  const c = p.cameras.find(x => x.id === planUI.cam);
  const isz = $('pl-isz'); if (isz) { isz.oninput = () => { p.icon_scale = isz.value / 100; $('pl-isz-v').textContent = isz.value + '%'; drawPlanSvg(); }; isz.onchange = () => planSave(); }
  const csz = $('pc-sz'); if (csz && c) { csz.oninput = () => { c.size = csz.value / 100; $('pc-sz-v').textContent = csz.value + '%'; drawPlanSvg(); }; csz.onchange = () => planSave(); }
  if (c && planUI.tab === 'cams') {
    for (const [id, key, unit] of [['pc-rot', 'rotation_deg', '°'], ['pc-fov', 'fov_deg', '°'], ['pc-rng', 'range_m', ' m']]) { const el = $(id); el.oninput = () => { c[key] = +el.value; $(id + '-v').textContent = el.value + unit; drawPlanSvg(); }; el.onchange = () => planSave(); }
    const syncLinks = () => { p.links = p.links.filter(l => l.a !== c.id && l.b !== c.id); side.querySelectorAll('.pc-nb').forEach(n => { if (!n.checked) return; const tt = side.querySelector(`.pc-tt[data-id="${CSS.escape(n.dataset.id)}"]`).value; p.links.push({a: c.id, b: n.dataset.id, travel_seconds: tt === '' ? null : +tt}); }); };
    side.querySelectorAll('.pc-nb').forEach(n => n.onchange = () => { side.querySelector(`.pc-tt[data-id="${CSS.escape(n.dataset.id)}"]`).disabled = !n.checked; syncLinks(); drawPlanSvg(); planSave(); });
    side.querySelectorAll('.pc-tt').forEach(n => n.onchange = () => { syncLinks(); planSave(); });
    $('pc-cal').onclick = () => planCalibrate(c);
    const un = $('pc-uncal'); if (un) un.onclick = async () => { delete c.calib; await planSave('Calibration cleared'); renderPlanSide(); drawPlanSvg(); };
    $('pc-del').onclick = async () => { p.cameras = p.cameras.filter(x => x.id !== c.id); p.links = p.links.filter(l => l.a !== c.id && l.b !== c.id); planUI.cam = null; await planSave(); renderPlanSide(); drawPlanSvg(); };
  }
  if (planUI.tab === 'people') {
    const gather = () => {
      const t = {...p.tuning, enabled: chk('tu-on'), link_all_pairs: chk('tu-all'), labels: val('tu-labels').split(',').map(x => x.trim()).filter(Boolean)};
      for (const [, k] of TUNING_FIELDS) t[k] = +val('tu-' + k);
      return t;
    };
    $('tu-save').onclick = async () => { p.tuning = gather(); await planSave('Settings saved'); await showPlan(); };
    $('tu-reset').onclick = async () => { if (!confirm('Put every following setting back to its default? (Follow people stays as it is.)')) return; const on = p.tuning.enabled; p.tuning = {enabled: on, labels: ['person'], min_score: 0.5, match_radius: 0.2, track_gap_seconds: 4, min_track_seconds: 1, smoothing: 0.4, max_gap_seconds: 30, overlap_seconds: 3, max_speed_mps: 3, slack_m: 3, min_link_score: 0.5, time_weight: 1, distance_weight: 1, colour_weight: 0.5, link_all_pairs: false, keep_days: 14}; await planSave('Defaults restored'); renderPlanSide(); };
    $('tu-wipe').onclick = async () => { if (!confirm('Delete every stored walk? The plan and settings stay.')) return; try { const r = await api('api/plan/tracks', {method: 'DELETE'}); toast(`Deleted (${r.deleted_days} day file${r.deleted_days === 1 ? '' : 's'})`); await showPlan(); } catch (e) { toast(e.message, true); } };
  }
}

// Where a journey is at time t (ms), for the playback dot.
function planAt(j, t) {
  const p = planUI.plan; let prevEnd = null;
  for (const s of j.segments) {
    const cam = p.cameras.find(c => c.id === s.cam), home = cam ? [cam.x, cam.y] : null;
    if (t < s.start) return prevEnd && home ? [prevEnd[0] + (home[0] - prevEnd[0]) * Math.min(1, (t - prevEnd.t) / Math.max(1, s.start - prevEnd.t)), prevEnd[1] + (home[1] - prevEnd[1]) * Math.min(1, (t - prevEnd.t) / Math.max(1, s.start - prevEnd.t))] : (s.path[0] || home);
    if (t <= s.end) {
      if (!s.path.length) return home;
      let i = s.times.findIndex(x => x >= t); if (i <= 0) return s.path[Math.max(0, i)] || s.path[0];
      const f = (t - s.times[i - 1]) / Math.max(1, s.times[i] - s.times[i - 1]);
      return [s.path[i - 1][0] + (s.path[i][0] - s.path[i - 1][0]) * f, s.path[i - 1][1] + (s.path[i][1] - s.path[i - 1][1]) * f];
    }
    const last = s.path.length ? s.path[s.path.length - 1] : home;
    prevEnd = last ? Object.assign([last[0], last[1]], {t: s.end}) : null;
  }
  return prevEnd;
}

// ----- calibrating a camera: four spots on the ground, on its picture and on the map -----
function planCalibrate(c) {
  const p = planUI.plan, pic = [], map = [];
  const dlg = document.createElement('div'); dlg.className = 'pl-modal';
  dlg.innerHTML = `<div class="pl-modal-box"><h2 style="margin-top:0">Calibrate ${esc(camName(c.id))}</h2>
    <p class="muted" id="cal-step"></p>
    <div class="cal-panes"><div><div class="muted small">Camera picture</div><div class="cal-pane" id="cal-pic"><img id="cal-pic-img" src="snapshot/${encodeURIComponent(c.id)}?t=${Date.now()}" alt=""><div class="cal-none muted" id="cal-pic-none" hidden>No picture from this camera right now. Check it is online, then try again.</div><svg viewBox="0 0 1 1" preserveAspectRatio="none" id="cal-pic-svg"></svg></div></div>
      <div><div class="muted small">Plan</div><div class="cal-pane" id="cal-map"><img src="api/plan/image" alt=""><svg viewBox="0 0 1 1" preserveAspectRatio="none" id="cal-map-svg"></svg></div></div></div>
    <p class="hint">Choose four spots on the <b>ground</b> (not up in the air): corners of a paving stone, a path edge, a fence post at its base. Spread them out, not all in a line. Click each one on the camera picture, then the same spot on the plan.</p>
    <div class="actions"><button type="button" class="primary" id="cal-save" disabled>Save calibration</button><button type="button" id="cal-reset">Start again</button><button type="button" id="cal-cancel" style="margin-left:auto">Cancel</button></div></div>`;
  document.body.appendChild(dlg);
  const draw = () => {
    const dots = (pts, svg) => { $(svg).innerHTML = pts.map((q, i) => `<circle cx="${q[0]}" cy="${q[1]}" r="0.018" class="cal-dot"/><text x="${q[0] + 0.025}" y="${q[1] - 0.02}" class="cal-num" font-size="0.05">${i + 1}</text>`).join(''); };
    dots(pic, 'cal-pic-svg'); dots(map, 'cal-map-svg');
    const done = map.length === 4;
    $('cal-step').textContent = done ? 'All four spots are set. Check the numbers match, then save.' : `Spot ${Math.min(4, (pic.length === map.length ? pic.length : map.length) + 1)} of 4: click it on the ${pic.length === map.length ? 'camera picture' : 'plan'}.`;
    $('cal-save').disabled = !done;
  };
  const click = (which) => (e) => {
    const r = e.currentTarget.getBoundingClientRect(), q = [(e.clientX - r.left) / r.width, (e.clientY - r.top) / r.height];
    if (which === 'pic' && pic.length === map.length && pic.length < 4) pic.push(q);
    else if (which === 'map' && map.length < pic.length) map.push(q);
    draw();
  };
  $('cal-pic-img').onerror = () => { $('cal-pic-img').hidden = true; $('cal-pic-none').hidden = false; };
  $('cal-pic').onclick = click('pic'); $('cal-map').onclick = click('map');
  $('cal-reset').onclick = () => { pic.length = map.length = 0; draw(); };
  $('cal-cancel').onclick = () => dlg.remove();
  $('cal-save').onclick = async () => { c.calib = {picture: pic, plan: map}; dlg.remove(); await planSave('Calibration saved'); renderPlanSide(); drawPlanSvg(); };
  draw();
}

// ======================================================================
// Picking the plan's picture from a map (satellite view)
// ======================================================================
// A small map of our own (no library): tiles are loaded by *your browser*
// directly from the imagery provider you choose, under that provider's
// terms; GAZE's server never fetches imagery. Pan, zoom (mouse wheel) and
// rotate until your property is lined up, then "Use this view" takes the
// snapshot, adds the provider's credit, and sets the plan's scale from the
// map's zoom.
const MAP_SOURCES = {
  esri: {name: 'Satellite — Esri World Imagery', url: 'https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}', max: 19, credit: 'Imagery © Esri, Maxar, Earthstar Geographics and the GIS User Community'},
  osm: {name: 'Street map — OpenStreetMap', url: 'https://tile.openstreetmap.org/{z}/{x}/{y}.png', max: 19, credit: '© OpenStreetMap contributors'},
  custom: {name: 'My own tile server…', url: '', max: 20, credit: 'Imagery: your source'},
};
const mapTiles = new Map();
const mapProject = (lat, lng, z) => { const s = 256 * 2 ** z, sin = Math.sin(lat * Math.PI / 180); return [(lng + 180) / 360 * s, (0.5 - Math.log((1 + sin) / (1 - sin)) / (4 * Math.PI)) * s]; };
const mapUnproject = (x, y, z) => { const s = 256 * 2 ** z, n = Math.PI - 2 * Math.PI * y / s; return [180 / Math.PI * Math.atan(0.5 * (Math.exp(n) - Math.exp(-n))), x / s * 360 - 180]; };
// Metres on the ground that one pixel of the map covers at this zoom and latitude.
const mapMetresPerPx = (lat, z) => 156543.03392804097 * Math.cos(lat * Math.PI / 180) / 2 ** z;

function mapTile(src, z, x, y, onDone) {
  const key = src.url + '|' + z + '/' + x + '/' + y;
  let t = mapTiles.get(key);
  if (t) return t;
  t = {img: new Image(), ok: false, bad: false};
  t.img.crossOrigin = 'anonymous';
  if (!/^https?:\/\//i.test(src.url)) { t.bad = true; mapTiles.set(key, t); return t; }
  t.img.onload = () => { t.ok = true; onDone && onDone(); };
  t.img.onerror = () => { t.bad = true; onDone && onDone(); };
  t.img.src = src.url.replace('{z}', z).replace('{x}', x).replace('{y}', y);
  mapTiles.set(key, t);
  if (mapTiles.size > 700) { let n = 0; for (const k of mapTiles.keys()) { mapTiles.delete(k); if (++n > 250) break; } }
  return t;
}

// Draw the map into a canvas of W×H pixels. `f` = canvas pixels per CSS pixel
// (1 on screen, more for the snapshot). Returns how many tiles are still loading.
function mapRender(ctx, W, H, f, st, src, onDone) {
  const zt = Math.max(0, Math.min(src.max, Math.round(st.z + Math.log2(f))));
  const k = f * 2 ** (st.z - zt);                       // canvas pixels per tile pixel
  const [cx, cy] = mapProject(st.lat, st.lng, zt), rot = st.rot * Math.PI / 180, cos = Math.cos(rot), sin = Math.sin(rot);
  ctx.save();
  ctx.fillStyle = '#1b1f27'; ctx.fillRect(0, 0, W, H);
  ctx.translate(W / 2, H / 2); ctx.rotate(rot); ctx.scale(k, k); ctx.translate(-cx, -cy);
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (const [sx, sy] of [[-W / 2, -H / 2], [W / 2, -H / 2], [W / 2, H / 2], [-W / 2, H / 2]]) {
    const ux = cx + (sx * cos + sy * sin) / k, uy = cy + (-sx * sin + sy * cos) / k;
    x0 = Math.min(x0, ux); x1 = Math.max(x1, ux); y0 = Math.min(y0, uy); y1 = Math.max(y1, uy);
  }
  const n = 2 ** zt; let missing = 0;
  for (let ty = Math.floor(y0 / 256); ty <= Math.floor(y1 / 256); ty++) {
    if (ty < 0 || ty >= n) continue;
    for (let tx = Math.floor(x0 / 256); tx <= Math.floor(x1 / 256); tx++) {
      const t = mapTile(src, zt, ((tx % n) + n) % n, ty, onDone);
      if (t.ok) ctx.drawImage(t.img, tx * 256, ty * 256, 256.7, 256.7); else if (!t.bad) missing++;
    }
  }
  ctx.restore();
  return missing;
}

function planMapPicker() {
  const saved = store.get('plan-map', null) || {};
  const ms = {lat: saved.lat ?? -41.2865, lng: saved.lng ?? 174.7762, z: saved.z ?? 17, rot: saved.rot ?? 0};
  let srcKey = MAP_SOURCES[saved.src] ? saved.src : 'esri';
  const custom = {url: saved.customUrl || '', credit: saved.customCredit || MAP_SOURCES.custom.credit};
  const source = () => srcKey === 'custom' ? {...MAP_SOURCES.custom, url: custom.url, credit: custom.credit} : MAP_SOURCES[srcKey];
  const dlg = document.createElement('div'); dlg.className = 'pl-modal';
  dlg.innerHTML = `<div class="pl-modal-box map-box"><h2 style="margin-top:0">Pick your property on a map</h2>
    <div class="map-bar"><input type="search" id="mp-q" placeholder="Search an address or place, or type latitude, longitude" style="flex:1;min-width:200px"><button type="button" class="small" id="mp-go">Search</button><button type="button" class="small" id="mp-here" title="Use this device’s location">◎ My location</button></div>
    <div id="mp-results" class="map-results" hidden></div>
    <div class="map-bar"><select id="mp-src" class="small">${Object.entries(MAP_SOURCES).map(([k, s]) => `<option value="${k}" ${k === srcKey ? 'selected' : ''}>${esc(s.name)}</option>`).join('')}</select>
      <span id="mp-custom" ${srcKey === 'custom' ? '' : 'hidden'} class="row" style="flex:1"><input type="text" id="mp-url" placeholder="https://…/{z}/{x}/{y}.png" value="${esc(custom.url)}" style="flex:2"><input type="text" id="mp-credit" placeholder="Credit line" value="${esc(custom.credit)}" style="flex:1"></span></div>
    <div class="map-view" id="mp-view"><canvas id="mp-cv"></canvas><div class="map-tools"><button type="button" id="mp-zin" title="Zoom in (mouse wheel)">＋</button><button type="button" id="mp-zout" title="Zoom out">−</button><button type="button" id="mp-rl" title="Rotate left">⟲</button><button type="button" id="mp-rr" title="Rotate right">⟳</button><button type="button" id="mp-n" title="North up">N</button></div><div class="map-note" id="mp-note"></div><div class="map-grid" aria-hidden="true"></div></div>
    <div class="map-bar"><label class="muted small">Rotate <input type="range" id="mp-rot" min="0" max="359" value="${Math.round(ms.rot)}" style="width:160px"></label><span class="muted small" id="mp-info"></span></div>
    <p class="hint">Drag to move, mouse wheel to zoom, and rotate until the walls of your home line up with the edges (the grid helps). Zoom in until your property fills the view. Map pictures are loaded by your browser straight from the provider under <b>their</b> terms (the snapshot carries their credit); use it for your own property and check the terms before sharing. Searching sends what you type to OpenStreetMap’s search service.</p>
    <div class="actions"><button type="button" class="primary" id="mp-use">Use this view as the plan</button><button type="button" id="mp-cancel" style="margin-left:auto">Cancel</button></div></div>`;
  document.body.appendChild(dlg);
  const cv = $('mp-cv'), view = $('mp-view');
  let W = 0, H = 0, dpr = 1, drawing = 0;
  const size = () => { W = Math.round(view.clientWidth); H = Math.round(view.clientHeight); dpr = Math.min(2, window.devicePixelRatio || 1); cv.width = W * dpr; cv.height = H * dpr; cv.style.width = W + 'px'; cv.style.height = H + 'px'; };
  const persist = () => store.set('plan-map', {...ms, src: srcKey, customUrl: custom.url, customCredit: custom.credit});
  const redraw = () => {
    if (drawing) return; drawing = requestAnimationFrame(() => {
      drawing = 0; if (!dlg.isConnected) return;
      const src = source(), left = src.url ? mapRender(cv.getContext('2d'), cv.width, cv.height, dpr, ms, src, redraw) : 0;
      $('mp-note').textContent = !src.url ? 'Enter your tile address above.' : left ? 'Loading map…' : '';
      const mw = W * mapMetresPerPx(ms.lat, ms.z);
      $('mp-info').textContent = `${ms.lat.toFixed(5)}, ${ms.lng.toFixed(5)} · view is ${mw >= 1000 ? (mw / 1000).toFixed(2) + ' km' : Math.round(mw) + ' m'} wide`;
    });
  };
  const clampZ = (z) => Math.max(2, Math.min(source().max + 1, z));
  const toWorld = (dx, dy) => { const r = ms.rot * Math.PI / 180; return [dx * Math.cos(r) + dy * Math.sin(r), -dx * Math.sin(r) + dy * Math.cos(r)]; };
  const zoomAt = (ox, oy, dz) => {
    const z2 = clampZ(ms.z + dz); if (z2 === ms.z) return;
    const [cx, cy] = mapProject(ms.lat, ms.lng, ms.z), [wx, wy] = toWorld(ox, oy), s = 2 ** (z2 - ms.z);
    [ms.lat, ms.lng] = mapUnproject((cx + wx) * s - wx, (cy + wy) * s - wy, z2); ms.z = z2; redraw(); persist();
  };
  cv.onwheel = (e) => { e.preventDefault(); const r = cv.getBoundingClientRect(); zoomAt(e.clientX - r.left - W / 2, e.clientY - r.top - H / 2, -e.deltaY * 0.0022); };
  let drag = null;
  cv.onpointerdown = (e) => { cv.setPointerCapture(e.pointerId); drag = {x: e.clientX, y: e.clientY}; cv.classList.add('panning'); };
  cv.onpointermove = (e) => { if (!drag) return; const [wx, wy] = toWorld(e.clientX - drag.x, e.clientY - drag.y), [cx, cy] = mapProject(ms.lat, ms.lng, ms.z); [ms.lat, ms.lng] = mapUnproject(cx - wx, cy - wy, ms.z); drag = {x: e.clientX, y: e.clientY}; redraw(); };
  cv.onpointerup = cv.onpointercancel = () => { drag = null; cv.classList.remove('panning'); persist(); };
  const rot = (d) => { ms.rot = ((ms.rot + d) % 360 + 360) % 360; $('mp-rot').value = Math.round(ms.rot); redraw(); persist(); };
  $('mp-zin').onclick = () => zoomAt(0, 0, 1); $('mp-zout').onclick = () => zoomAt(0, 0, -1);
  $('mp-rl').onclick = () => rot(-15); $('mp-rr').onclick = () => rot(15); $('mp-n').onclick = () => { ms.rot = 0; $('mp-rot').value = 0; redraw(); persist(); };
  $('mp-rot').oninput = () => { ms.rot = +$('mp-rot').value; redraw(); };
  $('mp-rot').onchange = persist;
  $('mp-src').onchange = () => { srcKey = val('mp-src'); $('mp-custom').hidden = srcKey !== 'custom'; ms.z = clampZ(ms.z); redraw(); persist(); };
  $('mp-url').oninput = () => { custom.url = val('mp-url').trim(); redraw(); persist(); };
  $('mp-credit').oninput = () => { custom.credit = val('mp-credit'); persist(); };
  const jump = (lat, lng, z) => { ms.lat = lat; ms.lng = lng; ms.z = clampZ(z || 18); $('mp-results').hidden = true; redraw(); persist(); };
  const search = async () => {
    const q = val('mp-q').trim(); if (!q) return;
    const m = q.match(/^\s*(-?\d+(?:\.\d+)?)\s*[,;\s]\s*(-?\d+(?:\.\d+)?)\s*$/);
    if (m && Math.abs(+m[1]) <= 85 && Math.abs(+m[2]) <= 180) return jump(+m[1], +m[2], 18);
    const box = $('mp-results'); box.hidden = false; box.textContent = 'Searching…';
    try {
      const res = await fetch('https://nominatim.openstreetmap.org/search?format=jsonv2&limit=6&q=' + encodeURIComponent(q), {headers: {'Accept': 'application/json'}});
      const list = await res.json();
      box.innerHTML = list.length ? list.map((r, i) => `<button type="button" data-i="${i}">${esc(r.display_name)}</button>`).join('') : '<span class="muted">Nothing found. Try a street and town, or type latitude, longitude.</span>';
      box.querySelectorAll('button').forEach(b => b.onclick = () => { const r = list[+b.dataset.i]; jump(+r.lat, +r.lon, 18); });
    } catch (e) { box.innerHTML = '<span class="errc">Search isn’t reachable from here. Type latitude, longitude instead, or drag the map.</span>'; }
  };
  $('mp-go').onclick = search; $('mp-q').onkeydown = (e) => { if (e.key === 'Enter') search(); };
  $('mp-here').onclick = () => { if (!navigator.geolocation) return toast('This browser can’t tell where you are', true); navigator.geolocation.getCurrentPosition(p => jump(p.coords.latitude, p.coords.longitude, 18), () => toast('Couldn’t get your location (the browser needs permission, and a secure page)', true)); };
  $('mp-cancel').onclick = () => { dlg.remove(); };
  $('mp-use').onclick = async () => {
    const src = source(), btn = $('mp-use');
    if (!src.url || !/\{z\}/.test(src.url) || !/\{x\}/.test(src.url) || !/\{y\}/.test(src.url)) return toast('Enter a tile address with {z}, {x} and {y} in it', true);
    if (!(await planReplaceOk())) return;
    btn.disabled = true; btn.textContent = 'Taking the picture…';
    try {
      const f = Math.max(1, Math.min(3, 2400 / Math.max(W, H))), off = document.createElement('canvas');
      off.width = Math.round(W * f); off.height = Math.round(H * f);
      const octx = off.getContext('2d');
      let left = 1;
      for (let i = 0; i < 50 && left; i++) { left = mapRender(octx, off.width, off.height, f, ms, src, null); if (left) await new Promise(r => setTimeout(r, 300)); }
      // The provider's credit goes on the picture itself.
      octx.save(); octx.font = `${Math.round(11 * f)}px sans-serif`;
      const tw = octx.measureText(src.credit).width + 12 * f, bh = 18 * f;
      octx.fillStyle = 'rgba(0,0,0,.55)'; octx.fillRect(off.width - tw, off.height - bh, tw, bh);
      octx.fillStyle = '#fff'; octx.textBaseline = 'middle'; octx.fillText(src.credit, off.width - tw + 6 * f, off.height - bh / 2); octx.restore();
      let blob;
      try { blob = await new Promise((res, rej) => off.toBlob(b => b ? res(b) : rej(new Error('empty')), 'image/jpeg', 0.9)); }
      catch (e) { throw new Error('This imagery source doesn’t allow its pictures to be saved by a web page. Choose another source, or take a screenshot and use “From a file”.'); }
      await planUploadBlob(blob);
      planUI.plan = await api('api/plan');
      planUI.plan.px_per_m = f / mapMetresPerPx(ms.lat, ms.z);        // the map's own scale
      await planSave();
      persist(); dlg.remove();
      toast(`Plan picture set from the map (${Math.round(W * mapMetresPerPx(ms.lat, ms.z))} m wide, scale set)`); planUI.edit = true; planUI.tab = 'plan'; planUI.k = 1; planUI.tx = planUI.ty = 0; await showPlan();
    } catch (e) { toast(e.message, true); btn.disabled = false; btn.textContent = 'Use this view as the plan'; }
  };
  size(); redraw();
  new ResizeObserver(() => { if (!dlg.isConnected) return; size(); redraw(); }).observe(view);
}

// ======================================================================
// Routing & status
// ======================================================================
const PAGES = ['live', 'recordings', 'summaries', 'heat', 'plan', 'evidence', 'system', 'settings'];
// A notification link: #alerts?open=<camera>~<alert id> opens that alert.
let openAlertId = null, lastNavPage = null, keepAlertFilters = false;
function route() {
  const [h, q] = (location.hash.slice(1) || 'live').split('?');
  const want = q && new URLSearchParams(q).get('open');
  if (want) { openAlertId = want.split('~').pop(); history.replaceState(null, '', '#' + h); }
  // The logs are under Settings now.
  if (h === 'logs') { location.replace('#settings/logs'); return; }
  const [p0, sub, extra] = h.split('/');
  // Alerts and Recordings (timeline) share one page section.
  const p = p0 === 'alerts' ? 'recordings' : p0;
  page = PAGES.includes(p) ? p : 'live';
  const navPage = p0 === 'alerts' ? 'alerts' : page;
  // Coming back to Alerts from anywhere else: the filters start afresh.
  if (navPage === 'alerts' && lastNavPage && lastNavPage !== 'alerts' && !keepAlertFilters) resetAlertFilters();
  keepAlertFilters = false;
  lastNavPage = navPage;
  if (typeof wall !== 'undefined' && wall && (page !== 'live' || sub)) exitWall();
  document.querySelectorAll('nav a').forEach(a => a.classList.toggle('active', a.dataset.page === navPage));
  for (const s of PAGES) $('page-' + s).hidden = s !== page;
  if (page !== 'heat') stopHeat();
  if (page !== 'plan') { stopPlanPoll(); planUI.edit = false; planUI.tool = null; planUI.scalePts = []; }
  if (page !== 'live' || sub) dropGrid();
  if (page !== 'live' && typeof livePlayers !== 'undefined' && livePlayers.size) stopSound();
  if (page !== 'recordings') pauseAllPlayback();
  // Leaving a page: its downloads stop (see cutPageDownloads), and videos
  // left behind on it come back when it's shown again.
  // Opening Recordings: the stream that's recorded all the time is chosen
  // (HD when both are).
  if (page === 'recordings' && lastPage !== 'recordings') pickRecordedStream();
  if (page !== lastPage) { cutPageDownloads(); lastPage = page; }
  if (page === 'recordings') setTimeout(pumpScrub, 1500);  // the queued pictures carry on, after the video has started
  unparkVideos($('page-' + page));
  if (page === 'live') showLive(sub ? decodeURIComponent(sub) : null);
  else if (page === 'recordings') showRecordings(sub ? decodeURIComponent(sub) : null, p0 === 'alerts' ? 'list' : 'timeline');
  else if (page === 'system') showSystem();
  else if (page === 'plan') showPlan();
  else if (page === 'heat') showHeat(sub ? decodeURIComponent(sub) : null);
  else if (page === 'evidence') showEvidence();
  else if (page === 'summaries') loadSummaries();
  // Phones: Settings opens on the list of sections; each opens on its own screen (‹ Settings goes back).
  else if (!sub && narrow()) { $('page-settings').classList.add('set-index'); document.querySelectorAll('#side a').forEach(a => a.classList.remove('active')); }
  else { $('page-settings').classList.remove('set-index'); showSettings(sub || 'cameras'); }
  updateSubscriptions();
}
window.addEventListener('hashchange', route);
// Clicking Recordings while it's open loads it afresh: every camera (a
// choice of some cameras is let go), newest footage, every camera's video
// reloaded at the same moment, time-lapse pictures that failed asked for
// again.
document.querySelector('nav a[data-page="recordings"]').addEventListener('click', (e) => {
  if (page !== 'recordings' || rec.mode !== 'timeline') return;
  e.preventDefault();
  if (location.hash !== '#recordings' && !location.hash.startsWith('#recordings/timeline')) { location.hash = '#recordings'; return; }
  cutScrubDownloads();
  scrub.cams.clear();
  // Some cameras chosen: every camera again (as ▦ All cameras does).
  if (rec.cameras.size || tl.solo) { tlAllCameras(); toast('All cameras'); return; }
  tl.hd = null;
  loadTimeline();
  toast('Recordings reloaded');
});
// A GAZE window or tab that isn't being looked at doesn't load Recordings
// in the background (several open windows would all be fetching and asking
// for time-lapse pictures); it carries on when it's shown again.
document.addEventListener('visibilitychange', () => {
  if (document.hidden) { cutPageDownloads(); pauseAllPlayback(); return; }
  if (page === 'recordings' && rec.mode === 'timeline' && tl.key) { tlSync(true); prefetchSprites(); }
});
// A browser only opens a few connections (6) to the NVR at a time. The
// time-lapse pictures of Live and Recordings (each can take a while to
// make) and half-loaded videos kept them all busy after leaving those
// pages, so the next page (e.g. Settings) waited seconds for its turn.
let lastPage = null, pageNet = new AbortController();
function cutPageDownloads() {
  cutSpriteDownloads();
  // Recordings' continuous players stop fetching (they carry on when shown).
  document.querySelectorAll('#tl-videos .surface').forEach(el => { if (el._h) { el._h.hls.stopLoad(); el._h.started = false; } });
  for (const s of PAGES) if (s !== page) parkVideos($('page-' + s));
}
// Stop time-lapse pictures still being made or downloaded (asked again
// when needed).
function cutSpriteDownloads() {
  pageNet.abort(); pageNet = new AbortController();
  tl.pfGen = (tl.pfGen || 0) + 1; camTl.pfGen++;
  cutScrubDownloads();
}
// A paused video that's still downloading keeps its connection: let go of
// it (where it was is kept, and it's put back when the page is shown).
function parkVideos(root) {
  for (const v of root.querySelectorAll('video:not([data-hls])')) {
    if (v.dataset.parked || v.networkState !== HTMLMediaElement.NETWORK_LOADING || !v.getAttribute('src')) continue;
    v.dataset.parked = v.getAttribute('src'); v.dataset.parkedAt = v.currentTime;
    keepStill(v);
    v.pause(); v.removeAttribute('src'); v.load();
  }
}
function unparkVideos(root) {
  if (!root) return;
  for (const v of root.querySelectorAll('video[data-parked]')) {
    const src = v.dataset.parked, t = +v.dataset.parkedAt || 0;
    delete v.dataset.parked; delete v.dataset.parkedAt;
    if (v.getAttribute('src')) continue;  // already given something new
    v.addEventListener('loadedmetadata', () => { try { v.currentTime = t; } catch (_) {} }, {once: true});
    v.src = src;
    dropStillWhenShown(v);
  }
}
// The picture a video was showing, kept on screen while it's let go of and
// loaded again (no black box when coming back to the page).
function keepStill(v) {
  if (v.readyState < 2 || v.style.visibility === 'hidden' || v.hidden || !v.videoWidth) return;
  try {
    const w = Math.min(960, v.videoWidth), c = document.createElement('canvas');
    c.width = w; c.height = Math.round(v.videoHeight * w / v.videoWidth);
    c.getContext('2d').drawImage(v, 0, 0, c.width, c.height);
    if (v._still) v._still.remove();
    const im = v._still = document.createElement('img');
    im.className = 'park-still'; im.alt = '';
    im.style.objectFit = getComputedStyle(v).objectFit;
    im.src = c.toDataURL('image/jpeg', 0.85);
    v.after(im);
  } catch (_) {}
}
function dropStillWhenShown(v) {
  const im = v._still; if (!im) return;
  const done = () => { if (v._still === im) { v._still = null; im.remove(); } };
  // Gone once the video shows a picture again (or another player took over).
  const ck = () => { if (v._still !== im) return; if ((v.readyState >= 2 && !v.seeking) || v.style.visibility === 'hidden') done(); else setTimeout(ck, 80); };
  setTimeout(ck, 80); setTimeout(done, 10000);
}

let bootSeen = null, reloadingForBoot = false, serverWasDown = false;
// ---------- The watchdog: its state in the title bar, and the offer to install it ----------
// Installed: a chip says it is running (green) or down (red; click to start it: GAZE also tries by itself
// and writes it in the log). Not installed: once per visit a box offers to install it (and to stop asking).
let wdAsked = false;
function paintWatchdog(w) {
  const chip = $('wd-chip'); if (!chip) return;
  if (!w || !w.installed) { chip.hidden = true; if (w && w.ask_install && !wdAsked && isAdmin()) { wdAsked = true; askInstallWatchdog(); } return; }
  chip.hidden = false;
  const admin = isAdmin();
  // The same state, colour and words as the status pill on the Watchdog page.
  const st = w.status || {};
  const [cls, label] = !w.running ? ['bad', w.stopped_on_purpose ? 'Watchdog stopped' : 'Watchdog down'] : (WD_STATE[st.state] || ['ok', st.state || 'Watching GAZE']);
  chip.className = `dl-chip wd-chip wd-pill ${cls}`;
  chip.innerHTML = `<i></i>${esc(label)}`;
  chip.title = w.running ? 'The watchdog is running: it opens GAZE again if GAZE stops. Settings → Watchdog.'
    : `The watchdog isn't running, so nobody is watching GAZE.${w.stopped_on_purpose ? ' It was stopped on request.' : w.attempts ? ` GAZE tried to start it ${w.attempts} time${w.attempts === 1 ? '' : 's'}${w.error ? ': ' + w.error : ''}.` : ' GAZE will try to start it.'}${admin ? ' Click to start it now.' : ''}`;
  chip.style.cursor = !w.running && admin ? 'pointer' : 'default';
  chip.onclick = async () => {
    if (w.running) { if (admin) location.hash = '#settings/watchdog'; return; }
    if (!admin) return;
    chip.disabled = true; chip.innerHTML = '<i></i>Starting…';
    try { await api('api/watchdog/start', {method: 'POST'}); toast('Starting the watchdog…'); } catch (e) { toast(e.message, true); }
    chip.disabled = false; refreshStatus();
  };
}
function askInstallWatchdog() {
  const dlg = document.createElement('dialog');
  dlg.className = 'ev-pick wd-ask';
  dlg.innerHTML = `<form method="dialog"><div class="head"><h2>🛡 Install the Watchdog?</h2></div>
    <div class="body"><p style="margin-top:0">The <b>GAZE Watchdog</b> is a small separate program that watches GAZE and <b>opens it again</b> if it crashes or stops answering — and opens GAZE after the computer restarts. It is optional and made for GAZE only.</p>
      <div class="ev-pick-list"><label class="check"><input type="radio" name="wdm" value="login" checked> When I sign in to Windows <span class="muted small">(recommended, no administrator rights)</span></label>
        <label class="check"><input type="radio" name="wdm" value="service"> As a Windows service <span class="muted small">(starts with the computer; Windows asks permission once)</span></label></div>
      <label class="check" style="margin-top:10px"><input type="checkbox" id="wda-never"> Don't ask me again</label>
      <div class="err" id="wda-err" hidden style="margin-top:8px"></div></div>
    <div class="foot"><button type="button" id="wda-no">No thanks</button><button class="primary" id="wda-go">⇩ Install</button></div></form>`;
  document.body.appendChild(dlg);
  const close = () => { dlg.close(); dlg.remove(); };
  const never = async () => { if (dlg.querySelector('#wda-never').checked) await api('api/watchdog/dont-ask', {method: 'POST'}).catch(() => {}); };
  dlg.querySelector('#wda-no').onclick = async () => { await never(); close(); };
  dlg.addEventListener('cancel', async (e) => { e.preventDefault(); await never(); close(); });
  dlg.querySelector('form').onsubmit = async (e) => {
    e.preventDefault();
    const go = dlg.querySelector('#wda-go'), er = dlg.querySelector('#wda-err');
    go.disabled = true; go.textContent = 'Installing…'; er.hidden = true;
    try {
      const r = await api('api/watchdog/install', {method: 'POST', json: {mode: dlg.querySelector('input[name=wdm]:checked').value}});
      toast(r.message || 'Watchdog installed'); close(); refreshStatus();
    } catch (err) { er.hidden = false; er.textContent = err.message; go.disabled = false; go.textContent = '⇩ Install'; }
  };
  dlg.showModal();
}
async function refreshStatus(pushed) {
  // (`pushed`: the status the live socket just brought; otherwise it is asked for.)
  if (pushed) status = pushed;
  else try { status = await api('api/status?device=' + deviceKind()); } catch (e) {
    // GAZE not answering (restarting): when it answers again — even if this
    // page's sign-in didn't survive the restart — the page reloads.
    if (!reloadingForBoot) {
      try {
        const r = await fetch('api/auth/state?t=' + Date.now(), {cache: 'no-store'});
        if (r.ok && serverWasDown) { reloadingForBoot = true; location.reload(); }
      } catch (_) { serverWasDown = true; }
    }
    return;
  }
  serverWasDown = false;
  // GAZE was restarted or updated: this page reloads to the new version
  // (every open page does, not only the one that started the update).
  if (status.boot) {
    if (bootSeen != null && status.boot !== bootSeen && !reloadingForBoot) {
      reloadingForBoot = true;
      toast('GAZE was updated or restarted — reloading…');
      setTimeout(() => location.reload(), 1200);
    }
    bootSeen = status.boot;
  }
  $('nvr-name').title = status.name;
  if (status.version && $('brand-ver')) $('brand-ver').textContent = 'v' + status.version;
  // The server knows which sirens are sounding.
  for (const id of [...sirenOn]) if (!(status.sirens || []).includes(id)) sirenOn.delete(id);
  paintSirens();
  document.title = status.name && status.name !== 'GAZE' ? `GAZE — ${status.name}` : 'GAZE';
  // How live pictures fill their boxes, everywhere (stream 2 is often a
  // squeezed 4:3 picture: stretched, it fills the box like the main stream).
  document.body.dataset.fit = 'stretch';
  // New alerts.
  const ab = $('alert-badge'), n = status.alerts_unseen || 0;
  if (status.timelapse != null && status.timelapse !== TIMELAPSE) {
    TIMELAPSE = status.timelapse;
    tl.scrub = TIMELAPSE ? 'timelapse' : 'sub';
    document.documentElement.classList.toggle('no-timelapse', !TIMELAPSE);
  }
  paintMode();
  // A camera now watches for something else: redo the chips.
  const kinds = filterTypes().map(t => t[0]).join();
  if (kinds !== refreshStatus.kinds) { const was = refreshStatus.kinds; refreshStatus.kinds = kinds; if (was != null) renderFilters(); }
  ab.hidden = !n; ab.textContent = n > 99 ? '99+' : n; ab.title = `${n} new alert${n === 1 ? '' : 's'}`;
  const da = $('f-seen-all');
  if (da) { da.textContent = n ? `✓ Dismiss all new (${n > 999 ? '999+' : n})` : '✓ No new alerts'; da.disabled = !n; da.classList.toggle('primary', !!n); }
  // Downloads (AI models, updates): a small chip in the header; the
  // details are in Settings → Tasks.
  const dls = status.downloads || [], chip = $('dl-chip');
  chip.hidden = !dls.length;
  if (dls.length) {
    const d = dls[0], pct = d.total ? Math.round(100 * d.done / d.total) : null;
    chip.textContent = `⬇ ${pct != null ? pct + '%' : '…'}${dls.length > 1 ? ` (+${dls.length - 1})` : ''}`;
    chip.title = dls.map(x => x.title).join('\n') + '\nClick for details (Settings → Tasks)';
  }
  showUpdateBar(status.update);
  paintUpdBtn(status.update);
  paintWatchdog(status.watchdog);
  alertsChanged();
  const gb = $('g-banner');
  if (status.safe_mode) {
    // The settings file couldn't be read: GAZE started without it.
    gb.hidden = false; gb.classList.add('safe');
    if (gb.dataset.safe !== status.safe_mode) {
      gb.dataset.safe = status.safe_mode;
      gb.innerHTML = `<b>⚠ Safe mode: GAZE couldn't read its settings file</b>, so it started without your cameras (nothing is recorded or changed). ${me && me.role === 'admin'
        ? `<button type="button" class="small" id="sm-fix">Fix the settings file…</button>${status.safe_mode_good_copy ? ' <button type="button" class="small primary" id="sm-restore">Restore the last good settings</button>' : ''}<div class="muted small" style="margin-top:4px">${esc(status.safe_mode)}</div>` : 'Ask the admin to fix it.'}`;
      if ($('sm-fix')) $('sm-fix').onclick = openSafeEditor;
      if ($('sm-restore')) $('sm-restore').onclick = async () => {
        if (!confirm('Put back the settings from the last time GAZE started fine? The broken file is kept as nvr.toml.broken.')) return;
        try { const r = await api('api/safe-mode/restore', {method: 'POST'}); toast(r.message); setTimeout(() => location.reload(), 6000); } catch (e) { toast(e.message, true); }
      };
    }
  } else if (status.ffmpeg_missing) {
    gb.hidden = false; delete gb.dataset.safe;
    gb.innerHTML = `<b>⏳ Getting ffmpeg ready</b> — GAZE needs it to record and play video. It's downloading by itself (progress under <a href="#system">System → Tasks</a>) and GAZE restarts with it when it's done.`;
  } else if ((status.storage_unreachable || []).length) {
    // The recordings folder (often a NAS) can't be reached.
    gb.hidden = false; delete gb.dataset.safe;
    const f = status.storage_unreachable, letter = f.some(x => /^[A-Za-z]:/.test(x) && !/^[A-Za-z]:\\(Users|ProgramData|Program Files)/i.test(x));
    gb.innerHTML = `<b>⚠ The recordings folder can't be reached</b>: ${f.map(esc).join(', ')} — nothing is recorded there and Recordings shows nothing from it until it's back (GAZE keeps trying).`
      + (letter && status.service ? ` <span class="muted">GAZE runs as a Windows service, which can't see drive letters you've mapped to a NAS: use the NAS's network address instead, e.g. <code>\\\\NAS\\cameras</code> (Settings → Cameras → Recording → Storage folder).</span>`
        : letter ? ` <span class="muted">On a NAS, its network address (e.g. <code>\\\\NAS\\cameras</code>) is more reliable than a mapped drive letter.</span>` : '');
  } else if (status.new_cameras && !store.get('newcam-dismissed-' + status.new_cameras, false)) {
    gb.hidden = false;
    gb.innerHTML = `<b>📷 New camera${status.new_cameras > 1 ? 's' : ''} found on your network</b> (${status.new_cameras}) — <a href="#settings/cameras">add ${status.new_cameras > 1 ? 'them' : 'it'}</a> · <a href="#" id="gb-x">dismiss</a>`;
    $('gb-x').onclick = (e) => { e.preventDefault(); store.set('newcam-dismissed-' + status.new_cameras, true); gb.hidden = true; };
  } else gb.hidden = true;
  // Only errors count, until dismissed.
  const seen = store.get('errors-seen', 0), fresh = (status.problems.error_ids || []).filter(i => i > seen);
  const b = $('log-badge');
  b.hidden = !fresh.length;
  b.textContent = fresh.length > 99 ? '99+' : fresh.length;
  b.className = 'badge';
  b.title = `${fresh.length} new error${fresh.length === 1 ? '' : 's'} — click to review`;
  $('lg-dismiss').hidden = !fresh.length;
  updateSubscriptions();
  dashSync();
  if (page === 'live' && focusId) updateFocus();
  if (page === 'settings') settingsTick();
}

// ======================================================================
// Time-lapse pictures for scrubbing (the server side is scrub.rs).
// The server keeps each camera's pictures per clock hour on a fixed grid
// (hour h, slot n = the picture nearest h + n × interval), in pages of
// 10 × 10 pictures. So the picture for any moment is a lookup: no per-file
// state. `scrub.cams` holds, per camera, which hours have pictures and which
// slots of them; `scrub.pages` the page images in this browser's memory.
// ======================================================================
const HOUR_MS = 3600000;
const scrub = {cams: new Map(), pages: new Map(), q: [], busy: 0};
function scrubCam(cam) {
  let e = scrub.cams.get(cam);
  if (!e) scrub.cams.set(cam, e = {hours: new Map(), cols: 10, per: 100, asks: new Map()});
  return e;
}
const scrubUrl = (cam, m, n) => `media/${enc(cam)}/scrub/${m.h}/${n}?v=${m.pv[n]}`;
// Ask which hours have pictures between a and b (ms). The same ask is not
// repeated within a few seconds; what comes back replaces what was known for
// those hours (pages whose version didn't change stay cached).
function scrubLoad(cam, a, b) {
  if (!TIMELAPSE) return Promise.resolve();
  const e = scrubCam(cam), now = Date.now();
  a = Math.floor(a / HOUR_MS) * HOUR_MS; b = Math.min(Math.max(b, a), now + HOUR_MS);
  const key = a + '-' + b, last = e.asks.get(key);
  if (last && now - last.at < 8000) return last.p;
  const p = api(`api/scrub/${enc(cam)}?from=${a}&to=${b}`, {signal: pageNet.signal}).then(r => {
    e.cols = r.cols; e.per = r.per_page;
    const got = new Map(r.hours.map(m => [m.h, m]));
    for (let h = a; h <= Math.floor(b / HOUR_MS) * HOUR_MS; h += HOUR_MS) { if (got.has(h)) e.hours.set(h, got.get(h)); else e.hours.delete(h); }
  }).catch(() => { e.asks.delete(key); });
  e.asks.set(key, {at: now, p});
  if (e.asks.size > 40) for (const [k, v] of e.asks) if (now - v.at > 60000) e.asks.delete(k);
  return p;
}
// The slot holding a picture nearest `slot` in sorted [from, to] ranges.
function nearestSlot(have, slot) {
  let lo = 0, hi = have.length;
  while (lo < hi) { const mid = (lo + hi) >> 1; if (have[mid][1] < slot) lo = mid + 1; else hi = mid; }
  const after = lo < have.length ? Math.max(have[lo][0], slot) : null, before = lo > 0 ? have[lo - 1][1] : null;
  if (before == null) return after;
  if (after == null) return before;
  return slot - before <= after - slot ? before : after;
}
// The picture to show for moment T of a camera: {m: the hour, slot, n: its page, k: place on it, e: the camera's record}, or null.
function scrubFind(cam, T) {
  const e = scrub.cams.get(cam); if (!e) return null;
  const h0 = Math.floor(T / HOUR_MS) * HOUR_MS;
  let best = null;
  for (const h of [h0, h0 - HOUR_MS, h0 + HOUR_MS]) {
    const m = e.hours.get(h); if (!m) continue;
    const t = Math.max(h, Math.min(T, h + HOUR_MS - 1)), slot = Math.min(m.slots - 1, Math.floor((t - h) / (m.interval * 1000)));
    const s = nearestSlot(m.have, slot); if (s == null) continue;
    const d = Math.abs(h + s * m.interval * 1000 - T);
    if (!best || d < best.d) best = {m, slot: s, d, e};
    if (h === h0 && d <= m.interval * 1000) break;
  }
  // A picture far from the moment (a gap in the footage) isn't a picture of it.
  if (!best || best.d > 120000 + best.m.interval * 1000) return null;
  best.n = Math.floor(best.slot / e.per); best.k = best.slot % e.per;
  return best;
}
// The page image (kept in memory while it's in use; the least recently used go first).
function scrubPage(url, low) {
  let im = scrub.pages.get(url);
  if (!im) {
    im = new Image();
    if (low) im.fetchPriority = 'low';
    // A page that failed to download is asked for afresh next time.
    im.addEventListener('error', () => { if (scrub.pages.get(url) === im) scrub.pages.delete(url); }, {once: true});
    im.addEventListener('load', () => stripsSoon(), {once: true});
    im.src = url; scrub.pages.set(url, im);
    // Scrubbing fast (a long stretch of time in one sweep) asks for a new page at almost every step. Pages nobody
    // is looking at any more only hold the browser's few connections: the newest few are kept coming, the
    // oldest still on their way are cancelled (asked for again if scrubbing returns there).
    if (!low) {
      const fl = scrub.flight || (scrub.flight = []);
      fl.push(im);
      const done = () => { const i = fl.indexOf(im); if (i >= 0) fl.splice(i, 1); };
      im.addEventListener('load', done, {once: true}); im.addEventListener('error', done, {once: true});
      while (fl.length > 3) {
        const old = fl.shift();
        if (!old.complete) { for (const [u, i] of scrub.pages) if (i === old) { scrub.pages.delete(u); break; } old.src = ''; }
      }
    }
    if (scrub.pages.size > 500) {
      const old = [...scrub.pages].sort((x, y) => (x[1]._use || 0) - (y[1]._use || 0)).slice(0, 100);
      for (const [u, i] of old) { if (i !== im) { scrub.pages.delete(u); i.src = ''; } }
    }
  }
  im._use = Date.now();
  return im;
}
const scrubPageReady = (url) => { const im = scrub.pages.get(url); return !!(im && im.complete && im.naturalWidth); };
// Show the picture for moment T as the background of `el` (W×H px). `fill`
// stretches it over the whole box like the timeline's videos; otherwise it's
// shown in its own shape, centred. A page that hasn't arrived isn't shown (the
// previous picture stays rather than blinking black) and is drawn when it
// arrives. Returns the picture's offsets in the box, or null.
// ---- The zoomed-out level: one small page per camera per day (see scrub.rs, "overview") ----
// Zoomed out past half a day, a picture every 15 minutes is plenty, and one download
// covers the whole day instead of a page for every hour passed.
const DAY_MS = 86400000;
scrub.ov = new Map();
const OV_ZOOM = 43200;
// What the day's pages were made from, so a changed page gives a new overview (the hour still being recorded is left out: it changes all the time).
function ovVersion(cam, block) {
  const e = scrub.cams.get(cam); if (!e) return 0;
  const cur = Math.floor(Date.now() / HOUR_MS) * HOUR_MS;
  let v = 0, n = 0;
  for (let h = block; h < block + DAY_MS && h < cur; h += HOUR_MS) {
    const m = e.hours.get(h); if (!m) continue;
    n++; v = (v * 31 + (m.pv || []).reduce((a, x) => a + (x % 1000003), 0) + 7) % 1000000000000;
  }
  return n ? v + 1 : 0;
}
function ovAsk(cam, block) {
  const key = cam + '|' + block, v = ovVersion(cam, block), cur = scrub.ov.get(key);
  if (!v) return cur;
  if (cur && (cur.v === v || cur.asking) && (cur.st !== 'none' || Date.now() - cur.at < 60000)) return cur;
  const st = {v, st: 'ask', asking: true, at: Date.now()};
  scrub.ov.set(key, st);
  api(`media/${enc(cam)}/scrub-ov/${block}-${v}.json`, {signal: pageNet.signal}).then(o => {
    st.o = o; st.asking = false; st.st = 'ready';
    st.url = `media/${enc(cam)}/scrub-ov/${o.name}`;
    st.im = new Image(); st.im.src = st.url;
    st.im.addEventListener('load', () => stripsSoon(), {once: true});
  }).catch(() => { st.asking = false; st.st = 'none'; });
  return st;
}
// Draw the overview's picture for moment T (like scrubStyle). Null: not ready, or no picture near T here.
function ovStyle(el, cam, T, W, H, fill) {
  const block = Math.floor(T / DAY_MS) * DAY_MS, st = ovAsk(cam, block);
  if (!st || st.st !== 'ready') return null;
  const o = st.o, j0 = Math.max(0, Math.min(95, Math.floor((T - block) / 900000)));
  const j = o.have[j0] ? j0 : o.have[j0 + 1] ? j0 + 1 : o.have[j0 - 1] ? j0 - 1 : -1;
  if (j < 0) return null;
  const im = st.im;
  el._want = [cam, T, W, H, fill];
  if (!(im.complete && im.naturalWidth)) {
    im.addEventListener('load', () => { const w = el._want; if (w && w[0] === cam && w[1] === T && scrubStyle(el, ...w)) el.hidden = false; }, {once: true});
    return null;
  }
  const col = j % 10, row = Math.floor(j / 10), a = o.aspect || o.tw / o.th;
  const dw = fill ? W : Math.min(W, H * a), dh = fill ? H : Math.min(H, W / a), ox = (W - dw) / 2, oy = (H - dh) / 2;
  el.style.boxSizing = 'border-box';
  el.style.border = 'solid #000';
  el.style.borderWidth = `${Math.floor(oy)}px ${Math.floor(ox)}px`;
  el.style.backgroundImage = `url("${st.url}")`;
  el.style.backgroundSize = `${10 * dw}px ${10 * dh}px`;
  el.style.backgroundPosition = `${-col * dw}px ${-row * dh}px`;
  return {ox, oy};
}
function scrubStyle(el, cam, T, W, H, fill) {
  if (page === 'recordings' && tl.zoom > OV_ZOOM) { const r = ovStyle(el, cam, T, W, H, fill); if (r) return r; }
  const f = scrubFind(cam, T); if (!f) return null;
  const {m, e} = f, url = scrubUrl(cam, m, f.n), im = scrubPage(url);
  el._want = [cam, T, W, H, fill];
  if (!(im.complete && im.naturalWidth)) {
    im.addEventListener('load', () => { const w = el._want; if (w && w[0] === cam && w[1] === T && scrubStyle(el, ...w)) el.hidden = false; }, {once: true});
    return null;
  }
  scrubNear(cam, f);
  const col = f.k % e.cols, row = Math.floor(f.k / e.cols), rows = Math.ceil(Math.min(e.per, m.slots - f.n * e.per) / e.cols);
  const a = m.aspect || m.tw / m.th, dw = fill ? W : Math.min(W, H * a), dh = fill ? H : Math.min(H, W / a);
  const ox = (W - dw) / 2, oy = (H - dh) / 2;
  // Black bars around a picture that keeps its shape (a border, so the
  // pictures next to it on the page never show at the sides).
  el.style.boxSizing = 'border-box';
  el.style.border = 'solid #000';
  el.style.borderWidth = `${Math.floor(oy)}px ${Math.floor(ox)}px`;
  el.style.backgroundImage = `url("${url}")`;
  el.style.backgroundSize = `${e.cols * dw}px ${rows * dh}px`;
  el.style.backgroundPosition = `${-col * dw}px ${-row * dh}px`;
  return {ox, oy};
}
// The hour of T is known (asked for if not), then the picture is shown.
async function scrubNeed(cam, T) {
  const e = scrubCam(cam), h = Math.floor(T / HOUR_MS) * HOUR_MS;
  if (!e.hours.has(h)) await scrubLoad(cam, h - HOUR_MS, h + HOUR_MS);
}
async function scrubShow(el, cam, T, W, H, fill) {
  let r = scrubStyle(el, cam, T, W, H, fill);
  if (!r && !scrubFind(cam, T)) { await scrubNeed(cam, T); r = scrubStyle(el, cam, T, W, H, fill); }
  return r;
}
// While scrubbing: the pages either side of the one shown are fetched at
// once, so the next picture is already there.
function scrubNear(cam, f) {
  // (Zoomed out past half a day one step moves across hours: the pages next to this one are no use.)
  if (page === 'recordings' && tl.zoom > 43200) return;
  for (const n of [f.n + 1, f.n - 1]) {
    if (n < 0 || n >= f.m.pages || !f.m.have.some(r => Math.floor(r[1] / f.e.per) >= n && Math.floor(r[0] / f.e.per) <= n)) continue;
    const u = scrubUrl(cam, f.m, n); if (!scrub.pages.has(u)) scrubPage(u);
  }
}
// Pages fetched ahead of time wait their turn: a few at a time, low priority,
// and not while a camera's video is still loading (the video comes first).
function videosLoading() {
  if (page !== 'recordings') return false;
  for (const el of document.querySelectorAll('#tl-videos .surface')) {
    if (!(el.classList.contains('src-sub') || el.classList.contains('src-hd') || el.classList.contains('src-load'))) continue;
    const v = activeVideo(el);
    if (v && v.readyState < 3) return true;
    // A playlist still being asked for counts too: the pages otherwise fill the browser's connections and it times out.
    if (el._h && !el._h.ready && el._h.reqAt && Date.now() - el._h.reqAt < 40000) return true;
    if (el._mode === 'hls' && tl.playing && aheadSecs(el) < 8) return true;
  }
  return false;
}
// Only a few pages are fetched ahead of time, and the nearest to the playhead
// first, across all cameras together (a queue per camera filled one camera's
// whole day before the next camera's first page: gigabytes, competing with the
// videos for the browser's few connections). Every other page is fetched the
// moment scrubbing reaches it (scrubStyle / scrubNear), which is quick.
const SCRUB_WARM_PER_CAM = 8, SCRUB_WARM_TOTAL = 48;
scrub.want = new Map();
function pumpScrub() {
  if ((page !== 'recordings' && page !== 'live') || document.hidden) return;
  // One at a time with several cameras: the connections are the videos'.
  const limit = scrub.want.size > 4 ? 1 : 2;
  while (scrub.busy < limit) {
    if (videosLoading() || tl.dragging) { clearTimeout(pumpScrub.t); pumpScrub.t = setTimeout(pumpScrub, 500); return; }
    if (scrub.fetched >= SCRUB_WARM_TOTAL + (scrub.extra || 0)) return;
    // The nearest page of any camera that isn't here yet.
    let best = null;
    for (const list of scrub.want.values()) for (const x of list) if (!scrub.pages.has(x[1]) && (!best || x[0] < best[0])) best = x;
    if (!best) return;
    scrub.fetched = (scrub.fetched || 0) + 1;
    scrub.busy++;
    const im = scrubPage(best[1], true), done = () => { scrub.busy--; pumpScrub(); };
    im.addEventListener('load', done, {once: true}); im.addEventListener('error', done, {once: true});
  }
}
// The pages of everything in view (a..b ms) nearest to T are the ones fetched ahead of time.
function scrubWarm(cam, a, b, T) {
  const e = scrub.cams.get(cam); if (!e) return;
  const list = [];
  for (const m of e.hours.values()) {
    if (m.h + HOUR_MS < a || m.h > b) continue;
    for (let n = 0; n < m.pages; n++) {
      if (!m.have.some(r => Math.floor(r[1] / e.per) >= n && Math.floor(r[0] / e.per) <= n)) continue;
      const mid = m.h + (n + 0.5) * e.per * m.interval * 1000;
      list.push([Math.abs(mid - T), scrubUrl(cam, m, n)]);
    }
  }
  list.sort((x, y) => x[0] - y[0]);
  scrub.want.set(cam, list.slice(0, SCRUB_WARM_PER_CAM));
  // A new place to look (not the same view asked again): a fresh allowance.
  const key = Math.round(T / 600000);
  if (scrub.warmKey !== key) { scrub.warmKey = key; scrub.fetched = 0; }
  clearTimeout(scrubWarm.t); scrubWarm.t = setTimeout(pumpScrub, 1500);
}
// Stop pages still downloading (asked for again when needed).
function cutScrubDownloads() {
  scrub.want.clear(); clearTimeout(scrubWarm.t);
  for (const [u, im] of scrub.pages) if (!im.complete) { scrub.pages.delete(u); im.src = ''; }
  scrub.busy = 0;
}
// A camera's time-lapse as lines of time (ms): the parts in this browser's
// memory (instant to scrub: 's-ready') and those only on the server ('s-server').
function scrubRuns(cam, a, b) {
  const e = scrub.cams.get(cam), out = [];
  if (!e) return out;
  for (const m of e.hours.values()) {
    if (m.h + HOUR_MS < a || m.h > b) continue;
    const step = m.interval * 1000;
    for (const [s0, s1] of m.have) {
      for (let n = Math.floor(s0 / e.per); n <= Math.floor(s1 / e.per); n++) {
        const x0 = Math.max(s0, n * e.per), x1 = Math.min(s1, (n + 1) * e.per - 1);
        out.push({a: m.h + x0 * step, b: m.h + (x1 + 1) * step, cls: scrubPageReady(scrubUrl(cam, m, n)) ? 's-ready' : 's-server'});
      }
    }
  }
  return out.sort((x, y) => x.a - y.a);
}

// ======================================================================
// Shared recording player: custom scrubber with frame previews, speed,
// clip start/end handles and clip download, auto-advance to next file.
// ======================================================================
// URL that plays a recording converted to H.264 on the fly (for browsers that
// can't play the camera's format, usually H.265), or null.
function convertedUrl(url) {
  const m = String(url).match(/^media\/([^/]+)\/(rec|events)\/([^?]+)/);
  return m ? `media/${m[1]}/play/${m[2] === 'events' ? 'clip' : 'rec'}/${m[3]}` : null;
}
// URL of the converted stream starting at `t` seconds (small and light with the data saver).
// (A camera whose video is H.264 keeps its picture as it is: only the
// sound is converted — what browsers can't play in some cameras' recordings.)
function convertedAt(url, t) {
  const m = String(url).match(/^media\/([^/]+)\//), cam = m ? decodeURIComponent(m[1]) : '';
  const h264 = cam && ['main', 'sub'].every(q => { const c = streamCodec(cam + '|' + q); return !c || /h264|avc/i.test(c); }) && /h264|avc/i.test(streamCodec(cam + '|main') + streamCodec(cam + '|sub'));
  return convertedUrl(url) + '?t=' + t.toFixed(2) + (dataSaver ? '&lite=true' : h264 ? '&copy=true' : '');
}

// ---------- data saver ----------
// Smaller live pictures, fewer frames per second, and recordings streamed
// as small low-bitrate video. Settings → Live view & display, per browser:
// "auto" is on for phone browsers (mobile data), off on computers.
let dataSaver = false, dsMode = store_get('data-saver', 'auto');
// The phone layout (the CSS's max-width: 760px).
const narrow = () => matchMedia('(max-width: 760px)').matches;
const isPhone = () => matchMedia('(pointer: coarse)').matches && Math.min(screen.width, screen.height) < 820;
// Live picture bytes received (for the bandwidth shown in the header).
let liveBytes = 0;
function applyDataSaver() {
  const was = dataSaver;
  dataSaver = dsMode === 'on' || (dsMode === 'auto' && isPhone());
  if (was !== dataSaver && typeof updateSubscriptions === 'function') updateSubscriptions();
}
function setDataSaver(mode) {
  dsMode = mode;
  try { localStorage.setItem('nvr-data-saver', JSON.stringify(mode)); } catch (err) {}
  applyDataSaver();
}
function fmtRate(bps) { const m = bps * 8 / 1e6; return m >= 1 ? m.toFixed(1) + ' Mbit/s' : Math.round(bps * 8 / 1000) + ' kbit/s'; }
// Bandwidth this page is using: live pictures plus video/pictures loaded.
const bw = {bytes: 0, since: performance.now()};
try {
  // Only what actually came over the network from this server: not
  // pictures shown from the browser's cache (transferSize 0), nor in-page
  // copies (blob:/data:) of what was already counted.
  new PerformanceObserver((list) => {
    for (const e of list.getEntries()) if (e.transferSize > 0 && e.name.startsWith(location.origin)) bw.bytes += e.transferSize;
  }).observe({type: 'resource', buffered: false});
} catch (e) {}
setInterval(() => {
  const now = performance.now(), secs = (now - bw.since) / 1000;
  const rate = (bw.bytes + liveBytes) / Math.max(1, secs);
  bw.bytes = 0; liveBytes = 0; bw.since = now;
  const el = $('bw');
  if (el) {
    el.textContent = '⇣ ' + fmtRate(rate);
    el.title = `Data streaming from GAZE to this device right now (live video, recordings, pictures)${dataSaver ? ' — data saver is on' : ''}`;
  }
}, 3000);
// Cameras' streams ("camera|main" / "camera|sub") this browser can't play
// directly (usually H.265 main streams): only those are converted. (Older
// versions marked whole cameras, converting even the sub-stream: forgotten.)
//
// Remembered for 3 days, then tried directly again; and only ever for a
// stream that isn't H.264 (which every browser plays). Before, a network
// hiccup (a slow NAS) marked a stream for good: everything then went
// through the slow conversion until the browser's data was cleared.
const NO_NATIVE_DAYS = 3;
const noNativeSince = (() => {
  let m = {}; try { m = JSON.parse(localStorage.getItem('nvr-no-native3') || '{}') || {}; } catch (_) {}
  const now = Date.now();
  for (const k of Object.keys(m)) if (!(now - m[k] < NO_NATIVE_DAYS * 86400e3)) delete m[k];
  return m;
})();
const noNativePlayback = new Set(Object.keys(noNativeSince));
try { localStorage.removeItem('nvr-no-native'); localStorage.removeItem('nvr-no-native2'); localStorage.setItem('nvr-no-native3', JSON.stringify(noNativeSince)); } catch (_) {}
function store_get(k, d) { try { const v = localStorage.getItem('nvr-' + k); return v === null ? d : JSON.parse(v); } catch (e) { return d; } }
// The stream's codec as GAZE sees it ("camera|main" / "camera|sub").
function streamCodec(key) {
  const [cam, q] = key.split('|');
  const c = typeof status !== 'undefined' && status && (status.cameras || []).find(x => x.id === cam);
  const i = c && c.info && c.info[q === 'sub' ? 'sub' : 'main'];
  return i && i.codec ? String(i.codec) : '';
}
function markNoNative(key) {
  // H.264 always plays: whatever went wrong wasn't the format.
  if (/h264|avc/i.test(streamCodec(key))) return false;
  noNativePlayback.add(key);
  noNativeSince[key] = Date.now();
  try { localStorage.setItem('nvr-no-native3', JSON.stringify(noNativeSince)); } catch (e) {}
  return true;
}
// A video error that means "can't decode this here" (not a network error
// or an interrupted download).
const formatError = (v) => !!(v && v.error && (v.error.code === 3 || v.error.code === 4));
const playerKey = (item) => item.camera + '|' + (item.stream || (/\/tl\//.test(item.url || '') ? 'sub' : 'main'));
// The stream a file of the timeline belongs to (alert clips: main).
const fileStream = (c, url) => { const sg = c && c.segments.find(x => x.url === url); return sg ? streamOf(sg) : 'main'; };

// Marks on an alert's video: where it starts, and when the AI first and
// last saw a person and a vehicle (labels' first / last, from 1.0.5).
function alertMarks(ev) {
  if (!ev) return [];
  const out = [ev.start];
  for (const l of ev.labels || []) {
    if (!['person', 'vehicle'].includes(l.label) || !l.first) continue;
    const name = l.label === 'person' ? 'Person' : 'Vehicle';
    out.push({t: l.first, cls: 'ai-first', title: `${name} first seen ${fmtTime(l.first)} — click to go there`});
    if (l.last && new Date(l.last) - new Date(l.first) >= 1000) out.push({t: l.last, cls: 'ai-last', title: `${name} last seen ${fmtTime(l.last)} — click to go there`});
  }
  return out;
}

class Player {
  constructor(video, controls, msgEl) {
    this.video = video; this.box = controls; this.msg = msgEl;
    this.item = null; this.inT = null; this.outT = null; this.marks = [];
    // tc: playing a converted stream that starts at `base` seconds into the file.
    this.tc = false; this.base = 0;
    // A second, hidden player loads the next file near the end, so moving to
    // it doesn't blank the picture.
    this.alt = video.cloneNode(false);
    this.alt.removeAttribute('id');
    Object.assign(this.alt.style, {position: 'absolute', inset: '0', visibility: 'hidden'});
    video.after(this.alt);
    this.nextSeg = null;
    for (const v of [video, this.alt]) this.wire(v);
    // The controls sit on the video (and so stay there in full screen),
    // fading out while it plays until the mouse moves.
    this.surface = video.parentElement;
    this.surface.classList.add('has-pov');
    if (controls) { controls.classList.add('pov'); this.surface.appendChild(controls); }
    this.tlap = document.createElement('div');
    this.tlap.className = 'pov-tlap'; this.tlap.hidden = true;
    this.surface.appendChild(this.tlap);
    this.osd = document.createElement('div');
    this.osd.className = 'pov-osdbox';
    this.surface.appendChild(this.osd);
    let idle = null;
    const wake = () => {
      this.surface.classList.remove('pov-idle'); clearTimeout(idle);
      idle = setTimeout(() => { if (!this.video.paused && !this.surface.matches(':has(.pov:hover)')) this.surface.classList.add('pov-idle'); }, 2500);
    };
    for (const ev of ['pointermove', 'pointerdown', 'keydown']) this.surface.addEventListener(ev, wake);
    this.surface.addEventListener('pointerleave', () => { if (!this.video.paused) this.surface.classList.add('pov-idle'); });
    for (const v of [video, this.alt]) { v.addEventListener('pause', wake); v.addEventListener('play', wake); }
  }
  // The camera's on-screen display: its name, and the clock showing the
  // time in the recording.
  buildOsd() {
    const c = status && status.cameras.find(x => x.id === this.item.camera);
    // (Sound and full screen go back in the bar meanwhile.)
    if (this.ptools && this.el) this.box.querySelector('.controls').appendChild(this.ptools);
    if (!c) { this.osd.innerHTML = ''; return; }
    this.osd.innerHTML = overlayHtml(c, null, false, {rec: true, tools: '<span class="p-toolslot"></span>', extra: 'pov-osd'});
    const slot = this.osd.querySelector('.p-toolslot');
    if (slot && this.ptools) slot.replaceWith(this.ptools);
    this.osd.querySelectorAll('.fs-go').forEach(b => b.onclick = (e) => { e.stopPropagation(); fullscreen(this.surface); });
  }
  wire(video) {
    watchFps(video);
    const on = (ev, f) => video.addEventListener(ev, (e) => { if (video === this.video) f(e); });
    video.controls = false;
    on('timeupdate', () => { this.paint(); this.prepareNext(); });
    // Waiting for footage from the server: the clock (which follows the
    // picture, so it has stopped) turns red until the picture moves again.
    const stallClk = (yes) => { const k = this.osd && this.osd.querySelector('.p-clock'); if (k) k.classList.toggle('stalled', yes); };
    on('waiting', () => { clearTimeout(this._stallT); this._stallT = setTimeout(() => stallClk(video === this.video && !video.paused && video.readyState < 3), 500); });
    for (const ev of ['playing', 'canplaythrough', 'pause', 'emptied', 'seeked']) on(ev, () => { clearTimeout(this._stallT); stallClk(false); });
    on('play', () => this.paintButtons());
    on('pause', () => this.paintButtons());
    on('loadedmetadata', () => this.paint());
    on('ended', () => this.next());
    on('error', () => {
      if (!video.getAttribute('src') || !this.item) return;
      // (Converted only when the browser can't decode it; a network error
      // is just reported.)
      if (!this.tc && convertedUrl(this.item.url) && formatError(video)) return this.useConverted();
      if (!this.msg) return;
      this.msg.hidden = false;
      this.msg.textContent = video.error && video.error.code === 4 && this.tc ? 'No recorded footage here — the file may have been deleted, or the camera was offline.'
        : 'This recording could not be played. Use Download and play it in VLC.';
      // The converted video failed: ask GAZE why (the video element can't
      // tell) and show that — not "no footage" when the file is there.
      if (this.tc) {
        const src = video.getAttribute('src'), ac = new AbortController();
        fetch(src, {cache: 'no-store', signal: ac.signal}).then(async r => {
          if (r.ok) { ac.abort(); return; }
          const j = await r.json().catch(() => ({}));
          if (j.error && video.getAttribute('src') === src && this.msg) this.msg.textContent = r.status === 404 ? 'No recorded footage here — the file may have been deleted, or the camera was offline.' : j.error[0].toUpperCase() + j.error.slice(1) + '. Use Download and play it in VLC.';
        }).catch(() => {});
      }
    });
    // Some browsers "play" unsupported video as sound only: no picture size.
    on('loadeddata', () => {
      if (!this.tc && this.item && video.videoWidth === 0 && convertedUrl(this.item.url)) this.useConverted();
    });
    on('playing', () => { if (this.msg) this.msg.hidden = true; });
    video.addEventListener('click', singleClick(() => { if (video === this.video) video.paused ? video.play() : video.pause(); }));
  }
  setHidden(h) { for (const v of [this.video, this.alt]) v.hidden = h; }
  // In the last seconds of a file, find and load the next one in the hidden player.
  async prepareNext() {
    if (!this.item || this.item.kind === 'clip' || this.tc || this.preparing) return;
    const left = this.dur() - this.cur();
    if (!(left > 0 && left < 8)) return;
    if (this.nextSeg && this.nextSeg.after === this.item.name) return;
    this.preparing = true;
    try {
      const end = new Date(new Date(this.item.file_start).getTime() + this.dur() * 1000 - 2000);
      const [t] = await api(`api/timeline?cameras=${enc(this.item.camera)}&from=${enc(end.toISOString())}&to=${enc(new Date(end.getTime() + 86400000).toISOString())}`);
      const seg = t && t.segments.find(x => x.kind === 'recording' && x.name !== this.item.name && new Date(x.start) >= end - 5000);
      this.nextSeg = {after: this.item.name, seg};
      if (seg) { this.alt.preload = 'auto'; this.alt.src = seg.url; this.alt.dataset.url = seg.url; }
    } catch (e) {} finally { this.preparing = false; }
  }
  build() {
    this.box.innerHTML = `
      <div class="scrub"><div class="track"></div><div class="sel" hidden></div><div class="fill"></div>
        <div class="handle in" hidden title="Clip start"></div><div class="handle out" hidden title="Clip end"></div>
        <div class="head"></div><div class="preview" hidden><div class="img"></div><div class="t"></div></div></div>
      <div class="controls">
        <button type="button" class="p-play primary">▶</button>
        <button type="button" class="p-back" title="Back one frame (pauses)">−1 frame</button>
        <button type="button" class="p-fwd" title="Forward one frame (pauses)">+1 frame</button>
        <select class="p-speed"><option value="0.5">0.5×</option><option value="1" selected>1×</option><option value="2">2×</option><option value="4">4×</option><option value="8">8×</option><option value="16">16×</option></select>
        <span class="timecode p-time"></span>
        <span class="spacer"></span>
        <button type="button" class="p-in" title="The clip starts here">${CLIP_IN}</button>
        <button type="button" class="p-out" title="The clip ends here">${CLIP_OUT}</button>
        <button type="button" class="p-clip" hidden>⇩ Download clip</button>
        <a class="btn p-dl" title="Download the whole file">⇩ File</a>
        <span class="vol snd-wrap p-tools"><button type="button" class="fsbtn p-mute" title="Mute / unmute">🔊</button><input type="range" class="snd-vol p-vol" min="0" max="1" step="0.05" value="1" title="Volume"></span>
      </div>`;
    const q = (s) => this.box.querySelector(s);
    this.el = {scrub: q('.scrub'), fill: q('.fill'), head: q('.head'), sel: q('.sel'), hin: q('.handle.in'), hout: q('.handle.out'),
      prev: q('.preview'), pimg: q('.preview .img'), pt: q('.preview .t'), time: q('.p-time'), play: q('.p-play'), clip: q('.p-clip')};
    q('.p-play').onclick = () => this.video.paused ? this.video.play() : this.video.pause();
    q('.p-back').onclick = () => this.stepFrame(-1);
    q('.p-fwd').onclick = () => this.stepFrame(1);
    q('.p-speed').onchange = (e) => this.video.playbackRate = +e.target.value;
    q('.p-in').onclick = () => { this.inT = this.cur(); if (this.outT != null && this.outT <= this.inT) this.outT = null; this.paint(); };
    q('.p-out').onclick = () => { this.outT = this.cur(); if (this.inT == null || this.inT >= this.outT) this.inT = Math.max(0, this.outT - 30); this.paint(); };
    const vol = q('.p-vol'), mute = q('.p-mute');
    const paintVol = () => { const m = this.video.muted || this.video.volume === 0; mute.textContent = m ? '🔇' : this.video.volume < 0.5 ? '🔉' : '🔊'; vol.value = this.video.muted ? 0 : this.video.volume; };
    // Starts muted every time (the volume is remembered, the sound isn't on).
    const v0 = store.get('volume', 1);
    for (const v of [this.video, this.alt]) { v.volume = v0; v.muted = true; }
    mute.onclick = () => { const m = !this.video.muted; for (const v of [this.video, this.alt]) v.muted = m; if (!m && this.video.volume === 0) this.video.volume = this.alt.volume = 0.5; paintVol(); };
    vol.oninput = () => { for (const v of [this.video, this.alt]) { v.volume = +vol.value; v.muted = +vol.value === 0; } store.set('volume', +vol.value); paintVol(); };
    paintVol();
    this.ptools = q('.p-tools');
    this.el.clip.onclick = () => this.downloadClip();
    this.dl = q('.p-dl');
    this.wireScrub();
  }
  dur() {
    if (this.tc) return this.base + (isFinite(this.video.duration) ? this.video.duration : 0);
    const d = this.video.duration; return isFinite(d) && d > 0 ? d : 0;
  }
  // Position in the recording, in seconds.
  cur() { return this.base + this.video.currentTime; }
  seekTo(t, play) {
    if (!this.tc) { this.video.currentTime = t; if (play) this.video.play().catch(() => {}); return; }
    const wasPlaying = play ?? !this.video.paused;
    this.base = Math.max(0, t);
    this.video.src = convertedAt(this.item.url, this.base);
    this.video.playbackRate = +this.box.querySelector('.p-speed').value;
    if (wasPlaying) this.video.play().catch(() => {});
    this.paint();
  }
  // Switch to the converted stream, keeping the position.
  useConverted() {
    const t = this.tc ? this.cur() : (this.video.currentTime || this.item.offset || 0);
    this.tc = true;
    markNoNative(playerKey(this.item));
    if (this.msg) { this.msg.hidden = false; this.msg.textContent = 'Converting for this browser…'; }
    this.seekTo(t, true);
  }
  wallAt(t) { return new Date(new Date(this.item.file_start).getTime() + t * 1000); }
  async load(item, autoplay = true) {
    if (!this.el) this.build();
    this.item = item; this.inT = this.outT = null;
    if (this.msg) this.msg.hidden = true;
    const start = item.offset || 0;
    // Known not to play here: go straight to the converted stream.
    this.tc = (dataSaver || noNativePlayback.has(playerKey(item))) && !!convertedUrl(item.url);
    this.base = 0;
    if (this.tc) {
      this.seekTo(start, autoplay);
    } else {
      this.dropHls();
      // A recording: streamed in pieces (opens and jumps without reading
      // the file through, see hls.rs); otherwise the file itself.
      const hu = item.kind !== 'clip' && hlsReady() && /^media\/[^/]+\/(rec|tl)\//.test(item.url) && item.url.replace(/^media\//, 'api/hls-file/');
      if (hu) this.openHls(hu, item, start, autoplay);
      else this.openFile(item, start, autoplay);
    }
    this.dl.href = item.url + '?download=1';
    this.marks = item.marks || [];
    this.buildOsd();
    this.paint();
    // The time-lapse pictures around this footage (the timelines' own, by the clock).
    const w0 = new Date(item.file_start).getTime();
    if (TIMELAPSE && isFinite(w0)) { await scrubLoad(item.camera, w0 - HOUR_MS, w0 + 3 * HOUR_MS); scrubWarm(item.camera, w0, w0 + 2 * HOUR_MS, w0 + (item.offset || 0) * 1000); }
  }
  openFile(item, start, autoplay) {
    const v = this.video;
    v.src = item.url;
    v.playbackRate = +this.box.querySelector('.p-speed').value;
    const seek = () => { v.currentTime = start; if (autoplay) v.play().catch(() => {}); };
    if (v.readyState >= 1) seek(); else v.addEventListener('loadedmetadata', seek, {once: true});
  }
  openHls(url, item, start, autoplay) {
    const v = this.video;
    const h = this._hls = new hlsLib({autoStartLoad: false, maxBufferLength: 20, backBufferLength: 30, startFragPrefetch: true,
      manifestLoadingMaxRetry: 1, levelLoadingMaxRetry: 1, fragLoadingMaxRetry: 2});
    h.attachMedia(v);
    h.on(hlsLib.Events.MANIFEST_PARSED, () => {
      if (this._hls !== h) return;
      h.startLoad(start);
      v.currentTime = start; v.playbackRate = +this.box.querySelector('.p-speed').value;
      if (autoplay) v.play().catch(() => {});
    });
    h.on(hlsLib.Events.ERROR, (_, d) => {
      if (!d.fatal || this._hls !== h) return;
      // Can't be streamed in pieces here: the file itself.
      this.dropHls();
      if (this.item === item) this.openFile(item, start, autoplay);
    });
    h.loadSource(url);
  }
  dropHls() { if (this._hls) { const h = this._hls; this._hls = null; h.destroy(); } }
  // While dragging: the time-lapse picture of moment `t` over the whole
  // video (the full-quality video is loaded there on release).
  showTimelapse(t) {
    const ov = this.tlap; if (!ov || !this.item) return;
    const want = this.tlapWant = t;
    scrubShow(ov, this.item.camera, this.wallAt(t).getTime(), this.surface.clientWidth, this.surface.clientHeight, false).then(r => {
      if (r && this.tlapWant === want) ov.hidden = false;
    });
  }
  hideTimelapse() {
    const ov = this.tlap; if (!ov || ov.hidden) return;
    this.tlapWant = null;
    const v = this.video, t0 = performance.now();
    const check = () => { if ((v.readyState >= 2 && !v.seeking) || performance.now() - t0 > 5000) ov.hidden = true; else setTimeout(check, 80); };
    setTimeout(check, 60);
  }
  // Dragging the bar: the recording itself, in a copy of the video laid over the picture and moved
  // to the pointer as fast as the browser can seek (the player jumps there on release). A converted
  // stream (the browser can't play the file) can't be moved like that: its time-lapse pictures stand in.
  showScrubVideo(t) {
    if (this.tc) { this.showTimelapse(t); return; }
    let v = this.scrubV;
    if (!v) {
      v = this.scrubV = document.createElement('video');
      v.muted = true; v.playsInline = true; v.preload = 'auto'; v.className = 'pov-scrubv'; v.hidden = true;
      this.surface.insertBefore(v, this.tlap);
      // Each seek done: on to where the pointer is now (one at a time, so it keeps up).
      v.addEventListener('seeked', () => {
        if (this.svWant == null) return;
        if (Math.abs(this.svWant - v.currentTime) > 0.05) { v.currentTime = this.svWant; return; }
        v.hidden = false;
      });
      v.addEventListener('loadedmetadata', () => { if (this.svWant != null) v.currentTime = this.svWant; });
    }
    v.style.objectFit = getComputedStyle(this.video).objectFit;
    this.svWant = t;
    if (this.svSrc !== this.item.url) { this.svSrc = this.item.url; v.hidden = true; v.src = this.item.url; return; }
    if (v.readyState >= 1 && !v.seeking) v.currentTime = t;
  }
  // Released: the copy stays over the picture until the player shows the moment itself.
  hideScrubVideo() {
    const sv = this.scrubV; this.svWant = null;
    if (!sv || sv.hidden) return;
    const v = this.video, t0 = performance.now();
    const check = () => { if (this.svWant != null) return; if ((v.readyState >= 2 && !v.seeking) || performance.now() - t0 > 5000) sv.hidden = true; else setTimeout(check, 80); };
    setTimeout(check, 60);
  }
  // One frame back or forward, paused there.
  stepFrame(n) {
    if (!this.item) return;
    const v = this.video;
    v.pause();
    const t = Math.min(this.dur(), Math.max(0, this.cur() + n / videoFps(v)));
    if (this.tc) this.seekTo(t, false); else v.currentTime = t;
    this.paint();
  }
  stop() {
    this.dropHls();
    for (const v of [this.video, this.alt]) { v.pause(); v.removeAttribute('src'); v.load(); }
    this.item = null; this.nextSeg = null;
    if (this.tlap) this.tlap.hidden = true;
    if (this.scrubV) { this.scrubV.hidden = true; this.svWant = null; }
    if (this.osd) this.osd.innerHTML = '';
  }
  paintButtons() { if (this.el) this.el.play.textContent = this.video.paused ? '▶' : '❚❚'; }
  // (`at`: the moment being dragged to, shown before the player is there.)
  paint(at) {
    if (!this.el || !this.item) return;
    const d = this.dur() || 1, t = at ?? this.cur(), pct = (x) => Math.min(100, Math.max(0, x / d * 100)) + '%';
    this.el.fill.style.width = pct(t);
    this.el.head.style.left = pct(t);
    this.el.time.textContent = `${fmtTime(this.wallAt(t))} · ${fmtClock(t)} / ${fmtClock(d)}`;
    const clk = this.osd && this.osd.querySelector('.p-clock');
    if (clk) clk.textContent = fmtDate(this.wallAt(t), clk.dataset.fmt || undefined);
    const hasSel = this.inT != null && this.outT != null;
    this.el.hin.hidden = this.inT == null; this.el.hout.hidden = this.outT == null; this.el.sel.hidden = !hasSel;
    if (this.inT != null) this.el.hin.style.left = pct(this.inT);
    if (this.outT != null) this.el.hout.style.left = pct(this.outT);
    if (hasSel) { this.el.sel.style.left = pct(this.inT); this.el.sel.style.width = `calc(${pct(this.outT)} - ${pct(this.inT)})`; }
    this.el.clip.hidden = !hasSel;
    if (hasSel) this.el.clip.textContent = `⇩ Download clip (${fmtClock(this.outT - this.inT)})`;
    this.el.scrub.querySelectorAll('.mark').forEach(m => m.remove());
    for (const m of this.marks) {
      // A time, or {t, cls, title} (alertMarks: when the AI first and last saw someone).
      const o = typeof m === 'object' && m ? m : {t: m};
      const x = (new Date(o.t).getTime() - new Date(this.item.file_start).getTime()) / 1000;
      if (x >= 0 && x <= d) {
        const e = document.createElement('div'); e.className = 'mark' + (o.cls ? ' ' + o.cls : ''); e.style.left = pct(x);
        if (o.title) { e.title = o.title; e.onclick = (ev) => { ev.stopPropagation(); this.seekTo(x); }; }
        this.el.scrub.appendChild(e);
      }
    }
    this.paintButtons();
  }
  // The time-lapse picture of that moment, as big as its detail allows: up
  // to the time-lapse picture's own size (Recording & storage → Time-lapse
  // pictures), and a third of the player's width.
  showPreview(t, x) {
    const p = this.el.prev;
    p.hidden = false;
    this.el.pt.textContent = fmtTime(this.wallAt(t)) + ' · ' + fmtClock(t);
    const want = this.prevWant = t;
    const place = (w) => { p.style.left = Math.min(Math.max(x, w / 2 + 4), this.el.scrub.clientWidth - w / 2 - 4) + 'px'; };
    place(this.prevW || 192);
    // Real moving pictures: a small hidden player of the recording being
    // watched is moved to the pointer (as fast as it can seek) and shown over
    // the time-lapse picture, which stands in until it has a frame.
    this.previewVideo(t, place);
    const W = this.wallAt(t).getTime();
    scrubNeed(this.item.camera, W).then(() => {
      const f = scrubFind(this.item.camera, W);
      if (!f || this.prevWant !== want) return;
      const m = f.m, a = this.prevAspect || m.aspect || m.tw / m.th || 16 / 9;
      const w = Math.round(Math.max(192, Math.min(m.tw || 256, this.surface.clientWidth / 3, 480))), h = Math.round(w / a);
      if (this.prevVideoOk) return;
      Object.assign(this.el.pimg.style, {width: w + 'px', height: h + 'px'}); this.prevW = w; place(w);
      scrubStyle(this.el.pimg, this.item.camera, W, w, h);
    });
  }
  // The camera's sub-stream recordings around this footage: what the hover
  // preview plays (light to decode and seek, never the HD file).
  previewSegs() {
    const it = this.item, key = it.camera + '|' + it.file_start;
    if (this._psKey === key) return this._ps;
    this._psKey = key; this._ps = null;
    const w = new Date(it.file_start).getTime();
    api(`api/timeline?cameras=${enc(it.camera)}&from=${enc(new Date(w - 3600000).toISOString())}&to=${enc(new Date(w + 4 * 3600000).toISOString())}`).then(r => {
      if (this._psKey !== key) return;
      this._ps = ((r[0] && r[0].segments) || []).filter(x => streamOf(x) === 'sub' && x.kind !== 'clip').map(x => ({url: x.url, a: new Date(x.start).getTime(), b: new Date(x.end).getTime()}));
    }).catch(() => { if (this._psKey === key) this._ps = []; });
    return null;
  }
  // The file being watched itself (same picture, same colours); a converted stream (the browser
  // can't play the file) uses the sub-stream recordings of that time instead.
  previewVideo(t, place) {
    if (!this.item) return;
    const own = !this.tc, W = this.wallAt(t).getTime(), segs = own ? null : this.previewSegs();
    const seg = own ? {url: this.item.url, a: new Date(this.item.file_start).getTime()} : segs && segs.find(x => x.a <= W && W < x.b + 1000);
    let v = this.pvVideo;
    if (!seg) { if (v) { v.style.visibility = 'hidden'; this.prevVideoOk = false; } return; }   // no sub-stream footage here: the time-lapse pictures
    if (!v) {
      v = this.pvVideo = document.createElement('video');
      v.muted = true; v.playsInline = true; v.preload = 'auto'; v.className = 'pv-v'; v.style.visibility = 'hidden';
      this.el.pimg.appendChild(v);
      const seek = () => { this.pvBusy = true; if (v.fastSeek) v.fastSeek(this.pvTarget); else v.currentTime = this.pvTarget; };
      this.pvSeek = seek;
      v.addEventListener('seeked', () => {
        this.pvBusy = false;
        if (Math.abs(this.pvTarget - v.currentTime) > 0.1) { seek(); return; }
        if (v.videoWidth) {
          this.prevAspect = v.videoWidth / v.videoHeight;
          const w = Math.round(Math.max(224, Math.min(this.surface.clientWidth / 3, 400))), h = Math.round(w / this.prevAspect);
          Object.assign(this.el.pimg.style, {width: w + 'px', height: h + 'px', border: '0'});
          this.prevW = w; this.prevVideoOk = true; this.pvPlace && this.pvPlace(w);
          v.style.visibility = 'visible';
        }
      });
    }
    this.pvPlace = place;
    this.pvTarget = own ? t : (W - seg.a) / 1000;
    if (this.pvSrc !== seg.url) {
      this.pvSrc = seg.url; this.prevVideoOk = false; this.pvBusy = false; v.style.visibility = 'hidden';
      v.src = seg.url;
      v.addEventListener('loadedmetadata', () => { if (!this.pvBusy) this.pvSeek(); }, {once: true});
    } else if (!this.pvBusy && v.readyState >= 1) this.pvSeek();
  }
  wireScrub() {
    const sc = this.el.scrub;
    const tAt = (e) => { const r = sc.getBoundingClientRect(); const x = Math.min(Math.max(e.clientX - r.left, 0), r.width); return [x / r.width * this.dur(), x]; };
    let drag = null;
    sc.addEventListener('pointermove', (e) => {
      if (!this.item) return;
      const [t, x] = tAt(e);
      this.showPreview(t, x);
      if (!drag) return;
      if (drag === 'head') {
        // The recording itself follows the pointer (showScrubVideo); the player moves on release.
        this.showScrubVideo(t);
        this.paint(t);
      } else if (drag === 'in') { this.inT = Math.min(t, (this.outT ?? this.dur()) - 1); this.paint(); }
      else if (drag === 'out') { this.outT = Math.max(t, (this.inT ?? 0) + 1); this.paint(); }
    });
    sc.addEventListener('pointerleave', () => { if (!drag) this.el.prev.hidden = true; });
    sc.addEventListener('pointerdown', (e) => {
      if (!this.item) return;
      sc.setPointerCapture(e.pointerId);
      drag = e.target.classList.contains('in') ? 'in' : e.target.classList.contains('out') ? 'out' : 'head';
      if (drag === 'head') {
        this.wasPlaying = !this.video.paused; this.video.pause();
        this.showScrubVideo(tAt(e)[0]);
      }
    });
    const end = (e) => {
      if (!drag) return;
      if (drag === 'head') { this.seekTo(tAt(e)[0], this.wasPlaying); this.hideTimelapse(); this.hideScrubVideo(); }
      drag = null; this.el.prev.hidden = true; this.paint();
    };
    sc.addEventListener('pointerup', end);
    sc.addEventListener('pointercancel', end);
  }
  downloadClip() {
    if (this.inT == null || this.outT == null) return;
    exportVideo(this.item.camera, this.wallAt(this.inT).getTime(), this.wallAt(this.outT).getTime());
  }
  // Continue with the camera's next recording when a file ends.
  async next() {
    if (!this.item || this.item.kind === 'clip') return;
    // Ready in the hidden player: swap players without a gap.
    const pre = this.nextSeg && this.nextSeg.after === this.item.name && this.nextSeg.seg;
    if (pre && !this.tc && this.alt.dataset.url === pre.url && this.alt.readyState >= 2) {
      const old = this.video;
      this.dropHls();  // the player left behind
      [this.video, this.alt] = [this.alt, old];
      this.video.style.visibility = ''; old.style.visibility = 'hidden';
      this.video.playbackRate = old.playbackRate; this.video.muted = old.muted;
      this.item = {...this.item, url: pre.url, name: pre.name, file_start: pre.start, offset: 0};
      this.inT = this.outT = null; this.base = 0;
      this.video.currentTime = 0;
      this.video.play().catch(() => {});
      old.pause();
      this.dl.href = pre.url + '?download=1';
      this.paint();
      return;
    }
    const end = new Date(new Date(this.item.file_start).getTime() + this.dur() * 1000 - 2000);
    try {
      const [t] = await api(`api/timeline?cameras=${enc(this.item.camera)}&from=${enc(end.toISOString())}&to=${enc(new Date(end.getTime() + 86400000).toISOString())}`);
      const seg = t && t.segments.find(s => s.kind === 'recording' && s.name !== this.item.name && new Date(s.start) >= end - 5000);
      if (seg) this.load({...this.item, url: seg.url, name: seg.name, file_start: seg.start, offset: 0});
    } catch (e) {}
  }
}

function pauseAllPlayback() {
  document.querySelectorAll('video').forEach(v => { if (!v.paused) v.pause(); });
}

// ======================================================================
// Live dashboard
// ======================================================================
let focusId = null, focusPlayback = null, editing = false, layout = [], dashIds = '';
const unbinders = new Map();
const store = {
  get: (k, d) => { try { const v = localStorage.getItem('nvr-' + k); return v === null ? d : JSON.parse(v); } catch (e) { return d; } },
  set: (k, v) => { try { localStorage.setItem('nvr-' + k, JSON.stringify(v)); } catch (e) {} },
};
// Camera group shown ('' = all cameras), video-wall state, and the camera
// enlarged on the wall (click a tile; click again to go back).
let groupId = store.get('group', ''), wall = false, wallSolo = null;

const groups = () => (status && status.dashboard.groups) || [];
const group = () => groups().find(g => g.id === groupId) || null;
// Cameras ticked by hand in the camera menu (this browser), shown when
// groupId is PICK.
const PICK = '~pick';
let pickIds = store.get('pick-cams', []);
function viewCams() {
  if (groupId === PICK) {
    const l = status.cameras.filter(c => pickIds.includes(c.id));
    return l.length ? l : status.cameras;
  }
  const g = group();
  if (!g) return status.cameras;
  return g.cameras.map(id => cam(id)).filter(Boolean);
}
// One layout: full screen shows the Live page's own grid, made as big as
// the screen allows.
const layoutKey = () => 'tiles';

// Grid layout: 12 columns. Normal view: rows are 16:9 for square units.
// Video wall: the layout is scaled to exactly fill the screen.
function defaultLayout(cams) {
  const n = cams.length;
  if (!n) return [];
  const cols = n <= 1 ? 1 : n <= 4 ? 2 : n <= 9 ? 3 : 4, w = 12 / cols;
  return cams.map((c, i) => ({camera: c.id, x: (i % cols) * w, y: Math.floor(i / cols) * w, w, h: w}));
}
function currentLayout() {
  const cams = viewCams(), owner = group() || status.dashboard;
  // Cameras ticked by hand: in the saved order, arranged evenly.
  if (groupId === PICK) {
    const order = (status.dashboard.tiles || []).slice().sort((a, b) => a.y - b.y || a.x - b.x).map(t => t.camera);
    return defaultLayout([...cams].sort((a, b) => (order.indexOf(a.id) + 1 || 1e9) - (order.indexOf(b.id) + 1 || 1e9)));
  }
  const saved = (owner[layoutKey()] || []).filter(t => cams.some(c => c.id === t.camera)).map(t => ({...t}));
  if (!saved.length) return defaultLayout(cams);
  const missing = cams.filter(c => !saved.some(t => t.camera === c.id));
  let maxY = saved.reduce((m, t) => Math.max(m, t.y + t.h), 0);
  for (const c of missing) { saved.push({camera: c.id, x: 0, y: maxY, w: 4, h: 4}); maxY += 4; }
  return saved;
}
const overlaps = (a, b) => a !== b && a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
// Push tiles out of the way of `moved`, then pull everything up.
function settle(tiles, moved) {
  let changed = true, guard = 0;
  while (changed && guard++ < 200) {
    changed = false;
    for (const t of tiles) {
      const hit = tiles.find(o => o !== t && overlaps(o, t) && (o === moved || o.y <= t.y));
      if (hit && t !== moved) { t.y = hit.y + hit.h; changed = true; }
    }
  }
  for (const t of [...tiles].sort((a, b) => a.y - b.y)) {
    while (t.y > 0 && !tiles.some(o => overlaps(o, {...t, y: t.y - 1}) && o !== t)) t.y--;
  }
}

const phoneGrid = () => ($('dash').clientWidth || window.innerWidth) < 640;
// Columns on a phone: one full-width camera per row unless this phone was
// set to two (Edit layout on the phone).
const phoneCols = () => store.get('phone-cols', 1) === 2 ? 2 : 1;
function renderPhoneEditor() {
  const dash = $('dash'), all = viewCams();
  const order = layout.map(t => t.camera).filter(id => cam(id));
  const hidden = all.filter(c => !order.includes(c.id)).map(c => c.id);
  let cols = phoneCols();
  const ids = [...order, ...hidden], shown = new Set(order.length ? order : all.map(c => c.id));
  const draw = () => {
    dash.style.height = '';
    dash.innerHTML = `<div class="phone-edit card">
      <div class="row" style="justify-content:space-between"><b>Phone layout</b>
        <span class="seg" id="pe-cols"><button type="button" data-c="1" class="${cols === 1 ? 'on' : ''}">1 column</button><button type="button" data-c="2" class="${cols === 2 ? 'on' : ''}">2 columns</button></span></div>
      <div class="hint">Order the cameras and choose which to show on this phone. Saved for your account on phones only.</div>
      ${ids.map((id, i) => `<div class="pe-row ${shown.has(id) ? '' : 'off'}" data-id="${esc(id)}">
        <label class="check"><input type="checkbox" ${shown.has(id) ? 'checked' : ''}> ${esc((cam(id) || {}).name || id)}</label>
        <span><button type="button" class="small" data-mv="-1" ${i === 0 ? 'disabled' : ''} title="Move up">▲</button><button type="button" class="small" data-mv="1" ${i === ids.length - 1 ? 'disabled' : ''} title="Move down">▼</button></span></div>`).join('')}
    </div>`;
    dash.querySelectorAll('#pe-cols button').forEach(b => b.onclick = () => { cols = +b.dataset.c; store.set('phone-cols', cols); apply(); draw(); });
    dash.querySelectorAll('.pe-row').forEach(r => {
      const id = r.dataset.id;
      r.querySelector('input').onchange = (e) => { if (e.target.checked) shown.add(id); else shown.delete(id); apply(); draw(); };
      r.querySelectorAll('[data-mv]').forEach(b => b.onclick = () => {
        const i = ids.indexOf(id), j = i + +b.dataset.mv;
        [ids[i], ids[j]] = [ids[j], ids[i]]; apply(); draw();
      });
    });
  };
  // The layout that "Save layout" stores.
  const apply = () => {
    const w = 12 / cols;
    layout = ids.filter(id => shown.has(id)).map((id, i) => ({camera: id, x: (i % cols) * w, y: Math.floor(i / cols) * w, w, h: w}));
  };
  apply(); draw();
}
function dashMetrics() {
  if (wall) {
    // The Live page's grid, as big as the screen allows (same shapes, same
    // places), in the middle of the screen.
    const W = window.innerWidth, H = window.innerHeight;
    const rows = Math.max(1, layout.reduce((m, t) => Math.max(m, t.y + t.h), 0));
    let colW = W / 12, rowH = colW * 9 / 16;
    if (rows * rowH > H) { const f = H / (rows * rowH); colW *= f; rowH *= f; }
    return {W, H, colW, rowH, ox: (W - 12 * colW) / 2, oy: (H - rows * rowH) / 2, narrow: false, gap: 2};
  }
  const W = $('dash').clientWidth || 800;
  let colW = W / 12, rowH = colW * 9 / 16, ox = 0;
  // Shrink the grid so every camera fits in this browser window (no
  // scrolling the page): same shapes, as big as the window allows.
  if (W >= 640 && !editing && !wallSolo && layout.length) {
    const rows = Math.max(1, layout.reduce((m, t) => Math.max(m, t.y + t.h), 0));
    const top = $('dash').getBoundingClientRect().top;
    const avail = window.innerHeight - Math.max(0, top) - 60; // room for the hardware bar below
    if (avail > 160 && rows * rowH > avail) {
      const f = avail / (rows * rowH);
      colW *= f; rowH *= f; ox = (W - 12 * colW) / 2;
    }
  }
  return {W, colW, rowH, ox, oy: 0, narrow: W < 640, gap: 8};
}

function renderGroupSelect() {
  const btn = $('grp-sel');
  if (groupId && groupId !== PICK && !group()) groupId = '';
  const g = group(), n = viewCams().length;
  btn.textContent = (groupId === PICK ? `${n} chosen camera${n === 1 ? '' : 's'}` : g ? `${g.name} (${g.cameras.length})` : `All cameras (${status.cameras.length})`) + ' ▾';
  if (!$('cam-pick-menu').hidden) paintCamPick();
  const many = groups().length > 0;
  $('grp-prev').hidden = $('grp-next').hidden = !many;
  $('wall-cycle').parentElement.hidden = $('wall-cycle-s').hidden = !many;
}

// The grid's pictures (and their video connections) only exist while the
// grid is on screen: on other pages, or with one camera open, nothing is
// streamed for it (they come back when the grid is shown again; a picture
// left a moment ago carries on without reconnecting).
function dropGrid() {
  for (const u of unbinders.values()) u();
  unbinders.clear();
  const d = $('dash'); if (d && d.firstChild) d.innerHTML = '';
  dashIds = null;
}
function renderDash() {
  const dash = $('dash');
  if (!status) return;
  if (page !== 'live' || (focusId && !wall)) { dropGrid(); return; }
  renderGroupSelect();
  const cams = viewCams();
  $('no-cameras').hidden = status.cameras.length > 0;
  if (!status.cameras.length && page === 'live') setTimeout(autoScanForCameras, 0);
  $('dash-bar').hidden = !status.cameras.length;
  dashIds = dashKey();
  if (!editing) layout = currentLayout();
  for (const u of unbinders.values()) u();
  unbinders.clear();
  dash.innerHTML = '';
  dash.classList.toggle('editing', editing);
  $('live-grid').classList.toggle('editing-wall', editing && wall);
  // Camera pictures always stretch to fill their box.
  dash.classList.add('fit-stretch');
  // Phones: a simple list to order and show/hide cameras instead of
  // dragging tiles around (which doesn't work well with a finger).
  if (editing && !wall && phoneGrid()) { renderPhoneEditor(); $('dash-info').textContent = ''; toggleEditButtons(); return; }
  // Phones show the cameras in order (top to bottom, left to right).
  if (!editing && phoneGrid()) layout = [...layout].sort((a, b) => a.y - b.y || a.x - b.x);
  const shown = wallSolo && !editing ? [{camera: wallSolo, x: 0, y: 0, w: 12, h: 12}] : layout;
  for (const t of shown) {
    const c = cam(t.camera);
    if (!c) continue;
    const q = feedQ(c, wallSolo === c.id ? 'focus' : 'grid');
    const el = document.createElement('div');
    el.className = 'surface tile';
    el.dataset.id = c.id;
    el.dataset.q = q;
    el.innerHTML = `<img alt=""><div class="msg">${c.enabled ? 'Connecting…' : 'Camera disabled'}</div>${overlayHtml(c, q)}${editing ? '<div class="rz"></div>' : ''}`;
    const img = el.querySelector('img');
    img.onload = () => { el.querySelector('.msg').hidden = true; };
    // Coming back to the Live page: the last picture seen is there from the
    // first paint (no "Connecting…", no black flash) until live frames arrive.
    const lastUrl = Live.urls.get(Live.key(c.id, q)) || Live.urls.get(Live.key(c.id, 'sub')) || Live.urls.get(Live.key(c.id, 'main'));
    if (lastUrl && c.enabled) {
      el.style.backgroundImage = `url("${lastUrl}")`; el.style.backgroundSize = '100% 100%';
      el.querySelector('.msg').hidden = true; img.decoding = 'sync';
    }
    unbinders.set(c.id, bindLive(img, c.id, q));
    offlineAfter(el.querySelector('.msg'), img);
    wireOverlay(el);
    if (!editing) wireTileControls(el, c);
    el.onclick = singleClick(() => {
      if (editing || document.fullscreenElement === el) return;
      if (wall) { wallSolo = wallSolo ? null : c.id; renderDash(); updateSubscriptions(); }
      else location.hash = '#live/' + enc(c.id);
    });
    if (editing) wireTileEdit(el, t);
    dash.appendChild(el);
  }
  placeTiles();
  const g = group();
  $('dash-info').textContent = editing
    ? 'Editing the layout (the Live page and full screen alike) — drag to move, drag the corner to resize'
    : cams.length ? `${cams.length} camera${cams.length > 1 ? 's' : ''}` + (g ? '' : '') : (g ? 'No cameras in this group — use Groups… to add some.' : '');
  toggleEditButtons();
}
// Before the first camera: scan the network right from the Live page.
$('nc-add').onclick = () => openCameraDialog();
// First run: bring in a backup from another GAZE (keeps the account just made).
$('nc-import').onclick = () => { if (!isAdmin()) return toast('Only an admin can import settings', true); $('nc-file').value = ''; $('nc-file').click(); };
$('nc-file').onchange = async () => {
  const f = $('nc-file').files[0]; if (!f) return;
  if (!confirm(`Import cameras and settings from “${f.name}”? Your sign-in stays as it is.`)) return;
  const b = $('nc-import'); b.disabled = true; b.textContent = 'Importing…';
  try {
    const r = await api('api/config/import?keep_login=true', {method: 'POST', body: f, headers: {'Content-Type': 'application/octet-stream'}});
    toast(r.message + (r.restart_required ? ' Restart GAZE to use the new web address.' : ''));
    await loadSettings(); await refreshStatus(); await loadKnownPeople().catch(() => {});
  } catch (e) { toast(e.message, true); } finally { b.disabled = false; b.textContent = '⤓ Import settings'; }
};
$('nc-scan').onclick = () => scanNetwork({btn: 'nc-scan', out: 'nc-out', nets: 'nc-nets'});
// The first time the page shows no cameras, look for them straight away.
let ncScanned = false;
function autoScanForCameras() {
  if (ncScanned || $('no-cameras').hidden || !me || me.role === 'viewer') return;
  ncScanned = true;
  scanNetwork({btn: 'nc-scan', out: 'nc-out', nets: 'nc-nets'});
}
$('nc-nets').value = store.get('scan-nets', '');
function dashKey() {
  return status.cameras.map(c => c.id + ':' + c.name + ':' + c.enabled + JSON.stringify(c.osd) + JSON.stringify(c.view)).join(',') + JSON.stringify(status.display) + JSON.stringify(status.dashboard) + groupId + wall + wallSolo;
}

function placeTiles() {
  const m = dashMetrics(), dash = $('dash'), g = m.gap / 2;
  let maxB = 0, y = 0;
  for (const el of dash.querySelectorAll('.tile')) {
    const t = wallSolo && !editing ? {x: 0, y: 0, w: 12, h: 12} : layout.find(x => x.camera === el.dataset.id);
    if (!t) continue;
    if (m.narrow && !editing) {
      // Phones: one camera across the whole width of the screen, the rest
      // stacked below (or two side by side, if chosen in the phone layout).
      const cols = phoneCols(), gap = 6;
      const i = [...dash.querySelectorAll('.tile')].indexOf(el), cw = (m.W - gap * (cols - 1)) / cols, h = cw * 9 / 16;
      const top = Math.floor(i / cols) * (h + gap);
      Object.assign(el.style, {left: (i % cols) * (cw + gap) + 'px', top: top + 'px', width: cw + 'px', height: h + 'px'});
      maxB = Math.max(maxB, top + h);
    } else {
      // One camera on its own in full screen: the whole screen.
      const solo = wallSolo && !editing;
      const rowH = solo ? m.H / 12 : m.rowH, colW = solo ? m.W / 12 : m.colW, ox = solo ? 0 : m.ox, oy = solo ? 0 : m.oy;
      Object.assign(el.style, {left: ox + t.x * colW + g + 'px', top: oy + t.y * rowH + g + 'px', width: t.w * colW - m.gap + 'px', height: t.h * rowH - m.gap + 'px'});
      maxB = Math.max(maxB, (t.y + t.h) * rowH);
    }
  }
  dash.style.height = wall ? '' : maxB + 'px';
}
window.addEventListener('resize', () => { if (page === 'live' && !focusId) placeTiles(); });

function wireTileEdit(el, t) {
  el.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    const m = dashMetrics(), resize = e.target.classList.contains('rz');
    const start = {x: e.clientX, y: e.clientY, tx: t.x, ty: t.y, tw: t.w, th: t.h};
    const ghost = document.createElement('div'); ghost.className = 'ghost'; $('dash').appendChild(ghost);
    el.classList.add('dragging');
    el.setPointerCapture(e.pointerId);
    const calc = (ev) => {
      const dx = (ev.clientX - start.x) / m.colW, dy = (ev.clientY - start.y) / m.rowH;
      if (resize) return {x: t.x, y: t.y, w: Math.max(1, Math.min(12 - t.x, Math.round(start.tw + dx))), h: Math.max(1, Math.round(start.th + dy))};
      return {x: Math.max(0, Math.min(12 - t.w, Math.round(start.tx + dx))), y: Math.max(0, Math.round(start.ty + dy)), w: t.w, h: t.h};
    };
    const move = (ev) => {
      const gr = calc(ev);
      Object.assign(ghost.style, {left: gr.x * m.colW + 'px', top: gr.y * m.rowH + 'px', width: gr.w * m.colW + 'px', height: gr.h * m.rowH + 'px'});
      if (resize) { el.style.width = (start.tw * m.colW - m.gap + ev.clientX - start.x) + 'px'; el.style.height = (start.th * m.rowH - m.gap + ev.clientY - start.y) + 'px'; }
      else { el.style.left = start.tx * m.colW + m.gap / 2 + ev.clientX - start.x + 'px'; el.style.top = start.ty * m.rowH + m.gap / 2 + ev.clientY - start.y + 'px'; }
    };
    const up = (ev) => {
      el.removeEventListener('pointermove', move); el.removeEventListener('pointerup', up);
      Object.assign(t, calc(ev));
      ghost.remove(); el.classList.remove('dragging');
      settle(layout, t);
      placeTiles();
    };
    el.addEventListener('pointermove', move); el.addEventListener('pointerup', up);
  });
}

async function saveDashboard(d) {
  await api('api/dashboard?device=' + deviceKind(), {method: 'PUT', json: d});
  status.dashboard = d;
}
$('dash-edit').onclick = () => { wallSolo = null; editing = true; renderDash(); };
$('dash-cancel').onclick = () => { editing = false; renderDash(); };
$('dash-auto').onclick = () => { layout = defaultLayout(viewCams()); renderDash(); };
$('dash-save').onclick = async () => {
  const d = JSON.parse(JSON.stringify(status.dashboard));
  const owner = groupId ? d.groups.find(g => g.id === groupId) : d;
  owner[layoutKey()] = layout.map(t => ({...t}));
  try { await saveDashboard(d); editing = false; renderDash(); toast('Layout saved'); }
  catch (e) { toast(e.message, true); }
};
// ---------- ready-made layouts ----------
// Each makes the spots for n cameras on the 12-column grid (a w × w tile
// is a 16:9 picture), big spots first; cameras beyond a layout's spots
// carry on in rows of small pictures underneath.
const SLOT = (x, y, w, h) => ({x, y, w, h});
const rowsOf = (y0, n, w) => Array.from({length: Math.max(0, n)}, (_, i) => SLOT((i % (12 / w)) * w, y0 + Math.floor(i / (12 / w)) * w, w, w));
const LAYOUTS = [
  {id: 'auto', name: 'Equal grid (best fit)', big: 0, make: (n) => { const c = n <= 1 ? 1 : n <= 4 ? 2 : n <= 9 ? 3 : n <= 16 ? 4 : 6; return rowsOf(0, n, 12 / c); }},
  {id: 'g2', name: '2 across', big: 0, make: (n) => rowsOf(0, n, 6)},
  {id: 'g3', name: '3 across', big: 0, make: (n) => rowsOf(0, n, 4)},
  {id: 'g4', name: '4 across', big: 0, make: (n) => rowsOf(0, n, 3)},
  {id: 'g6', name: '6 across', big: 0, make: (n) => rowsOf(0, n, 2)},
  {id: '1+5', name: '1 big + 5 around', big: 1, make: (n) => [SLOT(0, 0, 8, 8), SLOT(8, 0, 4, 4), SLOT(8, 4, 4, 4), SLOT(0, 8, 4, 4), SLOT(4, 8, 4, 4), SLOT(8, 8, 4, 4), ...rowsOf(12, n - 6, 4)]},
  {id: '1+7', name: '1 big + 7 around', big: 1, make: (n) => [SLOT(0, 0, 9, 9), SLOT(9, 0, 3, 3), SLOT(9, 3, 3, 3), SLOT(9, 6, 3, 3), SLOT(0, 9, 3, 3), SLOT(3, 9, 3, 3), SLOT(6, 9, 3, 3), SLOT(9, 9, 3, 3), ...rowsOf(12, n - 8, 3)]},
  {id: '1c12', name: '1 big in the middle + 12 around', big: 1, make: (n) => [SLOT(3, 3, 6, 6),
    ...[0, 3, 6, 9].map(x => SLOT(x, 0, 3, 3)), SLOT(0, 3, 3, 3), SLOT(9, 3, 3, 3), SLOT(0, 6, 3, 3), SLOT(9, 6, 3, 3), ...[0, 3, 6, 9].map(x => SLOT(x, 9, 3, 3)), ...rowsOf(12, n - 13, 3)]},
  {id: '1+2', name: '1 big + 2 beside', big: 1, make: (n) => [SLOT(0, 0, 8, 8), SLOT(8, 0, 4, 4), SLOT(8, 4, 4, 4), ...rowsOf(8, n - 3, 4)]},
  {id: '1top', name: '1 big + strip below', big: 1, make: (n) => [SLOT(0, 0, 12, 12), ...rowsOf(12, n - 1, 3)]},
  {id: '1+2m', name: '1 big + 2 medium + small', big: 3, make: (n) => [SLOT(0, 0, 8, 8), SLOT(8, 0, 4, 4), SLOT(8, 4, 4, 4), ...rowsOf(8, n - 3, 3)]},
  {id: '2+', name: '2 big + small below', big: 2, make: (n) => [SLOT(0, 0, 6, 6), SLOT(6, 0, 6, 6), ...rowsOf(6, n - 2, 3)]},
  {id: '2col', name: '2 big stacked + column', big: 2, make: (n) => [SLOT(0, 0, 8, 8), SLOT(0, 8, 8, 8), SLOT(8, 0, 4, 4), SLOT(8, 4, 4, 4), SLOT(8, 8, 4, 4), SLOT(8, 12, 4, 4), ...rowsOf(16, n - 6, 4)]},
  {id: '3+', name: '3 big + small below', big: 3, make: (n) => [SLOT(0, 0, 4, 4), SLOT(4, 0, 4, 4), SLOT(8, 0, 4, 4), ...rowsOf(4, n - 3, 3)]},
  {id: '4+', name: '4 big + small below', big: 4, make: (n) => [SLOT(0, 0, 6, 6), SLOT(6, 0, 6, 6), SLOT(0, 6, 6, 6), SLOT(6, 6, 6, 6), ...rowsOf(12, n - 4, 3)]},
];
// Filling the dead space. A layout's own spots keep their shape (that is what its picture promises); the
// cameras beyond them are laid in rows that reach the full width (not a last row left half empty), with
// pictures as near the layout's own small size as that allows; and where a layout has more spots than there
// are cameras, the pictures beside a gap grow into it (every picture stays 16:9: a square on the grid).
function restRows(y0, m, w0) {
  // How m cameras split into rows of 1, 2, 3, 4 or 6 pictures (each row exactly 12 columns wide).
  const cost = (k) => k * Math.abs(12 / k - w0) + (k === 1 ? 40 : 0) + 1;
  const best = Array(m + 1).fill(null); best[0] = {c: 0, rows: []};
  for (let i = 1; i <= m; i++) for (const k of [1, 2, 3, 4, 6]) if (i - k >= 0 && best[i - k]) {
    const c = best[i - k].c + cost(k);
    if (!best[i] || c < best[i].c) best[i] = {c, rows: [...best[i - k].rows, k]};
  }
  const out = []; let y = y0;
  for (const k of (best[m] ? best[m].rows : [m]).slice().sort((a, b) => a - b)) { const w = 12 / k; for (let j = 0; j < k; j++) out.push(SLOT(j * w, y, w, w)); y += w; }
  return out;
}
function growInto(spots, tall) {
  // (One or two cameras fill the width, however tall that makes them.)
  const H = Math.max(tall ? 12 : 0, ...spots.map(t => t.y + t.h));
  const free = (x, y, w, h, skip) => spots.every((t, i) => i === skip || t.x + t.w <= x || x + w <= t.x || t.y + t.h <= y || y + h <= t.y);
  for (let guard = 0, grew = true; grew && guard < 60; guard++) {
    grew = false;
    // The smallest first: the big ones keep their size.
    for (const i of spots.map((_, k) => k).sort((a, b) => spots[a].w * spots[a].h - spots[b].w * spots[b].h)) {
      const t = spots[i];
      for (const [dx, dy] of [[0, 0], [-1, 0], [0, -1], [-1, -1]]) {
        const x = t.x + dx, y = t.y + dy, w = t.w + 1, h = t.h + 1;
        if (x < 0 || y < 0 || x + w > 12 || y + h > H || !free(x, y, w, h, i)) continue;
        Object.assign(t, {x, y, w, h}); grew = true; break;
      }
    }
  }
  return spots;
}
function fitSpots(L, n) {
  const own = L.make(0).length, raw = L.make(n);
  if (n <= own) return growInto(raw.slice(0, n).map(t => ({...t})), n <= 2);
  const mine = raw.slice(0, own).map(t => ({...t}));
  const y0 = mine.length ? Math.max(...mine.map(t => t.y + t.h)) : 0;
  return growInto([...mine, ...restRows(y0, n - own, (raw[own] || {w: 3}).w)]);
}
// The cameras in the order they fill a layout's spots: the biggest
// pictures now first (so a camera you made big stays big), then top to
// bottom, left to right.
function layoutOrder() {
  const cams = viewCams(), cur = currentLayout();
  const at = (id) => cur.find(t => t.camera === id);
  return [...cams].sort((a, b) => { const p = at(a.id), q = at(b.id); if (!p || !q) return !p - !q; return q.w * q.h - p.w * p.h || p.y - q.y || p.x - q.x; });
}
// The layout's whole shape: its own spots (dashed where a camera would be
// missing) and the rows your other cameras go in.
function layoutPreview(L, n) {
  const own = L.make(0).length, spots = L.make(Math.max(n, 1)).slice(0, Math.max(n, own, 1)), H = Math.max(...spots.map(s => s.y + s.h));
  return `<svg viewBox="-0.3 -0.3 12.6 ${H + 0.6}" preserveAspectRatio="xMidYMin meet">${spots.map((s, i) => `<rect x="${s.x + 0.15}" y="${s.y + 0.15}" width="${s.w - 0.3}" height="${s.h - 0.3}" rx="0.3" class="${i >= n ? 'empty' : i < L.big ? 'big' : ''}"/>`).join('')}</svg>`;
}
$('dash-layouts').onclick = () => {
  const cams = viewCams(), n = cams.length;
  if (!n) return;
  const order = layoutOrder();
  const dlg = document.createElement('dialog'); dlg.className = 'wn-dlg lay-dlg previewing';
  dlg.innerHTML = `<div class="head"><h2>▦ Layouts</h2><span class="spacer"></span><button type="button" class="small" data-x>✕</button></div>
    <div class="body"><p class="muted" style="margin-top:0">Shown with your ${n} camera${n === 1 ? '' : 's'}${group() ? ` in “${esc(group().name)}”` : ''}${wall ? ', for the full-screen view' : ''}. Pick one, choose which cameras get the big spots, and it's saved — use Edit layout afterwards to fine-tune.</p>
      <div class="lay-grid">${LAYOUTS.map(L => `<button type="button" class="lay" data-id="${L.id}">${layoutPreview(L, n)}<span>${esc(L.name)}${L.make(0).length > n ? `<br><small class="muted">${L.make(0).length - n} spot${L.make(0).length - n === 1 ? '' : 's'} left empty</small>` : ''}</span></button>`).join('')}</div>
      <div id="lay-big" class="lay-big" hidden></div>
      <div class="actions"><button type="button" data-x>Cancel</button><button type="button" class="primary" id="lay-go" disabled>Use this layout</button></div></div>`;
  (document.fullscreenElement || document.body).appendChild(dlg); dlg.showModal();
  // Hovering a layout shows it on the cameras behind (moving away goes back
  // to the one picked, or the one in use).
  const before = layout.map(t => ({...t}));
  const shown = (L) => { const spots = fitSpots(L, n); return order.map((c, i) => spots[i] ? {camera: c.id, ...spots[i]} : null).filter(Boolean); };
  const preview = (L) => { layout = L ? shown(L) : before.map(t => ({...t})); placeTiles(); };
  const close = () => { if (!applied) preview(null); dlg.close(); dlg.remove(); };
  let applied = false;
  dlg.querySelectorAll('[data-x]').forEach(b => b.onclick = close);
  dlg.addEventListener('cancel', (e) => { e.preventDefault(); close(); });
  let pick = null;
  dlg.querySelectorAll('.lay').forEach(b => {
    b.addEventListener('mouseenter', () => preview(LAYOUTS.find(L => L.id === b.dataset.id)));
    b.addEventListener('mouseleave', () => { preview(pick); });
  });
  const camOpts = (sel) => order.map(c => `<option value="${esc(c.id)}" ${c.id === sel ? 'selected' : ''}>${esc(c.name)}</option>`).join('');
  dlg.querySelectorAll('.lay').forEach(b => b.onclick = () => {
    pick = LAYOUTS.find(L => L.id === b.dataset.id);
    dlg.querySelectorAll('.lay').forEach(x => x.classList.toggle('on', x === b));
    const big = Math.min(pick.big, n), box = $('lay-big');
    box.hidden = !big;
    box.innerHTML = big ? `<b>Big spot${big === 1 ? '' : 's'}:</b> ${Array.from({length: big}, (_, i) => `<select data-i="${i}">${camOpts(order[i].id)}</select>`).join('')}` : '';
    $('lay-go').disabled = false;
  });
  $('lay-go').onclick = async () => {
    if (!pick) return;
    // The chosen cameras first, the rest in their usual order.
    const chosen = [...dlg.querySelectorAll('#lay-big select')].map(s => s.value).filter((v, i, a) => a.indexOf(v) === i);
    const seq = [...chosen.map(id => order.find(c => c.id === id)), ...order.filter(c => !chosen.includes(c.id))];
    const spots = fitSpots(pick, n);
    layout = seq.map((c, i) => ({camera: c.id, ...spots[i]}));
    applied = true;
    close();
    if (editing) { renderDash(); return; }
    const d = JSON.parse(JSON.stringify(status.dashboard));
    const owner = groupId ? d.groups.find(g => g.id === groupId) : d;
    owner[layoutKey()] = layout.map(t => ({...t}));
    try { await saveDashboard(d); renderDash(); updateSubscriptions(); toast(`Layout saved: ${pick.name}`); } catch (e) { toast(e.message, true); }
  };
};

function toggleEditButtons() {
  // (Cameras ticked by hand are arranged evenly: no layout to edit.)
  $('dash-edit').hidden = editing || !!wallSolo || groupId === PICK;
  for (const id of ['dash-auto', 'dash-cancel', 'dash-save']) $(id).hidden = !editing;
  $('dash-layouts').hidden = !!wallSolo || groupId === PICK;
  for (const id of ['grp-sel', 'grp-prev', 'grp-next', 'grp-manage', 'wall-btn']) $(id).disabled = editing;
  $('wall-btn').textContent = wall ? '✕ Exit full screen' : '⛶ Full screen';
}

// ---------- camera groups ----------
function setGroup(id) {
  if (editing) return;
  groupId = id; wallSolo = null;
  store.set('group', id);
  renderDash();
}
function stepGroup(dir) {
  const ids = ['', ...groups().map(g => g.id)];
  setGroup(ids[(ids.indexOf(groupId) + dir + ids.length) % ids.length]);
}
// The camera menu: all cameras, a group, or any cameras ticked by hand —
// the same on the Live page and in full screen.
function paintCamPick() {
  const menu = $('cam-pick-menu'), ticked = new Set(viewCams().map(c => c.id));
  menu.innerHTML = `<button type="button" class="${groupId === '' ? 'on' : ''}" data-g="">All cameras (${status.cameras.length})</button>`
    + groups().map(g => `<button type="button" class="${groupId === g.id ? 'on' : ''}" data-g="${esc(g.id)}">${esc(g.name)} (${g.cameras.length})</button>`).join('')
    + `<div class="cp-head">Choose cameras</div><div class="cp-cams">${status.cameras.map(c => `<label class="check"><input type="checkbox" value="${esc(c.id)}" ${ticked.has(c.id) ? 'checked' : ''}> ${esc(c.name)}</label>`).join('')}</div>
    <div class="row cp-foot"><button type="button" class="small" data-all="1">Tick all</button><button type="button" class="small" data-all="0">Untick all</button></div>`;
  menu.querySelectorAll('[data-g]').forEach(b => b.onclick = () => { closeCamPick(); setGroup(b.dataset.g); });
  const fromTicks = () => {
    pickIds = [...menu.querySelectorAll('.cp-cams input:checked')].map(i => i.value);
    store.set('pick-cams', pickIds);
    if (!pickIds.length || pickIds.length === status.cameras.length) setGroup('');
    else { setGroup(PICK); }
    updateSubscriptions();
  };
  menu.querySelectorAll('.cp-cams input').forEach(i => i.onchange = fromTicks);
  menu.querySelectorAll('[data-all]').forEach(b => b.onclick = () => { menu.querySelectorAll('.cp-cams input').forEach(i => i.checked = b.dataset.all === '1'); fromTicks(); });
}
function closeCamPick() { $('cam-pick-menu').hidden = true; document.removeEventListener('pointerdown', camPickAway, true); }
function camPickAway(e) { if (!e.target.closest('#cam-pick')) closeCamPick(); }
$('grp-sel').onclick = () => {
  const menu = $('cam-pick-menu');
  if (!menu.hidden) return closeCamPick();
  paintCamPick(); menu.hidden = false;
  document.addEventListener('pointerdown', camPickAway, true);
};
$('grp-prev').onclick = () => stepGroup(-1);
$('grp-next').onclick = () => stepGroup(1);
$('grp-manage').onclick = () => openGroupDialog();

function openGroupDialog() {
  let list = JSON.parse(JSON.stringify(groups()));
  const f = $('f-grp');
  const render = () => {
    f.innerHTML = `<div class="head"><h2>Camera groups</h2><button type="button" class="small" data-close>✕</button></div>
      <div class="body"><p class="muted" style="margin-top:0">Groups let you switch between sets of cameras on the Live page and in full screen (e.g. “Outside”, “Driveway”). Each group has its own layout.</p>
        ${list.map((g, i) => `<div class="grp-row" data-i="${i}">
          <div class="row"><input type="text" class="g-name" value="${esc(g.name)}" placeholder="Group name" style="flex:1"><button type="button" class="small" data-del="${i}">Delete</button></div>
          <div class="chips" style="margin-top:8px">${status.cameras.map(c => `<label><input type="checkbox" value="${esc(c.id)}" ${g.cameras.includes(c.id) ? 'checked' : ''}>${esc(c.name)}</label>`).join('')}</div></div>`).join('')
          || '<div class="empty" style="padding:16px">No groups yet.</div>'}
        <button type="button" id="g-add">+ New group</button>
        <div class="err" id="g-err" hidden style="margin-top:8px"></div></div>
      <div class="foot"><button type="button" data-close>Cancel</button><button class="primary">Save groups</button></div>`;
    f.querySelectorAll('[data-close]').forEach(b => b.onclick = () => $('grp-dialog').close());
    f.querySelectorAll('[data-del]').forEach(b => b.onclick = () => { collect(); list.splice(+b.dataset.del, 1); render(); });
    $('g-add').onclick = () => { collect(); list.push({id: 'g' + Date.now().toString(36), name: '', cameras: [], tiles: []}); render(); const names = f.querySelectorAll('.g-name'); names[names.length - 1].focus(); };
  };
  // Read the form back into `list`; a changed camera set resets that group's layouts.
  const collect = () => f.querySelectorAll('.grp-row').forEach(row => {
    const g = list[+row.dataset.i];
    g.name = row.querySelector('.g-name').value.trim();
    const cams = [...row.querySelectorAll('input[type=checkbox]:checked')].map(i => i.value);
    if (cams.join() !== g.cameras.join()) { g.cameras = cams; }
  });
  f.onsubmit = async (e) => {
    e.preventDefault(); collect();
    if (list.some(g => !g.name)) { $('g-err').hidden = false; $('g-err').textContent = 'Give every group a name.'; return; }
    const d = JSON.parse(JSON.stringify(status.dashboard));
    d.groups = list;
    try { await saveDashboard(d); $('grp-dialog').close(); renderDash(); toast('Groups saved'); }
    catch (err) { $('g-err').hidden = false; $('g-err').textContent = err.message; }
  };
  render();
  $('grp-dialog').showModal();
}

// ---------- full-screen video wall ----------
async function enterWall() {
  const el = $('live-grid');
  wall = true; wallSolo = null;
  el.classList.add('wall');
  try { if (el.requestFullscreen) await el.requestFullscreen({navigationUI: 'hide'}); } catch (e) { /* CSS-only full window */ }
  showWallBar();
  renderDash(); updateSubscriptions();
}
function exitWall() {
  if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
  leaveWall();
}
function leaveWall() {
  if (!wall) return;
  wall = false; wallSolo = null; editing = false;
  $('live-grid').classList.remove('wall', 'show-bar', 'hide-cursor', 'editing-wall');
  stopCycle(); $('wall-cycle').checked = false;
  renderDash(); updateSubscriptions();
}
$('wall-btn').onclick = () => wall ? exitWall() : enterWall();
document.addEventListener('fullscreenchange', () => {
  if (!document.fullscreenElement && wall) leaveWall();
  else if (wall) placeTiles();
});
// Full screen: the toolbar slides down from the top edge when the mouse comes
// near it (or over it), and back up a moment after it moves away, like the
// readings drawer at the bottom; it also shows for 3 s on entering full
// screen, so it can be found. The pointer hides after 3 s without moving.
let wallBarTimer, wallCursorTimer;
function showWallBar() {
  const el = $('live-grid');
  el.classList.add('show-bar'); el.classList.remove('hide-cursor');
  clearTimeout(wallBarTimer);
  wallBarTimer = setTimeout(() => { wallBarTimer = null; hideWallBar(); }, 3000);
}
function hideWallBar() {
  const el = $('live-grid'), bar = el.querySelector('.dash-bar');
  // Not while editing, or while one of its lists is open.
  if (editing || (bar && bar.contains(document.activeElement) && document.activeElement.matches('select, input'))) return;
  el.classList.remove('show-bar');
}
$('live-grid').addEventListener('pointermove', (e) => {
  if (!wall) return;
  const el = $('live-grid');
  el.classList.remove('hide-cursor');
  clearTimeout(wallCursorTimer);
  wallCursorTimer = setTimeout(() => { if (!editing && !el.classList.contains('show-bar')) el.classList.add('hide-cursor'); }, 3000);
  const near = e.clientY < 70 || e.target.closest('.dash-bar, .popover');
  if (near) { clearTimeout(wallBarTimer); wallBarTimer = null; el.classList.add('show-bar'); }
  else if (el.classList.contains('show-bar') && !wallBarTimer) wallBarTimer = setTimeout(() => { wallBarTimer = null; hideWallBar(); }, 400);
});
document.addEventListener('keydown', (e) => {
  if (!wall || editing || e.target.matches('input, select, textarea')) return;
  if (e.key === 'ArrowRight') stepGroup(1);
  else if (e.key === 'ArrowLeft') stepGroup(-1);
  else if (e.key === 'Escape') { if (wallSolo) { wallSolo = null; renderDash(); updateSubscriptions(); } else exitWall(); }
});
let cycleTimer = null;
function stopCycle() { clearInterval(cycleTimer); cycleTimer = null; }
function startCycle() {
  stopCycle();
  if ($('wall-cycle').checked) cycleTimer = setInterval(() => { if (!editing && !wallSolo) stepGroup(1); }, +$('wall-cycle-s').value * 1000);
}
$('wall-cycle-s').value = String(store.get('cycle-s', 20));
$('wall-cycle').onchange = startCycle;
$('wall-cycle-s').onchange = () => { store.set('cycle-s', +$('wall-cycle-s').value); startCycle(); };

// Keep the dashboard current (while it's shown).
function dashSync() {
  if (!status) return;
  if (dashKey() !== dashIds && !editing) renderDash();
  for (const el of document.querySelectorAll('#dash .tile')) {
    const c = cam(el.dataset.id);
    if (c) updateOverlay(el, c, el.dataset.q || 'sub');
  }
}
// A live picture's clock: the time now while pictures keep arriving; when
// none has come from the server for 4 s (connection lost, camera stopped
// sending) it stops at the last picture's time and turns red, so a frozen
// picture can't pass for a live one. A disabled camera isn't expected to
// send, so it doesn't count.
const LIVE_STALL_MS = 4000;
function tickLiveClock(e, id = e.dataset.cam) {
  const now = performance.now();
  if (!e._since) e._since = now;
  const c = id && status && cam(id), last = id ? Live.lastFrame(id) : 0;
  const ref = Math.max(last, e._since, Live.resumedAt);
  const stalled = !!(c && c.enabled) && !document.hidden && now - ref > LIVE_STALL_MS;
  e.classList.toggle('stalled', stalled);
  const at = stalled ? Date.now() - (now - (last || e._since)) : Date.now();
  e.textContent = fmtDate(new Date(at), e.dataset.fmt || undefined);
  e.title = !stalled ? '' : last ? `No picture from the server for ${Math.round((now - last) / 1000)} s: the time shown is the last picture's`
    : 'No picture from the server yet';
}
setInterval(() => {
  // Clocks on overlays tick every second.
  document.querySelectorAll('.ov-clock').forEach(e => tickLiveClock(e));
  $('clock').textContent = status ? fmtDate(new Date()) : '';
}, 1000);

// ---------- single camera ----------
let focusUnbind = null, focusPlayer = null;

function showLive(id) {
  if (!status) return;
  if (!id && status.cameras.length === 1 && !editing && !location.hash.includes('grid')) {
    // With one camera the "grid" is just that camera.
  }
  focusId = id && cam(id) ? id : null;
  $('live-grid').hidden = !!focusId;
  $('live-focus').hidden = !focusId;
  if (!focusId) { stopFocus(); renderDash(); return; }
  const c = cam(focusId);
  stopFocusPlayback(false);
  const surf = $('focus-surface');
  bindFocusImage(c);
  $('focus-snap').href = 'snapshot/' + enc(c.id);
  // Instant: save the picture on screen (the live full-quality picture this
  // browser already has); the server snapshot only if there isn't one yet.
  $('focus-snap').onclick = (e) => {
    const url = Live.urls.get(Live.key(c.id, 'main')) || Live.urls.get(Live.key(c.id, 'sub'));
    if (!url) return; // server snapshot (the link)
    e.preventDefault();
    const d = new Date(), p2 = (n) => String(n).padStart(2, '0');
    const a = document.createElement('a');
    a.href = url;
    a.download = `${c.id}_${d.getFullYear()}-${p2(d.getMonth() + 1)}-${p2(d.getDate())}_${p2(d.getHours())}-${p2(d.getMinutes())}-${p2(d.getSeconds())}.jpg`;
    document.body.appendChild(a); a.click(); a.remove();
    toast('Snapshot saved');
  };
  setupTalkButton(c);
  setupSayButton(c);
  setupSirenButton(c);
  $('focus-recs').href = '#recordings/' + enc(c.id) + '/timeline';
  $('focus-edit').onclick = () => openCameraDialog(c.id);
  paintSnooze(c);
  $('focus-snooze').onchange = async () => {
    const m = +val('focus-snooze');
    try { const r = await api(`api/cameras/${enc(c.id)}/snooze`, {method: 'POST', json: {minutes: m}});
      toast(m ? `🔕 ${c.name}: no notifications until ${fmtTime(r.until)}` : `🔔 ${c.name}: notifications on again`); await refreshStatus(); paintSnooze(cam(c.id)); }
    catch (e) { toast(e.message, true); }
  };
  $('focus-title').textContent = c.name;
  // (Other cameras' sound that is on stays on.)
  warmSound(c.id);
  setupPtz(c);
  camTl.open(c.id);
  buildInlineBar();
  updateFocus();
  loadActivity();
}

let loadingTimer = null;
// Show the opened camera's chosen stream in the big picture.
function bindFocusImage(c) {
  const surf = $('focus-surface'), q = feedQ(c, 'focus');
  surf.querySelectorAll(':scope > .ov').forEach(o => o.remove());
  // The camera's on-screen display (name, clock …) without buttons: the
  // controls are under the picture, as in Recordings.
  surf.insertAdjacentHTML('beforeend', overlayHtml(c, q, true, {tools: ''}));
  surf.dataset.osd = JSON.stringify([osdFor(c), c.name, q, 'focus']);
  wireOverlay(surf);
  // The picture fills its box edge to edge: the box takes the camera's own
  // shape (from its main stream), so nothing is stretched or cut off.
  const mi = c.info && c.info.main;
  surf.style.aspectRatio = mi && mi.width && mi.height ? `${mi.width} / ${mi.height}` : '';
  const sb = $('focus-stream');
  sb.querySelector('.bi').textContent = q === 'main' ? 'S1' : 'S2';
  sb.title = q === 'main' ? 'Showing stream 1 (main, full quality). Click for stream 2 (sub-stream, lighter).' : 'Showing stream 2 (sub-stream). Click for stream 1 (main, full quality).';
  sb.onclick = () => switchStream(surf);
  const snd = $('focus-sound');
  snd.dataset.cam = c.id; snd.closest('.snd-wrap').hidden = c.sound === false;
  snd.onclick = () => toggleSound(c.id);
  const vol = snd.parentElement.querySelector('.snd-vol');
  vol.value = soundVolume(); vol.oninput = () => setSoundVolume(+vol.value);
  paintSound();
  if (focusUnbind) focusUnbind();
  const img = $('focus-img');
  img.removeAttribute('src');
  $('focus-msg').hidden = false; $('focus-msg').textContent = 'Connecting…';
  img.onload = () => { $('focus-msg').hidden = true; };
  focusUnbind = bindLive(img, c.id, q);
  offlineAfter($('focus-msg'), img);
  // Stream 2 is often another shape (4:3): fill the box like stream 1.
  img.classList.toggle('fill', q === 'sub');
  if (img.getAttribute('src')) $('focus-msg').hidden = true;
  // Spinner until the first full-quality frame arrives (the sub-stream
  // picture is shown meanwhile).
  if (q === 'main') showFocusLoading(); else hideFocusLoading();
}
// Is the camera's full-quality picture already coming in (smooth video
// playing, or pictures in the last few seconds)?
function mainReady(id) {
  const k = Live.key(id, 'main'), st = Live.stats.get(k), vs = Live.vstats.get(k), now = performance.now();
  return (Live.mse.has(k) && vs && now - vs.last < 3000) || (st && now - st.last < 3000);
}
let loadingPoll = null;
function showFocusLoading() {
  const el = $('focus-loading'), id = focusId;
  clearTimeout(loadingTimer); clearInterval(loadingPoll);
  if (mainReady(id)) { el.hidden = true; return; }
  el.hidden = false;
  el.querySelector('span').textContent = 'Loading full quality…';
  // Also catches a picture that was already playing (no "first frame" then).
  loadingPoll = setInterval(() => { if (focusId !== id || mainReady(id)) hideFocusLoading(); }, 400);
  loadingTimer = setTimeout(() => { clearInterval(loadingPoll); el.querySelector('span').textContent = 'Full-quality stream not available — showing sub-stream'; setTimeout(() => el.hidden = true, 5000); }, 20000);
}
function hideFocusLoading() { clearTimeout(loadingTimer); clearInterval(loadingPoll); $('focus-loading').hidden = true; }

// ---------- PTZ controls ----------
// Pan / tilt / zoom on the picture: the pad and zoom buttons (press and
// hold), dragging on the picture (direction and speed follow the drag),
// the mouse wheel to zoom, and the arrow / + / - keys.
let ptzCam = null;
function setupPtz(c) {
  const pad = $('ptz-pad'), surf = $('focus-surface');
  ptzCam = c.ptz ? c.id : null;
  ptzPresets = []; ptzGoto = null;
  pad.hidden = !c.ptz;
  surf.classList.toggle('has-ptz', !!c.ptz);
  if (!c.ptz) return;
  const id = c.id, msg = (t, bad) => { const m = $('ptz-msg'); m.textContent = t; m.classList.toggle('err', !!bad); clearTimeout(m._t); if (!bad) m._t = setTimeout(() => { m.textContent = ''; }, 3000); };
  const move = (v) => api(`api/cameras/${enc(id)}/ptz/move`, {method: 'POST', json: {pan: v[0], tilt: v[1], zoom: v[2]}}).catch(e => msg(e.message, true));
  const stop = () => api(`api/cameras/${enc(id)}/ptz/stop`, {method: 'POST'}).catch(() => {});
  ptzMove = move; ptzStop = stop;
  pad.querySelectorAll('[data-ptz]').forEach(b => {
    const v = b.dataset.ptz.split(',').map(Number);
    let held = false;
    b.onpointerdown = (e) => { e.preventDefault(); e.stopPropagation(); held = true; b.setPointerCapture(e.pointerId); move(v); };
    b.onpointerup = b.onpointercancel = b.onlostpointercapture = () => { if (held) { held = false; stop(); } };
    b.ondblclick = (e) => e.stopPropagation();
  });
  pad.querySelector('[data-ptz-home]').onclick = stop;
  pad.onpointerdown = (e) => e.stopPropagation();
  pad.ondblclick = (e) => e.stopPropagation();
  const loadPresets = async () => {
    try {
      const p = await api(`api/cameras/${enc(id)}/ptz/presets`);
      if (ptzCam !== id) return;
      ptzPresets = p;
      // Numbered: keys 1–9 (and 0 for the tenth) go to them.
      $('ptz-presets').innerHTML = `<option value="">Presets (${p.length})…</option>` + p.map((x, i) => `<option value="${esc(x.token)}">${i < 10 ? ((i + 1) % 10) + ' · ' : ''}${esc(x.name)}</option>`).join('');
    } catch (e) { msg(e.message, true); }
  };
  ptzGoto = (t) => api(`api/cameras/${enc(id)}/ptz/goto`, {method: 'POST', json: {token: t}}).catch(e => msg(e.message, true));
  $('ptz-presets').onchange = () => { const t = $('ptz-presets').value; if (t) ptzGoto(t); };
  // Roaming and tracking: Off / Roam / Track / Roam + track.
  const box = $('ptz-roam-box');
  box.hidden = true;
  box.onpointerdown = (e) => e.stopPropagation(); box.ondblclick = (e) => e.stopPropagation();
  const MODES = {off: 'Off', roam: 'Roam', track: 'Track', both: 'Roam + track'};
  const modeOf = (r) => r.roam && r.follow ? 'both' : r.roam ? 'roam' : r.follow ? 'track' : 'off';
  const paintMode = (m) => { const b = $('ptz-roam'); b.querySelector('span').textContent = MODES[m]; b.classList.toggle('on', m !== 'off'); };
  let mode = 'off';
  const pick = (m) => {
    mode = m;
    $('ptz-mode-seg').querySelectorAll('button').forEach(b => b.classList.toggle('on', b.dataset.m === m));
    const roams = m === 'roam' || m === 'both';
    $('ptz-roam-list').hidden = !roams; box.querySelector('.ptz-stay').hidden = !roams;
    $('ptz-mode-hint').textContent = {off: 'The camera stays where it is.', roam: 'Visits the ticked presets in turn.',
      track: 'Turns to follow a person the AI finds, then goes back.', both: 'Roams; when the AI finds a person it stops and follows them, then carries on roaming.'}[m]
      + (m !== 'off' ? ' Pauses 2 minutes after you steer it.' : '');
  };
  $('ptz-mode-seg').querySelectorAll('button').forEach(b => b.onclick = () => pick(b.dataset.m));
  api(`api/cameras/${enc(id)}/ptz/patrol`).then(r => paintMode(modeOf(r))).catch(() => {});
  $('ptz-roam').onclick = async (e) => {
    e.stopPropagation();
    if (!box.hidden) { box.hidden = true; return; }
    let cur = {patrol: [], patrol_seconds: 30, roam: false, follow: false};
    try { cur = await api(`api/cameras/${enc(id)}/ptz/patrol`); } catch (_) {}
    $('ptz-roam-s').value = cur.patrol_seconds ?? 30;
    $('ptz-roam-list').innerHTML = ptzPresets.length ? ptzPresets.map((p, i) => `<label class="check"><input type="checkbox" value="${esc(p.token)}" ${!cur.patrol.length || cur.patrol.includes(p.token) ? 'checked' : ''}> ${i < 10 ? ((i + 1) % 10) + ' · ' : ''}${esc(p.name)}</label>`).join('')
      : '<span class="muted small">No presets yet: add some with ＋ first.</span>';
    pick(modeOf(cur));
    box.hidden = false;
  };
  $('ptz-roam-cancel').onclick = () => { box.hidden = true; };
  $('ptz-roam-save').onclick = async () => {
    const list = [...$('ptz-roam-list').querySelectorAll('input:checked')].map(i => i.value);
    const roam = mode === 'roam' || mode === 'both', follow = mode === 'track' || mode === 'both';
    if (roam && list.length < 2) return msg('Tick at least two presets to roam between', true);
    try {
      await api(`api/cameras/${enc(id)}/ptz/patrol`, {method: 'PUT', json: {patrol: list, patrol_seconds: Math.max(0, Math.round(+$('ptz-roam-s').value) || 0), roam, follow}});
      paintMode(mode); box.hidden = true; msg('');
    } catch (e) { msg(e.message, true); }
  };
  $('ptz-del').onclick = async () => {
    const t = $('ptz-presets').value, p = ptzPresets.find(x => x.token === t);
    if (!p) return msg('Choose the preset to delete first', true);
    if (!confirm(`Delete the preset “${p.name}”?`)) return;
    try { await api(`api/cameras/${enc(id)}/ptz/presets/${enc(t)}`, {method: 'DELETE'}); loadPresets(); msg(''); }
    catch (e) { msg(e.message, true); }
  };
  placePtzPad(id);
  $('ptz-save').onclick = async () => {
    const name = (prompt('Name for this position (e.g. Driveway, Gate):') || '').trim();
    if (!name) return;
    try { await api(`api/cameras/${enc(id)}/ptz/presets`, {method: 'POST', json: {name}}); toast('Preset saved'); loadPresets(); }
    catch (e) { msg(e.message, true); }
  };
  loadPresets();
}
let ptzMove = null, ptzStop = null, ptzGoto = null, ptzPresets = [];
// The PTZ controls can be dragged anywhere on the picture (by the grip on
// top); where is remembered per camera, on this device.
function placePtzPad(id) {
  const pad = $('ptz-pad'), surf = $('focus-surface');
  const pos = store.get('ptz-pos', {})[id];
  const apply = () => {
    if (!pos) { pad.style.left = pad.style.top = ''; pad.style.right = pad.style.bottom = ''; return; }
    const W = surf.clientWidth - pad.offsetWidth, H = surf.clientHeight - pad.offsetHeight;
    Object.assign(pad.style, {left: Math.max(0, pos.x * W) + 'px', top: Math.max(0, pos.y * H) + 'px', right: 'auto', bottom: 'auto'});
  };
  apply(); pad._place = apply;
  const grip = $('ptz-grip');
  grip.onpointerdown = (e) => {
    e.preventDefault(); e.stopPropagation(); grip.setPointerCapture(e.pointerId);
    const r0 = pad.getBoundingClientRect(), s0 = surf.getBoundingClientRect(), dx = e.clientX - r0.left, dy = e.clientY - r0.top;
    pad.classList.add('dragging');
    grip.onpointermove = (ev) => {
      const W = s0.width - r0.width, H = s0.height - r0.height;
      const x = Math.min(W, Math.max(0, ev.clientX - s0.left - dx)), y = Math.min(H, Math.max(0, ev.clientY - s0.top - dy));
      Object.assign(pad.style, {left: x + 'px', top: y + 'px', right: 'auto', bottom: 'auto'});
    };
    grip.onpointerup = grip.onpointercancel = () => {
      grip.onpointermove = grip.onpointerup = grip.onpointercancel = null; pad.classList.remove('dragging');
      const W = surf.clientWidth - pad.offsetWidth, H = surf.clientHeight - pad.offsetHeight;
      const all = store.get('ptz-pos', {});
      all[id] = {x: W > 0 ? pad.offsetLeft / W : 1, y: H > 0 ? pad.offsetTop / H : 1};
      store.set('ptz-pos', all);
      placePtzPad(id);
    };
  };
  grip.ondblclick = (e) => { e.stopPropagation(); const all = store.get('ptz-pos', {}); delete all[id]; store.set('ptz-pos', all); placePtzPad(id); };
}
// Keep the controls fully on screen: when they grow (Track / Roam opens
// its options) or the page scrolls, they move back inside the picture and
// the window, and scroll inside themselves if there still isn't room.
function clampPtzPad() {
  const pad = $('ptz-pad'), surf = $('focus-surface');
  if (!pad || pad.hidden || !surf.isConnected) return;
  const s = surf.getBoundingClientRect();
  const minX = Math.max(s.left, 0), minY = Math.max(s.top, 0), maxX = Math.min(s.right, window.innerWidth), maxY = Math.min(s.bottom, window.innerHeight);
  if (maxY - minY < 60 || maxX - minX < 60) return; // the picture is (almost) off screen
  pad.style.maxHeight = Math.max(120, maxY - minY - 12) + 'px';
  const r = pad.getBoundingClientRect();
  let dx = 0, dy = 0;
  if (r.right > maxX - 6) dx = maxX - 6 - r.right;
  if (r.left + dx < minX + 6) dx = minX + 6 - r.left;
  if (r.bottom > maxY - 6) dy = maxY - 6 - r.bottom;
  if (r.top + dy < minY + 6) dy = minY + 6 - r.top;
  if (dx || dy) Object.assign(pad.style, {left: pad.offsetLeft + dx + 'px', top: pad.offsetTop + dy + 'px', right: 'auto', bottom: 'auto'});
}
function replacePtzPad() { const p = $('ptz-pad'); if (p && p._place) p._place(); clampPtzPad(); }
window.addEventListener('resize', replacePtzPad);
window.addEventListener('scroll', clampPtzPad, {passive: true});
if (window.ResizeObserver) new ResizeObserver(replacePtzPad).observe($('ptz-pad'));
document.addEventListener('fullscreenchange', () => setTimeout(replacePtzPad, 100));
// Drag on the picture to pan / tilt.
(function wirePtzDrag() {
  const surf = $('focus-surface');
  let start = null, last = '', moving = false, t = 0;
  surf.addEventListener('pointerdown', (e) => {
    if (!ptzCam || focusPlayback || e.button !== 0 || e.target.closest('button, select, .ov')) return;
    start = {x: e.clientX, y: e.clientY}; last = ''; moving = false;
  });
  surf.addEventListener('pointermove', (e) => {
    if (!start || !ptzMove) return;
    const dx = e.clientX - start.x, dy = e.clientY - start.y, d = Math.hypot(dx, dy);
    if (d < 18) return;
    if (!moving) { moving = true; surf.setPointerCapture(e.pointerId); surf.classList.add('ptz-dragging'); }
    // Speed grows with the drag distance; snap tiny sideways components away.
    const k = 0.35 + 0.65 * Math.min(1, (d - 18) / 150), px = Math.abs(dx) / d > 0.3 ? Math.sign(dx) * k : 0, py = Math.abs(dy) / d > 0.3 ? -Math.sign(dy) * k : 0;
    const key = px.toFixed(1) + ',' + py.toFixed(1);
    if (key !== last && performance.now() - t > 150) { last = key; t = performance.now(); ptzMove([px, py, 0]); }
  });
  const end = () => { if (moving && ptzStop) ptzStop(); start = null; moving = false; surf.classList.remove('ptz-dragging'); };
  surf.addEventListener('pointerup', end); surf.addEventListener('pointercancel', end);
  // Mouse wheel: a short zoom burst per notch.
  let zt = null;
  surf.addEventListener('wheel', (e) => {
    // (Shift + wheel: digital zoom of the picture instead.)
    if (!ptzCam || focusPlayback || !ptzMove || e.shiftKey) return;
    e.preventDefault();
    ptzMove([0, 0, e.deltaY < 0 ? 0.6 : -0.6]);
    clearTimeout(zt); zt = setTimeout(() => ptzStop && ptzStop(), 350);
  }, {passive: false});
  // Arrow keys and + / - while the camera view is open.
  const held = new Set();
  const keyVec = {ArrowUp: [0, 1, 0], ArrowDown: [0, -1, 0], ArrowLeft: [-1, 0, 0], ArrowRight: [1, 0, 0], '+': [0, 0, 1], '=': [0, 0, 1], '-': [0, 0, -1]};
  document.addEventListener('keydown', (e) => {
    if (!ptzCam || page !== 'live' || focusId !== ptzCam || focusPlayback || e.target.closest('input, select, textarea, dialog')) return;
    // 1–9 (and 0): go to that preset.
    if (/^[0-9]$/.test(e.key) && !e.ctrlKey && !e.altKey && !e.metaKey && ptzGoto) {
      const p = ptzPresets[(+e.key + 9) % 10];
      if (p) { e.preventDefault(); ptzGoto(p.token); $('ptz-presets').value = p.token; }
      return;
    }
    if (!keyVec[e.key] || held.has(e.key)) return;
    e.preventDefault(); held.add(e.key); ptzMove(keyVec[e.key]);
  });
  document.addEventListener('keyup', (e) => { if (held.delete(e.key) && ptzStop) ptzStop(); });
})();

// ---------- per-camera timeline (camera view) ----------
// Works like the Recordings timeline: drag to run through the time-lapse on
// the camera's picture, let go to play from there; a strip shows which
// parts of the time-lapse are loaded.
// Time marks for a window: labels, small ticks between, and grid lines.
// The time scale shared by every timeline: labels and ticks, faint bands
// for every other interval, a line at midnight and the "now" line.
function timeMarks(a, span, pct) {
  const steps = [60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200, 86400].map(x => x * 1000);
  const step = steps.find(x => span / x <= 12) || 86400000;
  const minor = step / ([120000, 600000, 1800000, 7200000].includes(step) ? 4 : [10800000, 43200000].includes(step) ? 3 : step === 86400000 ? 4 : 5);
  let axis = '', grid = '';
  // Bands: every other major interval slightly lighter.
  for (let t = Math.floor(a / step) * step; t < a + span; t += step) {
    if (Math.round(t / step) % 2) continue;
    const x0 = Math.max(0, pct(t)), x1 = Math.min(100, pct(t + step));
    if (x1 > x0) grid += `<b class="band" style="left:${x0}%;width:${x1 - x0}%"></b>`;
  }
  for (let t = Math.ceil(a / minor) * minor; t <= a + span; t += minor) {
    const d = new Date(t), midnight = d.getHours() === 0 && d.getMinutes() === 0;
    const major = Math.abs(t % step) < 1 || (step >= 86400000 && midnight);
    if (!major) { axis += `<i class="mn" style="left:${pct(t)}%"></i>`; continue; }
    const hm = String(d.getHours()).padStart(2, '0') + ':' + String(d.getMinutes()).padStart(2, '0');
    const cls = midnight ? 'day' : d.getMinutes() === 0 ? 'hr' : '';
    // Labels near either end stay inside the timeline.
    const x = pct(t), shift = x < 6 ? 'translateX(0)' : x > 94 ? 'translateX(-100%)' : '';
    axis += `<i class="mj ${d.getMinutes() === 0 ? 'hr' : ''}" style="left:${x}%"></i><span class="${cls}" style="left:${x}%;${shift ? 'transform:' + shift : ''}">${step >= 86400000 ? fmtDay(d) : hm + (midnight ? ' ' + fmtDay(d) : '')}</span>`;
    grid += `<i class="${midnight ? 'day' : ''}" style="left:${pct(t)}%"></i>`;
  }
  // "Now": one small mark on the scale (the rows show it by the recording
  // bar that's still growing).
  const nowP = pct(Date.now());
  if (nowP >= 0 && nowP <= 100) axis += `<i class="now-ax ${nowP > 92 ? 'end' : ''}" style="left:${nowP}%" title="Now"><em>NOW</em></i>`;
  return {axis, grid};
}
// Hide time-scale labels that would run into each other (dates win over
// whole hours, whole hours over the rest).
function declutterAxis(axis) {
  if (!axis) return;
  const rank = (el) => el.classList.contains('day') ? 2 : el.classList.contains('hr') ? 1 : 0;
  let prev = null;
  for (const el of [...axis.querySelectorAll('span')].sort((a, b) => a.getBoundingClientRect().left - b.getBoundingClientRect().left)) {
    el.style.visibility = '';
    if (prev && el.getBoundingClientRect().left < prev.getBoundingClientRect().right + 8) {
      if (rank(el) > rank(prev)) { prev.style.visibility = 'hidden'; prev = el; } else el.style.visibility = 'hidden';
    } else prev = el;
  }
}
// What kind of alert, for its colour on the timeline.
function evCat(e) {
  if (!e.labels.length) return 'motion';
  const l = e.labels[0].label;
  return l === 'package' ? 'package' : (LABEL_GROUP[l] || 'other');
}
// Alert markers for a timeline lane: a thin bar in the colour of the kind
// of alert for how long it lasted, and above the recording bar the alert's
// picture. Pictures too close to fit side by side are stacked into one with
// a count; clicking it shows them all to choose from. `groups` collects the
// alerts of each picture (for the click).
function evMarks(events, pct, attrs = '', cam = '', lanePx = 800, groups = [], thumbW = 52) {
  let out = '';
  for (const e of events) {
    const a = pct(new Date(e.start).getTime()), b = pct(new Date(e.end).getTime());
    if (b < 0 || a > 100) continue;
    const x = Math.max(0, a);
    const tip = e.labels.length ? e.labels.map(l => `${l.label} ${Math.round(l.score * 100)}%`).join(', ') : 'motion';
    out += `<div class="ev cat-${evCat(e)}" style="left:${x}%;width:${Math.max(0.25, Math.min(100, b) - x)}%" title="${esc(tip)} · ${fmtTime(e.start)} — click to watch" data-t="${new Date(e.start).getTime()}" ${e._cam ? `data-cam="${esc(e._cam)}"` : attrs}></div>`;
  }
  // Pictures of AI alerts at a fixed size; alerts whose pictures would overlap share one card (their
  // thumbnails and how many). Kept inside the lane at both ends (a card pushed back from the end that would
  // then touch the one before joins it).
  const L = Math.max(200, lanePx), step = thumbW;
  const cards = [];
  for (const e of events.filter(e => e.labels.length && e.thumb).sort((p, q) => new Date(p.start) - new Date(q.start))) {
    const x = pct(new Date(e.start).getTime()) / 100 * L;
    if (x < 0 || x > L) continue;
    const g = cards[cards.length - 1];
    if (g && x - g.x < step) g.evs.push(e); else cards.push({x, evs: [e]});
  }
  for (let i = cards.length - 1; i >= 0; i--) {
    cards[i].x = Math.min(cards[i].x, L - (thumbW - 6));
    if (i > 0 && cards[i].x - cards[i - 1].x < step) { cards[i - 1].evs.push(...cards[i].evs); cards.splice(i, 1); }
  }
  for (const g of cards) {
    const e0 = g.evs[0], gi = groups.push({cam: e0._cam || cam, evs: g.evs}) - 1;
    out += `<div class="evt cat-${evCat(e0)} ${g.evs.length > 1 ? 'many' : ''}" data-g="${gi}" style="left:${g.x / L * 100}%">${alertTileHtml(g.evs, cam)}</div>`;
  }
  return out;
}
// One card's pictures: one alert's picture and its kind, or the thumbnails of up to four with how many there are.
function alertTileHtml(evs, cam) {
  const src = (e) => `media/${enc(e._cam || cam)}/events/${enc(e.thumb)}`, e0 = evs[0], n = evs.length;
  if (n === 1) return `<img loading="lazy" decoding="async" fetchpriority="low" src="${src(e0)}" alt="" title="${esc(e0.labels.map(l => l.label).join(', '))} · ${fmtTime(e0.start)} — click to watch"><span class="ic">${labelIcon(e0.labels[0].label)}</span>`;
  return `<div class="mosaic m${Math.min(4, n)}" title="${n} alerts, ${fmtTime(e0.start)}–${fmtTime(evs[n - 1].start)} — click to choose">${evs.slice(0, 4).map(e => `<img loading="lazy" decoding="async" fetchpriority="low" src="${src(e)}" alt="">`).join('')}</div><b class="n">${n}</b>`;
}
// The alert pictures of one stacked marker, to choose from.
function openAlertPicker(anchor, g, pick) {
  document.querySelectorAll('.evt-pop').forEach(x => x.remove());
  const pop = document.createElement('div');
  pop.className = 'evt-pop';
  pop.innerHTML = g.evs.map((e, i) => `<button type="button" class="it cat-${evCat(e)}" data-i="${i}"><img src="media/${enc(e._cam || g.cam)}/events/${enc(e.thumb)}" alt="">
    <span class="cap">${e.labels.map(l => labelIcon(l.label)).join('')} ${esc(e.labels.map(l => l.label).join(', '))}<b>${fmtTime(e.start)}</b></span></button>`).join('');
  // In full screen only what's inside the full-screen picture shows.
  (document.fullscreenElement || document.body).appendChild(pop);
  const r = anchor.getBoundingClientRect(), pr = pop.getBoundingClientRect();
  pop.style.left = Math.max(8, Math.min(innerWidth - pr.width - 8, r.left + r.width / 2 - pr.width / 2)) + 'px';
  pop.style.top = (r.bottom + pr.height + 8 > innerHeight ? Math.max(8, r.top - pr.height - 6) : r.bottom + 6) + 'px';
  const close = (ev) => { if (ev && pop.contains(ev.target)) return; pop.remove(); document.removeEventListener('pointerdown', close, true); document.removeEventListener('keydown', esc1); };
  const esc1 = (ev) => { if (ev.key === 'Escape') close(); };
  setTimeout(() => { document.addEventListener('pointerdown', close, true); document.addEventListener('keydown', esc1); });
  pop.querySelectorAll('.it').forEach(b => b.onclick = () => { close(); pick(g.evs[+b.dataset.i]); });
}
const camTl = {
  id: null, data: null, zoom: 21600, end: null, loadedAt: 0, pv: new Map(), pfGen: 0,
  open(id) {
    hlsReady();  // for playing recordings (see Player.openHls)
    this.id = id; this.zoom = +$('ctl-zoom').value; this.end = null;
    this.load();
  },
  win() { const end = this.end || Date.now(); return [end - this.zoom * 1000, end]; },
  async load() {
    const id = this.id; if (!id) return;
    const [a, b] = this.win();
    try {
      const [t] = await api(`api/timeline?cameras=${enc(id)}&from=${enc(new Date(a).toISOString())}&to=${enc(new Date(b).toISOString())}`);
      if (id !== this.id) return;
      this.data = t || {segments: [], events: []}; this.loadedAt = Date.now();
      this.draw(); this.prefetch();
    } catch (e) {}
  },
  // The files the time-lapse comes from (the light stream 2 copies when kept).
  draw() {
    if (!this.data || this.dragging) return;
    const [a, b] = this.win(), span = b - a, pct = (t) => (t - a) / span * 100;
    const {axis, grid} = timeMarks(a, span, pct);
    $('ctl-axis').innerHTML = axis;
    declutterAxis($('ctl-axis'));
    let lane = `<div class="tl-grid">${grid}</div>`;
    const lastRec = this.data.segments.filter(x => x.kind !== 'clip').slice(-1)[0], pieces = [];
    for (const sg of this.data.segments) {
      const live = sg === lastRec && isGrowing(sg);
      const x0 = Math.max(0, pct(new Date(sg.start).getTime())), x1 = Math.min(100, pct(live ? Date.now() : new Date(sg.end).getTime()));
      if (x1 > 0 && x0 < 100 && x1 > x0) pieces.push({a: x0, b: x1, cls: streamOf(sg) === 'main' ? 'clip' : 'rec', live});
    }
    lane += solidBars(pieces, 15000 / (b - a) * 100, 'div', 'seg');
    if (this.data.pruning && this.data.segments.length) {
      const x = pct(new Date(this.data.segments[0].start).getTime());
      if (x >= -2 && x < 100) lane += `<div class="prune" style="left:${Math.max(0, x)}%" title="The oldest footage is being deleted to keep room free on the disk"><span>🗑</span></div>`;
    }
    this.groups = [];
    lane += evMarks(this.data.events, pct, '', this.id, $('ctl-lane').clientWidth, this.groups);
    const lb = $('ctl-lane'), pv = lb.querySelector('.preview');
    lb.innerHTML = lane + '<div class="head" hidden><em></em></div><div class="hover-line" hidden></div>';
    lb.appendChild(pv);
    $('cam-tl').querySelector('.legend').innerHTML = legendHtml('cam', [{...this.data, camera: this.id}]);
    this.paintStrip(); this.paintHead();
  },
  // Which parts of the time-lapse are ready to scrub.
  paintStrip() {
    const el = $('ctl-tlp'); if (!el || !this.data) return;
    const [a, b] = this.win();
    el.innerHTML = solidBars(stripPieces(this.id, a, b - a, this.data.segments), 15000 / (b - a) * 100, 'i');
  },
  // The time-lapse of everything in view: which hours have pictures, then their pages in the background.
  async prefetch() {
    if (!TIMELAPSE || !this.id) return;
    const gen = ++this.pfGen, id = this.id, [a, b] = this.win();
    await scrubLoad(id, a, b);
    if (gen !== this.pfGen || id !== this.id) return;
    this.paintStrip();
    scrubWarm(id, a, b, b);
  },
  // The white line: where the drag is, or what's playing.
  paintHead(T) {
    const h = $('ctl-lane').querySelector('.head'); if (!h) return;
    if (T == null && focusPlayback && focusPlayer && focusPlayer.item) T = focusPlayer.wallAt(focusPlayer.cur()).getTime();
    const [a, b] = this.win(), p = T == null ? -1 : (T - a) / (b - a);
    h.hidden = p < 0 || p > 1;
    if (!h.hidden) { h.style.left = (p * 100) + '%'; const em = h.querySelector('em'); if (em) em.textContent = fmtTime(new Date(T)); }
  },
  segAt(T) {
    const segs = (this.data && this.data.segments) || [];
    const hit = (sg) => new Date(sg.start).getTime() <= T && T < (isGrowing(sg) ? Date.now() + 5000 : new Date(sg.end).getTime() + 1000);
    return segs.find(x => x.kind === 'sub' && hit(x)) || segs.find(x => x.kind === 'recording' && hit(x)) || segs.find(hit);
  },
  // The time-lapse picture at T on the camera's picture.
  async scrubTo(T) {
    const el = $('focus-sprite'), surf = $('focus-surface');
    el.querySelector('.scrub-t').textContent = fmtDate(new Date(T));
    if (Date.now() - T < 15000) { liveStill(el, this.id); el.hidden = false; return; }
    const r = await scrubShow(el, this.id, T, surf.clientWidth, surf.clientHeight, true);
    if (r && this.scrubT === T) el.hidden = false;
  },
  // Once per screen frame, for the newest position.
  scrubSoon(T) {
    this.scrubT = T; this.paintHead(T);
    if (this.scrubQueued) return; this.scrubQueued = true;
    requestAnimationFrame(() => { this.scrubQueued = false; if (this.dragging) this.scrubTo(this.scrubT); });
  },
  // Play the camera's footage at time T in the camera view.
  playAt(T) {
    const sg = this.segAt(T);
    if (!sg) { toast('No recorded footage at that time (camera offline or not recording).'); $('focus-sprite').hidden = true; return; }
    playInFocus({camera: this.id, play: {url: sg.url, name: sg.name, kind: sg.kind, file_start: sg.start, offset: (T - new Date(sg.start).getTime()) / 1000}});
    // Keep the time-lapse picture up until the video shows the new time.
    const v = $('focus-video'), el = $('focus-sprite'), gen = this.hideGen = (this.hideGen || 0) + 1;
    const done = () => { if (this.hideGen === gen) el.hidden = true; };
    const check = () => { if (this.hideGen !== gen) return; if (v.readyState >= 2 && !v.seeking && v.currentTime > 0) done(); else setTimeout(check, 100); };
    setTimeout(check, 100); setTimeout(done, 5000);
  },
};
$('ctl-zoom').onchange = () => { camTl.zoom = +$('ctl-zoom').value; camTl.load(); };
$('ctl-left').onclick = () => { camTl.end = camTl.win()[1] - camTl.zoom * 500; camTl.load(); };
$('ctl-right').onclick = () => { const e = camTl.win()[1] + camTl.zoom * 500; camTl.end = e >= Date.now() ? null : e; camTl.load(); };
$('ctl-now').onclick = () => { camTl.end = null; camTl.load(); };
(function wireCamTl() {
  const lane = $('ctl-lane'), strip = $('ctl-tlp');
  const tAt = (e) => { const r = lane.getBoundingClientRect(), [a, b] = camTl.win(); return [Math.min(Date.now(), a + Math.min(Math.max((e.clientX - r.left) / r.width, 0), 1) * (b - a)), e.clientX - r.left]; };
  const preview = async (e) => {
    const [T, x] = tAt(e), pv = lane.querySelector('.preview');
    pv.hidden = false;
    pv.style.left = Math.min(Math.max(x, 100), lane.clientWidth - 100) + 'px';
    pv.querySelector('.t').textContent = fmtDate(new Date(T));
    const im = pv.querySelector('.img');
    await scrubNeed(camTl.id, T);
    const f = scrubFind(camTl.id, T);
    if (!f) { im.style.backgroundImage = ''; return; }
    // As big as the time-lapse picture's detail (up to 384 px wide).
    const m = f.m, w = Math.round(Math.max(192, Math.min(m.tw || 256, 384))), h = Math.round(w / (m.aspect || m.tw / m.th || 16 / 9));
    Object.assign(im.style, {width: w + 'px', height: h + 'px'});
    scrubStyle(im, camTl.id, T, w, h);
  };
  const down = (e) => {
    const pic = e.target.closest('.evt');
    if (pic && camTl.groups) {
      e.preventDefault();
      const g = camTl.groups[+pic.dataset.g];
      if (g.evs.length === 1) camTl.playAt(new Date(g.evs[0].start).getTime() - 3000);
      else openAlertPicker(pic, g, (ev) => camTl.playAt(new Date(ev.start).getTime() - 3000));
      return;
    }
    if (!camTl.data || markAt(e)) return;
    e.preventDefault();
    camTl.dragging = true; lane.setPointerCapture(e.pointerId); $('focus-surface').classList.add('scrubbing');
    lane.querySelector('.preview').hidden = true;
    const [T] = tAt(e); camTl.scrubT = T; camTl.paintHead(T); camTl.scrubTo(T);
  };
  lane.addEventListener('pointerdown', down);
  strip.addEventListener('pointerdown', (e) => { lane.dispatchEvent(new PointerEvent('pointerdown', e)); });
  // The marker nearest the pointer lights up; a guide line follows it.
  let hot = null;
  const setHot = (m) => { if (hot === m) return; if (hot) hot.classList.remove('hot'); hot = m; if (hot) hot.classList.add('hot'); lane.style.cursor = hot ? 'pointer' : ''; };
  lane.addEventListener('pointermove', (e) => {
    const g = lane.querySelector('.hover-line');
    if (g) { g.hidden = camTl.dragging; g.style.left = (e.clientX - lane.getBoundingClientRect().left) + 'px'; }
    setHot(camTl.dragging ? null : markAt(e));
  });
  lane.addEventListener('pointerleave', () => { setHot(null); const g = lane.querySelector('.hover-line'); if (g) g.hidden = true; });
  lane.addEventListener('pointermove', (e) => {
    if (!camTl.data) return;
    if (!camTl.dragging) return preview(e);
    camTl.scrubSoon(tAt(e)[0]);
  });
  const up = (e) => {
    if (!camTl.dragging) return;
    camTl.dragging = false; $('focus-surface').classList.remove('scrubbing');
    const [T] = tAt(e); camTl.playAt(T); camTl.draw();
  };
  lane.addEventListener('pointerup', up); lane.addEventListener('pointercancel', up);
  lane.addEventListener('pointerleave', () => { lane.querySelector('.preview').hidden = true; });
  lane.addEventListener('click', (e) => {
    const m = markAt(e);
    if (m) camTl.playAt(+m.dataset.t - 3000);
  });
})();
// While open: new footage and its time-lapse keep coming in (up to now),
// and the line follows what's playing.
setInterval(() => { if (page === 'live' && focusId && !camTl.end && !camTl.dragging) camTl.load(); }, 30000);
setInterval(() => { if (page === 'live' && focusId && !camTl.dragging) camTl.paintHead(); }, 500);
function stopFocus() { dropInlineBar(); if (focusUnbind) { focusUnbind(); focusUnbind = null; } stopFocusPlayback(false); stopTalk(); }

// ---------- live sound ----------
// The live picture is JPEGs (no sound): the camera's audio comes as its own
// MP3 stream, a second or two behind the picture. Every camera starts muted
// (nothing is remembered between visits); the speaker on each live picture
// turns that camera's sound on or off, and several can play at once:
// turning one on doesn't mute the others. Hovering a speaker shows the
// volume (one volume for all, remembered).
const livePlayers = new Map();  // camera → {a, loud, ctl, timer, warm}
const soundOn = (camId) => { const p = livePlayers.get(camId); return !!(p && p.loud); };
const anySound = () => [...livePlayers.values()].some(p => p.loud);
function soundVolume() { const v = +store.get('live-volume', 1); return isFinite(v) ? v : 1; }
function setSoundVolume(v) {
  store.set('live-volume', v);
  for (const p of livePlayers.values()) p.a.volume = v;
  document.querySelectorAll('.snd-vol').forEach(r => { if (+r.value !== v) r.value = v; });
  if (typeof tlApplySound === 'function' && page === 'recordings') tlApplySound();
}
function paintSound() {
  document.querySelectorAll('.snd').forEach(b => {
    const on = soundOn(b.dataset.cam);
    b.textContent = on ? '🔊' : '🔇';
    b.classList.toggle('on', on);
    b.title = on ? 'Sound on — click to mute' : 'Sound off — click to hear this camera';
  });
}
// Sound got ready before it's asked for: a camera's sound starts playing muted when its big picture
// opens or the pointer comes to its speaker, so the speaker only unmutes it (starting it on the click
// meant waiting for GAZE to start converting it and for the browser to build up a cushion). One
// camera is got ready at a time; it stops a minute later if the speaker isn't used. Not for cameras
// without sound, nor with the data saver on.
function warmSound(camId) {
  const c = cam(camId);
  if (!c || c.sound === false || c.has_sound === false || dataSaver) return;
  const p = livePlayers.get(camId);
  if (p) { if (!p.loud) { clearTimeout(p.warm); p.warm = setTimeout(() => stopSound(camId), 60000); } return; }
  for (const [id, q] of [...livePlayers]) if (!q.loud) dropPlayer(id);
  const q = playSound(camId, true);
  q.warm = setTimeout(() => stopSound(camId), 60000);
}
function startSound(camId) {
  const p = livePlayers.get(camId);
  if (p && p.a.getAttribute('src') && !p.a.error) {
    // Already playing (muted): straight to the newest sound, and on.
    clearTimeout(p.warm); p.loud = true;
    const a = p.a;
    if (a.buffered.length) { const end = a.buffered.end(a.buffered.length - 1); if (end - a.currentTime > 0.6) a.currentTime = end - 0.4; }
    a.volume = soundVolume(); a.muted = false; a.play().catch(() => {});
    paintSound();
    return;
  }
  if (p) dropPlayer(camId);
  playSound(camId, false);
}
function toggleSound(camId) { if (soundOn(camId)) stopSound(camId); else startSound(camId); }
function playSound(camId, quiet) {
  const a = document.createElement('audio'); a.preload = 'none'; a.hidden = true; document.body.appendChild(a);
  const p = {a, loud: !quiet, ctl: null, timer: null, warm: null};
  livePlayers.set(camId, p);
  const mine = () => livePlayers.get(camId) === p;
  a.muted = quiet; a.volume = soundVolume();
  const url = `live/${enc(camId)}/audio.mp3?t=${Date.now()}`;
  // The sound is handed to the player piece by piece as it arrives (Media Source), so it starts as
  // soon as there's a little: given the address, the browser first collects about 4 s of it.
  // (Browsers that can't take MP3 that way get the address.)
  if (window.MediaSource && MediaSource.isTypeSupported('audio/mpeg')) {
    const ms = new MediaSource(), ctl = new AbortController(); p.ctl = ctl;
    a.src = URL.createObjectURL(ms);
    ms.addEventListener('sourceopen', async () => {
      URL.revokeObjectURL(a.src);
      let sb; try { sb = ms.addSourceBuffer('audio/mpeg'); } catch (_) { fail(); return; }
      const queue = [];
      const pump = () => {
        if (sb.updating || ms.readyState !== 'open') return;
        try {
          // Only the last ~10 s are kept (it's live: nothing goes back).
          if (a.buffered.length && a.currentTime - a.buffered.start(0) > 30) { sb.remove(0, a.currentTime - 10); return; }
          if (queue.length) sb.appendBuffer(queue.shift());
        } catch (_) { fail(); }
      };
      sb.addEventListener('updateend', pump);
      let r; try { r = await fetch(url, { signal: ctl.signal }); } catch (_) { return; }
      if (!r.ok) { const j = await r.json().catch(() => ({})); fail(j.error); return; }
      const rd = r.body.getReader();
      for (;;) {
        let c; try { c = await rd.read(); } catch (_) { return; }
        if (c.done || ctl.signal.aborted) break;
        queue.push(c.value); pump();
      }
      if (!ctl.signal.aborted && mine()) stopSound(camId);
    }, { once: true });
  } else a.src = url;
  // Live sound: kept between about ¼ s and 1 s behind. Cameras send sound in
  // bursts: running dry makes it stop and start, so it plays a touch slower
  // when nearly out, and a touch faster when it falls behind — inaudible —
  // rather than jumping, which clicks. Only a big lag (after the tab was in
  // the background) is skipped.
  a.preservesPitch = true; a.playbackRate = 1;
  p.timer = setInterval(() => {
    if (!mine() || a.paused || !a.buffered.length) return;
    const lag = a.buffered.end(a.buffered.length - 1) - a.currentTime;
    if (lag > 4) { a.currentTime = a.buffered.end(a.buffered.length - 1) - 0.8; a.playbackRate = 1; }
    else a.playbackRate = lag > 1.6 ? 1.08 : lag > 1.1 ? 1.03 : lag < 0.25 ? 0.97 : 1;
  }, 400);
  // GAZE said why there's no sound (or nothing came).
  const fail = (msg) => {
    if (!mine()) return;
    const loud = p.loud;
    stopSound(camId);
    if (loud) toast(msg || 'No sound from this camera.', true);
  };
  // The browser only says "no supported source"; ask GAZE why.
  const why = async () => {
    if (!mine()) return;
    const loud = p.loud;
    stopSound(camId);
    // (Getting ready quietly: no message, just stop.)
    if (!loud) return;
    let msg = 'No sound from this camera.';
    try {
      const ctl = new AbortController();
      const r = await fetch(`live/${enc(camId)}/audio.mp3?t=${Date.now()}`, { signal: ctl.signal });
      if (r.ok) { ctl.abort(); msg = 'The sound wasn\'t ready yet. Press the speaker again.'; }
      else { const j = await r.json().catch(() => ({})); if (j.error) msg = j.error; }
    } catch (_) {}
    toast(msg, true);
  };
  a.onerror = why;
  a.onended = () => { if (!mine()) return; if (a.currentTime < 0.5) why(); else stopSound(camId); };
  a.play().then(paintSound).catch(e => { if (e && e.name === 'NotAllowedError') { const loud = p.loud; stopSound(camId); if (loud) toast('Could not play sound: ' + e.message, true); } else why(); });
  paintSound();
  return p;
}
function dropPlayer(camId) {
  const p = livePlayers.get(camId); if (!p) return;
  livePlayers.delete(camId);
  if (p.ctl) p.ctl.abort();
  clearInterval(p.timer); clearTimeout(p.warm);
  const a = p.a;
  a.onerror = a.onended = null;
  a.pause(); a.removeAttribute('src'); a.load(); a.remove();
}
// One camera's sound off, or (no camera given) every camera's.
function stopSound(camId) {
  if (camId) dropPlayer(camId); else for (const id of [...livePlayers.keys()]) dropPlayer(id);
  paintSound();
}

// ---------- sound detection (camera → Audio) ----------
// The kinds of sound to tick, and (for a saved camera) what it hears now.
function wireSoundDetect(camId) {
  const box = $('c-snd-kinds'); if (!box) return;
  $('c-snd-on').onchange = () => { $('c-snd-box').hidden = !chk('c-snd-on'); };
  $('c-snd-sens').oninput = () => { $('c-snd-sens-v').textContent = val('c-snd-sens'); };
  const paint = (r) => {
    const chosen = new Set(JSON.parse(box.dataset.kinds));
    if (!box.children.length) box.innerHTML = r.kinds.map(k => `<label class="check"><input type="checkbox" value="${esc(k.id)}" ${chosen.has(k.id) ? 'checked' : ''}> ${esc(k.name)}</label>`).join('');
    const st = camId && r.cameras[camId], el = $('c-snd-now'); if (!el) return;
    el.innerHTML = !st ? (chk('c-snd-on') ? 'Starts listening once saved.' : '')
      : st.error ? `<span class="err">Not listening: ${esc(st.error)}</span>`
      : `Hearing now: ${st.now.map(([n, v]) => `${esc(n)} ${Math.round(v * 100)}%`).join(' · ') || '…'}${st.last_heard ? ` — last alert: <b>${esc(st.last_heard)}</b> at ${fmtTime(new Date(st.last_at))}` : ''}`;
  };
  // Asked for only while the camera window is open on its Audio tab (it kept asking every 1½ s for as long as
  // the page was open, once the window had been opened: the closed window's content is still on the page).
  // The list of sounds is drawn at once (from the last answer, else asked
  // for now), not when the first 1½ s tick comes round after the tab opens.
  const tab = box.closest('[data-tab]'), dlg = $('cam-dialog');
  const got = (r) => { wireSoundDetect.last = r; paint(r); };
  if (wireSoundDetect.last) paint(wireSoundDetect.last);
  api('api/sound').then(got).catch(() => {});
  let timer = null;
  const tick = () => {
    clearTimeout(timer);
    if (!box.isConnected) return;
    if (dlg.open && tab && !tab.hidden) api('api/sound').then(got).catch(() => {});
    timer = setTimeout(tick, 1500);
  };
  // Opening the Sound tab asks straight away.
  if (tab) new MutationObserver(() => { if (!tab.hidden) tick(); }).observe(tab, {attributes: true, attributeFilter: ['hidden']});
  tick();
}

// ---------- two-way audio ----------
// Push to talk: hold the button and speak; a quick tap keeps talking until
// the next tap. The microphone is captured in an AudioWorklet, brought down
// to 8 kHz 16-bit mono and sent over a WebSocket; GAZE plays it on the
// camera's speaker. What's said while connecting is kept and sent once the
// speaker is ready, so the first words aren't lost.
let talk = null;
const TALK_WORKLET = `class Mic extends AudioWorkletProcessor {
  process(inputs) { const ch = inputs[0][0]; if (ch) this.port.postMessage(ch.slice(0)); return true; }
}
registerProcessor('gaze-mic', Mic);`;
function talkLabel(text, cls) {
  document.querySelectorAll('#focus-talk, .p-talk').forEach(b => {
    b.querySelector('span').textContent = text;
    b.classList.toggle('talking', cls === 'talking'); b.classList.toggle('connecting', cls === 'connecting');
  });
}
function stopTalk() {
  if (!talk) return;
  const t = talk; talk = null;
  // Send what's left, then (with the chime on) a short "goodbye" tune so
  // whoever is there knows you've stopped talking, then close.
  try { if (t.flush) t.flush(); } catch (_) {}
  let wait = 150;
  if (t.chimeMs && t.ready && t.ws && t.ws.readyState === 1) {
    const end = goodbyeChime();
    for (let i = 0; i < end.length; i += 320) t.ws.send(end.slice(i, i + 320).buffer);
    wait = end.length / 8 + 400;
  }
  setTimeout(() => { try { t.ws && t.ws.close(); } catch (_) {} }, wait);
  t.stream && t.stream.getTracks().forEach(tr => tr.stop());
  t.ctx && t.ctx.close().catch(() => {});
  talkLabel('Push to talk');
}
// Notes ([Hz, start s]) as a soft bell-like tune: 8 kHz, 16-bit samples,
// like the voice sent to the camera's speaker.
function chimeTune(notes, seconds, decay, loud) {
  const rate = 8000, len = Math.round(rate * seconds), out = new Int16Array(len);
  for (const [f, start] of notes) {
    const s0 = Math.round(start * rate);
    for (let i = 0; s0 + i < len; i++) {
      const t = i / rate, env = Math.min(1, t / 0.008) * Math.exp(-t * decay);
      const v = Math.sin(2 * Math.PI * f * t) + 0.3 * Math.sin(2 * Math.PI * f * 2 * t);
      out[s0 + i] = Math.max(-32767, Math.min(32767, out[s0 + i] + v * env * loud * 32767 / 1.3));
    }
  }
  return out;
}
// Talking stopped: three quick falling notes (G, E, C), softer and shorter
// than the doorbell chime.
function goodbyeChime() { return chimeTune([[783.99, 0], [659.25, 0.13], [523.25, 0.26]], 0.7, 9, 0.4); }
// A two-tone "ding-dong" doorbell chime: 8 kHz, 16-bit samples, like the
// voice sent to the camera's speaker.
function doorbellChime() {
  const rate = 8000, notes = [[659.25, 0], [523.25, 0.55]], len = Math.round(rate * 1.6);
  const out = new Int16Array(len);
  for (const [f, start] of notes) {
    const s0 = Math.round(start * rate);
    for (let i = 0; s0 + i < len; i++) {
      const t = i / rate, env = Math.min(1, t / 0.01) * Math.exp(-t * 3.2);
      const v = Math.sin(2 * Math.PI * f * t) + 0.35 * Math.sin(2 * Math.PI * f * 2 * t) + 0.12 * Math.sin(2 * Math.PI * f * 3 * t);
      out[s0 + i] = Math.max(-32767, Math.min(32767, out[s0 + i] + v * env * 0.55 * 32767 / 1.47));
    }
  }
  return out;
}
async function startTalk(camId, latch) {
  if (!navigator.mediaDevices || !navigator.mediaDevices.getUserMedia || !window.AudioWorkletNode) {
    toast('The browser only allows the microphone on secure pages: open GAZE as https://… (for example through Tailscale) or as http://localhost on this computer.', true);
    return;
  }
  const t = talk = {cam: camId, latch, ready: false, queue: []};
  // Hear the camera too, so the conversation goes both ways (the sound
  // stays on afterwards to hear the answer; the speaker button turns it off).
  if (!soundOn(camId)) startSound(camId);
  // A doorbell chime first (camera's setting): sent ahead of the voice, which
  // starts once the chime has played.
  const camInfo = status && status.cameras.find(x => x.id === camId);
  if (!camInfo || camInfo.talk_chime !== false) {
    const chime = doorbellChime();
    for (let i = 0; i < chime.length; i += 320) t.queue.push(chime.slice(i, i + 320).buffer);
    t.chimeMs = chime.length / 8;
  }
  talkLabel('Connecting…', 'connecting');
  // Connect to the speaker and open the microphone at the same time.
  t.ws = new WebSocket(location.href.replace(/^http/, 'ws').replace(/[#?].*$/, '').replace(/[^/]*$/, '') + `api/cameras/${enc(camId)}/talk`);
  t.ws.binaryType = 'arraybuffer';
  t.ws.onmessage = (ev) => {
    let m; try { m = JSON.parse(ev.data); } catch (_) { return; }
    if (m.error) { toast(m.error, true); if (talk === t) stopTalk(); return; }
    if (!m.ok || talk !== t) return;
    t.ready = true;
    for (const b of t.queue) t.ws.send(b);
    t.queue = [];
    // The microphone joins once the chime has played (it starts now).
    if (t.chimeMs) t.muteUntil = performance.now() + t.chimeMs;
    talkLabel(t.latch ? 'Talking — tap to stop' : 'Talking… release to stop', 'talking');
  };
  t.ws.onclose = () => { if (talk === t) { if (t.ready) toast('Talking stopped'); else toast('Could not connect to the camera speaker', true); stopTalk(); } };
  try {
    t.stream = await navigator.mediaDevices.getUserMedia({audio: {echoCancellation: true, noiseSuppression: true, autoGainControl: true, channelCount: 1}});
  } catch (e) { toast('No microphone: ' + e.message, true); if (talk === t) stopTalk(); return; }
  if (talk !== t) { t.stream.getTracks().forEach(tr => tr.stop()); return; }
  t.ctx = new AudioContext();
  await t.ctx.audioWorklet.addModule(URL.createObjectURL(new Blob([TALK_WORKLET], {type: 'text/javascript'})));
  if (talk !== t) { t.ctx.close(); t.stream.getTracks().forEach(tr => tr.stop()); return; }
  const src = t.ctx.createMediaStreamSource(t.stream), node = new AudioWorkletNode(t.ctx, 'gaze-mic');
  const ratio = t.ctx.sampleRate / 8000; let pos = 0, acc = 0, cnt = 0, out = [];
  const push = () => {
    if (!out.length) return;
    const buf = new Int16Array(out).buffer; out = [];
    // Speech from before the speaker was ready isn't kept: sent late, it
    // would stay as a delay for the whole conversation.
    if (t.ready && t.ws.readyState === 1) t.ws.send(buf);
  };
  t.flush = push;
  node.port.onmessage = (e2) => {
    // While the chime plays, the microphone isn't sent (the chime goes first).
    if (!t.ready || (t.muteUntil && performance.now() < t.muteUntil)) { pos = acc = cnt = 0; return; }
    // Average the samples that fall into each 1/8000 s (a simple low-pass).
    for (const v of e2.data) {
      acc += v; cnt++; pos += 1;
      if (pos >= ratio) { pos -= ratio; out.push(Math.max(-1, Math.min(1, acc / cnt)) * 32767); acc = 0; cnt = 0; }
    }
    if (out.length >= 320) push();
  };
  src.connect(node);
}
// Push to talk (hold); a quick tap latches (tap again to stop).
// "Say…": type words and the camera's speaker says them (the computer
// running GAZE turns them into speech).
function setupSayButton(c, b = $('focus-say')) {
  if (!b) return;
  b.hidden = !c.talk || !me || me.role === 'viewer';
  b.onclick = (e) => { e.stopPropagation(); openSay(c, b); };
}
// 🚨 Siren: loud alarm with spoken warnings, through the camera's speaker.
const sirenOn = new Set();
// The siren sounds (the same list as siren::TONES on the server).
const SIREN_TONES = [['wail', 'Wail: slow rise and fall'], ['yelp', 'Yelp: fast rise and fall'], ['hilo', 'Two-tone: high, low, high, low'], ['whoop', 'Whoop: rising sweeps'], ['alarm', 'Intruder alarm: fast beeping']];
function setupSirenButton(c, b = $('focus-siren')) {
  if (!b) return;
  b.hidden = !c.talk || !me || me.role === 'viewer';
  const paint = () => {
    const on = sirenOn.has(c.id) || ((status && status.sirens) || []).includes(c.id);
    b.classList.toggle('siren-on', on);
    // (A button with its own symbol, 🚨 in front, gets the words alone.)
    const sp = b.querySelector('span');
    (sp || b).textContent = sp ? (on ? 'Stop Siren' : 'Start Siren') : on ? '⏹ Stop Siren' : '🚨 Start Siren';
  };
  paint(); b._paint = paint;
  b.onclick = async (e) => {
    e.stopPropagation();
    if (sirenOn.has(c.id) || ((status && status.sirens) || []).includes(c.id)) {
      // Stopped here at once (the server's list of sounding sirens comes a moment later).
      sirenOn.delete(c.id); clearTimeout(b._t);
      if (status && status.sirens) status.sirens = status.sirens.filter(x => x !== c.id);
      paintSirens(); paint();
      await api(`api/cameras/${enc(c.id)}/siren/stop`, {method: 'POST'}).catch(() => {});
      return refreshStatus();
    }
    if (!confirm(`Sound the siren on ${c.name}? It's loud, with spoken warnings, until you stop it or the set time is up.`)) return;
    b.disabled = true;
    try {
      const r = await api(`api/cameras/${enc(c.id)}/siren`, {method: 'POST'});
      sirenOn.add(c.id); paintSirens(); paint();
      clearTimeout(b._t); b._t = setTimeout(() => { sirenOn.delete(c.id); paint(); }, r.seconds * 1000 + 3000);
    } catch (err) { toast(err.message, true); } finally { b.disabled = false; }
  };
}
// The siren buttons follow what the server says is sounding.
function paintSirens() { document.querySelectorAll('.siren-btn, #focus-siren').forEach(b => b._paint && b._paint()); }
const SAY_RECENT = 'gaze-say-recent';
function openSay(c, anchor) {
  document.querySelectorAll('.say-pop').forEach(x => x.remove());
  let recent = []; try { recent = JSON.parse(localStorage.getItem(SAY_RECENT) || '[]'); } catch (_) {}
  const pop = document.createElement('form');
  pop.className = 'say-pop';
  pop.innerHTML = `<div class="row"><input type="text" maxlength="400" placeholder="What should ${esc(c.name)} say?" autocomplete="off" list="say-recent"><button type="submit" class="primary">🔊 Say</button></div>
    <datalist id="say-recent">${recent.map(t => `<option value="${esc(t)}">`).join('')}</datalist>
    <div class="say-quick">${((status && status.say_phrases) || []).map(t => `<button type="button" class="small">${esc(t)}</button>`).join('')}</div>
    <div class="hint say-msg"></div>`;
  (anchor.closest('dialog, .fspov, body') || document.body).appendChild(pop);
  const r = anchor.getBoundingClientRect(), w = Math.min(420, innerWidth - 16);
  Object.assign(pop.style, {left: Math.max(8, Math.min(innerWidth - w - 8, r.left)) + 'px', width: w + 'px'});
  if (r.top > 200) pop.style.bottom = (innerHeight - r.top + 6) + 'px'; else pop.style.top = (r.bottom + 6) + 'px';
  const inp = pop.querySelector('input'), msg = pop.querySelector('.say-msg'), go = pop.querySelector('[type=submit]');
  inp.focus();
  // Sent one after another: more can be sent while one is being said.
  let waiting = 0;
  const show = () => { msg.className = 'hint say-msg'; msg.textContent = waiting > 1 ? `Saying it… (${waiting - 1} more waiting)` : 'Saying it…'; };
  const send = async (text) => {
    text = text.trim(); if (!text) return;
    waiting++; show(); inp.value = ''; inp.focus();
    recent = [text, ...recent.filter(t => t !== text)].slice(0, 10);
    try { localStorage.setItem(SAY_RECENT, JSON.stringify(recent)); } catch (_) {}
    try {
      await api(`api/cameras/${enc(c.id)}/say`, {method: 'POST', json: {text}});
      waiting--; if (waiting) show(); else { msg.className = 'hint say-msg okc'; msg.textContent = '✓ Said'; }
    } catch (e) { waiting--; msg.className = 'hint say-msg err'; msg.textContent = e.message; }
  };
  pop.onsubmit = (e) => { e.preventDefault(); send(inp.value); };
  pop.querySelectorAll('.say-quick button').forEach(b => b.onclick = () => send(b.textContent));
  pop.onkeydown = (e) => { if (e.key === 'Escape') { e.stopPropagation(); e.preventDefault(); close(); } };
  const away = (e) => { if (!pop.contains(e.target) && e.target !== anchor && !anchor.contains(e.target)) close(); };
  const close = () => { pop.remove(); document.removeEventListener('pointerdown', away, true); };
  setTimeout(() => document.addEventListener('pointerdown', away, true), 0);
}
function setupTalkButton(c, b = $('focus-talk')) {
  b.hidden = !c.talk;
  if (talk && talk.cam !== c.id) stopTalk();
  if (!c.talk) return;
  talkLabel(talk ? (talk.latch ? 'Talking — tap to stop' : 'Talking…') : 'Push to talk', talk ? 'talking' : '');
  let downAt = 0;
  b.onclick = null;
  b.oncontextmenu = (e) => e.preventDefault();
  b.onpointerdown = (e) => {
    e.preventDefault();
    if (talk && talk.latch) { stopTalk(); downAt = 0; return; }
    downAt = Date.now();
    try { b.setPointerCapture(e.pointerId); } catch (_) {}
    startTalk(c.id, false);
  };
  const up = () => {
    if (!downAt || !talk) return;
    const held = Date.now() - downAt; downAt = 0;
    if (held < 350) { talk.latch = true; talkLabel(talk.ready ? 'Talking — tap to stop' : 'Connecting…', talk.ready ? 'talking' : 'connecting'); }
    else stopTalk();
  };
  b.onpointerup = up; b.onpointercancel = up;
}

function updateFocus() {
  const c = cam(focusId);
  if (!c) { location.hash = '#live'; return; }
  updateOverlay($('focus-surface'), c, feedQ(c, 'focus'));
  const r = c.recorder || c.buffer;
  const btn = $('focus-rec');
  btn.hidden = !r || !c.enabled;
  if (r) {
    btn.innerHTML = r.paused ? '<i class="bi">⏺</i><span>Resume recording</span>' : '<i class="bi">⏸</i><span>Pause recording</span>';
    btn.classList.toggle('primary', r.paused);
    btn.onclick = async () => {
      if (!r.paused && !confirm(`Pause recording for ${c.name}?\nIt resumes automatically when the NVR restarts.`)) return;
      await api(`api/cameras/${enc(c.id)}/${r.paused ? 'resume' : 'pause'}`, {method: 'POST'}).catch(e => toast(e.message, true));
      refreshStatus();
    };
  }
  const info = c.info || {}, main = info.main, sub = info.sub;
  const st = camState(c), d = c.detect;
  const s = (x) => x ? `${x.width}×${x.height} ${String(x.codec).toUpperCase()} ${x.fps ? x.fps + ' fps' : ''}` : '–';
  $('focus-info').innerHTML = `
    <dt>Status</dt><dd>${esc(st.text === 'REC' ? 'Recording' : st.text)}</dd>
    <dt>Recording</dt><dd>${esc(MODE_TEXT[c.record_mode] || c.record_mode)}</dd>
    ${r && r.since ? `<dt>Recording for</dt><dd>${fmtDur((Date.now() - new Date(r.since)) / 1000)}</dd>` : ''}
    <dt>Main stream</dt><dd>${esc(s(main))}</dd>
    ${c.has_sub ? `<dt>Sub-stream</dt><dd>${esc(s(sub))}</dd>` : ''}
    <dt>Live view</dt><dd>${Live.fps(c.id, feedQ(c, 'focus')).toFixed(1)} fps</dd>
    <dt>Detection</dt><dd>${!c.detection ? 'Off' : d ? (d.running ? `${d.motion ? 'Motion now' : 'Watching'}${c.ai ? ' + AI' : ''}` : 'Starting…') : 'Starting…'}</dd>
    ${d && d.parked && d.parked.length ? `<dt>Parked</dt><dd title="Not alerting until they move">${esc(d.parked.join(', '))} (ignored until moved)</dd>` : ''}
    ${d && d.last_event ? `<dt>Last alert</dt><dd>${fmtDate(d.last_event)}</dd>` : ''}
    <dt>Reconnects</dt><dd>${r ? r.restarts : 0}</dd>`;
  const errs = streamErrors(c);
  if (!errs.length && r && r.last_error && r.state !== 'recording') errs.push(r.last_error);
  if (r && r.gpu_fallback) errs.push('GPU failed, using CPU: ' + (r.gpu_error || ''));
  if (d && d.ai_error) errs.push('AI: ' + d.ai_error);
  if (d && d.error) errs.push('Detection: ' + d.error);
  $('focus-err').hidden = !errs.length;
  $('focus-err').textContent = errs.join(' — ');
}

async function loadActivity() {
  const id = focusId, box = $('focus-activity');
  if (!id) return;
  const f = $('focus-filter').value;
  const ai = allAlertTypes().filter(t => t !== 'motion');
  const types = f === 'ai' ? ai.join(',') : f === 'motion' ? 'motion' : ['motion', ...ai].join(',');
  const from = new Date(Date.now() - 7 * 86400000).toISOString();
  let items = [];
  try { items = await api(`api/recordings?cameras=${enc(id)}&from=${enc(from)}&limit=80${types ? '&types=' + enc(types) : ''}`); } catch (e) {}
  if (focusId !== id) return;
  box.innerHTML = items.length ? '' : '<div class="empty" style="padding:20px">No alerts in the last 7 days. Recordings are on the timeline.</div>';
  for (const it of items) {
    const row = document.createElement('div');
    row.className = 'act';
    const dur = (new Date(it.end) - new Date(it.start)) / 1000;
    row.innerHTML = `<img loading="lazy" src="${esc(it.thumb || '')}" alt="" data-err="hide">
      <div class="meta"><div>${labelTags(it.event.labels, it.event.motion)}</div>
      <div class="muted">${fmtDate(it.start)} · ${fmtDur(dur)}</div></div>`;
    row.onclick = () => { box.querySelectorAll('.act').forEach(a => a.classList.remove('active')); row.classList.add('active'); playInFocus(it); };
    if (!it.play && !it.pending) row.style.opacity = .5;
    box.appendChild(row);
  }
}
$('focus-filter').onchange = loadActivity;
setInterval(() => { if (page === 'live' && focusId && !focusPlayback) loadActivity(); }, 30000);

function noVideo(it) {
  toast(it.pending ? 'This alert is still being recorded. Its full-quality clip will be ready a few seconds after the activity stops.' : 'The video for this alert is no longer available.', !it.pending);
}
function playInFocus(it) {
  if (!it.play) return noVideo(it);
  hlsReady();
  focusPlayback = it;
  updateSubscriptions();
  $('focus-img').hidden = true;
  $('focus-surface').classList.add('pb');
  $('focus-surface').querySelectorAll('.ov:not(.pov-osd)').forEach(o => o.hidden = true);
  if (!focusPlayer) focusPlayer = new Player($('focus-video'), $('focus-player-controls'), $('focus-msg'));
  focusPlayer.setHidden(false);
  $('focus-player-controls').hidden = false;
  focusPlayer.load({...it.play, camera: it.camera, marks: alertMarks(it.event)});
  $('focus-live').hidden = false;
  whenHd(it, () => focusPlayback === it, focusPlayer);
}
// An alert whose full-quality clip isn't saved yet (still going, or just
// ended) plays from the continuous recording, often stream 2: watch for the
// clip and switch to it at the same moment once it's there.
function whenHd(it, still, player, done) {
  if (!it.event || !it.pending || (it.play && it.play.kind === 'clip')) return;
  if (it._hdWatch) return;
  if (player.msg && it.play) { player.msg.hidden = false; player.msg.textContent = 'Standard quality for now — the full-quality clip opens when it’s saved'; setTimeout(() => { if (player.item && player.item.kind !== 'clip') player.msg.hidden = true; }, 5000); }
  it._hdWatch = true;
  const t0 = Date.now();
  const look = async () => {
    if (!still() || Date.now() - t0 > 240000) { it._hdWatch = false; return; }
    try {
      const at = new Date(it.event.start).getTime();
      const items = await api(`api/recordings?cameras=${enc(it.camera)}&from=${enc(new Date(at - 1000).toISOString())}&to=${enc(new Date(at + 1000).toISOString())}&limit=20`);
      const n = items.find(x => x.event && x.event.id === it.event.id);
      if (n && n.play && n.play.kind === 'clip') {
        it._hdWatch = false;
        if (!still()) return;
        // The same moment in the clip (or its start, if not playing yet).
        const p = player.item, cur = p && p.file_start && player.video.currentTime > 0 ? new Date(p.file_start).getTime() + player.cur() * 1000 : null;
        const off = cur ? Math.max(0, (cur - new Date(n.play.file_start).getTime()) / 1000) : 0;
        Object.assign(it, {play: n.play, end: n.end, pending: false, download: n.download, event: n.event});
        player.load({...n.play, offset: off, camera: it.camera, marks: alertMarks(it.event)}, !player.video.paused || !cur);
        toast('Now playing the full-quality clip');
        if (done) done(n);
        return;
      }
      if (n && !n.pending) { it._hdWatch = false; return; }
    } catch (e) {}
    setTimeout(look, 3000);
  };
  setTimeout(look, 2000);
}
function stopFocusPlayback(resub = true) {
  if (!focusPlayback) return;
  focusPlayback = null;
  if (focusPlayer) focusPlayer.stop();
  if (focusPlayer) focusPlayer.setHidden(true);
  $('focus-img').hidden = false;
  $('focus-surface').classList.remove('pb');
  $('focus-player-controls').hidden = true;
  $('focus-surface').querySelectorAll('.ov:not(.pov-osd)').forEach(o => o.hidden = false);
  $('focus-live').hidden = true;
  $('focus-activity').querySelectorAll('.act').forEach(a => a.classList.remove('active'));
  if (resub) updateSubscriptions();
}
$('focus-live').onclick = () => stopFocusPlayback();

// "Show motion": boxes around moving objects, with their size in pixels.
let focusMotionTimer = null;
$('focus-motion').onclick = () => {
  const on = !focusMotionTimer;
  $('focus-motion').classList.toggle('on', on);
  // (SVG elements have no .hidden property: use the attribute.)
  $('focus-boxes').toggleAttribute('hidden', !on);
  $('focus-motion-info').hidden = !on;
  clearInterval(focusMotionTimer); focusMotionTimer = null;
  if (on) focusMotionTimer = setInterval(updateFocusMotion, 400);
};
async function updateFocusMotion() {
  if (page !== 'live' || !focusId || focusPlayback) { $('focus-boxes').innerHTML = ''; return; }
  const m = await api(`api/cameras/${enc(focusId)}/motion`).catch(() => null);
  if (!m) return;
  // Place the box layer over the picture (it is letterboxed inside the frame).
  const img = $('focus-img'), sv = $('focus-boxes'), W = img.clientWidth, H = img.clientHeight;
  const iw = img.naturalWidth || 16, ih = img.naturalHeight || 9, k = Math.min(W / iw, H / ih);
  Object.assign(sv.style, {left: (W - iw * k) / 2 + 'px', top: (H - ih * k) / 2 + 'px', width: iw * k + 'px', height: ih * k + 'px'});
  sv.innerHTML = m.objects.map(o => `<rect x="${o.x}" y="${o.y}" width="${o.w}" height="${o.h}" fill="none" stroke="${m.moving ? '#ef4444' : '#f59e0b'}" stroke-width="2" vector-effect="non-scaling-stroke"/>`).join('');
  $('focus-motion-info').textContent = !m.running ? 'Motion detection is off for this camera'
    : `Biggest moving object: ${m.biggest_px.toLocaleString()} px · needs ${m.min_object_px.toLocaleString()} px` + (m.moving ? ' · MOTION' : '');
}
$('focus-back').onclick = () => location.hash = '#live';

// ======================================================================
// Recordings
// ======================================================================
const startOfDay = (d) => { const x = new Date(d); x.setHours(0, 0, 0, 0); return x; };
const endOfDay = (d) => { const x = new Date(d); x.setHours(23, 59, 59, 999); return x; };
// The Alerts filter starts on the usual things (remembered per browser).
const DEFAULT_TYPES = ['person', 'vehicle', 'package', 'face', 'plate'];
// "Last 24 hours" (the default): from the start of the hour a day ago
// (so it only moves once an hour), up to the end of today.
const last24From = () => { const h = new Date(); h.setMinutes(0, 0, 0); return new Date(h.getTime() - 86400000); };
const rec = {mode: 'list', today: false, last24: true, cameras: new Set(), from: last24From(), to: endOfDay(new Date()), todFrom: '', todTo: '',
  types: new Set(canonKinds(store.get('alert-types', DEFAULT_TYPES))), items: [], who: ''};
const saveTypes = () => store.set('alert-types', [...rec.types]);
// The Alerts filters as they start: the last 24 hours, every camera, the usual kinds,
// new and viewed, anyone.
function resetAlertFilters() {
  rec.cameras = new Set(); rec.prevCameras = null; rec.backView = null;
  rec.from = last24From(); rec.to = endOfDay(new Date()); rec.todFrom = ''; rec.todTo = ''; rec.today = false; rec.last24 = true;
  rec.types = new Set(DEFAULT_TYPES); saveTypes();
  rec.seen = ''; rec.src = ''; rec.who = ''; rec.fromHeat = null;
  if ($('f-seen')) $('f-seen').value = '';
  if ($('f-who')) $('f-who').value = '';
}
let recPlayer = null;

function showRecordings(camId, mode) {
  hlsReady();  // the continuous player, ready by the time it's needed
  if (camId && cam(camId)) rec.cameras = new Set([camId]);
  renderFilters();
  setRecMode(mode || 'timeline');
}

function setRecMode(mode) {
  rec.mode = mode;
  $('rec-title').textContent = mode === 'list' ? 'Alerts' : 'Recordings';
  $('rec-list').hidden = mode !== 'list';
  $('rec-timeline').hidden = mode !== 'timeline';
  applyTlOrient();
  // Recordings: the title and filters in the timeline's top bar, with the zoom and earlier / later buttons
  // (the cameras and the timeline get the whole width); Alerts keep them across the top.
  $('page-recordings').classList.toggle('tl-mode', mode === 'timeline');
  const fl = document.querySelector('#page-recordings .filters');
  if (mode === 'timeline') { if (fl.parentElement !== $('tl-top-l')) $('tl-top-l').appendChild(fl); }
  else if (fl.parentElement !== $('page-recordings')) $('page-recordings').prepend(fl);
  $('f-types').hidden = mode !== 'list';
  document.querySelectorAll('#page-recordings .list-only').forEach(e => e.hidden = mode !== 'list');
  document.querySelectorAll('#page-recordings .tl-only').forEach(e => e.hidden = mode === 'list' || !TIMELAPSE);
  if (mode === 'list') { tlStop(); loadRecordings(); wireDescribeSearch(); }
  else { closeAlert(); if (!resumeTimeline()) loadTimeline(); }
}
// What the timeline shows (cameras and days): coming back to the same, it
// carries on as it was — players, pictures and time-lapse kept — instead of
// loading everything again (only newer footage is fetched).
const tlKey = () => [[...rec.cameras].sort().join(','), rec.from && rec.from.getTime(), rec.to && rec.to.getTime()].join('|');
function resumeTimeline() {
  if (tl.key !== tlKey() || !document.querySelector('#tl-videos .surface') || Date.now() - (tl.loadedAt || 0) > 3 * 3600000) return false;
  drawTimeline(); tlSync(true); prefetchSprites();
  refreshTimelineData();
  return true;
}
// Newer footage and alerts for the timeline as it is (nothing reloaded).
// What the timeline has already is kept, and only what ended in the last few minutes is asked for and put with it
// (a day of short recordings from many cameras is megabytes: the whole of it every few seconds made the page lag). The
// whole is asked for again every ten minutes, which also takes away what was deleted meanwhile.
function tlMerge(old, part) {
  return part.map((c, i) => {
    if (c.since == null) return c;
    const cut = c.since, o = old[i];
    const keep = o.segments.filter(x => Date.parse(x.end) < cut);
    let segs = keep.concat(c.segments);
    if (keep.length && c.segments.length && Date.parse(keep[keep.length - 1].start) > Date.parse(c.segments[0].start)) segs.sort((x, y) => Date.parse(x.start) - Date.parse(y.start));
    const fresh = new Set(c.events.map(e => e.id));
    const evs = o.events.filter(e => !fresh.has(e.id) && Date.parse(e.end) < cut).concat(c.events);
    evs.sort((x, y) => Date.parse(x.start) - Date.parse(y.start));
    return {...c, segments: segs, events: evs, since: undefined};
  });
}
// After each timeline answer: the server's clock (for the next "what's
// new"), and, while some recordings' streams were only guessed (their
// picture size still being read), the whole timeline again in a few seconds:
// what the page already has isn't sent again, so a wrong guess would stay
// (footage hidden from the stream shown) until the page was reloaded.
function tlNoteServer(d) {
  const c = (d || []).find(x => x.now);
  tl.serverAt = c ? c.now : Date.now();
  clearTimeout(tlNoteServer.t);
  if (!(d || []).some(x => x.settling)) { tl.settleTries = 0; return; }
  if ((tl.settleTries = (tl.settleTries || 0) + 1) > 6) return;
  tl.fullAt = 0;
  tlNoteServer.t = setTimeout(() => { if (page === 'recordings' && rec.mode === 'timeline' && !document.hidden) refreshTimelineData(); }, 5000);
}
function refreshTimelineData() {
  const q = new URLSearchParams({from: rec.from.toISOString(), to: new Date(Math.max(rec.to.getTime(), Date.now())).toISOString()});
  if (rec.cameras.size) q.set('cameras', [...rec.cameras].join(','));
  const whole = Date.now() - (tl.fullAt || 0) > 600000 || !tl.data.length;
  // (Counted on the server's clock: a browser a few minutes fast asked for
  // too little and new footage was missed until the page was reloaded.)
  if (!whole) q.set('since', Math.max(0, (tl.serverAt || tl.loadedAt || 0) - 120000));
  return api('api/timeline?' + q).then(d => {
    if (tl.dragging || page !== 'recordings') return;
    // A camera added or removed meanwhile: build the players afresh.
    const same = d.length === tl.data.length && d.every((c, i) => c.camera === tl.data[i].camera);
    if (!same && !whole) return refreshTimelineData.again = setTimeout(() => { tl.fullAt = 0; refreshTimelineData(); }, 100);
    tl.data = same && !whole ? tlMerge(tl.data, d) : d; tl.loadedAt = Date.now();
    if (whole) tl.fullAt = Date.now();
    tlNoteServer(d);
    if (!same) buildTimelineVideos();
    drawTimeline(); prefetchSprites();
    if (!same) tlSync(true);
    tlDeepPoll();
  }).catch(() => {});
}
// Deep storage is read in the background the first time (a network drive with many files): ask again until it is.
let tlDeepTries = 0;
function tlDeepPoll() {
  if (!tl.data.some(c => c.deep_loading)) { tlDeepTries = 0; return; }
  if (tlDeepTries++ === 0) toast('Older footage on deep storage is still being listed — it appears in a moment');
  if (tlDeepTries < 120) setTimeout(() => { if (page === 'recordings') refreshTimelineData(); }, 5000);
}
// One list for new / viewed, and for who reported the alert: the camera
// itself (ONVIF, Settings → camera → AI → Camera's own detection) or GAZE.
$('f-seen').onchange = () => { const v = val('f-seen'); rec.src = v.startsWith('src:') ? v.slice(4) : ''; rec.seen = rec.src ? '' : v; loadRecordings(); };
// People and vehicles taught in People & vehicles: only their alerts.
async function fillWhoFilter() {
  const sel = $('f-who'); if (!sel) return;
  let list = [];
  try { list = await api('api/known'); } catch (_) { return; }
  const people = list.filter(k => k.kind === 'person'), cars = list.filter(k => k.kind !== 'person');
  const opt = (k) => `<option value="${esc(k.id)}" ${rec.who === k.id ? 'selected' : ''}>${k.kind === 'person' ? '🧑' : '🚗'} ${esc(k.name)}${k.plates && k.plates.length ? ' — ' + esc(k.plates.join(', ')) : ''}</option>`;
  sel.innerHTML = `<option value="">Anyone</option><option value="__new" ${rec.who === '__new' ? 'selected' : ''}>🆕 New faces &amp; plates to name</option>`
    + (people.length ? `<optgroup label="People (faces)">${people.map(opt).join('')}</optgroup>` : '')
    + (cars.length ? `<optgroup label="Vehicles (number plates)">${cars.map(opt).join('')}</optgroup>` : '');
  sel.hidden = false;
}
$('f-who').onchange = () => { rec.who = val('f-who'); loadRecordings(); };
$('f-seen-all').onclick = async () => {
  await api('api/alerts/seen-all', {method: 'POST'}).catch(e => toast(e.message, true));
  rec.items.forEach(i => i.seen = true);
  renderRecordings(); refreshStatus();
  toast('All new alerts dismissed.');
};
// New alerts appear by themselves (no need to refresh the page).
// Refreshed as soon as the status shows a new or changed alert (it comes
// every 2 s), and every 8 s anyway (for pictures and details added later).
async function refreshAlertList() {
  if (page !== 'recordings' || rec.mode !== 'list' || rec.loading || rec.who === '__new' || refreshAlertList.busy || rec.describe) return;
  // "Today" moves on at midnight on a page left open.
  if (rec.today && rec.to.getTime() < Date.now()) { rec.from = startOfDay(new Date()); rec.to = endOfDay(new Date()); renderFilters(); }
  // ("Last 24 hours" moves on with the clock.)
  if (rec.last24 && last24From().getTime() !== rec.from.getTime()) { rec.from = last24From(); rec.to = endOfDay(new Date()); renderFilters(); }
  refreshAlertList.busy = true;
  try {
    const before = rec.items.map(i => i.event ? i.event.id + i.event.end + (i.event.notes || []).length + i.seen + (i.thumb || '') : i.name).join();
    const r = await fetchRecordings().catch(() => null);
    if (r && r.map(i => i.event ? i.event.id + i.event.end + (i.event.notes || []).length + i.seen + (i.thumb || '') : i.name).join() !== before) { rec.items = r; renderRecordings(); }
  } finally { refreshAlertList.busy = false; }
}
setInterval(() => { if (!document.hidden) refreshAlertList(); }, 8000);
let alertSig = '';
function alertsChanged() {
  const sig = (status.alerts_unseen || 0) + '|' + status.cameras.map(c => c.detect ? `${c.detect.last_event || ''}${c.detect.event_active ? '*' : ''}` : '').join(',');
  if (sig !== alertSig) { const first = !alertSig; alertSig = sig; if (!first) refreshAlertList(); }
}
$('f-refresh').onclick = () => loadRecordings();
// Full screen for the whole app, from the header (any page, phones too
// where the browser allows it).
(function wireAppFullscreen() {
  const b = $('app-fs'), root = document.documentElement;
  if (!(root.requestFullscreen || root.webkitRequestFullscreen)) { b.hidden = true; return; }
  const paint = () => {
    const on = !!(document.fullscreenElement || document.webkitFullscreenElement);
    b.querySelector('.fs-label').textContent = on ? ' Exit full screen' : ' Full screen';
    b.classList.toggle('on', on);
  };
  b.onclick = () => {
    if (document.fullscreenElement || document.webkitFullscreenElement) (document.exitFullscreen || document.webkitExitFullscreen).call(document);
    else (root.requestFullscreen || root.webkitRequestFullscreen).call(root);
  };
  document.addEventListener('fullscreenchange', paint);
  document.addEventListener('webkitfullscreenchange', paint);
})();

function renderFilters() {
  if (!status) return;
  // Cameras
  const names = rec.cameras.size ? status.cameras.filter(c => rec.cameras.has(c.id)).map(c => c.name) : [];
  $('f-cams-btn').textContent = (names.length === 0 ? 'All cameras' : names.length <= 2 ? names.join(', ') : `${names.length} cameras`) + ' ▾';
  const pop = $('f-cams-pop');
  pop.innerHTML = `<label class="check" style="display:flex"><input type="checkbox" data-all ${rec.cameras.size ? '' : 'checked'}> All cameras</label><hr style="border-color:var(--border)">` +
    status.cameras.map(c => `<label class="check" style="display:flex"><input type="checkbox" value="${esc(c.id)}" ${rec.cameras.has(c.id) ? 'checked' : ''}> ${esc(c.name)}</label>`).join('');
  pop.querySelectorAll('input').forEach(i => i.onchange = () => {
    rec.prevCameras = null; rec.backView = null; tl.hd = null;
    if (i.dataset.all !== undefined) rec.cameras.clear();
    else if (i.checked) rec.cameras.add(i.value); else rec.cameras.delete(i.value);
    renderFilters(); reloadRec();
  });
  // Dates
  const same = startOfDay(rec.from).getTime() === startOfDay(rec.to).getTime();
  const today = startOfDay(new Date()).getTime(), f0 = startOfDay(rec.from).getTime();
  let label = rec.last24 ? 'Last 24 hours' : rec.from.getFullYear() <= 2000 ? 'All time' : same ? (f0 === today ? 'Today' : f0 === today - 86400000 ? 'Yesterday' : fmtDay(rec.from)) : `${fmtDay(rec.from)} – ${fmtDay(rec.to)}`;
  if (rec.todFrom || rec.todTo) label += `, ${rec.todFrom || '00:00'}–${rec.todTo || '23:59'}`;
  $('f-date-btn').textContent = '📅 ' + label;
  // Types
  const types = filterTypes();
  // A kind no camera raises any more can't stay ticked out of sight.
  for (const k of [...rec.types]) if (!types.some(t => t[0] === k)) rec.types.delete(k);
  $('f-types').innerHTML = '<span class="muted" style="padding:3px 4px">Show:</span>' + types.map(([k, v]) =>
    `<label><input type="checkbox" value="${k}" ${rec.types.has(k) ? 'checked' : ''}>${v}</label>`).join('') +
    (rec.types.size ? '<button class="small" id="f-types-clear">All alerts</button>' : '');
  $('f-types').querySelectorAll('input').forEach(i => i.onchange = () => { i.checked ? rec.types.add(i.value) : rec.types.delete(i.value); saveTypes(); renderFilters(); loadRecordings(); });
  const clr = $('f-types-clear'); if (clr) clr.onclick = () => { rec.types.clear(); saveTypes(); renderFilters(); loadRecordings(); };
}
// In the card above the timeline the choices open upwards, or downwards when
// there's more room below (a short window).
function placeFilterPop(p) {
  p.classList.remove('down'); p.style.maxHeight = '';
  if (p.hidden || !p.closest('#rec-timeline')) return;
  const b = p.parentElement.getBoundingClientRect(), up = b.top - 60 - 8, down = innerHeight - b.bottom - 8;
  if (p.offsetHeight > up && down > up) p.classList.add('down');
  // (No room for all of it: it scrolls.)
  p.style.maxHeight = Math.max(160, down > up && p.offsetHeight > up ? down : up) + 'px';
}
$('f-cams-btn').onclick = (e) => { e.stopPropagation(); $('f-cams-pop').hidden = !$('f-cams-pop').hidden; $('f-date-pop').hidden = true; placeFilterPop($('f-cams-pop')); };
$('f-date-btn').onclick = (e) => { e.stopPropagation(); const p = $('f-date-pop'); p.hidden = !p.hidden; $('f-cams-pop').hidden = true; if (!p.hidden) Calendar.open(); placeFilterPop(p); };
function reloadRec() { rec.mode === 'list' ? loadRecordings() : loadTimeline(); }

// ---------- calendar with range + time-of-day ----------
const Calendar = {
  month: null, a: null, b: null,
  open() { this.a = startOfDay(rec.from); this.b = startOfDay(rec.to); this.first = null; this.month = new Date(this.b.getFullYear(), this.b.getMonth(), 1); this.render(); },
  // Show the chosen days right away (close the calendar unless a range is
  // being picked).
  apply(close) {
    const lo = Math.min(this.a, this.b ?? this.a), hi = Math.max(this.a, this.b ?? this.a);
    rec.from = startOfDay(new Date(lo)); rec.to = endOfDay(new Date(hi));
    rec.today = rec.from.getTime() === startOfDay(new Date()).getTime() && rec.to.getTime() === endOfDay(new Date()).getTime();
    rec.last24 = false;
    if ($('cal-tf')) { rec.todFrom = $('cal-tf').value; rec.todTo = $('cal-tt').value; }
    if (close) $('f-date-pop').hidden = true;
    renderFilters(); tl.day = null; reloadRec();
  },
  render() {
    const p = $('f-date-pop'), m = this.month, first = new Date(m), today = startOfDay(new Date()).getTime();
    first.setDate(1 - ((first.getDay() + 6) % 7));
    let cells = '';
    for (let i = 0; i < 42; i++) {
      const d = new Date(first); d.setDate(first.getDate() + i);
      const t = d.getTime(), lo = Math.min(this.a, this.b ?? this.a), hi = Math.max(this.a, this.b ?? this.a);
      const cls = [d.getMonth() !== m.getMonth() ? 'other' : '', t === today ? 'today' : '', (t === lo || t === hi) ? 'edge' : (t > lo && t < hi ? 'inrange' : '')].join(' ');
      cells += `<button type="button" class="${cls}" data-t="${t}" ${t > today ? 'disabled' : ''}>${d.getDate()}</button>`;
    }
    p.innerHTML = `<div class="cal">
      <div class="head"><button type="button" class="small" data-nav="-1">◀</button><b>${MONTHS[m.getMonth()]} ${m.getFullYear()}</b><button type="button" class="small" data-nav="1">▶</button></div>
      <div class="days">${DAYS.map(d => `<span>${d.slice(0, 2)}</span>`).join('')}${cells}</div>
      <div class="hint">${this.first != null ? 'Click another day to show the days in between too.' : 'Click a day to show it; click a second day for a range.'}</div>
      <div class="row" style="margin-top:8px;flex-wrap:wrap"><button type="button" class="small" data-p24>Last 24 hours</button><button type="button" class="small" data-p="0">Today</button><button type="button" class="small" data-p="1">Yesterday</button><button type="button" class="small" data-p="7">Last 7 days</button><button type="button" class="small" data-p="30">Last 30 days</button><button type="button" class="small" data-p="all">All time</button></div>
      <div class="row" style="margin-top:10px"><span class="muted">Only between</span><input type="time" id="cal-tf" value="${rec.todFrom}" style="width:auto"><span class="muted">and</span><input type="time" id="cal-tt" value="${rec.todTo}" style="width:auto"></div>
      <div class="actions" style="margin-top:10px"><button type="button" class="primary" data-apply>Done</button><button type="button" data-clear-time title="Every alert there is, at any time of day">All time</button></div></div>`;
    p.querySelectorAll('[data-nav]').forEach(b => b.onclick = () => { this.month.setMonth(this.month.getMonth() + +b.dataset.nav); this.render(); });
    p.querySelectorAll('[data-t]').forEach(b => b.onclick = (e) => {
      e.stopPropagation();
      const t = +b.dataset.t;
      if (this.first != null && this.first !== t) {
        // Second day: the range between them.
        this.a = this.first; this.b = t; this.first = null;
        this.apply(true); return;
      }
      this.a = this.b = t; this.first = t;
      this.apply(false); this.render();
    });
    p.querySelector('[data-p24]').onclick = () => {
      rec.from = last24From(); rec.to = endOfDay(new Date()); rec.today = false; rec.last24 = true;
      $('f-date-pop').hidden = true; renderFilters(); tl.day = null; reloadRec();
    };
    p.querySelectorAll('[data-p]').forEach(b => b.onclick = () => {
      const t = startOfDay(new Date());
      if (b.dataset.p === 'all') { this.b = t.getTime(); this.a = new Date(2000, 0, 1).getTime(); }
      else {
        const n = +b.dataset.p;
        if (n === 1) { t.setDate(t.getDate() - 1); this.a = this.b = t.getTime(); }
        else { this.b = t.getTime(); const s = new Date(t); s.setDate(s.getDate() - Math.max(0, n - 1)); this.a = s.getTime(); }
      }
      this.first = null; this.apply(true);
    });
    // All time: every alert, from the first day, at any time of day.
    p.querySelector('[data-clear-time]').onclick = () => {
      $('cal-tf').value = ''; $('cal-tt').value = '';
      this.b = startOfDay(new Date()).getTime(); this.a = new Date(2000, 0, 1).getTime(); this.first = null;
      this.apply(true);
    };
    p.querySelectorAll('#cal-tf, #cal-tt').forEach(i => i.onchange = () => this.apply(false));
    p.querySelector('[data-apply]').onclick = () => this.apply(true);
  },
};

// ---------- search by description ----------
// Shown when it's switched on (Settings → Object recognition).
async function wireDescribeSearch() {
  const st = await api('api/search/status').catch(() => null);
  const on = !!(st && st.on);
  $('ds-bar').hidden = !on;
  if (!on) return;
  $('ds-info').textContent = st.downloading ? 'Downloading the search model…' : st.error ? 'Search unavailable: ' + st.error : '';
  $('ds-bar').onsubmit = async (e) => {
    e.preventDefault();
    const q = val('ds-q').trim(); if (!q) return;
    const days = Math.max(1, Math.ceil((Date.now() - rec.from.getTime()) / 864e5));
    $('ds-go').disabled = true; $('ds-info').textContent = 'Searching…';
    try {
      const r = await api(`api/search?q=${enc(q)}&days=${days}`);
      rec.describe = {q, hits: r.hits, waiting: r.waiting, closest: r.closest};
      $('ds-clear').hidden = false; $('ds-info').textContent = '';
      await loadRecordings();
    } catch (err) { $('ds-info').textContent = err.message; }
    finally { $('ds-go').disabled = false; }
  };
  $('ds-clear').onclick = () => { rec.describe = null; $('ds-q').value = ''; $('ds-clear').hidden = true; loadRecordings(); };
}

// ---------- list ----------
// The alert list for the current filters (shares the query with loadRecordings).
async function fetchRecordings() {
  const q = recQuery();
  const r = await fetch('api/recordings?' + q);
  if (!r.ok) throw new Error(r.statusText);
  return r.json();
}
function recQuery() {
  const q = new URLSearchParams({from: rec.from.toISOString(), to: rec.to.toISOString(), limit: rec.from.getFullYear() <= 2000 ? 5000 : 2000});
  if (rec.cameras.size) q.set('cameras', [...rec.cameras].join(','));
  // Alerts only (plain recordings are on the Recordings tab).
  q.set('types', (rec.types.size ? [...rec.types] : allAlertTypes()).join(','));
  if (rec.todFrom) q.set('tod_from', rec.todFrom);
  if (rec.todTo) q.set('tod_to', rec.todTo);
  if (rec.seen) q.set('seen', rec.seen);
  if (rec.src) q.set('source', rec.src);
  if (rec.who && rec.who !== '__new') q.set('who', rec.who);
  return q;
}
async function loadRecordings() {
  $('rec-count').textContent = 'Loading…';
  if (!(Date.now() - (loadRecordings.who || 0) < 60000)) { loadRecordings.who = Date.now(); fillWhoFilter(); }
  if (rec.who === '__new') return loadNewFaces();
  rec.loading = true;
  try {
    const r = await fetch('api/recordings?' + recQuery());
    if (!r.ok) throw new Error((await r.json().catch(() => ({}))).error || r.statusText);
    rec.items = await r.json();
    // Searching by description: only the alerts that match (in time order).
    if (rec.describe) {
      const hit = new Set(rec.describe.hits.map(h => h.id));
      rec.items = rec.items.filter(i => i.event && hit.has(i.event.id));
    }
  } catch (e) { rec.items = []; toast(e.message, true); }
  rec.loading = false;
  renderRecordings();
  if (rec.describe) $('rec-count').textContent = (!rec.items.length ? `No alerts here look like “${rec.describe.q}”. Try other words, or more days.`
      : rec.describe.closest
      ? `Nothing clearly looks like “${rec.describe.q}” — the ${rec.items.length} closest. Try describing what's special (“a man in a red jacket”); for any person or car use the filters above.`
      : `${rec.items.length} alert${rec.items.length === 1 ? '' : 's'} look like “${rec.describe.q}”`) + (rec.describe.waiting ? ` (${rec.describe.waiting} older alert pictures still being looked at)` : '');
  if (openAlertId) {
    const it = rec.items.find(i => i.event && i.event.id === openAlertId);
    openAlertId = null;
    if (it) playItem(it, null); else toast('That alert is no longer in the list', true);
  }
}

function renderRecordings() {
  const box = $('rec-cards'), items = rec.items;
  $('rec-collapse').hidden = false;
  const ev = items.filter(i => i.kind === 'event').length;
  $('rec-count').textContent = (items.length ? `${ev} alert${ev === 1 ? '' : 's'}` : '')
    + (items.length ? ' · recordings are on the Timeline tab' : '');
  if (!items.length) { box.innerHTML = `<div class="empty" style="grid-column:1/-1">No alerts for these filters. Continuous recordings are on the Timeline tab.</div>`; return; }
  box.innerHTML = '';
  // Groups (by day, part of the day or hour), each folded away with − and
  // opened again with +.
  const by = recGroup, counts = new Map(), keys = items.map(it => groupOf(it.start, by));
  keys.forEach(k => counts.set(k.key, (counts.get(k.key) || 0) + 1));
  let cur = null;
  items.forEach((it, idx) => {
    const g = keys[idx];
    if (g.key !== cur) {
      cur = g.key;
      const shut = recFolded.has(g.key), n = counts.get(g.key);
      const head = document.createElement('button');
      head.type = 'button'; head.className = 'dayhead fold' + (shut ? ' shut' : ''); head.dataset.g = g.key;
      head.innerHTML = `<span class="pm">${shut ? '+' : '−'}</span>${esc(g.label)} <span class="muted">· ${n} alert${n === 1 ? '' : 's'}</span>`;
      head.onclick = () => { recFolded.has(g.key) ? recFolded.delete(g.key) : recFolded.add(g.key); saveFolded(); renderRecordings(); };
      box.appendChild(head);
    }
    if (recFolded.has(g.key)) return;
    const card = document.createElement('div');
    // Plain motion is never "new": it's there to look up, not to review.
    const isNew = it.kind === 'event' && !it.seen && it.event.labels.length > 0;
    card.className = 'rc' + (isNew ? ' new' : '');
    card.dataset.eid = it.event ? it.event.id : '';
    const dur = (new Date(it.end) - new Date(it.start)) / 1000;
    const tags = it.kind === 'event' ? labelTags(it.event.labels, it.event.motion) : '<span class="tag">recording</span>';
    // Top left: a symbol for each thing found (how sure, in the tip).
    const icons = it.kind === 'event' ? (it.event.labels.length ? [...new Map(it.event.labels.map(l => [l.label, l])).values()].map(l => `<span class="sym ${LABEL_GROUP[l.label] || ''} ${hdClass(l)}" title="${esc(l.label)} ${Math.round(l.score * 100)}% — ${hdTip(l)}">${labelIcon(l.label)}</span>`).join('') : `<span class="sym motion" title="Motion">${labelIcon('motion')}</span>`) : '<span class="tag">recording</span>';
    card.innerHTML = `<div class="thumb">${it.thumb ? `<div class="zw"><img loading="lazy" src="${esc(it.thumb)}" alt="" data-err="drop">${boxesHtml(it.event, false)}</div>` : ''}
        <div class="tags">${icons}</div>${isNew ? '<span class="newb">NEW</span>' : ''}${whoTag(it.event)}
        <div class="tools">${it.download ? `<a class="btn small" href="${esc(it.download)}" title="Download" data-stop>⇩</a>` : ''}<button type="button" class="small admin-only" data-a="del" title="Delete this alert and its clip">✕</button></div>
        <div class="play">${it.play ? '▶' : it.pending ? '⏳' : ''}</div>
        <div class="cap"><span class="l">${hdAi(it.event)}<b>${esc(it.camera_name)}</b><span class="ago" data-t="${esc(it.start)}">${cardAgo(it.start)}</span></span><span class="t">${fmtDay(it.start)}<br>${fmtTime(it.start)} · ${fmtDur(dur)}</span><button type="button" class="rc-dl" title="${it.download ? 'Download the video' : 'Download the video of this alert from the recordings'}">⇩</button></div></div>`;
    // What the alert shows, in words (the same words the description search reads), and, in a search,
    // which of them fit what was asked.
    {
      // (The description itself shows when the alert is opened.)
      const hit = rec.describe && it.event && rec.describe.hits.find(h => h.id === it.event.id);
      if (hit && hit.why && hit.why.length) card.insertAdjacentHTML('beforeend', `<div class="rc-desc" title="Why this alert fits the search"><span class="rc-why">${hit.why.map(w => `<i>${esc(w)}</i>`).join('')}</span></div>`);
    }
    card.title = `${it.camera_name} — ${fmtDate(it.start)}${it.size ? ' — ' + fmtBytes(it.size) : ''}${it.event && it.event.notes && it.event.notes.length ? '\n' + it.event.notes.join('\n') : ''}`;
    card.onclick = () => playItem(it, card);
    card.querySelectorAll('[data-stop]').forEach(x => x.onclick = (e) => e.stopPropagation());
    // Bottom right: the video in one click (the alert's own clip, or the
    // recordings of its time, a few seconds either side).
    card.querySelector('.rc-dl').onclick = (e) => {
      e.stopPropagation();
      if (it.download) { const l = document.createElement('a'); l.href = it.download; l.download = ''; document.body.appendChild(l); l.click(); l.remove(); }
      else exportVideo(it.camera, new Date(it.start).getTime() - 5000, Math.max(new Date(it.end).getTime(), new Date(it.start).getTime() + 10000) + 5000);
    };
    card.querySelector('[data-a=del]').onclick = async (e) => {
      e.stopPropagation();
      const what = it.kind === 'event' ? 'this alert' + (it.event.clip ? ' and its clip' : '') : 'this recording';
      if (!confirm(`Delete ${what} from ${fmtDate(it.start)}?`)) return;
      try {
        if (it.kind === 'event') await api(`api/cameras/${enc(it.camera)}/events/${enc(it.event.id)}`, {method: 'DELETE'});
        else await api(`api/cameras/${enc(it.camera)}/recordings/${enc(it.name)}`, {method: 'DELETE'});
        card.remove();
      } catch (err) { toast(err.message, true); }
    };
    box.appendChild(card);
  });
  $('rec-collapse').textContent = keys.some(k => !recFolded.has(k.key)) ? '− All' : '+ All';
  heatEmptyHint();
}
// Opened from the heat map and nothing here: the heat map counts everything the AI saw or that moved,
// and an alert is only made for some of it (a size, a time, a kind that is watched for), so say so.
function heatEmptyHint() {
  const old = document.getElementById('heat-hint'); if (old) old.remove();
  if (!rec.fromHeat || rec.items.length || rec.describe) return;
  const h = rec.fromHeat;
  const d = document.createElement('div'); d.id = 'heat-hint'; d.className = 'card heat-hint';
  d.innerHTML = `<b>No alerts here.</b> <span class="muted">The heat map counts everything the AI saw or that moved${h.hour != null ? ` around ${String(h.hour).padStart(2, '0')}:00` : ''}, and an alert is only made for some of it (big enough, long enough, a kind that is watched for, outside the ignored areas).</span>
    <div class="row" style="margin-top:8px"><button type="button" class="small primary" data-w="kinds">Show every kind</button>${h.hour != null ? '<button type="button" class="small" data-w="day">Show the whole day</button>' : ''}<button type="button" class="small" data-w="all">Both</button></div>`;
  $('rec-cards').before(d);
  d.querySelectorAll('[data-w]').forEach(b => b.onclick = () => {
    const w = b.dataset.w;
    if (w === 'kinds' || w === 'all') rec.types = new Set();
    if (w === 'day' || w === 'all') { rec.todFrom = ''; rec.todTo = ''; }
    rec.fromHeat = null; renderFilters(); loadRecordings();
  });
}
// The people recognized in an alert, named on its picture.
// Known vehicles come from their plates ("Plate ABC123 — Dad's car").
function whoTag(e) {
  const names = [...new Set(((e && e.faces) || []).map(f => f.name).filter(Boolean))];
  const cars = [...new Set(((e && e.notes) || []).map(n => (/^Plate \S+ — (.+)$/.exec(n) || [])[1]).filter(Boolean))];
  const all = [...names.map(n => '🧑 ' + n), ...cars.map(n => '🚗 ' + n)];
  return all.length ? `<div class="who-tag" title="Recognized: ${esc([...names, ...cars].join(', '))}">${all.map(esc).join(' · ')}</div>` : '';
}
// After someone is named or corrected in an opened alert: its card in the
// list shows it at once (no reload).
function refreshCardWho(e) {
  if (!e) return;
  document.querySelectorAll(`#rec-cards .rc[data-eid="${CSS.escape(e.id)}"] .thumb`).forEach(th => {
    const old = th.querySelector('.who-tag'); if (old) old.remove();
    const html = whoTag(e); if (!html) return;
    const after = th.querySelector('.newb') || th.querySelector('.tags');
    after.insertAdjacentHTML('afterend', html);
  });
}
// "New faces & plates to name": the faces and number plates of the chosen
// days that aren't anyone known yet (the same person in several alerts
// shown once). Choose who it is: GAZE names all those alerts and learns it.
async function loadNewFaces() {
  const box = $('rec-cards');
  let inbox = {faces: [], plates: []}, list = [];
  try {
    [inbox, list] = await Promise.all([
      api(`api/known-inbox?from=${enc(rec.from.toISOString())}&to=${enc(rec.to.toISOString())}`),
      api('api/known').catch(() => [])]);
  } catch (e) { toast(e.message, true); }
  rec.items = [];
  const people = list.filter(k => k.kind === 'person'), cars = list.filter(k => k.kind !== 'person');
  const n = inbox.faces.length + inbox.plates.length;
  $('rec-count').textContent = n ? `${inbox.faces.length} new face${inbox.faces.length === 1 ? '' : 's'} · ${inbox.plates.length} new plate${inbox.plates.length === 1 ? '' : 's'}` : '';
  $('rec-collapse').hidden = true;
  if (!n) { box.innerHTML = `<div class="empty" style="grid-column:1/-1">No new faces or number plates for these days. (Turn on faces and plates in Settings → People &amp; vehicles.)</div>`; return; }
  const pick = (face, i) => `<select class="nf-who op-only" data-face="${face ? 1 : 0}" data-i="${i}"><option value="">${face ? 'Who is this?' : 'Whose vehicle?'}</option>${(face ? people : cars).map(k => `<option value="${esc(k.id)}">${esc(k.name)}</option>`).join('')}<option value="+">${face ? 'New person…' : 'New vehicle…'}</option></select>`;
  box.innerHTML = `<div class="nf-grid" style="grid-column:1/-1">`
    + inbox.faces.map((g, i) => `<div class="ib"><img src="${esc(g.picture)}" alt=""><div class="muted small">${g.count} alert${g.count === 1 ? '' : 's'} · ${fmtAgo(g.last)}</div>${pick(true, i)}<button type="button" class="small nf-hide op-only" data-face="1" data-i="${i}">Hide</button></div>`).join('')
    + inbox.plates.map((g, i) => `<div class="ib">${g.picture ? `<img src="${esc(g.picture)}" alt="" class="wide">` : ''}<span class="plate">${esc(g.plate)}</span><div class="muted small">${g.count} alert${g.count === 1 ? '' : 's'} · ${fmtAgo(g.last)}</div>${pick(false, i)}<button type="button" class="small nf-hide op-only" data-face="0" data-i="${i}">Hide</button></div>`).join('')
    + `</div>`;
  box.querySelectorAll('.nf-who').forEach(sel => sel.onchange = async () => {
    let id = sel.value; if (!id) return;
    const face = sel.dataset.face === '1', g = (face ? inbox.faces : inbox.plates)[+sel.dataset.i];
    if (id === '+') {
      const name = (prompt(face ? 'Name of this person:' : 'Name of the vehicle (e.g. Dad’s car):') || '').trim();
      if (!name) { sel.value = ''; return; }
      try { id = (await api('api/known', {method: 'POST', json: {kind: face ? 'person' : 'vehicle', name, plates: []}})).id; } catch (e) { toast(e.message, true); sel.value = ''; return; }
      loadRecordings.who = 0;
    }
    try {
      const r = await api('api/known-inbox/assign', {method: 'POST', json: face ? {known: id, members: g.members} : {known: id, plate: g.plate}});
      toast(r.message); loadRecordings();
    } catch (e) { toast(e.message, true); sel.value = ''; }
  });
  box.querySelectorAll('.nf-hide').forEach(b => b.onclick = async () => {
    const face = b.dataset.face === '1', g = (face ? inbox.faces : inbox.plates)[+b.dataset.i];
    try { await api('api/known-inbox/dismiss', {method: 'POST', json: face ? {members: g.members} : {plate: g.plate}}); loadRecordings(); } catch (e) { toast(e.message, true); }
  });
}

// Alert groups: the day, the part of the day, or the hour.
let recGroup = store.get('rec-group', 'day');
const recFolded = new Set(store.get('rec-folded', []));
function saveFolded() { store.set('rec-folded', [...recFolded].slice(-300)); }
const DAY_PARTS = [[0, 6, 'Night'], [6, 12, 'Morning'], [12, 18, 'Afternoon'], [18, 24, 'Evening']];
function groupOf(t, by) {
  const d = new Date(t), day = fmtDay(t), ymd = `${d.getFullYear()}-${d.getMonth() + 1}-${d.getDate()}`, h = d.getHours();
  const hh = (x) => String(x % 24).padStart(2, '0') + ':00';
  if (by === 'hour') return {key: `h:${ymd}:${h}`, label: `${day} · ${hh(h)}–${hh(h + 1)}`};
  if (by === 'part') { const [a, b, name] = DAY_PARTS.find(([a, b]) => h >= a && h < b); return {key: `p:${ymd}:${a}`, label: `${day} · ${name} (${hh(a)}–${hh(b)})`}; }
  return {key: `d:${ymd}`, label: day};
}
$('rec-group').value = recGroup;
$('rec-group').onchange = (e) => { recGroup = e.target.value; store.set('rec-group', recGroup); renderRecordings(); };
// Alerts side by side: Auto (as many as fit, 40 % bigger than before) or
// 2–10 columns — fewer columns, bigger pictures (remembered).
function applyRecCols() {
  const n = +store.get('rec-cols', 0) || 0, box = $('rec-cards');
  box.style.setProperty('--rec-cols', n ? String(n) : 'auto-fill');
  box.style.setProperty('--rec-min', n ? '0px' : '308px');
  $('rec-cols').value = n ? String(n) : '';
}
// What the badges and symbols on the alert cards mean. Objects: only the
// kinds these cameras look for. HD AI: only when the HD check is on.
function renderRecKey() {
  const cams = (status && status.cameras) || [];
  const objs = [...new Set(cams.flatMap(c => c.enabled && c.ai ? c.watch || [] : []))];
  const hd = true;
  const row = (k, d) => `<div><span class="k">${k}</span><span class="d">${d}</span></div>`;
  const ex = objs[0] || 'person';
  $('rec-key').innerHTML = [
    row('<span class="tag newtag">NEW</span><span class="newk"></span>', '<b>New</b> (top right) — an alert you haven\u2019t opened yet. It has a blue outline until you play it.'),
    row(`<span class="sym">${labelIcon(ex)}</span>`, '<b>What the AI found</b> (top left). Hover over it for the name and how sure the AI is.'),
    objs.length ? row(`<span class="sym">${objs.map(labelIcon).join(' ')}</span>`, `<b>Objects</b> these cameras look for: ${objs.map(esc).join(', ')}.`) : '',
    row(`<span class="tag motion">${labelIcon('motion')}</span>`, '<b>Motion only</b> — something moved, but no object was recognised.'),
    row('<span class="box"></span>', '<b>Green box</b> — where the object was in the picture.'),
    hd ? row('<span class="hdai">HD AI ✓</span>', '<b>Confirmed in HD</b> — the find from the smaller stream was checked again in a full-quality picture and is real.') : '',
    hd ? row('<span class="hdai no">HD AI ?</span>', '<b>Not confirmed in HD</b> — the full-quality picture didn\u2019t show it clearly. Often a shadow, reflection or something far away: worth a quick look.') : '',
    hd ? row(`<span class="tag unconfirmed">${labelIcon(ex)}</span>`, '<b>Faded, dashed symbol</b> — that object wasn\u2019t confirmed in HD.') : '',
    hd ? row('<span class="muted small">no badge</span>', '<b>Not checked in HD</b> — found in the full-quality stream already, motion only, or the HD check was off.') : '',
    row('<span class="sym">▶</span>', '<b>Play</b> — the alert\u2019s video is ready.'),
    row('<span class="sym">⏳</span>', '<b>Still recording</b> — the clip is ready a few seconds after the activity stops.'),
    row('<span class="sym">⇩ ✕</span>', '<b>Download</b> the clip, or <b>delete</b> the alert (when you hover over a card).'),
    row('<span class="muted small">5 min ago</span>', '<b>How long ago</b> (bottom left, under the camera name).'),
    row('<span class="muted small">07:01:43 · 6s</span>', '<b>Date and time</b> it started and how long the activity lasted (bottom right).'),
  ].join('');
}
$('rec-key-btn').onclick = () => { const k = $('rec-key'); k.hidden = !k.hidden; store.set('rec-key', !k.hidden); if (!k.hidden) renderRecKey(); };
if (store.get('rec-key', false)) { $('rec-key').hidden = false; setTimeout(renderRecKey, 1500); }
$('rec-cols').onchange = (e) => { store.set('rec-cols', +e.target.value || 0); applyRecCols(); };
applyRecCols();
$('rec-collapse').onclick = () => {
  const keys = [...new Set(rec.items.map(it => groupOf(it.start, recGroup).key))];
  if (keys.some(k => !recFolded.has(k))) keys.forEach(k => recFolded.add(k)); else keys.forEach(k => recFolded.delete(k));
  saveFolded(); renderRecordings();
};

// Known people, for "Who is this?".
let knownPeople = [];
async function loadKnownPeople() { knownPeople = (await api('api/known').catch(() => [])).filter(k => k.kind === 'person'); }
// Alerts open in a pop-up; the list stays where it is.
let alertIdx = -1;
async function playItem(it, card) {
  if (!it.play) return noVideo(it);
  if (it.event && it.event.faces && it.event.faces.length) await loadKnownPeople();
  alertIdx = rec.items.indexOf(it);
  document.querySelectorAll('.rc.active').forEach(c => c.classList.remove('active'));
  if (card) card.classList.add('active');
  const dlg = $('alert-dialog');
  if (!dlg.open) dlg.showModal();
  if (!recPlayer) recPlayer = new Player($('rp-video'), $('rp-controls'), $('rp-msg'));
  recPlayer.setHidden(false);
  recPlayer.load({...it.play, camera: it.camera, marks: alertMarks(it.event)});
  // In an alert: the whole alert, or (once Clip start and Clip end are
  // set) just the clip marked, side by side.
  if (recPlayer.dl) { recPlayer.dl.textContent = '⇩ Full alert'; recPlayer.dl.title = 'Download the whole alert'; }
  whenHd(it, () => dlg.open && rec.items[alertIdx] === it, recPlayer, () => {
    const v = [...$('rp-info').querySelectorAll('dt')].find(d => d.textContent === 'Video');
    if (v && v.nextElementSibling) v.nextElementSibling.textContent = 'Full-quality clip';
  });
  const dur = (new Date(it.end) - new Date(it.start)) / 1000;
  const e = it.event;
  $('ad-title').textContent = `${it.camera_name} — ${fmtDate(it.start)}`;
  $('ad-sharebox').hidden = true;
  $('ad-share').hidden = !it.thumb;
  $('ad-prev').disabled = alertIdx <= 0; $('ad-next').disabled = alertIdx < 0 || alertIdx >= rec.items.length - 1;
  $('rp-info').innerHTML = `
    ${e && e.suspicious ? `<div class="sus">⚠ ${esc(e.suspicious)}</div>` : ''}
    ${e && alertSeen(e) ? `<div class="what"><div class="muted small">Seen</div>${esc(alertSeen(e))}</div>` : ''}
    ${e && e.notes && e.notes.length ? `<details class="what"><summary class="muted small">What happened</summary>${e.notes.map(n => esc(n)).join('<br>')}</details>` : ''}
    ${e && it.thumb ? `<div class="review"><img src="${esc(it.thumb)}" alt="">${boxesHtml(e, true)}</div>
      ${e.boxes && e.boxes.length ? `<label class="check" style="margin:-2px 0 8px"><input type="checkbox" class="bx-toggle" ${showBoxes ? 'checked' : ''}> Show detection boxes</label>` : ''}` : ''}
    ${e && e.faces && e.faces.length ? `<div class="faces"><div class="muted small">Faces</div>${e.faces.map((f, i) => `<div class="face"><img src="media/${enc(it.camera)}/events/${enc(f.file)}" alt="">
      ${f.name ? `<b>${esc(f.name)}</b>${f.confirmed ? '<span class="muted small" title="Added to this person’s faces">✓ confirmed</span>' : `<button type="button" class="op-only face-ok" data-face="${i}" title="Right person: add this face to ${esc(f.name)}’s faces, so GAZE knows them better">✓ Right</button>`}<button type="button" class="op-only face-fix" data-face="${i}" title="Wrong person? Choose who it really is, or make a new person">✎ Wrong?</button>` : ''}
      <select class="who op-only" data-face="${i}" ${f.name ? 'hidden' : ''}><option value="">${f.name ? `Not ${esc(f.name)}? Who is it?` : 'Who is this?'}</option>${knownPeople.filter(k => k.name !== f.name).map(k => `<option value="${esc(k.id)}">${esc(k.name)}</option>`).join('')}<option value="+">New person…</option>${f.name ? '<option value="none">Not anyone I know</option>' : ''}<option value="discard">? Unknown — discard this face</option></select></div>`).join('')}</div>` : ''}
    ${e && e.items && e.items.length ? `<div class="items">${e.items.map(x => `<div class="item"><div class="muted small">${esc(x.zone)}: before → after</div><div class="row"><img src="media/${enc(it.camera)}/events/${enc(x.before)}" alt=""><span>→</span><img src="media/${enc(it.camera)}/events/${enc(x.after)}" alt=""></div></div>`).join('')}</div>` : ''}
    ${e && e.plates && e.plates.length ? `<div class="plates">${e.plates.map(p => `<span class="plate">${esc(p)}</span>`).join('')}</div>` : ''}
    <dl><dt>Camera</dt><dd>${esc(it.camera_name)}</dd><dt>Time</dt><dd>${fmtDate(it.start)}</dd><dt>Length</dt><dd>${fmtDur(dur)}</dd>
    ${e ? `<dt>Detected</dt><dd>${labelTags(e.labels, e.motion) || '–'}</dd><dt>Video</dt><dd>${e.clip ? 'Full-quality clip' : it.pending ? 'Standard quality until its full-quality clip is saved' : 'From continuous recording'}</dd>` : ''}
    ${it.size ? `<dt>Size</dt><dd>${fmtBytes(it.size)}</dd>` : ''}</dl>
    <div class="actions"><a class="btn small" href="#recordings/${enc(it.camera)}/timeline" data-jump="${esc(it.start)}">Open in timeline</a>
      ${e && e.identified && (e.labels || []).some(l => l.label === 'person') && !(e.faces || []).some(f => f.name) && settings.ai && settings.ai.faces ? `<button type="button" class="small op-only ad-look" title="Look through the full-quality video again for a face (and number plates)">🧑 Look for faces again</button>` : ''}</div>`;
  $('rp-info').querySelectorAll('[data-jump]').forEach(a => a.onclick = () => { tl.jump = a.dataset.jump; });
  // A person but no face (or nobody known): look through the video again,
  // then show what was found if the alert is still open.
  const look = $('rp-info').querySelector('.ad-look');
  if (look) look.onclick = async () => {
    look.disabled = true; look.textContent = 'Looking…';
    try { const r = await api(`api/cameras/${enc(it.camera)}/events/${enc(e.id)}/look-again`, {method: 'POST'}); toast(r.message); }
    catch (err) { toast(err.message, true); look.disabled = false; look.textContent = '🧑 Look for faces again'; return; }
    const t0 = Date.now(), at = new Date(e.start).getTime();
    const poll = async () => {
      if (Date.now() - t0 > 300000) return;
      try {
        const items = await api(`api/recordings?cameras=${enc(it.camera)}&from=${enc(new Date(at - 1000).toISOString())}&to=${enc(new Date(at + 1000).toISOString())}&limit=20`);
        const n = items.find(x => x.event && x.event.id === e.id);
        if (n && n.event.identified) {
          Object.assign(e, n.event); refreshCardWho(e);
          toast(e.faces && e.faces.length ? `Found ${e.faces.length} face${e.faces.length === 1 ? '' : 's'}` : 'No face found in the video');
          if ($('alert-dialog').open && rec.items[alertIdx] === it) playItem(it, card);
          return;
        }
      } catch (_) {}
      setTimeout(poll, 5000);
    };
    setTimeout(poll, 5000);
  };
  const t = $('rp-info').querySelector('.bx-toggle');
  if (t) t.onchange = () => { showBoxes = t.checked; store.set('show-boxes', showBoxes); document.body.classList.toggle('no-boxes', !showBoxes); };
  // "Who is this?": name a face; GAZE learns it.
  // A face named wrongly: show the choice of who it really is.
  $('rp-info').querySelectorAll('.face-fix').forEach(b => b.onclick = () => {
    const sel = $('rp-info').querySelector(`.who[data-face="${b.dataset.face}"]`);
    sel.hidden = false; b.hidden = true; sel.focus();
  });
  // The right person: confirm it (the face joins their profile).
  $('rp-info').querySelectorAll('.face-ok').forEach(b => b.onclick = async () => {
    const f = e.faces[+b.dataset.face], k = knownPeople.find(x => x.name === f.name);
    if (!k) { toast(`${f.name} isn't in People & vehicles any more`, true); return; }
    try {
      const r = await api(`api/known/${enc(k.id)}/learn`, {method: 'POST', json: {camera: it.camera, event: e.id, face: +b.dataset.face}});
      toast(r.message); f.confirmed = true; if (r.notes) e.notes = r.notes; refreshCardWho(e); playItem(it, card);
    } catch (err) { toast(err.message, true); }
  });
  $('rp-info').querySelectorAll('.who').forEach(sel => sel.onchange = async () => {
    let id = sel.value; if (!id) return;
    if (id === '+') {
      const name = (prompt('Name of this person:') || '').trim(); if (!name) { sel.value = ''; return; }
      try { id = (await api('api/known', {method: 'POST', json: {kind: 'person', name}})).id; } catch (err) { toast(err.message, true); return; }
    }
    try {
      const r = await api(`api/known/${enc(id)}/learn`, {method: 'POST', json: {camera: it.camera, event: e.id, face: +sel.dataset.face}});
      toast(r.message); await loadKnownPeople();
      e.faces[+sel.dataset.face].name = (id === 'none' || id === 'discard') ? null : (knownPeople.find(k => k.id === id) || {}).name;
      e.faces[+sel.dataset.face].confirmed = true;
      // Keep the alert's notes in step (what the server now has).
      if (r.notes) e.notes = r.notes;
      refreshCardWho(e);
      playItem(it, card);
    } catch (err) { toast(err.message, true); }
  });
  // Viewed.
  if (e && !it.seen) {
    it.seen = true;
    if (card) { card.classList.remove('new'); const n = card.querySelector('.newb'); if (n) n.remove(); }
    api('api/alerts/seen', {method: 'POST', json: {ids: [e.id]}}).then(refreshStatus).catch(() => {});
  }
}
// Export a case (or every case) as a ZIP, optionally locked with a password. It is made in the background
// (System → Tasks), downloads by itself when ready, and stays in System → Downloads to download again.
function exportCaseDialog(action, name) {
  const dlg = document.createElement('dialog'); dlg.className = 'wn-dlg';
  dlg.innerHTML = `<form>
    <div class="head"><h2>Export “${esc(name)}”</h2><span class="spacer"></span><button type="button" class="small" data-x>✕</button></div>
    <div class="body"><p class="muted small" style="margin-top:0">One ZIP: every video and picture, the notes, a list of checksums, and <b>index.html</b>: a page anyone can open to watch the footage, take pictures, write notes and save clips, with nothing to install.</p>
      <label class="ck"><input type="checkbox" id="ex-play" checked> Make the videos play in any web browser <span class="muted small">(many cameras record H.265, which Chrome and Firefox can't play; a copy is made for the review page and the original stays beside it. Takes longer.)</span></label>
      <label class="ck"><input type="checkbox" id="ex-lock"> Lock the ZIP with a password</label>
      <div id="ex-pw" hidden><input type="password" id="ex-pass" autocomplete="new-password" placeholder="Password" style="width:100%;margin-top:8px">
        <p class="muted small">Everything in the ZIP is encrypted (AES-256): the videos, the pictures and the review page. Whoever receives it needs the password and a program that opens AES ZIP files, such as <b>7-Zip</b>, WinRAR or Keka (Windows' own “Extract all” can't). Send the password another way, not with the file. GAZE does not keep it: <b>if it is lost, the ZIP cannot be opened.</b> Once someone extracts the files, they are ordinary files again.</p></div>
      <p class="hint">The ZIP is made in the background: you can close this window and carry on. It downloads by itself when it's ready, and stays in <b>System → Downloads</b> to download again.</p>
      <div class="actions"><button type="button" data-x>Cancel</button><button type="submit" class="primary">⇩ Make the ZIP</button></div></div></form>`;
  document.body.appendChild(dlg); dlg.showModal();
  const close = () => { dlg.close(); dlg.remove(); };
  dlg.querySelectorAll('[data-x]').forEach(b => b.onclick = close);
  const lock = dlg.querySelector('#ex-lock'), pw = dlg.querySelector('#ex-pass');
  lock.onchange = () => { dlg.querySelector('#ex-pw').hidden = !lock.checked; if (lock.checked) pw.focus(); };
  dlg.querySelector('form').onsubmit = async (e) => {
    e.preventDefault();
    if (lock.checked && pw.value.length < 6) { toast('Use a password of at least 6 characters', true); return; }
    const go = dlg.querySelector('button[type=submit]'); go.disabled = true;
    try {
      const r = await api(action, {method: 'POST', json: {password: lock.checked ? pw.value : '', playable: dlg.querySelector('#ex-play').checked}});
      close(); toast('Making the ZIP in the background: it downloads when ready (System → Downloads)');
      watchDownload(r.id);
    } catch (err) { go.disabled = false; toast(err.message, true); }
  };
}
// Something this page asked for is being made (a ZIP, a video): download it when it's ready, wherever you are
// in GAZE. It also stays in System → Downloads.
const dlWatching = new Set();
function watchDownload(id) {
  if (dlWatching.has(id)) return; dlWatching.add(id);
  const poll = async () => {
    let l; try { l = (await api('api/downloads')).downloads; } catch (_) { setTimeout(poll, 5000); return; }
    const d = l.find(x => x.id === id);
    if (!d) { dlWatching.delete(id); return; }
    if (d.state === 'making') { setTimeout(poll, 2000); return; }
    dlWatching.delete(id);
    if (d.state === 'failed') { toast(`Not made: ${d.title}: ${d.error}`, true); return; }
    location.href = `api/downloads/${enc(id)}`;
    toast(`Ready: ${d.title} — downloading (also in System → Downloads)`);
  };
  setTimeout(poll, 1500);
}
// ---------- System → Downloads ----------
async function loadDownloads() {
  const box = $('sys-downloads'); if (!box) return;
  let r; try { r = await api('api/downloads'); } catch (_) { return; }
  $('dl-keep').textContent = `Kept for ${r.keep_days} day${r.keep_days === 1 ? '' : 's'}${r.max_gb ? `, ${r.max_gb} GB at most` : ''}`;
  // Still being made: shown under Tasks only, and here once it's ready.
  r.downloads = r.downloads.filter(d => d.state !== 'making');
  if (!r.downloads.length) { box.innerHTML = '<div class="hint">Nothing yet. Videos you download from Recordings and Alerts, and Evidence Locker ZIPs, are kept here to download again.</div>'; return; }
  box.innerHTML = r.downloads.map(d => {
    const pct = d.total ? Math.min(100, 100 * d.done / d.total) : 0;
    const left = Math.max(0, r.keep_days * 86400000 - (Date.now() - new Date(d.made)));
    const sub = d.state === 'making' ? `<span class="spin-dot"></span> ${esc(d.step || 'Being made…')}`
      : d.state === 'failed' ? `<span class="errc">Not made: ${esc(d.error)}</span>`
      : `${fmtBytes(d.size)} · kept ${left > 86400000 ? 'for ' + Math.ceil(left / 86400000) + ' more days' : 'until ' + fmtTime(new Date(new Date(d.made).getTime() + r.keep_days * 86400000))}`;
    return `<div class="dl-row ${d.state}" data-id="${esc(d.id)}"><span class="ji">${d.kind === 'evidence' ? '🗂️' : '🎬'}</span>
      <div class="dl-main"><b>${esc(d.title)}</b><div class="muted small">${esc(fmtDate(new Date(d.made)))}${d.by && me && me.role === 'admin' && d.by !== me.username ? ` · by ${esc(d.by)}` : ''} · ${sub}</div>
        ${d.state === 'making' ? `<div class="bar"><div style="width:${pct.toFixed(1)}%"></div></div>` : ''}</div>
      ${d.state === 'ready' ? `<a class="btn small primary" href="api/downloads/${enc(d.id)}" title="${esc(d.name)}">⇩ Download</a>` : ''}
      ${d.state !== 'making' ? `<button type="button" class="small dl-del" title="Delete it now">🗑</button>` : ''}</div>`;
  }).join('');
  box.querySelectorAll('.dl-del').forEach(b => b.onclick = async () => {
    const id = b.closest('.dl-row').dataset.id;
    try { await api(`api/downloads/${enc(id)}`, {method: 'DELETE'}); } catch (e) { toast(e.message, true); }
    loadDownloads();
  });
}
async function openSafeEditor() {
  let r; try { r = await api('api/safe-mode/config'); } catch (e) { toast(e.message, true); return; }
  const dlg = document.createElement('dialog'); dlg.className = 'wn-dlg safe-ed';
  dlg.innerHTML = `<div class="head"><h2>Fix the settings file</h2><span class="spacer"></span><button type="button" class="small" data-x>✕</button></div>
    <div class="body"><p class="errc" style="margin-top:0">${esc(r.problem || '')}</p>
      <p class="muted small">${esc(r.path)} — correct the line the problem points to. GAZE checks the file before saving it, keeps the broken one as nvr.toml.broken, and restarts.</p>
      <textarea id="sm-text" spellcheck="false">${esc(r.text)}</textarea>
      <div class="actions"><button type="button" data-x>Cancel</button><button type="button" class="primary" id="sm-save">Check and save</button></div></div>`;
  document.body.appendChild(dlg); dlg.showModal();
  dlg.querySelectorAll('[data-x]').forEach(b => b.onclick = () => { dlg.close(); dlg.remove(); });
  $('sm-save').onclick = async () => {
    try { const x = await api('api/safe-mode/config', {method: 'POST', json: {text: val('sm-text')}}); toast(x.message); dlg.close(); dlg.remove(); setTimeout(() => location.reload(), 6000); }
    catch (e) { toast(e.message, true); }
  };
}

// ---------- a time-lapse video of a camera's day ----------
$('f-tlx').onclick = () => {
  const cams = status.cameras.filter(c => !rec.cameras.size || rec.cameras.has(c.id));
  const day = startOfDay(tl.day ? new Date(tl.day) : new Date());
  const p2 = (n) => String(n).padStart(2, '0'), local = (d) => `${d.getFullYear()}-${p2(d.getMonth() + 1)}-${p2(d.getDate())}T${p2(d.getHours())}:${p2(d.getMinutes())}`;
  const dlg = document.createElement('dialog'); dlg.className = 'wn-dlg';
  dlg.innerHTML = `<div class="head"><h2>🎞 Time-lapse video</h2><span class="spacer"></span><button type="button" class="small" data-x>✕</button></div>
    <div class="body form">
      <label for="tx-cam">Camera</label><div><select id="tx-cam">${cams.map(c => `<option value="${esc(c.id)}">${esc(c.name)}</option>`).join('')}</select></div>
      <label>Quick</label><div class="row tx-quick">${[24, 12, 6, 3, 1].map(h => `<button type="button" class="small" data-h="${h}">Last ${h} hour${h === 1 ? '' : 's'}</button>`).join('')}</div>
      <label for="tx-from">From</label><div><input type="datetime-local" id="tx-from" value="${local(day)}"></div>
      <label for="tx-to">To</label><div><input type="datetime-local" id="tx-to" value="${local(new Date(Math.min(Date.now(), day.getTime() + 86400000)))}"></div>
      <label for="tx-fps">Speed${tip('How many time-lapse pictures are shown each second. With one picture every 10 seconds (the standard), 30 per second turns a whole day into about 5 minutes; 60 into about 2½.')}</label><div><select id="tx-fps"><option value="10">Slow (10 pictures a second)</option><option value="30" selected>Normal (30 a second)</option><option value="60">Fast (60 a second)</option></select><div class="hint" id="tx-len"></div></div>
      <span></span><div class="actions" style="margin:0"><button type="button" data-x>Cancel</button><a class="btn primary" id="tx-go">⇩ Download video</a></div></div>`;
  document.body.appendChild(dlg); dlg.showModal();
  const close = () => { dlg.close(); dlg.remove(); };
  dlg.querySelectorAll('[data-x]').forEach(b => b.onclick = close);
  const upd = () => {
    const a = new Date(val('tx-from')), b = new Date(val('tx-to')), secs = (b - a) / 1000;
    const pics = secs / (status.timelapse_seconds || 10), len = pics / (+val('tx-fps') || 30);
    $('tx-len').textContent = secs > 0 ? `About ${fmtDur(len)} of video` : 'The end must be after the start';
    $('tx-go').href = `api/timelapse-export?camera=${enc(val('tx-cam'))}&from=${enc(a.toISOString())}&to=${enc(b.toISOString())}&fps=${val('tx-fps')}`;
  };
  ['tx-cam', 'tx-from', 'tx-to', 'tx-fps'].forEach(i => $(i).oninput = upd); upd();
  // Last 24 / 12 / 6 / 3 / 1 hours, up to now.
  dlg.querySelectorAll('.tx-quick [data-h]').forEach(b => b.onclick = () => {
    const now = new Date();
    $('tx-from').value = local(new Date(now - b.dataset.h * 3600e3)); $('tx-to').value = local(now);
    dlg.querySelectorAll('.tx-quick button').forEach(x => x.classList.toggle('primary', x === b));
    upd();
  });
  $('tx-go').onclick = () => { toast('Making the video — it downloads in a moment'); setTimeout(close, 300); };
};

// ---------- daily summaries (synopsis.rs) ----------
// A camera's day (or the last few hours) in a short video of the objects the AI
// recognised, shown over the empty scene, each with its name and the time it was
// really there. They have their own tab, Summaries (they are
// not alerts), are made on request for one camera or all, and by themselves at
// a set time (Settings → Daily summary). Click an object to open the real footage.
const sumNoun = (k, n) => k === 'person' ? (n === 1 ? 'person' : 'people') : (n === 1 ? k : k + 's');
const sumCounts = (counts) => counts.length ? counts.map(([k, n]) => `${labelIcon(k)} ${n} ${sumNoun(k, n)}`).join(' · ') : 'Nothing recognised';
const sumTime = (d) => new Date(d).toLocaleTimeString([], {hour: '2-digit', minute: '2-digit'});
function sumWhen(id, from, to) {
  if (/^\d{4}-\d\d-\d\d$/.test(id)) {
    const f0 = startOfDay(new Date(from)).getTime(), t0 = startOfDay(new Date()).getTime();
    return f0 === t0 ? 'Today so far' : f0 === t0 - 86400000 ? 'Yesterday' : fmtDay(new Date(from));
  }
  const h = +(id.split('_')[2] || '24h').replace('h', '');
  return `The ${h} hours to ${sumTime(to)}, ${fmtDay(new Date(to))}`;
}
const sumUrl = (cam, id, sfx = '') => `api/cameras/${enc(cam)}/synopsis${sfx}?when=${enc(id)}`;
const sums = {data: null, timer: null};

// The Summaries tab (#summaries): the latest for each camera, and those being made.
async function loadSummaries() {
  const box = $('rec-sums'); if (!box) return;
  try { sums.data = await api('api/summaries'); } catch (e) { box.hidden = true; return; }
  renderSummaries();
  clearTimeout(sums.timer);
  if (sums.data.active.some(a => a.state !== 'failed') && page === 'summaries') sums.timer = setTimeout(loadSummaries, 3000);
}
function renderSummaries() {
  const box = $('rec-sums'), d = sums.data; if (!box || !d) return;
  box.hidden = false;
  const live = d.active.map(a => `<article class="sum-card pending ${a.state === 'failed' ? 'bad' : ''}" data-cam="${esc(a.camera)}" data-id="${esc(a.id)}">
      <div class="sum-body"><span class="sum-badge">DAILY SUMMARY</span><b>${esc(a.camera_name)}</b>
      <span class="muted small">${a.state === 'running' ? `Making it… ${esc(a.phase || '')} ${a.pct || 0}%` : a.state === 'queued' ? `Waiting${a.ahead ? ` (${a.ahead} ahead)` : ''}` : esc(a.error === 'cancelled' ? 'Stopped' : (a.error || 'Could not be made'))}</span>
      ${a.state === 'running' ? `<div class="syn-bar-t"><div style="width:${a.pct || 0}%"></div></div>` : ''}
      <button type="button" class="small" data-x>${a.state === 'failed' ? 'Dismiss' : 'Stop'}</button></div></article>`).join('');
  const cards = d.cards.map(c => `<article class="sum-card" data-cam="${esc(c.camera)}" data-id="${esc(c.id)}" tabindex="0" role="button" title="Watch this summary">
      <div class="sum-pic"><img loading="lazy" alt="" src="${sumUrl(c.camera, c.id, '/poster')}&v=${enc(c.built_at)}"><span class="sum-badge">DAILY SUMMARY</span>${c.scheduled ? '<span class="sum-auto">made automatically</span>' : ''}<span class="sum-len">▶ ${fmtDur(c.seconds)}</span></div>
      <div class="sum-body"><b>${esc(c.camera_name)}</b><span>${esc(sumWhen(c.id, c.from, c.to))}</span>
      <span class="muted small">${esc(sumCounts(c.counts))}</span></div></article>`).join('');
  box.innerHTML = `<div class="sum-head"><h2>Daily summaries</h2><span class="muted small">Each camera's day in a short video: every object the AI recognised, shown together over the empty scene. The latest for each camera; a new one replaces it.</span><span class="spacer"></span>
      <button type="button" class="primary" id="sum-new">＋ Make summaries…</button></div>
    ${live || cards ? `<div class="sum-cards">${live}${cards}</div>` : `<p class="muted small" style="margin:6px 0 0">None yet. Make one now, or set a time under Settings → Daily summary so a new one is waiting each morning.</p>`}`;
  $('sum-new').onclick = () => openSummaries();
  box.querySelectorAll('.sum-card:not(.pending)').forEach(c => { c.onclick = () => openSummaries({camera: c.dataset.cam, id: c.dataset.id}); c.onkeydown = (e) => { if (e.key === 'Enter') c.click(); }; });
  box.querySelectorAll('.sum-card.pending [data-x]').forEach(b => b.onclick = async (e) => {
    e.stopPropagation(); const c = b.closest('.sum-card');
    try { await api(sumUrl(c.dataset.cam, c.dataset.id), {method: 'DELETE'}); } catch (x) { toast(x.message, true); }
    loadSummaries();
  });
}

// Open the real footage at the moment an object was there.
function openFootageAt(camId, T) {
  const d = new Date(T);
  Object.assign(rec, {from: startOfDay(d), to: endOfDay(d), today: false, last24: false, todFrom: '', todTo: '', cameras: new Set([camId]), backView: null, prevCameras: null});
  tl.key = null; tl.day = null; tl.hd = null; tl.jump = T - 3000;
  if (page === 'recordings' && rec.mode === 'timeline') { renderFilters(); loadTimeline(); } else location.hash = '#recordings';
}

// Make summaries (one camera or all) and watch them.
function openSummaries(sel) {
  const cams = status.cameras;
  if (!cams.length) { toast('No camera to summarise', true); return; }
  const p2 = (n) => String(n).padStart(2, '0'), ymd = (d) => `${d.getFullYear()}-${p2(d.getMonth() + 1)}-${p2(d.getDate())}`;
  const wid = (h) => { const n = new Date(); return `${ymd(n)}_${p2(n.getHours())}${p2(n.getMinutes())}_${h}h`; };
  const dlg = document.createElement('dialog'); dlg.className = 'wn-dlg syn-dlg';
  const shows = ((sums.data && sums.data.objects) || ['person', 'vehicle']).map(o => `${labelIcon(o)} ${esc(o)}`).join(', ');
  dlg.innerHTML = `<div class="head"><h2>🎬 Daily summary${tip('A camera’s day, or the last few hours, in a short video. The empty scene stays still and every object the AI recognised is shown over it, moved in time so people and cars from different hours appear together, each with its name and the time it was really there. Click one to open the real footage. This is made from the footage again, so it also shows things that never raised an alert or were never recorded as one. It takes a few minutes per camera.')}</h2><span class="spacer"></span><button type="button" class="small" data-x>✕</button></div>
    <div class="body">
      <div class="row syn-bar"><select id="sy-cam"><option value="">All cameras</option>${cams.map(c => `<option value="${esc(c.id)}" ${sel && c.id === sel.camera ? 'selected' : ''}>${esc(c.name)}</option>`).join('')}</select>
        <select id="sy-when"><option value="today">Today so far</option><option value="yesterday">Yesterday</option><option value="24">The last 24 hours</option><option value="12">The last 12 hours</option><option value="8">The last 8 hours</option><option value="date">A day…</option></select>
        <input type="date" id="sy-day" value="${ymd(new Date())}" max="${ymd(new Date())}" hidden>
        <button type="button" class="primary" id="sy-make">Make summaries</button></div>
      <p class="muted small" style="margin:0 0 8px">Shows: ${shows}${isAdmin() ? ' · <a href="#settings/summary">change what to show, or set a daily time</a>' : ''}</p>
      <div id="sy-act"></div><div id="sy-out"></div></div>`;
  document.body.appendChild(dlg); dlg.showModal();
  let timer = null, shown = sel ? key2(sel) : '';
  function key2(x) { return x.camera + '|' + x.id; }
  const close = () => { clearInterval(timer); dlg.close(); dlg.remove(); loadSummaries(); };
  dlg.querySelectorAll('[data-x]').forEach(b => b.onclick = close);
  dlg.addEventListener('close', () => clearInterval(timer));
  dlg.querySelectorAll('.head a, .body a[href^="#"]').forEach(a => a.addEventListener('click', () => { clearInterval(timer); dlg.close(); dlg.remove(); }));
  const whenId = () => {
    const w = val('sy-when'), n = new Date();
    if (w === 'today') return ymd(n);
    if (w === 'yesterday') return ymd(new Date(n.getTime() - 86400000));
    if (w === 'date') return val('sy-day');
    return wid(+w);
  };
  $('sy-when').onchange = () => { $('sy-day').hidden = val('sy-when') !== 'date'; };
  // What is being made now.
  const showActive = (d) => {
    const el = $('sy-act'); if (!el) return;
    el.innerHTML = d.active.map(a => `<div class="syn-prog"><b>${esc(a.camera_name)}</b> <span class="muted small">${esc(sumWhen(a.id, a.from || a.id, a.to || a.id))}</span>
      ${a.state === 'running' ? `<div class="syn-bar-t"><div style="width:${a.pct || 0}%"></div></div><span class="muted small">${esc(a.phase || '')} · ${a.pct || 0}%</span>` : a.state === 'queued' ? `<span class="muted small">waiting${a.ahead ? ` (${a.ahead} ahead)` : ''}</span>` : `<span class="errc small">${esc(a.error === 'cancelled' ? 'stopped' : a.error)}</span>`}
      <button type="button" class="small" data-c="${esc(a.camera)}" data-i="${esc(a.id)}">${a.state === 'failed' ? 'Dismiss' : 'Stop'}</button></div>`).join('');
    el.querySelectorAll('[data-c]').forEach(b => b.onclick = async () => { try { await api(sumUrl(b.dataset.c, b.dataset.i), {method: 'DELETE'}); } catch (e) { toast(e.message, true); } poll(); });
  };
  // The finished ones for this choice, to watch.
  const showList = (d) => {
    const out = $('sy-out'); if (!out || out.querySelector('#sy-v')) return;
    const mine = d.cards.filter(c => !val('sy-cam') || c.camera === val('sy-cam')).slice(0, 12);
    out.innerHTML = mine.length ? `<div class="syn-list">${mine.map(c => `<button type="button" class="small" data-c="${esc(c.camera)}" data-i="${esc(c.id)}">${esc(c.camera_name)} · ${esc(sumWhen(c.id, c.from, c.to))}</button>`).join('')}</div>` : '<p class="muted">Nothing made yet for this choice. Press <b>Make summaries</b>; it takes a few minutes per camera.</p>';
    out.querySelectorAll('[data-c]').forEach(b => b.onclick = () => watch({camera: b.dataset.c, id: b.dataset.i}));
  };
  const poll = async () => {
    let d; try { d = await api('api/summaries'); } catch (e) { return; }
    sums.data = d; showActive(d); showList(d);
    if (!d.active.some(a => a.state !== 'failed')) clearInterval(timer), timer = null;
  };
  const look = () => { clearInterval(timer); poll(); timer = setInterval(poll, 2500); };
  async function watch(x) {
    shown = key2(x);
    let st; try { st = await api(sumUrl(x.camera, x.id)); } catch (e) { toast(e.message, true); return; }
    const out = $('sy-out'); if (!out) return;
    if (st.state !== 'done') { out.innerHTML = '<p class="muted">Not ready yet.</p>'; return; }
    const m = st.meta;
    out.innerHTML = `<div class="syn-title"><b>${esc(m.camera_name)}</b> · ${esc(sumWhen(m.id, m.from, m.to))} <button type="button" class="small" id="sy-back">← All summaries</button></div>
      <div class="syn-vid"><video id="sy-v" controls playsinline loop src="${sumUrl(m.camera, m.id, '/video')}&v=${enc(m.built_at)}"></video><div id="sy-ov"></div><div id="sy-chips" class="syn-chips"></div></div>
      <p class="muted small" style="margin:6px 0">${esc(sumCounts(m.counts))} from ${fmtDur(m.footage_seconds)} of footage, in ${fmtDur(m.seconds)}${m.speed > 1 ? ` (played ${m.speed}× faster)` : ''}. Click an object, or pause the video, to open the real footage.
        <a href="${sumUrl(m.camera, m.id, '/video')}&download=1" download>⇩ Download</a> · <a href="#" id="sy-del">Delete this summary</a></p>
      ${(m.notes || []).map(n => `<p class="warnc small" style="margin:2px 0">${esc(n)}</p>`).join('')}
      <div class="syn-list">${m.objects.map(o => `<button type="button" class="small" data-t="${esc(o.at)}" title="${esc(o.label)} (${Math.round(o.score * 100)}%), real time">${labelIcon(o.label)} ${esc(sumTime(o.at))}</button>`).join('') || '<span class="muted">Nothing the AI recognised moved in that time.</span>'}</div>`;
    const v = $('sy-v'), ov = $('sy-ov');
    const open = (iso) => { close(); openFootageAt(m.camera, new Date(iso).getTime()); };
    out.querySelectorAll('.syn-list [data-t]').forEach(b => b.onclick = () => open(b.dataset.t));
    $('sy-back').onclick = () => { shown = ''; out.innerHTML = ''; showList(sums.data || {cards: [], active: []}); };
    $('sy-del').onclick = async (e) => { e.preventDefault(); if (!confirm('Delete this summary video? (The footage is not touched.)')) return; try { await api(sumUrl(m.camera, m.id), {method: 'DELETE'}); } catch (x) { toast(x.message, true); return; } out.innerHTML = ''; look(); };
    // The object under the pointer opens its footage when clicked.
    const objAt = (x, y) => {
      const f = Math.floor((v.currentTime || 0) * m.fps); let best = null;
      for (const o of m.objects) {
        if (f < o.out_start || f > o.out_end) continue;
        let b = null; for (const q of o.boxes) { if (q[0] <= f) b = q; else break; }
        if (b && x >= b[1] && x <= b[1] + b[3] && y >= b[2] && y <= b[2] + b[4]) best = o;
      }
      return best;
    };
    const pos = (e) => { const r = v.getBoundingClientRect(); return [(e.clientX - r.left) / r.width * m.w, (e.clientY - r.top) / r.height * m.h]; };
    // Pause the video and a link to each object on screen appears: open the real footage of that moment.
    const chips = $('sy-chips');
    const showLinks = () => {
      const f = Math.floor((v.currentTime || 0) * m.fps), here = [];
      for (const o of m.objects) {
        if (f < o.out_start || f > o.out_end) continue;
        let b = null; for (const q of o.boxes) { if (q[0] <= f) b = q; else break; }
        // The real moment this picture shows (spread evenly over the object's time on screen).
        const span = Math.max(o.out_end - o.out_start, 1), at = new Date(o.at).getTime(), end = new Date(o.end).getTime();
        if (b) here.push({o, b, when: new Date(at + (f - o.out_start) / span * (end - at)).toISOString()});
      }
      here.sort((a, b) => a.b[2] - b.b[2]);
      chips.innerHTML = here.map(({o, b, when}, i) => `<a class="syn-chip" href="#recordings" data-t="${esc(when)}" style="left:${Math.min(Math.max(b[1] / m.w * 100, 1), 62).toFixed(1)}%;top:calc(${Math.min((b[2] + b[4]) / m.h * 100, 88).toFixed(1)}% + ${i * 26}px)" title="Open the real footage of this ${esc(o.label)}">${labelIcon(o.label)} ${esc(o.label)} ${esc(new Date(when).toLocaleTimeString([], {hour: '2-digit', minute: '2-digit', second: '2-digit'}))} · open footage ↗</a>`).join('');
      chips.querySelectorAll('.syn-chip').forEach(a => a.onclick = (e) => { e.preventDefault(); open(a.dataset.t); });
    };
    v.onpause = showLinks;
    v.onseeked = () => { if (v.paused) showLinks(); };
    v.onplay = () => { chips.innerHTML = ''; };
    ov.onmousemove = (e) => { ov.style.cursor = objAt(...pos(e)) ? 'pointer' : 'default'; };
    ov.onclick = (e) => { const o = objAt(...pos(e)); if (o) open(o.at); else if (v.paused) v.play(); else v.pause(); };
  }
  $('sy-cam').onchange = () => { $('sy-out').innerHTML = ''; shown = ''; if (sums.data) showList(sums.data); };
  $('sy-make').onclick = async () => {
    const cam = val('sy-cam');
    try {
      const r = await api('api/summaries/make', {method: 'POST', json: {cameras: cam ? [cam] : [], when: whenId()}});
      toast(r.queued ? `Making ${r.queued} summar${r.queued === 1 ? 'y' : 'ies'}…` : r.existing ? 'Those are already made' : 'Nothing to make', !r.queued && !r.existing);
      if (r.failed && r.failed.length) toast(r.failed[0], true);
    } catch (e) { toast(e.message, true); }
    look();
  };
  api('api/summaries').then(d => { sums.data = d; showActive(d); if (sel) watch(sel); else showList(d); look(); }).catch(() => {});
}

// ---------- sharing an alert ----------
// The system share sheet (Messenger, WhatsApp, Facebook, email… whatever is
// on the phone or computer) when the browser offers it with files — it
// needs a secure address (https, or GAZE opened on this computer). Apps that
// can't be handed a file from a web page get the picture saved first and
// open with the message filled in.
let shareIt = null;
// What an alert picture shows, in words (kinds, colours, day or night): the description search's
// sentence when there is one (it also names who was recognised), or the one made when the picture was saved.
const alertSeen = (e) => (e.meaning && e.meaning.text) || e.seen || '';
const SHARE_NAMES = {person: 'Person', vehicle: 'Vehicle', car: 'Car', truck: 'Truck', bus: 'Bus', motorcycle: 'Motorbike', bicycle: 'Bicycle', dog: 'Dog', cat: 'Cat', bird: 'Bird', package: 'Parcel'};
function shareWhat(it) {
  const e = it.event || {}, kinds = [...new Set((e.labels || []).map(l => l.label))];
  const names = kinds.map(k => SHARE_NAMES[k] || k[0].toUpperCase() + k.slice(1));
  const what = names.length ? names.join(' and ') : 'Movement';
  return {what, icon: kinds.length ? labelIcon(kinds[0]) : labelIcon('motion')};
}
function shareText(it) {
  const e = it.event || {}, {what, icon} = shareWhat(it), dur = (new Date(it.end) - new Date(it.start)) / 1000;
  const lines = [`${icon} ${what} at ${it.camera_name}`, fmtDate(it.start) + (dur >= 1 ? ` (${fmtDur(dur)})` : '')];
  if (alertSeen(e)) lines.push(alertSeen(e));
  if (e.plates && e.plates.length) lines.push('Number plate: ' + e.plates.join(', '));
  return lines.join('\n');
}
const shareStamp = (d) => { d = new Date(d); const p = (n) => String(n).padStart(2, '0'); return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}-${p(d.getMinutes())}-${p(d.getSeconds())}`; };
const shareFileName = (it, ext) => `${it.camera_name.replace(/[\\/:*?"<>|]+/g, ' ').trim()} ${shareStamp(it.start)}.${ext}`;
// The alert picture with its boxes and a caption bar: makes sense on its own
// in a chat.
async function sharePicture(it) {
  const img = new Image();
  img.src = it.thumb;
  await img.decode();
  const w = img.naturalWidth, h = img.naturalHeight, bar = Math.max(44, Math.round(h * 0.09));
  const cv = document.createElement('canvas'); cv.width = w; cv.height = h + bar;
  const g = cv.getContext('2d');
  g.drawImage(img, 0, 0, w, h);
  const e = it.event || {};
  if (showBoxes) for (const b of e.boxes || []) {
    if (b.label === 'motion') continue;
    g.strokeStyle = '#22c55e'; g.lineWidth = Math.max(2, w / 400);
    g.strokeRect(b.x * w, b.y * h, b.w * w, b.h * h);
  }
  g.fillStyle = '#0f1218'; g.fillRect(0, h, w, bar);
  const {what, icon} = shareWhat(it), fs = Math.round(bar * 0.42);
  g.fillStyle = '#fff'; g.font = `600 ${fs}px system-ui, sans-serif`; g.textBaseline = 'middle';
  g.fillText(`${icon} ${what} · ${it.camera_name}`, bar * 0.3, h + bar / 2);
  g.font = `${Math.round(fs * 0.9)}px system-ui, sans-serif`; g.fillStyle = '#c9d1e0'; g.textAlign = 'right';
  g.fillText(fmtDate(it.start), w - bar * 0.3, h + bar / 2);
  const blob = await new Promise(r => cv.toBlob(r, 'image/jpeg', 0.9));
  return new File([blob], shareFileName(it, 'jpg'), {type: 'image/jpeg'});
}
// The alert's own clip, or (recorded 24/7) its part of the recording: from
// a few seconds before to a little after.
function alertVideoUrl(it) {
  if (it.download) return it.download;
  const a = new Date(it.start).getTime(), b = new Date(it.end).getTime();
  return fsClipHref(it.camera, a - 5000, Math.min(Date.now(), Math.max(b + 5000, a + 15000)));
}
async function shareVideo(it) {
  const r = await fetch(alertVideoUrl(it));
  if (!r.ok) throw new Error('The video could not be loaded');
  const blob = await r.blob();
  return new File([blob], shareFileName(it, 'mp4'), {type: 'video/mp4'});
}
const shareLink = (it) => it.event ? `${location.origin}${location.pathname}#alerts?open=${enc(it.camera)}~${enc(it.event.id)}` : '';
function saveFile(file) {
  const a = document.createElement('a'); a.href = URL.createObjectURL(file); a.download = file.name;
  document.body.appendChild(a); a.click(); a.remove(); setTimeout(() => URL.revokeObjectURL(a.href), 60000);
}
const canShareFiles = (type) => { try { return !!(navigator.canShare && navigator.canShare({files: [new File([new Blob(['x'])], 'x.' + (type === 'video/mp4' ? 'mp4' : 'jpg'), {type})]})); } catch (_) { return false; } };
const mobileOS = () => /Android|iPhone|iPad|iPod/i.test(navigator.userAgent);
function openShare(it) {
  shareIt = it;
  const box = $('ad-sharebox'), text = shareText(it), sheet = canShareFiles('image/jpeg'), sheetVid = !!it.play && canShareFiles('video/mp4');
  const copyPic = !!(navigator.clipboard && window.ClipboardItem && window.isSecureContext);
  const app = (k, icon, name, tipText) => `<button type="button" class="share-app" data-app="${k}" title="${esc(tipText)}"><span class="si">${icon}</span>${name}</button>`;
  box.innerHTML = `<div class="row" style="align-items:flex-start"><div style="flex:1"><b>Share this alert</b><div class="share-msg">${esc(text).replace(/\n/g, '<br>')}</div></div><button type="button" class="small" id="sh-x" title="Close">✕</button></div>
    ${sheet ? `<div class="row share-main"><button type="button" class="primary" id="sh-pic">📤 Share picture…</button>${sheetVid ? '<button type="button" class="primary" id="sh-vid">🎬 Share video…</button>' : ''}<span class="muted small">Opens this ${mobileOS() ? 'phone' : 'computer'}'s share menu: Messenger, WhatsApp, Facebook, email and any other app you have.</span></div>` : ''}
    <div class="share-apps">
      ${app('email', '✉️', 'Email', 'Saves the picture, then opens a new email with the details filled in: attach the picture from your Downloads')}
      ${app('whatsapp', '🟢', 'WhatsApp', 'Saves the picture, then opens WhatsApp with the message filled in')}
      ${app('messenger', '💬', 'Messenger', 'Saves the picture, then opens Messenger (the message is copied: paste it)')}
      ${app('facebook', '📘', 'Facebook', 'Saves the picture, then opens Facebook to post it (the message is copied: paste it)')}
      ${app('telegram', '✈️', 'Telegram', 'Saves the picture, then opens Telegram with the message filled in')}
      ${app('sms', '📱', 'Text message', 'Opens a text message with the details filled in (on a phone)')}
    </div>
    <div class="row share-more">
      ${copyPic ? '<button type="button" class="small" id="sh-copypic" title="Then paste it into any chat or email">📋 Copy picture</button>' : ''}
      <button type="button" class="small" id="sh-copytext">📋 Copy message</button>
      ${it.event ? `<button type="button" class="small" id="sh-link" title="A link that opens this alert in GAZE — for people in your home who have a GAZE account">🔗 Copy GAZE link</button>` : ''}
      <span class="spacer"></span>
      <button type="button" class="small" id="sh-savepic">⇩ Save picture</button>
      ${it.play ? '<button type="button" class="small" id="sh-savevid">⇩ Save video</button>' : ''}
    </div>
    ${sheet ? '' : `<div class="hint" style="margin:6px 0 0">${window.isSecureContext ? 'This browser can\u2019t hand pictures straight to other apps, so the buttons above save the picture first: attach it from your Downloads.' : 'Sending the picture straight into an app (the share menu) only works when GAZE is opened through a secure https address \u2014 the buttons above save it first instead: attach it from your Downloads.'}</div>`}`;
  box.hidden = false;
  const busy = async (btn, label, fn) => {
    const was = btn.innerHTML; btn.disabled = true; btn.textContent = label;
    try { await fn(); } catch (err) { if (err && err.name !== 'AbortError') toast(err.message || String(err), true); }
    btn.disabled = false; btn.innerHTML = was;
  };
  $('sh-x').onclick = () => { box.hidden = true; };
  const q = (id) => $(id);
  if (q('sh-pic')) q('sh-pic').onclick = (ev) => busy(ev.currentTarget, 'Preparing…', async () => navigator.share({files: [await sharePicture(it)], title: shareWhat(it).what + ' at ' + it.camera_name, text}));
  if (q('sh-vid')) q('sh-vid').onclick = (ev) => busy(ev.currentTarget, 'Loading video…', async () => navigator.share({files: [await shareVideo(it)], title: shareWhat(it).what + ' at ' + it.camera_name, text}));
  if (q('sh-copypic')) q('sh-copypic').onclick = (ev) => busy(ev.currentTarget, 'Copying…', async () => {
    const f = await sharePicture(it);
    // Clipboards take PNG pictures.
    const bmp = await createImageBitmap(f), cv = document.createElement('canvas'); cv.width = bmp.width; cv.height = bmp.height; cv.getContext('2d').drawImage(bmp, 0, 0);
    const png = await new Promise(r => cv.toBlob(r, 'image/png'));
    await navigator.clipboard.write([new ClipboardItem({'image/png': png})]);
    toast('Picture copied — paste it into any chat or email');
  });
  q('sh-copytext').onclick = () => copyText(text, 'Message copied');
  if (q('sh-link')) q('sh-link').onclick = () => copyText(shareLink(it), 'Link copied — it opens this alert for anyone signed in to GAZE');
  q('sh-savepic').onclick = (ev) => busy(ev.currentTarget, 'Saving…', async () => { saveFile(await sharePicture(it)); toast('Picture saved to your Downloads'); });
  if (q('sh-savevid')) q('sh-savevid').onclick = () => { const a = document.createElement('a'); a.href = alertVideoUrl(it); a.download = shareFileName(it, 'mp4'); document.body.appendChild(a); a.click(); a.remove(); };
  box.querySelectorAll('.share-app').forEach(b => b.onclick = () => busy(b, 'Opening…', async () => {
    const k = b.dataset.app, subject = `${shareWhat(it).what} at ${it.camera_name} — ${fmtDate(it.start)}`, t = encodeURIComponent(text);
    // The picture goes along wherever the app can't take it from a web page.
    if (k !== 'sms') saveFile(await sharePicture(it));
    const open = (url) => { const w = window.open(url, '_blank', 'noopener'); if (!w && !url.startsWith('http')) location.href = url; };
    if (k === 'email') { location.href = `mailto:?subject=${encodeURIComponent(subject)}&body=${encodeURIComponent(text + '\n\n(The picture is attached.)')}`; toast('Picture saved — attach it from your Downloads'); }
    else if (k === 'whatsapp') { open(`https://wa.me/?text=${t}`); toast('Picture saved — attach it in WhatsApp with 📎'); }
    else if (k === 'telegram') { open(`https://t.me/share/url?url=${encodeURIComponent(' ')}&text=${t}`); toast('Picture saved — attach it in Telegram with 📎'); }
    else if (k === 'messenger') { await copyText(text, 'Message copied'); open(mobileOS() ? 'fb-messenger://' : 'https://www.messenger.com/'); toast('Picture saved and message copied — choose a chat, paste, and attach the picture'); }
    else if (k === 'facebook') { await copyText(text, 'Message copied'); open('https://www.facebook.com/'); toast('Picture saved and message copied — start a post, paste, and add the picture'); }
    else if (k === 'sms') { location.href = `sms:?&body=${t}`; }
  }));
}
$('ad-share').onclick = () => { const b = $('ad-sharebox'); if (!b.hidden && shareIt === rec.items[alertIdx]) { b.hidden = true; return; } const it = rec.items[alertIdx]; if (it) openShare(it); };

function closeAlert() {
  const dlg = $('alert-dialog');
  if (recPlayer) recPlayer.stop();
  if (dlg.open) dlg.close();
  document.querySelectorAll('.rc.active').forEach(c => c.classList.remove('active'));
}
function stepAlert(d) {
  const it = rec.items[alertIdx + d];
  if (!it) return;
  const card = [...document.querySelectorAll('#rec-cards .rc')][alertIdx + d];
  playItem(it, card);
}
$('ad-close').onclick = closeAlert;
$('alert-dialog').addEventListener('close', () => {
  if (recPlayer) recPlayer.stop();
  // Opened from the Recordings timeline: the Alerts list is put back as it was.
  if (rec.listItems) { rec.items = rec.listItems; rec.listItems = null; }
});
$('alert-dialog').addEventListener('click', (e) => { if (e.target === $('alert-dialog')) closeAlert(); });
$('ad-prev').onclick = () => stepAlert(-1);
$('ad-next').onclick = () => stepAlert(1);
$('ad-del').onclick = async () => {
  const it = rec.items[alertIdx]; if (!it || !it.event) return;
  if (!confirm(`Delete this alert${it.event.clip ? ' and its clip' : ''} from ${fmtDate(it.start)}?`)) return;
  try {
    await api(`api/cameras/${enc(it.camera)}/events/${enc(it.event.id)}`, {method: 'DELETE'});
    const i = alertIdx;
    rec.items.splice(i, 1);
    closeAlert(); renderRecordings(); refreshStatus();
    toast('Alert deleted');
  } catch (e) { toast(e.message, true); }
};
$('ad-unseen').onclick = async () => {
  const it = rec.items[alertIdx]; if (!it || !it.event) return;
  await api('api/alerts/unseen', {method: 'POST', json: {camera: it.camera, id: it.event.id}}).catch(e => toast(e.message, true));
  it.seen = false; renderRecordings(); refreshStatus(); toast('Marked as new');
};
document.addEventListener('keydown', (e) => {
  if (!$('alert-dialog').open || e.target.closest('input, select, textarea')) return;
  if (e.key === 'ArrowLeft') stepAlert(-1); else if (e.key === 'ArrowRight') stepAlert(1);
});

// ---------- multi-camera timeline ----------
const tl = {badClips: new Set(), loud: new Set(), live: false, scrub: TIMELAPSE ? 'timelapse' : 'sub', quality: store.get('tl-quality', 'auto'), data: [], T: null, playing: false, speed: 1, zoom: 3600, winStart: null, inT: null, outT: null, last: 0, jump: null, day: null};

// How long Recordings took to show, written to GAZE's log (Settings → Logs)
// so a slow computer, disk or NAS can be told apart from GAZE itself: the
// timeline's list, the first camera's picture, all of them (and the last).
function timeOpening(what) {
  // (Asked again within a moment — the page loads its list twice when it
  // opens — the same timing carries on.)
  if (timeOpening.at && performance.now() - timeOpening.at < 1500) return;
  timeOpening.at = performance.now();
  const t0 = performance.now(), gen = (timeOpening.gen = (timeOpening.gen || 0) + 1);
  let listAt = null, firstAt = null;
  const tick = () => {
    if (gen !== timeOpening.gen || page !== 'recordings') return;
    if (listAt == null && tl.data && tl.data.length) listAt = performance.now() - t0;
    const els = [...document.querySelectorAll('#tl-videos .surface')];
    const ok = els.filter(el => { const v = activeVideo(el), m = el.querySelector('.msg'); return (v && v.readyState >= 2 && v.style.visibility !== 'hidden') || (m && !m.hidden); });
    if (ok.length && firstAt == null) firstAt = performance.now() - t0;
    const took = performance.now() - t0;
    if (els.length && ok.length === els.length || took > 60000) {
      const late = els.find(el => !ok.includes(el)), lastName = late ? (cam(late.dataset.cam) || {}).name : null;
      const sec = (x) => x == null ? '–' : (x / 1000).toFixed(1) + ' s';
      api('api/playback-report', {method: 'POST', json: {timing: `${what}, ${els.length} camera${els.length === 1 ? '' : 's'}: list ${sec(listAt)}, first picture ${sec(firstAt)}, all ${ok.length === els.length ? sec(took) : 'not after 60 s (still waiting: ' + (lastName || '?') + ')'}`}}).catch(() => {});
      return;
    }
    setTimeout(tick, 200);
  };
  setTimeout(tick, 200);
}
async function loadTimeline() {
  const q = new URLSearchParams({from: rec.from.toISOString(), to: rec.to.toISOString()});
  if (rec.cameras.size) q.set('cameras', [...rec.cameras].join(','));
  if (rec.mode === 'timeline') timeOpening(timeOpening.done ? 'Recordings: cameras changed' : 'Recordings opened');
  timeOpening.done = true;
  // Nothing to show yet: say so (and, when it takes long, why).
  const wait = $('tl-videos'), waitT = !wait.querySelector('.surface') ? setTimeout(() => { if (!wait.querySelector('.surface')) wait.innerHTML = '<div class="empty">Still loading the recordings… the drive with the older footage is slow to answer.</div>'; }, 6000) : null;
  if (waitT && !wait.innerHTML) wait.innerHTML = '<div class="empty">Loading the recordings…</div>';
  try { tl.data = await api('api/timeline?' + q); } catch (e) { tl.data = []; toast(e.message, true); }
  clearTimeout(waitT);
  tl.loadedAt = tl.fullAt = Date.now();
  tlNoteServer(tl.data);
  tlDeepPoll();
  const now = Date.now();
  if (tl.jump) { tl.T = new Date(tl.jump).getTime() - 3000; tl.jump = null; }
  else if (tl.T == null || tl.T < rec.from.getTime() || tl.T > rec.to.getTime()) {
    tl.T = Math.min(now - 60000, rec.to.getTime());
    const first = tl.data.flatMap(c => c.segments).map(s => new Date(s.start).getTime()).sort((a, b) => a - b)[0];
    if (rec.to.getTime() < now && first) tl.T = first;
  }
  tl.zoom = +$('tl-zoom').value;
  tl.floor = null; tl.emptySteps = 0;  // (a new range: how far back there is footage is found out again)
  // Opening near now: the timeline ends at now on the right (the newest
  // footage at the far right, the rest trailing behind); an older moment
  // (an alert you jumped to) is put in the middle.
  const span = tl.zoom * 1000;
  if (rec.to.getTime() >= now - 60000 && tl.T > now - span * 0.9) tl.winStart = now + span * 0.03 - span;
  else centerWindow();
  // Coming back (Back after watching an alert): the same moment and window.
  if (tl.restore) { if (tl.restore.T != null) tl.T = tl.restore.T; if (tl.restore.winStart != null) tl.winStart = tl.restore.winStart; tl.restore = null; }
  buildTimelineVideos();
  tl.key = tlKey();
  drawTimeline();
  tlSync(true);
  prefetchSprites();
}
function centerWindow() { tl.winStart = tl.T - tl.zoom / 2 * 1000; }

// A Recordings picture's on-screen display: the same as live (the camera's
// display settings), with the recording's time and its sound.
function tlOverlay(c) {
  const tools = '<button type="button" class="small solo-off" hidden>▦ All cameras</button><button type="button" class="fsbtn tl-snd" title="Hear this camera">🔈</button>';
  const sc = cam(c.camera);
  if (!sc) return `<div class="ov tl"><span class="ovtext name">${esc(c.name)}</span><span class="ovtext tl-t"></span></div><div class="ov tr">${tools}</div>`;
  return overlayHtml(sc, null, false, {rec: true, tools});
}
function buildTimelineVideos() {
  const box = $('tl-videos');
  tlLeaveLive();
  box.querySelectorAll('.surface').forEach(el => { if (el._h) { el._h.hls.destroy(); el._h = null; } });
  box.innerHTML = tl.data.length ? '' : '<div class="empty">No cameras selected.</div>';
  for (const c of tl.data) {
    const el = document.createElement('div');
    el.className = 'surface';
    el.dataset.cam = c.camera;
    // Two players per camera: one plays while the next file loads in the
    // other, so moving from file to file doesn't blank the picture.
    el.innerHTML = `<video playsinline muted class="vid"></video><video playsinline muted class="vid" style="position:absolute;inset:0;visibility:hidden"></video><video playsinline muted class="vid" data-hls style="position:absolute;inset:0;visibility:hidden"></video>
      <div class="sprite" hidden></div><div class="msg" hidden>No recorded footage at this time</div><div class="deep-load" hidden><i class="spinner"></i></div>
      ${tlOverlay(c)}`;
    el.querySelectorAll('.fs-go').forEach(b => b.onclick = (e) => { e.stopPropagation(); fullscreen(el); });
    el.querySelector('.tl-snd').onclick = (e) => {
      e.stopPropagation();
      if (tl.loud.has(c.camera)) tl.loud.delete(c.camera); else tl.loud.add(c.camera);
      tlApplySound();
    };
    el.querySelector('.solo-off').onclick = (e) => { e.stopPropagation(); tlSolo(null); };
    layoutSoon();
    el._vids = [...el.querySelectorAll('video:not([data-hls])')]; el._vids.forEach(watchFps);
    // An alert clip this browser can't play (e.g. H.265): the sub-stream
    // stays on instead.
    el._vids.forEach(v => v.addEventListener('error', () => {
      const u = v.dataset.url;
      if (u && tl.data.some(c => c.segments.some(x => x.kind === 'clip' && x.url === u))) { tl.badClips.add(u); delete v.dataset.url; tlSync(true); }
    }));
    el._hlsV = el.querySelector('video[data-hls]'); watchFps(el._hlsV);
    // Playing, and this camera's video ran out (its footage didn't arrive
    // in time): it says so on the picture until it's caught up.
    for (const v of [el._hlsV, ...el._vids]) {
      v.addEventListener('waiting', () => { if (tl.playing && v === activeVideo(el)) { clearTimeout(el._stallT); el._stallT = setTimeout(() => { if (tl.playing && v === activeVideo(el) && v.readyState < 3) el.classList.add('stalled'); }, 500); } });
      for (const ev of ['playing', 'canplaythrough', 'pause', 'emptied']) v.addEventListener(ev, () => { clearTimeout(el._stallT); el.classList.remove('stalled'); });
    }
    // The continuous player is shown once it has the picture (until then
    // the last picture stays).
    for (const ev of ['seeked', 'loadeddata', 'playing', 'canplay'])
      el._hlsV.addEventListener(ev, () => { if (el._mode === 'hls' && el._hlsV.readyState >= 2 && !el._hlsV.seeking) showHls(el); });
    el._active = 0;
    el._tc = dataSaver;
    // Files of a stream this browser can't show (no picture, or an error):
    // that stream is converted from then on (just that one).
    const fallback = (v) => {
      const u = v.dataset.url || ''; if (!u || u.endsWith('#tc') || !convertedUrl(u)) return;
      const key = c.camera + '|' + fileStream(c, u);
      if (noNativePlayback.has(key)) return;
      if (!markNoNative(key)) return;
      el._vids.forEach(x => delete x.dataset.url); tlSync(true);
    };
    for (const v of el._vids) {
      v.addEventListener('error', () => { if (formatError(v)) fallback(v); });
      v.addEventListener('loadeddata', () => { if (v.videoWidth === 0) fallback(v); });
    }
    box.appendChild(el);
  }
  if (tl.solo && !tl.data.some(c => c.camera === tl.solo)) tl.solo = null;
  tlSolo(tl.solo);
}
// ---------- Continuous playback (HLS) ----------
// Each camera's recordings are played as one stream (the server indexes
// the pieces of every file, see hls.rs): only the part needed is fetched,
// the player buffers ahead, and it goes from one file to the next without
// a break. The file-by-file players are kept for HD alert clips, converted
// playback, browsers that can't play the stream, and files the server can't
// index. Never as a stand-in for the stream: a fragmented recording played as
// a file has no index the browser can use, so finding a moment in it meant
// reading it through (hundreds of MB for one click).
let hlsLib;  // undefined: not loaded yet; 0: loading; false: not usable
let hlsLoaded;  // settles once it's known (loaded or not usable)
function hlsReady() {
  if (hlsLib === undefined) {
    hlsLib = 0;
    hlsLoaded = new Promise(done => {
      const sc = document.createElement('script'); sc.src = 'hls.min.js';
      // (Either way, the cameras waiting for it carry on: with the stream, or as files.)
      sc.onload = () => { hlsLib = window.Hls && Hls.isSupported() ? Hls : false; done(); if (page === 'recordings') tlSync(true); };
      sc.onerror = () => { hlsLib = false; done(); if (page === 'recordings') tlSync(true); };
      document.head.appendChild(sc);
    });
  }
  return hlsLib || null;
}
// The video player for Recordings (a script, no footage) is fetched while
// the page is idle, so Recordings opens without waiting for it.
setTimeout(() => (window.requestIdleCallback || ((f) => setTimeout(f, 0)))(() => { if (!dataSaver) hlsReady(); }), 4000);
// A playlist covers half an hour either side: a recent one is asked for
// again every few seconds, for every camera (1½ hours either side made
// each one ~0.5 MB, most of what was downloaded).
const HLS_WIN = 30 * 60000;
// ---------- loading recordings: just ahead of the playhead ----------
// Each camera loads only a short way ahead (a browser player needs a few
// seconds to play smoothly) and keeps a little of what's been watched. It
// used to load 10 minutes ahead, which with many cameras meant hundreds of
// Mbps and gigabytes of memory; nothing is read in advance any more.
const AHEAD_SECS = 20;
function aheadSecs(el) {
  const v = el && el._hlsV; if (!v || !v.buffered) return 0;
  const t = v.currentTime;
  for (let i = 0; i < v.buffered.length; i++) if (v.buffered.start(i) <= t + 0.5 && t < v.buffered.end(i)) return v.buffered.end(i) - t;
  return 0;
}
// The fewer cameras shown, the bigger each piece fetched (each camera's
// player fetches one piece at a time): one camera alone loads much faster.
function hlsPart() {
  const n = document.querySelectorAll('#tl-videos .surface').length;
  return n <= 1 ? 30 : n <= 4 ? 15 : 8;
}
function hlsFor(el, cam) {
  if (el._h) return el._h;
  // Small holes in what's loaded (some cameras' recordings have them) are
  // stepped over by the player itself, quickly, instead of waiting.
  const ahead0 = tlAhead();
  const hls = new hlsLib({autoStartLoad: false, maxBufferLength: ahead0, maxMaxBufferLength: ahead0, maxBufferSize: 150e6, backBufferLength: 10, maxBufferHole: 2,
    highBufferWatchdogPeriod: 1, nudgeMaxRetry: 10, nudgeOffset: 0.2,
    startFragPrefetch: true, enableWorker: true, fragLoadingMaxRetry: 2, manifestLoadingMaxRetry: 2, levelLoadingMaxRetry: 2, manifestLoadingTimeOut: 60000, levelLoadingTimeOut: 60000});
  hls.attachMedia(el._hlsV);
  const h = el._h = {hls, cam, frags: [], ready: false};
  hls.on(hlsLib.Events.LEVEL_LOADED, (_, d) => {
    h.frags = d.details.fragments.map(f => ({w: f.programDateTime, d: f.duration * 1000, m: f.start}));
    // (Which files it holds: a moment in one of them that it doesn't cover has no footage.)
    h.names = new Set(d.details.fragments.map(f => { try { return decodeURIComponent(String(f.url).split('?')[0].split('/').pop()); } catch (_) { return ''; } }));
    h.loadedAt = Date.now();
    // A growing (live) playlist comes again every few seconds with the
    // newest pieces: the player carries on as it is.
    if (h.ready) return;
    h.ready = true; h.started = false;
    tlSync(true);
  });
  hls.on(hlsLib.Events.ERROR, (_, d) => {
    // (What the browser refused, for the log: its format.)
    const why = d.mimeType ? ` [${d.mimeType}]` : d.error && d.error.message ? ` [${String(d.error.message).slice(0, 150)}]` : '';
    playbackNote(cam, d.details + (d.fatal ? ' (fatal)' : '') + why, hls);
    // (Which recording it was: GAZE looks at what's in it.)
    if (d.fatal && d.frag && d.frag.url) { const n = playbackNotes.get(cam); if (n) n.file = String(d.frag.url).replace(/^.*?(media\/)/, 'media/'); }
    if (!d.fatal) return;
    console.warn('continuous playback off for', cam, d.details);
    hls.destroy(); el._h = null;
    // The browser can't take this camera's recordings as they are (their
    // picture or sound format): converted by GAZE from now on — only the
    // sound for an H.264 camera. Before, it went back and forth every
    // minute (the loaded strip filling and resetting, the picture blinking).
    if (/bufferAddCodecError|bufferAppendError|bufferIncompatibleCodecsError|manifestIncompatibleCodecsError/.test(d.details)) {
      el._tc = true; el._noHls = Date.now() + 24 * 3600e3;
      playbackNote(cam, 'its recordings play converted from now on', null);
    } else {
      // (Something passing: the stream is tried again in a few seconds,
      // the camera saying so meanwhile. Only after it failed again and
      // again does the camera play files for a minute.)
      const now = Date.now();
      el._hlsErrs = (el._hlsErrs || []).filter(t => now - t < 300000).concat(now);
      if (el._hlsErrs.length >= 3) { el._noHls = now; el._hlsErrs = []; playbackNote(cam, 'failed 3 times: files for a minute', null); }
      else el._hlsRetry = now + 5000;
    }
    leaveHls(el); tlSync(true);
  });
  return h;
}
// What went wrong while playing recordings, per camera, sent to GAZE's log
// once a minute (Settings → Logs: "playback"), to find out why a camera
// struggles: holes in its recordings, slow loading, its video format.
const playbackNotes = new Map();
function playbackNote(cam, what, hls) {
  let n = playbackNotes.get(cam);
  if (!n) { n = {counts: {}, codecs: ''}; playbackNotes.set(cam, n); }
  n.counts[what] = (n.counts[what] || 0) + 1;
  try { const l = hls && hls.levels && hls.levels[0]; if (l) n.codecs = [l.videoCodec, l.audioCodec].filter(Boolean).join(' + '); } catch (_) {}
}
setInterval(() => {
  if (!playbackNotes.size) return;
  const report = [...playbackNotes].map(([camera, n]) => ({camera, codecs: n.codecs, counts: n.counts, file: n.file || ''}));
  playbackNotes.clear();
  api('api/playback-report', {method: 'POST', json: {report, speed: tl.speed, stream: tlQ()}}).catch(() => {});
}, 60000);
function hlsLoad(h, T, stream) {
  const now = Date.now();
  // Reaching now: a growing playlist that keeps up with the recording
  // (asked again by the player every few seconds; nothing starts over).
  h.from = T - HLS_WIN; h.to = T + HLS_WIN; h.live = h.to > now;
  h.stream = stream; h.ready = false; h.frags = []; h.names = new Set(); h.reqAt = now; h.started = false; h.idle = false;
  h.hls.stopLoad();
  h.hls.loadSource(`api/hls/${enc(h.cam)}/${stream}.m3u8?from=${new Date(h.from).toISOString()}&to=${new Date(h.to).toISOString()}&part=${hlsPart()}${h.live ? '&live=true' : ''}`);
}
// Wall time → time in the stream (a moment between two files: the start of
// the next one, if it's close; null when it's not in the stream).
function hlsAt(h, W) {
  const f = h.frags; let lo = 0, hi = f.length - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (f[mid].w + f[mid].d <= W) lo = mid + 1; else if (f[mid].w > W) hi = mid - 1; else return {m: f[mid].m + (W - f[mid].w) / 1000};
  }
  const nx = f[lo];
  return nx && nx.w - W < 15000 && lo > 0 ? {m: nx.m, gap: true} : null;
}
function showHls(el) {
  el._hlsBehind = false;
  el._hlsV.style.visibility = '';
  el._vids.forEach(v => { v.style.visibility = 'hidden'; if (!v.paused) v.pause(); });
  tlApplySound();
}
function leaveHls(el, soft) {
  if (el._mode !== 'hls') return;
  el._mode = 'file';
  // Into an alert's HD clip: the stream stays on screen until the clip has
  // a picture, and keeps going underneath, to take over again without a
  // break when the alert is over.
  if (soft) { el._hlsBehind = true; return; }
  el._hlsBehind = false;
  el._hlsV.pause(); el._hlsV.style.visibility = 'hidden';
  if (el._h) { el._h.hls.stopLoad(); el._h.started = false; el._h.idle = false; }
  el._vids.forEach(v => delete v.dataset.url);  // the files load afresh at the right time
}
// A camera with nothing to show from the stream right now: a message, no player.
function hlsWait(el, text) {
  const msg = el.querySelector('.msg'); msg.textContent = text; msg.hidden = false;
  el._vids.forEach(v => { if (!v.paused) v.pause(); v.style.visibility = 'hidden'; });
  if (el._mode === 'hls' || el._hlsV.style.visibility !== 'hidden') { el._hlsV.pause(); el._hlsV.style.visibility = 'hidden'; }
  if (el._h) { el._h.hls.stopLoad(); el._h.started = false; el._h.idle = false; }
  el._mode = 'file';
}
// Load the file coming up (an alert's HD clip) in the spare player, set
// to the moment it starts, so switching to it is instant.
function tlPreload(el, c, from) {
  const nx = segAt(c, from);
  if (!nx || nx.kind !== 'clip') return;
  const other = el._vids[1 - el._active];
  const at = Math.max(0, (from - new Date(nx.start).getTime()) / 1000);
  // HD this browser can't show: converted, started at that moment.
  if (el._tc || noNativePlayback.has(c.camera + '|' + streamOf(nx))) {
    if (other.dataset.url === nx.url + '#tc') return;
    other.dataset.url = nx.url + '#tc'; other._base = at; other.preload = 'auto'; other.src = convertedAt(nx.url, at);
    return;
  }
  if (other.dataset.url === nx.url) return;
  other.dataset.url = nx.url; other.preload = 'auto'; other.src = nx.url;
  other.addEventListener('loadedmetadata', () => { other.currentTime = at; }, {once: true});
}
// Play camera `el` at tl.T with the continuous stream; false: play the file.
function tlHls(el, c, s, force) {
  const hd = tl.hd && tl.hd.camera === c.camera && tl.T >= tl.hd.from - 2000 && tl.T < tl.hd.until;
  // (Converted playback is for files this browser can't play, e.g. H.265
  // HD clips: the stream is tried for the rest; it says if it can't.)
  if (s.kind === 'clip' && !hd && hlsReady() && !(el._noHls && Date.now() - el._noHls < 60000)) { leaveHls(el, true); return false; }
  // The stream player is still loading (a moment, on opening the page; it
  // syncs again once it's there): wait for it rather than read whole files.
  if (!hlsReady() && hlsLib === 0 && s.kind !== 'clip' && !hd && !el._tc) { el._vids.forEach(v => { if (!v.paused) v.pause(); }); return true; }
  if ((el._noHls && Date.now() - el._noHls < 60000) || s.kind === 'clip' || hd || !hlsReady()) { leaveHls(el); return false; }
  // The stream failed a moment ago: tried again shortly (see hlsFor).
  if (el._hlsRetry && Date.now() < el._hlsRetry) { hlsWait(el, 'Couldn\u2019t load this footage \u2014 trying again\u2026'); return true; }
  el._hlsRetry = 0;
  const h = hlsFor(el, c.camera), q = tlQ(c.camera), T = tl.T, now = Date.now();
  const busy = !h.ready && now - (h.reqAt || 0) < 5000;
  // A playlist for this stream and time (a new one past its ends, and
  // every so often near now, where the recording keeps growing).
  if (h.stream !== q || ((T < h.from || T > h.to) && !busy)) hlsLoad(h, T, q);
  // Playlist on its way (a moment): the picture on screen stays.
  if (!h.ready) { el._vids.forEach(v => { if (!v.paused) v.pause(); }); return true; }
  const at = hlsAt(h, T);
  if (!at) {
    // A file the stream has, but not at this moment (the timeline thought
    // it went on longer): nothing to play. A file it hasn't got (one the
    // server can't index): played as a file.
    if (h.names.has(s.name)) { hlsWait(el, noFootageMsg(c.camera)); return true; }
    leaveHls(el); return false;
  }
  el.querySelector('.msg').hidden = true;
  el._mode = 'hls';
  const v = el._hlsV;
  if (!h.started) { h.hls.startLoad(at.m); h.started = true; h.idle = false; force = true; }
  v.playbackRate = vRate();
  const far = Math.abs(v.currentTime - at.m) > tlTol();
  // Paused, with the picture shown: nothing more is loaded (not even the
  // way ahead, nor the growing playlist near now) until it plays or moves.
  if (h.idle && (tl.playing || force || far)) { h.hls.startLoad(at.m); h.idle = false; }
  if (force || far) v.currentTime = at.m;
  else if (!tl.playing && !h.idle && v.readyState >= 2 && !v.seeking) { h.hls.stopLoad(); h.idle = true; }
  // Between two files: wait at the start of the next one.
  if (tl.playing && !at.gap && v.paused) v.play().catch(() => {});
  if ((!tl.playing || at.gap) && !v.paused) v.pause();
  if (v.style.visibility === 'hidden' && v.readyState >= 2 && !v.seeking) showHls(el);
  // An alert's HD clip coming up: have it ready.
  const ahead = 6000 * Math.max(1, tl.speed);
  const nextClip = c.segments.find(x => x.kind === 'clip' && !tl.badClips.has(x.url) && segMs(x)._a > T && segMs(x)._a - T < ahead);
  if (nextClip) tlPreload(el, c, segMs(nextClip)._a + 50);
  return true;
}
// Footage in deep storage (a NAS, a slow drive) takes a while to open: its
// camera shows a spinner until the video has a picture to play. (No percentage:
// the browser only knows how much is buffered, not how much of the file there is.)
setInterval(() => {
  if (page !== 'recordings' || document.hidden) return;
  for (const el of document.querySelectorAll('#tl-videos .surface')) {
    const box = el.querySelector('.deep-load'); if (!box) continue;
    const c = tl.data.find(x => x.camera === el.dataset.cam), seg = c && tl.T != null && segAt(c, tl.T), v = activeVideo(el);
    // (Paused with a picture already on screen is loaded: a paused player often sits at "enough for this frame", not "enough to keep playing".)
    const loading = !v || el._pending != null || v.seeking || v.readyState < (v.paused ? 2 : 3);
    // Not while the timeline is being dragged: it goes away as you move and comes back when you stop on a moment.
    // Footage moved to deep storage: a plain loading spinner; "from deep storage" only when that is a NAS.
    box.hidden = !(seg && seg.archived && loading && !tl.dragging);
  }
}, 120);
const activeVideo = (el) => el._mode === 'hls' ? el._hlsV : el._vids[el._active];
// Make player `i` the active one, showing it once it has a picture (the
// other one keeps showing its last picture meanwhile).
function revealWhenReady(el, i) {
  const v = el._vids[i];
  el._active = i; el._pending = i;
  const done = () => {
    if (el._pending !== i) return; el._pending = null;
    if (el._active !== i) return;
    showVideo(el, i);
    // The player switched away from stops downloading its file (it held a
    // connection the other cameras' videos waited for).
    const old = el._vids[1 - i];
    if (old.networkState === HTMLMediaElement.NETWORK_LOADING && old.dataset.url !== (el._vids[i].dataset.url)) { old.removeAttribute('src'); old.load(); delete old.dataset.url; }
  };
  // Only with a picture: a file with sound but no picture this browser can
  // show (H.265) would cover the picture before with black.
  const pic = () => v.readyState >= 2 && !v.seeking && v.videoWidth > 0;
  const tryDone = () => { if (pic()) { stop(); done(); } };
  if (pic()) { done(); return; }
  for (const ev of ['seeked', 'loadeddata', 'playing', 'canplay', 'timeupdate']) v.addEventListener(ev, tryDone);
  const stop = () => ['seeked', 'loadeddata', 'playing', 'canplay', 'timeupdate'].forEach(ev => v.removeEventListener(ev, tryDone));
  setTimeout(() => { stop(); if (el._pending === i && pic()) done(); }, 15000);
}
function showVideo(el, i) {
  // (The stream kept going under an alert's clip isn't stopped.)
  if (el._hlsV) { el._hlsV.style.visibility = 'hidden'; if (!el._hlsV.paused && !el._hlsBehind) el._hlsV.pause(); }
  el._vids.forEach((v, j) => { v.style.visibility = j === i ? '' : 'hidden'; if (j !== i && !v.paused) v.pause(); });
  el._active = i;
  tlApplySound();
}

// ---------- sound on the Recordings timeline ----------
// Sound in Recordings: every camera starts muted (not remembered); 🔈 on a
// camera's picture turns its sound on or off, and several can play at once.
// The Sound button turns off all of them, or (when none is on) turns on the
// one shown on its own, the alert being watched, or the first.
function tlSoundCam() {
  const has = (id) => id && tl.data.some(c => c.camera === id);
  return has(tl.onlyCam) ? tl.onlyCam : tl.hd && has(tl.hd.camera) ? tl.hd.camera : (tl.data[0] || {}).camera;
}
function tlApplySound() {
  for (const id of [...tl.loud]) if (!tl.data.some(c => c.camera === id)) tl.loud.delete(id);
  // (Fast playback is noise: quiet above 4×.)
  const audible = !tl.live && tl.speed <= 4, vol = soundVolume();
  for (const el of document.querySelectorAll('#tl-videos .surface')) {
    const mine = tl.loud.has(el.dataset.cam), act = activeVideo(el);
    for (const v of [...(el._vids || []), el._hlsV].filter(Boolean)) {
      v.muted = !(audible && mine && v === act);
      v.volume = vol;
    }
    const b = el.querySelector('.tl-snd'); if (b) { b.textContent = mine ? '🔊' : '🔈'; b.classList.toggle('on', mine); }
  }
  const on = tl.loud.size > 0;
  $('tl-sound').textContent = on ? '🔊 Sound' : '🔇 Sound';
  $('tl-sound').classList.toggle('on', on);
  if ($('tl-vol') && +$('tl-vol').value !== vol) $('tl-vol').value = vol;
  // Live: the cameras' live sound.
  if (tl.live) {
    for (const id of tl.loud) if (!soundOn(id)) startSound(id);
    for (const id of [...livePlayers.keys()]) if (!tl.loud.has(id)) stopSound(id);
  }
}
$('tl-sound').onclick = () => {
  if (tl.loud.size) tl.loud.clear(); else { const c = tlSoundCam(); if (c) tl.loud.add(c); }
  tlApplySound();
};
$('tl-vol').value = soundVolume();
$('tl-vol').oninput = (e) => setSoundVolume(+e.target.value);

// ---------- Live on the Recordings tab ----------
// Every camera's live picture over its player, the playhead kept at now;
// Play, dragging or clicking the timeline goes back to the recordings.
let tlLiveTimer = null;
function tlGoLive() {
  if (tl.playing) tlPlay(false);
  document.querySelectorAll('#tl-videos video').forEach(v => v.pause());
  tl.live = true;
  for (const el of document.querySelectorAll('#tl-videos .surface')) {
    if (el._liveUn) continue;
    const box = document.createElement('div'); box.className = 'tl-livebox';
    box.innerHTML = '<img alt=""><span class="tl-livetag">● LIVE</span>';
    el.querySelector('.ov.tl').before(box);
    el._liveUn = bindLive(box.querySelector('img'), el.dataset.cam, tlQ(el.dataset.cam));
    el._liveBox = box;
    el.querySelector('.sprite').hidden = true; el.querySelector('.msg').hidden = true;
  }
  const tick = () => { tl.T = Date.now(); if (tl.T > tl.winStart + tl.zoom * 1000 * 0.95) { centerWindow(); tl.winStart = Math.min(tl.winStart, Date.now() - tl.zoom * 1000 * 0.9); drawTimeline(); } else drawHead(); document.querySelectorAll('#tl-videos .surface').forEach(el => el.querySelectorAll('.tl-t').forEach(t => tickLiveClock(t, el.dataset.cam))); };
  clearInterval(tlLiveTimer); tlLiveTimer = setInterval(tick, 1000); tick();
  $('tl-live').classList.add('live-on');
  // Live: the ● LIVE label shows (and hides again).
  $('tl-videos').classList.add('tl-is-live');
  updateSubscriptions();
  tlApplySound(); paintTlBar();
}
function tlLeaveLive() {
  if (!tl.live) return;
  tl.live = false;
  clearInterval(tlLiveTimer); tlLiveTimer = null;
  for (const el of document.querySelectorAll('#tl-videos .surface')) { if (el._liveUn) { el._liveUn(); el._liveUn = null; } if (el._liveBox) { el._liveBox.remove(); el._liveBox = null; } }
  $('tl-live').classList.remove('live-on');
  $('tl-videos').classList.remove('tl-is-live');
  if (livePlayers.size) stopSound();
  updateSubscriptions();
  tlApplySound(); paintTlBar();
}
$('tl-live').onclick = () => tl.live ? (tlLeaveLive(), tlSync(true)) : tlGoLive();
// Bars on a timeline: pieces of the same kind that follow each other (a
// recording is saved as a file every few minutes, with a second or two
// between) are drawn as one solid bar. pieces: {a, b (%), cls, live}.
function solidBars(pieces, gap, tag = 'div', base = '') {
  const runs = [];
  for (const p of pieces.slice().sort((x, y) => x.a - y.a)) {
    const r = runs[runs.length - 1];
    if (r && r.cls === p.cls && p.a - r.b <= gap) { r.b = Math.max(r.b, p.b); r.live = p.live; }
    else runs.push({...p});
  }
  return runs.map(r => `<${tag} class="${base} ${r.cls} ${r.live ? 'live' : ''}" style="left:${r.a}%;width:${Math.max(r.b - r.a, 0.15)}%"${r.live ? ' title="Recording now"' : ''}></${tag}>`).join('');
}
// Which stream a piece of footage is (older servers didn't say).
const streamOf = (s) => s.stream || (s.kind === 'sub' ? 'sub' : 'main');
// The streams there's footage of here, and the one shown: the one chosen,
// or the other when the chosen one wasn't recorded at all.
// (Kept until the timeline's files change: asked for every file while scrubbing.)
let tlStreamsMemo = null;
function tlStreams() {
  const n = tl.data.reduce((a, c) => a + c.segments.length, 0);
  if (tlStreamsMemo && tlStreamsMemo.data === tl.data && tlStreamsMemo.n === n) return tlStreamsMemo.v;
  const v = new Set(tl.data.flatMap(c => c.segments.map(streamOf)));
  tlStreamsMemo = {data: tl.data, n, v}; return v;
}
// The stream chosen above the timeline is the one that plays, on every
// camera: where it has no footage, that camera says so (the time-lapse
// while scrubbing works whichever is chosen).
// "Automatic" (the default): one camera on screen plays HD, several play
// the sub-stream (a fraction of the data each), as other recorders do. A
// camera with no footage of that stream plays the one it has.
function tlQ(cam) {
  if (tl.quality !== 'auto') return tl.quality === 'main' ? 'main' : 'sub';
  const want = tl.solo || document.querySelectorAll('#tl-videos .surface').length <= 1 ? 'main' : 'sub';
  if (!cam) return want;
  const c = tl.data.find(x => x.camera === cam);
  const has = (q) => c && c.segments.some(x => x.kind !== 'clip' && streamOf(x) === q);
  return has(want) || !has(want === 'main' ? 'sub' : 'main') ? want : (want === 'main' ? 'sub' : 'main');
}
// The stream the cameras record all the time: only the sub-stream → the
// sub-stream; only HD → HD; both → HD. (Cameras recording only alerts or
// nothing don't count.)
function recordedStream() {
  const modes = ((status && status.cameras) || []).map(c => c.record_mode);
  const main = modes.some(m => m === 'continuous' || m === 'continuous_plus_events');
  const sub = modes.some(m => m === 'continuous_sub' || m === 'sub_plus_events');
  return main ? 'main' : sub ? 'sub' : null;
}
function pickRecordedStream() {
  const q = recordedStream();
  if (!q || q === tl.quality || tl.quality === 'auto') return;
  tl.quality = q;
  const sel = $('tl-quality'); if (sel) sel.value = q;
}
// Footage drawn and played for the chosen stream: main stream = HD only
// (full-quality 24/7 recording and alert clips); sub-stream = only the
// sub-stream recording.
function tlShows(s, cam) { return tlQ(cam) === 'main' ? streamOf(s) === 'main' : streamOf(s) === 'sub'; }
const noFootageMsg = (cam) => tlQ(cam) === 'main' ? 'No main-stream (HD) recording at this time' : 'No sub-stream recording at this time';
// The stream choice shows what's recorded: a stream with no footage here
// can't be picked.
function paintQualityChoice() {
  const sel = $('tl-quality'), have = tlStreams(), q = tl.quality === 'auto' ? 'auto' : tlQ();
  for (const o of sel.options) {
    const rec = o.value === 'auto' || !have.size || have.has(o.value);
    o.disabled = false;
    o.textContent = (o.value === 'auto' ? 'Automatic' : o.value === 'main' ? 'Main stream (HD)' : 'Sub-stream') + (rec ? '' : ' — not recorded here');
  }
  sel.value = q;
  for (const el of document.querySelectorAll('#tl-videos .surface .msg'))
    el.textContent = q === 'main' && have.has('sub') ? 'No main-stream (HD) footage at this time' : 'No recorded footage at this time';
}
const segLastsCache = new WeakMap();
function segLasts(segs) {
  const h = segLastsCache.get(segs); if (h && h.n === segs.length) return h.v;
  const v = new Set(['recording', 'sub'].map(k => segs.filter(s => s.kind === k).slice(-1)[0]));
  segLastsCache.set(segs, {n: segs.length, v}); return v;
}
function segAt(c, T, force) {
  // The newest file of a camera that was recording when the timeline
  // loaded is still growing: treat it as running up to now.
  const lasts = segLasts(c.segments);
  const end = (s) => lasts.has(s) && tl.loadedAt - s._b < 90000 ? Date.now() + 5000 : s._b + 1000;
  const hit = (s) => segMs(s)._a <= T && T < end(s);
  // Normally the light stream 2 copy (opens instantly); after clicking an
  // alert, its full-quality footage until the alert is over.
  // An alert you clicked plays its full-quality clip whichever stream is
  // chosen (until the alert is over); otherwise only the chosen stream.
  const hd = tl.hd && tl.hd.camera === c.camera && T >= tl.hd.from - 2000 && T < tl.hd.until;
  const order = force === 'main' ? ['clip', 'recording', 'sub'] : force === 'sub' ? ['sub', 'recording', 'clip']
    : hd ? ['clip', 'recording', 'sub'] : tlQ(c.camera) === 'main' ? ['clip', 'recording'] : ['sub', 'recording'];
  const ok = force ? () => true : hd ? (x) => x.kind === 'clip' || tlShows(x, c.camera) : (x) => tlShows(x, c.camera);
  for (const k of order) {
    const s = c.segments.find(x => x.kind === k && ok(x) && hit(x) && !(k === 'clip' && tl.badClips.has(x.url)));
    if (s) return s;
  }
  return null;
}
// Keep the timeline current while looking at recent footage.
// While looking at a window that reaches now, new footage and its time-lapse
// keep being added, however long the page stays open.
setInterval(() => {
  if (page !== 'recordings' || rec.mode !== 'timeline' || document.hidden || tl.dragging) return;
  if (tl.winStart + tl.zoom * 1000 < Date.now() - 300000) return;
  refreshTimelineData();
}, 30000);

// A recording played as a file loads only what's needed to show and play
// it (the browser reads on as it plays); an HD alert clip, which is short,
// is loaded ahead for a seamless switch.
const filePreload = (s) => s.kind === 'clip' ? 'auto' : 'metadata';
// Keep each camera's video at the shared time `tl.T`.
function tlSync(force) {
  // While dragging only the time-lapse shows (a playlist or player that
  // loads meanwhile waits for the drop).
  if (tl.dragging) return;
  for (const el of document.querySelectorAll('#tl-videos .surface')) {
    const c = tl.data.find(x => x.camera === el.dataset.cam);
    const msg = el.querySelector('.msg');
    let v = activeVideo(el);
    // Waiting for footage from the server: the clock stops (and is red, see
    // app.css) rather than run on over a picture that isn't moving.
    if (!el.classList.contains('stalled')) el.querySelectorAll('.tl-t').forEach(t => { t.classList.remove('stalled'); t.textContent = fmtDate(new Date(tl.T), t.dataset.fmt || undefined); });
    // Hidden behind an enlarged camera: loads nothing until it's shown again.
    if (tl.solo && el.dataset.cam !== tl.solo) { if (el._mode === 'hls' || (el._h && el._h.started)) hlsWait(el, ''); el._vids.forEach(x => { if (!x.paused) x.pause(); }); continue; }
    const s = c && segAt(c, tl.T);
    if (!s) { msg.textContent = noFootageMsg(c && c.camera); msg.hidden = false; el.querySelector('.sprite').hidden = true; [...el._vids, el._hlsV].forEach(x => { x.pause(); x.style.visibility = 'hidden'; }); continue; }
    msg.hidden = true;
    // Played as one continuous stream where it can be (see tlHls).
    if (tlHls(el, c, s, force)) continue;
    v = activeVideo(el);
    const want = (tl.T - new Date(s.start).getTime()) / 1000;
    if (el._tc || noNativePlayback.has(c.camera + '|' + streamOf(s))) {
      // Converted stream (converted on the fly by GAZE): started at the
      // wanted time in the spare player and shown once it has a picture,
      // the picture before staying meanwhile; restarted when far off.
      const tc = s.url + '#tc';
      const cur = v.dataset.url === tc ? (v._base || 0) + v.currentTime : NaN;
      if (v.dataset.url !== tc || force || !(Math.abs(cur - want) <= Math.max(3, tl.speed * 2))) {
        const oi = el._pending != null ? el._pending : 1 - el._active, other = el._vids[oi];
        if (other.dataset.url !== tc || Math.abs(((other._base || 0) + other.currentTime) - want) > Math.max(3, tl.speed * 2)) {
          other.dataset.url = tc; other._base = want; other.src = convertedAt(s.url, want);
        }
        other.playbackRate = vRate();
        if (tl.playing) other.play().catch(() => {});
        if (el._pending !== oi) revealWhenReady(el, oi);
        continue;
      }
      if (el._pending == null) showVideo(el, el._active);
      v.playbackRate = vRate();
      if (tl.playing && v.paused) v.play().catch(() => {});
      if (!tl.playing && !v.paused) v.pause();
      continue;
    }
    if (v.dataset.url !== s.url) {
      // Another file: always in the other (hidden) player — usually already
      // loading, see below — and shown only once it has a picture; until
      // then the last picture of the file before stays (no black gap).
      const oi = 1 - el._active, other = el._vids[oi];
      if (other.dataset.url !== s.url) { other.dataset.url = s.url; other.preload = filePreload(s); other.src = s.url; }
      const go = () => {
        other.currentTime = Math.max(0, (tl.T - new Date(s.start).getTime()) / 1000);
        other.playbackRate = vRate();
        if (tl.playing) other.play().catch(() => {});
      };
      if (other.readyState >= 1) go(); else other.addEventListener('loadedmetadata', go, {once: true});
      revealWhenReady(el, oi);
      continue;
    }
    if (el._pending == null) showVideo(el, el._active);
    // The file still being recorded has grown since it was loaded: load it
    // again to reach the newest part.
    if (isGrowing(s) && isFinite(v.duration) && want > v.duration + 1 && !(v._reloadAt && Date.now() - v._reloadAt < 5000)) {
      v._reloadAt = Date.now();
      v.src = s.url + (s.url.includes('?') ? '&' : '?') + 'n=' + Date.now();
      v.addEventListener('loadedmetadata', () => { v.currentTime = Math.min(want, v.duration); v.playbackRate = vRate(); if (tl.playing) v.play().catch(() => {}); }, {once: true});
      continue;
    }
    if (force || Math.abs(v.currentTime - want) > tlTol()) v.currentTime = want;
    v.playbackRate = vRate();
    if (tl.playing && v.paused) v.play().catch(() => {});
    if (!tl.playing && !v.paused) v.pause();
    // The stream under an alert's clip: kept in step (out of sight), to
    // carry on from the end of the alert at once.
    if (el._hlsBehind && el._h && el._h.ready) {
      const hv = el._hlsV, at = hlsAt(el._h, tl.T);
      hv.muted = true; hv.playbackRate = vRate();
      if (at && Math.abs(hv.currentTime - at.m) > Math.max(1.5, tl.speed)) hv.currentTime = at.m;
      if (tl.playing && !at?.gap && hv.paused) hv.play().catch(() => {});
      if ((!tl.playing || at?.gap) && !hv.paused) hv.pause();
    }
    // Near the end of this file (or of the alert's HD part): load what comes
    // next in the other player, at the right moment, for a seamless switch.
    const segEnd = new Date(s.end).getTime();
    const boundary = tl.hd && tl.hd.camera === c.camera && s.kind !== 'sub' ? Math.min(segEnd, tl.hd.until) : segEnd;
    const left = (boundary - tl.T) / 1000;
    const nx = left < 10 * Math.max(1, tl.speed) && segAt(c, boundary + 100);
    const other = el._vids[1 - el._active];
    // (Back to the stream after an alert's clip: nothing to load.)
    const streamNext = nx && nx.kind !== 'clip' && el._hlsBehind;
    if (nx && !streamNext && nx.url !== s.url && other.dataset.url !== nx.url) {
      other.dataset.url = nx.url; other.preload = filePreload(nx); other.src = nx.url;
      const at = Math.max(0, (boundary - new Date(nx.start).getTime()) / 1000);
      other.addEventListener('loadedmetadata', () => { other.currentTime = at; }, {once: true});
    }
  }
  drawHead();
}

function tlLoop(ts) {
  if (!tl.playing) return;
  if (tl.last) tl.T += (ts - tl.last) * tl.speed;
  tl.last = ts;
  if (tl.T > Date.now()) { tl.T = Date.now(); }
  // Scroll the window along.
  // (Only while the playhead is in view: moved away with ◀ ▶, it stays put.)
  const winEnd = tl.winStart + tl.zoom * 1000;
  if (tl.T > winEnd - tl.zoom * 100 && tl.T <= winEnd + 2000) { tl.winStart = tl.T - tl.zoom * 1000 * 0.1; drawTimeline(); }
  if (!tl.syncAt || ts - tl.syncAt > 400) { tl.syncAt = ts; tlSync(false); } else drawHead();
  requestAnimationFrame(tlLoop);
}
// Pausing or playing: each camera's picture is held as a still on top of
// the video until the video has drawn its next frame. (Browsers, with many
// videos on the graphics card, can drop a paused or just-started video's
// picture for a moment: it blinked black.)
function holdPictures() {
  for (const el of document.querySelectorAll('#tl-videos .surface')) {
    const v = activeVideo(el);
    if (!v || v.readyState < 2 || !v.videoWidth || v.style.visibility === 'hidden') continue;
    let c = el.querySelector(':scope > canvas.hold');
    if (!c) { c = document.createElement('canvas'); c.className = 'hold'; v.after(c); }
    try {
      c.width = v.videoWidth; c.height = v.videoHeight;
      c.getContext('2d').drawImage(v, 0, 0, c.width, c.height);
    } catch (_) { continue; }
    c.hidden = false;
    const gen = c._gen = (c._gen || 0) + 1;
    // Gone once the video shows a new frame (or after 3 s at the latest).
    const off = () => { if (c._gen === gen) c.hidden = true; };
    const later = () => { if (v.requestVideoFrameCallback) v.requestVideoFrameCallback(() => setTimeout(off, 30)); else setTimeout(off, 300); };
    if (v.paused) v.addEventListener('playing', later, {once: true}); else later();
    // Moved to another moment (a jump, a frame step): the video shows that.
    v.addEventListener('seeked', () => setTimeout(off, 30), {once: true});
    setTimeout(off, tl.playing ? 3000 : 600000);
  }
}
function tlPlay(on) {
  // From Live: play the recording from a few seconds ago.
  if (on && tl.live) { tlLeaveLive(); tl.T = Date.now() - 15000; drawHead(); }
  if (on !== tl.playing && page === 'recordings') holdPictures();
  tl.playing = on; tl.last = 0;
  $('tl-play').textContent = on ? '❚❚ Pause' : '▶ Play';
  tlSync(false);
  if (on) requestAnimationFrame(tlLoop);
}
function tlStop() { tlLeaveLive(); if (tl.playing) tlPlay(false); document.querySelectorAll('#tl-videos video').forEach(v => v.pause()); }
$('tl-play').onclick = () => tlPlay(!tl.playing);
// How far ahead footage is fetched follows the playing speed: the normal 20 s is
// only 1-2 s of real time at 8-16×, so fast playback starved. Only the fast speeds
// get more (32 s / 48 s), and it goes back to 20 s at normal speed, so nothing
// else is held in memory for long.
const tlAhead = () => tl.speed >= 32 ? 64 : tl.speed >= 16 ? 48 : tl.speed >= 8 ? 32 : AHEAD_SECS;
// Browsers play a video at most 16× as fast: at 32× it plays at 16× and jumps ahead to keep up with
// the clock (tlTol: how far behind it may fall first, half a second's worth of its own speed).
const vRate = () => Math.min(tl.speed, 16);
const tlTol = () => Math.max(0.8, vRate() * 0.5);
// The speeds offered: up to 32× with one camera on screen, 16× with two to five, 8× with more
// (every camera's footage has to be fetched and decoded that much faster). Run when the cameras shown change.
function tlSpeedLimit() {
  const n = tl.solo ? 1 : document.querySelectorAll('#tl-videos > .surface').length || 1;
  const max = n > 5 ? 8 : n === 1 ? 32 : 16, list = [1, 2, 4, 8, 16, 32].filter(x => x <= max), key = list.join();
  const opts = list.map(x => `<option value="${x}">${x}×</option>`).join('');
  for (const sel of [$('tl-speed'), ...document.querySelectorAll('#tl-videos .p-speed')]) {
    if (sel.dataset.list !== key) { sel.dataset.list = key; sel.innerHTML = opts; }
  }
  if (tl.speed > max) { tl.speed = max; tlTuneBuffer(); tlSync(false); tlApplySound(); }
  for (const sel of [$('tl-speed'), ...document.querySelectorAll('#tl-videos .p-speed')]) sel.value = tl.speed;
}
function tlTuneBuffer() {
  const ahead = tlAhead();
  for (const el of document.querySelectorAll('#tl-videos .surface')) {
    const c = el._h && el._h.hls && el._h.hls.config;
    if (c) { c.maxBufferLength = ahead; c.maxMaxBufferLength = ahead; }
  }
}
$('tl-speed').onchange = (e) => { tl.speed = +e.target.value; tlTuneBuffer(); tlSync(false); tlApplySound(); };
$('tl-quality').value = tl.quality;
// Scrubbing shows the time-lapse pictures (the video itself when time-lapse
// is switched off).
$('tl-quality').onchange = (e) => { tl.quality = e.target.value; store.set('tl-quality', tl.quality); drawTimeline(); tlSync(true); };
// + / − step the zoom (the hidden list holds the choices): in = a shorter stretch of time.
const tlZoomStep = (d) => { const z = $('tl-zoom'), i = Math.min(z.options.length - 1, Math.max(0, z.selectedIndex + d)); if (i === z.selectedIndex) return; z.selectedIndex = i; z.dispatchEvent(new Event('change')); paintTlZoomBtns(); };
function paintTlZoomBtns() { const z = $('tl-zoom'); $('tl-zout').disabled = z.selectedIndex <= 0; $('tl-zin').disabled = z.selectedIndex >= z.options.length - 1; }
$('tl-zin').onclick = () => tlZoomStep(1); $('tl-zout').onclick = () => tlZoomStep(-1);
$('tl-zoom').onchange = (e) => { paintTlZoomBtns(); tl.zoom = +e.target.value; centerWindow(); drawTimeline(); prefetchSprites(); tlExtendBack(); };
$('tl-left').onclick = () => { tl.winStart = Math.max(tlMinStart(), tl.winStart - tl.zoom * 500); drawTimeline(); prefetchSprites(); tlExtendBack(); };
$('tl-right').onclick = () => { tl.winStart += tl.zoom * 500; drawTimeline(); prefetchSprites(); };
// One frame back or forward on every camera (pauses playback).
const tlStep = (n) => {
  tlLeaveLive();
  if (tl.playing) tlPlay(false);
  const v = document.querySelector('#tl-videos .surface') && activeVideo(document.querySelector('#tl-videos .surface'));
  tl.T += n * 1000 / videoFps(v);
  drawHead(); tlSync(true);
};
$('tl-back10').onclick = () => tlStep(-1);
$('tl-fwd10').onclick = () => tlStep(1);
// Previous / next alert: played like clicking it — in full quality (main
// stream) from just before it, the other cameras carrying on as they are.
function allAlerts() { return tl.data.flatMap(c => c.events.map(e => ({cam: c.camera, t: new Date(e.start).getTime()}))).sort((a, b) => a.t - b.t); }
function tlGoAlert(a) {
  if (!a) return;
  tl.hd = {camera: a.cam, from: a.t - 3000, until: tlHdUntil(a.cam, a.t)};
  jumpTo(a.t - 3000);
}
$('tl-prev-ev').onclick = () => tlGoAlert(allAlerts().filter(a => a.t < tl.T - 4000).pop());
$('tl-next-ev').onclick = () => tlGoAlert(allAlerts().find(a => a.t > tl.T + 4000));
// Watch one alert: that camera's video large (others hidden), from just before it.
// Watch one alert: just that camera (the camera choice follows; "← All
// cameras" goes back), in full quality from just before the alert, then on
// into the light stream 2 recording without a break.
// Until when an alert at T plays in full quality: its clip, or the alert
// and 10 s after it.
function tlHdUntil(camId, T) {
  const c = tl.data.find(x => x.camera === camId);
  const e = c && c.events.find(x => Math.abs(new Date(x.start).getTime() - T) < 1000);
  const clip = c && c.segments.find(s => s.kind === 'clip' && new Date(s.start).getTime() <= T && new Date(s.end).getTime() > T);
  return clip ? new Date(clip.end).getTime() : (e ? new Date(e.end).getTime() + 10000 : T + 30000);
}
// An alert clicked on the Recordings timeline opens in the alert window, as on the Alerts page (its
// own player, details, Add to case, ◀ ▶ through the alerts of the cameras and time shown). Found by its
// id, or by its start (a marker); something that isn't an alert (motion only) plays in the timeline as before.
async function tlOpenAlert(camId, T, id) {
  const from = Math.min(T, tl.winStart ?? T) - 60000, to = Math.max(T, (tl.winStart ?? T) + tl.zoom * 1000) + 60000;
  const cams = tl.solo ? [tl.solo] : tl.data.map(c => c.camera);
  const q = new URLSearchParams({from: new Date(from).toISOString(), to: new Date(to).toISOString(), limit: 2000, cameras: (cams.length ? cams : [camId]).join(','), types: allAlertTypes().join(',')});
  let items = [];
  try { items = await api('api/recordings?' + q); } catch (e) { toast(e.message, true); }
  const it = items.find(i => i.event && i.camera === camId && (id ? i.event.id === id : Math.abs(new Date(i.event.start).getTime() - T) < 1500));
  if (!it) return tlShowEvent(camId, T);
  if (tl.playing) tlPlay(false);
  if (!rec.listItems) rec.listItems = rec.items;
  rec.items = items;
  playItem(it, null);
}
async function tlShowEvent(camId, T) {
  tl.hd = {camera: camId, from: T - 3000, until: tlHdUntil(camId, T)};
  // In full screen: stay there and play the alert in full quality on the
  // same picture (rebuilding the page would end full screen).
  const fe = document.fullscreenElement;
  if (fe && fe.closest('#tl-videos')) {
    if (fe.dataset.cam !== camId) return;
    if (tl.playing) tlPlay(false);
    jumpTo(T - 3000);
    tlPlay(true);
    return;
  }
  // Back (above the timeline) returns to exactly this view: the cameras,
  // filters, the moment shown, the zoom and where the page was scrolled.
  if (!rec.backView) rec.backView = {cameras: new Set(rec.cameras), from: rec.from, to: rec.to, today: rec.today, last24: rec.last24,
    todFrom: rec.todFrom, todTo: rec.todTo, types: new Set(rec.types), T: tl.T, winStart: tl.winStart, zoom: $('tl-zoom').value, scroll: window.scrollY, solo: tl.solo};
  if (!(rec.cameras.size === 1 && rec.cameras.has(camId))) {
    if (!rec.prevCameras) rec.prevCameras = new Set(rec.cameras);
    rec.cameras = new Set([camId]);
    renderFilters();
  }
  tl.jump = T;
  await loadTimeline();
  tlPlay(true);
}
// Click a camera's name on the timeline: show just that camera, at the same
// moment ("← Back" goes back).
function tlOnlyCamera(camId) {
  if (rec.cameras.size === 1 && rec.cameras.has(camId)) return;
  if (!rec.prevCameras) rec.prevCameras = new Set(rec.cameras);
  rec.cameras = new Set([camId]);
  if (tl.T != null) tl.jump = tl.T + 3000;
  renderFilters(); loadTimeline();
}
// Click a camera's picture on the Recordings page: the same as choosing just
// that camera in the list ("← Back" goes back to what you were doing).
// A double-click (full screen) is left alone.
(function wireQuickSelect() {
  let t = null;
  const box = $('tl-videos');
  box.addEventListener('dblclick', () => clearTimeout(t));
  box.addEventListener('click', (e) => {
    const el = e.target.closest('.surface');
    if (!el || e.target.closest('button, a, input, select, .rz, .tl-livebox') || document.fullscreenElement || tl.dragging) return;
    const id = el.dataset.cam;
    if (!id || (rec.cameras.size === 1 && rec.cameras.has(id)) || tl.solo === id) return;
    clearTimeout(t);
    t = setTimeout(() => tlOnlyCamera(id), 260);
  });
})();
async function tlBackToAll() {
  const b = rec.backView;
  if (b) {
    // Back to the view the alert was opened from, as it was.
    if (tl.playing) tlPlay(false);
    Object.assign(rec, {cameras: b.cameras, from: b.from, to: b.to, today: b.today, last24: b.last24, todFrom: b.todFrom, todTo: b.todTo, types: b.types});
    $('tl-zoom').value = b.zoom;
    tl.restore = {T: b.T, winStart: b.winStart};
    rec.backView = null; rec.prevCameras = null; tl.hd = null;
    renderFilters(); await loadTimeline();
    if (b.solo) tlSolo(b.solo);
    requestAnimationFrame(() => window.scrollTo(0, b.scroll || 0));
    return;
  }
  rec.cameras = rec.prevCameras || new Set();
  rec.prevCameras = null; tl.hd = null;
  if (tl.T != null) tl.jump = tl.T + 3000;
  renderFilters(); loadTimeline();
}
function tlSolo(camId) {
  const was = tl.solo;
  tl.solo = camId || null;
  const box = $('tl-videos');
  box.classList.toggle('solo', !!tl.solo);
  box.querySelectorAll('.surface').forEach(el => {
    el.classList.toggle('solo', el.dataset.cam === tl.solo);
    const b = el.querySelector('.solo-off'); if (b) b.hidden = el.dataset.cam !== tl.solo;
  });
  $('tl').querySelectorAll('.tl-row').forEach((r, i) => r.classList.toggle('solo', !r.classList.contains('merged') && tl.solo === (tl.data[i] || {}).camera));
  layoutSoon(); drawVTimeline();
  // (The others stop loading, and "Automatic" picks HD for the one shown.)
  if (was !== tl.solo && tl.T != null) tlSync(true);
}
function jumpTo(T) { tlLeaveLive(); tl.T = T; if (T < tl.winStart || T > tl.winStart + tl.zoom * 1000) centerWindow(); drawTimeline(); tlSync(true); }
$('tl-in').onclick = () => { tl.inT = tl.T; if (tl.outT != null && tl.outT <= tl.inT) tl.outT = null; drawTimeline(); };
$('tl-out').onclick = () => { tl.outT = tl.T; if (tl.inT == null || tl.inT >= tl.outT) tl.inT = tl.outT - 30000; drawTimeline(); };
$('tl-clear').onclick = () => { tl.inT = tl.outT = null; drawTimeline(); };
$('tl-back').onclick = tlBackToAll;
$('tl-allcams').onclick = tlAllCameras;
// Download a clip as one video. Asks which footage: HD (main stream), the
// sub-stream, or HD with the sub-stream filling the gaps (joined into one
// video; mixing the two re-encodes, which takes a while). The server makes
// it as a task (System → Tasks); this window shows how far it is, and it
// downloads when ready, even if the window was closed.
// A clip's length in words: "4 minutes 30 seconds".
const exLen = (ms) => { const t = Math.round(ms / 1000), m = Math.floor(t / 60), sec = t % 60, h = Math.floor(m / 60);
  const u = (n, w) => `${n} ${w}${n === 1 ? '' : 's'}`;
  return h ? `${u(h, 'hour')}${m % 60 ? ' ' + u(m % 60, 'minute') : ''}` : m ? `${u(m, 'minute')}${sec ? ' ' + u(sec, 'second') : ''}` : u(sec, 'second'); };
function exportVideo(camId, a, b) {
  if (a == null || b == null || b <= a) return;
  const len = b - a, c = tl.data.find(x => x.camera === camId), info = cam(camId);
  // How much of the clip each stream has (from the timeline, when it's there).
  const covered = (want) => {
    if (!c) return null;
    const iv = c.segments.filter(want).map(s => { segMs(s); return [Math.max(a, s._a), Math.min(b, s._b, Date.now())]; }).filter(x => x[1] > x[0]).sort((x, y) => x[0] - y[0]);
    let sum = 0, end = a;
    for (const [x, y] of iv) { const from = Math.max(x, end); if (y > from) { sum += y - from; end = y; } }
    return sum;
  };
  const hd = covered(s => streamOf(s) === 'main'), sub = covered(s => streamOf(s) === 'sub'), all = covered(() => true);
  const part = (ms) => ms == null ? '' : ms >= len - 1500 ? 'all of the clip' : ms < 1000 ? 'none of the clip' : `${fmtClock(ms / 1000)} of ${fmtClock(len / 1000)}`;
  const q = tlQ(camId) === 'sub' ? 'sub' : 'main';
  const opts = [
    ['main', 'Main stream (HD)', 'Full quality. Only the times recorded in HD.', hd],
    ['sub', 'Sub-stream', 'Lighter and smaller. Only the times recorded in the sub-stream.', sub],
    ['mixed', 'HD, sub-stream filling the gaps', 'HD wherever there is any, the sub-stream where there is no HD, joined into one video. If both are used it is re-encoded, which takes a while.', all],
  ];
  const dlg = document.createElement('dialog'); dlg.className = 'wn-dlg ex-dlg';
  dlg.innerHTML = `<div class="head"><h2>⇩ Download video</h2><span class="spacer"></span><button type="button" class="small" data-x>✕</button></div>
    <div class="body">
      <p class="muted" style="margin-top:0">${esc(info ? info.name : camId)} · ${esc(fmtDate(new Date(a)))} – ${esc(fmtTime(new Date(b)))}</p>
      <p class="ex-len">The video will be <b>${exLen(len)}</b> long${all != null && all < len - 1500 ? ` (recordings cover ${exLen(all)} of it)` : ''}.</p>
      <div class="ex-opts">${opts.map(([v, t, d, ms]) => `<label class="ex-opt"><input type="radio" name="ex-q" value="${v}" ${v === q ? 'checked' : ''} ${ms === 0 ? 'disabled' : ''}>
        <span><b>${t}</b>${ms != null ? ` <span class="ex-cov ${ms === 0 ? 'none' : ms >= len - 1500 ? 'full' : 'part'}">${part(ms)}</span>` : ''}<br><span class="muted small">${d}</span></span></label>`).join('')}</div>
      <div class="actions"><button type="button" data-x>Cancel</button><button type="button" class="primary" id="ex-go">⇩ Make the video</button></div>
    </div>`;
  (document.fullscreenElement || document.body).appendChild(dlg); dlg.showModal();
  // The stream chosen has nothing here: the first that has something.
  const pick = dlg.querySelector('input[name="ex-q"]:checked');
  if (!pick || pick.disabled) { const f = dlg.querySelector('input[name="ex-q"]:not(:disabled)'); if (f) f.checked = true; }
  let open = true;
  const close = () => { open = false; dlg.close(); dlg.remove(); };
  dlg.querySelectorAll('[data-x]').forEach(x => x.onclick = close);
  dlg.addEventListener('cancel', close);
  $('ex-go').onclick = async () => {
    const quality = (dlg.querySelector('input[name="ex-q"]:checked') || {}).value || 'mixed';
    $('ex-go').disabled = true; $('ex-go').textContent = 'Starting…';
    let r;
    try { r = await api('api/export', {method: 'POST', json: {camera: camId, from: new Date(a).toISOString(), to: new Date(b).toISOString(), quality}}); }
    catch (e) { $('ex-go').disabled = false; $('ex-go').textContent = '⇩ Make the video'; toast(e.message, true); return; }
    if (r.direct) { location.href = r.direct; toast('Making the video — it downloads in a moment'); close(); return; }
    dlg.querySelector('.body').innerHTML = `<p style="margin-top:0"><b id="ex-what">${r.encoding ? `Re-encoding HD and sub-stream into one video${r.gpu ? ' on the graphics card' : ''}` : 'Joining the recordings into one video'}</b></p>
      <div class="bar ex-bar"><div style="width:0%"></div></div>
      <p class="muted small" id="ex-pct">Starting…</p>
      <p class="hint">${r.encoding ? `Mixing the two streams means re-encoding the video: this takes a while${r.gpu ? '' : ' (on the processor: set up the graphics card in Settings → Hardware to make it faster)'}. It runs gently, so recording and live view carry on. ` : ''}You can close this window: it carries on (System → Tasks), downloads when it's ready, and stays in <b>System → Downloads</b> to download again.</p>
      <div class="actions"><button type="button" data-x>Close</button></div>`;
    dlg.querySelectorAll('[data-x]').forEach(x => x.onclick = close);
    const t0 = Date.now();
    const poll = async () => {
      let st;
      try { st = await api(`api/export/${enc(r.id)}`); } catch (e) { if (open) $('ex-pct').textContent = e.message; else toast(e.message, true); return; }
      if (st.state === 'failed') { if (open) { $('ex-what').textContent = 'The video could not be made'; $('ex-pct').textContent = st.error || ''; } else toast('Video not made: ' + (st.error || ''), true); return; }
      if (st.state === 'done') {
        location.href = `api/export/${enc(r.id)}?download=1`;
        if (open) { $('ex-what').textContent = 'Ready ✓ — downloading'; dlg.querySelector('.ex-bar > div').style.width = '100%'; $('ex-pct').textContent = st.name; setTimeout(() => { if (open) close(); }, 2000); }
        else toast('Video ready — downloading');
        return;
      }
      if (open) {
        const f = st.seconds ? Math.min(1, st.done / st.seconds) : 0, el = (Date.now() - t0) / 1000;
        dlg.querySelector('.ex-bar > div').style.width = (f * 100).toFixed(1) + '%';
        $('ex-pct').textContent = `${Math.round(f * 100)}% · ${fmtClock(st.done)} of ${fmtClock(st.seconds)} done` + (f > 0.03 && el > 4 ? ` · about ${fmtDur(el / f - el)} left` : '');
      }
      setTimeout(poll, 1000);
    };
    poll();
  };
}
// Every camera again (▦ All cameras, or Recordings clicked again), at the
// same moment.
function tlAllCameras() {
  rec.cameras = new Set();
  rec.prevCameras = null; rec.backView = null; tl.hd = null;
  if (tl.solo) tlSolo(null);
  if (tl.T != null) tl.jump = tl.T + 3000;
  renderFilters(); loadTimeline();
}

function selStyle(pct) {
  return `left:calc(var(--tl-label) + (100% - var(--tl-label)) * ${pct(tl.inT) / 100});width:calc((100% - var(--tl-label)) * ${(pct(tl.outT) - pct(tl.inT)) / 100})`;
}
function drawTimeline() {
  const box = $('tl'), W0 = tl.winStart, span = tl.zoom * 1000;
  const pct = (t) => ((t - W0) / span * 100);
  paintQualityChoice();
  const {axis, grid} = timeMarks(W0, span, pct);
  paintTlZoomBtns();
  box.classList.toggle('nolabel', tlMerged() && !tl.solo && tl.data.filter(x => !tl.onlyCam || x.camera === tl.onlyCam).length > 1);
  const lw = parseFloat(getComputedStyle(box).getPropertyValue('--tl-label')), lanePx = box.clientWidth - (isNaN(lw) ? 160 : lw);
  tl.groups = [];
  let rows = '';
  // In full screen: only the camera shown (more room for the picture).
  const shownCams = tl.data.filter(x => !tl.onlyCam || x.camera === tl.onlyCam);
  // Merged (the default): every camera's footage and alerts in ONE line, with
  // bigger alert pictures; the pictures above get the room the lines took.
  const mergedNow = tlMerged() && !tl.solo && shownCams.length > 1;
  if (mergedNow) {
    const pieces = [], evs = [];
    let recOn = false;
    for (const c of shownCams) {
      const shown = c.segments.filter(tlShows), lastRec = shown.filter(x => x.kind !== 'clip').slice(-1)[0];
      for (const s of shown) {
        const live = s === lastRec && isGrowing(s);
        const a = Math.max(0, pct(new Date(s.start).getTime())), b = Math.min(100, pct(live ? Date.now() : new Date(s.end).getTime()));
        if (b > 0 && a < 100 && b > a) pieces.push({a, b, cls: (streamOf(s) === 'main' ? 'clip' : 'rec') + (s.archived ? ' arch' : ''), live});
      }
      for (const e of c.events) evs.push({...e, _cam: c.camera});
      const st = cam(c.camera); if (st && st.recorder && st.recorder.state === 'recording') recOn = true;
    }
    const nEv = evs.filter(e => { const t = new Date(e.start).getTime(); return t >= W0 && t <= W0 + span; }).length;
    const lane = solidBars(pieces, 15000 / span * 100, 'div', 'seg') + evMarks(evs, pct, '', '', lanePx, tl.groups, 184);
    rows = `<div class="tl-row merged"><span class="label"><i class="dot ${recOn ? 'on' : ''}" title="${recOn ? 'Recording' : 'Not recording'}"></i><span class="nm">All cameras</span>${nEv ? `<span class="n" title="Alerts in view">${nEv}</span>` : ''}</span><div class="lanes"><div class="lane"><div class="tl-grid">${grid}</div>${lane}<div class="tl-buf"></div></div><div class="tlp" data-cam="*" title="Time-lapse previews of the cameras shown — blue: ready to scrub · striped: loading · grey: not loaded yet"></div></div></div>`;
  }
  for (const c of mergedNow ? [] : shownCams) {
    let lane = '';
    // The newest recording, still being made, reaches up to now (and shows
    // it's still being recorded).
    const shown = c.segments.filter(tlShows), lastRec = shown.filter(x => x.kind !== 'clip').slice(-1)[0], pieces = [];
    for (const s of shown) {
      const live = s === lastRec && isGrowing(s);
      const a = Math.max(0, pct(new Date(s.start).getTime())), b = Math.min(100, pct(live ? Date.now() : new Date(s.end).getTime()));
      if (b > 0 && a < 100 && b > a) pieces.push({a, b, cls: (streamOf(s) === 'main' ? 'clip' : 'rec') + (s.archived ? ' arch' : ''), live});
    }
    lane += solidBars(pieces, 15000 / span * 100, 'div', 'seg');
    // The oldest footage being deleted to keep room free on the disk.
    if (c.pruning && shown.length) {
      const a = pct(new Date(shown[0].start).getTime());
      if (a >= -2 && a < 100) lane += `<div class="prune" style="left:${Math.max(0, a)}%" title="The oldest footage is being deleted to keep room free on the disk"><span>🗑</span></div>`;
    }
    lane += evMarks(c.events, pct, `data-cam="${esc(c.camera)}"`, c.camera, lanePx, tl.groups);
    const st = cam(c.camera), recOn = !!(st && st.recorder && st.recorder.state === 'recording');
    const nEv = c.events.filter(e => { const t = new Date(e.start).getTime(); return t >= W0 && t <= W0 + span; }).length;
    rows += `<div class="tl-row"><button type="button" class="label" data-cam="${esc(c.camera)}" title="${esc(c.name)} — show just this camera"><i class="dot ${recOn ? 'on' : ''}" title="${recOn ? 'Recording' : 'Not recording'}"></i><span class="nm">${esc(c.name)}</span>${nEv ? `<span class="n" title="Alerts in view">${nEv}</span>` : ''}</button><div class="lanes"><div class="lane" data-cam="${esc(c.camera)}"><div class="tl-grid">${grid}</div>${lane}<div class="tl-buf"></div></div>
      <div class="tlp" data-cam="${esc(c.camera)}" title="Time-lapse previews — blue: ready to scrub · striped: loading · grey: not loaded yet · red: couldn't be made"></div></div></div>`;
  }
  // A clip mark shows as soon as it's set (one alone: an orange line).
  const sel = tl.inT != null && tl.outT != null ? `<div class="tl-sel" style="${selStyle(pct)}"><div class="tl-h in" title="Drag to change the clip start"></div><div class="tl-h out" title="Drag to change the clip end"></div></div>`
    // Only a start or an end so far: the same orange edge and handle as a
    // whole clip has, in the same place.
    : tl.inT != null || tl.outT != null ? `<div class="tl-sel tl-sel1 ${tl.inT != null ? 'only-in' : 'only-out'}" style="left:calc(var(--tl-label) + (100% - var(--tl-label)) * ${pct(tl.inT ?? tl.outT) / 100});width:0" title="${tl.inT != null ? 'Clip start' : 'Clip end'}"><div class="tl-h1"></div></div>` : '';
  box.innerHTML = `<div class="tl-axis">${axis}</div>${rows}${sel}<div class="tl-head" id="tl-head"><em></em></div><div class="tl-hover" id="tl-hover" hidden><em></em></div>`;
  declutterAxis(box.querySelector('.tl-axis'));
  box.querySelectorAll('.tl-row').forEach((r, i) => r.classList.toggle('solo', !r.classList.contains('merged') && tl.solo === (tl.data[i] || {}).camera));
  box.querySelectorAll('.tl-row .label[data-cam]').forEach(b => {
    b.onpointerdown = (e) => e.stopPropagation();
    b.onclick = (e) => { e.stopPropagation(); tlOnlyCamera(b.dataset.cam); };
  });
  document.querySelector('#rec-timeline .legend').innerHTML = legendHtml('tl', tl.data);
  paintPreviewStrips();
  // Clip export
  const has = tl.inT != null && tl.outT != null;
  $('tl-clear').hidden = !has;
  $('tl-case-clip').hidden = !has;
  // ← Back: to the cameras (or the view) you came from; ▦ All cameras:
  // every camera again, whenever only some are shown.
  $('tl-back').hidden = !rec.prevCameras && !rec.backView;
  $('tl-back').title = rec.backView ? 'Back to where you were before opening the alert (same cameras, filters, time and zoom)' : 'Back to the cameras you were looking at';
  $('tl-allcams').hidden = !rec.cameras.size;
  $('tl-sel-info').textContent = has ? `Clip ${fmtTime(new Date(tl.inT))} – ${fmtTime(new Date(tl.outT))} (${fmtClock((tl.outT - tl.inT) / 1000)})` : '';
  // Download the clip: one camera shown, one Download button next to Clip
  // end; several, a button per camera (each asks which stream, then makes
  // the video with its progress shown).
  const one = tl.data.length === 1;
  $('tl-export1').innerHTML = has && one ? `<button type="button" data-cam="${esc(tl.data[0].camera)}" title="Download this clip as a video">⇩ Download</button>` : '';
  $('tl-export').innerHTML = has && !one ? tl.data.map(c => `<button type="button" class="small" data-cam="${esc(c.camera)}" title="Download this camera's clip as a video">⇩ ${esc(c.name)}</button>`).join('') : '';
  for (const b of document.querySelectorAll('#tl-export1 [data-cam], #tl-export [data-cam]')) b.onclick = () => exportVideo(b.dataset.cam, tl.inT, tl.outT);
  drawHead();
  drawVTimeline();
  layoutSoon();
}
// What each camera has loaded, shown on its timeline: a light strip over
// the footage already in the browser (ready to play without waiting), and a
// moving stripe at the playhead while that camera waits for its video
// (a NAS or a busy disk can take a moment). Footage is streamed: a few
// seconds at a time, about 20 s ahead of where you're watching.
function videoWallRanges(el) {
  const out = [];
  const v = activeVideo(el); if (!v || !v.buffered) return out;
  const c = tl.data.find(x => x.camera === el.dataset.cam); if (!c) return out;
  let toWall = null;
  if (el._mode === 'hls' && el._h && el._h.frags && el._h.frags.length) {
    const fr = el._h.frags;
    toWall = (t) => {
      let f = fr[0];
      for (const x of fr) { if (x.m <= t) f = x; else break; }
      return f.w + (t - f.m) * 1000;
    };
  } else if (v.dataset.url) {
    const u = v.dataset.url.replace(/#tc$/, ''), sg = c.segments.find(x => x.url === u);
    if (sg) { const a = new Date(sg.start).getTime(), base = v.dataset.url.endsWith('#tc') ? (v._base || 0) : 0; toWall = (t) => a + (base + t) * 1000; }
  }
  if (!toWall) return out;
  for (let i = 0; i < v.buffered.length; i++) out.push([toWall(v.buffered.start(i)), toWall(v.buffered.end(i))]);
  return out;
}
function paintLoaded() {
  if (page !== 'recordings' || rec.mode !== 'timeline' || !tl.winStart || document.hidden) return;
  const span = tl.zoom * 1000, pct = (t) => (t - tl.winStart) / span * 100;
  for (const el of document.querySelectorAll('#tl-videos .surface')) {
    const vb = document.querySelector(`#vtl .vlane[data-cam="${CSS.escape(el.dataset.cam)}"] .vbuf`);
    if (vb) { let vh = ''; for (const [a, b] of videoWallRanges(el)) { const l = Math.max(0, pct(a)), r = Math.min(100, pct(b)); if (r > l) vh += `<i style="top:${l}%;height:${Math.max(.15, r - l)}%"></i>`; } if (vb._h !== vh) { vb._h = vh; vb.innerHTML = vh; } }
    // (No lane of its own when the timeline isn't split by camera: the outline below is still kept up to date.)
    const box = document.querySelector(`#tl .lane[data-cam="${CSS.escape(el.dataset.cam)}"] .tl-buf`);
    let html = '';
    for (const [a, b] of videoWallRanges(el)) {
      const l = Math.max(0, pct(a)), r = Math.min(100, pct(b));
      if (r > l) html += `<i class="ld" style="left:${l}%;width:${Math.max(.15, r - l)}%"></i>`;
    }
    // Waiting for this camera's video at the playhead.
    const v = activeVideo(el), c = tl.data.find(x => x.camera === el.dataset.cam);
    const has = !!(c && tl.T != null && segAt(c, tl.T));
    const waiting = !tl.live && !tl.dragging && has && (el._pending != null || (v && (v.seeking || v.readyState < 3) && (tl.playing || v.readyState < 2)));
    // A camera stuck waiting: footage loaded a little further on (a gap
    // in what it has) is jumped to; nothing at all for a while, and its
    // player starts again.
    if (waiting && v && el._mode === 'hls' && !v.seeking) {
      el._waitSince = el._waitSince || Date.now();
      const t = v.currentTime, wait = Date.now() - el._waitSince;
      let next = null, inside = false;
      for (let i = 0; i < v.buffered.length; i++) { const a = v.buffered.start(i), b = v.buffered.end(i); if (a <= t && t < b - 0.1) { next = null; inside = true; break; } if (a > t && a - t < 15 && next == null) next = a; }
      // Footage loaded right here, yet no picture: the browser can't show
      // this camera's video (its format). Starting the player again only
      // threw the loaded footage away and went round again; instead it
      // plays converted by GAZE (to H.264) from now on.
      if (inside && v.readyState < 2 && wait > 6000) {
        playbackNote(el.dataset.cam, 'loaded but no picture: played converted from now on', el._h && el._h.hls);
        el._tc = true; el._noHls = Date.now() + 24 * 3600e3; el._waitSince = 0;
        leaveHls(el); tlSync(true);
        continue;
      }
      if (wait > 2000 && next != null) { playbackNote(el.dataset.cam, 'jumped a gap of ' + (next - t < 1 ? '<1' : Math.round(next - t)) + ' s', el._h && el._h.hls); v.currentTime = next + 0.05; el._waitSince = Date.now(); }
      else if (!inside && wait > 8000 && el._h && !(el._restartAt && Date.now() - el._restartAt < 60000)) { el._restartAt = Date.now(); playbackNote(el.dataset.cam, 'nothing loaded for 8 s: restarted', el._h.hls); el._waitSince = Date.now(); try { el._h.hls.recoverMediaError(); } catch (_) {} el._h.ready = false; hlsLoad(el._h, tl.T, tlQ(el.dataset.cam)); }
    } else el._waitSince = 0;
    if (waiting) { const p = pct(tl.T); if (p >= 0 && p <= 100) html += `<i class="wait" style="left:${p}%" title="Loading this camera's video…"></i>`; }
    if (box && box._html !== html) { box._html = html; box.innerHTML = html; }
    // The outline: what's on the picture now. A camera whose video can't
    // keep up shows the time-lapse at that moment meanwhile (blue).
    const sp = el.querySelector('.sprite');
    if (tl.dragging) continue;
    // Fast playback outrunning the download (less than about a second and a half of real time buffered): the time-lapse
    // stands in at once, instead of waiting for the video to stop and complain.
    if (tl.playing && tl.speed >= 4 && has) {
      const vv = activeVideo(el);
      if (vv && !vv.paused && vv.buffered && vv.buffered.length) {
        let ahead = 0; for (let k = 0; k < vv.buffered.length; k++) if (vv.buffered.start(k) <= vv.currentTime + 0.3 && vv.buffered.end(k) > vv.currentTime) ahead = vv.buffered.end(k) - vv.currentTime;
        if (ahead < tl.speed * 1.5) el._starve = Date.now(); else if (el._starve && Date.now() - el._starve > 1200) el._starve = 0;
        if (el._starve && Date.now() - el._starve < 1200) el.classList.add('stalled'); else if (el.classList.contains('stalled') && vv.readyState >= 3 && ahead >= tl.speed * 1.5) el.classList.remove('stalled');
      }
    }
    if (el.classList.contains('stalled') && has && tl.playing) {
      previewOne(el, tl.T);
      continue;
    }
    if (el._stallPv && !el.classList.contains('stalled')) { el._stallPv = false; sp.hidden = true; }
    if (!has || tl.live) { srcMark(el, null); continue; }
    // (A moment's pause while the next piece arrives isn't loading: the
    // outline stays as it was for 1½ s without a picture.)
    const pic = hasPic(el);
    if (pic) el._picAt = Date.now();
    // No picture yet (opening the page, or since the slider was let go — the time-lapse picture
    // left showing meanwhile counts as loading too), or none for 1½ s: red, loading.
    const fresh = seekFresh(el);
    // (A time-lapse picture still fading out over a video that has its picture is the video: green.)
    srcMark(el, sp && !sp.hidden && !fresh && !pic ? 'tl' : pic ? 'rec' : !fresh && Date.now() - (el._picAt || 0) < 1500 && (el.classList.contains('src-hd') || el.classList.contains('src-sub')) ? (el.classList.contains('src-hd') ? 'hd' : 'sub') : 'load');
  }
}
setInterval(paintLoaded, 400);
function drawHead() {
  paintTlBar();
  drawVHead();
  const h = $('tl-head'); if (!h) return;
  const p = (tl.T - tl.winStart) / (tl.zoom * 1000);
  h.hidden = p < 0 || p > 1;
  h.style.left = `calc(var(--tl-label) + (100% - var(--tl-label)) * ${p})`;
  const em = h.querySelector('em'); if (em) em.textContent = fmtTime(new Date(tl.T));
  $('tl-time').textContent = fmtDate(new Date(tl.T));
}

// ---------- On-screen controls in full screen ----------
// A video in full screen gets the same controls on the picture as the alert
// player: Recordings — scrub bar, play, frames, alerts, speed, clip start /
// end and download, sound; a live camera — sound, push to talk (two-way
// audio), snapshot, clip start / end and download (from the recording).
// They fade while nothing moves.
// Timelines lent to a full-screen panel: [element, its place-holder].
const fsLent = [];
document.addEventListener('fullscreenchange', () => {
  // Put back what the full-screen panel borrowed — also when that picture
  // was taken off the page meanwhile (the panel then can't be found).
  if (!document.fullscreenElement) {
    for (const [el, home] of fsLent.splice(0)) {
      if (home.isConnected) { home.replaceWith(el); if (el.id === 'tl') { tl.onlyCam = null; requestAnimationFrame(drawTimeline); } else requestAnimationFrame(() => camTl.draw()); }
    }
  }
  document.querySelectorAll('.fspov').forEach(x => {
    const s = x.parentElement;
    // The Recordings timeline goes back to its place under the videos.
    const tlEl = x.querySelector('#tl');
    if (tlEl && s._tlHome) { s._tlHome.replaceWith(tlEl); s._tlHome = null; tl.onlyCam = null; requestAnimationFrame(drawTimeline); }
    const ctl = x.querySelector('#cam-tl');
    if (ctl && s._ctlHome) { s._ctlHome.replaceWith(ctl); s._ctlHome = null; requestAnimationFrame(() => camTl.draw()); }
    x.remove();
    s.classList.remove('inl-panel');
    if (!s.querySelector('.pov')) s.classList.remove('has-pov', 'pov-idle');
  });
  const fe = document.fullscreenElement;
  document.querySelectorAll('.surface.fs-panel').forEach(x => { if (x !== fe) x.classList.remove('fs-panel'); });
  // Back on the page: the camera view's timeline panel comes back.
  if (!fe) requestAnimationFrame(buildInlineBar);
  // Left the camera view opened from a grid camera in full screen: out of
  // the grid camera's full screen too.
  if (!fe && fsFromTile) { fsFromTile = false; if (location.hash.startsWith('#live/')) { location.hash = '#live'; route(); } }
  // (The alert player has its own controls; the camera view gets its
  // timeline also while it plays something back.)
  if (!fe || !fe.classList.contains('surface') || (fe.querySelector('.pov') && fe.id !== 'focus-surface')) return;
  if (fe.closest('#tl-videos')) tlFsBar(fe);
  else if (fe.classList.contains('tile') || fe.id === 'focus-surface') liveFsBar(fe, fe.dataset.id || focusId);
});
function fsIdle(el, bar) {
  let t = null;
  const wake = () => { el.classList.remove('pov-idle'); clearTimeout(t); t = setTimeout(() => { if (!bar.matches(':hover') && document.fullscreenElement === el) el.classList.add('pov-idle'); }, 2500); };
  el.addEventListener('pointermove', wake); el.addEventListener('pointerdown', wake); wake();
}
const fsClipHref = (camId, a, b) => `api/export?camera=${enc(camId)}&from=${enc(new Date(a).toISOString())}&to=${enc(new Date(b).toISOString())}`;
function tlFsBar(el) {
  const camId = el.dataset.cam, c = cam(camId) || {};
  const bar = document.createElement('div');
  bar.className = 'pov fspov tlbar tl-panel';
  bar.innerHTML = `<div class="fs-tlslot"></div>
    <div class="controls">
      <button type="button" class="p-play primary">▶</button>
      <button type="button" class="p-back" title="Back one frame">−1 frame</button><button type="button" class="p-fwd" title="Forward one frame">+1 frame</button>
      <button type="button" class="p-pev" title="Previous alert">⏮ Alert</button><button type="button" class="p-nev" title="Next alert">Alert ⏭</button>
      <button type="button" class="p-live" title="Watch this camera live now (Play or the timeline goes back to the recording)">● Live</button>
      ${c.talk && me && me.role !== 'viewer' ? '<button type="button" class="p-talk" hidden title="Hold to talk through the camera (tap to keep talking)"><span>Push to talk</span></button><button type="button" class="p-say" hidden title="Type words for the camera to say">💬 Say…</button><button type="button" class="p-siren siren-btn" hidden title="Sound the siren">🚨 Siren</button>' : ''}
      <select class="p-speed">${[...$('tl-speed').options].map(o => `<option value="${o.value}" ${+o.value === tl.speed ? 'selected' : ''}>${o.textContent}</option>`).join('')}</select>
      <span class="timecode p-time"></span><span class="spacer"></span>
      <button type="button" class="p-in" title="The clip starts here">${CLIP_IN}</button><button type="button" class="p-out" title="The clip ends here">${CLIP_OUT}</button>
      <a class="btn p-clip" hidden>⇩ Download clip</a>
      <select class="p-zoom" title="Zoom">${[...$('tl-zoom').options].map(o => `<option value="${o.value}" ${o.value === $('tl-zoom').value ? 'selected' : ''}>${o.textContent}</option>`).join('')}</select>
      <button type="button" class="p-left" title="Earlier">◀</button><button type="button" class="p-right" title="Later">▶</button>
    </div>`;
  el.appendChild(bar); el.classList.add('has-pov');
  // The Recordings timeline itself (every camera, alert pictures, the
  // time-lapse line, scrubbing) moves into the panel while in full screen.
  const tlEl = $('tl');
  tl.onlyCam = camId;
  el._tlHome = document.createComment('timeline'); tlEl.before(el._tlHome);
  fsLent.push([tlEl, el._tlHome]);
  bar.querySelector('.fs-tlslot').appendChild(tlEl);
  requestAnimationFrame(() => { drawTimeline(); drawHead(); });
  bar.querySelector('.p-zoom').onchange = (e) => { $('tl-zoom').value = e.target.value; $('tl-zoom').dispatchEvent(new Event('change')); };
  bar.querySelector('.p-left').onclick = () => $('tl-left').click();
  bar.querySelector('.p-right').onclick = () => $('tl-right').click();
  slidePanel(el, bar, () => tl.dragging);
  const q = (x) => bar.querySelector(x);
  q('.p-play').onclick = () => $('tl-play').click();
  q('.p-back').onclick = () => tlStep(-1); q('.p-fwd').onclick = () => tlStep(1);
  q('.p-pev').onclick = () => $('tl-prev-ev').click(); q('.p-nev').onclick = () => $('tl-next-ev').click();
  // Live, in this window: the camera's live picture, and its push-to-talk.
  q('.p-live').onclick = () => { tl.live ? (tlLeaveLive(), tlSync(true)) : tlGoLive(); paintTlBar(); };
  if (q('.p-talk')) setupTalkButton(c, q('.p-talk'));
  if (q('.p-say')) { const sb = q('.p-say'), hid = sb.hidden; setupSayButton(c, sb); sb.hidden = hid; }
  if (q('.p-siren')) { const sb = q('.p-siren'), hid = sb.hidden; setupSirenButton(c, sb); sb.hidden = hid; }
  q('.p-speed').onchange = (e) => { $('tl-speed').value = e.target.value; $('tl-speed').dispatchEvent(new Event('change')); };
  q('.p-in').onclick = () => $('tl-in').click(); q('.p-out').onclick = () => $('tl-out').click();
  q('.p-clip').download = '';
  paintTlBar();
}
// A full-screen panel that slides up when the mouse comes to the bottom of
// the screen (and stays while it's used), and away otherwise. Above the
// recording player's own controls when they're showing.
function slidePanel(el, bar, busy, inline = false) {
  let hideT = null;
  const place = () => { const pb = el.querySelector('.pov:not(.fspov)'); bar.style.bottom = pb && !pb.hidden && !el.classList.contains('pov-idle') ? pb.offsetHeight + 'px' : '0px'; };
  const show = (on) => { clearTimeout(hideT); place(); if (on) bar.classList.remove('away'); else { if (!busy() && !bar.matches(':hover')) bar.classList.add('away'); else hideT = setTimeout(() => show(false), 200); } };
  if (inline) {
    // On the page (not full screen): comes up when the pointer is at the
    // bottom of the picture or anywhere below it, down to the screen's edge.
    const move = (e) => {
      if (!bar.isConnected) return document.removeEventListener('pointermove', move);
      const r = el.getBoundingClientRect();
      const inX = e.clientX >= r.left && e.clientX <= r.right;
      const zone = Math.max(110, bar.offsetHeight + 30);
      show((inX && e.clientY >= Math.min(r.bottom, innerHeight) - zone) || bar.contains(e.target) || busy());
    };
    document.addEventListener('pointermove', move);
    bar.addEventListener('pointerleave', () => show(false));
    bar.classList.add('away');
    return;
  }
  el.addEventListener('pointermove', (e) => { if (document.fullscreenElement !== el) return; show(e.clientY > innerHeight - Math.max(140, bar.offsetHeight + 30) - (parseFloat(bar.style.bottom) || 0) || bar.contains(e.target) || busy()); });
  bar.addEventListener('pointerleave', () => show(false));
  show(true); hideT = setTimeout(() => { if (!bar.matches(':hover')) bar.classList.add('away'); }, 2500);
}
function paintTlBar() {
  const bar = document.querySelector('.fspov.tlbar'); if (!bar) return;
  const lv = bar.querySelector('.p-live'); if (lv) { lv.classList.toggle('live-on', !!tl.live); lv.textContent = tl.live ? '● Live — back to recording' : '● Live'; }
  const tk = bar.querySelector('.p-talk'); if (tk) tk.hidden = !tl.live;
  const sy = bar.querySelector('.p-say'); if (sy) sy.hidden = !tl.live;
  const sr = bar.querySelector('.p-siren'); if (sr) sr.hidden = !tl.live;
  bar.querySelector('.p-time').textContent = fmtDate(new Date(tl.T));
  bar.querySelector('.p-play').textContent = tl.playing ? '❚❚' : '▶';
  const z = bar.querySelector('.p-zoom'); if (z && z.value !== $('tl-zoom').value) z.value = $('tl-zoom').value;
  const has = tl.inT != null && tl.outT != null, clip = bar.querySelector('.p-clip');
  clip.hidden = !has;
  if (has) {
    clip.href = fsClipHref(bar.parentElement.dataset.cam, tl.inT, tl.outT);
    clip.onclick = (e) => { e.preventDefault(); exportVideo(bar.parentElement.dataset.cam, tl.inT, tl.outT); };
    clip.textContent = `⇩ Download clip (${fmtClock((tl.outT - tl.inT) / 1000)})`;
  }
}
function liveFsBar(el, camId, inline = false) {
  const c = cam(camId); if (!c) return;
  const bar = document.createElement('div');
  const inView = el.id === 'focus-surface';
  bar.className = 'pov fspov livebar' + (inView ? ' tl-panel' : '');
  // Two sets of buttons in the camera view: live (snapshot, talk) and, while
  // something recorded plays, the player's (its own bar is hidden: one
  // toolbar for everything).
  bar.innerHTML = `${inView ? '<div class="fs-tlslot"></div>' : ''}<div class="controls">
      <span class="p-live live-only">● LIVE</span>
      <span class="play-only"><button type="button" class="p-pplay primary">❚❚</button></span>
      <button type="button" class="p-pback play-only" title="Back one frame">−1 frame</button><button type="button" class="p-pfwd play-only" title="Forward one frame">+1 frame</button>
      <select class="p-pspeed play-only">${[0.5, 1, 2, 4, 8, 16].map(x => `<option value="${x}" ${x === 1 ? 'selected' : ''}>${x}×</option>`).join('')}</select>
      <span class="timecode p-time"></span><span class="spacer"></span>
      ${c.talk && me && me.role !== 'viewer' ? '<button type="button" class="p-talk live-only" title="Hold to talk through the camera (tap to keep talking)"><span>Push to talk</span></button><button type="button" class="p-say live-only" title="Type words for the camera to say">💬 Say…</button><button type="button" class="p-siren siren-btn live-only" title="Sound the siren">🚨 Siren</button>' : ''}
      <button type="button" class="p-stream live-only"></button>
      <a class="btn p-snap live-only" title="Save a full-quality picture">📷 Snapshot</a>
      <button type="button" class="p-in" title="The clip starts here">${CLIP_IN}</button><button type="button" class="p-out" title="The clip ends here">${CLIP_OUT}</button>
      <a class="btn p-clip" hidden>⇩ Download clip</a>
      <a class="btn p-file play-only" title="Download the whole recording file">⇩ File</a>
      ${inView ? `<button type="button" class="p-golive play-only" title="Back to the live picture">● Back to live</button>
      <select class="p-zoom" title="Zoom">${[...$('ctl-zoom').options].map(o => `<option value="${o.value}" ${o.value === $('ctl-zoom').value ? 'selected' : ''}>${o.textContent}</option>`).join('')}</select>
      <button type="button" class="p-left" title="Earlier">◀</button><button type="button" class="p-right" title="Later">▶</button>` : ''}
    </div>`;
  el.appendChild(bar); el.classList.add('has-pov');
  const q = (x) => bar.querySelector(x);
  const playing = () => inView && !!focusPlayback && !!focusPlayer;
  const pq = (x) => focusPlayer && focusPlayer.box.querySelector(x);
  if (inView) {
    el.classList.add('fs-panel');
    if (inline) el.classList.add('inl-panel');
    // The camera's timeline (as under the picture): drag along it to look
    // back; it plays here, in full screen.
    const ctl = $('cam-tl');
    el._ctlHome = document.createComment('camera timeline'); ctl.before(el._ctlHome);
    if (!inline) fsLent.push([ctl, el._ctlHome]);
    q('.fs-tlslot').appendChild(ctl);
    requestAnimationFrame(() => camTl.draw());
    q('.p-golive').onclick = () => stopFocusPlayback();
    q('.p-pplay').onclick = () => { const v = focusPlayer.video; v.paused ? v.play().catch(() => {}) : v.pause(); };
    q('.p-pback').onclick = () => focusPlayer.stepFrame(-1);
    q('.p-pfwd').onclick = () => focusPlayer.stepFrame(1);
    q('.p-pspeed').onchange = (e) => { const s = pq('.p-speed'); if (s) { s.value = e.target.value; s.dispatchEvent(new Event('change')); } };
    q('.p-zoom').onchange = (e) => { $('ctl-zoom').value = e.target.value; $('ctl-zoom').dispatchEvent(new Event('change')); };
    q('.p-left').onclick = () => $('ctl-left').click();
    q('.p-right').onclick = () => $('ctl-right').click();
    slidePanel(el, bar, () => !!camTl.dragging, inline);
  } else {
    fsIdle(el, bar);
  }
  const p2 = (n) => String(n).padStart(2, '0'), stamp = (d) => `${d.getFullYear()}-${p2(d.getMonth() + 1)}-${p2(d.getDate())} ${p2(d.getHours())}-${p2(d.getMinutes())}-${p2(d.getSeconds())}`;
  // Stream 1 / Stream 2 switch: shows the stream on screen (full screen
  // opens on stream 1) and flips it, here or on the picture's own button.
  const sw = q('.p-stream');
  sw.onclick = () => switchStream(inView ? $('focus-surface') : el);
  paintStreamBtns(c);
  const snap = q('.p-snap');
  snap.href = 'snapshot/' + enc(camId);
  snap.onclick = () => { snap.download = `${c.name} ${stamp(new Date())}.jpg`; };
  if (q('.p-talk')) setupTalkButton(c, q('.p-talk'));
  if (q('.p-say')) { const sb = q('.p-say'), hid = sb.hidden; setupSayButton(c, sb); sb.hidden = hid; }
  if (q('.p-siren')) { const sb = q('.p-siren'), hid = sb.hidden; setupSirenButton(c, sb); sb.hidden = hid; }
  // Clip marks: of what's playing (the player's), or of the live picture
  // (from the recording, between the marks).
  let a = null, b = null;
  const clip = q('.p-clip');
  const paintClip = () => {
    if (playing()) {
      const pc = pq('.p-clip'); clip.hidden = !pc || pc.hidden;
      if (!clip.hidden) { clip.textContent = pc.textContent; }
      q('.p-in').classList.toggle('on', focusPlayer.inT != null && focusPlayer.outT == null);
      return;
    }
    clip.hidden = !(a && b);
    if (a && b) { clip.href = fsClipHref(camId, a, b); clip.textContent = `⇩ Download clip (${fmtClock((b - a) / 1000)})`; }
    q('.p-in').classList.toggle('on', !!a && !b);
  };
  q('.p-in').onclick = () => { if (playing()) { pq('.p-in').click(); return paintClip(); } a = Date.now(); b = null; paintClip(); toast(`Clip start marked — press ${CLIP_OUT} to finish it`); };
  q('.p-out').onclick = () => { if (playing()) { pq('.p-out').click(); return paintClip(); } if (!a) a = Date.now() - 30000; b = Date.now(); paintClip(); };
  clip.onclick = (e) => { e.preventDefault(); if (playing()) focusPlayer.downloadClip(); else exportVideo(camId, a, b); };
  const refresh = () => {
    const pl = playing();
    bar.classList.toggle('playing', pl);
    if (pl) {
      const t = pq('.p-time'); q('.p-time').textContent = t ? t.textContent : '';
      q('.p-pplay').textContent = focusPlayer.video.paused ? '▶' : '❚❚';
      const f = pq('.p-dl'); if (f) q('.p-file').href = f.href;
    } else q('.p-time').textContent = fmtDate(new Date());
    paintClip();
  };
  const tick = setInterval(() => { if (!bar.isConnected) return clearInterval(tick); refresh(); }, 400);
  refresh();
}
// The camera view (not full screen): its timeline is a panel over the bottom
// of the picture that comes up with the pointer, as in full screen.
function dropInlineBar() {
  const surf = $('focus-surface'); if (!surf) return;
  const bar = surf.querySelector(':scope > .fspov');
  if (!bar || !surf.classList.contains('inl-panel')) return;
  const ctl = bar.querySelector('#cam-tl');
  if (ctl && surf._ctlHome) { surf._ctlHome.replaceWith(ctl); surf._ctlHome = null; }
  bar.remove(); surf.classList.remove('inl-panel', 'fs-panel', 'has-pov');
}
function buildInlineBar() {
  const surf = $('focus-surface');
  if (!surf || document.fullscreenElement || !focusId || $('live-focus').hidden) return;
  if (surf.classList.contains('inl-panel') && surf.dataset.inlCam === focusId) return;
  dropInlineBar();
  if (surf.querySelector(':scope > .fspov')) return;
  surf.dataset.inlCam = focusId;
  liveFsBar(surf, focusId, true);
}
// The clip buttons, named the same on every player and timeline.
const CLIP_IN = '[ Clip start', CLIP_OUT = 'Clip end ]';
// A grid camera shown full screen as its camera view: leaving full screen
// goes back to the grid.
let fsFromTile = false;

// The alert marker of the timeline row under the pointer that is nearest
// to it (within 8 px), or null: markers can be a few pixels wide and close
// together, so the pointer doesn't have to be exactly on one.
function markAt(e) {
  const el = document.elementFromPoint(e.clientX, e.clientY);
  const row = el && (el.closest('#tl .tl-row') || el.closest('#ctl-lane'));
  if (!row) return null;
  let best = null, score = Infinity;
  for (const m of row.querySelectorAll('.ev')) {
    const r = m.getBoundingClientRect();
    if (e.clientY < r.top - 6 || e.clientY > r.bottom + 6) continue;
    const d = e.clientX < r.left ? r.left - e.clientX : e.clientX > r.right ? e.clientX - r.right : 0;
    if (d > 8) continue;
    const sc = d * 1000 + Math.abs((r.left + r.right) / 2 - e.clientX);
    if (sc < score) { score = sc; best = m; }
  }
  return best;
}
// ---- Moving along the timeline without limit ----
// The timeline's data covers rec.from … rec.to (the date filter). Moving back past
// its start loads the days before it (a day at a time, or more when zoomed out),
// without touching the playhead, the pictures or the window: scrolling just keeps
// going back. It stops where two such steps in a row find no footage at all.
const TL_BACK_MIN = 864e5;
function tlBackChunk() { return Math.max(TL_BACK_MIN, tl.zoom * 3000); }
// The furthest the window may go back right now: to the start of what is loaded, plus a step of the next chunk (loaded as it is approached).
function tlMinStart() { return tl.floor != null ? tl.floor : rec.from.getTime() - tlBackChunk(); }
let tlExtending = false;
async function tlExtendBack() {
  if (tlExtending || tl.floor != null || tl.winStart == null) return;
  tlExtending = true;
  try {
    while (tl.floor == null && tl.winStart < rec.from.getTime() + tl.zoom * 500 && page === 'recordings') {
      const old = rec.from.getTime(), key = tlKey(), from = new Date(old - tlBackChunk());
      const q = new URLSearchParams({from: from.toISOString(), to: new Date(Math.max(rec.to.getTime(), Date.now())).toISOString()});
      if (rec.cameras.size) q.set('cameras', [...rec.cameras].join(','));
      const d = await api('api/timeline?' + q);
      if (tlKey() !== key) return;  // the filters changed meanwhile
      const earlier = d.some(c => c.segments.some(x => Date.parse(x.start) < old) || c.events.some(e => Date.parse(e.start) < old));
      tl.emptySteps = earlier ? 0 : (tl.emptySteps || 0) + 1;
      if (tl.emptySteps >= 2) { tl.floor = old; break; }
      tl.data = d; tl.loadedAt = tl.fullAt = Date.now(); tlNoteServer(d);
      rec.from = from; rec.last24 = false; rec.today = false; tl.key = tlKey();
      renderFilters(); drawTimeline(); prefetchSprites();
    }
  } catch (e) { /* tried again at the next move */ }
  finally { tlExtending = false; }
}
// While the window slides (dragging past an edge, the wheel, ◀ ▶): drawn once per screen
// frame, and only the part that is shown (the vertical timeline doesn't rebuild the
// horizontal one under it, which was most of the work of each frame).
let slideQ = 0;
function slideDraw() {
  if (slideQ) return;
  slideQ = requestAnimationFrame(() => {
    slideQ = 0;
    const v = $('vtl');
    if (v && !v.hidden) drawVTimeline(); else drawTimeline();
    tlExtendBack();
  });
}
// Scrubbing the timeline shows sprite previews on every camera.
(function wireTimeline() {
  const box = $('tl');
  let drag = false, was = false;
  const tAt = (e) => {
    const lane = box.querySelector('.lane'); if (!lane) return null;
    const r = lane.getBoundingClientRect();
    return tl.winStart + Math.min(Math.max((e.clientX - r.left) / r.width, 0), 1) * tl.zoom * 1000;
  };
  let handle = null;
  // Dragging up to (or past) either end of the timeline slides it along, so
  // you can keep going back (or forward up to now) without letting go —
  // slowly at the edge, faster the further out you go.
  const EDGE = 32;
  let lastX = null, edgeRaf = 0;
  const edgeStep = () => {
    edgeRaf = 0;
    if (!drag || lastX == null) return;
    const lane = box.querySelector('.lane'); if (!lane) return;
    const r = lane.getBoundingClientRect(), span = tl.zoom * 1000;
    const out = lastX < r.left + EDGE ? lastX - (r.left + EDGE) : lastX > r.right - EDGE ? lastX - (r.right - EDGE) : 0;
    if (!out) return;
    // Up to 4× at a pointer well past the edge: about two thirds of the view
    // a second at the edge itself.
    const speed = Math.sign(out) * Math.min(Math.abs(out) / EDGE, 4);
    const min = Math.min(tl.winStart, tlMinStart()), max = Math.max(tl.winStart, Date.now() - span * 0.95);
    // (By the clock, not by frames: the same speed whatever the screen's rate, and no jump after a slow frame.)
    const now = performance.now(), dt = Math.min(50, now - (edgeStep.t || now)); edgeStep.t = now;
    const ws = Math.max(min, Math.min(max, tl.winStart + speed * span * 0.00072 * dt));
    if (ws !== tl.winStart) {
      tl.winStart = ws;
      tl.T = Math.min(ws + Math.min(Math.max((lastX - r.left) / r.width, 0), 1) * span, Date.now());
      slideDraw(); previewSoon(); knownPreviewsSoon();
    }
    edgeRaf = requestAnimationFrame(edgeStep);
  };
  const edgeWatch = (e) => { lastX = e.clientX; if (drag && !edgeRaf) edgeRaf = requestAnimationFrame(edgeStep); };
  box.addEventListener('pointerdown', (e) => {
    // Clip start / end handles: drag to change the clip.
    const hd = e.target.closest('.tl-h');
    if (hd) { e.preventDefault(); handle = hd.classList.contains('in') ? 'in' : 'out'; box.setPointerCapture(e.pointerId); return; }
    // An alert picture: watch it, or choose among a stack of them.
    const pic = e.target.closest('.evt');
    if (pic) {
      e.preventDefault();
      const g = tl.groups[+pic.dataset.g];
      if (g.evs.length === 1) tlOpenAlert(g.cam, new Date(g.evs[0].start).getTime(), g.evs[0].id);
      else openAlertPicker(pic, g, (ev) => tlOpenAlert(g.cam, new Date(ev.start).getTime(), ev.id));
      return;
    }
    // An alert marker or symbol (the nearest to the pointer, see below):
    // watch that alert on that camera.
    const mark = markAt(e);
    if (mark) { e.preventDefault(); tlOpenAlert(mark.dataset.cam, +mark.dataset.t); return; }
    const t = tAt(e); if (t == null || e.clientX < box.querySelector('.lane').getBoundingClientRect().left) return;
    tlLeaveLive();
    drag = true; tl.dragging = true; was = tl.playing; if (was) tlPlay(false);
    box.setPointerCapture(e.pointerId);
    tl.T = t; drawHead(); previewAll();
  });
  // Highlight the alert marker the pointer is on (or a few pixels from),
  // so close markers are easy to pick.
  let hot = null;
  const setHot = (m) => { if (hot === m) return; if (hot) hot.classList.remove('hot'); hot = m; if (hot) hot.classList.add('hot'); box.style.cursor = hot ? 'pointer' : ''; };
  const hov = () => $('tl-hover');
  box.addEventListener('pointerleave', () => { setHot(null); if (hov()) hov().hidden = true; });
  box.addEventListener('pointermove', (e) => {
    if (!drag && !handle) setHot(markAt(e));
    // A guide line with the time under the pointer.
    const g = hov(), lane = box.querySelector('.lane'); if (!g || !lane) return;
    const r = lane.getBoundingClientRect(), p = (e.clientX - r.left) / r.width;
    g.hidden = drag || p < 0 || p > 1;
    if (!g.hidden) { g.style.left = `calc(var(--tl-label) + (100% - var(--tl-label)) * ${p})`; g.querySelector('em').textContent = fmtTime(new Date(tl.winStart + p * tl.zoom * 1000)); }
  });
  box.addEventListener('pointermove', (e) => {
    if (handle) {
      const t = Math.min(tAt(e), Date.now());
      if (handle === 'in') tl.inT = Math.min(t, tl.outT - 1000); else tl.outT = Math.max(t, tl.inT + 1000);
      const pct = (x) => ((x - tl.winStart) / (tl.zoom * 1000) * 100);
      const sel = box.querySelector('.tl-sel'); if (sel) sel.style.cssText = selStyle(pct);
      $('tl-sel-info').textContent = `Clip ${fmtTime(new Date(tl.inT))} – ${fmtTime(new Date(tl.outT))} (${fmtClock((tl.outT - tl.inT) / 1000)})`;
      // Show the picture at the handle while dragging.
      tl.T = handle === 'in' ? tl.inT : tl.outT; drawHead(); previewSoon();
      return;
    }
    if (!drag) return; tl.T = Math.min(tAt(e), Date.now()); drawHead(); previewSoon(); edgeWatch(e);
  });
  const end = () => {
    if (handle) { handle = null; drawTimeline(); tlSync(true); hideSpritesWhenReady(); return; }
    if (!drag) return; drag = false; tl.dragging = false; srcSeeked();
    cancelAnimationFrame(edgeRaf); edgeRaf = 0; lastX = null;
    document.querySelectorAll('#tl-videos video').forEach(v => { v._want = null; });
    // Let go: the videos come first. Dragging asked for the time-lapse of
    // every file passed over (each can take a while to make), and those
    // requests held the browser's few connections to the NVR, so the
    // videos waited for them. They're dropped, and loading the time-lapse
    // carries on once the videos show.
    cutSpriteDownloads();
    tlSync(true); if (was) tlPlay(true);
    hideSpritesWhenReady().then(() => { if (page === 'recordings' && !tl.dragging) prefetchSprites(); });
  };
  box.addEventListener('pointerup', end); box.addEventListener('pointercancel', end);
})();


// ---------- Recordings: the timeline down the side ----------
// The same time line as along the bottom, but vertical and with every
// camera's footage and alerts merged into one lane, beside the pictures
// (which then get the room the rows took). Time runs downwards: the latest
// at the bottom. Drag, click, scroll the wheel to move through the day.
// (Along the bottom by default: the setting was renamed in 1.7.45 so that
// everyone starts there again; the button still switches.)
const tlVertical = () => store.get('tl-vertical2', false) === true && innerWidth > 900;
function applyTlOrient() {
  const v = tlVertical();
  $('rec-timeline').classList.toggle('vert', v);
  $('vtl').hidden = !v;
  // The top bar: above the timeline on the right when it runs down the side, else above the pictures.
  if (v) $('vtl-col').prepend($('tl-top')); else if ($('tl-top').parentElement !== $('rec-timeline')) $('rec-timeline').insertBefore($('tl-top'), $('tl-videos'));
  $('tl-orient').textContent = store.get('tl-vertical2', false) === true ? '⇄ Horizontal' : '⇅ Vertical';
  $('tl-vmerge').textContent = tlMerged() ? '▥ By camera' : '▮ Merge cameras';
  layoutSoon();
  if (v && tl.winStart != null) drawVTimeline();
}
$('tl-vmerge').onclick = () => { store.set('tl-merge', !tlMerged()); applyTlOrient(); if (tl.winStart != null) drawTimeline(); };
$('tl-orient').onclick = () => { store.set('tl-vertical2', store.get('tl-vertical2', false) !== true); applyTlOrient(); };
window.addEventListener('resize', () => { applyTlOrient(); });
// Bars down a lane: footage runs of one kind joined when close; what is
// being recorded now is drawn on its own.
function vBars(pieces, gap) {
  const runs = [];
  for (const p of pieces.filter(x => !x.live).sort((x, y) => x.a - y.a)) {
    const r = runs[runs.length - 1];
    if (r && r.cls === p.cls && p.a - r.b <= gap) r.b = Math.max(r.b, p.b); else runs.push({...p});
  }
  return runs.map(r => `<div class="vseg ${r.cls}" style="top:${r.a}%;height:${Math.max(r.b - r.a, 0.15)}%"></div>`).join('')
    + pieces.filter(x => x.live).map(r => `<div class="vseg ${r.cls} live" style="top:${r.a}%;height:${Math.max(r.b - r.a, 0.15)}%" title="Recording now"></div>`).join('');
}
// How wide the vertical timeline must at least be, and how its lines are drawn.
const VGAP = 10;
function vtlGeom() {
  const cams = tl.data.filter(x => !tl.solo || x.camera === tl.solo);
  const merged = tlMerged() || cams.length < 2, lanes = merged ? 1 : cams.length;
  const LW = merged ? 48 : lanes > 10 ? 18 : lanes > 6 ? 24 : 30;
  return {merged, lanes, LW, min: 58 + lanes * (LW + 4) + 8 + (merged ? 130 : 92) + 12};
}
let lastVtlW = 0;
// Merged is the default (its own key, so an old choice of by camera doesn't keep the old default).
const tlMerged = () => store.get('tl-merge', true) !== false;
function drawVTimeline() {
  const box = $('vtl'); if (!box || box.hidden || tl.winStart == null) return;
  const W0 = tl.winStart, span = tl.zoom * 1000, pct = (t) => (t - W0) / span * 100;
  const cams = tl.data.filter(x => !tl.solo || x.camera === tl.solo);
  const merged = tlMerged() || cams.length < 2;
  const lanes = merged ? [{camera: '', name: 'All cameras', list: cams}] : cams.map(c => ({camera: c.camera, name: c.name, list: [c]}));
  // Width: time scale, a lane for each camera, and a column for alert pictures.
  // (Merged: one wide line; by camera: a narrow line each. The alert pictures take all the width left:
  // layoutTlVideos gives this panel every bit of the page the camera pictures can't use.)
  const geom = vtlGeom(), LW = geom.LW;
  const TW = Math.max(60, Math.min(420, box.clientWidth - (58 + lanes.length * (LW + 4) + 8) - 12)), TH = Math.round(TW * 9 / 16);
  box.style.setProperty('--vt-w', TW + 'px'); box.style.setProperty('--vt-h', TH + 'px');
  const HEAD = merged ? 0 : 84, H = Math.max(200, box.clientHeight - HEAD - 28);
  const gap = 15000 / span * 100;
  // Time scale: bands, gridlines, minor ticks and labels.
  const steps = [60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200, 86400].map(x => x * 1000);
  const step = steps.find(x => span / x <= Math.max(4, H / 46)) || 86400000;
  const minor = step / ([120000, 600000, 1800000, 7200000].includes(step) ? 4 : [10800000, 43200000].includes(step) ? 3 : step === 86400000 ? 4 : 5);
  let axis = '', grid = '';
  for (let t = Math.floor(W0 / step) * step; t < W0 + span; t += step) {
    if (Math.round(t / step) % 2) continue;
    const y0 = Math.max(0, pct(t)), y1 = Math.min(100, pct(t + step));
    if (y1 > y0) grid += `<b class="vband" style="top:${y0}%;height:${y1 - y0}%"></b>`;
  }
  for (let t = Math.ceil(W0 / minor) * minor; t <= W0 + span; t += minor) {
    const d = new Date(t), midnight = d.getHours() === 0 && d.getMinutes() === 0, y = pct(t);
    const major = Math.abs(t % step) < 1 || (step >= 86400000 && midnight);
    if (!major) { axis += `<i class="vmn" style="top:${y}%"></i>`; continue; }
    const hm = String(d.getHours()).padStart(2, '0') + ':' + String(d.getMinutes()).padStart(2, '0');
    axis += `<i class="vmj ${midnight ? 'day' : ''} ${d.getMinutes() === 0 ? 'hr' : ''}" style="top:${y}%"></i><span class="${d.getMinutes() === 0 ? 'hr' : ''} ${midnight ? 'day' : ''}" style="top:${y}%">${step >= 86400000 ? fmtDay(d) : hm}${midnight && step < 86400000 ? `<small>${fmtDay(d)}</small>` : ''}</span>`;
    grid += `<i class="vgl ${midnight ? 'day' : ''}" style="top:${y}%"></i>`;
  }
  tl.vgroups = [];
  let thumbs = [], laneHtml = '', heads = '';
  lanes.forEach((ln, li) => {
    const pcs = [];
    for (const c of ln.list) {
      const shown = c.segments.filter(tlShows), lastRec = shown.filter(x => x.kind !== 'clip').slice(-1)[0];
      for (const sg of shown) {
        const live = sg === lastRec && isGrowing(sg);
        const a = Math.max(0, pct(new Date(sg.start).getTime())), b = Math.min(100, pct(live ? Date.now() : new Date(sg.end).getTime()));
        if (b > a && a < 100) pcs.push({a, b, live, cls: (streamOf(sg) === 'main' ? 'clip' : 'rec') + (sg.archived ? ' arch' : '')});
      }
    }
    let evBars = '', prune = '';
    for (const c of ln.list) {
      for (const e of c.events) { const a = pct(new Date(e.start).getTime()), b = pct(new Date(e.end).getTime()); if (b >= 0 && a <= 100) evBars += `<div class="vev cat-${evCat(e)}" style="top:${Math.max(0, a)}%;height:${Math.max(0.25, Math.min(100, b) - Math.max(0, a))}%" data-cam="${esc(c.camera)}" data-t="${new Date(e.start).getTime()}" title="${esc(e.labels.length ? e.labels.map(l => l.label).join(', ') : 'motion')} · ${fmtTime(e.start)} — click to watch"></div>`; }
      const shown = c.segments.filter(tlShows);
      if (c.pruning && shown.length) { const a = pct(new Date(shown[0].start).getTime()); if (a >= -2 && a < 100) prune += `<div class="vprune" style="top:${Math.max(0, a)}%" title="The oldest footage is being deleted to keep room free on the disk">🗑</div>`; }
    }
    laneHtml += `<div class="vlane" data-cam="${esc(ln.camera)}" style="left:${58 + li * (LW + 4)}px;width:${LW}px"><div class="vtlp" data-cam="${merged ? '*' : esc(ln.camera)}" title="Time-lapse previews — blue: ready to scrub · striped: loading · grey: not loaded yet · red: couldn\u2019t be made"></div>${vBars(pcs, gap)}<div class="vbuf"></div>${evBars}${prune}</div>`;
    const c0 = ln.list[0], st = c0 && cam(c0.camera), recOn = !!(st && st.recorder && st.recorder.state === 'recording');
    heads += `<button type="button" class="vlab" ${merged ? '' : `data-cam="${esc(ln.camera)}"`} style="left:${58 + li * (LW + 4)}px;width:${LW}px" title="${esc(ln.name)}${merged ? '' : ' — show just this camera'}"><i class="dot ${recOn ? 'on' : ''}"></i><span>${esc(ln.name.length > 15 ? ln.name.slice(0, 14) + '…' : ln.name)}</span></button>`;
    for (const c of ln.list) for (const e of c.events) if (e.labels.length && e.thumb) { const y = pct(new Date(e.start).getTime()); if (y >= 0 && y <= 100) thumbs.push({y, cam: c.camera, e: {...e, _cam: c.camera}}); }
  });
  // Pictures of AI alerts down the right, as wide as the panel allows; alerts whose pictures would overlap
  // share one card (their thumbnails and how many). Kept inside the panel at both ends (a card pushed up from
  // the bottom that would then touch the one above joins it).
  thumbs.sort((x, y) => x.y - y.y);
  const cards = [];
  for (const t of thumbs) { const y = t.y / 100 * H, g = cards[cards.length - 1]; if (g && y - g.y < TH + 4) g.evs.push(t.e); else cards.push({y, evs: [t.e]}); }
  for (let i = cards.length - 1; i >= 0; i--) {
    cards[i].y = Math.max(0, Math.min(cards[i].y - TH / 2, H - TH));
    if (i < cards.length - 1 && cards[i + 1].y - cards[i].y < TH + 4) { cards[i].evs.push(...cards[i + 1].evs); cards.splice(i + 1, 1); }
  }
  let thumbHtml = '';
  for (const g of cards) {
    const e0 = g.evs[0], n = g.evs.length, gi = tl.vgroups.push({cam: e0._cam, evs: g.evs}) - 1;
    const nm = (cam(e0._cam) || {}).name || e0._cam;
    thumbHtml += `<div class="vevt cat-${evCat(e0)} ${n > 1 ? 'many' : ''}" data-g="${gi}" data-k="${esc(e0._cam + '|' + e0.id + '|' + n)}" style="top:${g.y / H * 100}%" title="${esc(nm)}">${alertTileHtml(g.evs, e0._cam)}</div>`;
  }
  const lanesW = lanes.length * (LW + 4);
  const hasIn = tl.inT != null, hasOut = tl.outT != null;
  const sel = hasIn && hasOut ? `<div class="vsel" style="top:${pct(tl.inT)}%;height:${pct(tl.outT) - pct(tl.inT)}%;left:54px;width:${lanesW + 8}px"><div class="vh in" title="Drag to change the clip start"></div><div class="vh out" title="Drag to change the clip end"></div></div>`
    : hasIn || hasOut ? `<div class="vsel vsel1" style="top:${pct(hasIn ? tl.inT : tl.outT)}%;left:54px;width:${lanesW + 8}px"><div class="vh ${hasIn ? 'in' : 'out'}"></div></div>` : '';
  const nowP = pct(Date.now());
  // The alert pictures already on screen are kept and moved (a new picture element for every frame of a
  // slide flashed and had to be decoded again), instead of being rebuilt with the rest.
  const keep = new Map([...box.querySelectorAll('.vevt[data-k]')].map(x => [x.dataset.k, x]));
  box.innerHTML = `<div class="vheads" style="height:${HEAD}px" ${merged ? 'hidden' : ''}>${heads}</div>
    <div class="vbar" id="vbar" style="top:${HEAD}px"><div class="vgrid" style="left:58px;width:${lanesW}px">${grid}</div><div class="vax">${axis}</div>${laneHtml}${sel}
      <div class="vevs" style="left:${58 + lanesW + 8}px">${thumbHtml}</div>
      ${nowP >= 0 && nowP <= 100 ? `<div class="vnow" style="top:${nowP}%;width:${lanesW + 12}px" title="Now"><em>NOW</em></div>` : ''}
      <div class="vhead" id="vhead"><em></em></div><div class="vhover" id="vhover" hidden><em></em></div></div>`;
  for (const nd of box.querySelectorAll('.vevt[data-k]')) {
    const old = keep.get(nd.dataset.k);
    if (!old) continue;
    old.style.cssText = nd.style.cssText; old.dataset.g = nd.dataset.g; old.title = nd.title;
    nd.replaceWith(old);
  }
  box.querySelectorAll('.vlab[data-cam]').forEach(b => { b.onpointerdown = (e) => e.stopPropagation(); b.onclick = (e) => { e.stopPropagation(); tlOnlyCamera(b.dataset.cam); }; });
  paintVStrips();
  drawVHead();
}
// Time-lapse readiness of each camera's footage, as a thin strip on the lane.
function paintVStrips() {
  const box = $('vtl'); if (!box || box.hidden || tl.winStart == null) return;
  const W0 = tl.winStart, span = tl.zoom * 1000, gap = 15000 / span * 100;
  const rank = ['s-none', 's-wait', 's-loading', 's-server', 's-ready'];
  const merge = (pieces) => { const runs = []; for (const p of pieces.slice().sort((x, y) => x.a - y.a)) { const r = runs[runs.length - 1]; if (r && r.cls === p.cls && p.a - r.b <= gap) r.b = Math.max(r.b, p.b); else runs.push({...p}); } return runs; };
  for (const el of box.querySelectorAll('.vtlp')) {
    let runs;
    if (el.dataset.cam === '*') {
      // All cameras in one lane (the merged view): every camera's pictures, ready ones drawn last.
      const all = tl.data.filter(x => !tl.solo || x.camera === tl.solo).flatMap(c => stripPieces(c.camera, W0, span, c.segments));
      runs = rank.flatMap(k => merge(all.filter(p => p.cls === k)));
    } else {
      const c = tl.data.find(x => x.camera === el.dataset.cam); if (!c) continue;
      runs = merge(stripPieces(c.camera, W0, span, c.segments));
    }
    el.innerHTML = runs.map(r => `<i class="${r.cls}" style="top:${r.a}%;height:${Math.max(r.b - r.a, 0.15)}%"></i>`).join('');
  }
}
function drawVHead() {
  const h = $('vhead'); if (!h) return;
  const p = (tl.T - tl.winStart) / (tl.zoom * 1000);
  h.hidden = !(p >= 0 && p <= 1);
  h.style.top = p * 100 + '%';
  const em = h.querySelector('em'); if (em) em.textContent = fmtTime(new Date(tl.T));
}
(function wireVTimeline() {
  const box = $('vtl');
  let drag = false, was = false, lastY = null, raf = 0, handle = null;
  const tAt = (e) => {
    const lane = box.querySelector('.vbar'); if (!lane) return null;
    const r = lane.getBoundingClientRect();
    return tl.winStart + Math.min(Math.max((e.clientY - r.top) / r.height, 0), 1) * tl.zoom * 1000;
  };
  // Dragging past the top or bottom slides the timeline along.
  const EDGE = 28;
  const edgeStep = () => {
    raf = 0; if (!drag || lastY == null) return;
    const bar = box.querySelector('.vbar'); if (!bar) return;
    const r = bar.getBoundingClientRect(), span = tl.zoom * 1000;
    const out = lastY < r.top + EDGE ? lastY - (r.top + EDGE) : lastY > r.bottom - EDGE ? lastY - (r.bottom - EDGE) : 0;
    if (!out) return;
    const speed = Math.sign(out) * Math.min(Math.abs(out) / EDGE, 4);
    const min = Math.min(tl.winStart, tlMinStart()), max = Math.max(tl.winStart, Date.now() - span * 0.95);
    const now = performance.now(), dt = Math.min(50, now - (edgeStep.t || now)); edgeStep.t = now;
    const ws = Math.max(min, Math.min(max, tl.winStart + speed * span * 0.00072 * dt));
    if (ws !== tl.winStart) {
      tl.winStart = ws;
      tl.T = Math.min(ws + Math.min(Math.max((lastY - r.top) / r.height, 0), 1) * span, Date.now());
      slideDraw(); previewSoon(); knownPreviewsSoon();
    }
    raf = requestAnimationFrame(edgeStep);
  };
  box.addEventListener('pointerdown', (e) => {
    // Clip start / end handles: drag to change the clip.
    const hd = e.target.closest('.vh');
    if (hd) { e.preventDefault(); handle = hd.classList.contains('in') ? 'in' : 'out'; box.setPointerCapture(e.pointerId); return; }
    const ev = e.target.closest('.vevt');
    if (ev) {
      e.preventDefault();
      const g = tl.vgroups[+ev.dataset.g]; if (!g) return;
      if (g.evs.length === 1) tlOpenAlert(g.evs[0]._cam, new Date(g.evs[0].start).getTime(), g.evs[0].id);
      else openAlertPicker(ev, g, (x) => tlOpenAlert(x._cam || g.cam, new Date(x.start).getTime(), x.id));
      return;
    }
    // An alert bar: watch that alert.
    const bar = e.target.closest('.vev');
    if (bar) { e.preventDefault(); tlOpenAlert(bar.dataset.cam, +bar.dataset.t); return; }
    const t = tAt(e); if (t == null) return;
    tlLeaveLive();
    drag = true; tl.dragging = true; was = tl.playing; if (was) tlPlay(false);
    box.setPointerCapture(e.pointerId);
    tl.T = Math.min(t, Date.now()); drawHead(); previewAll();
  });
  box.addEventListener('pointermove', (e) => {
    const bar = box.querySelector('.vbar'), g = $('vhover');
    if (bar && g) {
      const r = bar.getBoundingClientRect(), p = (e.clientY - r.top) / r.height;
      g.hidden = drag || p < 0 || p > 1;
      if (!g.hidden) { g.style.top = p * 100 + '%'; const ln = e.target.closest && e.target.closest('.vlane'); const nm = ln && ln.dataset.cam ? (cam(ln.dataset.cam) || {}).name : ''; g.querySelector('em').textContent = fmtTime(new Date(tl.winStart + p * tl.zoom * 1000)) + (nm ? ' · ' + nm : ''); }
    }
    if (handle) {
      const t = Math.min(tAt(e), Date.now());
      if (handle === 'in') tl.inT = tl.outT != null ? Math.min(t, tl.outT - 1000) : t; else tl.outT = tl.inT != null ? Math.max(t, tl.inT + 1000) : t;
      tl.T = handle === 'in' ? tl.inT : tl.outT; drawTimeline(); previewSoon();
      return;
    }
    if (!drag) return;
    tl.T = Math.min(tAt(e), Date.now()); drawHead(); previewSoon();
    lastY = e.clientY; if (!raf) raf = requestAnimationFrame(edgeStep);
  });
  box.addEventListener('pointerleave', () => { const g = $('vhover'); if (g) g.hidden = true; });
  const end = () => {
    if (handle) { handle = null; drawTimeline(); tlSync(true); hideSpritesWhenReady(); return; }
    if (!drag) return; drag = false; tl.dragging = false; srcSeeked();
    cancelAnimationFrame(raf); raf = 0; lastY = null;
    document.querySelectorAll('#tl-videos video').forEach(v => { v._want = null; });
    cutSpriteDownloads();
    drawTimeline(); tlExtendBack();
    tlSync(true); if (was) tlPlay(true);
    hideSpritesWhenReady().then(() => { if (page === 'recordings' && !tl.dragging) prefetchSprites(); });
  };
  box.addEventListener('pointerup', end); box.addEventListener('pointercancel', end);
  // The wheel moves along the timeline.
  box.addEventListener('wheel', (e) => {
    e.preventDefault();
    const span = tl.zoom * 1000, max = Math.max(tl.winStart, Date.now() - span * 0.95), min = Math.min(tl.winStart, tlMinStart());
    // (A touchpad sends many small wheel events: move by what was asked, not a fixed step each.)
    const dy = e.deltaMode === 1 ? e.deltaY * 33 : e.deltaY;
    tl.winStart = Math.max(min, Math.min(max, tl.winStart + Math.max(-1, Math.min(1, dy / 300)) * span * 0.12));
    slideDraw(); clearTimeout(slideDraw.t); slideDraw.t = setTimeout(() => { drawTimeline(); prefetchSprites(); }, 160);
  }, {passive: false});
})();


// ---------- Recordings: arranging the camera pictures ----------
// Auto picks the number of columns that makes the pictures as big as the
// room allows (the screen height left after the controls and the timeline);
// or a number of columns is chosen.
let layoutQueued = false;
function layoutSoon() { if (layoutQueued) return; layoutQueued = true; requestAnimationFrame(() => { layoutQueued = false; layoutTlVideos(); }); }
function layoutTlVideos() {
  tlSpeedLimit();
  const box = $('tl-videos'), root = $('rec-timeline');
  if (!box || !root || root.hidden || document.fullscreenElement) return;
  const els = [...box.querySelectorAll(':scope > .surface')];
  if (innerWidth <= 900 || !els.length) { box.classList.remove('fit'); box.style.gridTemplateColumns = ''; return; }
  const mode = store.get('tl-layout', 'auto'), n = tl.solo ? 1 : els.length, gap = 8;
  box.classList.add('fit');
  box.style.gridTemplateColumns = '';
  const vert = root.classList.contains('vert'), geom = vert ? vtlGeom() : null;
  // Vertical timeline: the pictures are laid out in what's left after its smallest width; whatever they
  // can't use goes to the timeline (below).
  const W = vert ? root.clientWidth - (vtlChosen() || geom.min) - VGAP : box.clientWidth; if (W < 200) return;
  // Height left for the pictures: the window, less what is above them and
  // the rest of the page (controls, timeline, key).
  let other = 0;
  // (Not the side column, nor the drag handle: it is laid over the page, as tall as all of it.)
  for (const ch of root.children) { if (ch === box || ch.id === 'vtl-col' || ch.hidden) continue; const cs = getComputedStyle(ch); if (cs.display === 'none' || cs.position === 'absolute') continue; other += ch.offsetHeight + (parseFloat(cs.marginTop) || 0) + (parseFloat(cs.marginBottom) || 0); }
  const top = box.getBoundingClientRect().top + scrollY;
  const avail = Math.max(240, innerHeight - top - other - 16);
  let best = null;
  const tryCols = mode === 'auto' ? [...Array(n).keys()].map(i => i + 1) : [Math.min(+mode || 1, n)];
  for (const c of tryCols) {
    const rows = Math.ceil(n / c);
    let cw = (W - gap * (c - 1)) / c;
    if (mode === 'auto') cw = Math.min(cw, ((avail - gap * (rows - 1)) / rows) * 16 / 9);
    cw = Math.max(cw, 180);
    const area = cw * cw * 9 / 16 * n, empty = rows * c - n;
    if (!best || area > best.area * 1.001 || (Math.abs(area - best.area) < best.area * 0.001 && empty < best.empty)) best = {c, cw, area, empty};
  }
  box.style.gridTemplateColumns = `repeat(${best.c}, ${Math.floor(best.cw)}px)`;
  if (vert) {
    const used = best.c * Math.floor(best.cw) + gap * (best.c - 1);
    // A width chosen with the handle wins (the pictures were laid out in what it leaves, above).
    const panel = vtlChosen() || Math.max(geom.min, Math.min(760, Math.floor(root.clientWidth - used - VGAP)));
    root.style.setProperty('--vtl-w', panel + 'px');
    if (panel !== lastVtlW) { lastVtlW = panel; requestAnimationFrame(() => drawVTimeline()); }
  }
}
// The side timeline's width chosen with the handle between it and the pictures (0: automatic), kept
// within what leaves the pictures at least 200 px.
function vtlChosen() {
  const w = +store.get('tl-vside-w', 0), root = $('rec-timeline'); if (!w || !root) return 0;
  return Math.round(Math.max(vtlGeom().min, Math.min(w, root.clientWidth - 200 - VGAP)));
}
(() => {
  const h = $('vtl-split'); let drag = false;
  h.addEventListener('pointerdown', (e) => { e.preventDefault(); drag = true; h.classList.add('on'); h.setPointerCapture(e.pointerId); });
  h.addEventListener('pointermove', (e) => {
    if (!drag) return;
    const r = $('rec-timeline').getBoundingClientRect();
    store.set('tl-vside-w', Math.round(r.right - e.clientX - 5)); layoutSoon();
  });
  const end = () => { if (!drag) return; drag = false; h.classList.remove('on'); store.set('tl-vside-w', vtlChosen()); layoutSoon(); };
  h.addEventListener('pointerup', end); h.addEventListener('pointercancel', end);
  h.addEventListener('dblclick', () => { store.set('tl-vside-w', 0); layoutSoon(); });
})();
$('tl-layout').value = store.get('tl-layout', 'auto');
$('tl-layout').onchange = () => { store.set('tl-layout', val('tl-layout')); layoutTlVideos(); };
window.addEventListener('resize', layoutSoon);

// The file still being recorded keeps growing: ask for its newer preview
// every half minute (the old one stays in use meanwhile).
const isGrowing = (seg) => Date.now() - new Date(seg.end).getTime() < 120000;
// A file's start and end in ms (worked out once: scrubbing asks often).
function segMs(x) { if (x._a == null) { x._a = Date.parse(x.start); x._b = Date.parse(x.end); } return x; }
// Under each camera's lane: which parts of the time-lapse are in this
// browser's memory (filled blue line: instant to scrub), or only on the
// server (fainter: its pictures arrive as they're needed).
function paintPreviewStrips() {
  const W0 = tl.winStart, span = tl.zoom * 1000, pct = (t) => (t - W0) / span * 100;
  for (const el of document.querySelectorAll('#tl .tlp')) {
    if (el.dataset.cam === '*') {
      // All cameras in one row: every camera's pictures, ready ones on top.
      const rank = ['s-none', 's-wait', 's-loading', 's-server', 's-ready'];
      const all = tl.data.filter(x => !tl.onlyCam || x.camera === tl.onlyCam).flatMap(c => stripPieces(c.camera, W0, span, c.segments));
      el.innerHTML = rank.map(k => solidBars(all.filter(p => p.cls === k), 15000 / span * 100, 'i')).join('');
      continue;
    }
    const c = tl.data.find(x => x.camera === el.dataset.cam); if (!c) continue;
    el.innerHTML = solidBars(stripPieces(c.camera, W0, span, c.segments), 15000 / span * 100, 'i');
  }
  paintVStrips();
  if (typeof camTl !== 'undefined' && page === 'live') camTl.paintStrip();
}
// The camera's time-lapse as {a, b, cls} in percent of the window: pictures in
// this browser's memory ('s-ready'), on the server and arriving ('s-server': it
// pulses while it loads from the drive or deep storage), and footage the server
// has not made pictures of yet ('s-loading': the animated stripes mean it is being generated).
function stripPieces(cam, W0, span, segs) {
  const h = [], pc = (t) => (t - W0) / span * 100, runs = scrubRuns(cam, W0, W0 + span), W1 = W0 + span;
  for (const r of runs) {
    const a = Math.max(0, pc(r.a)), b = Math.min(100, pc(r.b));
    if (b > a) h.push({a, b, cls: r.cls});
  }
  if (TIMELAPSE && segs && segs.length) {
    // The footage (the 24/7 recording, whichever file it is in), joined where it runs on.
    const foot = [];
    for (const sg of segs.filter(x => x.kind !== 'clip').map(x => segMs(x)).sort((x, y) => x._a - y._a)) {
      const a = Math.max(W0, sg._a), b = Math.min(W1, isGrowing(sg) ? Date.now() : sg._b);
      if (b <= a) continue;
      const l = foot[foot.length - 1];
      if (l && a <= l[1] + 5000) l[1] = Math.max(l[1], b); else foot.push([a, b]);
    }
    // What has pictures (a gap of up to 30 s is no gap: pictures are every few seconds).
    const have = [];
    for (const r of runs) { const l = have[have.length - 1]; if (l && r.a <= l[1] + 30000) l[1] = Math.max(l[1], r.b); else have.push([r.a, r.b]); }
    for (const [a, b] of foot) {
      let t = a;
      for (const [x, y] of have) {
        if (y <= t) continue;
        if (x >= b) break;
        if (x - t > 30000) h.push({a: Math.max(0, pc(t)), b: Math.min(100, pc(x)), cls: 's-loading'});
        t = Math.max(t, y);
      }
      if (b - t > 30000) h.push({a: Math.max(0, pc(t)), b: Math.min(100, pc(b)), cls: 's-loading'});
    }
  }
  return h.filter(p => p.b > p.a).sort((x, y) => x.a - y.a);
}
// A page arrived: its part of the blue line fills in now.
let stripsQueued = false;
function stripsSoon() { if (stripsQueued) return; stripsQueued = true; requestAnimationFrame(() => { stripsQueued = false; if (page === 'recordings' || page === 'live') paintPreviewStrips(); }); }
// While the timeline slides along (dragging past its end): the hours coming into view, asked a few times a second.
let knownSoonT = 0;
function knownPreviewsSoon() {
  if (knownSoonT) return;
  knownSoonT = setTimeout(async () => {
    knownSoonT = 0;
    const a = tl.winStart, b = a + tl.zoom * 1000;
    await Promise.all(tl.data.map(c => scrubLoad(c.camera, a, b)));
    stripsSoon();
  }, 250);
}
// The pictures of every camera in view: which hours have them, then their pages
// (nearest to the playhead first) in the background, so scrubbing is instant.
async function prefetchSprites() {
  if (!TIMELAPSE || tl.winStart == null) return;
  const gen = tl.pfGen = (tl.pfGen || 0) + 1, a = tl.winStart, b = a + tl.zoom * 1000;
  await Promise.all(tl.data.map(c => scrubLoad(c.camera, a, b)));
  if (gen !== tl.pfGen) return;
  paintPreviewStrips();
  if (tl.zoom > OV_ZOOM) for (const c of tl.data) for (let d = Math.floor(a / DAY_MS) * DAY_MS; d < b; d += DAY_MS) ovAsk(c.camera, d);
  // (Zoomed out past a day: pictures are fetched as they are hovered, not all warmed.)
  if (tl.zoom <= 86400) for (const c of tl.data) scrubWarm(c.camera, a, b, tl.T ?? (a + b) / 2);
}
// What the server has made so far is asked for again every 15 s while a timeline is shown (the newest hour keeps growing).
setInterval(() => {
  if (document.hidden) return;
  if (page === 'recordings' && rec.mode === 'timeline' && tl.winStart != null && !tl.dragging) prefetchSprites();
  else if (page === 'live' && typeof camTl !== 'undefined' && camTl.id) camTl.prefetch();
}, 15000);
// A camera's current picture as the preview (scrubbing up to now).
function liveStill(sp, cam) {
  const now = Date.now();
  if (sp._liveAt && now - sp._liveAt < 2000 && sp._liveCam === cam) return;
  sp._liveAt = now; sp._liveCam = cam; sp._want = null;
  const url = `live/${enc(cam)}/frame.jpg?t=${now}`, im = new Image();
  im.onload = () => { if (!sp._want) { sp.style.backgroundImage = `url("${url}")`; sp.style.backgroundSize = '100% 100%'; sp.style.backgroundPosition = '0 0'; } };
  im.src = url;
}
// After scrubbing: keep the preview up until the video shows the new time
// (hiding it at once showed black while the video loaded).
function hideSpritesWhenReady() {
  const all = [];
  for (const el of document.querySelectorAll('#tl-videos .surface')) {
    const sp = el.querySelector('.sprite');
    if (sp.hidden) continue;
    const gen = sp._gen = (sp._gen || 0) + 1;
    let ready; all.push(new Promise(r => ready = r));
    // Fade the time-lapse picture out over the video (no hard cut).
    const fade = () => {
      ready();
      if (sp._gen !== gen || sp.classList.contains('fading')) return;
      sp.classList.add('fading'); srcMark(el, 'rec');
      setTimeout(() => { if (sp._gen === gen) { sp.hidden = true; sp.classList.remove('fading'); } }, 220);
    };
    // Only once the video (the player that will be shown) has actually
    // drawn the picture at the new time; however long that takes to load.
    const check = () => {
      if (sp._gen !== gen) return;
      const v = activeVideo(el);
      if (el._pending == null && v.style.visibility !== 'hidden' && v.readyState >= 2 && !v.seeking) {
        if (v.requestVideoFrameCallback) { v.requestVideoFrameCallback(() => fade()); setTimeout(fade, 400); } else fade();
        return;
      }
      setTimeout(check, 60);
    };
    setTimeout(check, 60);
    setTimeout(fade, 15000);
  }
  return Promise.all(all);
}
// Pointer moves come faster than the screen redraws: show the pictures
// once per frame, for the newest position.
let previewQueued = 0;
function previewSoon() { if (previewQueued) return; previewQueued = requestAnimationFrame(() => { previewQueued = 0; if (tl.dragging || tl.T != null) previewAll(); }); }
function previewOne(el, T) {
  const c = tl.data.find(x => x.camera === el.dataset.cam), sp = el.querySelector('.sprite');
  if (!c) return;
  scrubShow(sp, c.camera, T, el.clientWidth, el.clientHeight, true).then(r => {
    if (!r || !el.classList.contains('stalled')) return;
    sp.hidden = false; el._stallPv = true; srcMark(el, 'tl');
  });
}
function previewAll() {
  // (Scrubbing: no held pictures in the way.)
  document.querySelectorAll('#tl-videos canvas.hold').forEach(c => { c._gen = (c._gen || 0) + 1; c.hidden = true; });
  for (const el of document.querySelectorAll('#tl-videos .surface')) {
    const c = tl.data.find(x => x.camera === el.dataset.cam);
    el.querySelectorAll('.tl-t').forEach(t => t.textContent = fmtDate(new Date(tl.T), t.dataset.fmt || undefined));
    const T = tl.T;
    // The time-lapse is of the 24/7 recording (the blue line), whichever
    // stream is chosen: dragging shows it even where the chosen stream (say
    // Main stream, recorded only for alerts) has no footage; letting go
    // there says so.
    // (The pictures don't depend on how the video plays: also for cameras
    // whose HD footage plays converted.)
    const s = (c && segAt(c, T)) || (tl.scrub === 'timelapse' && c && scrubFind(c.camera, T)), sp = el.querySelector('.sprite');
    if (sp.classList.contains('fading')) { sp._gen = (sp._gen || 0) + 1; sp.classList.remove('fading'); }
    { const m = el.querySelector('.msg'); m.hidden = !!s; if (!s) m.textContent = noFootageMsg(); }
    if (!s) [...el._vids, el._hlsV].forEach(x => x.style.visibility = 'hidden');
    if (!s) { sp.hidden = true; srcMark(el, null); continue; }
    // Scrubbing with the video itself (sub-stream or main stream): seek it.
    if (tl.scrub !== 'timelapse' && !el._tc) {
      const vs = segAt(c, T, tl.scrub) || s;
      sp.hidden = true; srcMark(el, 'rec');
      scrubVideo(el, vs, (T - new Date(vs.start).getTime()) / 1000);
      continue;
    }
    // The last moments (newer than the preview): the live picture.
    if (Date.now() - T < 15000) { liveStill(sp, c.camera); sp.hidden = false; srcMark(el, 'tl'); continue; }
    scrubShow(sp, c.camera, T, el.clientWidth, el.clientHeight, true).then(r => {
      // (A time-lapse picture arriving after the slider was let go only stands in while the video has no
      // picture yet, and goes when it has: it never covers a loaded video again.)
      if (!r || tl.T !== T || (!tl.dragging && hasPic(el))) return;
      sp.hidden = false; srcMark(el, 'tl');
      if (!tl.dragging) hideSpritesWhenReady();
    });
  }
}
// What a camera above the timeline is showing, as its outline: red —
// its video is loading, green — loaded (the recording; "· HD" for full
// quality), shown for 2 s and then gone, leaving the plain picture; blue —
// the time-lapse (while scrubbing, or while its video can't keep up with
// playback), which stays.
const LOADED_SHOWN_MS = 2000;
function srcMark(el, what) {
  // Just let go of the slider and no video picture yet: loading (red), even while the time-lapse picture stays up.
  if ((what === 'tl' || what === 'rec') && seekFresh(el) && !hasPic(el)) what = 'load';
  // Once loaded it stays loaded (then fades): a late time-lapse picture doesn't turn it blue again.
  // (Blue again only while scrubbing, or when fast playback outruns the video.)
  if (what === 'tl' && !tl.dragging && !el.classList.contains('stalled') && el._loadedAt && hasPic(el)) return;
  if (what === 'rec') what = recKind(el);
  const video = what === 'hd' || what === 'sub';
  if (!video) el._loadedAt = 0;
  else if (!el._loadedAt) el._loadedAt = Date.now();
  for (const k of ['tl', 'load', 'hd', 'sub']) el.classList.toggle('src-' + k, what === k);
  el.classList.toggle('src-quiet', video && Date.now() - el._loadedAt > LOADED_SHOWN_MS);
}
// The slider was let go: every camera loads again (red at once), then shows "loaded".
// (Painted once the videos have been sent to the new moment, not before: until then
// they still show the old one.)
function srcSeeked() {
  for (const el of document.querySelectorAll('#tl-videos .surface')) {
    el._seekAt = Date.now(); el._loadedAt = 0;
    // Red at once on a camera with footage there (the rest is sorted out by paintLoaded).
    const c = tl.data.find(x => x.camera === el.dataset.cam);
    if (c && tl.T != null && !tl.live && segAt(c, tl.T)) srcMark(el, 'load');
  }
  // (A time-lapse picture still queued from the last move would show again over the video as it loads.)
  if (previewQueued) { cancelAnimationFrame(previewQueued); previewQueued = 0; }
  setTimeout(paintLoaded, 0);
}
// A camera's video has a picture on screen.
function hasPic(el) {
  const v = activeVideo(el);
  return !!(v && v.readyState >= 2 && v.style.visibility !== 'hidden');
}
// The slider was let go and this camera has shown no video picture since.
function seekFresh(el) {
  return !!el._seekAt && !tl.dragging && (el._picAt || 0) < el._seekAt;
}
// The stream of the video a camera shows right now.
function recKind(el) {
  const v = activeVideo(el), c = tl.data.find(x => x.camera === el.dataset.cam);
  if (!v || !c) return null;
  if (el._mode === 'hls') return el._h && el._h.stream === 'main' ? 'hd' : 'sub';
  const u = (v.dataset.url || '').replace(/#tc$/, ''), sg = u && c.segments.find(x => x.url === u);
  return sg ? (streamOf(sg) === 'main' ? 'hd' : 'sub') : null;
}
// Seek a camera's video while scrubbing: one seek at a time, always to the
// newest wanted moment, timing how long each picture takes to show.
function scrubVideo(el, seg, at) {
  const v = activeVideo(el);
  showVideo(el, el._active);
  v._want = Math.max(0, at);
  if (!v._scrubWired) {
    v._scrubWired = true;
    v._go = () => { if (v._want == null || v.readyState < 1 || v.seeking) return; if (v.fastSeek && tl.scrub === 'main') v.fastSeek(v._want); else v.currentTime = v._want; };
    v.addEventListener('seeked', () => {
      if (v._want != null && Math.abs(v.currentTime - v._want) > 0.3) v._go();
    });
    v.addEventListener('loadedmetadata', () => v._go());
  }
  if (v.dataset.url !== seg.url) { v.pause(); v.dataset.url = seg.url; v.preload = 'auto'; v.src = seg.url; return; }
  if (!v.paused) v.pause();
  v._go();
}

// ======================================================================
// System monitor
// ======================================================================
let sysRange = 3600, sysTimer = null, sysHist = [];
// The computer's load over time: [key, name, colour, key of its peaks].
const SERIES = [
  ['cpu', 'CPU', '#4f8cff', 'cpu_max'],
  ['gpu', 'GPU', '#a78bfa', 'gpu_max'],
  ['ram', 'Memory', '#f59e0b', null],
];
// Graph lines switched off by the viewer (remembered).
const graphHidden = new Set(store.get('graph-hidden', []));

// ---------- System → Tasks ----------
const PAUSE_KINDS = [['ai', 'AI on alerts'], ['previews', 'Previews & pictures'], ['cloud', 'Cloud backup'], ['archive', 'Moving to deep storage'], ['maintenance', 'Maintenance']];
async function setPaused(kind, paused) {
  try { await api('api/jobs/pause', {method: 'POST', json: {kind, paused}}); } catch (e) { toast(e.message, true); }
  loadJobs();
}
const JOB_ICON = {ai: '🧠', download: '⬇️', export: '🎬', previews: '🖼️', cloud: '☁️', archive: '🗄️', scan: '📡', maintenance: '🛠️'};
let jobsTimer = null, showDoneJobs = false;
function fmtAgo(t) {
  const s = Math.max(0, (Date.now() - new Date(t)) / 1000);
  return s < 60 ? Math.round(s) + ' s ago' : s < 3600 ? Math.round(s / 60) + ' min ago' : Math.round(s / 3600) + ' h ago';
}
function fmtTook(a, b) {
  const s = Math.max(0, (new Date(b || Date.now()) - new Date(a)) / 1000);
  return s < 60 ? Math.round(s) + ' s' : s < 3600 ? Math.round(s / 60) + ' min' : (s / 3600).toFixed(1) + ' h';
}
async function loadJobs() {
  let r, mon = null;
  try { [r, mon] = await Promise.all([api('api/jobs'), api('api/monitor/now').catch(() => null)]); } catch (_) { return; }
  // How busy the computer is while the work runs (the whole computer and
  // GAZE's share; the graphics card when it can be read).
  const use = mon ? `<div class="job-use small"><span>CPU <b class="${loadLevel(mon.sample.cpu)}">${mon.sample.cpu.toFixed(0)}%</b> (GAZE ${mon.sample.nvr_cpu.toFixed(1)}%)</span>${mon.sample.gpu != null ? `<span>GPU <b class="${loadLevel(mon.sample.gpu)}">${mon.sample.gpu.toFixed(0)}%</b></span>` : ''}</div>` : '';
  const live = r.jobs.filter(j => !j.finished), done = r.jobs.filter(j => j.finished);
  const row = (j) => {
    const pct = j.total ? Math.min(100, 100 * j.done / j.total) : null;
    const xf = j.xfer && j.xfer[1] ? ` · ${fmtBytes(j.xfer[0])} of ${fmtBytes(j.xfer[1])}${j.rate ? ` · ${fmtBytes(j.rate)}/s` : ''}${j.total && !j.finished ? ` · ${Math.max(0, j.total - j.done)} file${j.total - j.done === 1 ? '' : 's'} to go` : ''}` : '';
    const prog = (j.bytes ? `${fmtBytes(j.done)}${j.total ? ' of ' + fmtBytes(j.total) : ''}` : j.total ? `${j.done} of ${j.total}` : j.done ? `${j.done} done` : '') + xf;
    const isPaused = (r.paused || []).includes(j.kind);
    const state = j.state === 'paused' || (isPaused && !j.finished) ? '<span class="paused-tag">⏸ paused</span>' : j.state === 'waiting' ? '<span class="muted">waiting for spare CPU</span>' : j.state === 'failed' ? '<span class="errc">failed</span>' : j.state === 'done' ? '<span class="okc">done</span>' : '<span class="spin-dot"></span>';
    return `<div class="job ${j.state}"><div class="row"><span class="ji">${JOB_ICON[j.kind] || '•'}</span><b style="flex:1">${esc(j.title)}</b>${state}${j.pausable && !j.finished && me && me.role === 'admin' ? `<button type="button" class="small job-pause" data-kind="${j.kind}" data-p="${isPaused ? 0 : 1}" title="${isPaused ? 'Carry on with this kind of work' : 'Stop this kind of work for now to lighten the load, until you resume it'}">${isPaused ? '▶ Resume' : '⏸ Pause'}</button>` : ''}</div>
      <div class="muted small">${esc(j.detail)}${prog ? ` · ${prog}` : ''} · ${j.finished ? 'took ' + fmtTook(j.started, j.finished) + ', ' + fmtAgo(j.finished) : 'running ' + fmtTook(j.started)}</div>
      ${j.error ? `<div class="errc small">${esc(j.error)}</div>` : ''}
      ${!j.finished && pct != null ? `<div class="bar"><div style="width:${pct.toFixed(1)}%"></div></div>` : ''}
      ${!j.finished ? use : ''}
      ${j.preview || (j.log && j.log.length) ? `<div class="job-more">${j.preview ? `<div class="job-pv" data-job="${j.id}" data-url="${esc(j.preview.url)}" data-cols="${j.preview.columns}" data-count="${j.preview.count}" data-tw="${j.preview.tile[0]}" data-th="${j.preview.tile[1]}" data-from="${esc(j.preview.from || '')}" data-every="${j.preview.every || 0}" title="${esc(j.preview.camera || '')}: the pictures just made"><span class="job-pv-t"></span></div>` : ''}
        ${j.log && j.log.length ? `<ol class="job-log small">${j.log.slice().reverse().map(l => `<li>${esc(l)}</li>`).join('')}</ol>` : ''}</div>` : ''}</div>`;
  };
  const target = $('set-tasks') || $('sys-tasks');
  const w = $('tasks-waiting');
  if (w && r.waiting) w.innerHTML = `<span class="wait-pill">${r.waiting.identify} waiting for faces &amp; plates</span>`;
  const pc = $('tasks-pause');
  if (pc && me && me.role === 'admin') {
    const p = r.paused || [], all = PAUSE_KINDS.every(([k]) => p.includes(k));
    pc.innerHTML = `<span class="muted">Background work (click to pause or resume):</span>` + PAUSE_KINDS.map(([k, t]) =>
      `<button type="button" class="small pause-chip ${p.includes(k) ? 'on' : ''}" data-kind="${k}" data-p="${p.includes(k) ? 0 : 1}" title="${p.includes(k) ? 'Paused — click to resume' : 'Running — click to pause'}"><i class="pdot"></i>${t}${p.includes(k) ? ' — paused' : ''}</button>`).join('') +
      `<button type="button" class="small ${all ? 'primary' : ''}" data-kind="all" data-p="${all ? 0 : 1}">${all ? '▶ Resume all' : '⏸ Pause all'}</button>` +
      (p.length ? `<div class="hint" style="width:100%">Paused work waits until you resume it (or GAZE restarts). Recording, live view and new alerts carry on as normal.</div>` : '');
  }
  target.innerHTML = (live.length ? live.map(row).join('') : '<div class="hint">Nothing running right now.</div>') +
    (done.length ? `<details class="jobs-done" ${showDoneJobs ? 'open' : ''}><summary>Finished (${done.length})</summary>${done.map(row).join('')}</details>` : '');
  const d = target.querySelector('details'); if (d) d.ontoggle = () => { showDoneJobs = d.open; };
  [target, pc].forEach(el => el && el.querySelectorAll('button[data-kind]').forEach(b => b.onclick = () => setPaused(b.dataset.kind, b.dataset.p === '1')));
}

// ---------- update notice ----------
// A bar under the header when a newer GAZE is out (admins), until updated
// or dismissed for that version.
function showUpdateBar(u) {
  const bar = $('upd-bar');
  const hide = () => { bar.classList.remove('show'); bar.hidden = true; bar.dataset.v = ''; };
  if (!u || !me || me.role !== 'admin') { hide(); return; }
  const from = esc(status.version || ''), to = esc(u.latest || '');
  const head = (title, sub, icon = '⬆') => `<div class="ub-icon">${icon}</div><div class="ub-text"><b>${title}</b><small>${sub}</small></div>`;
  const busy = ['downloading', 'installing', 'restarting'].includes(u.state);
  if (busy) {
    const pct = u.total ? Math.min(100, Math.round(u.done / u.total * 100)) : 0;
    const what = u.state === 'downloading' ? (u.total ? `Downloading… ${pct}% (${fmtBytes(u.done)} of ${fmtBytes(u.total)})` : 'Downloading…')
      : u.state === 'installing' ? 'Installing…' : 'Restarting GAZE… the page reloads by itself.';
    bar.dataset.v = 'busy';
    // A ring that fills with the download, around an arrow dropping into a tray.
    const ic = `<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><g class="ub-arrow"><path d="M12 3v11"/><path d="M7.5 9.5 12 14l4.5-4.5"/></g><path d="M5 19h14"/></svg>`;
    bar.style.setProperty('--ub-pct', (u.state === 'downloading' ? pct : 100) + '%');
    bar.innerHTML = head(`Updating to GAZE ${to}`, `<span class="ub-ver">${from} → ${to}</span> ${what}`, ic)
      + `<div class="ub-prog"><i style="width:${u.state === 'downloading' ? pct : 100}%"></i></div>`;
    bar.classList.toggle('ub-busy', true);
    bar.hidden = false; requestAnimationFrame(() => bar.classList.add('show'));
    if (u.state === 'restarting') waitForGazeRestart();
    return;
  }
  bar.classList.remove('ub-busy');
  if (!u.available || store.get('upd-dismissed', '') === u.latest) { hide(); return; }
  const key = u.latest + '|' + (u.error || '');
  if (!bar.hidden && bar.dataset.v === key) return;
  bar.dataset.v = key;
  const sub = u.error ? `<span class="ub-err">The last try didn't work: ${esc(u.error)}</span>`
    : `<span class="ub-ver">${from} → ${to}</span>`;
  bar.innerHTML = head(`GAZE ${to} is ready to install`, sub)
    + `<div class="ub-actions"><button type="button" class="primary small" id="ub-go">${u.error ? 'Try again' : 'Update now'}</button>
       <button type="button" class="small ub-later" id="ub-x" title="Hide until the next version">Later</button></div>`;
  bar.hidden = false; requestAnimationFrame(() => bar.classList.add('show'));
  $('ub-x').onclick = () => { store.set('upd-dismissed', u.latest); hide(); };
  $('ub-go').onclick = async () => {
    const go = $('ub-go'); go.disabled = true; go.textContent = 'Starting…';
    try { await api('api/update/install', {method: 'POST'}); const busy = {...u, state: 'downloading', done: 0, total: 0, error: null}; showUpdateBar(busy); paintUpdBtn(busy); }
    catch (e) { toast(e.message, true); go.disabled = false; go.textContent = 'Update now'; }
  };
}
let restartWait = null;
function waitForGazeRestart() {
  if (restartWait) return;
  restartWait = setInterval(async () => {
    try { const r = await fetch('api/update'); if (r.ok && (await r.json()).state !== 'restarting') { clearInterval(restartWait); location.reload(); } } catch (_) {}
  }, 2000);
}
// Phones: the account menu has System, Logs and the update check.
if ($('um-upd')) $('um-upd').onclick = () => { $('um-pop').hidden = true; $('upd-btn').click(); };
// The phone "More" sheet: its links close it; its buttons stand in for the header's (hidden on phones).
document.querySelectorAll('.um-more a').forEach(a => a.addEventListener('click', () => { $('um-pop').hidden = true; }));
$('um-fs').onclick = () => { $('um-pop').hidden = true; $('app-fs').click(); };
$('um-wipe').onclick = () => { $('um-pop').hidden = true; $('wipe-btn').click(); };
// After an update: once, a window saying which version is now running and
// what's new in it (from the changelog built into GAZE).
async function showWhatsNew() {
  const v = status && status.version; if (!v) return;
  const last = store.get('seen-version', '');
  store.set('seen-version', v);
  if (!last || last === v) return;
  let r; try { r = await api('api/whatsnew'); } catch (_) { return; }
  const lines = (r.text || '').split('\n').filter(l => l.trim());
  const md = (t) => esc(t).replace(/\*\*(.+?)\*\*/g, '<b>$1</b>').replace(/`(.+?)`/g, '<code>$1</code>');
  const dlg = document.createElement('dialog');
  dlg.className = 'wn-dlg';
  dlg.innerHTML = `<div class="head"><h2>🎉 You're now running GAZE ${esc(v)}</h2><span class="spacer"></span><button type="button" class="small" data-x>✕</button></div>
    <div class="body"><p class="muted" style="margin-top:0">Updated from ${esc(last)}. What's new:</p>
      ${lines.length ? `<ul>${lines.map(l => `<li>${md(l.replace(/^-\s*/, ''))}</li>`).join('')}</ul>` : '<p>Fixes and improvements.</p>'}
      <div class="actions"><button type="button" class="primary" data-x>Got it</button></div></div>`;
  document.body.appendChild(dlg);
  const close = () => { dlg.close(); dlg.remove(); };
  dlg.querySelectorAll('[data-x]').forEach(b => b.onclick = close);
  dlg.addEventListener('click', (e) => { if (e.target === dlg) close(); });
  dlg.showModal();
}
// The header's Updates button: spins while checking; while an update is
// installing, a ring fills with the download and the label says what it's
// doing; a dot when a new version is ready.
function paintUpdBtn(u) {
  const b = $('upd-btn'); if (!b) return;
  const busy = u && ['downloading', 'installing', 'restarting'].includes(u.state);
  // Downloading starts at 0% (also before the size is known); installing
  // and restarting show a full ring.
  const pct = !busy ? 0 : u.state === 'downloading' ? (u.total ? Math.min(100, Math.round(u.done / u.total * 100)) : 0) : 100;
  b.classList.toggle('busy', !!busy);
  b.classList.toggle('ready', !busy && !!(u && u.available));
  b.style.setProperty('--upd-pct', pct + '%');
  const label = b.querySelector('.upd-label');
  if (label) label.textContent = !busy ? 'Updates' : u.state === 'downloading' ? `Updating ${pct}%` : u.state === 'installing' ? 'Installing…' : 'Restarting…';
  b.title = !busy ? (u && u.available ? `GAZE ${u.latest} is ready to install` : 'Check for updates') : label ? label.textContent : 'Updating';
}
$('upd-btn').onclick = async () => {
  const b = $('upd-btn'); b.disabled = true;
  b.classList.remove('ok'); b.classList.add('checking');
  const tick = b.querySelector('.upd-tick'); if (tick) tick.remove();
  try {
    const u = await api('api/update/check', {method: 'POST'});
    if (u.available) { store.set('upd-dismissed', ''); showUpdateBar({...(status.update || {}), available: true, latest: u.latest, state: u.state, published: u.published, error: null}); }
    else {
      toast(u.latest ? `GAZE is up to date (${u.current}).` : 'No releases found yet.');
      // A green tick after the button: checked, nothing new.
      b.insertAdjacentHTML('beforeend', '<span class="upd-tick" title="Up to date">✓</span>');
      b.classList.add('ok');
      setTimeout(() => { b.classList.remove('ok'); const t = b.querySelector('.upd-tick'); if (t) t.remove(); }, 60000);
    }
  } catch (e) { toast(e.message, true); }
  b.classList.remove('checking');
  b.disabled = false;
};

// "What runs where": the graphics card or the processor, and why.
async function loadWhere() {
  const box = $('where'); if (!box) return;
  let w; try { w = await api('api/where'); } catch (e) { box.textContent = e.message; return; }
  const tag = (gpu) => gpu ? '<span class="pu gpu">GPU</span>' : '<span class="pu cpu">CPU</span>';
  const row = (gpu, what, why) => `<tr><td>${tag(gpu)}</td><td>${what}${why ? `<div class="muted small">${esc(why)}</div>` : ''}</td></tr>`;
  const v = w.video, rows = [];
  rows.push(`<tr><th colspan="2">AI</th></tr>`);
  if (w.models.length) w.models.forEach(m => rows.push(row(m.gpu, esc(m.what), m.gpu ? '' : m.why)));
  else rows.push(`<tr><td></td><td class="muted">No AI model loaded yet (they load when first needed). ${esc(w.ai_device)}</td></tr>`);
  rows.push(`<tr><th colspan="2">Video</th></tr>`);
  rows.push(row(v.decoder !== 'none', `Video decoding${v.decoder !== 'none' ? ` (${esc(v.decoder)})` : ''}${v.auto ? ' — chosen automatically' : ''}`, v.why_not));
  rows.push(row(v.encoder !== 'libx264', `Converting recordings (${esc(v.encoder)})`, v.encoder === 'libx264' ? 'no GPU encoder works with this ffmpeg — only used when a camera converts or lowers its recording frame rate' : ''));
  w.cameras.forEach(c => {
    const parts = [['live view (HD)', c.live_hd], ['live grid (small)', c.live_small], ['motion detection', c.detection]].filter(([, x]) => x != null);
    rows.push(`<tr><td></td><td><b>${esc(c.name)}</b> — ${parts.map(([t, g]) => `${t}: ${tag(g)}`).join(' · ')}</td></tr>`);
  });
  if (v.moved_to_cpu) rows.push(row(false, `${v.moved_to_cpu} video job(s) moved to the processor`, 'smart load balancing: the GPU was over 85 % busy at the time'));
  rows.push(`<tr><th colspan="2">Always on the processor</th></tr>`);
  rows.push(row(false, 'Motion analysis, live-view pictures (JPEG), previews and alert pictures', 'small, quick work on pictures already decoded — moving it to the GPU would cost more in copying than it saves'));
  rows.push(row(false, 'Recording', 'needs no decoding at all: the camera\'s video is copied as it is'));
  box.className = '';
  box.innerHTML = `<table class="where"><tbody>${rows.join('')}</tbody></table>`;
}

// Header: delete all saved footage (for testing), after typing DELETE.
$('wipe-btn').onclick = async () => {
  const typed = prompt('Delete ALL saved data?\n\nEvery recording (also in deep storage), timeline copy, alert, clip and picture, the time-lapse (scrubbing and long-term), heat maps, floor-plan walks and daily summaries are removed on every camera. This cannot be undone.\n\nStays: settings, cameras, known people and vehicles, taught states, and anything locked in an Evidence Locker case. Recording carries on.\n\nType DELETE to confirm:');
  if (typed === null) return;
  if (typed.trim().toUpperCase() !== 'DELETE') { toast('Not deleted (type DELETE to confirm)'); return; }
  try {
    const r = await api('api/maintenance/delete-footage', {method: 'POST'});
    toast(r.message);
    scrub.cams.clear(); scrub.pages.clear(); scrub.ov.clear();
    // What this page remembers of the footage goes too (otherwise the timeline shows the old pieces, and the time-lapse
    // line under them, until it is next loaded in full).
    tl.data = []; tl.key = null; tl.fullAt = 0; tl.floor = null; tl.emptySteps = 0;
    try { if (typeof camTl !== 'undefined') { camTl.data = null; if (page === 'live' && camTl.id) camTl.load(); } } catch (_) {}
    refreshStatus();
    if (page === 'recordings' || page === 'alerts') reloadRec();
  } catch (e) { toast(e.message, true); }
};

// ---------- Settings → Tasks ----------
const TASK_ACTIONS = [
  ['previews', '🖼️ Rebuild previews', 'Throws away the scrub and time-lapse previews and makes the last 24 hours again. Use it if previews look wrong or black.', null,
    'Throw away all scrub and time-lapse previews and make them again? Older days are remade when you look at them.'],
  ['alert-pictures', '📸 Refresh alert pictures', 'Replaces the pictures of the last 7 days of alerts with full-quality frames from the recordings (sharper thumbnails).', {days: 7}, null],
  ['reidentify', '🧑 Look for faces & plates again', 'Checks the last 7 days of alerts for faces and number plates again — after teaching GAZE new people or vehicles.', {days: 7},
    'Look for faces and number plates in the last 7 days of alerts again?'],
];
if (!TIMELAPSE) TASK_ACTIONS.splice(TASK_ACTIONS.findIndex(a => a[0] === 'previews'), 1);
function renderTasks(body) {
  body.innerHTML = `<div class="card"><h2>What the AI is doing</h2>
    <p class="muted" style="margin-top:0">Besides recording, GAZE works on alerts in the background: finding faces and number plates, preparing previews, downloading AI models and copying to the cloud. It waits for spare processor time, so it never slows down recording or live view.</p>
    <div id="tasks-pause" class="tasks-pause"></div>
    <div id="tasks-waiting" style="margin-bottom:8px"></div>
    <div id="set-tasks"></div></div>
    <div class="card"><h2>What runs where</h2><div id="where" class="muted">Reading…</div></div>
    <div class="card"><h2>Run again</h2><div class="task-actions">${TASK_ACTIONS.map(([k, t, d]) => `<div class="task-action"><button type="button" data-k="${k}">${t}</button><div class="hint">${d}</div></div>`).join('')}</div></div>`;
  body.querySelectorAll('.task-actions button').forEach(b => b.onclick = async () => {
    const [k, , , json, ask] = TASK_ACTIONS.find(a => a[0] === b.dataset.k);
    if (ask && !confirm(ask)) return;
    b.disabled = true;
    try { toast((await api('api/maintenance/' + k, {method: 'POST', json: json || {}})).message); setTimeout(loadJobs, 800); } catch (e) { toast(e.message, true); }
    setTimeout(() => { b.disabled = false; }, 3000);
  });
  loadJobs(); loadWhere();
  clearInterval(jobsTimer);
  let n = 0;
  jobsTimer = setInterval(() => { if ($('set-tasks') && location.hash.startsWith('#settings/tasks')) { loadJobs(); if (++n % 3 === 0) loadWhere(); } else clearInterval(jobsTimer); }, 2000);
}

function showSystem() {
  loadSystem(); loadJobs(); loadDownloads();
  clearInterval(jobsTimer);
  let dn = 0;
  jobsTimer = setInterval(() => { if (page === 'system') { loadJobs(); if (++dn % 2 === 0) loadDownloads(); } else clearInterval(jobsTimer); }, 2000);
  clearInterval(sysTimer);
  sysTimer = setInterval(() => { if (page === 'system') loadSystem(); else clearInterval(sysTimer); }, 5000);
  clearInterval(sysNowTimer);
  sysNowTimer = setInterval(() => { if (page === 'system' && !document.hidden) loadSystemNow(); else if (page !== 'system') clearInterval(sysNowTimer); }, 1000);
}
document.querySelectorAll('#sys-range button').forEach(b => b.onclick = () => {
  document.querySelectorAll('#sys-range button').forEach(x => x.classList.toggle('active', x === b));
  sysRange = +b.dataset.r; loadSystem();
});

// How busy, as a colour: green under 50 %, yellow 50–80 %, red over 80 %.
const loadLevel = (pct) => pct == null ? '' : pct > 80 ? 'lv-bad' : pct >= 50 ? 'lv-warn' : 'lv-ok';
const sysCard = (title, big, sub, pct) => `<div class="card ${loadLevel(pct)}"><h2>${title}</h2><div class="stat">${big}</div><div class="muted">${sub}</div>${pct != null ? `<div class="bar"><div style="width:${Math.min(100, pct)}%"></div></div>` : ''}</div>`;
// Network speed (bytes per second) as bits per second.
function fmtBits(bps) { const b = (bps || 0) * 8; return b >= 1e9 ? (b / 1e9).toFixed(2) + ' Gbit/s' : b >= 1e6 ? (b / 1e6).toFixed(1) + ' Mbit/s' : Math.round(b / 1e3) + ' kbit/s'; }
// CPU, GPU and memory cards (refreshed every second). "Where GAZE's share
// goes" stays open across the refreshes once opened.
let cpuWhereOpen = false;
document.addEventListener('toggle', (e) => { if (e.target.classList && e.target.classList.contains('cpu-where')) cpuWhereOpen = e.target.open; }, true);
function sysLiveCards(c) {
  const s = c.sample, card = sysCard;
  const bd = (c.breakdown || []).slice(0, 6).map(([w, v]) => `<div class="cpu-bd"><span>${esc(w)}</span><b>${v.toFixed(1)}%</b></div>`).join('');
  return card('CPU', s.cpu.toFixed(0) + '%', `${esc(c.cpu_name || 'CPU')} · ${c.cores} threads<br>NVR + ffmpeg: ${s.nvr_cpu.toFixed(1)}%${bd ? `<details class="cpu-where" ${cpuWhereOpen ? 'open' : ''}><summary>Where GAZE's share goes</summary>${bd}</details>` : ''}`, s.cpu) +
    card('GPU', s.gpu != null ? s.gpu.toFixed(0) + '%' : '–', s.gpu != null ? `${esc(c.gpu_name || 'GPU')}${c.gpu_temp != null ? ' · ' + c.gpu_temp.toFixed(0) + ' °C' : ''}${s.gpu_mem != null ? ' · memory ' + s.gpu_mem.toFixed(0) + '%' : ''}${c.moved_to_cpu ? `<br>${c.moved_to_cpu} video job${c.moved_to_cpu === 1 ? '' : 's'} moved to the CPU while the GPU was busy` : ''}` : 'No GPU readings available (NVIDIA needs nvidia-smi; AMD on Linux and any GPU on Windows are read automatically).', s.gpu) +
    card('Memory', s.ram.toFixed(0) + '%', `${fmtBytes(c.ram_used)} of ${fmtBytes(c.ram_total)}<br>NVR + ffmpeg: ${fmtBytes(c.nvr_ram_used || 0)} (${(s.nvr_ram || 0).toFixed(1)}%)`, s.ram) +
    card('Network', `↓ ${fmtBits(s.net_in)}`, `↑ ${fmtBits(s.net_out)} out<br>All of this computer's network traffic`, null);
}
let sysNowTimer = null;
async function loadSystemNow() {
  const el = $('sys-live'); if (!el) return;
  try { el.innerHTML = sysLiveCards(await api('api/monitor/now')); } catch (_) {}
}
async function loadSystem() {
  let mon, usage;
  try { [mon, usage] = await Promise.all([api('api/monitor?range=' + sysRange), api('api/usage')]); } catch (e) { return; }
  const c = mon.current, s = c.sample;
  const card = sysCard;
  const disk = usage.locations[0];
  $('sys-cards').innerHTML = `<div id="sys-live" style="display:contents">${sysLiveCards(c)}</div>` +
    card('Disk', disk ? fmtBytes(disk.free_bytes) + ' free' : '–', disk ? `of ${fmtBytes(disk.total_bytes)} · ${esc(disk.path)}` : '', disk ? 100 * (1 - disk.free_bytes / disk.total_bytes) : null) +
    card('Recording rate', fmtBytes(usage.bytes_per_hour) + '/h', `${fmtBytes(usage.bytes_per_day)} per 24 hours`, null) +
    card('Days of recording', usage.days_capacity != null ? (usage.days_capacity < 2 ? usage.days_capacity.toFixed(1) + ' days' : Math.floor(usage.days_capacity) + ' days') : '–',
      usage.days_capacity != null ? `fit at the current rate (limited by ${esc(usage.limited_by)}). Retention is set to ${usage.retention_days ? usage.retention_days + ' days' : 'forever'}${usage.retention_days && usage.days_capacity < usage.retention_days ? ' — <span class="warnc">not enough space, oldest recordings will be deleted sooner</span>' : ''}.` : 'Shown once some recordings exist.', null);
  sysHist = mon.history; sysSpan = mon.range || sysRange;
  drawGraph();
  // Storage locations
  $('sys-storage').innerHTML = usage.locations.length ? `<table><thead><tr><th>Location</th><th>Cameras</th><th>Used by NVR</th><th>Free</th><th class="hide-sm">Per day</th><th>Full in</th></tr></thead><tbody>` +
    usage.locations.map(l => `<tr><td><code>${esc(l.path)}</code><div class="bar"><div style="width:${(100 * (1 - l.free_bytes / l.total_bytes)).toFixed(1)}%"></div></div></td>
      <td>${esc(l.cameras.join(', ') || '–')}</td><td>${fmtBytes(l.used_bytes)}</td><td>${fmtBytes(l.free_bytes)} of ${fmtBytes(l.total_bytes)}</td>
      <td class="hide-sm">${fmtBytes(l.bytes_per_day)}</td><td>${l.days_until_full != null ? l.days_until_full.toFixed(1) + ' days' : '–'}</td></tr>`).join('') + '</tbody></table>'
    + `<div class="hint">“Full in” is how long until free space runs out at the current rate (keeping the “free disk space” reserve). After that, the oldest recordings are deleted automatically. Total space allowed for recordings: ${usage.capacity_bytes ? fmtBytes(usage.capacity_bytes) : '–'}.</div>` : '<div class="muted">No data yet.</div>';
  loadKinds();
  const act = Object.fromEntries((await api('api/activity').catch(() => [])).map(a => [a.camera, a]));
  // Data use: per hour, and under it per 24 hours.
  const rate = (h) => `<td>${h ? `${fmtBytes(h)}/h<div class="sub">${fmtBytes(h * 24)} a day</div>` : '–'}</td>`;
  const ph = (v) => v == null ? '–' : v >= 10 ? v.toFixed(0) : v >= 0.05 ? v.toFixed(1) : '0';
  $('sys-cams').innerHTML = usage.cameras.length ? `<table><thead><tr><th>Camera</th><th title="Full-quality (HD) recordings">Main stream</th><th title="Sub-stream recordings and the light timeline copies">Sub-stream</th><th title="Alert clips and pictures">Alerts</th><th>Total</th><th class="hide-sm">Stored</th><th class="hide-sm">Oldest</th><th>Keep</th>
      <th title="Alerts per hour, over the last 24 hours">Alerts/h</th><th title="Alerts with motion only (nothing recognized) per hour">Motion/h</th><th title="Alerts with a car or other vehicle per hour">Cars/h</th><th title="Alerts with a person per hour">People/h</th></tr></thead><tbody>` +
    usage.cameras.map(u => { const a = act[u.camera] || {}; return `<tr><td>${esc(u.name)}<div class="sub">${esc(u.dir)}</div></td>${rate(u.main_per_hour)}${rate(u.sub_per_hour)}${rate(u.alerts_per_hour)}${rate(u.bytes_per_hour)}
      <td class="hide-sm">${fmtBytes(u.used_bytes)}</td><td class="hide-sm">${u.oldest ? fmtDate(u.oldest) : '–'}</td><td>${u.retention_days ? u.retention_days + ' days' : 'forever'}</td>
      <td>${ph(a.alerts)}</td><td>${ph(a.motion)}</td><td>${ph(a.vehicles)}</td><td>${ph(a.people)}</td></tr>`; }).join('') + '</tbody></table><div class="hint">Data use: the average over the last 24 hours, per hour and (below) per day. The total counts what is kept on disk; the sub-stream also counts the light copies the timeline uses. Alerts, motion, cars and people: the average number per hour.</div>' : '<div class="muted">No cameras.</div>';
}

// Space taken by each kind of footage (counted by the NVR every few minutes).
const KINDS = [['sub', 'Sub-stream recordings', '#3f9d63'], ['main', 'Main stream (HD) recordings', '#7c5fd0'], ['alerts', 'Alerts (HD clips & pictures)', '#f59e0b'], ['timelapse', 'Time-lapse previews', '#22d3ee'], ['other', 'Other', '#6b7280']];
async function loadKinds() {
  if (loadKinds.busy || Date.now() - (loadKinds.at || 0) < 60000) return;
  loadKinds.busy = true;
  let list;
  try { list = await api('api/usage/kinds'); } catch (e) { return; } finally { loadKinds.busy = false; }
  loadKinds.at = Date.now();
  const tot = {}; for (const [k] of KINDS) tot[k] = list.reduce((a, u) => a + (u[k] || 0), 0);
  const sum = (u) => KINDS.reduce((a, [k]) => a + (u[k] || 0), 0);
  const bar = (u) => { const t = sum(u) || 1; return `<div class="kbar">${KINDS.map(([k, , c]) => u[k] ? `<i style="width:${(u[k] / t * 100).toFixed(2)}%;background:${c}" title="${esc(KINDS.find(x => x[0] === k)[1])}: ${fmtBytes(u[k])}"></i>` : '').join('')}</div>`; };
  const cell = (u, k) => `<td>${u[k] ? fmtBytes(u[k]) : '–'}</td>`;
  $('sys-kinds').innerHTML = `<div class="klegend">${KINDS.map(([k, t, c]) => `<span><i style="background:${c}"></i>${t}: <b>${fmtBytes(tot[k])}</b></span>`).join('')}</div>${bar(tot)}
    <table><thead><tr><th>Camera</th>${KINDS.map(([, t]) => `<th class="${t === 'Other' ? 'hide-sm' : ''}">${t.replace(/ \(.*\)| recordings| previews/g, '')}</th>`).join('')}<th>Total</th></tr></thead><tbody>
    ${list.map(u => `<tr><td>${esc(u.name)}${bar(u)}</td>${KINDS.map(([k]) => k === 'other' ? `<td class="hide-sm">${u[k] ? fmtBytes(u[k]) : '–'}</td>` : cell(u, k)).join('')}<td><b>${fmtBytes(sum(u))}</b></td></tr>`).join('')}
    </tbody></table><div class="hint">Counted every few minutes. “Sub-stream” includes the light copies kept for the timeline; time-lapse previews are deleted along with their recordings.</div>`;
}
let sysSpan = 3600;
// Time marks at round times for the range shown: [step in s, label].
function graphTicks(t0, t1) {
  const span = t1 - t0, p2 = (n) => String(n).padStart(2, '0');
  const hm = (d) => `${p2(d.getHours())}:${p2(d.getMinutes())}`;
  const day = (d) => d.toLocaleDateString(undefined, {weekday: 'short', day: 'numeric'});
  const date = (d) => d.toLocaleDateString(undefined, {day: 'numeric', month: 'short'});
  const [step, fmt] = span <= 3600 ? [600, hm] : span <= 6 * 3600 ? [3600, hm] : span <= 86400 ? [3 * 3600, hm]
    : span <= 7 * 86400 ? [86400, day] : [5 * 86400, date];
  const out = [];
  // From local midnight, so marks fall on round local times.
  const m = new Date(t0 * 1000); m.setHours(0, 0, 0, 0);
  for (let t = m.getTime() / 1000; t <= t1; t += step) if (t >= t0) out.push([t, fmt(new Date(t * 1000))]);
  return out;
}
// The hover pop-up: every reading of that moment (each point is an average
// over `step` seconds, with the peak), lines switched off included.
function graphTip(p, step) {
  const pct = (v) => v == null ? '–' : v.toFixed(0) + '%';
  const when = fmtDate(new Date(p.t * 1000)) + (step >= 120 ? ` <span class="muted small">· average of ${step >= 3600 ? Math.round(step / 3600) + ' h' : Math.round(step / 60) + ' min'}</span>` : '');
  if (p.gap) return `<div class="tt">${when}</div><div class="muted">No readings: GAZE wasn't running</div>`;
  const [, , cpuC] = SERIES[0], [, , gpuC] = SERIES[1], [, , ramC] = SERIES[2];
  const row = (c, name, v, sub, cls = '') => `<div class="gr ${cls}"><i ${c ? `style="background:${c}"` : ''}></i><span>${name}</span><b>${v}</b>${sub ? `<small>${sub}</small>` : ''}</div>`;
  const peak = (v, m) => m != null && v != null && m > v + 1 ? `peak ${pct(m)}` : '';
  const join = (...a) => a.filter(Boolean).join(' · ');
  return `<div class="tt">${when}</div>`
    + row(cpuC, 'CPU', pct(p.cpu), join(`GAZE ${pct(p.nvr_cpu)}`, peak(p.cpu, p.cpu_max)))
    + (p.gpu != null ? row(gpuC, 'GPU', pct(p.gpu), join(peak(p.gpu, p.gpu_max), p.gpu_mem != null ? `memory ${pct(p.gpu_mem)}` : '')) : '')
    + row(ramC, 'Memory', pct(p.ram), `GAZE ${pct(p.nvr_ram)}`)
    + row('', 'Network', `↓ ${fmtBits(p.net_in)}`, `↑ ${fmtBits(p.net_out)} out`, 'net');
}
function drawGraph() {
  const svg = $('sys-graph'), W = svg.clientWidth || 800, H = 260, h = sysHist;
  const L = 40, R = 10, T = 12, B = 26;  // margins
  svg.setAttribute('viewBox', `0 0 ${W} ${H}`);
  const live = h.filter(p => !p.gap);
  if (live.length < 2) { svg.innerHTML = `<text class="gg-note" x="${W / 2}" y="${H / 2}" text-anchor="middle" font-size="13">Collecting data… (a reading every few seconds)</text>`; $('sys-legend').innerHTML = ''; return; }
  // The whole range asked for (not just where there's data).
  const t1 = h[h.length - 1].t, t0 = t1 - sysSpan;
  const X = (t) => L + (t - t0) / Math.max(1, t1 - t0) * (W - L - R), Y = (v) => T + (1 - Math.min(100, Math.max(0, v)) / 100) * (H - T - B);
  let g = '<defs>' + SERIES.map(([k, , c]) => `<linearGradient id="gg-${k}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${c}" stop-opacity=".38"/><stop offset="1" stop-color="${c}" stop-opacity="0"/></linearGradient>`).join('')
    + '<pattern id="gg-gap" width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><rect class="gg-gap" width="3" height="6"/></pattern></defs>';
  for (const v of [0, 25, 50, 75, 100]) g += `<line x1="${L}" x2="${W - R}" y1="${Y(v)}" y2="${Y(v)}" class="${v ? 'gg-h' : 'gg-h0'}" ${v ? 'stroke-dasharray="3 4"' : ''}/><text x="${L - 8}" y="${Y(v) + 3.5}" fill="#8b93a3" font-size="10.5" text-anchor="end">${v}%</text>`;
  for (const [t, lab] of graphTicks(t0, t1)) g += `<line x1="${X(t)}" x2="${X(t)}" y1="${T}" y2="${H - B}" class="gg-v"/><text x="${X(t)}" y="${H - 8}" fill="#8b93a3" font-size="10.5" text-anchor="middle">${lab}</text>`;
  // Runs of readings between gaps (no line drawn across a gap).
  const runs = []; let cur = [];
  for (const p of h) { if (p.gap) { if (cur.length) runs.push(cur); cur = []; } else cur.push(p); }
  if (cur.length) runs.push(cur);
  // Gaps: hatched (GAZE wasn't running or the computer was off).
  let gs = null;
  const w1 = h.length > 1 ? (h[1].t - h[0].t) : 60;
  h.forEach((p, i) => { if (p.gap && gs == null) gs = p.t - w1; if ((!p.gap || i === h.length - 1) && gs != null) { const e = p.gap ? p.t : p.t - w1; g += `<rect x="${X(gs)}" y="${T}" width="${Math.max(0, X(e) - X(gs))}" height="${H - T - B}" fill="url(#gg-gap)"><title>No readings (GAZE wasn't running)</title></rect>`; gs = null; } });
  // Smooth line through the points (curves through the midpoints).
  const line = (pts) => pts.map((q, i) => i === 0 ? `M${q[0].toFixed(1)},${q[1].toFixed(1)}` : `Q${pts[i - 1][0].toFixed(1)},${pts[i - 1][1].toFixed(1)} ${((pts[i - 1][0] + q[0]) / 2).toFixed(1)},${((pts[i - 1][1] + q[1]) / 2).toFixed(1)}`).join('') + (pts.length > 1 ? `T${pts[pts.length - 1][0].toFixed(1)},${pts[pts.length - 1][1].toFixed(1)}` : '');
  const shown = SERIES.filter(([k]) => !graphHidden.has(k) && live.some(p => p[k] != null));
  for (const [k, , c, peak] of shown) {
    // A stretch without this reading (the GPU not answering for a while) is a
    // break in its line, not a straight line drawn across it.
    const parts = [];
    for (const run of runs) { let seg = []; for (const p of run) { if (p[k] == null) { if (seg.length) parts.push(seg); seg = []; } else seg.push(p); } if (seg.length) parts.push(seg); }
    for (const run of parts) {
      const pts = run.map(p => [X(p.t), Y(p[k])]);
      if (pts.length < 2) continue;
      // Peaks as a faint band above the average.
      if (peak) { const top = run.filter(p => p[peak] != null).map(p => [X(p.t), Y(p[peak])]); if (top.length > 1) g += `<path d="${line(top)}L${pts[pts.length - 1][0]},${pts[pts.length - 1][1]}${pts.slice().reverse().map(q => `L${q[0].toFixed(1)},${q[1].toFixed(1)}`).join('')}Z" fill="${c}" fill-opacity=".10"/>`; }
      const d = line(pts);
      g += `<path d="${d}L${pts[pts.length - 1][0]},${Y(0)}L${pts[0][0]},${Y(0)}Z" fill="url(#gg-${k})"/>`;
      g += `<path d="${d}" fill="none" stroke="${c}" stroke-width="2" stroke-linejoin="round" stroke-linecap="round" style="filter:drop-shadow(0 0 3px ${c}66)"/>`;
    }
  }
  // Now: the latest readings.
  const last = live[live.length - 1];
  for (const [k, , c] of shown) if (last[k] != null) g += `<circle cx="${X(last.t)}" cy="${Y(last[k])}" r="3.5" fill="${c}" class="gg-dot" stroke-width="2"/>`;
  g += `<g id="g-cursor" visibility="hidden"><line y1="${T}" y2="${H - B}" class="gg-cursor"/>${shown.map(([k, , c]) => `<circle data-k="${k}" r="4.5" fill="${c}" stroke="#fff" stroke-width="1.5"/>`).join('')}</g>`;
  svg.innerHTML = g;
  // Legend: now, the average and the peak over the range shown.
  const stat = (k, peak) => { const v = live.map(p => p[k]).filter(x => x != null); if (!v.length) return null;
    return {now: last[k], avg: v.reduce((a, b) => a + b, 0) / v.length, max: Math.max(...live.map(p => p[peak || k]).filter(x => x != null))}; };
  $('sys-legend').innerHTML = SERIES.filter(([k]) => live.some(p => p[k] != null)).map(([k, n, c, peak]) => {
    const st = stat(k, peak);
    return `<span data-k="${k}" class="gl ${graphHidden.has(k) ? 'off' : ''}" title="Click to show or hide" style="--c:${c}"><i></i><b>${n}</b><em>${st.now != null ? st.now.toFixed(0) + '%' : '–'}</em><small>avg ${st.avg.toFixed(0)}% · peak ${st.max.toFixed(0)}%</small></span>`;
  }).join('');
  $('sys-legend').querySelectorAll('span').forEach(el => el.onclick = () => {
    const k = el.dataset.k;
    if (graphHidden.has(k)) graphHidden.delete(k); else graphHidden.add(k);
    store.set('graph-hidden', [...graphHidden]);
    drawGraph();
  });
  // Hover: a line, a dot on each line and the readings of that moment.
  const wrap = svg.parentElement; wrap.style.position = 'relative';
  let tip = wrap.querySelector('.g-tip'); if (!tip) { tip = document.createElement('div'); tip.className = 'g-tip'; tip.hidden = true; wrap.appendChild(tip); }
  const step = h.length > 1 ? h[1].t - h[0].t : 0;
  svg.onmousemove = (e) => {
    const r = svg.getBoundingClientRect(), x = (e.clientX - r.left) / r.width * W;
    const t = t0 + (x - L) / (W - L - R) * (t1 - t0);
    const p = h.reduce((a, b) => Math.abs(b.t - t) < Math.abs(a.t - t) ? b : a);
    const cur = svg.querySelector('#g-cursor'); cur.setAttribute('visibility', 'visible');
    cur.querySelector('line').setAttribute('x1', X(p.t)); cur.querySelector('line').setAttribute('x2', X(p.t));
    cur.querySelectorAll('circle').forEach(c => { const v = p[c.dataset.k]; c.setAttribute('cx', X(p.t)); c.setAttribute('cy', Y(v || 0)); c.setAttribute('visibility', p.gap || v == null ? 'hidden' : 'visible'); });
    tip.innerHTML = graphTip(p, step);
    tip.hidden = false;
    const px = X(p.t) / W * r.width, tw = tip.offsetWidth;
    tip.style.left = Math.min(r.width - tw - 4, Math.max(4, px + 14 > r.width - tw ? px - tw - 14 : px + 14)) + 'px';
    tip.style.top = '14px';
  };
  svg.onmouseleave = () => { svg.querySelector('#g-cursor').setAttribute('visibility', 'hidden'); tip.hidden = true; };
}
window.addEventListener('resize', () => { if (page === 'system') drawGraph(); });

// ======================================================================
// Logs
// ======================================================================
let logLast = 0, logTimer = null;
$('log-badge').addEventListener('click', (e) => { e.preventDefault(); e.stopPropagation(); $('lg-level').value = 'error'; if (page === 'settings' && section === 'logs') reloadLogs(); else location.hash = '#settings/logs'; });
$('lg-dismiss').onclick = () => {
  const ids = (status && status.problems.error_ids) || [];
  if (ids.length) store.set('errors-seen', ids[ids.length - 1]);
  refreshStatus();
};
function showLogs() {
  if (status) {
    const sel = $('lg-cam'), cur = sel.value;
    sel.innerHTML = '<option value="">All cameras</option>' + status.cameras.map(c => `<option>${esc(c.name)}</option>`).join('');
    sel.value = cur;
  }
  reloadLogs();
  clearInterval(logTimer);
  logTimer = setInterval(() => { if (page !== 'settings' || section !== 'logs') return clearInterval(logTimer); if ($('lg-live').checked) loadLogs(true); }, 3000);
}
function logQuery(after) {
  const q = new URLSearchParams({level: $('lg-level').value, limit: 1000});
  if ($('lg-kind').value) q.set('kind', $('lg-kind').value);
  if ($('lg-cam').value) q.set('camera', $('lg-cam').value);
  if ($('lg-q').value.trim()) q.set('q', $('lg-q').value.trim());
  if ($('lg-when').value) q.set('minutes', $('lg-when').value);
  if ($('lg-alerts').checked) q.set('alerts_only', 'true');
  if (after) q.set('after', after);
  return 'api/logs?' + q;
}
// The second column when a line isn't about one camera.
const LOG_WHO = {system: 'System', access: 'Accounts', notify: 'Notifications'};
function reloadLogs() { logLast = 0; $('lg-list').innerHTML = ''; loadLogs(false); }
async function loadLogs(incremental) {
  let rows;
  try { rows = await api(logQuery(incremental ? logLast : 0)); } catch (e) { return; }
  const box = $('lg-list');
  const atBottom = box.scrollTop + box.clientHeight >= box.scrollHeight - 30;
  if (!incremental && !rows.length) box.innerHTML = '<div class="empty">No log entries match.</div>';
  else if (!incremental) box.innerHTML = '';
  for (const r of rows) {
    if (box.querySelector('.empty')) box.innerHTML = '';
    logLast = Math.max(logLast, r.id);
    box.insertAdjacentHTML('beforeend', `<div class="l ${r.kind}"><span class="muted">${fmtDate(r.time)}</span><span class="lv lv-${r.level}">${r.level.toUpperCase()}</span><span>${esc(r.camera || LOG_WHO[r.kind] || '')}</span><span class="msg">${esc(r.message.replace(/^\[[^\]]*\]\s*/, ''))}${r.alert ? ` <a class="lg-open" href="#alerts?open=${esc(r.alert)}" title="Open the alert">Open alert ›</a>` : ''}</span></div>`);
  }
  while (box.children.length > 3000) box.firstChild.remove();
  if (atBottom || !incremental) box.scrollTop = box.scrollHeight;
}
for (const id of ['lg-level', 'lg-kind', 'lg-cam', 'lg-when', 'lg-alerts']) $(id).onchange = reloadLogs;
let lgDeb; $('lg-q').oninput = () => { clearTimeout(lgDeb); lgDeb = setTimeout(reloadLogs, 300); };

// ======================================================================
// Settings
// ======================================================================
const SECTIONS = ['cameras', 'storage', 'display', 'ai', 'known', 'states', 'parcels', 'faces', 'summary', 'longlapse', 'notify', 'smarthome', 'voice', 'tasks', 'hardware', 'cloud', 'watchdog', 'backup', 'users', 'system', 'logs', 'info'];
let section = 'cameras';
const camPreviewUnbind = [];

async function loadSettings() { [settings, cameraCfgs] = await Promise.all([api('api/settings'), api('api/cameras')]); }

// ---------- searching the settings ----------
// Every setting's name (from each settings page and the camera window's
// tabs): [section, name, camera tab].
const SETTINGS_INDEX = [["longlapse", "Long-term time-lapse"], ["longlapse", "One picture a day"], ["summary", "Daily summary"], ["summary", "Daily summary: what to show and when"], ["cameras", "Cameras"], ["storage", "Default file length"], ["storage", "Keep recordings for"], ["storage", "Deep storage"], ["storage", "Keep on the local disk for"], ["storage", "Keep in deep storage for"], ["storage", "Deep storage size limit"], ["storage", "Each camera"], ["storage", "Keep alerts for"], ["storage", "Maximum storage space"], ["storage", "Keep free on disk"], ["storage", "Time-lapse pictures: how often and picture size"], ["storage", "Recording & storage"], ["storage", "Where each camera saves"], ["storage", "🖼️ New time-lapse settings"], ["storage", "Move existing recordings to the new folder"], ["storage", "Time-lapse previews"], ["display", "Smoothness in the grid"], ["display", "Picture size in the grid"], ["display", "Smoothness when opened"], ["display", "Picture quality"], ["display", "Data saver (this browser)"], ["display", "Live pictures (this browser)"], ["display", "Preview"], ["display", "Date & time format"], ["display", "Live view"], ["ai", "Run AI on"], ["ai", "Graphics API"], ["ai", "AI model"], ["ai", "Model file"], ["ai", "Picture size"], ["ai", "Class names"], ["ai", "Double-check alerts"], ["ai", "How GAZE's AI works"], ["ai", "Object recognition (AI)"], ["ai", "Search alerts by description"], ["ai", "Night boost"], ["hardware", "Video decoding"], ["hardware", "Video encoder"], ["hardware", "Graphics card device"], ["hardware", "Your graphics card"], ["hardware", "GPU acceleration"], ["hardware", "Choose automatically (recommended)"], ["hardware", "Share the work between graphics card and processor"], ["cloud", "Folder"], ["cloud", "NAS login"], ["cloud", "NAS address"], ["cloud", "Login"], ["cloud", "Step 1"], ["cloud", "Step 2"], ["cloud", "Step 3"], ["cloud", "Backup — cloud or NAS"], ["cloud", "Copy new recordings there automatically"], ["watchdog", "Watchdog"], ["watchdog", "Restart GAZE if it crashes or stalls"], ["watchdog", "Start with Windows"], ["watchdog", "Checks every"], ["watchdog", "Restart after"], ["watchdog", "Too many restarts"], ["watchdog", "Watchdog updates"], ["backup", "Export setup"], ["backup", "Import setup"], ["backup", "Users, with their camera access and layouts"], ["backup", "Include passwords, keys and tokens"], ["backup", "Keep this NVR's login and web address"], ["users", "Stay signed in for"], ["users", "Sign out when not used"], ["users", "User name"], ["users", "Password"], ["users", "Access"], ["users", "Cameras"], ["users", "Users"], ["users", "Signing in"], ["users", "Add a user"], ["known", "＋ Photo"], ["known", "New faces & number plates"], ["known", "People & vehicles"], ["known", "Known people and vehicles"], ["known", "Look for faces in alerts and name the people below"], ["known", "Read number plates of vehicles in alerts"], ["states", "Learned states"], ["states", "What to watch"], ["states", "Its states"], ["parcels", "Parcels"], ["parcels", "Package delivery"], ["parcels", "Notice parcels delivered or picked up"], ["parcels", "Delivered after"], ["parcels", "Picked up after"], ["parcels", "What it looks like empty"], ["faces", "Check faces"], ["notify", "Topic"], ["notify", "ntfy server"], ["notify", "Access token"], ["notify", "Kinds"], ["notify", "What to be told about"], ["notify", "Known people and vehicles"], ["notify", "Email"], ["notify", "Email the alert's video when it is over"], ["notify", "Cameras"], ["notify", "How often"], ["notify", "At night"], ["notify", "Open GAZE at"], ["notify", "Phone"], ["notify", "Daily digest"], ["notify", "Send a daily digest"], ["notify", "Send at"], ["notify", "Home, Away and Night"], ["notify", "Send notifications to my phone"], ["notify", "Send notifications by email"], ["notify", "Windows"], ["notify", "Show Windows notifications on this computer"], ["notify", "Warn me when something's wrong"], ["notify", "Say who it was when the alert is over"], ["notify", "While at Home, switch to Night by itself during the night hours above"], ["smarthome", "Broker address"], ["smarthome", "Login"], ["smarthome", "Topic prefix"], ["smarthome", "Private link (works without signing in — keep it to yourself)"], ["smarthome", "Home Assistant (MQTT)"], ["smarthome", "Webhooks"], ["smarthome", "Overview of all cameras"], ["smarthome", "Connect to an MQTT broker"], ["smarthome", "Add everything to Home Assistant automatically"], ["smarthome", "Include the alert picture"], ["smarthome", "Only cameras with something going on"], ["voice", "Voice"], ["voice", "Download voices"], ["voice", "Speed"], ["voice", "Loudness"], ["voice", "Ready phrases"], ["voice", "Try it"], ["voice", "Sounds for"], ["voice", "Warnings"], ["voice", "Voice & talking"], ["voice", "Play a short chime first, to get attention"], ["voice", "Speak warnings between the alarms (in the voice above)"], ["tasks", "What the AI is doing"], ["tasks", "What runs where"], ["tasks", "Run again"], ["system", "Name of this system"], ["system", "Web address"], ["system", "Port"], ["system", "Reachable from"], ["system", "Secure port"], ["system", "Certificate"], ["system", "ffmpeg program"], ["system", "Streaming engine"], ["system", "System"], ["system", "trust its own certificate"], ["system", "Other GAZE servers: bring in their cameras"], ["info", "About"], ["info", "Updates"], ["info", "Install updates automatically"], ["camera", "Name", "general"], ["camera", "Camera brand", "general"], ["camera", "IP address", "general"], ["camera", "Camera login", "general"], ["camera", "Main stream (HD)", "general"], ["camera", "Sub-stream (low resolution)", "general"], ["camera", "Rotate picture", "picture"], ["camera", "Privacy areas", "picture"], ["camera", "Fisheye (360°) camera", "picture"], ["camera", "Stream live", "general"], ["camera", "Connection type", "general"], ["camera", "Smoothness in the grid", "picture"], ["camera", "Smoothness when opened", "picture"], ["camera", "Camera enabled", "general"], ["camera", "Show a flat picture instead of the circle", "picture"], ["camera", "Stream this camera live", "general"], ["camera", "Recording mode", "recording"], ["camera", "Schedule", "recording"], ["camera", "Recording frame rate", "recording"], ["camera", "File length", "recording"], ["camera", "Storage folder", "recording"], ["camera", "Keep recordings for", "recording"], ["camera", "Space for this camera", "recording"], ["camera", "Only record on a schedule", "recording"], ["camera", "Also record the sub-stream, for a quick timeline", "recording"], ["camera", "Convert recordings to H.264", "recording"], ["camera", "Move existing recordings to the new folder", "recording"], ["camera", "Sensitivity", "detection"], ["camera", "Smallest movement", "detection"], ["camera", "Must move for", "detection"], ["camera", "Must move at least", "detection"], ["camera", "Ignore areas", "detection"], ["camera", "Where alerts happened", "detection"], ["camera", "Brush", "detection"], ["camera", "Record before alert", "detection"], ["camera", "Record after activity stops", "detection"], ["camera", "Join alerts within", "detection"], ["camera", "Analysis frame rate", "detection"], ["camera", "Motion detection", "detection"], ["camera", "Recording", "audio"], ["camera", "Live sound", "audio"], ["camera", "Two-way audio", "audio"], ["camera", "Sound detection", "audio"], ["camera", "Sensitivity", "audio"], ["camera", "Record audio", "audio"], ["camera", "Speaker button on the live picture", "audio"], ["camera", "Talk through this camera's speaker", "audio"], ["camera", "Listen for sounds and alert on them", "audio"], ["camera", "Alert on", "ai"], ["camera", "How sure the AI must be", "ai"], ["camera", "What makes an alert", "ai"], ["camera", "Double-check in full quality (HD)", "ai"], ["camera", "AI looks every", "ai"], ["camera", "Stationary objects", "ai"], ["camera", "Brush", "ai"], ["camera", "Camera's own detection", "ai"], ["camera", "Object recognition (AI)", "ai"], ["camera", "Stop alerting for objects that stay in one place", "ai"], ["camera", "Use what the camera itself detects", "ai"], ["camera", "Also the camera's plain motion detection", "ai"], ["camera", "Preview", "osd"], ["camera", "Date & time format", "osd"], ["camera", "Use settings just for this camera", "osd"], ["camera", "Camera address", "ptz"], ["camera", "Control port", "ptz"], ["camera", "Control login", "ptz"], ["camera", "Speed", "ptz"], ["camera", "Patrol", "ptz"], ["camera", "This camera can pan, tilt or zoom", "ptz"], ["camera", "Reverse left/right", "ptz"], ["camera", "Reverse up/down", "ptz"], ["camera", "0) ? 'checked' : ''}> Roam between the ticked presets,", "ptz"], ["camera", "Follow people (auto-tracking)", "ptz"], ["camera", "ONVIF camera settings", "device"], ["camera", "Camera IP address and network (ONVIF)", "device"], ["camera", "Camera date & time / time zone", "device"], ["camera", "Camera video streams: resolution, frame rate, bitrate", "device"], ["camera", "Camera picture: brightness, contrast, day / night", "device"], ["camera", "Backlight compensation", "device"], ["camera", "Wide dynamic range (WDR)", "device"], ["camera", "White balance", "device"], ["camera", "Open the camera's web page", "device"]];
const CAM_TABS = {general: 'Connection', picture: 'Picture', recording: 'Recording', detection: 'Motion', ai: 'AI', audio: 'Sound', osd: 'On-screen display', ptz: 'Pan / tilt / zoom', device: 'ONVIF', zones: 'Zones'};
function sectionName(sec) { const a = document.querySelector(`#side a[data-s="${sec}"]`); return a ? a.textContent.trim() : sec; }
// Find a setting's row on the page (or in the camera window) and show it.
function flashSetting(root, name) {
  const want = name.toLowerCase();
  const el = [...root.querySelectorAll('label, h2, h3, .check, b')].find(e => e.textContent.trim().toLowerCase().startsWith(want.slice(0, 40)));
  if (!el) return;
  const row = el.closest('label, .check') || el;
  row.scrollIntoView({block: 'center', behavior: 'smooth'});
  row.classList.remove('set-flash'); void row.offsetWidth; row.classList.add('set-flash');
  setTimeout(() => row.classList.remove('set-flash'), 2400);
}
async function goToSetting([sec, name, tab]) {
  $('set-res').hidden = true;
  if (sec === 'camera') {
    // A camera's own setting: in its window (the first camera's, as an example).
    location.hash = '#settings/cameras';
    if (!cameraCfgs.length) { toast('Add a camera first — this is in each camera’s window', true); return; }
    await openCameraDialog(cameraCfgs[0].id);
    const b = document.querySelector(`#c-tabs [data-t="${tab}"]`); if (b) b.click();
    setTimeout(() => flashSetting($('cam-dialog'), name), 150);
    toast(`${CAM_TABS[tab] || tab} tab — every camera has this in its own window`);
    return;
  }
  if (location.hash !== '#settings/' + sec) location.hash = '#settings/' + sec;
  else showSettings(sec);
  // (Drawn after the page's settings load.)
  let tries = 0;
  const look = () => { const body = $('settings-body'); if (body && body.textContent.toLowerCase().includes(name.toLowerCase().slice(0, 30))) flashSetting(body, name); else if (tries++ < 20) setTimeout(look, 150); };
  setTimeout(look, 100);
}
(function wireSettingsSearch() {
  const q = $('set-q'), res = $('set-res'); if (!q) return;
  let hits = [], at = -1;
  const paint = () => {
    const words = q.value.toLowerCase().split(/\s+/).filter(Boolean);
    if (!words.length) { res.hidden = true; return; }
    const where = (x) => x[0] === 'camera' ? `Camera window › ${CAM_TABS[x[2]] || x[2]}` : sectionName(x[0]);
    hits = SETTINGS_INDEX.filter(x => { const t = (x[1] + ' ' + where(x)).toLowerCase(); return words.every(w => t.includes(w)); }).slice(0, 12);
    at = hits.length ? 0 : -1;
    res.innerHTML = hits.length ? hits.map((x, i) => `<button type="button" data-i="${i}" class="${i === at ? 'on' : ''}"><b>${esc(x[1])}</b><small>${esc(where(x))}</small></button>`).join('')
      : '<div class="muted small" style="padding:8px">No settings match.</div>';
    res.hidden = false;
    res.querySelectorAll('[data-i]').forEach(b => b.onclick = () => { goToSetting(hits[+b.dataset.i]); });
  };
  q.oninput = paint;
  q.onfocus = () => { if (q.value) paint(); };
  q.onkeydown = (e) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); at = Math.max(0, Math.min(hits.length - 1, at + (e.key === 'ArrowDown' ? 1 : -1))); res.querySelectorAll('[data-i]').forEach((b, i) => b.classList.toggle('on', i === at)); }
    else if (e.key === 'Enter' && hits[at]) { e.preventDefault(); goToSetting(hits[at]); }
    else if (e.key === 'Escape') { q.value = ''; res.hidden = true; }
  };
  document.addEventListener('click', (e) => { if (!e.target.closest('.set-search')) res.hidden = true; });
})();

async function showSettings(sec) {
  $('page-settings').classList.remove('set-index');
  section = SECTIONS.includes(sec) ? sec : 'cameras';
  document.querySelectorAll('#side a').forEach(a => a.classList.toggle('active', a.dataset.s === section));
  // Drawn at once from the settings already here (fetched fresh behind,
  // and drawn again only if something changed meanwhile).
  if (settings && cameraCfgs) {
    const before = JSON.stringify([settings, cameraCfgs]), want = section;
    loadSettings().then(() => {
      if (page === 'settings' && section === want && JSON.stringify([settings, cameraCfgs]) !== before
        && !$('settings-body').contains(document.activeElement)) drawSettings();
    }).catch(() => {});
  } else {
    try { await loadSettings(); } catch (e) { toast(e.message, true); return; }
  }
  drawSettings();
}
function drawSettings() {
  camPreviewUnbind.splice(0).forEach(u => u());
  if (pkgUnbind) { pkgUnbind(); pkgUnbind = null; }
  const body = $('settings-body');
  // The log view is kept, and lent to the Logs section while it's open.
  const lb = $('logs-box'); if (lb.parentElement !== $('page-logs')) $('page-logs').appendChild(lb);
  ({cameras: renderCameras, storage: renderStorage, display: renderDisplay, ai: renderAi, hardware: renderHardware,
    cloud: renderCloud, backup: renderBackup, users: renderUsers, known: renderKnown, states: renderStates, parcels: renderParcels, faces: renderFaces, summary: renderSummarySettings, longlapse: renderLongLapse, notify: renderNotify, smarthome: renderSmartHome, voice: renderVoice, tasks: renderTasks, system: renderSystemSettings, watchdog: renderWatchdog, info: renderInfo,
    logs: (b) => { b.innerHTML = ''; b.appendChild($('logs-box')); showLogs(); }})[section](body);
}
function settingsTick() {
  if (section !== 'cameras') return;
  for (const row of document.querySelectorAll('#cam-table .cam-card')) {
    const c = cam(row.dataset.id); if (!c) continue;
    row.querySelector('.st').innerHTML = pillHtml(c);
    row.querySelector('.cam-err').innerHTML = camErr(c);
  }
  paintCamSummary();
}
function camErr(c) {
  const r = c.recorder || c.buffer, d = c.detect, out = streamErrors(c);
  if (!out.length && r && r.last_error && r.state !== 'recording') out.push(r.last_error);
  if (r && r.gpu_fallback) out.push('GPU failed – using CPU');
  if (d && d.ai_error) out.push('AI: ' + d.ai_error);
  return out.length ? `<div class="sub err">${esc(out.join(' · '))}</div>` : '';
}

async function saveSettings(part, msg) {
  try {
    const r = await api('api/settings', {method: 'PUT', json: part});
    toast(r.restart_required ? 'Saved. Restart GAZE to use the new address or secure (https) settings.' : (msg || 'Settings saved'));
    await loadSettings(); await refreshStatus();
    return true;
  } catch (e) { toast(e.message, true); return false; }
}
const val = (id) => $(id).value;
const num = (id) => +$(id).value;
const chk = (id) => $(id).checked;

// ---------- cameras ----------
function renderCameras(body) {
  const size = store.get('cam-size', 'l');
  body.innerHTML = `<div class="card cams-card">
    <div class="cams-head"><h2 style="margin:0">Cameras</h2><span class="muted" id="cams-sum"></span><span class="spacer" style="flex:1"></span>
      <input type="text" id="scan-nets" placeholder="Also search e.g. 192.168.5.0/24" title="Networks this computer isn't directly on (behind a router), separated by commas. Cameras on this computer's own network are found without it." style="width:200px">
      <button id="scan-cams">🔍 Scan network</button><button class="primary" id="add-cam">+ Add camera</button></div>
    <div class="cams-tools"><input type="search" id="cams-q" placeholder="Search cameras…" autocomplete="off">
      <label class="muted small">Picture size <select id="cams-size" class="small"><option value="m">Medium</option><option value="l">Large</option><option value="xl">Extra large</option></select></label></div>
    <div id="scan-out"></div>
    <div class="cam-grid sz-${size}" id="cam-table"></div>
    ${cameraCfgs.length ? '' : '<div class="empty">No cameras yet. Click “Add camera”.</div>'}</div>`;
  $('add-cam').onclick = () => openCameraDialog();
  $('scan-cams').onclick = () => scanNetwork();
  // The last scan stays (with "already added" brought up to date) until
  // Scan network is pressed again.
  if (lastScan) renderScan($('scan-out'), lastScan); else if (status && status.new_cameras) scanNetwork();
  const tb = $('cam-table');
  $('cams-size').value = size;
  $('cams-size').onchange = () => { store.set('cam-size', val('cams-size')); tb.className = 'cam-grid sz-' + val('cams-size'); };
  $('cams-q').oninput = () => { const q = val('cams-q').trim().toLowerCase(); tb.querySelectorAll('.cam-card').forEach(c => { c.hidden = !!q && !c.dataset.find.includes(q); }); };
  for (const cfg of cameraCfgs) {
    const c = cam(cfg.id);
    const el = document.createElement('div');
    el.className = 'cam-card' + (cfg.enabled ? '' : ' off');
    el.dataset.id = cfg.id;
    el.dataset.find = (cfg.name + ' ' + (c ? c.url : '')).toLowerCase();
    const sched = cfg.schedule_enabled ? `<span class="chip">🕒 ${cfg.schedule.days.map(d => DAYS[d]).join(', ')} ${esc(cfg.schedule.start)}–${esc(cfg.schedule.end)}</span>` : '';
    const det = cfg.detect.ai ? '<span class="chip ai">AI</span>' : cfg.detect.motion ? '<span class="chip">Motion</span>' : '';
    // (Icons on the name's line, next to AI: no extra line on the card.)
    const feats = [cfg.ptz && cfg.ptz.enabled ? '<span class="chip" title="Pan / tilt / zoom">PTZ</span>' : '', cfg.talk ? '<span class="chip ico" title="Talk through its speaker">🎙</span>' : '', cfg.sound && cfg.sound.enabled ? '<span class="chip ico" title="Sound detection">🔊</span>' : '', (cfg.privacy || []).length ? '<span class="chip ico" title="Privacy areas">🙈</span>' : ''].join('');
    el.innerHTML = `<div class="surface camprev"><img alt=""><div class="msg">${cfg.enabled ? 'Connecting…' : 'Camera off'}</div><div class="st">${c ? pillHtml(c) : ''}</div></div>
      <div class="cam-body"><div class="cam-name"><b>${esc(cfg.name)}</b>${det}${feats}<span class="cam-sub" title="${esc(MODE_TEXT[cfg.record_mode] || '')}">${esc(MODE_TEXT[cfg.record_mode] || '')}</span></div>
        ${c && c.record_check ? `<div class="warnc small">⚠ ${esc(c.record_check)}</div>` : ''}
        ${sched ? `<div class="cam-chips">${sched}</div>` : ''}
        <div class="cam-err">${c ? camErr(c) : ''}</div>
        <div class="cam-acts"><button class="small primary" data-a="edit">✎ Edit</button><button class="small" data-a="live">▶ Live</button><span style="flex:1"></span><button class="small" data-a="clone">Clone</button><button class="small danger" data-a="del">Delete</button></div></div>`;
    const img = el.querySelector('img');
    img.onload = () => el.querySelector('.msg').hidden = true;
    camPreviewUnbind.push(Live.bind(img, cfg.id, 'sub'));
    // Clicking the card (picture, name, details) opens its settings; "▶ Live" opens the feed.
    el.onclick = (e) => { if (!e.target.closest('button, a, input, select')) openCameraDialog(cfg.id); };
    el.querySelector('[data-a=edit]').onclick = () => openCameraDialog(cfg.id);
    el.querySelector('[data-a=live]').onclick = () => location.hash = '#live/' + enc(cfg.id);
    el.querySelector('[data-a=clone]').onclick = () => openCameraDialog(cfg.id, true);
    el.querySelector('[data-a=del]').onclick = () => deleteCamera(cfg.id);
    tb.appendChild(el);
  }
  paintCamSummary();
}
function paintCamSummary() {
  const el = $('cams-sum'); if (!el) return;
  const cs = cameraCfgs.map(c => cam(c.id)).filter(Boolean);
  const rec = cs.filter(c => c.recorder && c.recorder.state === 'recording').length, bad = cs.filter(c => streamErrors(c).length).length;
  el.textContent = `${cameraCfgs.length} camera${cameraCfgs.length === 1 ? '' : 's'} · ${rec} recording${bad ? ` · ${bad} with problems` : ''}`;
}

async function deleteCamera(id) {
  const cfg = cameraCfgs.find(c => c.id === id);
  if (!confirm(`Delete camera "${cfg.name}"?`)) return;
  const delRecs = confirm(`Also delete all recordings and alerts from "${cfg.name}"?\n\nOK = delete them\nCancel = keep them on disk`);
  // Gone from the list straight away (deleting recordings can take a while).
  document.querySelectorAll(`#cam-table .cam-card[data-id="${CSS.escape(id)}"]`).forEach(r => r.remove());
  cameraCfgs = cameraCfgs.filter(c => c.id !== id);
  if (status) status.cameras = status.cameras.filter(c => c.id !== id);
  dashSync();
  try { await api(`api/cameras/${enc(id)}?delete_recordings=${delRecs}`, {method: 'DELETE'}); toast('Camera deleted'); }
  catch (e) { toast(e.message, true); }
  await refreshStatus(); if (page === 'settings') showSettings('cameras');
}

// ---------- network scan ----------
function guessBrand(f) {
  const t = `${f.manufacturer} ${f.hardware} ${f.name}`.toLowerCase();
  const map = [['hikvision', 'hikvision'], ['hilook', 'hikvision'], ['annke', 'hikvision'], ['dahua', 'dahua'], ['amcrest', 'dahua'], ['lorex', 'dahua'],
    ['reolink', 'reolink'], ['tp-link', 'tapo'], ['tapo', 'tapo'], ['vigi', 'tapo'], ['uniview', 'uniview'], ['unv', 'uniview'], ['axis', 'axis'],
    ['hanwha', 'hanwha'], ['wisenet', 'hanwha'], ['samsung', 'hanwha'], ['foscam', 'foscam'], ['swann', 'swann'], ['ezviz', 'ezviz']];
  const m = map.find(([k]) => t.includes(k));
  return m ? m[1] : (f.onvif_port ? 'onvif' : 'generic');
}
// Look for cameras (Settings → Cameras, or the Live page before the first
// camera); `ids`: the button, the results box and the extra-networks box.
async function scanNetwork(ids = {btn: 'scan-cams', out: 'scan-out', nets: 'scan-nets'}) {
  const out = $(ids.out), btn = $(ids.btn), label = btn.textContent;
  btn.disabled = true; btn.textContent = 'Scanning…';
  out.innerHTML = '<div class="hint" style="margin:8px 0"><span class="spinner small"></span> Looking for cameras on your network (about 5 seconds)…</div>';
  let found = [];
  const nets = ($(ids.nets) && val(ids.nets).trim()) || '';
  store.set('scan-nets', nets);
  try { found = await api('api/discover', {method: 'POST', json: {networks: nets}}); } catch (e) { btn.disabled = false; btn.textContent = label; out.innerHTML = `<div class="err">${esc(e.message)}</div>`; return; }
  btn.disabled = false; btn.textContent = label;
  if (out.id === 'scan-out') lastScan = found;
  renderScan(out, found);
}
let lastScan = null;
// Is a camera at this address already set up?
function ipAdded(ip) {
  const re = new RegExp('(^|[/@])' + ip.replace(/\./g, '\\.') + '([:/]|$)');
  return cameraCfgs.some(c => [c.url, c.live_url, c.talk_url, c.onvif && c.onvif.host].some(u => u && re.test(u)));
}
function renderScan(out, found) {
  if (!out) return;
  if (!found.length) { out.innerHTML = '<div class="hint" style="margin:8px 0">No cameras answered. Check that ONVIF is turned on in the camera. A camera on a network this computer is not on (behind another router) is found by adding that network, e.g. 192.168.5.0/24, in the box next to Scan network.</div>'; return; }
  out.innerHTML = `<div class="scan-res"><b>Found on the network</b> <span class="muted">(${found.length})</span>
    <table><tbody>${found.map((f, i) => `<tr><td><b>${esc(f.ip)}</b></td><td>${esc([f.manufacturer, f.hardware, f.name].filter(Boolean).join(' · ') || (f.rtsp ? 'Device with a video stream (RTSP)' : 'Device'))}</td>
      <td>${f.onvif_port ? '<span class="tag">ONVIF</span>' : ''}${f.rtsp ? '<span class="tag">RTSP</span>' : ''}</td>
      <td style="text-align:right">${f.added || ipAdded(f.ip) ? '<span class="muted">already added</span>' : `<button type="button" class="small primary" data-add="${i}">+ Add</button>${cameraCfgs.length ? ` <button type="button" class="small" data-clone="${i}" title="Add it with the settings of a camera you already have">⧉ Clone add</button>` : ''}`}</td></tr>`).join('')}</tbody></table></div>`;
  out.querySelectorAll('[data-add]').forEach(b => b.onclick = async () => {
    const f = found[+b.dataset.add];
    await openCameraDialog();
    // Fill in the quick setup: brand, address and a name; the login is up to you.
    $('c-name').value = scanName(f);
    $('q-ip').value = f.ip;
    $('q-brand').value = guessBrand(f);
    $('q-brand').onchange(); tapoDefaults();
    if (f.onvif_port && $('p-port')) $('p-port').value = f.onvif_port;
    $('q-user').focus();
    toast('Enter the camera’s login, then Test connection');
  });
  // Clone add: choose which camera's settings to copy, then only the
  // address (and name) changes.
  out.querySelectorAll('[data-clone]').forEach(b => b.onclick = () => {
    const f = found[+b.dataset.clone], td = b.parentElement;
    const go = async (srcId) => {
      await openCameraDialog(srcId, true);
      $('c-name').value = scanName(f);
      $('q-ip').value = f.ip; $('q-ip').oninput();
      toast('Settings copied — check the login, then Test connection');
    };
    if (cameraCfgs.length === 1) return go(cameraCfgs[0].id);
    td.innerHTML = `<select class="small" title="Copy the settings of this camera"><option value="">Copy settings from…</option>${cameraCfgs.map(c => `<option value="${esc(c.id)}">${esc(c.name)}</option>`).join('')}</select> <button type="button" class="small" title="Cancel">✕</button>`;
    const sel = td.querySelector('select');
    sel.onchange = () => { if (sel.value) { const v = sel.value; renderScan(out, found); go(v); } };
    td.querySelector('button').onclick = () => renderScan(out, found);
    sel.focus();
  });
}
// A name for a camera found on the network.
function scanName(f) { return f.name || `${(f.manufacturer || 'Camera')} ${f.ip.split('.').pop()}`; }
// The cameras found on the network: the last scan, or a quiet scan the first
// time (null if it fails). One scan at a time.
let foundScan = null;
function foundCameras() {
  if (lastScan) return Promise.resolve(lastScan);
  if (!foundScan) foundScan = api('api/discover', {method: 'POST', json: {networks: store.get('scan-nets', '') || ''}})
    .then(r => { lastScan = r; return r; }).catch(() => null).finally(() => { foundScan = null; });
  return foundScan;
}
// The address list of the camera window: found cameras not yet added.
function fillIpList(list) {
  const dl = $('q-ip-found'); if (!dl) return;
  dl.innerHTML = list.filter(f => !f.added && !ipAdded(f.ip))
    .map(f => `<option value="${esc(f.ip)}" label="${esc([f.manufacturer, f.hardware, f.name].filter(Boolean).join(' · ') || (f.rtsp ? 'Video stream (RTSP)' : 'Device'))}"></option>`).join('');
}

function tapoDefaults() {
  if (val('q-brand') !== 'tapo') return;
  $('c-transport').value = 'udp';
  if ($('p-port')) $('p-port').value = 2020;
}
// Common RTSP URL formats. {auth} = user:password@
const BRANDS = [
  ['hikvision', 'Hikvision / Annke / HiLook / HiWatch', 554, '/Streaming/Channels/{ch}01', '/Streaming/Channels/{ch}02'],
  ['hikold', 'Hikvision (older firmware)', 554, '/h264/ch{ch}/main/av_stream', '/h264/ch{ch}/sub/av_stream'],
  ['dahua', 'Dahua', 554, '/cam/realmonitor?channel={ch}&subtype=0', '/cam/realmonitor?channel={ch}&subtype=1'],
  ['amcrest', 'Amcrest', 554, '/cam/realmonitor?channel={ch}&subtype=0', '/cam/realmonitor?channel={ch}&subtype=1'],
  ['lorex', 'Lorex (Dahua-based)', 554, '/cam/realmonitor?channel={ch}&subtype=0', '/cam/realmonitor?channel={ch}&subtype=1'],
  ['imou', 'Imou', 554, '/cam/realmonitor?channel={ch}&subtype=0', '/cam/realmonitor?channel={ch}&subtype=1'],
  ['reolink', 'Reolink (H.264)', 554, '/h264Preview_0{ch}_main', '/h264Preview_0{ch}_sub'],
  ['reolink265', 'Reolink (H.265 / 4K)', 554, '/Preview_0{ch}_main', '/Preview_0{ch}_sub'],
  ['tapo', 'TP-Link Tapo / VIGI', 554, '/stream1', '/stream2'],
  ['uniview', 'Uniview (UNV)', 554, '/media/video1', '/media/video2'],
  ['axis', 'Axis', 554, '/axis-media/media.amp', '/axis-media/media.amp?resolution=640x360'],
  ['hanwha', 'Hanwha / Wisenet / Samsung', 554, '/profile2/media.smp', '/profile3/media.smp'],
  ['foscam', 'Foscam', 88, '/videoMain', '/videoSub'],
  ['swann', 'Swann', 554, '/ch0{ch}/0', '/ch0{ch}/1'],
  ['ezviz', 'EZVIZ (password = verification code)', 554, '/h264/ch{ch}/main/av_stream', '/h264/ch{ch}/sub/av_stream'],
  ['eufy', 'Eufy (RTSP turned on)', 554, '/live0', ''],
  ['wyze', 'Wyze (RTSP firmware)', 554, '/live', ''],
  ['milesight', 'Milesight', 554, '/main', '/sub'],
  ['bosch', 'Bosch', 554, '/video?inst=1', '/video?inst=2'],
  ['vivotek', 'Vivotek', 554, '/live.sdp', '/live2.sdp'],
  ['panasonic', 'Panasonic / i-PRO', 554, '/MediaInput/h264/stream_1', '/MediaInput/h264/stream_2'],
  ['instar', 'INSTAR', 554, '/11', '/12'],
  ['dlink', 'D-Link', 554, '/live1.sdp', '/live2.sdp'],
  ['onvif', 'Generic ONVIF (Vstarcam, Sricam …)', 554, '/onvif1', '/onvif2'],
  ['generic', 'Other (stream1 / stream2)', 554, '/stream1', '/stream2'],
];
// The brand whose usual main-stream address (channel 1) this one ends with.
function brandOfUrl(url) {
  const path = (String(url || '').match(/^rtsps?:\/\/[^/]+(\/.*)$/i) || [])[1];
  if (!path) return '';
  const b = BRANDS.find(x => x[0] !== 'generic' && x[3] && path.toLowerCase() === x[3].replaceAll('{ch}', '1').toLowerCase());
  return b ? b[0] : '';
}
function brandUrl(brand, which) {
  const b = BRANDS.find(x => x[0] === brand); if (!b) return '';
  const path = which === 'main' ? b[3] : b[4]; if (!path) return '';
  // The brand's usual port and channel 1 (change them in the stream addresses).
  const ip = val('q-ip').trim() || '192.168.1.100', port = b[2], ch = '1';
  const user = val('q-user').trim(), pass = $('q-pass').value;
  const auth = user ? `${enc(user)}${pass ? ':' + enc(pass) : ''}@` : '';
  return `rtsp://${auth}${ip}:${port}${path.replaceAll('{ch}', ch)}`;
}
// Put the quick-setup IP and login into an existing stream URL,
// keeping its path (e.g. /Streaming/Channels/102).
function rewriteUrl(u) {
  const m = u.trim().match(/^(rtsps?:\/\/)(?:([^@\/]*)@)?([^:\/?#]+)(?::(\d+))?(.*)$/i);
  if (!m) return u;
  const ip = val('q-ip').trim() || m[3], port = m[4];
  const user = val('q-user').trim(), pass = $('q-pass').value;
  // Keep the URL's own login unless a new one is typed.
  const auth = user ? `${enc(user)}${pass ? ':' + enc(pass) : ''}@` : (m[2] ? m[2] + '@' : '');
  return `${m[1]}${auth}${ip}${port ? ':' + port : ''}${m[5]}`;
}
// Fill the quick-setup fields from an existing URL.
function parseUrl(u) {
  try {
    const x = new URL(u.replace(/^rtsps?:/, 'http:'));
    return {ip: x.hostname, port: x.port, user: decodeURIComponent(x.username), pass: decodeURIComponent(x.password)};
  } catch (e) { return null; }
}

let editingId = null, cloneMode = false;
// Changed since the camera window was opened or last saved.
let camDirty = false;
const previewImgs = [];
function stopPreviews() { previewImgs.splice(0).forEach(i => i.removeAttribute('src')); }

// Changes each time a camera's settings window is opened.
let camDlgGen = 0;
async function openCameraDialog(id, clone) {
  camDlgGen++;
  if (!settings) await loadSettings().catch(() => {});
  if (!sysinfo) sysinfo = await api('api/system').catch(() => null);
  editingId = clone ? null : (id || null); cloneMode = !!clone;
  const base = id ? cameraCfgs.find(c => c.id === id) : null;
  const c = base ? JSON.parse(JSON.stringify(base)) : {
    name: '', enabled: true, url: '', live_url: '', rtsp_transport: 'tcp', record_mode: 'continuous', schedule_enabled: false,
    schedule: {days: [0,1,2,3,4,5,6], start: '18:00', end: '07:00'}, record_audio: true, live_sound: true, talk: false, talk_chime: true, talk_url: '', transcode: false, record_fps: 0,
    segment_seconds: 0, storage_dir: '', retention_days: 0, max_storage_gb: 0,
    osd: {custom: false, show_name: true, name_corner: 'bl', show_clock: true, clock_corner: 'tl', clock_format: '', show_status: true, status_corner: 'tr',
      show_detections: true, detections_corner: 'bl', show_fps: false, fps_corner: 'tl', text: '', text_corner: 'br'},
    view: {grid_quality: 'auto', grid_fps: 0, hd_fps: 0},
    ptz: {enabled: false, host: '', port: 80, username: '', password: '', speed: 0.5, invert_pan: false, invert_tilt: false},
    detect: {motion: true, min_contrast: 24, min_object_px: 300, make_time_ms: 500, min_travel_px: 0, mask: '', ai: false, objects: ['person','vehicle'], min_confidence: 0.7, trigger: 'objects', pre_seconds: 3, post_seconds: 15, join_seconds: 120, fps: 5, ai_interval: 0.5, hd_frames: 8, ignore_parked: true, ignore_animals: true, ai_ignores_mask: true, parked_seconds: 60}};
  if (clone) c.name = c.name + ' (copy)';
  const q = parseUrl(c.url) || {};
  // A new camera: the login of the camera added last (most cameras in one
  // home share it) — change it if this one's is different.
  let sameLogin = null;
  if (!id && !clone && !q.user) {
    const last = [...cameraCfgs].reverse().map(x => ({c: x, u: parseUrl(x.url)})).find(x => x.u && x.u.user);
    if (last) { q.user = last.u.user; q.pass = last.u.pass; sameLogin = last.c.name; }
  }
  // The usual objects, plus any this camera already watches for.
  const objs = [...new Set([...((sysinfo && sysinfo.ai_objects) || ['person','vehicle']), ...canonKinds(c.detect.objects)])];
  const more = ((sysinfo && sysinfo.ai_more) || []).filter(o => !objs.includes(o));
  const aiOn = settings && settings.ai.provider !== 'none';
  const brandOpts = '<option value="">Choose brand…</option>' + BRANDS.map(b => `<option value="${b[0]}">${esc(b[1])}</option>`).join('');
  const segOpts = [[0, 'Default (' + fmtDur(settings ? settings.storage.segment_seconds : 300) + ')'], [1, '1 second'], [5, '5 seconds'], [10, '10 seconds'], [15, '15 seconds'], [300, '5 minutes'], [900, '15 minutes'], [1800, '30 minutes'], [3600, '1 hour'], [7200, '2 hours'], [21600, '6 hours'], [86400, 'One long file per day']];
  $('f-cam').innerHTML = `
    <div class="head"><h2 id="c-title">${clone ? 'Clone camera' : id ? esc(c.name) : 'Add camera'}</h2>
      ${id && !clone && cameraCfgs.length > 1 ? (() => { const i = cameraCfgs.findIndex(x => x.id === id); return `<span class="cam-nav"><button type="button" class="small" data-nav="-1" title="Previous camera">◀</button><span class="muted small">${i + 1} of ${cameraCfgs.length}</span><button type="button" class="small" data-nav="1" title="Next camera">▶</button></span>`; })() : ''}
      <button type="button" class="small" data-close>✕</button></div>
    <div class="body">
      <div class="tabs" id="c-tabs"><button type="button" data-t="general" class="active">Connection</button><button type="button" data-t="picture">Picture</button><button type="button" data-t="recording">Recording</button><button type="button" data-t="detection">Motion</button><button type="button" data-t="ai">AI</button><button type="button" data-t="zones">Zones</button><button type="button" data-t="audio">Sound</button><button type="button" data-t="osd">On-screen display</button><button type="button" data-t="ptz">Pan / tilt / zoom</button><button type="button" data-t="device">ONVIF</button>${id && !clone ? '<button type="button" data-t="log" title="This camera\u2019s own log: what the camera itself detects, its alerts, its connection">Log</button>' : ''}</div>
      <div data-tab="general" class="form">
        <label for="c-name">Name</label><div><input type="text" id="c-name" required value="${esc(c.name)}" placeholder="Front door"></div>
        <span></span><label class="check"><input type="checkbox" id="c-enabled" ${c.enabled ? 'checked' : ''}> Camera enabled</label>
        <span class="c-restart" hidden></span><div class="c-restart row" hidden><button type="button" id="c-restart">⟳ Restart camera</button><span class="hint" id="c-restart-info"></span></div>
        <h3>Camera address and login</h3>
        <label for="q-brand">Camera brand</label>
        <div><div class="row"><select id="q-brand">${brandOpts}</select></div>
          <div class="hint">Pick the brand and fill in the address and login: the stream addresses below are filled in for you. The brand is remembered.</div></div>
        <label for="q-ip">IP address</label><div class="row"><input type="text" id="q-ip" value="${esc(q.ip || '')}" placeholder="192.168.1.100" style="flex:2"${id && !clone ? '' : ' list="q-ip-found" autocomplete="off"'}>${id && !clone ? '' : '<datalist id="q-ip-found"></datalist>'}<button type="button" id="q-web" title="Open the camera's own web page (its settings) in a new tab">🌐 Camera's page</button></div>
        <label for="q-user">Camera login</label><div><div class="row"><input type="text" id="q-user" value="${esc(q.user || '')}" placeholder="username" style="flex:1" autocomplete="off"><input type="password" id="q-pass" value="${esc(q.pass || '')}" placeholder="password" style="flex:1" autocomplete="new-password"></div>
          ${sameLogin ? `<div class="hint" id="q-same">The same login as ${esc(sameLogin)} — change it if this camera's is different.</div>` : ''}</div>
        <h3>Video streams</h3>
        <label for="c-url">Main stream (HD)${tip('The camera’s full-quality video address, usually starting rtsp://. Example: rtsp://admin:password@192.168.1.50:554/stream1 — the brand list fills it in for you.')}</label>
        <div><input type="text" id="c-url" required value="${esc(c.url)}" placeholder="rtsp://user:password@192.168.1.50:554/stream1"></div>
        <label for="c-live">Sub-stream (low resolution)${tip('A second, smaller video most cameras also send (often …/stream2 or subtype=1). GAZE uses it for the camera grid, motion detection and AI, so the computer works much less. Optional, but recommended.')}</label>
        <div><input type="text" id="c-live" value="${esc(c.live_url)}" placeholder="Optional – e.g. …/stream2">
          <div class="hint">Used for the live grid, motion detection and AI. Saves a lot of CPU.</div></div>
        <label for="c-transport">Connection type${tip('How the video travels from the camera. TCP is reliable and right for most cameras. Tapo cameras are much smoother with UDP (chosen for you when you pick the Tapo brand). Try the other one if a camera stutters or won’t connect.')}</label>
        <div><select id="c-transport"><option value="tcp">TCP — reliable (recommended)</option><option value="udp">UDP</option></select></div>
        <span></span><div><button type="button" id="c-test">▶ Test connection</button><div id="c-probe"></div></div>
        <h3>Broadcast live</h3>
        <label for="c-rtmp">Stream live${tip('Broadcast this camera live on YouTube, Facebook, Twitch or any RTMP server \u2014 a bird feeder, the view, the weather. In YouTube Studio: Create \u2192 Go live \u2192 Stream, and copy the stream key into the box here. The camera\u2019s own video is passed through, so it costs almost nothing (H.265 cameras are converted).')}</label>
        <div><label class="check"><input type="checkbox" id="c-rtmp-on" ${c.stream_live ? 'checked' : ''}> Stream this camera live</label>
          ${(() => { const r = rtmpSplit(c.stream_url || ''); return `<div class="row" style="margin-top:6px"><select id="c-rtmp-to" style="flex:0 0 auto">${RTMP_SERVICES.map(([k, t]) => `<option value="${k}" ${r.to === k ? 'selected' : ''}>${t}</option>`).join('')}</select>
          <input type="password" id="c-rtmp" value="${esc(r.key)}" placeholder="${r.to === 'other' ? 'rtmp://server/app/stream-key' : 'Stream key'}" autocomplete="off" style="flex:1"></div>`; })()}
          <div class="hint">${(() => { const st = id && cam(id) && cam(id).streaming; return !st ? 'The address includes your stream key: keep it private.' : st.live ? `<span class="okc">● Live since ${fmtTime(st.since)}</span>` : `<span class="errc">● ${esc(st.error || 'Not streaming')}</span>`; })()}</div></div>
      </div>

      <div data-tab="picture" class="form" hidden>
        <h3 class="first">Turn the picture</h3>
        <label for="c-rotate">Rotate picture</label>
        <div><select id="c-rotate">${[[0, 'No rotation'], [90, '90° clockwise'], [180, '180° (upside down)'], [270, '90° anticlockwise']].map(([v, t]) => `<option value="${v}" ${(c.rotate || 0) === v ? 'selected' : ''}>${t}</option>`).join('')}</select>
          <div class="hint">For cameras mounted sideways or upside down: live view, alerts and new recordings are turned the right way.</div></div>
        <h3>Fisheye</h3>
        <label>Fisheye (360°) camera${tip('For cameras with a round, fisheye picture: the live view and snapshots become a normal flat picture of one direction \u2014 choose where to look and how wide. Recordings keep the whole circle, so nothing outside the view is lost. Example: point the view at the front gate.')}</label>
        <div><label class="check"><input type="checkbox" id="c-fe" ${c.dewarp && c.dewarp.enabled ? 'checked' : ''}> Show a flat picture instead of the circle</label>
          <div class="fe-sl" style="margin-top:6px">${[['yaw', 'Look left / right', -180, 180, 0], ['pitch', 'Look up / down', -90, 90, 0], ['width', 'Width of view (smaller = zoomed in)', 30, 160, 100], ['lens', 'Lens angle', 120, 360, 180]].map(([k, t, a, b, d]) => `<label class="muted small" style="display:flex;gap:8px;align-items:center;margin:2px 0"><span style="width:240px">${t}</span><input type="range" id="c-fe-${k}" min="${a}" max="${b}" value="${(c.dewarp && c.dewarp[k] != null) ? c.dewarp[k] : d}" style="flex:1"><span id="c-fe-${k}-v" style="width:44px">${(c.dewarp && c.dewarp[k] != null) ? c.dewarp[k] : d}°</span></label>`).join('')}</div>
          <div class="hint">Save, then look at the camera's live view to check the direction.</div></div>
        <h3>Privacy</h3>
        <label>Privacy areas${tip('Black out parts of the picture for good \u2014 a neighbour\u2019s window or garden, a public footpath. They\u2019re black in the live view, new recordings, snapshots and alert pictures, and nothing is ever detected there. This camera\u2019s recordings are then converted while recording (more work for the computer), and its live view uses pictures instead of smooth video. Recordings made before stay as they are.')}</label>
        <div><div class="surface priv-ed" id="c-priv" style="aspect-ratio:16/9;max-width:560px;touch-action:none"><img alt="" style="object-fit:fill"><div class="msg">${id && !clone ? '' : 'Save the camera first to see its picture here.'}</div>
            <canvas id="c-priv-grid" width="160" height="90" style="position:absolute;inset:0;width:100%;height:100%;image-rendering:pixelated;cursor:crosshair"></canvas></div>
          <div class="row mask-tools" style="margin-top:6px">
            <div class="seg" id="c-priv-tool"><button type="button" class="small on" data-v="paint">🖌 Draw</button><button type="button" class="small" data-v="erase">⌫ Erase</button></div>
            <label class="muted small" style="margin:0">Brush size <select id="c-priv-brush" class="small"><option value="1">Fine</option><option value="3">Small</option><option value="7" selected>Medium</option><option value="15">Large</option><option value="30">Extra large</option></select></label>
            <button type="button" class="small" id="c-priv-clear">Clear all</button></div>
          <div class="hint" style="margin:4px 0 0">Draw over the picture to black out an area (shown dark red here); switch to Erase to take it back. Right-click (or hold Shift) erases too.</div>
          <div class="row" style="margin-top:8px;flex-wrap:wrap;gap:12px"><b class="small">Black out in:</b>${[['home', 'Home'], ['away', 'Away'], ['night', 'Night']].map(([k, t]) => `<label class="check" style="margin:0"><input type="checkbox" class="c-priv-mode" value="${k}" ${(c.privacy_modes || ['home', 'away', 'night']).includes(k) ? 'checked' : ''}> ${t}</label>`).join('')}</div>
          <div class="hint" style="margin:2px 0 0">The areas are only blacked out while GAZE is in a ticked mode (Home, Away or Night — the switch at the top). In the others the whole picture shows and is recorded; the camera reconnects for a moment when the mode changes. Recordings made while blacked out stay blacked out.</div></div>
        <h3>Live view</h3>
        <span></span><div class="hint" style="margin:0">Which stream the Live page shows (Stream 1 / Stream 2) is chosen on the Live page itself, for each camera or all of them.</div>
        ${(() => { const v = c.view || {}, l = status.live, fpsOpts = (cur, def) => [0, 1, 2, 5, 10, 15, 20, 25, 30].map(f => `<option value="${f}" ${f === (cur || 0) ? 'selected' : ''}>${f ? f + ' fps' : 'Default (' + def + ')'}</option>`).join('');
          return `<label for="c-vg">Smoothness in the grid${tip('Pictures per second (fps) in the Live grid. Higher is smoother but uses more of the computer. Default follows Settings → Live view & display.')}</label><div><select id="c-vg">${fpsOpts(v.grid_fps, l.fps)}</select></div>
        <label for="c-vh">Smoothness when opened${tip('Pictures per second (fps) when you open this camera or watch it full screen.')}</label><div><select id="c-vh">${fpsOpts(v.hd_fps, l.hd_fps)}</select>
          <div class="hint">“Default” follows Settings → Live view &amp; display.</div></div>`; })()}
      </div>

      <div data-tab="recording" class="form" hidden>
        <label>Recording mode</label>
        <div class="radio-cards" style="grid-template-columns:1fr">
          ${[['continuous', 'HD 24/7', 'Records the main stream around the clock.'],
             ['continuous_plus_events', 'HD 24/7 plus HD alert clips', 'Full quality around the clock, and each alert also saved as its own full-quality clip — kept for as long as Storage → “Keep alerts for” says, even after the 24/7 footage around it is deleted to make room. Uses a little more space.'],
             ['continuous_sub', 'Sub-stream 24/7', 'Records the low-resolution stream around the clock. Uses much less space.'],
             ['sub_plus_events', 'Sub-stream 24/7 plus HD alerts', 'Low-res around the clock, plus full-quality clips around motion/AI alerts.'],
             ['events', 'HD on alerts only', 'Only full-quality clips around motion/AI alerts. Uses the least space.'],
             ['off', 'Off', 'Live view (and alerts) only, nothing recorded.']]
            .map(([v, t, d]) => `<label><input type="radio" name="c-mode" value="${v}" ${c.record_mode === v ? 'checked' : ''}><b>${t}</b><small>${d}</small></label>`).join('')}
        </div>
        <span></span><div class="hint warnc" id="c-mode-warn" hidden></div>
        <span></span><div class="hint" id="c-mode-hint">Alert modes keep a rolling buffer of full-quality video, so each clip includes the seconds <i>before</i> the alert (set under Motion &amp; AI).</div>
        <span></span><label class="check"><input type="checkbox" id="c-sched-on" ${c.schedule_enabled ? 'checked' : ''}> Only record on a schedule</label>
        <label class="sched">Schedule</label>
        <div class="sched"><div class="chips" id="c-days">${DAYS.map((d, i) => `<label><input type="checkbox" value="${i}" ${c.schedule.days.includes(i) ? 'checked' : ''}>${d}</label>`).join('')}</div>
          <div class="row" style="margin-top:8px"><input type="time" id="c-start" value="${esc(c.schedule.start)}" style="width:auto"><span class="muted">to</span><input type="time" id="c-end" value="${esc(c.schedule.end)}" style="width:auto"></div>
          <div class="hint">If the end is earlier than the start, recording runs overnight. Same start and end = all day.</div></div>
        <h3>Video</h3>
        <span></span><div><label class="check"><input type="checkbox" id="c-tlcopy" ${c.timeline_copy !== false ? 'checked' : ''}> Also record the sub-stream, for a quick timeline</label>
          <div class="hint">With “HD 24/7”: the sub-stream is recorded too, so the timeline opens and scrubs instantly (alerts and downloads still use HD). Uses roughly 5–15% extra space.</div></div>
        <label for="c-fps">Recording frame rate${tip('Pictures per second saved in recordings. Fewer saves space (10 fps uses about a third of 30 fps) but the computer has to re-encode the video. “Camera’s own” keeps it exactly as sent.')}</label>
        <div><select id="c-fps">${[0, 1, 2, 5, 10, 12, 15, 20, 25, 30].map(f => `<option value="${f}" ${c.record_fps === f ? 'selected' : ''}>${f ? f + ' fps' : "Camera's own (no re-encoding)"}</option>`).join('')}</select>
          <div class="hint">A lower frame rate saves space but re-encodes the video (uses the GPU encoder if set up).</div></div>
        <span></span><div><label class="check"><input type="checkbox" id="c-transcode" ${c.transcode ? 'checked' : ''}> Convert recordings to H.264${tip('H.265 (HEVC) is a newer video format some cameras use; not every browser or phone can play it. Converting to H.264 makes recordings play everywhere, but uses more of the computer while recording.')}</label>
          <div class="hint">For H.265 cameras, so recordings play in every browser.</div></div>
        <label for="c-seg">File length${tip('Recordings are saved as a series of files of this length. Shorter files are quicker to open and download; it doesn’t change how much is kept. 5 minutes suits most cameras. Files of a few seconds make thousands of files a day (slower browsing and time-lapse previews), and can’t be shorter than the camera’s keyframe interval.')}</label>
        <div><select id="c-seg">${segOpts.map(([v, t]) => `<option value="${v}" ${c.segment_seconds === v ? 'selected' : ''}>${t}</option>`).join('')}</select></div>
        <h3>Storage</h3>
        <label for="c-dir">Storage folder</label>
        <div><div class="row"><input type="text" id="c-dir" value="${esc(c.storage_dir)}" placeholder="Default: ${esc(settings ? settings.storage.dir : 'recordings')}" style="flex:1"><button type="button" id="c-browse">Browse…</button></div>
          ${id && !clone ? `<label class="check" id="c-move-row" hidden><input type="checkbox" id="c-move" checked> Move existing recordings to the new folder</label>` : ''}
          <div class="hint">Any folder this computer can write to: another drive (<code>D:\\NVR</code>), a NAS (<code>\\\\NAS\\cameras</code> or <code>/mnt/nas</code>), or a synced cloud folder (<code>G:\\My Drive\\NVR</code> with Google Drive for desktop). A sub-folder named after the camera is created.</div></div>
        <label for="c-ret">Keep recordings for</label>
        <div class="row"><input type="number" id="c-ret" min="0" value="${c.retention_days}" style="width:110px"><span class="muted">days (0 = use the default, ${settings ? settings.storage.retention_days : 14})</span></div>
        <label for="c-max">Space for this camera${tip('The most disk space this camera’s recordings may use. When it’s full, the oldest recordings are deleted. Example: 200 GB keeps roughly 2 weeks of a 4 MP camera recording 24/7.')}</label>
        <div class="row"><input type="number" id="c-max" min="0" step="0.5" value="${c.max_storage_gb}" style="width:110px"><span class="muted">GB (0 = no limit; oldest recordings are deleted above it)</span></div>
      </div>

      <div data-tab="detection" class="form" hidden>
        <span></span><label class="check"><input type="checkbox" id="d-motion" ${c.detect.motion ? 'checked' : ''}> Motion detection</label>
        <label for="d-contrast">Sensitivity</label>
        <div><div class="row"><input type="range" id="d-contrast" min="4" max="100" value="${c.detect.min_contrast}" style="flex:1"><span id="d-contrast-v" class="muted" style="width:40px">${c.detect.min_contrast}</span></div>
          <div class="hint">How big a change in brightness counts as movement. Lower = more sensitive (night and infrared pictures may need lower); higher ignores noise, shadows and small light changes.</div></div>
        <label for="d-objpx">Smallest movement${tip('Moving things smaller than this are ignored. Example: rain and insects are under 50 px; a person far away about 200 px; a person close up 2,000 px or more. Watch the live readout below while someone walks past to choose.')}</label>
        <div><div class="row"><input type="number" id="d-objpx" step="any" min="0" max="230400" value="${c.detect.min_object_px}" style="width:120px"><span class="muted">pixels (of a 640×360 picture)</span></div>
          <div class="hint">Moving areas smaller than this are ignored (rain, insects, noise). For scale: a person filling a quarter of the picture height ≈ 2,000 px; far away ≈ 200 px. Use the live readout below to choose.</div></div>
        <label for="d-make">Must move for${tip('Movement has to last this long before it counts. Example: 0.5 s ignores a flash of headlights or a bird flying past.')}</label>
        <div class="row"><input type="number" id="d-make" min="0" max="30" step="0.1" value="${c.detect.make_time_ms / 1000}" style="width:120px"><span class="muted">seconds of motion before it triggers</span></div>
        <label for="d-travel">Must move at least${tip('Something has to move this far across the picture to count. Ignores trees, bushes and flags that sway in place. 0 = off.')}</label>
        <div class="row"><input type="number" id="d-travel" min="0" max="640" step="10" value="${c.detect.min_travel_px}" style="width:120px"><span class="muted">pixels (0 = off). Ignores trees and flags moving in place. <span style="color:#22c55e">Green ring</span> on the picture below: how far something must move.</span></div>
        <label>Ignore areas</label>
        <div><div class="surface" id="d-mask" style="aspect-ratio:16/9;max-width:560px;touch-action:none;cursor:crosshair">
            <img alt="" id="d-mask-img" style="object-fit:fill"><div class="msg" id="d-mask-msg">${id && !clone ? '' : 'Save the camera first to see its picture here.'}</div>
            <canvas id="d-mask-grid" width="160" height="90" style="position:absolute;inset:0;width:100%;height:100%;image-rendering:pixelated"></canvas>
            <svg id="d-mask-boxes" style="position:absolute;inset:0;width:100%;height:100%;pointer-events:none" viewBox="0 0 1 1" preserveAspectRatio="none"></svg></div>
          <div class="row mask-tools" style="margin-top:6px">
            <div class="seg" id="d-mask-tool"><button type="button" class="small on" data-v="paint">🖌 Paint</button><button type="button" class="small" data-v="erase">⌫ Erase</button></div>
            <label class="muted small" style="margin:0">Brush <select id="d-mask-brush" class="small"><option value="1">Fine</option><option value="3" selected>Small</option><option value="7">Medium</option><option value="15">Large</option></select></label>
            <button type="button" class="small" id="d-mask-clear">Clear</button><button type="button" class="small" id="d-mask-invert">Invert</button></div>
          ${id && !clone ? `<div class="hint" style="margin:6px 0 0">🔥 To see where motion and objects happen on this camera, and which movement nothing recognised (branches, flags, shadows), open the <a href="#heat/${enc(id)}">Heat map</a>.</div>` : ''}
          <div class="hint" style="margin:4px 0 0">Paint over the picture to mark areas to ignore (red); switch to Erase to unmark. Right-click (or hold Shift) erases too.</div>
          <label class="check" style="margin-top:6px"><input type="checkbox" id="d-mask-ai" ${c.detect.ai_ignores_mask !== false ? 'checked' : ''}> AI ignores these areas too — something it finds mostly inside them (say a parked car) doesn't alert, even when something else set off the check. Untick to still get AI alerts there (motion there is ignored either way).</label>
          <div id="d-meter" class="hint" style="margin-top:8px"></div></div>
        <label for="d-pre">Record before alert</label>
        <div class="row"><input type="number" id="d-pre" min="0" max="120" value="${c.detect.pre_seconds}" style="width:110px"><span class="muted">seconds (pre-event buffer, in alert recording modes)</span></div>
        <label for="d-post">Record after activity stops</label>
        <div class="row"><input type="number" id="d-post" min="3" max="600" value="${c.detect.post_seconds}" style="width:110px"><span class="muted">seconds</span></div>
        <label for="d-join">Join alerts within</label>
        <div class="row"><input type="number" id="d-join" min="0" max="600" value="${c.detect.join_seconds ?? 120}" style="width:110px"><span class="muted">seconds — if it triggers again within this time, it's added to the same alert: one longer video instead of lots of short ones. The timer starts again with each trigger (an alert is at most 10 minutes). 2 minutes (the standard) keeps someone lingering in one alert.</span></div>
        <label for="d-fps">Analysis frame rate</label>
        <div class="row"><input type="number" id="d-fps" min="1" max="15" value="${c.detect.fps}" style="width:110px"><span class="muted">pictures per second checked for motion</span></div>
      </div>
      <div data-tab="audio" class="form" hidden>
        <label>Recording</label>
        <div><label class="check"><input type="checkbox" id="c-audio" ${c.record_audio ? 'checked' : ''}> Record audio</label>
          <div class="hint">The camera's microphone is saved with the video (if it has one).</div></div>
        <label>Live sound</label>
        <div><label class="check"><input type="checkbox" id="c-sound" ${c.live_sound !== false ? 'checked' : ''}> Speaker button on the live picture</label>
          <div class="hint">Click 🔇 on the camera's picture (grid, camera view or full screen) to hear it; hover it for the volume. Every camera starts muted; several can play at once.</div></div>
        <label class="cam-only">Two-way audio</label>
        <div class="cam-only"><label class="check"><input type="checkbox" id="c-talk" ${c.talk ? 'checked' : ''}> Talk through this camera's speaker${tip('Adds a 🎙️ Push to talk button to the camera’s live view: hold it and speak into this phone’s or computer’s microphone, and whoever is there hears you. Works with cameras and doorbells that have a speaker and support two-way audio over ONVIF (most Dahua, Hikvision, Amcrest and Axis).')}</label>
          <div class="hint">Shows a <b>🎙️ Push to talk</b> button on the camera's live view.</div>
          <label class="check" style="margin-top:6px"><input type="checkbox" id="c-chime" ${c.talk_chime !== false ? 'checked' : ''}> Ring a doorbell chime first, to get the attention of whoever is there (and a short "goodbye" tune when you stop)</label>
          <input type="text" id="c-talk-url" value="${esc(c.talk_url || '')}" placeholder="Speaker address (optional) – empty uses the main stream address" style="margin-top:6px">
          <div class="tapo-talk" id="c-tapo-row" hidden><div class="row" style="margin-top:6px"><span class="muted">Tapo camera:</span><input type="password" id="c-tapo-pw" placeholder="TP-Link account password" autocomplete="new-password" style="flex:1"><button type="button" id="c-tapo-use">Use for talking</button></div>
            <div class="hint">Tapo cameras talk through their own connection, not the camera account made for the video. Enter the password of the TP-Link / Tapo app account the camera is in. GAZE then uses <code>tapo://admin:…@camera</code> as the speaker address (the password stays hidden like the others).</div></div>
          <div class="row" style="margin-top:6px"><button type="button" id="c-talk-test">🔊 Test (plays a beep on the camera)</button><span class="hint" id="c-talk-res" style="margin:0"></span></div></div>
        <label>Sound detection</label>
        <div><label class="check"><input type="checkbox" id="c-snd-on" ${c.sound && c.sound.enabled ? 'checked' : ''}> Listen for sounds and alert on them${tip('GAZE listens to the camera’s microphone with a small AI model (YAMNet, by Google; downloads once, 16 MB) that knows hundreds of everyday sounds. What you tick below makes an alert with a notification, even when nothing moves in the picture — e.g. glass breaking round the back, or the smoke alarm while you’re out. Runs on this computer; the sound never leaves it.')}</label>
          <div id="c-snd-box" ${c.sound && c.sound.enabled ? '' : 'hidden'}>
            <div class="checks" id="c-snd-kinds" style="margin-top:6px" data-kinds="${esc(JSON.stringify((c.sound && c.sound.kinds) || ['glass', 'alarm', 'scream', 'gunshot']))}"></div>
            <label for="c-snd-sens" style="margin-top:8px;display:block">Sensitivity: <b id="c-snd-sens-v">${(c.sound && c.sound.sensitivity) || 6}</b></label>
            <input type="range" id="c-snd-sens" min="1" max="10" value="${(c.sound && c.sound.sensitivity) || 6}" style="width:240px">
            <div class="hint">Lower: only clear, loud sounds. Higher: fainter ones too (more false alerts).</div>
            <div class="hint" id="c-snd-now"></div></div></div>
      </div>
      <div data-tab="ai" class="form" hidden>
        <span></span><div><label class="check"><input type="checkbox" id="d-ai" ${c.detect.ai ? 'checked' : ''}> Object recognition (AI)</label>
          <div class="hint">${aiOn ? `Uses the AI on this computer, only while motion is seen (so motion detection stays on).` : '<span class="warnc">No AI is set up yet.</span> Choose one in Settings → Object recognition.'}</div></div>
        <label>Alert on</label>
        <div><div class="chips" id="d-objs">${objs.map(o => `<label><input type="checkbox" value="${o}" ${c.detect.objects.includes(o) ? 'checked' : ''}>${o}</label>`).join('')}</div>
          ${more.length ? `<details class="more-objs"><summary>More things to watch for…</summary><div class="chips" id="d-more">${more.map(o => `<label><input type="checkbox" value="${o}">${o}</label>`).join('')}</div>
            <div class="hint">Tick one to add it to the list above.</div></details>` : ''}</div>
        <label for="d-conf">How sure the AI must be${tip('The AI gives each thing it finds a score: how sure it is. Lower finds more (and more mistakes); higher is stricter. Example: at 50% a person it’s 70% sure about alerts; a shadow it’s 30% sure about doesn’t.')}</label>
        <div class="row"><input type="range" id="d-conf" min="5" max="95" value="${Math.round(c.detect.min_confidence * 100)}" style="flex:1"><span id="d-conf-v" class="muted" style="width:40px">${Math.round(c.detect.min_confidence * 100)}%</span></div>
        <label for="d-trig">What makes an alert</label>
        <div><select id="d-trig"><option value="motion">Any motion</option><option value="objects">Only recognized objects (ignores trees, shadows, rain)</option></select>${tip('Any motion: every movement can become an alert, and the AI adds what it saw. Only recognized objects: an alert only when the AI finds something ticked above — far fewer alerts from wind, rain and headlights.')}
          <label class="check" style="margin-top:6px"><input type="checkbox" id="d-animals" ${c.detect.ignore_animals !== false ? 'checked' : ''}> Check motion with AI first — no alert when it's a cat (or another animal you don't watch for)${tip('With “Any motion”, the AI looks at each movement before it becomes an alert. If it’s an animal that isn’t ticked above (and nothing you do watch for), it isn’t kept. Tick “cat” above to get alerts for cats.')}</label>
          <label class="check" style="margin-top:6px"><input type="checkbox" id="d-pets" ${c.detect.ignore_pets ? 'checked' : ''}> 🐾 Ignore pets (dogs &amp; cats)${tip('Motion set off only by a dog or a cat never makes an alert — for pets indoors or in the back yard. If a person (or anything else you alert on) is seen with the pet, the alert is kept. Can’t be on together with alerting on, or following, dogs and cats.')}</label>
          <label for="d-hdcheck" style="margin-top:10px">Double-check in full quality (HD)${tip('The AI normally watches the light sub-stream. With this on, when it finds something, GAZE takes one full-quality picture and the AI looks again at that spot: confirmed (HD AI ✓), corrected (a cat, not a dog), or not confirmed (HD AI ?). “Leave out” drops unconfirmed finds and sends no notification for them. Needs a sub-stream.')}</label>
          <select id="d-hdcheck">
            <option value="mark" ${(c.detect.hd_check || 'mark') === 'mark' ? 'selected' : ''}>On — mark what HD doesn't confirm</option>
            <option value="drop" ${c.detect.hd_check === 'drop' ? 'selected' : ''}>On — leave out what HD doesn't confirm</option>
            <option value="off" ${c.detect.hd_check === 'off' ? 'selected' : ''}>Off</option>
          </select>
          <div class="row" style="margin-top:6px"><span class="muted">Look at up to</span><input type="number" id="d-hdframes" min="1" max="8" value="${c.detect.hd_frames || 8}" style="width:70px"><span class="muted">full-quality pictures, half a second apart${tip('One picture can miss what the sub-stream saw: the person turned away, blurred, half hidden. GAZE takes up to this many, one after another, and the first that shows it confirms it (it stops as soon as everything is confirmed). More catches more, and takes a few seconds longer; 8 suits most cameras.')}</span></div>
</div>
        <label for="d-int">AI looks every${tip('How often the AI checks the picture while something is moving. Lower recognises things quicker but works the computer harder. Example: 0.5 seconds (the standard) suits most cameras; 1 second to save work.')}</label>
        <div class="row"><input type="number" id="d-int" min="0.2" max="60" step="0.1" value="${c.detect.ai_interval}" style="width:110px"><span class="muted">seconds while there's motion</span></div>
        <label>Stationary objects</label>
        <div><label class="check"><input type="checkbox" id="d-parked" ${c.detect.ignore_parked !== false ? 'checked' : ''}> Stop alerting for objects that stay in one place${tip('A car parked in the driveway alerts when it arrives, then stays quiet while it stands still (people walking past still alert). It alerts again as soon as it moves or drives off.')}</label>
          <div class="row" style="margin-top:4px"><span class="muted">after</span><input type="number" id="d-parked-s" min="10" max="3600" value="${c.detect.parked_seconds || 60}" style="width:90px"><span class="muted">seconds without moving, for:</span></div>
          ${(() => { const parked = canonKinds(c.detect.parked_objects || ['vehicle', 'bicycle', 'boat']);
            const chip = (o) => `<label><input type="checkbox" value="${esc(o)}" ${parked.includes(o) ? 'checked' : ''}>${esc(o)}</label>`;
            const rest = [...new Set([...parked, 'bicycle', 'motorcycle', 'boat', ...more])].filter(o => !objs.includes(o));
            return `<div class="chips" id="d-parked-objs" style="margin-top:4px">${objs.map(chip).join('')}</div>
              <details class="more-objs"><summary>More things to watch for…</summary><div class="chips" id="d-parked-more">${rest.map(chip).join('')}</div></details>`; })()}
</div>
        <label>Camera's own detection</label>
        <div><label class="check"><input type="checkbox" id="c-onvif-ev" ${c.onvif_events ? 'checked' : ''}> Use what the camera itself detects${tip('Many cameras detect people, vehicles, line crossings or a doorbell press themselves (Tapo, Hikvision, Dahua, Reolink, Amcrest\u2026). With this on, those become alerts in GAZE too \u2014 a doorbell press always notifies. Uses ONVIF events, with the Control address, port and login on the Pan / tilt / zoom tab (the same as the video, unless you changed them).')}</label>
          <label class="check" style="margin-top:4px"><input type="checkbox" id="c-onvif-mo" ${c.onvif_motion ? 'checked' : ''}> Also the camera's plain motion detection${tip('Usually not needed: GAZE does its own motion detection. Turn on for a camera whose own motion detection works better (e.g. a battery or PIR camera).')}</label>
          <div class="hint" id="c-onvif-st">${(() => { const st = id && cam(id) && cam(id).camera_events; return !st ? 'Person, vehicle, line crossing, doorbell press and tampering become alerts.' : st.connected ? `<span class="okc">● Listening</span>${st.last ? ` — last: ${esc(st.last.split('/').pop())}, ${fmtAgo(st.last_at)}` : ''}` : `<span class="errc">● ${esc(st.error || 'Not connected')}</span>`; })()}</div></div>
      </div>
      <div data-tab="osd" class="form" hidden>
        <span></span><div><label class="check"><input type="checkbox" id="o-custom" ${c.osd.custom ? 'checked' : ''}> Use settings just for this camera</label>
          <div class="hint">Off: this camera uses Settings → Live view &amp; display.</div></div>
        <label>Preview</label>
        <div class="surface" id="o-prev" style="aspect-ratio:16/9;max-width:560px"><img alt="" style="object-fit:fill"><div class="msg">${id && !clone ? '' : 'Save the camera to see its picture.'}</div></div>
        ${osdItemsHtml('o', c.osd)}
        <label for="o-fmt2">Date &amp; time format</label>
        <div><select id="o-fmt2"><option value="">Same as everywhere (${esc(status.display.clock_format)})</option>${CLOCK_FORMATS.map(f => `<option ${f === c.osd.clock_format ? 'selected' : ''}>${f}</option>`).join('')}<option value="custom">Custom…</option></select>
          <input type="text" id="o-fmt2-c" value="${esc(c.osd.clock_format)}" hidden style="margin-top:6px" placeholder="e.g. DD/MM/YYYY HH:mm:ss"></div>
      </div>

      <div data-tab="ptz" class="form" hidden>
        <span></span><div><label class="check"><input type="checkbox" id="p-on" ${c.ptz.enabled ? 'checked' : ''}> This camera can pan, tilt or zoom</label>
          <div class="hint">Turns on the joystick on the camera's picture.</div>${tip('Moves the camera using ONVIF, a standard most moving cameras support. You may need to turn ONVIF on in the camera’s own app or web page; some brands (e.g. Tapo, Reolink) need a separate ONVIF user made there.')}</div>
        <label for="p-host">Camera address</label><div><input type="text" id="p-host" value="${esc(c.ptz.host)}" placeholder="Same as the stream (${esc((parseUrl(c.url) || {}).ip || 'from the URL')})"></div>
        <label for="p-port">Control port${tip('The network port the camera listens on for control (ONVIF). Usually 80; Reolink uses 8000, Tapo 2020. Check the camera’s manual or app if it doesn’t connect.')}</label><div class="row"><input type="number" id="p-port" min="1" max="65535" value="${c.ptz.port}" style="width:110px">
          <span class="muted">80 for most cameras, 8000 Reolink, 2020 Tapo</span></div>
        <label for="p-user">Control login${tip('Usually the same user name and password as the video. Leave empty to use those. Tapo cameras: the camera account made in the Tapo app (Advanced settings → Camera account).')}</label><div class="row"><input type="text" id="p-user" value="${esc(c.ptz.username)}" placeholder="Same as stream" style="flex:1" autocomplete="off"><input type="password" id="p-pass" value="${esc(c.ptz.password)}" placeholder="Same as stream" style="flex:1" autocomplete="new-password"></div>
        <label for="p-speed">Speed</label><div class="row"><input type="range" id="p-speed" min="10" max="100" value="${Math.round(c.ptz.speed * 100)}" style="flex:1"><span class="muted" id="p-speed-v" style="width:44px">${Math.round(c.ptz.speed * 100)}%</span></div>
        <span></span><div class="row"><label class="check"><input type="checkbox" id="p-inv-pan" ${c.ptz.invert_pan ? 'checked' : ''}> Reverse left/right</label><label class="check"><input type="checkbox" id="p-inv-tilt" ${c.ptz.invert_tilt ? 'checked' : ''}> Reverse up/down</label></div>
        <h3>Moving on its own</h3>
        <label>Patrol${tip('The camera visits the presets ticked here in turn, staying a while at each \u2014 like a guard doing rounds. It pauses while something is going on, and for 2 minutes after you steer it by hand. Save presets with \u2606 on the camera\u2019s picture first.')}</label>
        <div><div class="chips" id="p-patrol"><span class="muted small">${id && !clone ? 'Loading presets…' : 'Save the camera first.'}</span></div>
          <div class="row" style="margin-top:6px"><label class="check" style="margin:0"><input type="checkbox" id="p-roam" ${(c.ptz.roam ?? (c.ptz.patrol || []).length > 0) ? 'checked' : ''}> Roam between the ticked presets,</label><span class="muted">stay</span><input type="number" id="p-patrol-s" min="0" max="3600" value="${c.ptz.patrol_seconds ?? 30}" style="width:80px"><span class="muted">seconds at each (0 = straight on)</span></div></div>
        <span></span><div><label class="check"><input type="checkbox" id="p-follow" ${c.ptz.follow ? 'checked' : ''}> Follow people (auto-tracking)${tip('When the AI finds a person (or what you choose below) away from the middle of the picture, the camera turns to keep them in view. When they\u2019re gone, it goes back to its first patrol preset, or its home position. Needs object recognition on for this camera.')}</label>
          <div class="chips" id="p-follow-objs" style="margin-top:4px">${['person', 'vehicle', 'dog', 'cat'].map(o => `<label><input type="checkbox" value="${o}" ${canonKinds(c.ptz.follow_objects && c.ptz.follow_objects.length ? c.ptz.follow_objects : ['person']).includes(o) ? 'checked' : ''}>${labelIcon(o)} ${o}</label>`).join('')}</div></div>
        <span></span><div><button type="button" id="p-test">Test PTZ connection</button><div id="p-result" class="hint" style="margin-top:6px"></div></div>
      </div>
      <div data-tab="device" hidden><div id="dv-body"></div></div>
      ${id && !clone ? `<div data-tab="log" hidden>
        <div class="row" style="margin-bottom:8px"><div class="seg" id="cl-kind">${[['', 'All'], ['camera', 'What the camera detects'], ['alert', 'Alerts'], ['connection', 'Connection & recording']].map(([k, t], i) => `<button type="button" class="small ${i ? '' : 'on'}" data-k="${k}">${t}</button>`).join('')}</div>
          <input type="search" id="cl-q" placeholder="Find…" style="width:160px"><span class="spacer"></span>
          <label class="check small"><input type="checkbox" id="cl-auto" checked> Update by itself</label><button type="button" class="small" id="cl-refresh">↻</button></div>
        <div class="hint" id="cl-hint" style="margin:0 0 8px"></div>
        <div class="cl-list" id="cl-list"><span class="muted">Loading…</span></div></div>` : ''}
      <div data-tab="zones" hidden>
        <div class="row" style="margin-bottom:8px"><button type="button" id="z-add-area">＋ Area</button><button type="button" id="z-add-line">＋ Line</button>
          <span class="muted" id="z-msg">Click on the picture to place the corners; click the first corner (or Done) to finish.</span>${tip('Areas: alert only for things inside them, or when something stays too long (loitering). Lines: alert when something crosses, in one or both directions — e.g. a line across your gate. Each can be limited to some kinds of objects.')}<button type="button" id="z-done" hidden class="primary">Done</button></div>
        <div class="surface zone-ed" id="z-prev"><img alt=""><svg id="z-svg" viewBox="0 0 1 1" preserveAspectRatio="none"></svg></div>
        <div id="z-list"></div>
      </div>
    </div>
    <div class="foot"><div class="err c-err" id="c-err" hidden></div><button type="button" data-close>Cancel</button><button id="c-save-stay" title="Save and keep this window open">Save</button><button class="primary" id="c-save">Save and close</button></div>`;
  $('c-transport').value = c.rtsp_transport;
  $('d-trig').value = c.detect.trigger;
  const f = $('f-cam');
  f.dataset.gridq = (c.view && c.view.grid_quality) || 'auto';
  // The brand stays shown: the one chosen before, or (cameras added before
  // it was kept) the one whose usual stream address this camera's matches.
  $('q-brand').value = BRANDS.some(b => b[0] === c.brand) ? c.brand : brandOfUrl(c.url);
  f.querySelectorAll('[data-close]').forEach(b => b.onclick = tryCloseCamera);
  // The title is the camera's name, as it's typed.
  if (id && !clone) $('c-name').addEventListener('input', () => { $('c-title').textContent = val('c-name').trim() || c.name; });
  wireSoundDetect(c.id);
  f.querySelectorAll('#c-tabs button').forEach(b => b.onclick = () => {
    f.querySelectorAll('#c-tabs button').forEach(x => x.classList.toggle('active', x === b));
    f.querySelectorAll('[data-tab]').forEach(t => t.hidden = t.dataset.tab !== b.dataset.t);
    if (b.dataset.t === 'device' && !deviceLoaded) loadDeviceTab();
    if (b.dataset.t === 'zones') drawZones();
    if (b.dataset.t === 'log') startCamLog(id); else stopCamLog();
  });
  deviceLoaded = false; deviceDirty = new Set(); saveDevice = null;
  setupRestartButton(id && !clone ? id : null);
  setupPrivacy(c, id && !clone ? id : null);
  // The fisheye view's sliders only while it's on.
  const feSl = () => { const box = f.querySelector('.fe-sl'); if (box) box.hidden = !chk('c-fe'); };
  $('c-fe').addEventListener('change', feSl); feSl();
  ['yaw', 'pitch', 'width', 'lens'].forEach(k => { const r = $('c-fe-' + k); if (r) r.oninput = () => { $('c-fe-' + k + '-v').textContent = r.value + '°'; }; });
  // Patrol: the camera's presets to choose from.
  if (id && !clone && c.ptz.enabled) api(`api/cameras/${enc(id)}/ptz/presets`).then(list => {
    const box = $('p-patrol'); if (!box) return;
    box.dataset.loaded = '1';
    box.innerHTML = list.length ? list.map(x => `<label><input type="checkbox" value="${esc(x.token)}" ${(c.ptz.patrol || []).includes(x.token) ? 'checked' : ''}>${esc(x.name)}</label>`).join('')
      : '<span class="muted small">No presets yet: add some with ＋ on the camera\u2019s picture.</span>';
  }).catch(e => { const box = $('p-patrol'); if (box) box.innerHTML = `<span class="muted small">Couldn't read the presets: ${esc(e.message)}</span>`; });
  else if ($('p-patrol') && id && !clone) $('p-patrol').innerHTML = '<span class="muted small">Turn on pan / tilt / zoom and save, then choose presets here.</span>';
  // Ignore pets and alerting on / following dogs and cats exclude each other.
  const petBoxes = () => [...document.querySelectorAll('#d-objs input, #d-more input, #p-follow-objs input')].filter(i => ['dog', 'cat'].includes(i.value));
  if ($('d-pets')) {
    $('d-pets').addEventListener('change', () => {
      if (!chk('d-pets')) return;
      const on = petBoxes().filter(i => i.checked);
      on.forEach(i => { i.checked = false; i.dispatchEvent(new Event('change', {bubbles: true})); });
      if (on.length) toast('Ignore pets: dog and cat unticked under “Alert on” (and pan / tilt / zoom following)');
    });
    $('f-cam').addEventListener('change', (e) => {
      const i = e.target;
      if (i.type === 'checkbox' && i.checked && ['dog', 'cat'].includes(i.value) && i.closest('#d-objs, #d-more, #p-follow-objs') && chk('d-pets')) {
        $('d-pets').checked = false;
        toast(`Alerting on ${i.value}s: “Ignore pets” turned off`);
      }
    });
  }
  setupZones(c, id && !clone ? id : null);
  // Package delivery moved to Settings → Learned states: this window keeps what the camera has.
  camPkgKeep = {packages: !!c.detect.packages, package_mask: c.detect.package_mask || ''};
  // Passwords hidden: in the stream addresses too, with an eye to show them.
  for (const x of ['c-url', 'c-live', 'c-talk-url']) if ($(x)) maskUrlInput($(x));
  for (const x of ['q-pass', 'p-pass', 'c-rtmp']) if ($(x)) eyeFor($(x));
  if ($('c-rtmp-to')) $('c-rtmp-to').onchange = () => { $('c-rtmp').placeholder = val('c-rtmp-to') === 'other' ? 'rtmp://server/app/stream-key' : 'Stream key'; };
  // "More things to watch for": a ticked one joins the list (ticked).
  if ($('d-more')) $('d-more').onchange = (e) => {
    const inp = e.target; if (!inp.checked) return;
    const o = inp.value; inp.closest('label').remove();
    $('d-objs').insertAdjacentHTML('beforeend', `<label><input type="checkbox" value="${esc(o)}" checked>${esc(o)}</label>`);
    const pm = $('d-parked-more') && $('d-parked-more').querySelector(`input[value="${CSS.escape(o)}"]`);
    if (pm) $('d-parked-objs').appendChild(pm.closest('label'));
    else if (!$('d-parked-objs').querySelector(`input[value="${CSS.escape(o)}"]`)) $('d-parked-objs').insertAdjacentHTML('beforeend', `<label><input type="checkbox" value="${esc(o)}">${esc(o)}</label>`);
  };
  // Tapo: the account password makes the speaker address.
  const tapoLike = () => /tapo|vigi/i.test(val('q-brand') || '') || /^tapo:\/\//i.test(val('c-talk-url').trim()) || /:554\/stream[12]\s*$/.test(val('c-url').trim());
  const paintTapo = () => { $('c-tapo-row').hidden = !tapoLike(); };
  paintTapo();
  for (const x of ['q-brand', 'c-url', 'c-talk-url']) if ($(x)) $(x).addEventListener('change', paintTapo);
  $('c-tapo-use').onclick = () => {
    const pw = val('c-tapo-pw'), host = cameraHost();
    if (!pw) return toast('Enter the TP-Link account password', true);
    if (!host) return toast('Enter the camera’s IP address first (General tab)', true);
    const el = $('c-talk-url'); el.value = `tapo://admin:${encodeURIComponent(pw)}@${host}`;
    el.dispatchEvent(new Event('input', {bubbles: true})); el.dispatchEvent(new Event('change', {bubbles: true}));
    $('c-tapo-pw').value = '';
    if (!chk('c-talk')) { $('c-talk').checked = true; $('c-talk').dispatchEvent(new Event('change', {bubbles: true})); }
    toast('Speaker address set — press Test, then Save');
  };
  $('c-talk-test').onclick = async () => {
    const r = $('c-talk-res'); r.textContent = 'Connecting to the speaker…'; r.className = 'hint';
    try {
      const j = await api('api/talk-test', {method: 'POST', json: {camera: id && !clone ? id : '', url: val('c-talk-url').trim() || val('c-url').trim()}});
      r.textContent = '✓ ' + j.message; r.className = 'hint okc';
      $('c-talk').checked = true;
    } catch (e) { r.textContent = '✗ ' + e.message; r.className = 'hint errc'; }
  };
  // A field the browser rejects may be on a hidden tab: show that tab and say why.
  f.addEventListener('invalid', (e) => {
    const tab = e.target.closest('[data-tab]');
    if (tab && tab.hidden) f.querySelector(`#c-tabs button[data-t="${tab.dataset.tab}"]`).click();
    $('c-err').hidden = false;
    $('c-err').textContent = `${(f.querySelector(`label[for="${e.target.id}"]`) || {}).textContent || 'A field'}: ${e.target.validationMessage}`;
  }, true);
  const syncSched = () => f.querySelectorAll('.sched').forEach(e => e.hidden = !chk('c-sched-on'));
  $('c-sched-on').onchange = syncSched; syncSched();
  // Object recognition runs only on motion, so it needs motion detection.
  $('d-ai').onchange = () => { if (chk('d-ai')) $('d-motion').checked = true; };
  $('d-motion').onchange = () => { if (!chk('d-motion')) $('d-ai').checked = false; };
  $('d-contrast').oninput = () => $('d-contrast-v').textContent = val('d-contrast');
  setupMaskEditor(c.detect.mask, id && !clone ? id : null);
  $('d-objpx').oninput = $('d-travel').oninput = () => drawMotionBoxes($('d-mask-boxes'), lastMeterObjects);
  drawMotionBoxes($('d-mask-boxes'), []);
  setupOsdTab(c, id && !clone ? id : null);
  $('p-speed').oninput = () => $('p-speed-v').textContent = val('p-speed') + '%';
  $('p-test').onclick = async () => {
    $('p-result').textContent = 'Connecting…';
    const camBody = {...collectCamera(), id: id || ''};
    const r = await api('api/ptz/test', {method: 'POST', json: {camera: camBody}}).catch(e => ({ok: false, error: e.message}));
    $('p-result').innerHTML = r.ok ? `<span class="ok">✓ PTZ works.</span> ${r.presets.length} preset(s)${r.presets.length ? ': ' + r.presets.map(p => esc(p.name)).join(', ') : ''}.` : `<span class="err">✗ ${esc(r.error)}</span>`;
  };
  $('d-conf').oninput = () => $('d-conf-v').textContent = val('d-conf') + '%';
  $('q-brand').onchange = () => {
    const b = val('q-brand'); if (!b) return;
    $('c-url').value = brandUrl(b, 'main'); $('c-live').value = brandUrl(b, 'sub');
  };
  // Choosing Tapo: UDP video (much smoother from these Wi-Fi cameras) and
  // Tapo's control port for pan / tilt / zoom. Nothing else changes.
  $('q-brand').addEventListener('change', tapoDefaults);
  // Changing the address or login updates the stream URLs: from the brand
  // template if one is chosen, otherwise by editing the existing URLs (e.g.
  // after cloning a camera, just type the new IP).
  let prevIp = val('q-ip').trim() || q.ip || '';
  for (const k of ['q-ip', 'q-user', 'q-pass']) $(k).oninput = () => {
    // A pan / tilt / zoom address copied from the old IP follows the new one.
    const ip = val('q-ip').trim();
    if (prevIp && ip && val('p-host').trim() === prevIp) $('p-host').value = ip;
    prevIp = ip;
    if (val('q-brand')) return $('q-brand').onchange();
    for (const id of ['c-url', 'c-live']) $(id).value = rewriteUrl(val(id));
  };
  // A new camera: the cameras found on the network (not yet added) to pick
  // the address from. Picking one when adding fills in the brand and name.
  if (!id || clone) {
    foundCameras().then(list => { if (list) fillIpList(list); });
    $('q-ip').addEventListener('change', () => {
      const f = (lastScan || []).find(x => x.ip === val('q-ip').trim());
      if (!f || clone) return;
      if (!val('c-name').trim()) $('c-name').value = scanName(f);
      if (!val('q-brand')) { $('q-brand').value = guessBrand(f); $('q-brand').onchange(); tapoDefaults(); }
      if (f.onvif_port && $('p-port')) $('p-port').value = f.onvif_port;
    });
  }
  $('c-test').onclick = testCamera;
  $('q-web').onclick = () => openCameraPage(cameraHost());
  $('c-rotate').addEventListener('change', testRotate);
  const origDir = c.storage_dir;
  $('c-dir').oninput = () => { if ($('c-move-row')) $('c-move-row').hidden = val('c-dir').trim() === origDir; };
  $('c-browse').onclick = async () => {
    const p = await pickFolder(val('c-dir') || (settings ? settings.storage.dir : ''), 'Storage folder for this camera');
    if (p) { $('c-dir').value = p; $('c-dir').oninput(); }
  };
  // A sub-stream 24/7 mode that would record HD: said as it's chosen (the server's record_check also knows the
  // picture sizes the camera sends, for a camera already running in that mode).
  const modeWarn = () => {
    const m = (f.querySelector('input[name=c-mode]:checked') || {}).value;
    const live = val('c-live').trim(), st = id && !clone ? cam(id) : null;
    const t = m !== 'continuous_sub' && m !== 'sub_plus_events' ? ''
      : !live ? 'No sub-stream address is set, so the 24/7 recording would be the main stream (HD). Add the sub-stream under General.'
      : live === val('c-url').trim() ? 'The sub-stream address is the same as the main stream\u2019s, so the 24/7 recording would be HD. Use the camera\u2019s second stream under General.'
      : (st && st.record_mode === m && st.record_check) || '';
    $('c-mode-warn').textContent = t ? '⚠ ' + t : ''; $('c-mode-warn').hidden = !t;
  };
  f.querySelectorAll('input[name=c-mode]').forEach(r => r.addEventListener('change', modeWarn));
  for (const k of ['c-url', 'c-live', 'q-ip', 'q-user', 'q-pass']) $(k).addEventListener('input', modeWarn);
  $('q-brand').addEventListener('change', modeWarn);
  modeWarn();
  f.onsubmit = saveCamera;
  // Previous / next camera without closing the editor (same tab stays open).
  // (Cleared by Save, so moving on after saving doesn't ask again.)
  camDirty = false;
  f.addEventListener('input', () => { camDirty = true; });
  f.addEventListener('change', () => { camDirty = true; });
  // Moving to the previous or next camera saves this one first (no question).
  f.querySelectorAll('[data-nav]').forEach(b => b.onclick = async () => {
    // (Saved in the background: restarting the camera can take seconds.)
    if (camDirty && !(await saveCamera({preventDefault() {}, submitter: $('c-save-stay'), background: true}))) return;
    const i = cameraCfgs.findIndex(x => x.id === id), n = cameraCfgs.length;
    const next = cameraCfgs[(i + +b.dataset.nav + n) % n];
    const tab = (f.querySelector('#c-tabs button.active') || {}).dataset;
    stopPreviews(); stopMotionMeter();
    await openCameraDialog(next.id);
    if (tab && tab.t) { const t = $('f-cam').querySelector(`#c-tabs button[data-t="${tab.t}"]`); if (t) t.click(); }
  });
  if (!$('cam-dialog').open) $('cam-dialog').showModal();
}
function closeCameraDialog() { stopPreviews(); $('cam-dialog').close(); }
// ✕, Cancel or Esc: with unsaved changes, ask (in the middle of the window)
// whether to save them.
async function tryCloseCamera() {
  if (!camDirty) { closeCameraDialog(); return; }
  const name = ($('c-name') && val('c-name').trim()) || 'this camera';
  const a = await askChoice('Unsaved changes', `Save the changes to ${esc(name)}?`, [['stay', 'Keep editing'], ['discard', 'Don\u2019t save'], ['save', 'Save', true]]);
  if (a === 'discard') { camDirty = false; closeCameraDialog(); }
  else if (a === 'save') saveCamera({preventDefault() {}, submitter: $('c-save')});
}
$('cam-dialog').addEventListener('cancel', (e) => { if (camDirty) { e.preventDefault(); tryCloseCamera(); } });
// A small question in the middle of the screen, over everything: resolves
// with the key of the button chosen ([key, label, primary]), or null when
// dismissed. `html` is trusted markup (escape what goes into it).
function askChoice(title, html, buttons) {
  return new Promise((resolve) => {
    const dlg = document.createElement('dialog'); dlg.className = 'wn-dlg ask-dlg';
    dlg.innerHTML = `<div class="head"><h2>${esc(title)}</h2></div><div class="body"><p style="margin-top:0">${html}</p>
      <div class="actions">${buttons.map(([k, t, p]) => `<button type="button" data-k="${esc(k)}" class="${p ? 'primary' : ''}">${esc(t)}</button>`).join('')}</div></div>`;
    let done = false;
    const end = (k) => { if (done) return; done = true; dlg.close(); dlg.remove(); resolve(k); };
    dlg.querySelectorAll('[data-k]').forEach(b => b.onclick = () => end(b.dataset.k));
    dlg.addEventListener('cancel', (e) => { e.preventDefault(); end(null); });
    (document.fullscreenElement || document.body).appendChild(dlg); dlg.showModal();
    const p = dlg.querySelector('.primary'); if (p) p.focus();
  });
}
$('cam-dialog').addEventListener('close', () => { if (privUnbind) { privUnbind(); privUnbind = null; } if (pkgUnbind) { pkgUnbind(); pkgUnbind = null; } stopPreviews(); stopMotionMeter(); stopCamLog(); if (osdPrevUnbind) { osdPrevUnbind(); osdPrevUnbind = null; } if (zoneUnbind) { zoneUnbind(); zoneUnbind = null; } });

// ---------- privacy areas: drawn on the picture ----------
// Drawn with a brush on a grid (like the ignore areas); stored as boxes
// (x, y, width, height of the picture), made from the drawing on saving.
let privRects = [], privCells = [], privDirty = false, privUnbind = null;
const PRIV_W = 80, PRIV_H = 45; // box resolution kept in the settings
function privRasterize(rects) {
  const out = new Array(MASK_W * MASK_H).fill(false);
  for (const [x, y, w, h] of rects) {
    const x0 = Math.floor(x * MASK_W), y0 = Math.floor(y * MASK_H), x1 = Math.min(MASK_W, Math.ceil((x + w) * MASK_W)), y1 = Math.min(MASK_H, Math.ceil((y + h) * MASK_H));
    for (let cy = y0; cy < y1; cy++) for (let cx = x0; cx < x1; cx++) out[cy * MASK_W + cx] = true;
  }
  return out;
}
// The drawing as boxes: any painted corner of a block fills the block;
// rows of blocks side by side are joined into taller boxes.
function privToRects(cells) {
  const k = MASK_W / PRIV_W, on = (bx, by) => { for (let dy = 0; dy < k; dy++) for (let dx = 0; dx < k; dx++) if (cells[(by * k + dy) * MASK_W + bx * k + dx]) return true; return false; };
  const open = new Map(), out = [];
  for (let by = 0; by <= PRIV_H; by++) {
    const runs = [];
    if (by < PRIV_H) for (let bx = 0; bx < PRIV_W;) { if (!on(bx, by)) { bx++; continue; } let e = bx; while (e < PRIV_W && on(e, by)) e++; runs.push([bx, e]); bx = e; }
    const next = new Map();
    for (const [a, e] of runs) { const key = a + ':' + e, o = open.get(key); if (o) { o.h++; next.set(key, o); open.delete(key); } else next.set(key, {a, e, y: by, h: 1}); }
    for (const o of open.values()) out.push([o.a / PRIV_W, o.y / PRIV_H, (o.e - o.a) / PRIV_W, o.h / PRIV_H].map(v => +v.toFixed(4)));
    open.clear(); for (const [kk, o] of next) open.set(kk, o);
  }
  return out;
}
function privacyValue() { return privDirty ? privToRects(privCells) : privRects; }
function setupPrivacy(c, camId) {
  privRects = (c.privacy || []).map(b => [...b]);
  privCells = privRasterize(privRects); privDirty = false;
  const box = $('c-priv');
  const paint = wirePainter({cv: $('c-priv-grid'), cells: () => privCells, rgba: [185, 28, 28, 190], tools: $('c-priv-tool'), brush: $('c-priv-brush'), brushKey: 'privBrush', brushDefault: '7',
    changed: () => { privDirty = true; }});
  $('c-priv-clear').onclick = () => { privCells.fill(false); privDirty = true; paint(); };
  if (privUnbind) { privUnbind(); privUnbind = null; }
  if (camId) { const img = box.querySelector('img'), m = box.querySelector('.msg'); img.onload = () => { if (m) m.hidden = true; }; privUnbind = Live.bind(img, camId, 'sub'); }
}

// ---------- motion mask editor & live motion readout ----------
let maskCells = [], maskUnbind = null, meterTimer = null;
// One cell per pixel motion detection looks at (a 640×360 picture shrunk 4×).
const MASK_W = 160, MASK_H = 90;
// Stored as "160x90:" + run lengths (unmasked, masked, unmasked, …).
function maskValue() { return encodeCells(maskCells); }
function decodeMask(m) {
  const out = new Array(MASK_W * MASK_H).fill(false);
  m = (m || '').trim();
  if (m.length === 576 && /^[01]+$/.test(m)) { // the old 32×18 grid
    for (let i = 0; i < out.length; i++) { const x = i % MASK_W, y = Math.floor(i / MASK_W); out[i] = m[Math.floor(y * 18 / MASK_H) * 32 + Math.floor(x * 32 / MASK_W)] === '1'; }
  } else if (m.startsWith(`${MASK_W}x${MASK_H}:`)) {
    let i = 0, on = false;
    for (const r of m.slice(m.indexOf(':') + 1).split(',')) { const n = +r || 0; out.fill(on, i, Math.min(out.length, i + n)); i += n; on = !on; }
  }
  return out;
}
function encodeCells(cells) {
  if (!cells.some(x => x)) return '';
  const runs = []; let cur = false, n = 0;
  for (const v of cells) { if (v === cur) n++; else { runs.push(n); cur = v; n = 1; } }
  runs.push(n);
  return `${MASK_W}x${MASK_H}:` + runs.join(',');
}
// Painting cells on a camera picture (ignore areas, the package spot):
// paint / erase tools, a round brush, strokes without gaps. `cells()`
// gives the array painted; `rgba` its colour; `changed` is called after
// each stroke.
function wirePainter({cv, cells, rgba, tools, brush, brushKey, brushDefault, changed}) {
  const ctx = cv.getContext('2d');
  let tool = 'paint';
  const paint = () => {
    const img = ctx.createImageData(MASK_W, MASK_H), d = img.data, c = cells();
    for (let i = 0; i < c.length; i++) if (c[i]) { d[i * 4] = rgba[0]; d[i * 4 + 1] = rgba[1]; d[i * 4 + 2] = rgba[2]; d[i * 4 + 3] = rgba[3]; }
    ctx.putImageData(img, 0, 0);
  };
  paint();
  tools.querySelectorAll('button').forEach(b => {
    b.classList.toggle('on', b.dataset.v === tool);
    b.onclick = () => { tool = b.dataset.v; tools.querySelectorAll('button').forEach(x => x.classList.toggle('on', x === b)); cv.style.cursor = tool === 'erase' ? 'cell' : 'crosshair'; };
  });
  brush.value = store.get(brushKey, brushDefault); brush.onchange = () => store.set(brushKey, brush.value);
  const at = (e) => { const r = cv.getBoundingClientRect(); return [(e.clientX - r.left) / r.width * MASK_W, (e.clientY - r.top) / r.height * MASK_H]; };
  const dab = (x, y, val) => {
    const size = +brush.value || 3, rad = size / 2, c = cells();
    let ch = false;
    for (let cy = Math.floor(y - rad); cy <= Math.ceil(y + rad); cy++) for (let cx = Math.floor(x - rad); cx <= Math.ceil(x + rad); cx++) {
      if (cx < 0 || cy < 0 || cx >= MASK_W || cy >= MASK_H) continue;
      if (size > 1 && (cx + 0.5 - x) ** 2 + (cy + 0.5 - y) ** 2 > rad * rad) continue;
      if (size === 1 && (cx !== Math.floor(x) || cy !== Math.floor(y))) continue;
      const i = cy * MASK_W + cx;
      if (c[i] !== val) { c[i] = val; ch = true; }
    }
    return ch;
  };
  let val = null, last = null;
  const stroke = (e) => {
    const p = at(e), from = last || p;
    const steps = Math.max(1, Math.ceil(Math.hypot(p[0] - from[0], p[1] - from[1]) / 0.5));
    let ch = false;
    for (let k = 1; k <= steps; k++) ch = dab(from[0] + (p[0] - from[0]) * k / steps, from[1] + (p[1] - from[1]) * k / steps, val) || ch;
    last = p;
    if (ch) paint();
  };
  cv.oncontextmenu = (e) => e.preventDefault();
  cv.onpointerdown = (e) => { e.preventDefault(); val = !(tool === 'erase' || e.button === 2 || e.shiftKey); last = null; cv.setPointerCapture(e.pointerId); stroke(e); };
  cv.onpointermove = (e) => { if (val !== null) stroke(e); };
  cv.onpointerup = cv.onpointercancel = () => { if (val !== null && changed) changed(); val = null; last = null; };
  return paint;
}
function setupMaskEditor(mask, camId) {
  maskCells = decodeMask(mask);
  const cv = $('d-mask-grid');
  const paint = wirePainter({cv, cells: () => maskCells, rgba: [239, 68, 68, 115], tools: $('d-mask-tool'), brush: $('d-mask-brush'), brushKey: 'maskBrush', brushDefault: '3'});
  $('d-mask-clear').onclick = () => { maskCells.fill(false); paint(); };
  $('d-mask-invert').onclick = () => { maskCells = maskCells.map(x => !x); paint(); };
  if (maskUnbind) maskUnbind();
  maskUnbind = null;
  stopMotionMeter();
  if (camId) {
    const img = $('d-mask-img');
    img.onload = () => $('d-mask-msg').hidden = true;
    maskUnbind = Live.bind(img, camId, 'sub');
    meterTimer = setInterval(() => updateMotionMeter(camId), 500);
  }
}
// ---------- Camera window → Log ----------
// One camera's log: what the camera itself reported (person, vehicle, line
// crossing, doorbell press, tampering … over ONVIF), its alerts, and its
// connection / recording lines (camlog.rs + the system log). Admin only.
let camLogTimer = null, camLogKind = '', camLogId = null;
function stopCamLog() { clearInterval(camLogTimer); camLogTimer = null; }
async function loadCamLog() {
  const box = $('cl-list'); if (!box || !camLogId) return;
  let r;
  try { r = await api(`api/cameras/${enc(camLogId)}/log?kind=${enc(camLogKind)}&q=${enc(val('cl-q'))}&limit=300`); }
  catch (e) { box.innerHTML = `<span class="errc">${esc(e.message)}</span>`; return; }
  const near = box.scrollHeight - box.scrollTop - box.clientHeight < 40;
  $('cl-hint').innerHTML = r.own_detection ? '' : 'The camera’s own detection is off, so nothing from the camera is logged. Turn on <b>Use what the camera itself detects</b> on the AI tab to log its person, vehicle, line crossing, doorbell press and tampering events here.';
  const tag = {camera: ['📷', 'cl-cam', 'Camera'], alert: ['🔔', 'cl-alert', 'Alert'], connection: ['🔌', 'cl-sys', 'Connection'], system: ['⚙', 'cl-sys', 'System']};
  box.innerHTML = r.entries.length ? r.entries.map(e => { const t = tag[e.kind] || tag.system;
    return `<div class="cl-row ${e.level === 'error' ? 'err' : e.level === 'warn' ? 'warn' : ''}"><span class="cl-t">${esc(fmtDate(e.time, 'DD/MM HH:mm:ss'))}</span><span class="cl-k ${t[1]}" title="${t[2]}">${t[0]}</span><span class="cl-m">${esc(e.message)}${e.topic ? `<small title="${esc(e.topic)}"> · ${esc(e.topic.split('/').pop())}</small>` : ''}</span></div>`; }).join('')
    : '<span class="muted">Nothing logged for this yet.</span>';
  if (near) box.scrollTop = box.scrollHeight;
}
function startCamLog(id) {
  camLogId = id; stopCamLog();
  document.querySelectorAll('#cl-kind [data-k]').forEach(b => b.onclick = () => { camLogKind = b.dataset.k; document.querySelectorAll('#cl-kind [data-k]').forEach(x => x.classList.toggle('on', x === b)); loadCamLog(); });
  $('cl-q').oninput = () => { clearTimeout($('cl-q')._t); $('cl-q')._t = setTimeout(loadCamLog, 250); };
  $('cl-refresh').onclick = loadCamLog;
  loadCamLog().then(() => { const b = $('cl-list'); if (b) b.scrollTop = b.scrollHeight; });
  camLogTimer = setInterval(() => { if ($('cl-auto') && $('cl-auto').checked) loadCamLog(); }, 4000);
}
// Package delivery: kept by the camera dialog untouched (it is set up under Settings → Learned states).
let camPkgKeep = {packages: false, package_mask: ''};
let pkgCells = [], pkgUnbind = null;
// A password box with an eye button that shows or hides what's typed.
// (Every password box has its eye now — see addPasswordEyes.)
function eyeFor(input) {
  return;
  const b = input._eye = document.createElement('button');
  b.type = 'button'; b.className = 'eye-btn'; b.title = 'Show the password'; b.textContent = '👁';
  b.onclick = () => { const show = input.type === 'password'; input.type = show ? 'text' : 'password'; b.classList.toggle('on', show); b.title = show ? 'Hide the password' : 'Show the password'; };
  input.after(b);
}
// A stream address box: the password in it shows as dots (the eye shows
// it). Reading the box (.value) still gives the real address; editing the
// rest of it keeps the password; typing over the dots replaces it.
function maskUrlInput(input) {
  if (input._masked) return;
  input._masked = true;
  const desc = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
  const re = /^([a-z][a-z0-9+.-]*:\/\/[^:\/@\s]*):([^@\s]*)@/i;
  let real = desc.get.call(input), shown = false;
  const dots = (p) => '•'.repeat(Math.min(10, Math.max(6, p.length)));
  const paint = () => desc.set.call(input, shown ? real : real.replace(re, (m, a, pw) => pw ? `${a}:${dots(pw)}@` : m));
  Object.defineProperty(input, 'value', {configurable: true, get: () => real, set: (v) => { real = String(v ?? ''); paint(); }});
  input.addEventListener('input', () => {
    const typed = desc.get.call(input);
    if (shown) { real = typed; return; }
    const m = typed.match(re), r = real.match(re);
    if (m && r && /^•+$/.test(m[2])) real = typed.replace(re, `${m[1]}:${r[2]}@`);     // password untouched
    else if (m && m[2].includes('•')) real = typed.replace(re, `${m[1]}:${m[2].replace(/•/g, '')}@`);  // typed over the dots
    else real = typed;
  });
  input.addEventListener('blur', paint);
  const b = document.createElement('button');
  b.type = 'button'; b.className = 'eye-btn'; b.title = 'Show the password in the address'; b.textContent = '👁';
  b.onclick = () => { shown = !shown; b.classList.toggle('on', shown); b.title = shown ? 'Hide the password' : 'Show the password in the address'; paint(); };
  input.after(b);
  paint();
}

function stopMotionMeter() { clearInterval(meterTimer); meterTimer = null; if (maskUnbind) { maskUnbind(); maskUnbind = null; } }
async function updateMotionMeter(camId) {
  const m = await api(`api/cameras/${enc(camId)}/motion`).catch(() => null);
  if (!m || !$('d-meter')) return;
  const need = m.min_object_px;
  $('d-meter').innerHTML = !m.running ? 'Live readout: motion detection is not running for this camera (turn it on and save).' :
    `Live readout (saved settings): biggest moving area now <b>${m.biggest_px.toLocaleString()} px</b>, peak in the last 3 s <b>${m.peak_px.toLocaleString()} px</b>; an alert needs ≥ ${need.toLocaleString()} px — ` +
    (m.moving ? '<span class="ok">triggering</span>' : m.peak_px >= need ? '<span class="warnc">big enough (waiting for make time / travel)</span>' : 'too small');
  drawMotionBoxes($('d-mask-boxes'), m.objects);
}
// Boxes around moving objects, in an SVG whose viewBox is 0..1.
let lastMeterObjects = [];
function drawMotionBoxes(svg, objects) {
  lastMeterObjects = objects || [];
  let out = lastMeterObjects.map(o => `<rect x="${o.x}" y="${o.y}" width="${o.w}" height="${o.h}" fill="none" stroke="#f59e0b" stroke-width="2" vector-effect="non-scaling-stroke"/>`).join('');
  // How big "min. object size" is: a person-shaped box (1 wide : 2 tall) of
  // that many pixels on a 640×360 picture, in the middle of the picture.
  const px = $('d-objpx') ? +$('d-objpx').value : 0;
  if (px > 0) {
    const wpx = Math.sqrt(px / 2), w = Math.min(1, wpx / 640), h = Math.min(1, wpx * 2 / 360);
    out += `<rect x="${(1 - w) / 2}" y="${(1 - h) / 2}" width="${w}" height="${h}" fill="rgba(79,140,255,.18)" stroke="#4f8cff" stroke-width="2" stroke-dasharray="6 4" vector-effect="non-scaling-stroke"/>`;
  }
  // "Object must travel": how far an object's centre has to move from where
  // it first moved (pixels of a 640-wide picture, the same both ways), as a
  // ring around the middle with an arrow to its edge.
  const tr = $('d-travel') ? +$('d-travel').value : 0;
  if (tr > 0) {
    const rx = tr / 640, ry = tr / 360;
    out += `<ellipse cx="0.5" cy="0.5" rx="${rx}" ry="${ry}" fill="rgba(34,197,94,.08)" stroke="#22c55e" stroke-width="2" stroke-dasharray="3 4" vector-effect="non-scaling-stroke"/>`
      + `<line x1="0.5" y1="0.5" x2="${Math.min(0.995, 0.5 + rx)}" y2="0.5" stroke="#22c55e" stroke-width="2" vector-effect="non-scaling-stroke"/>`
      + `<circle cx="0.5" cy="0.5" r="0.006" fill="#22c55e"/>`;
  }
  svg.innerHTML = out;
}
// Places on the picture: a 3×3 grid (top/middle/bottom × left/centre/right).
const SPOTS = [['tl', 'Top left'], ['tc', 'Top centre'], ['tr', 'Top right'], ['ml', 'Middle left'], ['mc', 'Centre'], ['mr', 'Middle right'], ['bl', 'Bottom left'], ['bc', 'Bottom centre'], ['br', 'Bottom right']];
// Position picker: nine buttons laid out like places on the picture.
function cornerSel(id, cur) {
  return `<span class="corner-pick" data-for="${id}"><input type="hidden" id="${id}" value="${cur || 'tl'}">${SPOTS
    .map(([k, t]) => `<button type="button" data-c="${k}" title="${t}" class="${k === (cur || 'tl') ? 'on' : ''}"></button>`).join('')}</span>`;
}
document.addEventListener('click', (e) => {
  const b = e.target.closest('.corner-pick button');
  if (!b || b.disabled) return;
  const inp = b.parentElement.querySelector('input');
  inp.value = b.dataset.c;
  paintCorners();
  inp.dispatchEvent(new Event('input', {bubbles: true}));
  inp.dispatchEvent(new Event('change', {bubbles: true}));
});
function paintCorners() {
  document.querySelectorAll('.corner-pick').forEach(p => {
    const inp = p.querySelector('input');
    p.querySelectorAll('button').forEach(b => { b.classList.toggle('on', b.dataset.c === inp.value); b.disabled = inp.disabled; });
  });
}
// The camera's own on-screen display choices (kept while the controls show the global ones).
let osdOwn = null;
function readOsd(raw) {
  if (!raw && !chk('o-custom') && osdOwn) return {...osdOwn, custom: false};
  const f = val('o-fmt2') === 'custom' ? val('o-fmt2-c').trim() : val('o-fmt2');
  return {custom: chk('o-custom'), show_name: chk('o-name'), name_corner: val('o-name-c'), show_clock: chk('o-clock'), clock_corner: val('o-clock-c'), clock_format: f,
    show_status: chk('o-status'), status_corner: val('o-status-c'), show_detections: chk('o-detections'), detections_corner: val('o-detections-c'),
    show_fps: chk('o-fps'), fps_corner: val('o-fps-c'), show_res: chk('o-res'), res_corner: val('o-res-c'), text: val('o-text').trim(), text_corner: val('o-text-c')};
}
let osdPrevUnbind = null;
function setupOsdTab(c, camId) {
  const prev = $('o-prev');
  if (!CLOCK_FORMATS.includes(c.osd.clock_format) && c.osd.clock_format) { $('o-fmt2').value = 'custom'; $('o-fmt2-c').hidden = false; }
  const live = camId ? cam(camId) : null;
  const ctrls = ['o-name', 'o-name-c', 'o-clock', 'o-clock-c', 'o-status', 'o-status-c', 'o-detections', 'o-detections-c', 'o-fps', 'o-fps-c', 'o-res', 'o-res-c', 'o-fmt2', 'o-fmt2-c', 'o-text', 'o-text-c'];
  osdOwn = null;
  const showFollow = () => {
    const custom = chk('o-custom');
    if (!custom) {
      // Following Settings → Live view & display: show those values, read-only.
      if (osdOwn === null || $('o-name').disabled === false) osdOwn = readOsd(true);
      const g = osdFor({osd: {custom: false}});
      for (const k of ['name', 'clock', 'status', 'detections', 'fps', 'res']) { $('o-' + k).checked = !!g['show_' + k]; $('o-' + k + '-c').value = g[k + '_corner'] || 'tl'; }
      $('o-fmt2').value = ''; $('o-fmt2-c').hidden = true;
    } else if (osdOwn && $('o-name').disabled) {
      for (const k of ['name', 'clock', 'status', 'detections', 'fps', 'res']) { $('o-' + k).checked = !!osdOwn['show_' + k]; $('o-' + k + '-c').value = osdOwn[k + '_corner'] || 'tl'; }
    }
    ctrls.forEach(id => { if ($(id)) $(id).disabled = !custom; });
    paintCorners();
  };
  $('o-custom').addEventListener('change', showFollow);
  showFollow();
  const redraw = () => {
    prev.querySelectorAll('.ov').forEach(o => o.remove());
    const fake = {...(live || {id: '', name: val('c-name') || 'Camera', enabled: true, recorder: null, buffer: null, detect: null, record_mode: 'continuous'}), osd: {...readOsd(), custom: true}};
    if (!chk('o-custom')) fake.osd = {custom: false};
    fake.name = val('c-name') || fake.name;
    prev.insertAdjacentHTML('beforeend', overlayHtml(fake, 'sub'));
    // Example alert so it can be seen and placed.
    prev.querySelectorAll('.ov-alert').forEach(a => a.innerHTML = `<span class="alertbadge">${labelIcon('person')} person</span>`);
    prev.querySelectorAll('[data-osd]').forEach(el => el.classList.add('osd-drag'));
    paintCorners();
    if (live) updateOverlay(prev, fake, 'sub'); else prev.querySelectorAll('.ov-clock').forEach(e => tickLiveClock(e));
  };
  $('f-cam').querySelector('[data-tab=osd]').addEventListener('input', redraw);
  // Drag an item on the preview to place it.
  wireOsdDrag(prev, 'o', () => chk('o-custom'), redraw);
  $('f-cam').querySelector('[data-tab=osd]').addEventListener('change', () => { $('o-fmt2-c').hidden = val('o-fmt2') !== 'custom'; redraw(); });
  if (osdPrevUnbind) osdPrevUnbind();
  osdPrevUnbind = camId ? Live.bind(prev.querySelector('img'), camId, 'sub') : null;
  redraw();
}

async function testCamera() {
  const btn = $('c-test'), out = $('c-probe');
  stopPreviews();
  const urls = [['Main stream', val('c-url').trim()], ['Sub-stream', val('c-live').trim()]].filter(x => x[1]);
  if (!urls.length) { out.innerHTML = '<div class="err" style="margin-top:8px">Enter a stream URL first.</div>'; return; }
  btn.disabled = true; btn.textContent = 'Connecting…';
  out.innerHTML = `<div class="probe-grid">${urls.map((u, i) => `<div><div class="surface"><img id="pv-${i}" alt="" data-rot="${+val('c-rotate') || 0}"><div class="msg" id="pv-msg-${i}">Connecting…</div></div><div id="pv-info-${i}" class="hint"><b>${u[0]}</b></div></div>`).join('')}</div>`;
  // One at a time: many cameras allow only two or three connections at once
  // (Tapo, Reolink …), and refuse more ("SETUP failed: 500"). Each stream
  // is checked first, then the live pictures start.
  const transport = val('c-transport');
  const busy = (e) => /SETUP failed|\b(500|503|453|454)\b|Server returned 5|too many|session/i.test(e || '');
  const results = [];
  for (const [i, [label, url]] of urls.entries()) {
    let r;
    for (let attempt = 0; attempt < 3; attempt++) {
      try { r = await api('api/probe', {method: 'POST', json: {url, rtsp_transport: transport}}); } catch (e) { r = {ok: false, error: e.message}; }
      if (r.ok || !busy(r.error)) break;
      $('pv-msg-' + i).textContent = 'The camera is busy — trying again…';
      await new Promise(res => setTimeout(res, 1500 * (attempt + 1)));
    }
    results.push(r);
  }
  for (const [i, [label, url]] of urls.entries()) {
    const r = results[i];
    try {
      const info = $('pv-info-' + i), msg = $('pv-msg-' + i);
      if (!r.ok) { msg.innerHTML = `<span class="err">✗ ${esc(explainError(r.error || 'Could not connect'))}</span>` + (busy(r.error) ? '<div class="hint">The camera refused another connection — it may allow only a few at once. Once saved, GAZE uses one connection per stream.</div>' : ''); info.innerHTML = `<b>${label}</b>`; continue; }
      const pv = await api('api/preview', {method: 'POST', json: {url, rtsp_transport: transport}});
      const img = $('pv-' + i);
      img.onload = () => msg.hidden = true;
      // A busy camera may refuse the picture at first: once more.
      img.onerror = () => { if (!img._again) { img._again = true; setTimeout(() => { img.src = pv.url + (pv.url.includes('?') ? '&' : '?') + 'r=' + Date.now(); }, 2000); } };
      img.src = pv.url; previewImgs.push(img);
      const v = r.streams.find(s => s.kind === 'video'), a = r.streams.find(s => s.kind === 'audio');
      const hevc = v && /hevc|h265/i.test(v.codec);
      info.innerHTML = `<b>${label}</b> <span class="ok">✓ connected</span><br>${v ? `${String(v.codec).toUpperCase()} ${v.width}×${v.height}${v.fps ? ' @ ' + v.fps + ' fps' : ''}` : ''}${a ? ' · audio ' + esc(a.codec) : ' · no audio'}`
        + (hevc && i === 0 ? '<br><span class="warnc">H.265: many browsers cannot play it. Consider “Convert recordings to H.264” or setting the camera to H.264.</span>' : '');
    } catch (e) { $('pv-msg-' + i).innerHTML = `<span class="err">${esc(e.message)}</span>`; }
  }
  btn.disabled = false; btn.textContent = '▶ Test connection';
  testRotate();
}
// The test pictures turned as chosen under "Rotate picture".
function testRotate() {
  const r = +val('c-rotate') || 0;
  document.querySelectorAll('#c-probe .probe-grid img').forEach(i => { i.dataset.rot = r; });
}

async function saveCamera(ev) {
  ev.preventDefault();
  // "Save" keeps the window open; "Save and close" (or Enter) closes it.
  const stay = !!(ev.submitter && ev.submitter.id === 'c-save-stay');
  const days = [...document.querySelectorAll('#c-days input:checked')].map(i => +i.value);
  const mode = document.querySelector('input[name=c-mode]:checked').value;
  const objects = [...document.querySelectorAll('#d-objs input:checked')].map(i => i.value);
  const body = collectCamera();
  const err = (m) => { $('c-err').hidden = false; $('c-err').textContent = m; };
  if (body.schedule_enabled && !days.length) return err('Choose at least one day for the schedule.');
  if (body.detect.ai && !objects.length) return err('Choose at least one object to alert on.');
  // ONVIF tab changes not yet applied: sent to the camera first.
  if (editingId && deviceLoaded && saveDevice && deviceDirty.size) {
    const btn = $('c-save'); btn.disabled = true; btn.textContent = 'Saving to the camera…';
    try { const done = await saveDevice(); if (done.length) toast('On the camera: ' + done.join(', ') + ' changed'); }
    catch (e) { return err('The camera refused: ' + e.message); }
    finally { btn.disabled = false; btn.textContent = 'Save and close'; }
  }
  return finishSave(body, stay, ev.background);
}
// Read the camera form.
function collectCamera() {
  const days = [...document.querySelectorAll('#c-days input:checked')].map(i => +i.value);
  const mode = document.querySelector('input[name=c-mode]:checked').value;
  const objects = [...document.querySelectorAll('#d-objs input:checked')].map(i => i.value);
  return {
    name: val('c-name').trim(), enabled: chk('c-enabled'), url: val('c-url').trim(), live_url: val('c-live').trim(), brand: val('q-brand') || '',
    rtsp_transport: val('c-transport'), record_mode: mode, schedule_enabled: chk('c-sched-on'),
    schedule: {days, start: val('c-start') || '00:00', end: val('c-end') || '00:00'},
    talk: chk('c-talk'), talk_chime: chk('c-chime'), talk_url: val('c-talk-url').trim(), live_sound: chk('c-sound'),
    sound: {enabled: chk('c-snd-on'), sensitivity: +val('c-snd-sens') || 6,
      kinds: $('c-snd-kinds').children.length ? [...document.querySelectorAll('#c-snd-kinds input:checked')].map(i => i.value) : JSON.parse($('c-snd-kinds').dataset.kinds)},
    record_audio: chk('c-audio'), transcode: chk('c-transcode'), record_fps: num('c-fps'), segment_seconds: num('c-seg'),
    storage_dir: val('c-dir').trim(), retention_days: Math.round(num('c-ret')), max_storage_gb: num('c-max'),
    rotate: +val('c-rotate') || 0, zones: dlgZones.map(z => ({...z})),
    timeline_copy: $('c-tlcopy') ? chk('c-tlcopy') : true, onvif_events: chk('c-onvif-ev'), onvif_motion: chk('c-onvif-mo'), privacy: privacyValue(), privacy_modes: [...document.querySelectorAll('.c-priv-mode')].filter(x => x.checked).map(x => x.value), stream_live: chk('c-rtmp-on'), stream_url: rtmpJoin(val('c-rtmp-to'), val('c-rtmp')), dewarp: {enabled: chk('c-fe'), yaw: num('c-fe-yaw'), pitch: num('c-fe-pitch'), width: num('c-fe-width'), lens: num('c-fe-lens')},
    osd: readOsd(),
    // (Which stream the grid shows is chosen on the Live page; the stored value is kept as it was.)
    view: {grid_quality: $('f-cam').dataset.gridq || 'auto', grid_fps: +val('c-vg') || 0, hd_fps: +val('c-vh') || 0},
    ptz: {enabled: chk('p-on'), host: val('p-host').trim(), port: Math.round(num('p-port')) || 80, username: val('p-user').trim(), password: $('p-pass').value,
      speed: num('p-speed') / 100, invert_pan: chk('p-inv-pan'), invert_tilt: chk('p-inv-tilt'),
      patrol: $('p-patrol').dataset.loaded ? [...document.querySelectorAll('#p-patrol input:checked')].map(i => i.value) : ((cameraCfgs.find(x => x.id === editingId) || {ptz: {}}).ptz.patrol || []), patrol_seconds: Math.max(0, Math.round(num('p-patrol-s')) || 0), roam: chk('p-roam'),
      follow: chk('p-follow'), follow_objects: [...document.querySelectorAll('#p-follow-objs input:checked')].map(i => i.value)},
    detect: {motion: chk('d-motion'), min_contrast: num('d-contrast'), min_object_px: Math.round(num('d-objpx')),
      make_time_ms: Math.round(num('d-make') * 1000), min_travel_px: Math.round(num('d-travel')), mask: maskValue(), ai: chk('d-ai'), objects, min_confidence: num('d-conf') / 100,
      trigger: val('d-trig'), pre_seconds: Math.round(num('d-pre')), post_seconds: Math.round(num('d-post')), join_seconds: Math.max(0, Math.round(num('d-join')) || 0), fps: Math.round(num('d-fps')), ai_interval: num('d-int'), ignore_parked: chk('d-parked'), ignore_animals: chk('d-animals'), ignore_pets: chk('d-pets'), hd_check: val('d-hdcheck'), hd_frames: Math.max(1, Math.min(8, Math.round(num('d-hdframes')) || 4)), ai_ignores_mask: chk('d-mask-ai'), parked_seconds: Math.max(10, Math.round(num('d-parked-s')) || 60),
      parked_objects: [...document.querySelectorAll('#d-parked-objs input:checked, #d-parked-more input:checked')].map(i => i.value), packages: camPkgKeep.packages, package_mask: camPkgKeep.package_mask},
  };
}
// ---------- restart the camera over ONVIF ----------
// Shown under General when the camera answers over ONVIF (address and login
// from the Pan / tilt / zoom tab, or the stream URL).
async function setupRestartButton(id) {
  const rows = document.querySelectorAll('.c-restart');
  rows.forEach(r => r.hidden = true);
  if (!id) return;
  let r; try { r = await api(`api/cameras/${enc(id)}/device`); } catch (_) { return; }
  if (!r.ok || editingId !== id) return;
  rows.forEach(x => x.hidden = false);
  $('c-restart-info').textContent = [r.info.manufacturer, r.info.model].filter(Boolean).join(' ');
  $('c-restart').onclick = async () => {
    if (!confirm('Restart the camera now? It will be offline for about a minute.')) return;
    const b = $('c-restart'); b.disabled = true;
    try { await api(`api/cameras/${enc(id)}/device/reboot`, {method: 'POST'}); toast('The camera is restarting — it will be back in about a minute.'); }
    catch (e) { toast(e.message, true); }
    b.disabled = false;
  };
}

// ---------- camera's own settings over ONVIF ----------
let deviceLoaded = false, deviceReport = null;
const prefixMask = (p) => { const m = p ? (0xffffffff << (32 - p)) >>> 0 : 0; return [24, 16, 8, 0].map(s => (m >>> s) & 255).join('.'); };
// ONVIF picture: a mode (On / Off, Automatic / Manual) with, when the camera
// has one, a strength slider. Nothing when the camera doesn't report it.
const DV_MODE = {ON: 'On', OFF: 'Off', AUTO: 'Automatic', MANUAL: 'Manual'};
function dvMode(im, key, label, help) {
  if (im[key] == null) return '';
  const modes = im[key + '_modes'] && im[key + '_modes'].length ? im[key + '_modes'] : [im[key]];
  const lv = im[key + '_level'], r = (im.ranges || {})[key + '_level'];
  return `<label for="dv-${key}">${label}${tip(help)}</label><div class="row"><select id="dv-${key}">${modes.map(m => `<option value="${esc(m)}" ${m === im[key] ? 'selected' : ''}>${esc(DV_MODE[m] || m)}</option>`).join('')}</select>${lv != null && r ? `<input type="range" id="dv-${key}_level" min="${r[0]}" max="${r[1]}" value="${lv}" style="flex:1" title="Strength"><span class="muted" style="width:40px" id="dv-${key}_level-v">${lv}</span>` : ''}</div>`;
}
async function loadDeviceTab() {
  const box = $('dv-body');
  if (!editingId) { box.innerHTML = '<div class="hint">Save the camera first, then its own settings can be changed here.</div>'; return; }
  deviceLoaded = true;
  box.innerHTML = '<div class="hint"><span class="spinner small"></span> Asking the camera for its settings (ONVIF)…</div>';
  let res;
  try { res = await api(`api/cameras/${enc(editingId)}/device/report`); } catch (e) {
    box.innerHTML = `<div class="err">${esc(e.message)}</div>`; deviceLoaded = false; return;
  }
  const r = deviceReport = res.report, er = r.errors || {};
  const na = (k) => er[k] ? `<div class="hint">Not available on this camera: ${esc(er[k])}</div>` : '';
  const intro = `<div class="hint" style="margin-bottom:10px">These are the camera's own settings, changed directly on the camera over ONVIF (${esc(res.address)}).
    The address, port and login come from the <b>Pan / tilt / zoom</b> tab (blank there = from the stream URL). Changes are sent to the camera with <b>Apply to the camera</b> at the bottom (or when you press <b>Save</b>).
    <button type="button" class="small" id="dv-reload" style="margin-left:6px">↻ Reload</button></div>`;
  if (er.connection) {
    box.innerHTML = intro + `<div class="err">Could not reach the camera: ${esc(er.connection)}</div>
      <div class="hint">Check that ONVIF is turned on in the camera (some brands need a separate ONVIF user) and the port on the Pan / tilt / zoom tab (80 for most, 2020 for Tapo, 8000 for Reolink).</div>`;
    $('dv-reload').onclick = loadDeviceTab; deviceLoaded = false; return;
  }
  const i = r.info || {}, n = r.network, t = r.time, im = r.imaging;
  let h = intro;
  h += `<div class="dv-sec"><h3>Device</h3><dl class="kv">
    <dt>Make &amp; model</dt><dd>${esc(i.manufacturer)} ${esc(i.model)}</dd><dt>Firmware</dt><dd>${esc(i.firmware) || '–'}</dd>
    <dt>Serial number</dt><dd>${esc(i.serial) || '–'}</dd>${n && n.mac ? `<dt>MAC address</dt><dd>${esc(n.mac)}</dd>` : ''}</dl>
    <div class="row"><button type="button" id="dv-reboot">⟳ Restart camera</button><button type="button" id="dv-web">🌐 Open the camera's web page</button></div></div>`;
  // Network
  h += `<div class="dv-sec" data-sec="network"><h3>Network</h3>${na('network')}`;
  if (n) h += `<div class="form">
    <label>Address</label><div class="row"><label class="check"><input type="radio" name="dv-dhcp" value="0" ${n.dhcp ? '' : 'checked'}> Fixed (static)</label><label class="check"><input type="radio" name="dv-dhcp" value="1" ${n.dhcp ? 'checked' : ''}> Automatic (DHCP)</label></div>
    <label for="dv-ip">IP address</label><div><input type="text" id="dv-ip" value="${esc(n.ip)}" placeholder="192.168.1.64"></div>
    <label for="dv-prefix">Subnet mask</label><div><select id="dv-prefix">${Array.from({length: 17}, (_, k) => 16 + k).map(p => `<option value="${p}" ${p === n.prefix ? 'selected' : ''}>${prefixMask(p)} (/${p})</option>`).join('')}</select></div>
    <label for="dv-gw">Gateway (router)</label><div><input type="text" id="dv-gw" value="${esc(n.gateway)}" placeholder="192.168.1.1"></div>
    <label for="dv-dns">DNS servers</label><div><input type="text" id="dv-dns" value="${esc((n.dns || []).join(', '))}" placeholder="192.168.1.1, 8.8.8.8"></div>
    <label for="dv-host">Host name</label><div><input type="text" id="dv-host" value="${esc(n.hostname)}"></div>
    <span></span><div><label class="check"><input type="checkbox" id="dv-upd" checked> Also change this camera's stream addresses in the NVR</label>
      <div class="hint">Changing the address makes the camera reconnect (some restart). Make sure the new address is free and on your network, or you'll have to find the camera again.</div></div>
    </div>`;
  h += '</div>';
  // Time
  h += `<div class="dv-sec" data-sec="time"><h3>Date &amp; time</h3>${na('time')}`;
  if (t) {
    const cam = t.utc ? new Date(t.utc) : null, diff = cam ? Math.round((cam - new Date(res.computer_utc)) / 1000) : null;
    h += `<div class="form">
      <label>Camera clock</label><div>${cam ? `${fmtDate(cam)} — ${Math.abs(diff) < 3 ? '<span class="ok">matches this computer</span>' : `<span class="warnc">${fmtDur(Math.abs(diff))} ${diff > 0 ? 'ahead of' : 'behind'} this computer</span>`}` : '–'}
        <div class="hint">A wrong camera clock can make ONVIF logins fail and puts the wrong time on the picture.</div></div>
      <label for="dv-ntp">Time server</label><div><input type="text" id="dv-ntp" value="${esc((t.ntp || []).join(', '))}" placeholder="pool.ntp.org"></div>
      <label for="dv-mode">Keep time from</label><div><select id="dv-mode"><option value="NTP" ${t.mode !== 'Manual' ? 'selected' : ''}>The time server (recommended)</option><option value="Manual" ${t.mode === 'Manual' ? 'selected' : ''}>Its own clock</option></select></div>
      <label for="dv-tz">Time zone</label><div><input type="text" id="dv-tz" value="${esc(t.tz)}" placeholder="e.g. NZST-12NZDT,M9.5.0,M4.1.0/3">
        <div class="hint">In the camera's format (POSIX). Common: <a href="#" data-tz="NZST-12NZDT,M9.5.0,M4.1.0/3">New Zealand</a> · <a href="#" data-tz="AEST-10AEDT,M10.1.0,M4.1.0/3">Sydney</a> · <a href="#" data-tz="GMT0BST,M3.5.0/1,M10.5.0">UK</a> · <a href="#" data-tz="EST5EDT,M3.2.0,M11.1.0">US Eastern</a> · <a href="#" data-tz="PST8PDT,M3.2.0,M11.1.0">US Pacific</a> · <a href="#" data-tz="CET-1CEST,M3.5.0,M10.5.0/3">Central Europe</a></div></div>
      <span></span><div class="row"><button type="button" id="dv-time-sync">Set camera clock to this computer's time now</button></div></div>`;
  }
  h += '</div>';
  // Video
  h += `<div class="dv-sec"><h3>Video streams</h3>${na('video')}`;
  (r.video || []).forEach((v, k) => {
    const res2 = v.resolutions.length ? v.resolutions : [[v.width, v.height]];
    const fpsOpts = v.fps_options.length ? v.fps_options : Array.from(new Set([1, 2, 5, 8, 10, 12, 15, 20, 25, 30, v.fps])).filter(x => !v.fps_max || (x >= (v.fps_min || 1) && x <= v.fps_max)).sort((a, b) => a - b);
    h += `<div class="dv-stream" data-sec="video" data-k="${k}"><b>${k === 0 ? 'Stream 1 (main)' : k === 1 ? 'Stream 2 (sub)' : 'Stream ' + (k + 1)}</b> <span class="muted">${esc(v.name)}</span>
      <div class="form">
        <label>Video format</label><div>${v.encodings.length > 1 ? `<select class="dv-enc">${v.encodings.map(e => `<option ${e === v.encoding ? 'selected' : ''}>${esc(e)}</option>`).join('')}</select>` : esc(v.encoding)}</div>
        <label>Resolution</label><div><select class="dv-res">${res2.map(([w, hh]) => `<option value="${w}x${hh}" ${w === v.width && hh === v.height ? 'selected' : ''}>${w} × ${hh}</option>`).join('')}</select></div>
        <label>Frame rate</label><div><select class="dv-fps">${fpsOpts.map(x => `<option value="${x}" ${x == v.fps ? 'selected' : ''}>${x} fps</option>`).join('')}</select></div>
        <label>Bitrate</label><div class="row"><input type="number" class="dv-br" value="${v.bitrate}" min="${v.bitrate_min || 32}" ${v.bitrate_max ? `max="${v.bitrate_max}"` : ''} style="width:120px"><span class="muted">kbit/s${v.bitrate_max ? ` (${v.bitrate_min}–${v.bitrate_max})` : ''}</span></div>
        <label>Keyframe interval</label><div class="row"><input type="number" class="dv-gov" value="${v.gov || ''}" min="1" max="400" style="width:120px"><span class="muted">frames (about ${v.fps ? Math.max(1, Math.round((v.gov || 0) / v.fps)) : '?'} s; 1–2 s seeks and starts fastest)</span></div>
        </div></div>`;
  });
  h += '</div>';
  // Picture
  h += `<div class="dv-sec" data-sec="imaging"><h3>Picture</h3>${na('imaging')}`;
  if (im) {
    const sl = (key, label) => im[key] == null ? '' : (() => { const [lo, hi] = (im.ranges || {})[key] || [0, 100]; return `<label>${label}</label><div class="row"><input type="range" id="dv-${key}" min="${lo}" max="${hi}" value="${im[key]}" style="flex:1"><span class="muted" style="width:40px" id="dv-${key}-v">${im[key]}</span></div>`; })();
    const irName = {AUTO: 'Automatic day / night', ON: 'Day (colour)', OFF: 'Night (black & white, infrared)'};
    h += `<div class="form">${sl('brightness', 'Brightness')}${sl('contrast', 'Contrast')}${sl('saturation', 'Colour')}${sl('sharpness', 'Sharpness')}
      ${im.ir_cut != null ? `<label>Day / night</label><div><select id="dv-ir">${(im.ir_modes.length ? im.ir_modes : ['AUTO', 'ON', 'OFF']).map(m => `<option value="${m}" ${m === im.ir_cut ? 'selected' : ''}>${irName[m] || m}</option>`).join('')}</select></div>` : ''}
      ${dvMode(im, 'backlight', 'Backlight compensation', 'Brightens the subject when it is against a bright background (a doorway, the sky).')}
      ${dvMode(im, 'wdr', 'Wide dynamic range (WDR)', 'Shows detail in bright and dark parts of the picture at once, e.g. a shaded porch on a sunny day. Can blur fast movement on some cameras.')}
      ${dvMode(im, 'white_balance', 'White balance', 'Automatic keeps colours natural as the light changes.')}
      </div>`;
  }
  h += '</div>';
  h += '<div class="row dv-apply"><span class="spacer"></span><button type="button" class="primary" id="dv-apply" disabled>Apply to the camera</button></div>';
  box.innerHTML = h;
  const busy = async (btn, fn) => { const t0 = btn.textContent; btn.disabled = true; btn.textContent = 'Saving…'; try { await fn(); } catch (e) { toast(e.message, true); } finally { btn.disabled = false; btn.textContent = t0; } };
  const url = (p) => `api/cameras/${enc(editingId)}/device/${p}`;
  $('dv-reload').onclick = loadDeviceTab;
  $('dv-reboot').onclick = () => { if (confirm('Restart the camera now? It will be offline for about a minute.')) busy($('dv-reboot'), async () => { await api(url('reboot'), {method: 'POST'}); toast('The camera is restarting.'); }); };
  box.querySelectorAll('[data-tz]').forEach(a => a.onclick = (e) => { e.preventDefault(); $('dv-tz').value = a.dataset.tz; });
  box.querySelectorAll('input[type=range]').forEach(el => el.oninput = () => { const v = $(el.id + '-v'); if (v) v.textContent = el.value; });
  const syncDhcp = () => { const d = document.querySelector('input[name=dv-dhcp]:checked'); if (!d) return; ['dv-ip', 'dv-prefix', 'dv-gw', 'dv-dns'].forEach(x => $(x).disabled = d.value === '1'); };
  box.querySelectorAll('input[name=dv-dhcp]').forEach(x => x.onchange = syncDhcp); syncDhcp();
  // Remember which parts were changed; "Save" sends only those.
  deviceDirty = new Set();
  box.querySelectorAll('[data-sec]').forEach(sec => {
    const mark = () => deviceDirty.add(sec.dataset.sec === 'video' ? 'video:' + sec.dataset.k : sec.dataset.sec);
    sec.addEventListener('input', mark); sec.addEventListener('change', mark);
    const on = () => { $('dv-apply').disabled = false; };
    sec.addEventListener('input', on); sec.addEventListener('change', on);
  });
  $('dv-web').onclick = () => openCameraPage(res.address.replace(/:\d+$/, ''));
  $('dv-apply').onclick = () => busy($('dv-apply'), async () => { const done = await saveDevice(); toast(done.length ? 'On the camera: ' + done.join(', ') + ' changed' : 'Nothing to change'); $('dv-apply').disabled = true; });
  const timeBody = () => ({mode: val('dv-mode'), tz: val('dv-tz').trim(), ntp_dhcp: false, ntp: val('dv-ntp').split(/[,\s]+/).filter(Boolean)});
  if ($('dv-time-sync')) $('dv-time-sync').onclick = () => busy($('dv-time-sync'), async () => { await api(url('time'), {method: 'PUT', json: {...timeBody(), sync_clock: true}}); toast("The camera's clock now matches this computer."); loadDeviceTab(); });
  saveDevice = async () => {
    const done = [];
    if (deviceDirty.has('network') && n) {
      const dhcp = document.querySelector('input[name=dv-dhcp]:checked').value === '1';
      const body = {token: n.token, mac: n.mac, dhcp, ip: val('dv-ip').trim(), prefix: +val('dv-prefix'), gateway: val('dv-gw').trim(),
        dns: val('dv-dns').split(/[,\s]+/).filter(Boolean), dns_dhcp: n.dns_dhcp, hostname: val('dv-host').trim(), update_nvr: chk('dv-upd')};
      const changing = dhcp !== n.dhcp || body.ip !== n.ip || body.prefix !== n.prefix;
      if (!changing || confirm((dhcp ? 'Switch the camera to an automatic (DHCP) address? Its address may change and the NVR will lose it until you enter the new address.'
        : `Change the camera's address from ${n.ip} to ${body.ip}?`) + '\n\nSome cameras restart to apply a new address; that is done automatically.')) {
        const r2 = await api(url('network'), {method: 'PUT', json: body});
        done.push('network' + (r2.nvr_updated ? ' (the NVR now uses the new address)' : '') + (r2.restarted ? ' — the camera is restarting' : ''));
      }
    }
    if (deviceDirty.has('time') && t) { await api(url('time'), {method: 'PUT', json: timeBody()}); done.push('date & time'); }
    for (const el of box.querySelectorAll('.dv-stream')) {
      if (!deviceDirty.has('video:' + el.dataset.k)) continue;
      const v = r.video[+el.dataset.k], [w, hh] = el.querySelector('.dv-res').value.split('x').map(Number), enc2 = el.querySelector('.dv-enc');
      await api(url('video'), {method: 'PUT', json: {token: v.token, width: w, height: hh, fps: +el.querySelector('.dv-fps').value, bitrate: Math.round(+el.querySelector('.dv-br').value),
        gov: Math.round(+el.querySelector('.dv-gov').value) || 0, encoding: enc2 ? enc2.value : ''}});
      done.push(`stream ${+el.dataset.k + 1}`);
    }
    if (deviceDirty.has('imaging') && im) {
      const g = (k) => $('dv-' + k) ? +$('dv-' + k).value : null;
      const m = (k) => $('dv-' + k) ? $('dv-' + k).value : null;
      await api(url('imaging'), {method: 'PUT', json: {brightness: g('brightness'), contrast: g('contrast'), saturation: g('saturation'), sharpness: g('sharpness'), ir_cut: m('ir'),
        backlight: m('backlight'), backlight_level: g('backlight_level'), wdr: m('wdr'), wdr_level: g('wdr_level'), white_balance: m('white_balance')}});
      done.push('picture');
    }
    deviceDirty.clear();
    return done;
  };
}
let deviceDirty = new Set(), saveDevice = null;
// The camera's own web page (its settings), in a new tab.
function openCameraPage(host) {
  if (!host) return toast('Enter the camera’s IP address first', true);
  window.open('http://' + host + '/', '_blank', 'noopener');
}
// The camera's address, from the quick setup or the stream address.
function cameraHost() {
  const ip = ($('q-ip') && val('q-ip').trim()) || '';
  if (ip) return ip;
  const m = (val('c-url') || '').match(/^[a-z]+:\/\/(?:[^@\/]*@)?([^:\/?]+)/i);
  return m ? m[1] : '';
}

// ---------- zones ----------
let dlgZones = [], zoneDraft = null, zoneUnbind = null;
const ZONE_COLORS = ['#22c55e', '#4f8cff', '#f59e0b', '#ec4899', '#a78bfa', '#14b8a6', '#ef4444', '#eab308'];
const ZONE_OBJECTS = ['person', 'vehicle', 'bicycle', 'dog', 'cat', 'bird'];
function setupZones(c, camId) {
  dlgZones = JSON.parse(JSON.stringify(c.zones || []));
  zoneDraft = null;
  if (zoneUnbind) zoneUnbind();
  zoneUnbind = camId ? Live.bind($('z-prev').querySelector('img'), camId, 'sub') : null;
  const svg = $('z-svg');
  const at = (e) => { const r = svg.getBoundingClientRect(); return [Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)), Math.min(1, Math.max(0, (e.clientY - r.top) / r.height))]; };
  const startDraft = (kind) => { zoneDraft = {kind, points: []}; $('z-done').hidden = kind === 'line'; $('z-msg').textContent = kind === 'line' ? 'Click the two ends of the line.' : 'Click the corners; click the first corner or Done to finish.'; drawZones(); };
  $('z-add-area').onclick = () => startDraft('area');
  $('z-add-line').onclick = () => startDraft('line');
  $('z-done').onclick = () => finishDraft();
  // Drag corners to adjust; click to place new corners.
  let drag = null;
  svg.onpointerdown = (e) => {
    const h = e.target.closest('[data-zi]');
    if (h && !zoneDraft) { e.preventDefault(); drag = {zi: +h.dataset.zi, pi: +h.dataset.pi}; svg.setPointerCapture(e.pointerId); return; }
    if (!zoneDraft) return;
    const p = at(e), d = zoneDraft;
    if (d.kind === 'area' && d.points.length >= 3 && Math.hypot(p[0] - d.points[0][0], p[1] - d.points[0][1]) < 0.03) return finishDraft();
    d.points.push(p);
    if (d.kind === 'line' && d.points.length === 2) return finishDraft();
    drawZones();
  };
  svg.onpointermove = (e) => { if (!drag) return; dlgZones[drag.zi].points[drag.pi] = at(e); drawZones(); };
  svg.onpointerup = svg.onpointercancel = () => { drag = null; };
  drawZones(); renderZoneList();
}
function finishDraft() {
  const d = zoneDraft; zoneDraft = null;
  $('z-done').hidden = true; $('z-msg').textContent = 'Drag the corners to adjust.';
  if (!d || d.points.length < (d.kind === 'line' ? 2 : 3)) { drawZones(); return; }
  const n = dlgZones.filter(z => z.kind === d.kind).length + 1;
  dlgZones.push({name: d.kind === 'line' ? `Line ${n}` : `Area ${n}`, kind: d.kind, points: d.points, objects: [], required: false, loiter_seconds: 0, direction: 'any'});
  drawZones(); renderZoneList();
}
function drawZones() {
  const svg = $('z-svg'); if (!svg) return;
  const pts = (p) => p.map(q => q.join(',')).join(' ');
  let h = '';
  dlgZones.forEach((z, zi) => {
    const c = ZONE_COLORS[zi % ZONE_COLORS.length];
    if (z.kind === 'line') {
      const [a, b] = z.points;
      h += `<line x1="${a[0]}" y1="${a[1]}" x2="${b[0]}" y2="${b[1]}" stroke="${c}" stroke-width="3" vector-effect="non-scaling-stroke"/>`;
    } else h += `<polygon points="${pts(z.points)}" fill="${c}" fill-opacity=".22" stroke="${c}" stroke-width="2" vector-effect="non-scaling-stroke"/>`;
  });
  if (zoneDraft && zoneDraft.points.length) {
    h += zoneDraft.kind === 'area' ? `<polyline points="${pts(zoneDraft.points)}" fill="none" stroke="#fff" stroke-dasharray="4 3" stroke-width="2" vector-effect="non-scaling-stroke"/>` : '';
  }
  svg.innerHTML = h;
  // Corner handles and labels as HTML on top (round at any picture shape).
  const box = $('z-prev');
  box.querySelectorAll('.zh, .zl').forEach(e => e.remove());
  dlgZones.forEach((z, zi) => {
    const c = ZONE_COLORS[zi % ZONE_COLORS.length];
    z.points.forEach((p, pi) => box.insertAdjacentHTML('beforeend', `<span class="zh" data-zi="${zi}" data-pi="${pi}" style="left:${p[0] * 100}%;top:${p[1] * 100}%;background:${c}">${z.kind === 'line' ? (pi ? 'B' : 'A') : ''}</span>`));
    const cx = z.points.reduce((s, p) => s + p[0], 0) / z.points.length, cy = z.points.reduce((s, p) => s + p[1], 0) / z.points.length;
    box.insertAdjacentHTML('beforeend', `<span class="zl" style="left:${cx * 100}%;top:${cy * 100}%;border-color:${c}">${esc(z.name)}</span>`);
  });
  if (zoneDraft) zoneDraft.points.forEach(p => box.insertAdjacentHTML('beforeend', `<span class="zh draft" style="left:${p[0] * 100}%;top:${p[1] * 100}%"></span>`));
  // Handles are HTML; pass their presses to the SVG handler.
  box.querySelectorAll('.zh[data-zi]').forEach(hd => hd.onpointerdown = (e) => { if (!zoneDraft) $('z-svg').onpointerdown(e); });
}
function renderZoneList() {
  const box = $('z-list'); if (!box) return;
  box.innerHTML = dlgZones.length ? '' : '<div class="hint">No zones yet: the whole picture counts.</div>';
  dlgZones.forEach((z, zi) => {
    const c = ZONE_COLORS[zi % ZONE_COLORS.length], el = document.createElement('div');
    el.className = 'zone-item';
    el.style.borderLeftColor = c;
    el.innerHTML = `<div class="row"><input type="text" class="z-name" value="${esc(z.name)}" style="width:180px"><span class="muted">${z.kind === 'line' ? 'Line' : 'Area'}</span><span class="spacer"></span><button type="button" class="small danger z-del">Delete</button></div>
      <div class="chips z-objs"><span class="muted small">Objects:</span>${ZONE_OBJECTS.map(o => `<label><input type="checkbox" value="${o}" ${z.objects.includes(o) ? 'checked' : ''}>${labelIcon(o)} ${o}</label>`).join('')}<span class="muted small">(none ticked = any)</span></div>
      ${z.kind === 'line' ? `<div class="row"><span class="muted">Report crossings</span><select class="z-dir"><option value="any">both ways</option><option value="ab">only A → B</option><option value="ba">only B → A</option></select></div>`
        : `<div class="row" style="flex-wrap:wrap;gap:14px">
            <label class="check"><input type="checkbox" class="z-req" ${z.required ? 'checked' : ''}> Only alert for objects inside this area${tip('Objects outside this area don\u2019t raise an alert. Example: draw your driveway so cars driving past on the street are ignored.')}</label>
            <label class="check">Alert if something stays longer than <input type="number" class="z-loiter" min="0" max="3600" value="${z.loiter_seconds}" style="width:80px"> seconds${tip('Loitering: someone (or something) staying in this area longer than this raises an alert. 0 = off. Example: 60 for a person hanging around your front gate.')}</label>
            <label class="check">Real length <input type="number" class="z-dist" min="0" max="1000" step="0.5" value="${z.distance_m || 0}" style="width:80px"> metres${tip('To measure speed: draw the area along a road or path, and enter how long its longer side really is (pace it out, or use a map). Alerts then say e.g. \u201cCar going 42 km/h through Road\u201d. 0 = off. It\u2019s an estimate: best when the camera looks across the road rather than along it.')}</label></div>`}`;
    const upd = () => {
      z.name = el.querySelector('.z-name').value.trim() || z.name;
      z.objects = [...el.querySelectorAll('.z-objs input:checked')].map(i => i.value);
      if (z.kind === 'line') z.direction = el.querySelector('.z-dir').value;
      else { z.required = el.querySelector('.z-req').checked; z.loiter_seconds = Math.max(0, Math.round(+el.querySelector('.z-loiter').value || 0)); z.distance_m = Math.max(0, +el.querySelector('.z-dist').value || 0); }
      drawZones();
    };
    if (z.kind === 'line') el.querySelector('.z-dir').value = z.direction || 'any';
    el.addEventListener('input', upd); el.addEventListener('change', upd);
    el.querySelector('.z-del').onclick = () => { dlgZones.splice(zi, 1); drawZones(); renderZoneList(); };
    box.appendChild(el);
  });
}

async function finishSave(body, stay, background) {
  const err = (m) => { $('c-err').hidden = false; $('c-err').textContent = m; };
  const btn = $('c-save');
  const move = $('c-move-row') && !$('c-move-row').hidden && chk('c-move');
  const id = editingId, clone = cloneMode;
  const send = () => id ? api(`api/cameras/${enc(id)}?move_recordings=${!!move}`, {method: 'PUT', json: body}) : api('api/cameras', {method: 'POST', json: body});
  const after = async () => {
    await loadSettings(); await refreshStatus();
    if (page === 'settings') showSettings(section); else route();
  };
  // (Moving recordings to a new folder carries on in the background, as a
  // task under System → Tasks: the camera records into the new folder at once.)
  // Otherwise the window closes at once and the camera is saved (and its
  // video restarted) in the background. If it's refused, the window comes
  // back with what was typed and why, unless another camera was opened since.
  const gen = camDlgGen;
  if (background && id) {
    // Moving on to another camera: this one is saved meanwhile (what the
    // window shows for it is updated now, in case it's opened again).
    camDirty = false;
    const i = cameraCfgs.findIndex(x => x.id === id);
    if (i >= 0) cameraCfgs[i] = {...cameraCfgs[i], ...body};
    send().then(async () => { toast(`${body.name || 'Camera'} saved`); await loadSettings(); await refreshStatus(); })
      .catch(e => toast(`${body.name || 'Camera'} not saved: ${e.message}`, true));
    return true;
  }
  if (stay) {
    // Saved with the window left open: the same camera stays in it (a new
    // one is edited as itself from now on).
    const b = $('c-save-stay'); b.disabled = true; b.textContent = 'Saving…'; $('c-err').hidden = true;
    // What's being saved now is no longer unsaved (a change typed while it
    // saves sets this again).
    const wasDirty = camDirty; camDirty = false;
    try {
      const saved = await send();
      if (!id && saved && saved.id) { editingId = saved.id; cloneMode = false; }
      if (move && $('c-move-row')) { $('c-move-row').hidden = true; $('c-move').checked = false; }
      toast(move ? 'Camera saved — its recordings are moving to the new folder (progress under System → Tasks)' : id ? 'Camera saved' : clone ? 'Camera cloned' : 'Camera added');
      await loadSettings(); await refreshStatus();
      return true;
    } catch (e) { camDirty = camDirty || wasDirty; err('Not saved: ' + e.message); toast('Camera not saved: ' + e.message, true); return false; }
    finally { b.disabled = false; b.textContent = 'Save'; }
  }
  closeCameraDialog();
  toast('Saving camera…');
  try {
    await send();
    toast(move ? 'Camera updated — its recordings are moving to the new folder (progress under System → Tasks)' : id ? 'Camera updated' : clone ? 'Camera cloned' : 'Camera added');
    await after();
  } catch (e) {
    // Shown next to Save (and as a message), so it's seen whichever tab is open.
    if (camDlgGen === gen && !$('cam-dialog').open) { $('cam-dialog').showModal(); err('Not saved: ' + e.message); }
    toast('Camera not saved: ' + e.message, true);
  }
}

// ---------- folder picker ----------
// Browse folders on the NVR computer (the browser may be on another device).
function pickFolder(initial, title) {
  return new Promise((resolve) => {
    const f = $('f-fs'), dlg = $('fs-dialog');
    let cur = null;
    const done = (v) => { dlg.close(); resolve(v); };
    const load = async (path) => {
      let l;
      try { l = await api('api/fs?path=' + enc(path || '')); }
      catch (e) { toast(e.message, true); if (path) return load(''); return; }
      cur = l;
      const space = (p) => p.free_bytes != null ? `<span class="muted">${fmtBytes(p.free_bytes)} free of ${fmtBytes(p.total_bytes)}</span>` : '';
      f.innerHTML = `<div class="head"><h2>${esc(title || 'Choose a folder')}</h2><button type="button" class="small" data-close>✕</button></div>
        <div class="body">
          <div class="row" style="margin-bottom:8px"><input type="text" id="fs-path" value="${esc(l.path)}" placeholder="Type a path, e.g. D:\\NVR, \\\\NAS\\cameras or /mnt/nas" style="flex:1"><button type="button" id="fs-go">Go</button></div>
          <div class="row" style="margin-bottom:10px">${l.places.map(p => `<button type="button" class="small" data-path="${esc(p.path)}" title="${esc(p.free_bytes != null ? fmtBytes(p.free_bytes) + ' free' : '')}">💾 ${esc(p.name)}</button>`).join('')}</div>
          ${l.path ? `<div class="row" style="margin-bottom:6px"><b style="flex:1;word-break:break-all">${esc(l.path)}</b>${space(l)}</div>
            <div class="fs-list">${l.parent ? `<button type="button" data-path="${esc(l.parent)}">⬑ Up one level</button>` : ''}
              ${l.folders.map(d => `<button type="button" data-path="${esc(d.path)}">📁 ${esc(d.name)}</button>`).join('') || '<div class="muted" style="padding:8px">No folders here.</div>'}</div>
            <div class="row" style="margin-top:8px"><input type="text" id="fs-new" placeholder="New folder name" style="flex:1"><button type="button" id="fs-mk">Create folder</button></div>
            ${l.writable ? '' : '<div class="err" style="margin-top:8px">The NVR cannot write to this folder. Choose another or change its permissions.</div>'}`
          : '<div class="muted">Choose a drive above, or type a path.</div>'}
          <div class="hint" style="margin-top:8px">Network drives: type the share path (e.g. <code>\\\\NAS\\cameras</code> on Windows, or a mounted folder like <code>/mnt/nas</code>). Cloud drives: pick the synced folder, e.g. Google Drive for desktop's <code>G:\\My Drive</code>.</div>
        </div>
        <div class="foot"><button type="button" data-close>Cancel</button><button type="button" class="primary" id="fs-ok" ${l.path && l.writable ? '' : 'disabled'}>Use this folder</button></div>`;
      f.querySelectorAll('[data-close]').forEach(b => b.onclick = () => done(null));
      f.querySelectorAll('[data-path]').forEach(b => b.onclick = () => load(b.dataset.path));
      $('fs-go').onclick = () => load(val('fs-path'));
      $('fs-path').onkeydown = (e) => { if (e.key === 'Enter') { e.preventDefault(); load(val('fs-path')); } };
      if ($('fs-mk')) $('fs-mk').onclick = async () => {
        try { const r = await api('api/fs/mkdir', {method: 'POST', json: {parent: cur.path, name: val('fs-new')}}); load(r.path); }
        catch (e) { toast(e.message, true); }
      };
      $('fs-ok').onclick = () => done(cur.path);
    };
    f.onsubmit = (e) => e.preventDefault();
    load(initial).then(() => dlg.showModal());
  });
}

// ---------- storage ----------
async function renderStorage(body) {
  const s = settings.storage, ar = s.archive || {};
  const segs = [[1, '1 second'], [5, '5 seconds'], [10, '10 seconds'], [15, '15 seconds'], [300, '5 minutes'], [600, '10 minutes'], [900, '15 minutes'], [1800, '30 minutes'], [3600, '1 hour'], [7200, '2 hours'], [21600, '6 hours'], [43200, '12 hours'], [86400, 'One long file per day']];
  if (!segs.some(x => x[0] === s.segment_seconds)) segs.unshift([s.segment_seconds, fmtDur(s.segment_seconds)]);
  const usage = await api('api/usage').catch(() => null);
  const used = (id) => usage && usage.cameras.find(u => u.camera === id);
  const keepH = ar.after_hours || 24, keepDays = keepH % 24 === 0 && keepH >= 48;
  const onArch = !!ar.enabled;
  body.innerHTML = `<div class="stor-flow" id="stor-flow"></div>
  <form class="card" id="f-storage"><div class="stor-cols">
   <section class="stor-tier" id="tier1"><div class="tier-h"><span class="tier-n">1</span><div><h2>Local disk</h2><div class="muted small">Where every camera records first</div></div></div>
    <input type="hidden" id="s-dir" value="${esc(s.dir)}">
    <div class="sf"><label for="s-seg">Default file length${tip('Recordings are split into files of this length (each camera can have its own). Very short files make thousands of files a day and slow browsing down.')}</label>
      <select id="s-seg">${segs.map(([v, t]) => `<option value="${v}" ${v === s.segment_seconds ? 'selected' : ''}>${t}</option>`).join('')}</select></div>
    <div class="sf"><label for="s-keepn" id="s-keep-l">${onArch ? 'Keep on the local disk for' : 'Keep recordings for'}${tip('With deep storage on: footage stays on the local disk this long, then moves to deep storage. With it off: footage older than this is deleted (0 = keep until the disk limits below).')}</label>
      <div class="sf-row" id="s-keep-deep" ${onArch ? '' : 'hidden'}><input type="number" id="s-keepn" min="1" value="${keepDays ? keepH / 24 : keepH}"><select id="s-keepu"><option value="1" ${keepDays ? '' : 'selected'}>hours</option><option value="24" ${keepDays ? 'selected' : ''}>days</option></select><span class="muted">then moved</span></div>
      <div class="sf-row" id="s-keep-del" ${onArch ? 'hidden' : ''}><input type="number" id="s-ret" min="0" value="${s.retention_days}"><span class="muted">days (0 = until the disk limits)</span></div></div>
    <div class="sf"><label for="s-max">Maximum space${tip('The most space all recordings together may use on the local disk. When it’s reached, the oldest recordings are deleted (or, with deep storage, moved first). Example: 1000 on a 2 TB drive.')}</label>
      <div class="sf-row"><input type="number" id="s-max" min="0" step="0.5" value="${s.max_storage_gb}"><span class="muted">GB (0 = the whole disk)</span></div></div>
    <div class="sf"><label for="s-free">Keep free on disk${tip('GAZE never fills the disk past this: the oldest recordings are deleted to keep this much space free, so Windows and other programs keep working.')}</label>
      <div class="sf-row"><input type="number" id="s-free" min="0" step="0.5" value="${s.min_free_gb}"><span class="muted">GB always free</span></div></div>
   </section>
   <section class="stor-tier ${onArch ? '' : 'off'}" id="tier2"><div class="tier-h"><span class="tier-n">2</span><div><h2>Deep storage</h2><div class="muted small">A NAS or big drive for older footage</div></div>
      <label class="check tier-sw"><input type="checkbox" id="a-on" ${onArch ? 'checked' : ''}> On</label></div>
    <div id="a-form">
    <div class="sf"><label for="a-dir">Folder${tip('Each camera gets its own folder inside. A network share or another drive. Every file is checked after it is moved.')}</label>
      <div class="sf-row"><input type="text" id="a-dir" value="${esc(ar.dir || '')}" placeholder="\\\\NAS\\cameras  or  D:\\Archive" class="grow"><button type="button" class="small" id="a-pick">Choose…</button></div></div>
    <div class="sf"><label for="a-user">Share login${tip('Only if the NAS share asks for a user name and password (Windows). Leave empty for a drive or an open share.')}</label>
      <div class="sf-row"><input type="text" id="a-user" value="${esc(ar.user || '')}" placeholder="user (optional)" autocomplete="off" class="grow"><input type="password" id="a-pass" placeholder="${ar.has_password ? '•••••• (saved)' : 'password'}" autocomplete="new-password" class="grow"></div></div>
    <div class="sf"><label for="a-ret">Keep there for</label>
      <div class="sf-row"><input type="number" id="a-ret" min="0" value="${ar.retention_days || 0}"><span class="muted">days (0 = no age limit)</span></div></div>
    <div class="sf"><label for="a-max">Size limit${tip('The oldest footage in deep storage goes first when it is full.')}</label>
      <div class="sf-row"><input type="number" id="a-max" min="0" step="1" value="${ar.max_gb || 0}"><span class="muted">GB (0 = no limit)</span></div></div>
    <div class="sf-row sf-btns"><button type="button" class="small" id="a-test">Test the folder</button><button type="button" class="small" id="a-now" ${onArch ? '' : 'disabled'} title="Move everything that's due now instead of waiting a minute">⇢ Move now</button><span id="a-result" class="small"></span></div>
    </div></section>
   <section class="stor-tier" id="tier3"><div class="tier-h"><span class="tier-n">3</span><div><h2>Alerts &amp; time-lapse</h2><div class="muted small">What you look back at</div></div></div>
    <div class="sf"><label for="s-aret">Keep alerts for${tip('Alerts are what you look back at, so they can be kept longer than ordinary footage. An alert’s clip, picture and the stretch of recording it plays from are kept this long. Example: recordings 7 days, alerts 60 days.')}</label>
      <div class="sf-row"><input type="number" id="s-aret" min="0" value="${s.alert_retention_days || 0}"><span class="muted">days (0 = as long as recordings)</span></div></div>
    <div class="sf"><label class="check"><input type="checkbox" id="s-tlon" ${s.timelapse !== false ? 'checked' : ''}> Time-lapse previews${tip('The pictures shown while dragging along a timeline. Off: dragging moves the video itself, and nothing is kept or made.')}</label></div>
    <div class="sf"><label for="s-tlsec">How often${tip('How often a small picture is kept for the time-lapse, and how big. More often is smoother when you drag along the timeline; sharper is clearer. Example: one every 10 seconds at standard size uses about 35 MB a day per camera.')}</label>
      <select id="s-tlsec">${[...new Set([2, 5, 10, 20, 30, 60, s.timelapse_seconds || 10])].sort((a, b) => a - b).map(n => `<option value="${n}" ${n === (s.timelapse_seconds || 10) ? 'selected' : ''}>One every ${n} seconds${n === 2 ? ' — smoothest' : n === 10 ? ' — standard' : n === 60 ? ' — lightest' : ''}</option>`).join('')}</select></div>
    <div class="sf"><label for="s-tlw">Picture size</label>
      <select id="s-tlw">${[[256, 'Standard (256 × 144)'], [384, 'Sharp (384 × 216)'], [512, 'Sharpest (512 × 288)']].map(([w, t]) => `<option value="${w}" ${w === (s.timelapse_width || 256) ? 'selected' : ''}>${t}</option>`).join('')}</select>
      <div class="hint" id="s-tlsec-info"></div></div>
    <div class="sf-row sf-btns"><button type="button" class="small" id="s-tlremake">🖼️ Remake time-lapse…</button></div>
    <div class="sf"><label for="s-dlkeep">Keep downloads for${tip('Videos made from Recordings and Alerts, and Evidence Locker ZIPs, are kept in System → Downloads to download again, then deleted. They are kept in GAZE’s data folder.')}</label>
      <div class="sf-row"><input type="number" id="s-dlkeep" min="1" value="${s.downloads_keep_days || 7}"><span class="muted">days</span></div>
      <div class="sf-row"><input type="number" id="s-dlmax" min="0" step="1" value="${s.downloads_max_gb ?? 20}"><span class="muted">GB at most (0 = no limit)</span></div></div>
   </section></div>
  <div id="a-stat" class="a-stat"></div>
  <div class="actions"><button class="primary">Save</button><a class="btn" href="#system">See space &amp; days of recording →</a></div></form>
  <div class="card"><h2>Each camera</h2>
    <div class="muted small" style="margin-bottom:10px">Where each camera records, what's on the local disk and in deep storage, and its own deep storage times if it needs different ones. Changes here save straight away.</div>
    <div class="stor-cams" id="stor-cams"><div class="stor-cam head"><div>Camera &amp; folder</div><div>Local disk</div><div>Deep storage</div><div>Waiting to move</div><div>Deep storage rule</div></div>
    ${cameraCfgs.map(c => { const dir = used(c.id) ? used(c.id).dir : (c.storage_dir || s.dir) + '/' + c.id; return `<div class="stor-cam" data-id="${esc(c.id)}">
      <div class="sc-name" data-h="Camera"><b>${esc(c.name)}</b><code title="${esc(dir)}">${esc(dir)}</code>
        <div class="sf-row"><button type="button" class="small" data-cam="${esc(c.id)}">Change folder…</button>${c.storage_dir ? `<button type="button" class="small" data-reset="${esc(c.id)}">Use default</button>` : ''}</div></div>
      <div data-h="Local disk"><div class="sc-v" data-k="local">${used(c.id) ? fmtBytes(used(c.id).used_bytes) : '–'}</div><div class="sub" data-k="localn"></div></div>
      <div data-h="Deep storage"><div class="sc-v" data-k="deep">–</div><div class="sub" data-k="deepn"></div><button type="button" class="small sc-browse" hidden>Browse…</button></div>
      <div data-h="Waiting to move"><div class="sc-v" data-k="wait">–</div></div>
      <div data-h="Deep storage rule"><select class="small sc-mode"><option value="" ${!c.archive_mode ? 'selected' : ''}>As in the settings above</option><option value="off" ${c.archive_mode === 'off' ? 'selected' : ''}>Stay on the local disk</option><option value="custom" ${c.archive_mode === 'custom' ? 'selected' : ''}>Its own times…</option></select>
        <div class="sf-row sc-custom" ${c.archive_mode === 'custom' ? '' : 'hidden'}><input type="number" class="sc-h-n" min="1" value="${c.archive_after_hours || 24}"><span class="muted small">hours local, then</span><input type="number" class="sc-d-n" min="0" value="${c.archive_retention_days || 0}"><span class="muted small">days there</span></div></div></div>`; }).join('')}</div>
    <div class="hint">Changing a folder can move the camera's existing recordings too. Moving to another drive copies the files, which can take a while; the camera pauses recording during the move.</div></div>`;
  // The path of footage, as a picture: record → local disk → deep storage → deleted, drawn from the
  // settings on this page as they're typed (and from each camera's own rule), with what's on disk now.
  const plural = (n, w) => `${n} ${w}${n === 1 ? '' : 's'}`;
  const flowNode = (cls, icon, title, value, lines) => `<div class="fl ${cls}"><div class="fl-h"><span class="fl-i">${icon}</span>${title}</div><div class="fl-v">${value}</div>${lines.filter(Boolean).map(l => `<div class="fl-d">${l}</div>`).join('')}</div>`;
  const flowArrow = (label) => `<div class="fl-a"><span>${label}</span></div>`;
  const flow = () => {
    const deep = chk('a-on');
    const on = cameraCfgs.filter(c => c.enabled && c.record_mode !== 'off');
    const modes = {};
    on.forEach(c => { const t = MODE_TEXT[c.record_mode] || c.record_mode; modes[t] = (modes[t] || 0) + 1; });
    const modeLines = Object.entries(modes).sort((a, b) => b[1] - a[1]).map(([t, n]) => `${n} × ${esc(t)}`);
    const idle = cameraCfgs.length - on.length;
    const segSel = $('s-seg'), seg = segSel && segSel.selectedOptions[0] ? segSel.selectedOptions[0].textContent : '';
    // Local disk: how long, the limits, and what it holds now.
    const keepN = num('s-keepn') || 24, keepUnit = val('s-keepu') === '24' ? 'day' : 'hour';
    const ret = num('s-ret'), maxGb = num('s-max'), freeGb = num('s-free');
    const keep = deep ? plural(keepN, keepUnit) : ret ? plural(ret, 'day') : 'Until full';
    const cams = usage ? usage.cameras : [];
    const usedB = cams.reduce((a, u) => a + (u.used_bytes || 0), 0), dayB = cams.reduce((a, u) => a + (u.bytes_per_day || 0), 0);
    const local = [
      usage ? `${fmtBytes(usedB)} used now${dayB ? ` · ${fmtBytes(dayB)} a day` : ''}` : '',
      maxGb ? `At most ${maxGb} GB${dayB && !deep ? ` (about ${plural(Math.max(1, Math.floor(maxGb * 1e9 / dayB)), 'day')})` : ''}` : '',
      freeGb ? `${freeGb} GB always kept free` : '',
    ];
    // Deep storage, and the cameras that don't follow the general rule.
    const stay = cameraCfgs.filter(c => c.archive_mode === 'off').length, own = cameraCfgs.filter(c => c.archive_mode === 'custom').length;
    const aRet = num('a-ret'), aMax = num('a-max'), aDir = val('a-dir').trim();
    const dirShort = aDir ? esc(aDir.length > 28 ? '…' + aDir.slice(-27) : aDir) : '<span class="err">No folder chosen</span>';
    // Gone: whichever limit comes first.
    const goneWhen = deep
      ? [aRet ? `After ${plural(aRet, 'day')} in deep storage` : '', aMax ? `Oldest first above ${aMax} GB` : '', !aRet && !aMax ? 'Only when deep storage is full' : '']
      : [ret ? `After ${plural(ret, 'day')}` : '', maxGb ? `Oldest first above ${maxGb} GB` : '', freeGb ? `Or when the disk has under ${freeGb} GB free` : '', !ret && !maxGb && !freeGb ? 'Only when the disk is full' : ''];
    const aRetAlerts = num('s-aret');
    const cloud = settings.cloud || {};
    const extras = [
      aRetAlerts ? `<span class="fl-x">🔔 Alerts and their clips kept ${plural(aRetAlerts, 'day')}</span>` : '',
      cloud.enabled && cloud.remote ? `<span class="fl-x">☁ Backup copies ${({ai: 'AI alerts', events: 'every alert', all: 'every recording'})[cloud.upload] || 'alerts'} to ${esc(cloud.remote.length > 30 ? '…' + cloud.remote.slice(-29) : cloud.remote)}</span>` : '',
      deep && stay ? `<span class="fl-x">📌 ${plural(stay, 'camera')} stay${stay === 1 ? 's' : ''} on the local disk</span>` : '',
      deep && own ? `<span class="fl-x">⏱ ${plural(own, 'camera')} with ${own === 1 ? 'its' : 'their'} own times</span>` : '',
    ].filter(Boolean);
    $('stor-flow').innerHTML = `<div class="fl-row">`
      + flowNode('rec', '🎥', 'Record', on.length ? plural(on.length, 'camera') : 'No cameras', [...modeLines.slice(0, 3), idle ? `${idle} not recording` : '', seg ? `Files of ${esc(seg.toLowerCase())}` : ''])
      + flowArrow('writes to')
      + flowNode('local', '💾', 'Local disk', esc(keep), local)
      + (deep ? flowArrow(`moves after ${plural(keepN, keepUnit)}`) + flowNode('deep', '🗄', 'Deep storage', aRet ? plural(aRet, 'day') : aMax ? `Up to ${aMax} GB` : 'No time limit', [dirShort, 'Each file checked after moving']) : '')
      + flowArrow('then')
      + flowNode('gone', '🗑', 'Deleted', '', goneWhen)
      + `</div>` + (extras.length ? `<div class="fl-extra">${extras.join('')}</div>` : '');
    $('tier2').classList.toggle('off', !deep);
    $('s-keep-deep').hidden = !deep; $('s-keep-del').hidden = deep;
    $('s-keep-l').firstChild.textContent = deep ? 'Keep on the local disk for' : 'Keep recordings for';
    $('a-now').disabled = !deep;
    body.querySelectorAll('#a-form input, #a-form button').forEach(x => { if (x.id !== 'a-now') x.disabled = !deep; });
  };
  $('f-storage').addEventListener('input', flow); $('f-storage').addEventListener('change', flow); flow();
  $('a-pick').onclick = async () => { const p = await pickFolder(val('a-dir') || '', 'Deep storage folder'); if (p) { $('a-dir').value = p; flow(); } };
  $('a-test').onclick = async () => {
    $('a-result').innerHTML = '<span class="muted">Testing…</span>';
    const r = await api('api/archive/test', {method: 'POST', json: {dir: val('a-dir'), user: val('a-user'), password: val('a-pass')}}).catch(e => ({ok: false, message: e.message}));
    $('a-result').innerHTML = `<span class="${r.ok ? 'ok' : 'err'}">${r.ok ? '✓' : '✗'} ${esc(r.message)}</span>`;
  };
  $('a-now').onclick = async () => { try { await api('api/archive/run', {method: 'POST'}); toast('Moving what\'s due — progress under System → Tasks'); setTimeout(paintArchive, 1500); } catch (e) { toast(e.message, true); } };
  // Each camera's own rule: saved straight away.
  body.querySelectorAll('.stor-cam[data-id]').forEach(row => {
    const id = row.dataset.id, mode = row.querySelector('.sc-mode'), custom = row.querySelector('.sc-custom');
    const save = async () => {
      custom.hidden = mode.value !== 'custom';
      const c = cameraCfgs.find(x => x.id === id);
      try {
        await api(`api/cameras/${enc(id)}`, {method: 'PUT', json: {...c, archive_mode: mode.value, archive_after_hours: Math.max(1, Math.round(+row.querySelector('.sc-h-n').value) || 24), archive_retention_days: Math.max(0, Math.round(+row.querySelector('.sc-d-n').value) || 0)}});
        await loadSettings(); toast('Saved'); paintArchive(); flow();
      } catch (e) { toast(e.message, true); }
    };
    mode.onchange = save; row.querySelectorAll('.sc-custom input').forEach(i => i.onchange = save);
    row.querySelector('.sc-browse').onclick = () => browseArchive(id);
  });
  paintArchive();
  const tlInfo = () => {
    const n = +val('s-tlsec') || 10, w = +val('s-tlw') || 256;
    // About 4 KB a picture at 256 wide, growing with the area.
    const perDay = 86400 / n * 4000 * (w / 256) ** 2;
    $('s-tlsec-info').textContent = `About ${fmtBytes(perDay)} a day per camera`;
  };
  $('s-tlsec').onchange = $('s-tlw').onchange = tlInfo; tlInfo();
  const tlOn = () => ['s-tlsec', 's-tlw', 's-tlremake'].forEach(x => $(x).disabled = !chk('s-tlon'));
  $('s-tlon').onchange = tlOn; tlOn();
  // New time-lapse settings: from now on only (what's made stays), or
  // remake what's already made too. Resolves 'new', 'remake' or null.
  const tlChoice = (remakeFirst) => new Promise(done => {
    const dlg = document.createElement('dialog'); dlg.className = 'wn-dlg';
    dlg.innerHTML = `<div class="head"><h2>🖼️ New time-lapse settings</h2></div><div class="body">
      <label class="tl-opt"><input type="radio" name="tlc" value="new" ${remakeFirst ? '' : 'checked'}><span><b>From now on only</b><br><span class="muted">New footage gets time-lapse pictures at the new settings. What's already made stays as it is — nothing is rebuilt and the computer isn't kept busy.</span></span></label>
      <label class="tl-opt"><input type="radio" name="tlc" value="remake" ${remakeFirst ? 'checked' : ''}><span><b>Also remake the older time-lapse</b><br><span class="muted">All time-lapse pictures are thrown away and made again at the new settings: the last 24 hours first, older days when you open them. Footage older than a few hours is read again from the recordings, which can keep the computer busy for a while (System → Tasks).</span></span></label>
      <div class="actions"><button type="button" data-v="">Cancel</button><button type="button" class="primary" data-v="ok">Save</button></div></div>`;
    document.body.appendChild(dlg); dlg.showModal();
    dlg.querySelectorAll('[data-v]').forEach(b => b.onclick = () => { const v = b.dataset.v && dlg.querySelector('input[name=tlc]:checked').value; dlg.close(); dlg.remove(); done(v || null); });
    dlg.addEventListener('cancel', () => { dlg.remove(); done(null); });
  });
  const remakeTimelapse = async () => { try { const r = await api('api/maintenance/previews', {method: 'POST'}); toast(r.message || 'Remaking the time-lapse'); } catch (e) { toast(e.message, true); } };
  let tlRemake = false;
  $('s-tlremake').onclick = async () => {
    const v = await tlChoice(true); if (!v) return;
    tlRemake = v === 'remake'; tlAsked = true; $('f-storage').requestSubmit();
  };
  let tlAsked = false;
  $('f-storage').onsubmit = async (e) => {
    e.preventDefault();
    // Time-lapse settings changed: say what happens to what's already made.
    const tlChanged = chk('s-tlon') && ((+val('s-tlsec') || 10) !== (s.timelapse_seconds || 10) || (+val('s-tlw') || 256) !== (s.timelapse_width || 256));
    if (tlChanged && !tlAsked) { const v = await tlChoice(false); if (!v) return; tlRemake = v === 'remake'; }
    const remake = tlRemake; tlAsked = false; tlRemake = false;
    const moving = false;
    if (moving) toast('Saving and moving recordings… this can take a while for large folders.');
    await saveSettings({move_recordings: moving, storage: {dir: val('s-dir').trim(), segment_seconds: num('s-seg'), retention_days: Math.round(num('s-ret')), alert_retention_days: Math.max(0, Math.round(num('s-aret')) || 0), max_storage_gb: num('s-max'), min_free_gb: num('s-free'), timelapse: chk('s-tlon'), timelapse_seconds: Math.min(120, Math.max(1, Math.round(num('s-tlsec')) || 10)), timelapse_width: +val('s-tlw') || 256,
      downloads_keep_days: Math.max(1, Math.round(num('s-dlkeep')) || 7), downloads_max_gb: Math.max(0, num('s-dlmax') || 0),
      archive: {enabled: chk('a-on'), dir: val('a-dir').trim(), user: val('a-user').trim(), password: val('a-pass'), after_hours: Math.max(1, Math.round((num('s-keepn') || 24) * (+val('s-keepu') || 1))), retention_days: Math.max(0, Math.round(num('a-ret')) || 0), max_gb: Math.max(0, num('a-max') || 0)}}});
    if (remake) await remakeTimelapse();
    renderStorage(body);
  };
  const changeCam = async (id, dir) => {
    const c = cameraCfgs.find(x => x.id === id);
    const move = confirm(`Move ${c.name}'s existing recordings to the new folder too?\n\nOK = move them\nCancel = leave them where they are (they will no longer show in the NVR)`);
    toast(move ? 'Moving recordings…' : 'Saving…');
    try {
      await api(`api/cameras/${enc(id)}?move_recordings=${move}`, {method: 'PUT', json: {...c, storage_dir: dir}});
      toast('Saved'); await loadSettings(); renderStorage(body);
    } catch (err) { toast(err.message, true); }
  };
  body.querySelectorAll('[data-cam]').forEach(b => b.onclick = async () => {
    const c = cameraCfgs.find(x => x.id === b.dataset.cam);
    const p = await pickFolder(c.storage_dir || s.dir, `Folder for ${c.name}`);
    if (p) changeCam(c.id, p);
  });
  body.querySelectorAll('[data-reset]').forEach(b => b.onclick = () => changeCam(b.dataset.reset, ''));
}


// Deep storage: what's where (refreshed while Settings → Recording & storage is open).
async function paintArchive() {
  if (section !== 'storage' || !$('stor-cams')) return;
  let ov; try { ov = await api('api/archive'); } catch (_) { return; }
  const t = (d) => d ? fmtDate(new Date(d)) : '';
  for (const c of ov.cameras) {
    const row = document.querySelector(`.stor-cam[data-id="${CSS.escape(c.id)}"]`); if (!row) continue;
    const q = (k) => row.querySelector(`[data-k="${k}"]`);
    q('local').textContent = fmtBytes(c.local.bytes);
    q('localn').textContent = `${c.local.files} file${c.local.files === 1 ? '' : 's'}${c.local.oldest ? ' · from ' + t(c.local.oldest) : ''}`;
    q('deep').textContent = c.active ? fmtBytes(c.archive.bytes) : 'Not used';
    q('deepn').textContent = c.active ? `${c.archive.files} file${c.archive.files === 1 ? '' : 's'}${c.archive.oldest ? ' · from ' + t(c.archive.oldest) : ''}` : (ov.enabled ? '' : 'Deep storage is off');
    q('wait').textContent = c.active ? (c.waiting.files ? `${c.waiting.files} · ${fmtBytes(c.waiting.bytes)}` : 'Nothing') : '–';
    row.querySelector('.sc-browse').hidden = !c.active || !c.archive.files;
  }
  const st = ov.status, el = $('a-stat'); if (!el) return;
  const tot = ov.cameras.reduce((a, c) => ({files: a.files + c.archive.files, bytes: a.bytes + c.archive.bytes, wf: a.wf + c.waiting.files, wb: a.wb + c.waiting.bytes}), {files: 0, bytes: 0, wf: 0, wb: 0});
  el.innerHTML = !ov.enabled ? '' : `<div class="a-grid"><div><span>In deep storage</span><b>${fmtBytes(tot.bytes)}</b><small>${tot.files} files</small></div>
    <div><span>Waiting to move</span><b>${tot.wf}</b><small>${fmtBytes(tot.wb)}</small></div>
    <div><span>Free there</span><b>${ov.free_bytes != null ? fmtBytes(ov.free_bytes) : '–'}</b><small>${ov.reachable ? 'reachable' : '<span class="err">not reachable</span>'}</small></div>
    <div><span>Moved since start</span><b>${st.moved_files}</b><small>${fmtBytes(st.moved_bytes)}${st.last_run ? ' · last check ' + fmtAgo(st.last_run) : ''}</small></div></div>
    ${st.last_error ? `<div class="err small" style="margin-top:6px">⚠ ${esc(st.last_error)} — it tries again by itself.</div>` : ''}`;
}
setInterval(() => { if (page === 'settings' && section === 'storage' && !document.hidden) paintArchive(); }, 5000);
async function browseArchive(id) {
  const c = cameraCfgs.find(x => x.id === id);
  let list = []; try { list = await api(`api/archive/${enc(id)}`); } catch (e) { return toast(e.message, true); }
  const dlg = document.createElement('dialog'); dlg.className = 'wn-dlg';
  dlg.innerHTML = `<div class="head"><h2>🗄 ${esc(c ? c.name : id)} — deep storage</h2></div><div class="body" style="max-height:60vh;overflow:auto">
    ${list.length ? `<table><thead><tr><th>From</th><th>To</th><th>Size</th><th></th></tr></thead><tbody>${list.map(r => `<tr><td>${fmtDate(new Date(r.start))}</td><td>${fmtTime(new Date(r.end))}</td><td>${fmtBytes(r.size)}</td><td><a class="btn small" target="_blank" href="api/archive/${enc(id)}/${enc(r.name)}">▶ Play</a> <a class="btn small" href="api/archive/${enc(id)}/${enc(r.name)}?download=1">⇩</a></td></tr>`).join('')}</tbody></table>` : '<div class="muted">Nothing here yet.</div>'}
    <div class="hint">The newest ${list.length >= 500 ? '500 ' : ''}recordings. Footage in deep storage plays from there on its own; the timeline shows what is on the local disk.</div>
    <div class="actions"><button type="button" class="primary" data-x>Close</button></div></div>`;
  document.body.appendChild(dlg); dlg.showModal();
  dlg.querySelector('[data-x]').onclick = () => { dlg.close(); dlg.remove(); };
  dlg.addEventListener('cancel', () => dlg.remove());
}


// ---------- Watchdog ----------
// GAZE Watchdog: its own small program (optional) that opens GAZE again when
// it crashes or stops answering, and starts with Windows. Installed, set up
// and updated here; it talks to GAZE through files (see watchdog_ctl.rs).
const WD_STATE = {watching: ['ok', 'Watching GAZE'], starting: ['warn', 'Starting GAZE…'], waiting: ['warn', 'Starting GAZE in a moment'], stopped: ['off', 'GAZE was closed on purpose (left closed)'], cooldown: ['bad', 'Waiting (too many restarts)'], paused: ['off', 'Watching is switched off'], updating: ['warn', 'Updating the watchdog…']};
function wdAgo(ms) { return ms ? fmtAgo(new Date(ms)) : '–'; }
function paintWd(w) {
  const top = $('wd-top'); if (!top) return;
  const st = w.status || {}, run = w.running;
  const [cls, label] = !w.installed ? ['off', 'Not installed'] : !run ? ['bad', 'The watchdog is not running'] : (WD_STATE[st.state] || ['ok', st.state]);
  const startup = {login: 'when someone signs in', service: 'as a Windows service (starts with the computer)', boot: 'when the computer starts', none: 'not set (it only runs until the computer restarts)'}[st.startup || 'none'];
  const upd = st.update_available ? `<div class="wd-upd">⬆ Watchdog ${esc(st.latest)} is available (this is ${esc(st.version)}) <button type="button" class="small primary" id="wd-update">Update the watchdog</button></div>` : '';
  top.innerHTML = `<div class="card wd-card"><div class="wd-head"><span class="wd-pill ${cls}"><i></i>${esc(label)}</span>
    <div class="muted" style="flex:1">${w.installed && run ? esc(st.message || '') : ''}</div>
    ${w.installed ? `<span class="muted small">Watchdog ${esc(st.version || '?')}</span>` : ''}</div>
    ${w.installed && run ? `<div class="wd-grid">
      <div><span>GAZE</span><b>${st.gaze_running ? '● running' : '○ not running'}</b><small>${st.gaze_pid ? 'process ' + st.gaze_pid : ''} · opened as a ${esc(st.launch || '')}</small></div>
      <div><span>Last check</span><b class="${st.last_check_ok === false ? 'errc' : ''}">${st.last_check_ok == null ? '–' : st.last_check_ok ? '✓ answered' + (st.last_check_ms != null ? ' in ' + st.last_check_ms + ' ms' : '') : '✗ no answer'}</b><small>${wdAgo(st.last_check_at)}${st.consecutive_failures ? ' · ' + st.consecutive_failures + ' in a row failed' : ''}</small></div>
      <div><span>Restarts</span><b>${st.restarts_total || 0}</b><small>${st.restarts_recent || 0} recently${st.last_restart_at ? ' · last ' + wdAgo(st.last_restart_at) : ''}</small></div>
      <div><span>Starts with Windows</span><b>${esc(startup.split(' (')[0])}</b><small>${startup.includes('(') ? esc(startup.slice(startup.indexOf('(') + 1, -1)) : ''}</small></div></div>
      ${st.last_restart_reason ? `<div class="muted small" style="margin-top:8px">Last restart: ${esc(st.last_restart_reason)}</div>` : ''}${upd}
      ${st.update_error ? `<div class="muted small">Update check: ${esc(st.update_error)}</div>` : ''}` : ''}
    <div class="row wd-acts">
      ${!w.installed ? '' : !run ? '<button type="button" class="primary" id="wd-start">▶ Start the watchdog</button>' : `<button type="button" id="wd-restart" title="Close GAZE and open it again, to see the watchdog do it">↻ Restart GAZE now</button><button type="button" id="wd-toggle">${w.settings.enabled ? '⏸ Switch watching off' : '▶ Switch watching on'}</button><button type="button" id="wd-check">Check for a new version</button>`}
      <span style="flex:1"></span>${w.installed ? '<button type="button" class="danger" id="wd-remove">Remove the watchdog</button>' : ''}</div></div>`;
  const on = (id, f) => { const b = $(id); if (b) b.onclick = f; };
  const cmd = async (c, msg) => { try { await api('api/watchdog/command', {method: 'POST', json: {cmd: c}}); toast(msg); setTimeout(refreshWd, 2500); } catch (e) { toast(e.message, true); } };
  on('wd-start', async () => { try { await api('api/watchdog/start', {method: 'POST'}); toast('Starting the watchdog…'); setTimeout(refreshWd, 2500); } catch (e) { toast(e.message, true); } });
  on('wd-restart', () => { if (confirm('Close GAZE and open it again now? Recording pauses for a moment.')) cmd('restart-gaze', 'Restarting GAZE…'); });
  on('wd-check', () => cmd('check-update', 'Checking…'));
  on('wd-update', () => cmd('update', 'Updating the watchdog…'));
  on('wd-toggle', async () => { try { await api('api/watchdog/settings', {method: 'PUT', json: {enabled: !w.settings.enabled}}); toast(w.settings.enabled ? 'Watching is off' : 'Watching is on'); setTimeout(refreshWd, 1500); } catch (e) { toast(e.message, true); } });
  on('wd-remove', async () => {
    if (!confirm('Remove the watchdog? It stops, and no longer starts with Windows. GAZE is not touched. Its settings are kept.')) return;
    try { await api('api/watchdog/uninstall', {method: 'POST'}); toast('The watchdog was removed'); drawSettings(); } catch (e) { toast(e.message, true); }
  });
  const lg = $('wd-log'); if (lg) { const atEnd = lg.scrollTop + lg.clientHeight >= lg.scrollHeight - 8; lg.textContent = (w.log || []).join('\n') || 'Nothing yet.'; if (atEnd) lg.scrollTop = lg.scrollHeight; }
}
async function refreshWd() {
  if (section !== 'watchdog' || !$('wd-top')) return;
  try { const w = await api('api/watchdog'); renderWatchdog.last = w; paintWd(w); } catch (_) {}
}
setInterval(() => { if (page === 'settings' && section === 'watchdog' && !document.hidden) refreshWd(); }, 4000);
async function renderWatchdog(body) {
  let w; try { w = await api('api/watchdog'); } catch (e) { body.innerHTML = `<div class="card"><div class="err">${esc(e.message)}</div></div>`; return; }
  renderWatchdog.last = w;
  const c = w.settings, num = (k, min, max, unit, id) => `<div class="row"><input type="number" id="wd-${id}" min="${min}" max="${max}" value="${c[k]}" style="width:90px"><span class="muted">${unit}</span></div>`;
  const installCard = `<div class="card wd-install"><h2>GAZE Watchdog <span class="muted small">(optional)</span></h2>
    <p style="margin-top:0">A small separate program that <b>watches GAZE</b> and <b>opens it again</b> if it crashes or stops answering. It starts with Windows, so after the computer restarts it opens GAZE too. It's made for GAZE only.</p>
    ${w.supported ? `<div class="radio-cards"><label><input type="radio" name="wd-mode" value="login" checked><b>When I sign in (recommended)</b><small>Starts when you sign in to Windows, with its own icon next to the clock. No administrator rights needed. Works with GAZE as a normal program.</small></label>
      <label><input type="radio" name="wd-mode" value="service"><b>As its own Windows service</b><small>Starts with the computer, before anyone signs in, and Windows restarts the watchdog itself if it ever stops. Windows asks for administrator permission once. Its icon shows next to the clock when you sign in. Best with GAZE running as a Windows service too.</small></label></div>
      <div class="actions"><button class="primary" id="wd-install">⇩ Download and install the watchdog</button><span id="wd-msg" class="small"></span></div>
      <div class="hint">Downloads GAZE-Watchdog.exe from GAZE's releases (checked against its checksum) into GAZE's data folder.</div>` : '<div class="err">The watchdog is for Windows.</div>'}</div>`;
  body.innerHTML = `<div id="wd-top"></div>${w.installed ? '' : installCard}
  ${w.installed ? `<form class="card" id="f-wd"><h2>Watchdog settings</h2>
    <h3>How GAZE is checked</h3><div class="form">
      <label for="wd-interval">Checks every${tip('How often the watchdog asks GAZE for its web page, and looks whether it is running.')}</label>${num('check_interval_s', 2, 3600, 'seconds', 'interval')}
      <label for="wd-timeout">Waits for an answer${tip('A page that takes longer than this counts as no answer.')}</label>${num('timeout_s', 1, 120, 'seconds', 'timeout')}
      <label for="wd-fails">Restart after${tip('GAZE is running but doesn’t answer: after this many checks in a row it counts as stalled and is closed and opened again. A higher number avoids restarting for a short slow moment.')}</label>${num('failures_before_restart', 1, 100, 'checks in a row without an answer', 'fails')}
      <label for="wd-grace">Time to start${tip('After GAZE is started it may stay silent this long (it loads cameras and the AI model) before silence counts.')}</label>${num('startup_grace_s', 10, 3600, 'seconds after starting before checking counts', 'grace')}
      <label for="wd-url">Address checked</label><div><input type="text" id="wd-url" value="${esc(c.check_url)}" style="width:100%"><label class="check" style="margin-top:4px"><input type="checkbox" id="wd-autourl" ${c.auto_url ? 'checked' : ''}> Keep this in step with GAZE's own web address</label></div></div>
    <h3>Restarting</h3><div class="form">
      <label for="wd-delay">Wait before opening GAZE${tip('When GAZE has gone, the watchdog waits this long before opening it (GAZE restarting itself after an update needs a moment).')}</label>${num('restart_delay_s', 0, 600, 'seconds', 'delay')}
      <span></span><div><label class="check"><input type="checkbox" id="wd-clean" ${c.leave_closed_on_quit ? 'checked' : ''}> Leave GAZE closed when I quit it myself</label><div class="hint">Off (the default): whenever GAZE isn't running — crashed, hung, ended in Task Manager or closed with Quit — the watchdog opens it again. On: after Quit from GAZE's own menu it stays closed until you open it (or the computer restarts).</div></div>
      <label for="wd-max">Too many restarts${tip('If GAZE keeps failing, restarting it again and again helps nobody. After this many restarts in the time below, the watchdog waits before trying again.')}</label><div class="row"><input type="number" id="wd-max" min="1" max="100" value="${c.max_restarts}" style="width:70px"><span class="muted">restarts within</span><input type="number" id="wd-within" min="1" max="1440" value="${c.within_minutes}" style="width:80px"><span class="muted">minutes: wait</span><input type="number" id="wd-cool" min="1" max="1440" value="${c.cooldown_minutes}" style="width:80px"><span class="muted">minutes</span></div>
      <label for="wd-kill">Time to close${tip('A stalled GAZE is asked to close; after this long it is ended by force.')}</label>${num('kill_timeout_s', 1, 300, 'seconds before GAZE is ended by force', 'kill')}</div>
    <h3>How GAZE is opened</h3><div class="form">
      <label for="wd-launch">Open GAZE as</label><div><select id="wd-launch"><option value="auto" ${c.launch === 'auto' ? 'selected' : ''}>Automatic (the Windows service if GAZE is one, else the program)</option><option value="program" ${c.launch === 'program' ? 'selected' : ''}>The program</option><option value="service" ${c.launch === 'service' ? 'selected' : ''}>The Windows service</option></select>
        <div class="row" style="margin-top:6px"><span class="muted">Service name</span><input type="text" id="wd-svc" value="${esc(c.service_name)}" style="width:140px"></div></div>
      <label for="wd-exe">GAZE's program</label><input type="text" id="wd-exe" value="${esc(c.gaze_exe)}">
      <label for="wd-args">Started with${tip('One argument on each line: GAZE’s settings file and its folder.')}</label><div><textarea id="wd-args" rows="3" style="width:100%">${esc((c.gaze_args || []).join('\n'))}</textarea><button type="button" class="small" id="wd-reset">Use what this GAZE uses</button></div></div>
    <h3>Watchdog updates</h3><div class="form"><span></span><div><label class="check"><input type="checkbox" id="wd-auto" ${c.auto_update ? 'checked' : ''}> Install new watchdog versions by itself</label><div class="hint">The watchdog has its own updates, separate from GAZE's. Off: it only tells you here when one is out.</div></div>
      <label for="wd-uhours">Looks for updates</label>${num('update_check_hours', 1, 720, 'hours apart', 'uhours')}</div>
    <div class="actions"><button class="primary">Save</button><span id="wd-saved" class="small"></span></div></form>
    <div class="card"><h2>Watchdog log</h2><pre id="wd-log" class="wd-log"></pre></div>` : ''}`;
  paintWd(w);
  const ins = $('wd-install');
  if (ins) ins.onclick = async () => {
    ins.disabled = true; $('wd-msg').innerHTML = '<span class="muted">Downloading and installing…</span>';
    try { const r = await api('api/watchdog/install', {method: 'POST', json: {mode: document.querySelector('input[name=wd-mode]:checked').value}}); toast(r.message || 'Installed'); setTimeout(() => drawSettings(), 2500); }
    catch (e) { ins.disabled = false; $('wd-msg').innerHTML = `<span class="err">✗ ${esc(e.message)}</span>`; }
  };
  const f = $('f-wd');
  if (f) {
    $('wd-reset').onclick = () => { const d = w.defaults; $('wd-exe').value = d.gaze_exe; $('wd-args').value = (d.gaze_args || []).join('\n'); };
    f.onsubmit = async (e) => {
      e.preventDefault();
      const n = (id) => Math.max(0, Math.round(+val(id)) || 0);
      const j = {check_interval_s: n('wd-interval'), timeout_s: n('wd-timeout'), failures_before_restart: n('wd-fails'), startup_grace_s: n('wd-grace'), check_url: val('wd-url').trim(), auto_url: chk('wd-autourl'),
        restart_delay_s: n('wd-delay'), leave_closed_on_quit: chk('wd-clean'), max_restarts: n('wd-max'), within_minutes: n('wd-within'), cooldown_minutes: n('wd-cool'), kill_timeout_s: n('wd-kill'),
        launch: val('wd-launch'), service_name: val('wd-svc').trim() || 'GAZE', gaze_exe: val('wd-exe').trim(), gaze_args: val('wd-args').split('\n').map(x => x.trim()).filter(Boolean), auto_update: chk('wd-auto'), update_check_hours: n('wd-uhours')};
      try { await api('api/watchdog/settings', {method: 'PUT', json: j}); $('wd-saved').innerHTML = '<span class="ok">✓ Saved — the watchdog picks it up within a few seconds</span>'; setTimeout(refreshWd, 1500); }
      catch (err) { $('wd-saved').innerHTML = `<span class="err">✗ ${esc(err.message)}</span>`; }
    };
  }
}

// ---------- display ----------
const CLOCK_FORMATS = ['DD/MM/YYYY HH:mm:ss', 'DD/MM/YYYY h:mm:ss a', 'MM/DD/YYYY h:mm:ss A', 'YYYY-MM-DD HH:mm:ss', 'ddd D MMM YYYY HH:mm:ss', 'dddd D MMMM YYYY h:mm a', 'HH:mm:ss'];
function renderDisplay(body) {
  const l = settings.live, d = settings.display;
  const custom = !CLOCK_FORMATS.includes(d.clock_format);
  body.innerHTML = `<form class="card" id="f-display"><h2>Live view</h2><div class="form">
    <label for="l-fps">Smoothness in the grid${tip('Pictures per second (fps) for each camera in the Live grid. Higher is smoother but uses more of the computer and network. 5 is plenty for watching several cameras at once.')}</label><div class="row"><input type="number" id="l-fps" min="1" max="30" value="${l.fps}" style="width:110px"><span class="muted">pictures per second</span></div>
    <label for="l-width">Picture size in the grid${tip('How wide (in pixels) each camera’s picture in the Live grid is made. Bigger is sharper on a large screen, but uses more of the computer and network. 640 suits most screens.')}</label><div><select id="l-width">${[[480, '480 (low)'], [640, '640'], [960, '960'], [1280, '1280 (HD)'], [1920, '1920'], [0, 'Native']].map(([v, t]) => `<option value="${v}" ${v === l.width ? 'selected' : ''}>${t}</option>`).join('')}</select></div>
    <label for="l-hd">Smoothness when opened${tip('Pictures per second when you open a camera or watch it full screen (full quality). Example: 15 looks smooth; 25–30 is as smooth as the camera.')}</label><div class="row"><input type="number" id="l-hd" min="1" max="30" value="${l.hd_fps}" style="width:110px"><span class="muted">pictures per second</span></div>
    <label for="l-q">Picture quality${tip('How much the live pictures are compressed to send to your browser. Higher looks cleaner but uses more network — choose Low for watching over mobile data. Recordings are not affected.')}</label><div><select id="l-q">${[[3, 'Very high'], [6, 'High'], [10, 'Medium'], [16, 'Low (saves bandwidth)']].map(([v, t]) => `<option value="${v}" ${v === l.quality ? 'selected' : ''}>${t}</option>`).join('')}</select></div>
    <label for="l-ds">Data saver (this browser)${tip('For phones on mobile data: smaller live pictures, fewer per second, and lighter video when playing recordings. Set separately on each phone or computer.')}</label><div><select id="l-ds">
        <option value="auto" ${dsMode === 'auto' ? 'selected' : ''}>Automatic — on for phones (mobile data), off on computers</option>
        <option value="on" ${dsMode === 'on' ? 'selected' : ''}>Always on</option><option value="off" ${dsMode === 'off' ? 'selected' : ''}>Off</option></select>
      <div class="hint">Smaller live pictures, fewer frames per second and light video for recordings. Saved in this browser only; now ${dataSaver ? '<b>on</b>' : 'off'} here.</div></div>
    <label for="l-video">Live pictures (this browser)${tip('Smooth video plays the camera\u2019s own video at its full frame rate, with half a second of buffer to smooth out Wi-Fi hiccups \u2014 and uses much less of this computer. Pictures is the older way: a series of still images, a few per second. Data saver always uses pictures.')}</label><div><select id="l-video">
        <option value="1" ${store.get('live-video', true) !== false ? 'selected' : ''}>Smooth video (recommended)</option><option value="0" ${store.get('live-video', true) === false ? 'selected' : ''}>Pictures</option></select></div>
    </div><div class="disp-split"><div class="disp-left"><h3>Overlays on live video</h3><div class="form">
    <span></span><div class="hint" style="margin-top:-4px">For every camera without its own on-screen display (camera settings → On-screen display). Drag items on the preview to place them.</div>
    ${osdItemsHtml('go', d.osd, false)}
    <label for="g-fmt">Date &amp; time format</label><div><select id="g-fmt">${CLOCK_FORMATS.map(f => `<option ${f === d.clock_format ? 'selected' : ''}>${f}</option>`).join('')}<option value="custom" ${custom ? 'selected' : ''}>Custom…</option></select>
      <input type="text" id="g-custom" value="${esc(d.clock_format)}" style="margin-top:6px" ${custom ? '' : 'hidden'}>
      <div class="hint">Preview: <b id="g-prev"></b><br>Codes: YYYY YY · MMMM MMM MM M · DD D · dddd ddd · HH H (24 h) hh h (12 h) · mm ss · A a (AM/PM)</div></div>
  </div></div><div class="disp-right"><div class="surface" id="go-prev" style="aspect-ratio:16/9;width:100%">${status.cameras[0] ? `<img alt="" style="object-fit:fill" src="live/${enc(status.cameras[0].id)}/frame.jpg">` : ''}</div></div></div><div class="actions"><button class="primary">Save</button></div></form>`;
  $('l-video').onchange = () => { store.set('live-video', val('l-video') === '1'); Live.noMse.clear(); toast('Saved for this browser — reloading the live view'); setTimeout(() => location.reload(), 600); };
  const fmt = () => val('g-fmt') === 'custom' ? val('g-custom') : val('g-fmt');
  const prev = () => $('g-prev').textContent = fmtDate(new Date(), fmt());
  $('g-fmt').onchange = () => { $('g-custom').hidden = val('g-fmt') !== 'custom'; prev(); };
  $('g-custom').oninput = prev; prev();
  // Live preview of the layout; drag items on it.
  const gp = $('go-prev');
  const redrawG = () => {
    gp.querySelectorAll('.ov').forEach(o => o.remove());
    const c0 = status.cameras[0] || {id: '', name: 'Camera', enabled: true};
    const fake = {...c0, sound: false, osd: {...readOsdItems('go'), custom: true, clock_format: fmt()}};
    gp.insertAdjacentHTML('beforeend', overlayHtml(fake, 'sub', true));
    gp.querySelectorAll('.ov-alert').forEach(a => a.innerHTML = `<span class="alertbadge">${labelIcon('person')} person</span>`);
    gp.querySelectorAll('.ov-fps').forEach(a => a.textContent = '15.0 fps');
    gp.querySelectorAll('.ov-res').forEach(a => a.textContent = '640×360 H264');
    gp.querySelectorAll('[data-osd]').forEach(el => el.classList.add('osd-drag'));
  };
  $('f-display').addEventListener('input', redrawG);
  wireOsdDrag(gp, 'go', () => true, redrawG);
  redrawG();
  $('l-ds').onchange = () => { setDataSaver(val('l-ds')); toast('Data saver: ' + $('l-ds').selectedOptions[0].textContent.split(' —')[0]); };
  $('f-display').onsubmit = (e) => {
    e.preventDefault();
    saveSettings({
      live: {fps: num('l-fps'), width: num('l-width'), quality: num('l-q'), hd_fps: num('l-hd')},
      display: {clock_format: fmt() || 'DD/MM/YYYY HH:mm:ss',
        osd: {...readOsdItems('go'), custom: false, clock_format: ''}},
    }, 'Saved').then(() => renderDash());
  };
}

// ---------- AI ----------
const PROVIDERS = [
  ['none', 'Off', 'No object recognition (motion detection still works).'],
  ['builtin', 'Built-in (this computer)', 'Free and private. Runs a YOLOX model on this computer\'s graphics card or processor. The model (4 MB for the fastest, up to 220 MB for the most accurate) downloads automatically the first time.'],
];
function renderAi(body) {
  const a = settings.ai, st = status && status.ai;
  body.innerHTML = `<div class="card ai-explain"><h2>How GAZE's AI works</h2>
    <ol>
      <li><b>Motion detection</b> (always local, very light) notices that something changed in the picture.</li>
      <li><b>Object recognition</b> then checks that picture for people, vehicles and animals. With the <b>built-in</b> choice this is a <b>YOLOX</b> model (by Megvii, open source,
        trained on the COCO set of 80 everyday objects) running on this computer's graphics card or processor — nothing leaves your home. Five sizes from <i>Nano</i> (fast, for small PCs) to <i>Large</i> (most accurate, for powerful PCs).</li>
      <li><b>Double-check</b> (optional): a bigger YOLOX model looks again at pictures that would raise an alert, to cut false alarms.</li>
      <li><b>Night boost</b>: dark and infrared pictures are brightened before recognition.</li>
    </ol>
    <form class="card" id="f-ai"><h2>Object recognition (AI)</h2>
    <p class="muted" style="margin-top:0">When a camera sees motion, a picture is checked for people, vehicles and animals. Turn it on per camera under <i>Motion &amp; AI</i>.</p>
    <div class="radio-cards">${PROVIDERS.map(([k, t, dsc]) => `<label><input type="radio" name="ai-p" value="${k}" ${a.provider === k ? 'checked' : ''}><b>${t}</b><small>${dsc}</small></label>`).join('')}</div>
    <div class="form" style="margin-top:14px">
      <label for="ai-device">Run AI on${tip('The graphics card (GPU) is much faster and leaves the processor free for video. On Windows it works with any recent NVIDIA, AMD or Intel graphics (DirectX 12); on Linux with NVIDIA (CUDA) or Intel (OpenVINO). The add-on downloads by itself the first time; until then, or if the graphics card can’t be used, the processor takes over.')}</label><div><select id="ai-device">
        <option value="gpu" ${a.device !== 'cpu' ? 'selected' : ''}>Graphics card (GPU) — recommended</option>
        <option value="cpu" ${a.device === 'cpu' ? 'selected' : ''}>Processor (CPU)</option></select>
        <div class="hint">For object recognition and faces &amp; plates.</div>
        <div class="hint" id="ai-device-st"></div></div>
      <label for="ai-accel" class="ai-accel-row">Graphics API${tip('Automatic is right for most: DirectML on Windows; on Linux CUDA if an NVIDIA card with CUDA 12 and cuDNN 9 is installed, otherwise OpenVINO (Intel graphics, or just the processor, which it runs faster than GAZE’s built-in one). The add-on downloads by itself the first time (OpenVINO about 85 MB, CUDA about 250 MB). Changing this takes a restart of GAZE.')}</label><div class="ai-accel-row"><select id="ai-accel">${[['auto', 'Automatic (recommended)'], ['directml', 'DirectML (Windows)'], ['cuda', 'NVIDIA CUDA (Linux)'], ['openvino', 'Intel OpenVINO (Linux)']].filter(([k]) => k === 'auto' || ((status && status.ai_accelerators) || []).includes(k) || a.accelerator === k).map(([k, t]) => `<option value="${k}" ${(a.accelerator || 'auto') === k ? 'selected' : ''}>${t}</option>`).join('')}</select>
        <span class="ai-ov-row"> <select id="ai-ovdev" title="OpenVINO device">${[['AUTO:GPU,CPU', 'Intel graphics if present, else processor'], ['GPU', 'Intel graphics only'], ['CPU', 'Processor only'], ['NPU', 'Intel NPU']].map(([k, t]) => `<option value="${k}" ${(a.openvino_device || 'AUTO:GPU,CPU') === k ? 'selected' : ''}>${t}</option>`).join('')}</select></span>
        <div class="hint">Changing the graphics API takes a restart of GAZE. CUDA needs the CUDA 12 and cuDNN 9 libraries installed.</div></div>
      <label class="p-builtin" for="ai-model">AI model${tip('Bigger models recognise more, from further away, but take longer for each picture. Small or Medium suits most computers; Nano for an older PC with many cameras.')}</label><div class="p-builtin"><select id="ai-model">
        <option value="yolox_nano" ${a.builtin_model === 'yolox_nano' ? 'selected' : ''}>Nano — fastest (≈30 ms), good for small PCs</option>
        <option value="yolox_tiny" ${a.builtin_model === 'yolox_tiny' ? 'selected' : ''}>Tiny — balanced (≈90 ms), recommended</option>
        <option value="yolox_s" ${a.builtin_model === 'yolox_s' ? 'selected' : ''}>Small — more accurate (≈350 ms)</option>
        <option value="yolox_m" ${a.builtin_model === 'yolox_m' ? 'selected' : ''}>Medium — for bigger PCs (≈0.9 s, 100 MB)</option>
        <option value="yolox_l" ${a.builtin_model === 'yolox_l' ? 'selected' : ''}>Large — most accurate, powerful PCs only (≈2 s, 220 MB)</option>
        <option value="custom" ${a.builtin_model === 'custom' ? 'selected' : ''}>Your own model (.onnx file)…</option></select>
        <div class="hint">Times are per picture on a 4-core PC; the AI only runs while there is motion.</div>
        <div id="ai-custom" class="ai-custom" ${a.builtin_model === 'custom' ? '' : 'hidden'}>
          <label for="ai-cpath">Model file${tip('An object detection model in ONNX format: YOLOv8 or YOLO11 exported by Ultralytics (yolo export format=onnx), or YOLOX. Train one on your own pictures to recognise what matters to you \u2014 a fox, your own dog, a delivery van, the gate open or closed.')}</label><input type="text" id="ai-cpath" value="${esc(a.custom_model || '')}" placeholder="e.g. C:\\GAZE\\models\\my-yard.onnx">
          <label for="ai-csize">Picture size${tip('The size the model was trained and exported at (imgsz). Usually 640.')}</label><select id="ai-csize">${[320, 416, 480, 512, 608, 640, 736, 800, 960, 1024, 1280].map(n => `<option ${n === (a.custom_size || 640) ? 'selected' : ''}>${n}</option>`).join('')}</select>
          <label for="ai-clabels">Class names${tip('What the model recognises, one per line, in the model\u2019s own order (the names list from your training data.yaml). Leave empty for a model trained on the usual 80 COCO classes (person, car, dog\u2026). Your classes then appear in each camera\u2019s \u201cMore things to watch for\u201d.')}</label><textarea id="ai-clabels" rows="4" placeholder="fox&#10;hedgehog&#10;delivery van">${esc((a.custom_labels || []).join('\n'))}</textarea>
        </div></div>
      <label class="p-builtin" for="ai-verify">Double-check alerts${tip('When the AI thinks it sees something that would raise an alert, a bigger model looks at the same picture and has the final say: fewer false alerts and fewer mix-ups (a cat called a person). It only runs on those few pictures, so it suits normal PCs too.')}</label><div class="p-builtin"><select id="ai-verify">
        <option value="">Off</option>
        ${[['yolox_s', 'Small model (≈350 ms)'], ['yolox_m', 'Medium model (≈0.9 s) — recommended'], ['yolox_l', 'Large model (≈2 s)']].map(([k, t]) => `<option value="${k}" ${a.verify_model === k ? 'selected' : ''}>${t}</option>`).join('')}</select>
        <div class="hint">A bigger model confirms each find before it alerts: fewer false alerts.</div></div>
      <span class="p-builtin"></span><div class="p-builtin"><label class="check"><input type="checkbox" id="ai-search" ${a.search ? 'checked' : ''}> Search alerts by description${tip('Type what you’re looking for on the Alerts page — “a red car”, “someone carrying a box”, “a dog at night”, “a man in a white shirt” — and GAZE finds the alerts whose picture looks like it, without anyone having labelled them. Uses CLIP (by OpenAI, open source), which downloads once (420 MB) and then looks at each alert picture on this computer (about a second each; older alerts are done in the background when the computer is quiet).')}</label>
        <div class="hint" id="ai-search-st">Find alerts by what's in them: “a red car”, “someone with a ladder”.</div></div>
      <span class="p-builtin"></span><div class="p-builtin"><label class="check"><input type="checkbox" id="ai-night" ${a.night_boost !== false ? 'checked' : ''}> Night boost${tip('Dark and infrared (black & white) pictures are brightened and their contrast stretched before the AI looks at them, so people and animals are recognised better at night. Recordings aren’t changed.')}</label>
        <div class="hint">Better recognition in dark and infrared pictures.</div></div>
    </div>
    <div class="hint" id="ai-status" style="margin-top:10px"></div>
    <div class="actions"><button class="primary">Save</button>
      <select id="ai-cam">${(status ? status.cameras : []).map(c => `<option value="${esc(c.id)}">${esc(c.name)}</option>`).join('')}</select>
      <button type="button" id="ai-test">Test on this camera</button></div>
    <div id="ai-result" style="margin-top:12px"></div></form>`;
  const sync = () => {
    const p = document.querySelector('input[name=ai-p]:checked').value;
    document.querySelectorAll('.p-builtin').forEach(e => e.hidden = p !== 'builtin');
    $('ai-test').disabled = p === 'none' || !$('ai-cam').value;
  };
  document.querySelectorAll('input[name=ai-p]').forEach(r => r.onchange = sync); sync();
  $('ai-model').onchange = () => { $('ai-custom').hidden = val('ai-model') !== 'custom'; };
  const accelRows = () => { const none = !((status && status.ai_accelerators) || []).length; document.querySelectorAll('.ai-accel-row').forEach(e => e.hidden = none || val('ai-device') === 'cpu'); document.querySelectorAll('.ai-ov-row').forEach(e => e.hidden = val('ai-accel') === 'cuda' || val('ai-accel') === 'directml' || (val('ai-accel') === 'auto' && !(((status && status.ai_accelerators) || []).includes('openvino')))); };
  $('ai-device').addEventListener('change', accelRows); $('ai-accel').addEventListener('change', accelRows); accelRows();
  api('api/search/status').then(s => { const el = $('ai-search-st'); if (el && a.search) el.textContent = s.downloading ? 'Downloading the search model (420 MB)…' : s.error ? 'Problem: ' + s.error : s.waiting ? `Looking at alert pictures: ${s.waiting} to go.` : s.ready ? 'Ready — search on the Alerts page.' : 'Starting…'; }).catch(() => {});
  const form = () => ({...settings.ai, search: chk('ai-search'), provider: document.querySelector('input[name=ai-p]:checked').value, builtin_model: val('ai-model'),
    custom_model: val('ai-cpath').trim(), custom_size: +val('ai-csize') || 640, custom_labels: val('ai-clabels').split('\n').map(x => x.trim()).filter(Boolean),
    verify_model: val('ai-verify'), night_boost: chk('ai-night'), device: val('ai-device'), accelerator: val('ai-accel'), openvino_device: val('ai-ovdev')});
  const showStatus = () => {
    if ($('ai-device-st') && status) $('ai-device-st').innerHTML = `Running on: <b>${esc(status.ai_device || '')}</b>`;
    const s = status && status.ai; if (!s) return;
    $('ai-status').innerHTML = s.provider === 'none' ? '' : `Current: <b>${esc(s.provider)}</b> — ${s.downloading ? `downloading model ${Math.round(s.download_percent || 0)}%` : s.ready ? '<span class="ok">ready</span>' : 'loading'}` +
      ` · ${s.requests} checks${s.failures ? `, ${s.failures} failed` : ''}${s.last_ms != null ? ` · last took ${s.last_ms} ms` : ''}${s.error ? `<br><span class="err">${esc(s.error)}</span>` : ''}`;
  };
  showStatus();
  $('f-ai').onsubmit = async (e) => { e.preventDefault(); await saveSettings({ai: form()}, 'AI settings saved'); showStatus(); };
  $('ai-test').onclick = async () => {
    const btn = $('ai-test'), out = $('ai-result');
    btn.disabled = true; btn.textContent = 'Checking…'; out.innerHTML = '<span class="muted">Sending the camera\'s current picture to the AI… (the built-in model may need to download first)</span>';
    try {
      const r = await api('api/ai/test', {method: 'POST', json: {camera: val('ai-cam'), ai: form()}});
      const watched = new Set(r.watched || []);
      const boxes = (ds, hd) => (ds || []).map(d => `<div class="box ${hd ? (d.ok ? 'hd-ok' : 'hd-no') : watched.has(d.label) ? '' : 'unwatched'}" style="left:${d.x * 100}%;top:${d.y * 100}%;width:${d.w * 100}%;height:${d.h * 100}%"><span>${esc(d.label)}${hd ? '' : ' ' + Math.round(d.score * 100) + '%'}</span></div>`).join('');
      const modelName = (k) => ({yolox_nano: 'Nano', yolox_tiny: 'Tiny', yolox_s: 'Small', yolox_m: 'Medium', yolox_l: 'Large', custom: 'your own'})[k] || k;
      // Each step GAZE takes before an alert, on the same moment: the quick
      // model on the sub-stream picture, the bigger model double-checking
      // it, then what was found looked at again in a full-quality picture.
      const stages = r.stages || [], img0 = stages.length && stages[0].image;
      const card = (st, i) => {
        const title = st.kind === 'fast' ? `1. Quick check — ${esc(modelName(st.model))} model`
          : st.kind === 'verify' ? `${i + 1}. Double-check — ${esc(modelName(st.model))} model`
          : `${i + 1}. HD check — full-quality picture`;
        const note = st.kind === 'fast' ? (stages.length > 1 ? 'Runs on every look while there is motion.' : 'Its answer is used for alerts.')
          : st.kind === 'verify' ? 'Looks again when the quick check finds something; its answer is used.'
          : st.setting === 'off' ? 'Off for this camera (camera → AI → Check in HD) — shown here so you can see what it would do.' : st.setting === 'drop' ? 'Finds not seen in HD are left out of the alert.' : 'Finds not seen in HD are marked as not confirmed.';
        const im = st.kind === 'hd' ? st.image : img0;
        const n = (st.detections || []).length;
        return `<figure class="ai-stage"><figcaption><b>${title}</b> <span class="muted small">${st.ms != null ? st.ms + ' ms' : ''}</span>
          <div class="small ${st.error ? 'err' : ''}">${st.error ? esc(st.error) : st.kind === 'hd' ? (n ? (st.detections.map(d => esc(d.label)).join(' · ')) : 'Nothing to check') : n ? n + ' found' : 'Nothing recognized'}</div><div class="muted small">${note}</div></figcaption>
          ${im ? `<div class="ai-test"><img src="${im}" alt="">${boxes(st.detections, st.kind === 'hd')}</div>` : ''}</figure>`;
      };
      out.innerHTML = (r.ok ? `<div class="ok" style="margin-bottom:6px">✓ ${r.detections.length ? r.detections.length + ' object(s) found' : 'Working — nothing recognized in this picture'} (${r.ms} ms in all)</div>`
        : `<div class="err" style="margin-bottom:6px">✗ ${esc(r.error)}</div>`)
        + (stages.length ? `<div class="ai-stages">${stages.map(card).join('')}</div>${stages.some(st => st.kind !== 'hd' && (st.detections || []).some(d => !watched.has(d.label))) ? '<div class="hint">Faint boxes: things this camera isn’t watching for (only watched things are checked in HD).</div>' : ''}`
          : r.image ? `<div class="ai-test"><img src="${r.image}" alt=""></div>` : '');
    } catch (e) { out.innerHTML = `<div class="err">${esc(e.message)}</div>`; }
    finally { btn.disabled = false; btn.textContent = 'Test on this camera'; }
  };
}

// ---------- GPU ----------
const DEC_LABELS = {none: 'Off (CPU)', auto: 'Automatic (use any GPU found)', cuda: 'NVIDIA (CUDA/NVDEC)', qsv: 'Intel Quick Sync (QSV)',
  vaapi: 'VAAPI – Intel/AMD on Linux', videotoolbox: 'Apple VideoToolbox (macOS)', d3d11va: 'Direct3D 11 (Windows, any GPU)', dxva2: 'DXVA2 (older Windows)'};
const ENC_LABELS = {auto: 'Automatic', libx264: 'CPU (libx264)', h264_nvenc: 'NVIDIA NVENC', h264_qsv: 'Intel Quick Sync',
  h264_vaapi: 'VAAPI (Linux Intel/AMD)', h264_videotoolbox: 'Apple VideoToolbox', h264_amf: 'AMD AMF (Windows)', h264_mf: 'Windows Media Foundation'};
// Live card: which GPU, what it's used for, how busy it is.
let gpuTimer = null;
async function paintGpuNow() {
  const el = $('gpu-now');
  if (!el || page !== 'settings' || section !== 'hardware') { clearInterval(gpuTimer); gpuTimer = null; return; }
  const m = await api('api/monitor?range=300').catch(() => null);
  if (!m) return;
  const c = m.current, s = c.sample, h = settings.hardware;
  const using = h.hwaccel === 'none' ? 'not used — video is decoded on the CPU'
    : `decoding full-quality streams you watch with ${esc(DEC_LABELS[h.hwaccel] || h.hwaccel)}` + (h.encoder && h.encoder !== 'auto' ? `, encoding with ${esc(h.encoder)}` : '');
  const fallback = (status ? status.cameras : []).filter(x => (x.recorder || x.buffer || {}).gpu_fallback).map(x => x.name);
  el.innerHTML = s.gpu == null
    ? `<b>${esc(c.gpu_name || 'No GPU readings')}</b><div class="hint">GAZE can't read GPU usage on this computer (NVIDIA needs nvidia-smi; AMD on Linux and any GPU on Windows are read automatically).</div><div>GPU acceleration: ${using}.</div>`
    : `<div class="gpu-row"><div><b>${esc(c.gpu_name || 'GPU')}</b>${c.gpu_temp != null ? ` · ${c.gpu_temp.toFixed(0)} °C` : ''}<div class="muted small">read via ${esc(c.gpu_source || '')}</div></div>
       <div class="gpu-pct"><span>${s.gpu.toFixed(0)}%</span><div class="bar"><div style="width:${Math.min(100, s.gpu).toFixed(0)}%"></div></div><small>in use now${s.gpu_mem != null ? ` · memory ${s.gpu_mem.toFixed(0)}%` : ''}</small></div></div>
       <div style="margin-top:8px">GPU acceleration: ${using}.</div>
       ${fallback.length ? `<div class="warnc">Using the CPU instead (the GPU failed) for: ${esc(fallback.join(', '))}</div>` : ''}`;
}
async function renderHardware(body) {
  clearInterval(gpuTimer); gpuTimer = setInterval(paintGpuNow, 3000); setTimeout(paintGpuNow, 50);
  if (!sysinfo) sysinfo = await api('api/system').catch(() => null);
  const caps = sysinfo ? sysinfo.capabilities : {hwaccels: [], encoders: []}, h = settings.hardware;
  body.innerHTML = `<div class="card gpu-now"><h2>Your graphics card</h2><div id="gpu-now" class="muted">Reading…</div></div>
    <form class="card" id="f-hw"><h2>GPU acceleration</h2>
    <p class="muted" style="margin-top:0">The GPU decodes video for the live view and motion detection, and encodes when a camera converts or lowers the frame rate of recordings. Normal recording copies the camera's video and needs no GPU. If the GPU fails, the NVR switches to the CPU automatically.</p>
    <div class="form">
      <span></span><div><label class="check"><input type="checkbox" id="h-auto" ${h.auto !== false ? 'checked' : ''}> Choose automatically (recommended)${tip('At every start GAZE tries the graphics card’s video features and uses the first that works, so the processor stays free. Untick only if you want to choose below yourself.')}</label>
        <div class="hint">GAZE finds the fastest way this computer can handle video.</div></div>
      <label for="h-dec">Video decoding${tip('Turning the camera’s compressed video into pictures (for live view and motion detection). A graphics card (NVIDIA, Intel Quick Sync, AMD) does this far more efficiently than the processor. Use Test to check it works.')}</label><div><select id="h-dec">${Object.entries(DEC_LABELS).map(([k, v]) => { const ok = k === 'none' || k === 'auto' || caps.hwaccels.includes(k); return `<option value="${k}" ${ok ? '' : 'disabled'}>${v}${ok ? '' : ' – not in this ffmpeg'}</option>`; }).join('')}</select>
        <div class="hint">${caps.hwaccels.length ? 'Your ffmpeg supports: ' + esc(caps.hwaccels.join(', ')) + '. Use Test to check the hardware is really there.' : 'Your ffmpeg reports no GPU support.'}</div></div>
      <label for="h-enc">Video encoder${tip('Making video in the common H.264 format: used when recordings are converted, slowed to a lower frame rate, exported or played on a browser that can’t play the camera’s own format. “Automatic” picks the one that matches the decoder.')}</label><div><select id="h-enc">${Object.entries(ENC_LABELS).map(([k, v]) => { const ok = k === 'auto' || caps.encoders.includes(k); return `<option value="${k}" ${ok ? '' : 'disabled'}>${v}${ok ? '' : ' – not in this ffmpeg'}</option>`; }).join('')}</select>
        <div class="hint">“Automatic” picks the encoder that matches the decoder.</div></div>
      <span></span><div><label class="check"><input type="checkbox" id="h-bal" ${h.balance !== false ? 'checked' : ''}> Share the work between graphics card and processor${tip('When the graphics card is busy (85% or more, e.g. a game) and the processor has room, new live views, conversions and exports run on the processor instead, and motion detection moves to whichever has room — and back when the graphics card is free again.')}</label>
        <div class="hint">Keeps GAZE smooth while you game or edit video on this computer.</div></div>
      <label for="h-dev" class="vaapi">Graphics card device</label><div class="vaapi"><input type="text" id="h-dev" value="${esc(h.device)}" placeholder="/dev/dri/renderD128"><div class="hint">Linux only, for computers with more than one graphics card. Leave empty to use the default.</div></div>
    </div>
    <div class="actions"><button class="primary">Save</button><button type="button" id="h-test">Test selected options</button></div>
    <div id="h-result" style="margin-top:12px"></div></form>`;
  $('h-dec').value = h.hwaccel; $('h-enc').value = h.encoder;
  const sync = () => document.querySelectorAll('.vaapi').forEach(e => e.hidden = !(val('h-dec') === 'vaapi' || val('h-enc') === 'h264_vaapi'));
  $('h-dec').onchange = $('h-enc').onchange = sync; sync();
  const form = () => ({auto: chk('h-auto'), hwaccel: val('h-dec'), encoder: val('h-enc'), device: val('h-dev').trim(), gpu_substreams: !!h.gpu_substreams, balance: chk('h-bal')});
  // Choosing by hand switches "automatically" off.
  ['h-dec', 'h-enc'].forEach(id => $(id).addEventListener('change', () => { $('h-auto').checked = false; }));
  $('f-hw').onsubmit = (e) => {
    e.preventDefault();
    const h = form(), same = Object.keys(h).every(k => JSON.stringify(h[k]) === JSON.stringify(settings.hardware[k]));
    saveSettings({hardware: h}, same ? 'Saved' : 'Saved. Cameras are restarting with the new settings.');
  };
  $('h-test').onclick = async () => {
    const btn = $('h-test'), out = $('h-result');
    btn.disabled = true; btn.textContent = 'Testing…'; out.innerHTML = '<span class="muted">Running a short test clip through the GPU…</span>';
    try {
      const r = await api('api/hw-test', {method: 'POST', json: form()});
      const line = (l, t) => `<div><b>${l}:</b> <span class="${t.ok ? 'ok' : 'err'}">${t.ok ? '✓' : '✗'} ${esc(t.message)}</span></div>`;
      out.innerHTML = line('Decoding', r.decoder) + line('Encoding', r.encoder);
    } catch (e) { out.innerHTML = `<div class="err">${esc(e.message)}</div>`; }
    finally { btn.disabled = false; btn.textContent = 'Test selected options'; }
  };
}

// ---------- cloud ----------
function renderCloud(body) {
  const c = settings.cloud;
  let method = !c.remote ? 'folder' : /^ftp:\/\//.test(c.remote.trim()) ? 'ftp' : (/^([a-zA-Z]:[\\/]|\\\\|\/)/.test(c.remote.trim()) ? 'folder' : 'rclone');
  const ftp = (() => { const m = /^ftp:\/\/([^/:]+)(?::(\d+))?\/?(.*)$/.exec(c.remote.trim()); return m ? {host: m[1], port: m[2] || '21', folder: m[3]} : {host: '', port: '21', folder: 'GAZE'}; })();
  body.innerHTML = `<form class="card" id="f-cloud"><h2>Backup — cloud or NAS</h2>
    <p class="muted" style="margin-top:0">Keeps a copy of your alerts (or all recordings) in the cloud or on a NAS, so they're safe even if this computer is stolen or breaks. Everything also stays on this computer.</p>
    <div class="cl-status" id="cl-status"></div>
    <h3>1. Where to back up</h3>
    <div class="radio-cards cl-methods">
      <label><input type="radio" name="cl-m" value="folder" ${method === 'folder' ? 'checked' : ''}><b>A folder or NAS shared folder — easiest</b>
        <small>A NAS's shared folder (\\\\NAS\\cameras), another drive, or the folder of Google Drive for desktop, OneDrive or Dropbox (that app uploads what GAZE copies there). Nothing else to install.</small></label>
      <label><input type="radio" name="cl-m" value="ftp" ${method === 'ftp' ? 'checked' : ''}><b>A NAS over FTP</b>
        <small>Synology, QNAP, a router's USB drive… anything with an FTP server on your network. Built in, nothing to install.</small></label>
      <label><input type="radio" name="cl-m" value="rclone" ${method === 'rclone' ? 'checked' : ''}><b>A cloud account through rclone</b>
        <small>No sync app needed; works with Google Drive, OneDrive, Dropbox, Amazon S3, Backblaze B2 and 70+ more. Needs the free rclone program set up once.</small></label>
    </div>
    <div class="form" id="cl-folder">
      <label for="cl-dir">Folder</label><div class="row"><input type="text" id="cl-dir" value="${method === 'folder' ? esc(c.remote) : ''}" placeholder="e.g. \\\\NAS\\cameras or C:\\Users\\you\\Google Drive\\GAZE" style="flex:1"><button type="button" id="cl-pick">Browse…</button></div>
    </div>
    <div class="form" id="cl-share">
      <label for="cl-suser">NAS login</label><div class="row"><input type="text" id="cl-suser" value="${esc(c.user || '')}" placeholder="user name (only if the share asks)" style="flex:1" autocomplete="off"><input type="password" id="cl-spass" placeholder="${c.has_password ? 'Saved – leave empty to keep' : 'password'}" style="flex:1" autocomplete="new-password"></div>
    </div>
    <div class="form" id="cl-ftp">
      <label for="cl-fhost">NAS address</label><div class="row"><input type="text" id="cl-fhost" value="${esc(ftp.host)}" placeholder="e.g. 192.168.1.20 or nas.local" style="flex:3"><input type="number" id="cl-fport" value="${esc(ftp.port)}" min="1" max="65535" style="flex:1" title="FTP port (21)"></div>
      <label for="cl-ffold">Folder</label><div><input type="text" id="cl-ffold" value="${esc(ftp.folder)}" placeholder="e.g. Cameras/GAZE"><div class="hint">Made if it doesn't exist. Each camera gets its own folder inside.</div></div>
      <label for="cl-fuser">Login</label><div class="row"><input type="text" id="cl-fuser" value="${esc(c.user || '')}" placeholder="user name" style="flex:1" autocomplete="off"><input type="password" id="cl-fpass" placeholder="${c.has_password ? 'Saved – leave empty to keep' : 'password'}" style="flex:1" autocomplete="new-password"></div>
      <span></span><div class="hint">Turn FTP on in the NAS first (Synology: Control Panel → File Services → FTP). Plain FTP, as NAS boxes offer it at home: use it on your own network.</div>
    </div>
    <div class="form" id="cl-rclone">
      <label>Step 1</label><div>Install rclone from <a href="https://rclone.org/downloads/" target="_blank" rel="noopener">rclone.org</a>.
        <div class="row" style="margin-top:6px"><input type="text" id="cl-path" value="${esc(c.rclone_path)}" style="flex:1" title="rclone program (name or full path)"><button type="button" id="cl-check">Check</button></div></div>
      <label>Step 2</label><div>Add your cloud account once: open a command prompt and run <code>rclone config</code> (choose “n” for new, give it a name like <i>gdrive</i>, pick the service and sign in).</div>
      <label for="cl-acc">Step 3</label><div class="row"><select id="cl-acc"><option value="">Choose the account…</option></select><input type="text" id="cl-sub" placeholder="folder, e.g. GAZE" style="flex:1"></div>
    </div>
    <h3>2. What to back up</h3>
    <div class="form"><span></span><div><select id="cl-what">
        <option value="ai" ${c.upload === 'ai' ? 'selected' : ''}>Only alerts the AI recognized (a person, car…) — recommended</option>
        <option value="events" ${c.upload === 'events' ? 'selected' : ''}>All alerts, including motion-only</option>
        <option value="all" ${c.upload === 'all' ? 'selected' : ''}>Everything, including 24/7 recordings (needs a fast upload and lots of cloud space)</option></select></div></div>
    <h3>3. Turn it on</h3>
    <div class="form"><span></span><label class="check"><input type="checkbox" id="cl-on" ${c.enabled ? 'checked' : ''}> Copy new recordings there automatically</label></div>
    <div class="actions"><button type="button" id="cl-test">Test</button><button class="primary">Save</button></div><div id="cl-result" style="margin-top:10px"></div></form>`;
  const sync = () => {
    method = document.querySelector('input[name=cl-m]:checked').value;
    $('cl-folder').hidden = method !== 'folder'; $('cl-rclone').hidden = method !== 'rclone'; $('cl-ftp').hidden = method !== 'ftp';
    $('cl-share').hidden = !(method === 'folder' && /^\\\\/.test(val('cl-dir').trim()));
  };
  $('cl-dir').addEventListener('input', sync);
  document.querySelectorAll('input[name=cl-m]').forEach(r => r.onchange = sync); sync();
  if (method === 'rclone' && c.remote) { const [acc, ...rest] = c.remote.split(':'); $('cl-acc').innerHTML += `<option value="${esc(acc)}" selected>${esc(acc)}</option>`; $('cl-sub').value = rest.join(':'); }
  const remote = () => method === 'folder' ? val('cl-dir').trim()
    : method === 'ftp' ? (val('cl-fhost').trim() ? `ftp://${val('cl-fhost').trim()}${val('cl-fport') && val('cl-fport') !== '21' ? ':' + val('cl-fport') : ''}/${val('cl-ffold').trim().replace(/^\/+/, '')}` : '')
    : (val('cl-acc') ? `${val('cl-acc')}:${val('cl-sub').trim()}` : '');
  const login = () => method === 'ftp' ? {user: val('cl-fuser').trim(), password: val('cl-fpass')} : method === 'folder' ? {user: val('cl-suser').trim(), password: val('cl-spass')} : {user: '', password: ''};
  const form = () => ({enabled: chk('cl-on'), remote: remote(), ...login(), upload: val('cl-what'), rclone_path: val('cl-path').trim() || 'rclone'});
  const result = (ok, msg) => $('cl-result').innerHTML = `<span class="${ok ? 'ok' : 'err'}">${ok ? '✓' : '✗'} ${esc(msg)}</span>`;
  $('cl-pick').onclick = async () => { const p = await pickFolder(val('cl-dir'), 'Choose the synced folder'); if (p) $('cl-dir').value = p; };
  $('cl-check').onclick = async () => {
    const r = await api('api/cloud/remotes', {method: 'POST', json: form()}).catch(e => ({ok: false, message: e.message}));
    if (!r.ok) return result(false, r.message);
    const cur = val('cl-acc');
    $('cl-acc').innerHTML = '<option value="">Choose the account…</option>' + r.remotes.map(x => `<option ${x === cur ? 'selected' : ''}>${esc(x)}</option>`).join('');
    result(true, r.remotes.length ? `rclone works — ${r.remotes.length} account${r.remotes.length === 1 ? '' : 's'} found. Choose one in step 3.` : 'rclone works, but no account is set up yet — do step 2, then Check again.');
  };
  $('f-cloud').onsubmit = async (e) => { e.preventDefault(); if (chk('cl-on') && !remote()) return result(false, method === 'folder' ? 'Choose the folder first.' : method === 'ftp' ? 'Enter the NAS address first.' : 'Choose the rclone account first.'); await saveSettings({cloud: form()}); paintCloudStatus(); };
  $('cl-test').onclick = async () => {
    $('cl-result').innerHTML = '<span class="muted">Testing…</span>';
    const r = await api('api/cloud/test', {method: 'POST', json: form()}).catch(e => ({ok: false, message: e.message}));
    result(r.ok, r.message);
  };
  if (method === 'rclone') $('cl-check').click();
  paintCloudStatus();
}
async function paintCloudStatus() {
  const el = $('cl-status'); if (!el) return;
  const st = await api('api/cloud/status').catch(() => null);
  const c = settings.cloud;
  if (!c.enabled) { el.innerHTML = '<span class="muted">● Backup is off.</span>'; return; }
  el.innerHTML = !st ? '' : `<span class="${st.last_error ? 'err' : 'ok'}">●</span> Backing up to <b>${esc(c.remote)}</b> · ${st.uploaded} file${st.uploaded === 1 ? '' : 's'} uploaded since GAZE started`
    + (st.last_upload ? ` · last ${fmtDate(st.last_upload)}` : '') + (st.waiting ? ` · ${st.waiting} waiting` : ' · up to date')
    + (st.last_error ? `<div class="err">Problem: ${esc(st.last_error)}</div>` : '');
}

// ---------- backup ----------
function renderBackup(body) {
  body.innerHTML = `<div class="card"><h2>Export setup</h2>
    <p class="muted" style="margin-top:0">One file with everything you've set up, to restore after reinstalling or to copy to another computer: every camera and its settings, zones and masks, modes, notifications, smart-home links, users with their settings, camera access and layouts, People &amp; vehicles with all their face and vehicle recognition data, and which alerts were viewed. Recordings, alerts and Evidence Locker footage are not included (download evidence from its case).</p>
    <div class="bk-what"><b>What to include</b>
      <label class="check"><input type="checkbox" id="bk-set" checked> Cameras and all settings (zones, masks, modes, notifications, voices, smart home, other GAZE servers)</label>
      <label class="check"><input type="checkbox" id="bk-ppl" checked> Faces &amp; vehicles — every known person with their photos and faceprints (face recognition data, corrections included), every known vehicle with its number plates (vehicle recognition data)</label>
      <label class="check"><input type="checkbox" id="bk-usr" checked> Users, with all their settings, camera access and layouts</label>
      <label class="check"><input type="checkbox" id="bk-st" checked> Learned states (garage door open / shut…) with their example pictures</label>
      <label class="check"><input type="checkbox" id="bk-lrn" checked> What GAZE has learned along the way (which alerts have been viewed)</label>
      <label class="check"><input type="checkbox" id="bk-lck" disabled> <span id="bk-lck-t">Evidence Locker — checking…</span></label></div>
    <label class="check"><input type="checkbox" id="bk-pw"> Include passwords, keys and tokens${tip('Camera passwords, users’ passwords (stored scrambled) and two-step sign-in, API tokens, notification and MQTT passwords, live-streaming keys. Without them, importing on this computer keeps the passwords it has now; on a new computer you type them in again.')} (keep the file somewhere safe)</label>
    <div class="row" style="margin-top:8px"><input type="password" id="bk-pass" placeholder="Your password (to confirm it's you)" autocomplete="current-password" style="max-width:300px"><button class="primary" id="bk-export">⇩ Download backup</button></div>
    <div class="hint">A backup made by this version can be imported by later versions, and older versions read what they know of it.</div></div>
    <div class="card"><h2>Import setup</h2>
    <p class="muted" style="margin-top:0">Replaces all cameras and settings with the ones in the backup. Cameras not in it are removed (their recordings stay on disk). Users and People &amp; vehicles in the backup are added or updated; others here are kept. Passwords the backup doesn't have are kept from this computer.</p>
    <input type="file" id="bk-file" accept=".zip,.toml,application/zip,text/plain">
    <label class="check"><input type="checkbox" id="bk-keep" checked> Keep this NVR's login and web address</label>
    <div class="actions"><button id="bk-import" class="danger">Import</button></div><div id="bk-result"></div></div>`;
  eyeFor($('bk-pass'));
  // The Evidence Locker: every case with its notes, videos and pictures (can be large, so it starts unticked).
  api('api/config/locker').then(l => {
    const t = $('bk-lck-t'); if (!t) return;
    if (!l.cases) { t.textContent = 'Evidence Locker — empty, nothing to include'; return; }
    const mb = l.bytes / 1048576, size = mb >= 1024 ? (mb / 1024).toFixed(1) + ' GB' : Math.max(1, Math.round(mb)) + ' MB';
    t.innerHTML = `Evidence Locker — ${l.cases} case${l.cases === 1 ? '' : 's'}, ${l.items} item${l.items === 1 ? '' : 's'}, ${esc(size)} (every case with its notes, videos and pictures; a big file. Importing adds cases that aren't here and leaves existing ones untouched)`;
    $('bk-lck').disabled = false;
  }).catch(() => { const t = $('bk-lck-t'); if (t) t.textContent = 'Evidence Locker — not available'; });
  $('bk-export').onclick = async () => {
    const pw = val('bk-pass');
    if (!pw) { $('bk-pass').focus(); return toast('Enter your password to export', true); }
    const b = $('bk-export'); b.disabled = true;
    try {
      const r = await fetch('api/config/export', {method: 'POST', headers: {'Content-Type': 'application/json'},
        body: JSON.stringify({password: pw, passwords: chk('bk-pw'), settings: chk('bk-set'), people: chk('bk-ppl'), users: chk('bk-usr'), learned: chk('bk-lrn'), states: chk('bk-st'), locker: chk('bk-lck')})});
      if (!r.ok) { const t = await r.text(); let m = ''; try { m = JSON.parse(t).error; } catch (_) {} throw new Error(m || t || r.statusText); }
      const blob = await r.blob(), a = document.createElement('a');
      const name = (r.headers.get('content-disposition') || '').match(/filename="([^"]+)"/);
      a.href = URL.createObjectURL(blob); a.download = name ? name[1] : 'gaze-backup.zip';
      document.body.appendChild(a); a.click(); a.remove();
      setTimeout(() => URL.revokeObjectURL(a.href), 10000);
      $('bk-pass').value = '';
      toast('Backup downloaded');
    } catch (e) { toast(e.message, true); } finally { b.disabled = false; }
  };
  $('bk-import').onclick = async () => {
    const f = $('bk-file').files[0];
    if (!f) return toast('Choose a setup file first.', true);
    if (!confirm('Replace all cameras and settings with the imported file?')) return;
    try {
      const r = await api('api/config/import?keep_login=' + chk('bk-keep'), {method: 'POST', body: f, headers: {'Content-Type': 'application/octet-stream'}});
      $('bk-result').innerHTML = `<div class="ok" style="margin-top:8px">✓ ${esc(r.message)}${r.restart_required ? ' Restart GAZE to use the new web address.' : ''}</div>`;
      toast(r.message);
      await loadSettings(); await refreshStatus(); await loadKnownPeople().catch(() => {});
    } catch (e) { $('bk-result').innerHTML = `<div class="err" style="margin-top:8px">${esc(e.message)}</div>`; }
  };
}

// ---------- system & login ----------
async function renderSystemSettings(body) {
  const s = settings.server;
  if (!sysinfo) sysinfo = await api('api/system').catch(() => null);
  const addrs = (sysinfo && sysinfo.addresses) || [];
  const [bind, port] = (() => { const i = s.listen.lastIndexOf(':'); return [s.listen.slice(0, i), s.listen.slice(i + 1)]; })();
  body.innerHTML = `<form class="card" id="f-sys"><h2>System</h2><div class="form">
    <label for="y-name">Name of this system${tip('Shown in the browser tab and on notifications — handy with more than one GAZE. Example: Home, or Shop.')}</label><div><input type="text" id="y-name" required value="${esc(s.name)}"></div>
    <label>Web address</label><div id="y-addr"></div>
    <label for="y-port">Port${tip('The number after the colon in GAZE’s web address, e.g. http://192.168.1.10:8080. Only change it if another program already uses 8080.')}</label><div class="row"><input type="number" id="y-port" min="1" max="65535" value="${esc(port)}" style="width:110px"><span class="muted">1–65535 (default 8080)</span></div>
    <label for="y-bind">Reachable from${tip('Who can open GAZE. “Every device on my network” lets your phone and other computers at home use it. “Only this computer” keeps it private to this PC.')}</label><div><select id="y-bind"><option value="0.0.0.0">Every device on my network (all network adapters)</option><option value="127.0.0.1">Only this computer</option>
      ${addrs.map(a => `<option value="${esc(a)}">Only via ${esc(a)}</option>`).join('')}</select><div class="hint">Changing the port or this setting takes effect after the NVR restarts.</div></div>
    <h3>Secure address (https)</h3>
    <label for="y-hport">Secure port${tip('GAZE also answers on a secure https address. Phones need it for the share menu and to install GAZE as an app, and it keeps passwords and video private on the way. 0 turns it off.')}</label><div class="row"><input type="number" id="y-hport" min="0" max="65535" value="${s.https_port ?? 8443}" style="width:110px"><span class="muted">0 = off (default 8443)</span></div>
    <label>Certificate${tip('Proves to browsers that this really is your GAZE. GAZE\u2019s own works straight away, but each browser warns once (\u201cAdvanced \u2192 Continue\u201d). A Tailscale certificate is trusted everywhere with no warning, and is also the easy, safe way to reach GAZE away from home.')}</label><div>
      <select id="y-cert"><option value="own">GAZE's own — browsers warn once</option><option value="tailscale">From Tailscale — trusted, works away from home</option><option value="files">My own certificate files</option></select>
      <div id="y-cert-files" class="row" style="margin-top:6px" hidden><input type="text" id="y-hcert" placeholder="Certificate file (.crt / .pem)" value="${esc(s.https_cert || '')}" style="flex:1"><input type="text" id="y-hkey" placeholder="Key file (.key / .pem)" value="${esc(s.https_key || '')}" style="flex:1"></div>
      <div id="y-cert-ts" style="margin-top:6px" hidden><button type="button" id="y-ts">Get a certificate from Tailscale</button>
        <div class="hint">Needs Tailscale installed and signed in on this computer, with MagicDNS and HTTPS certificates turned on in the Tailscale admin page (DNS tab). Renewed by itself.</div></div>
      <div class="hint" id="y-https-st"></div></div>
    <h3>Other GAZE servers${tip('See the cameras of another GAZE (a holiday house, the shop, a relative\u2019s) on this Live page. On that GAZE, make an API token (\u{1F464} menu \u2192 API tokens), then add its address and the token here. Its cameras show under your own; click one to open it there.')}</h3>
    <span></span><div id="y-remotes"></div>
    <span></span><div><button type="button" class="small" id="y-remote-add">＋ Add a server</button></div>
    <label for="y-ffmpeg">ffmpeg program${tip('ffmpeg is the free video tool GAZE uses to record and convert. Leave as “ffmpeg” unless it’s somewhere unusual; then give its full path, e.g. C:\\ffmpeg\\bin\\ffmpeg.exe (ffprobe must be in the same folder).')}</label><div><input type="text" id="y-ffmpeg" required value="${esc(s.ffmpeg_path)}"><div class="hint">The video tool GAZE uses. Leave as it is unless you were told otherwise.</div></div>
    <label for="y-engine">Streaming engine${tip('How GAZE connects to the cameras. FFmpeg (built in) is the normal way. go2rtc (to try out): go2rtc holds the one connection to each camera and GAZE records, detects and shows live from it — useful for cameras that drop connections. If go2rtc stops or can\u2019t start, the cameras connect directly again by themselves, so recording carries on either way.')}</label><div>
      <select id="y-engine"><option value="ffmpeg" ${((settings.streaming || {}).engine || 'ffmpeg') === 'ffmpeg' ? 'selected' : ''}>FFmpeg (built in, recommended)</option><option value="go2rtc" ${(settings.streaming || {}).engine === 'go2rtc' ? 'selected' : ''}>go2rtc (to try out)</option></select>
      <div class="row" id="y-g2r-row" style="margin-top:6px" ${(settings.streaming || {}).engine === 'go2rtc' ? '' : 'hidden'}><input type="text" id="y-g2r" placeholder="go2rtc program (empty: GAZE downloads it)" value="${esc((settings.streaming || {}).go2rtc_path || '')}" style="flex:1"></div>
      <div class="hint">${sysinfo && sysinfo.go2rtc ? 'go2rtc: ' + esc(sysinfo.go2rtc) : 'Switching moves every camera over within a few seconds (recordings start a new file).'}</div></div>
  </div><div class="actions"><button class="primary">Save</button></div></form>`;
  if (![...$('y-bind').options].some(o => o.value === bind)) $('y-bind').add(new Option('Only via ' + bind, bind));
  $('y-engine').onchange = () => { $('y-g2r-row').hidden = val('y-engine') !== 'go2rtc'; };
  $('y-bind').value = bind;
  const showAddr = () => {
    const p = Math.round(num('y-port')) || 8080, b = val('y-bind');
    const hosts = b === '0.0.0.0' ? (addrs.length ? addrs : ['this-computer']) : [b === '127.0.0.1' ? 'localhost' : b];
    const hp = Math.round(num('y-hport')) || 0;
    const urls = hosts.map(h => hp ? `https://${h}${hp === 443 ? '' : ':' + hp}` : `http://${h}${p === 80 ? '' : ':' + p}`);
    $('y-addr').innerHTML = urls.map(u => `<a href="${esc(u)}" target="_blank" rel="noopener"><b>${esc(u)}</b></a>`).join('<br>') +
      `<div class="hint">${b === '127.0.0.1' ? 'Only this computer can open it.' : 'Open this address on your phone, tablet or another computer on the same network.'} Detected automatically from this computer's network connection.</div>`;
  };
  $('y-port').oninput = $('y-hport').oninput = $('y-bind').onchange = showAddr;
  showAddr();
  // Other GAZE servers.
  // Its address in parts (http or https, address, port), put together for you.
  const rmParts = (u) => { const m = /^(https?):\/\/([^/:]+)(?::(\d+))?/i.exec((u || '').trim()); return m ? {s: m[1].toLowerCase(), h: m[2], p: m[3] || (m[1].toLowerCase() === 'https' ? '443' : '80')} : {s: 'http', h: '', p: '8080'}; };
  const rmRow = (r, i) => { const a = rmParts(r.url); return `<div class="rm" data-i="${i == null ? '' : i}" data-cams="${esc(JSON.stringify(r.cameras || []))}">
    <div class="row" style="flex-wrap:wrap;gap:6px"><input type="text" class="rm-name" placeholder="Name, e.g. Holiday house" value="${esc(r.name || '')}" style="width:170px">
      <select class="rm-s"><option value="http" ${a.s === 'http' ? 'selected' : ''}>http://</option><option value="https" ${a.s === 'https' ? 'selected' : ''}>https://</option></select>
      <input type="text" class="rm-h" placeholder="its address, e.g. 192.168.1.20" value="${esc(a.h)}" style="flex:1;min-width:160px"><span>:</span><input type="number" class="rm-p" min="1" max="65535" value="${esc(a.p)}" style="width:90px" title="Port (8080 for http, 8443 for https unless changed there)">
      <button type="button" class="small danger rm-del" title="Remove">✕</button></div>
    <div class="row" style="flex-wrap:wrap;gap:6px;margin-top:4px"><input type="password" class="rm-token" placeholder="${r.url ? 'Token saved – leave empty to keep' : 'API token made on that GAZE'}" style="flex:1;min-width:200px" autocomplete="off">
      <label class="check" title="That GAZE uses its own certificate (browsers warn about it): accept it"><input type="checkbox" class="rm-trust" ${r.trust_own_cert ? 'checked' : ''}> trust its own certificate</label>
      <button type="button" class="small rm-check">🔍 Check its cameras</button></div>
    <div class="hint rm-addr"></div><div class="rm-cams"></div></div>`; };
  const rmUrl = (el) => { const sch = el.querySelector('.rm-s').value, h = el.querySelector('.rm-h').value.trim().replace(/^https?:\/\//i, '').replace(/[/:].*$/, ''), p = el.querySelector('.rm-p').value.trim(); return h ? `${sch}://${h}${p ? ':' + p : ''}` : ''; };
  const rmWire = () => document.querySelectorAll('#y-remotes .rm').forEach(el => {
    el.querySelector('.rm-del').onclick = () => el.remove();
    const paintAddr = () => { const u = rmUrl(el); el.querySelector('.rm-addr').textContent = u ? 'Address: ' + u : ''; };
    for (const x of el.querySelectorAll('.rm-s, .rm-h, .rm-p')) x.oninput = x.onchange = paintAddr;
    el.querySelector('.rm-s').addEventListener('change', () => { const p = el.querySelector('.rm-p'); if (p.value === '8080' && el.querySelector('.rm-s').value === 'https') p.value = '8443'; else if (p.value === '8443' && el.querySelector('.rm-s').value === 'http') p.value = '8080'; paintAddr(); });
    paintAddr();
    el.querySelector('.rm-check').onclick = async () => {
      const box = el.querySelector('.rm-cams'), url = rmUrl(el);
      if (!url) return toast('Enter its address first', true);
      box.innerHTML = '<span class="muted small"><span class="spinner small"></span> Asking it…</span>';
      const idx = el.dataset.i === '' ? null : +el.dataset.i;
      const r = await api('api/remotes/check', {method: 'POST', json: {url, token: el.querySelector('.rm-token').value.trim(), trust_own_cert: el.querySelector('.rm-trust').checked, index: idx}}).catch(e => ({ok: false, error: e.message}));
      if (!r.ok) { box.innerHTML = `<div class="err">${esc(r.error || 'Not reachable')}</div>`; return; }
      const shown = JSON.parse(el.dataset.cams || '[]'), have = r.imported || [];
      const isIn = (id) => have.find(x => x.camera === id);
      box.innerHTML = `<div class="muted small" style="margin:6px 0 2px">${esc(r.server || 'It')} has ${r.cameras.length} camera${r.cameras.length === 1 ? '' : 's'}${r.cameras.length ? '. Tick the ones to bring in: they become cameras of this GAZE — live view, timeline, time-lapse and alerts all here, with their footage read from that server.' : ''}</div>`
        + r.cameras.map(c => { const got = isIn(c.id); return `<div class="rm-cam row"><label class="check" style="margin:0;flex:1"><input type="checkbox" class="rm-pick" value="${esc(c.id)}" data-name="${esc(c.name)}" data-sub="${c.has_sub ? 1 : ''}" ${got ? 'disabled checked' : !have.length ? 'checked' : ''}> ${esc(c.name)} <span class="${c.online ? 'okc' : 'errc'} small">● ${c.online ? 'online' : 'offline'}</span>${got ? ` <span class="muted small">— brought in as “${esc(got.name)}”</span>` : ''}</label>
          <input type="checkbox" class="rm-show" value="${esc(c.id)}" hidden ${!shown.length || shown.includes(c.id) ? 'checked' : ''}></div>`; }).join('')
        + (r.cameras.some(c => !isIn(c.id)) ? `<div class="row" style="flex-wrap:wrap;gap:6px;margin-top:6px"><select class="rm-where" title="Where their video is kept">
            <option value="there">Footage stays on that server (read from it as if it were here)</option>
            <option value="here">Record here too (alerts and AI on this GAZE)</option></select>
            <button type="button" class="small primary rm-import">⇩ Bring in the ticked cameras</button></div>` : '')
        + (r.cameras.length < 2 ? `<div class="hint">Only seeing some cameras? The token was made by an account that can see only those: make one with an admin account on that GAZE.</div>` : '');
      const imp = box.querySelector('.rm-import');
      if (imp) imp.onclick = async () => {
        if (idx == null) return toast('Save the settings first (to keep the token), then bring cameras in', true);
        const picks = [...box.querySelectorAll('.rm-pick:checked:not(:disabled)')];
        if (!picks.length) return toast('Tick the cameras to bring in', true);
        const there = box.querySelector('.rm-where').value === 'there', srv = el.querySelector('.rm-name').value.trim() || r.server || 'Remote';
        imp.disabled = true; let n = 0;
        for (const p of picks) {
          const name = `${srv} – ${p.dataset.name}`;
          try { await api('api/remotes/record', {method: 'POST', json: {index: idx, camera: p.value, name, has_sub: !!p.dataset.sub, footage_there: there}}); n++; }
          catch (e) { toast(`${p.dataset.name}: ${e.message}`, true); }
        }
        if (n) { toast(`Brought in ${n} camera${n === 1 ? '' : 's'} from ${srv}${there ? ' — their footage is read from there' : ' — recorded here too'}`); await refreshStatus(); el.querySelector('.rm-check').click(); }
        imp.disabled = false;
      };
    };
  });
  $('y-remotes').innerHTML = (settings.remotes || []).map((x, i) => rmRow(x, i)).join(''); rmWire();
  $('y-remote-add').onclick = () => { $('y-remotes').insertAdjacentHTML('beforeend', rmRow({})); rmWire(); };
  // https: which certificate, and how it's going.
  const certKind = () => !s.https_cert ? 'own' : /tailscale\.crt$/.test(s.https_cert) ? 'tailscale' : 'files';
  $('y-cert').value = certKind();
  const certShow = () => { $('y-cert-files').hidden = val('y-cert') !== 'files'; $('y-cert-ts').hidden = val('y-cert') !== 'tailscale'; };
  $('y-cert').onchange = certShow; certShow();
  api('api/https').then(h => {
    const st = h.status || {}, hosts = val('y-bind') === '0.0.0.0' ? (addrs.length ? addrs : ['this-computer']) : [val('y-bind') === '127.0.0.1' ? 'localhost' : val('y-bind')];
    $('y-https-st').innerHTML = st.on ? `On (${esc(st.source)}): ${hosts.map(x => `<a href="https://${esc(x)}:${st.port}/" target="_blank" rel="noopener">https://${esc(x)}:${st.port}</a>`).join(' · ')}`
      : st.error ? `<span class="errc">Not working: ${esc(st.error)}</span>` : h.port ? 'Starts when GAZE restarts.' : 'Off.';
  }).catch(() => {});
  $('y-ts').onclick = async () => {
    const b = $('y-ts'); b.disabled = true; b.textContent = 'Asking Tailscale…';
    try { const r = await api('api/https/tailscale', {method: 'POST'}); toast(r.message); s.https_cert = 'tailscale.crt'; $('y-https-st').textContent = r.message; }
    catch (err) { toast(err.message, true); }
    b.disabled = false; b.textContent = 'Get a certificate from Tailscale';
  };
  $('f-sys').onsubmit = async (e) => {
    e.preventDefault();
    const listen = `${val('y-bind')}:${Math.round(num('y-port'))}`;
    const remotes = [...document.querySelectorAll('#y-remotes .rm')].map(el => {
      const boxes = [...el.querySelectorAll('.rm-show')], ticked = boxes.filter(b => b.checked).map(b => b.value);
      // (All ticked, or never checked: every camera, including ones added there later.)
      const cameras = boxes.length ? (ticked.length === boxes.length ? [] : ticked) : JSON.parse(el.dataset.cams || '[]');
      return {name: el.querySelector('.rm-name').value.trim(), url: rmUrl(el), token: el.querySelector('.rm-token').value.trim(), trust_own_cert: el.querySelector('.rm-trust').checked, cameras};
    }).filter(r => r.url);
    const kind = val('y-cert'), files = kind === 'files';
    const server = {name: val('y-name'), listen, ffmpeg_path: val('y-ffmpeg'), https_port: Math.max(0, Math.round(num('y-hport')) || 0)};
    if (kind === 'own') { server.https_cert = ''; server.https_key = ''; }
    if (files) { server.https_cert = val('y-hcert'); server.https_key = val('y-hkey'); }
    const streaming = {engine: val('y-engine'), go2rtc_path: val('y-g2r').trim()};
    if (await saveSettings({server, remotes, streaming})) { remotesAt = 0; sysinfo = null; renderSystemSettings(body); }
  };
  // Drive health (smart.rs): every drive smartctl can see.
  const driveCard = async () => {
    const o = await api('api/smart').catch(() => ({drives: [], note: 'Could not ask.'}));
    const tag = (h) => h === 'ok' ? '<b class="ok">Healthy</b>' : h === 'warning' ? '<b class="warnc">Needs attention</b>' : h === 'failing' ? '<b class="errc">Failing</b>' : '<span class="muted">No data</span>';
    return `<div class="card" id="drives"><h2>Drive health${tip('Reads each drive’s own health report (SMART) through smartctl, which is installed separately (smartmontools). It checks every few hours and notifies you, under “Warn me when something’s wrong”, if a drive starts to fail, before the footage on it is lost.')}</h2>
      ${o.drives.length ? `<table class="users"><thead><tr><th>Drive</th><th>Type</th><th>Size</th><th>Temp</th><th>Age</th><th>Health</th></tr></thead><tbody>${o.drives.map(d => `<tr><td><b>${esc(d.model || d.name)}</b><div class="muted small">${esc(d.name)}</div></td><td>${esc(d.kind)}</td><td>${d.size_gb ? (d.size_gb >= 1000 ? (d.size_gb / 1000).toFixed(1) + ' TB' : d.size_gb + ' GB') : ''}</td><td>${d.temperature_c != null ? d.temperature_c + ' °C' : ''}</td><td>${d.power_on_hours != null ? Math.round(d.power_on_hours / 24) + ' days' : ''}</td><td>${tag(d.health)}${d.problems.map(x => `<div class="small">${esc(x)}</div>`).join('')}${d.note ? `<div class="muted small">${esc(d.note)}</div>` : ''}</td></tr>`).join('')}</tbody></table>` : `<p class="muted" style="margin-top:0">${esc(o.note || 'Not checked yet.')}</p>`}
      ${o.installed ? '' : `<div class="dr-install"><b>Recommended: smartmontools</b>
        <div class="muted small">A free, open-source program (smartmontools.org) that reads each drive's own health report — the standard tool for it. GAZE only reads from it; it never writes to your drives.</div>
        ${o.can_install ? `<div class="row" style="margin-top:8px"><button type="button" class="primary" id="dr-install" ${o.installing ? 'disabled' : ''}>${o.installing ? 'Installing…' : '⬇ Install smartmontools'}</button>
          <span class="muted small">Downloads the installer (1.4 MB), checks it is the genuine one, installs it quietly and checks your drives. Windows may ask for administrator permission.</span></div>`
          : `<div class="small" style="margin-top:6px">Install it with: <code>${esc(o.install_hint || 'your package manager')}</code></div>`}</div>`}
      <div class="actions"><button type="button" id="dr-scan">Check now</button><span class="muted small" style="margin-left:auto">${o.checked ? 'Last checked ' + fmtDate(o.checked) : ''}</span></div></div>`;
  };
  body.insertAdjacentHTML('beforeend', await driveCard());
  const wireDrives = () => {
    const ib = $('dr-install');
    if (ib) ib.onclick = async () => {
      ib.disabled = true; ib.textContent = 'Installing… (about a minute)';
      try { await api('api/smart/install', {method: 'POST'}); toast('smartmontools installed'); } catch (e) { toast(e.message, true); }
      $('drives').outerHTML = await driveCard(); wireDrives();
    };
    const b = $('dr-scan'); if (b) b.onclick = async () => { b.disabled = true; b.textContent = 'Checking…'; try { await api('api/smart/scan', {method: 'POST'}); } catch (e) { toast(e.message, true); } $('drives').outerHTML = await driveCard(); wireDrives(); }; };
  wireDrives();
}

async function renderInfo(body) {
  sysinfo = await api('api/system').catch(() => null);
  if (!sysinfo) return;
  const c = sysinfo.capabilities;
  body.innerHTML = `<div class="card"><h2>About</h2><dl>
    <dt>Version</dt><dd><b>GAZE ${esc(sysinfo.version)}</b></dd><dt>Operating system</dt><dd>${esc(sysinfo.os)} (${esc(sysinfo.arch)})</dd>
    <dt>Uptime</dt><dd>${fmtDur(sysinfo.uptime_seconds)}</dd><dt>Web address</dt><dd>${(sysinfo.addresses || []).map(a => esc(sysinfo.https_port ? `https://${a}:${sysinfo.https_port}` : `http://${a}:${sysinfo.listen.split(':').pop()}`)).join('<br>') || esc(sysinfo.listen)}</dd>
    <dt>ffmpeg</dt><dd>${esc(c.ffmpeg_version || 'NOT FOUND')}</dd>
    <dt>GPU decoders in ffmpeg</dt><dd>${esc(c.hwaccels.join(', ') || 'none')}</dd><dt>H.264 encoders</dt><dd>${esc(c.encoders.join(', ') || 'none')}</dd>
    <dt>Config file</dt><dd>${esc(sysinfo.config_path)}</dd><dt>Data folder</dt><dd>${esc(sysinfo.data_dir)}</dd>
    <dt>Log file</dt><dd>${esc(sysinfo.log_file || '–')}</dd><dt>Recordings folder</dt><dd>${esc(sysinfo.storage_dir)}</dd></dl></div>
    <div class="card admin-only"><h2>Updates</h2><div id="upd"></div>
      <div class="form" style="margin-top:8px"><span></span><div><label class="check"><input type="checkbox" id="upd-auto" ${settings.update && settings.update.auto ? 'checked' : ''}> Install updates automatically${tip('GAZE checks for a new version once a day. Off: a bar at the top tells you, and you choose when (⟳ Updates checks right away). On: it installs as soon as one is found, when no alert is going on, and restarts in a few seconds.')}</label>
        <div class="hint">Off: you're told when there's a new version and choose when to install it.</div></div>
</div></div>
`;
  if (!$('upd')) return;
  const saveUpd = (msg) => saveSettings({update: {auto: chk('upd-auto'), repo: (settings.update && settings.update.repo) || ''}}, msg);
  $('upd-auto').onchange = () => saveUpd(chk('upd-auto') ? 'Updates will install automatically' : 'Automatic updates off');
  let timer = null, checkedNow = false;
  const show = (u) => {
    const box = $('upd'); if (!box) { clearInterval(timer); return; }
    const busy = ['downloading', 'installing', 'restarting'].includes(u.state);
    const pct = u.total ? Math.round(100 * u.done / u.total) : null;
    box.innerHTML = `<dl><dt>This version</dt><dd>${esc(u.current)}</dd><dt>Updates from</dt><dd><a href="https://github.com/${esc(u.repo || '')}/releases" target="_blank" rel="noopener">github.com/${esc(u.repo || '')}</a></dd><dt>Newest</dt><dd>${u.latest ? esc(u.latest) : '–'}${u.checked ? ` <span class="muted small">(checked ${fmtAgo(u.checked)})</span>` : ''}</dd></dl>
      ${u.error ? `<div class="errc small">${esc(u.error)}</div>` : ''}
      ${u.state === 'restarting' ? '<div class="okc">Installed — GAZE is restarting; this page reloads in a moment…</div>'
        : busy ? `<div>${u.state === 'downloading' ? 'Downloading' : 'Installing'} GAZE ${esc(u.latest || '')}… ${pct != null ? pct + '%' : ''}</div>${pct != null ? `<div class="bar"><div style="width:${pct}%"></div></div>` : ''}`
        : u.available ? `<div class="row" style="gap:8px"><b class="okc">GAZE ${esc(u.latest)} is available</b><button type="button" class="primary" id="upd-go">Update now</button></div>${u.notes ? `<details style="margin-top:6px"><summary>What's new in ${esc(u.latest)}</summary><div class="muted">${mdLite(u.notes)}</div></details>` : ''}`
        : `<div class="row" style="gap:8px">${!u.latest ? (checkedNow ? '<span class="muted">No releases found yet.</span>' : '')
            : `<span class="upd-ok${checkedNow ? ' fresh' : ''}">✓ Up to date${checkedNow ? ' — checked just now' : ''}</span>`}<button type="button" id="upd-check">Check for updates</button></div>`}`;
    if ($('upd-check')) $('upd-check').onclick = async () => {
      const b = $('upd-check'); b.disabled = true; b.textContent = 'Checking…';
      try { const n = await api('api/update/check', {method: 'POST'}); checkedNow = true; show(n); if (!n.available && n.latest) toast(`GAZE is up to date (${n.current}).`); }
      catch (e) { toast(e.message, true); show(await api('api/update')); }
    };
    if ($('upd-go')) $('upd-go').onclick = async () => {
      if (!confirm(`Update to GAZE ${u.latest} now? GAZE restarts (a few seconds without recording).`)) return;
      try { await api('api/update/install', {method: 'POST'}); poll(); } catch (e) { toast(e.message, true); }
    };
    if (u.state === 'restarting') waitForRestart();
  };
  const poll = () => { clearInterval(timer); timer = setInterval(async () => { try { show(await api('api/update')); } catch (_) {} }, 1000); };
  const waitForRestart = () => {
    clearInterval(timer);
    const t = setInterval(async () => { try { const r = await fetch('api/update'); if (r.ok) { const u = await r.json(); if (u.state !== 'restarting') { clearInterval(t); location.reload(); } } } catch (_) {} }, 2000);
  };
  show(await api('api/update').catch(() => ({current: sysinfo.version, state: 'idle'})));
}

// ======================================================================
// Start
// ======================================================================
// Phones and computers each keep their own layout.
function deviceKind() { return isPhone() || window.innerWidth < 700 ? 'mobile' : 'desktop'; }
// A tiny Markdown reader for the changelog (headings, bold, lists).
function mdLite(md) {
  const inline = (t) => esc(t).replace(/\*\*(.+?)\*\*/g, '<b>$1</b>').replace(/\*(.+?)\*/g, '<i>$1</i>');
  let out = '', inList = false;
  for (const line of md.split('\n')) {
    const li = line.match(/^\s*-\s+(.*)/);
    if (li) { if (!inList) { out += '<ul>'; inList = true; } out += `<li>${inline(li[1])}</li>`; continue; }
    if (inList) { out += '</ul>'; inList = false; }
    const h = line.match(/^(#{1,3})\s+(.*)/);
    if (h) out += `<h${h[1].length + 1}>${inline(h[2])}</h${h[1].length + 1}>`;
    else if (line.trim()) out += `<p>${inline(line)}</p>`;
  }
  return out + (inList ? '</ul>' : '');
}

// ---------- signing in ----------
let me = null, started = false;
function showAuth(mode) {
  $('auth').hidden = false;
  document.body.classList.add('signed-out');
  const setup = mode === 'setup';
  $('auth-sub').textContent = setup ? 'Welcome! Create the admin account' : 'Sign in to watch your cameras';
  $('auth-intro').hidden = !setup;
  $('auth-intro').textContent = 'This account can change every setting and add other users (for example family members who may only watch). Keep the password safe.';
  $('auth-pass2-row').hidden = !setup;
  $('auth-pass2').required = setup;
  $('auth-pass').autocomplete = setup ? 'new-password' : 'current-password';
  $('auth-remember-row').hidden = setup;
  $('auth-go').textContent = setup ? 'Create admin account' : 'Sign in';
  $('auth-err').hidden = true;
  $('auth-form').onsubmit = async (e) => {
    e.preventDefault();
    const fail = (m) => { $('auth-err').hidden = false; $('auth-err').textContent = m; };
    if (setup && $('auth-pass').value !== $('auth-pass2').value) return fail('The two passwords are different.');
    $('auth-go').disabled = true;
    try {
      const r = await fetch(setup ? 'api/auth/setup' : 'api/auth/login', {method: 'POST', headers: {'Content-Type': 'application/json'},
        body: JSON.stringify({username: val('auth-user'), password: $('auth-pass').value, remember: chk('auth-remember'), code: val('auth-code') || null})});
      if (!r.ok) {
        const j = await r.json().catch(() => ({}));
        // Right password: now the code from the authenticator app.
        if (j.need_code) { $('auth-code-row').hidden = false; $('auth-err').hidden = true; $('auth-code').focus(); $('auth-go').textContent = 'Sign in'; return; }
        return fail(j.error || 'Could not sign in');
      }
      $('auth-pass').value = $('auth-pass2').value = $('auth-code').value = '';
      $('auth-code-row').hidden = true;
      boot();
    } catch (err) { fail(err.message); } finally { $('auth-go').disabled = false; }
  };
  setTimeout(() => (val('auth-user') ? $('auth-pass') : $('auth-user')).focus(), 50);
  let idleOut = null; try { idleOut = sessionStorage.getItem('gaze-idle-out'); sessionStorage.removeItem('gaze-idle-out'); } catch (_) {}
  if (idleOut) { $('auth-err').hidden = false; $('auth-err').textContent = `Signed out after ${idleOut} minute${idleOut === '1' ? '' : 's'} with no activity. Sign in again to carry on.`; }
}
async function boot() {
  let st;
  try { st = await (await fetch('api/auth/state')).json(); } catch (e) { setTimeout(boot, 3000); return; }
  $('auth-name').textContent = st.name || 'GAZE';
  if (st.setup_needed) return showAuth('setup');
  if (!st.user) return showAuth('login');
  me = st.user;
  watchIdle(st.idle_minutes || 0);
  $('auth').hidden = true;
  document.body.classList.remove('signed-out');
  document.body.classList.remove('role-admin', 'role-operator', 'role-viewer');
  document.body.classList.add('role-' + me.role);
  $('user-menu').hidden = false;
  $('um-name').textContent = me.username;
  $('um-restart').hidden = me.role !== 'admin';  // restarting stops recording: administrators only (the server checks too)
  $('um-role').textContent = {admin: 'Admin — full access', operator: 'Operator — watch, move cameras, manage alerts', viewer: 'Viewer — watch only'}[me.role] + (me.cameras.length ? ` · ${me.cameras.length} camera${me.cameras.length === 1 ? '' : 's'}` : '');
  if (!started) {
    started = true;
    Live.connect();
    // Asked for only while the live socket isn't bringing it.
    setInterval(() => { if (!Live.statusFresh()) refreshStatus(); }, 2000);
  } else Live.ws && Live.ws.close();
  settings = null;
  await refreshStatus();
  showWhatsNew();
  route();
  // Recordings loads in the background meanwhile (ready when you go there).
}
// Sign out after no activity (Settings → Users → Signing in): no mouse,
// keyboard or touch for that long on this page. (GAZE also signs out a
// session nothing has used for that long, e.g. with the app closed.)
let idleTimer = null, idleLimit = 0, idleLast = Date.now();
const idleOpts = (cur) => [[0, 'Never'], [5, 'After 5 minutes'], [10, 'After 10 minutes'], [15, 'After 15 minutes'], [30, 'After 30 minutes'], [60, 'After 1 hour'], [120, 'After 2 hours'], [480, 'After 8 hours']].map(([m, t]) => `<option value="${m}" ${m === cur ? 'selected' : ''}>${t}</option>`).join('');
function watchIdle(minutes) {
  idleLimit = minutes; idleLast = Date.now();
  clearInterval(idleTimer); idleTimer = null;
  if (!minutes) return;
  idleTimer = setInterval(async () => {
    if (Date.now() - idleLast < idleLimit * 60000) return;
    clearInterval(idleTimer); idleTimer = null;
    try { await fetch('api/auth/logout', {method: 'POST'}); } catch (_) {}
    try { sessionStorage.setItem('gaze-idle-out', String(idleLimit)); } catch (_) {}
    location.reload();
  }, 15000);
}
for (const ev of ['pointerdown', 'pointermove', 'keydown', 'wheel', 'touchstart']) addEventListener(ev, () => { idleLast = Date.now(); }, {passive: true, capture: true});
const isAdmin = () => me && me.role === 'admin';
$('um-btn').onclick = (e) => { e.stopPropagation(); $('um-ds').value = dsMode; $('um-fs').hidden = $('app-fs').hidden; $('um-pop').hidden = !$('um-pop').hidden; };
// Day / night colours on this device (Automatic follows the device).
function applyTheme(t) {
  document.documentElement.dataset.theme = t;
  const light = t === 'light' || (t === 'auto' && matchMedia('(prefers-color-scheme: light)').matches);
  const m = document.querySelector('meta[name=theme-color]'); if (m) m.content = light ? '#ffffff' : '#14161c';
}
$('um-theme').value = store.get('theme', 'auto'); applyTheme($('um-theme').value);
$('um-theme').onchange = () => { store.set('theme', val('um-theme')); applyTheme(val('um-theme')); };
matchMedia('(prefers-color-scheme: light)').addEventListener('change', () => applyTheme(store.get('theme', 'auto')));
$('um-ds').onchange = () => { setDataSaver(val('um-ds')); toast('Data saver: ' + $('um-ds').selectedOptions[0].textContent); };
// Restart GAZE (administrators): it's back in about half a minute; the
// page waits for it and reloads.
$('um-restart').onclick = async () => {
  $('um-pop').hidden = true;
  if (!confirm('Restart GAZE now?\n\nRecording and live view stop for about half a minute while it starts again. This page reloads by itself when GAZE is back.')) return;
  try { await api('api/restart', {method: 'POST'}); } catch (e) { toast(e.message, true); return; }
  toast('Restarting GAZE… this page reloads when it\'s back');
  const t0 = Date.now();
  await new Promise(r => setTimeout(r, 4000));
  const tryBack = async () => {
    try { const r = await fetch('api/auth/state?t=' + Date.now(), {cache: 'no-store'}); if (r.ok) { location.reload(); return; } } catch (_) {}
    if (Date.now() - t0 < 180000) setTimeout(tryBack, 2000); else toast('GAZE hasn\'t come back yet — check the computer it runs on', true);
  };
  tryBack();
};
$('um-out').onclick = async () => { await fetch('api/auth/logout', {method: 'POST'}); location.hash = '#live'; location.reload(); };
// API tokens: keys for scripts, Home Assistant or another GAZE.
$('um-tokens').onclick = async () => {
  $('um-pop').hidden = true;
  const dlg = document.createElement('dialog'); dlg.className = 'wn-dlg';
  document.body.appendChild(dlg);
  const close = () => { dlg.close(); dlg.remove(); };
  const draw = async (fresh) => {
    let list = []; try { list = await api('api/auth/tokens'); } catch (e) { toast(e.message, true); }
    dlg.innerHTML = `<div class="head"><h2>🔑 API tokens</h2><span class="spacer"></span><button type="button" class="small" data-x>✕</button></div>
      <div class="body"><p class="muted" style="margin-top:0">A token lets a script, Home Assistant or another GAZE use GAZE as you (with your access), sent as <code>Authorization: Bearer …</code>. Remove one to stop it working.</p>
      ${fresh ? `<div class="tok-new"><b>Copy this token now — it won't be shown again:</b><div class="row" style="margin-top:6px"><input type="text" readonly value="${esc(fresh)}" id="tok-val" style="flex:1"><button type="button" id="tok-copy">📋 Copy</button></div></div>` : ''}
      ${list.length ? `<table><tbody>${list.map(t => `<tr><td><b>${esc(t.name)}</b></td><td class="muted small">${t.created ? fmtDate(t.created) : ''}</td><td style="text-align:right"><button type="button" class="small danger" data-del="${esc(t.id)}">Remove</button></td></tr>`).join('')}</tbody></table>` : '<p class="muted">No tokens yet.</p>'}
      <div class="row" style="margin-top:10px"><input type="text" id="tok-name" placeholder="What it's for, e.g. Home Assistant" style="flex:1"><button type="button" class="primary" id="tok-make">Make a token</button></div></div>`;
    dlg.querySelectorAll('[data-x]').forEach(b => b.onclick = close);
    if ($('tok-copy')) $('tok-copy').onclick = () => copyText(val('tok-val'));
    $('tok-make').onclick = async () => { try { const r = await api('api/auth/tokens', {method: 'POST', json: {name: val('tok-name')}}); draw(r.token); } catch (e) { toast(e.message, true); } };
    dlg.querySelectorAll('[data-del]').forEach(b => b.onclick = async () => { if (!confirm('Remove this token? Whatever uses it stops working.')) return; try { await api('api/auth/tokens/' + enc(b.dataset.del), {method: 'DELETE'}); draw(); } catch (e) { toast(e.message, true); } });
  };
  await draw(); dlg.showModal();
};

// Two-step sign-in: a code from an authenticator app after the password.
$('um-2fa').onclick = async () => {
  $('um-pop').hidden = true;
  const dlg = document.createElement('dialog'); dlg.className = 'wn-dlg';
  const close = () => { dlg.close(); dlg.remove(); };
  const head = `<div class="head"><h2>🔐 Two-step sign-in</h2><span class="spacer"></span><button type="button" class="small" data-x>✕</button></div>`;
  document.body.appendChild(dlg);
  const wire = () => dlg.querySelectorAll('[data-x]').forEach(b => b.onclick = close);
  if (me.two_step) {
    dlg.innerHTML = head + `<div class="body"><p>Two-step sign-in is <b>on</b>: signing in asks for the code from your authenticator app after your password.</p>
      <label>Your password, to turn it off<input type="password" id="tf-pw" autocomplete="current-password"></label>
      <div class="actions"><button type="button" data-x>Keep it on</button><button type="button" class="danger" id="tf-off">Turn off</button></div></div>`;
    wire(); dlg.showModal();
    $('tf-off').onclick = async () => { try { await api('api/auth/two-step/off', {method: 'POST', json: {password: val('tf-pw')}}); me.two_step = false; toast('Two-step sign-in is off'); close(); } catch (e) { toast(e.message, true); } };
    return;
  }
  let r; try { r = await api('api/auth/two-step/start', {method: 'POST'}); } catch (e) { toast(e.message, true); dlg.remove(); return; }
  dlg.innerHTML = head + `<div class="body">
    <p style="margin-top:0">After your password, GAZE will also ask for a 6-digit code from an app on your phone — so a stolen password alone isn't enough.</p>
    <ol class="steps"><li>Install an authenticator app: Google Authenticator, Microsoft Authenticator, Authy or your password manager.</li>
      <li>In the app, add an account and scan this code:</li></ol>
    <div class="tf-qr">${r.qr_svg}</div>
    <p class="muted small" style="text-align:center">Can't scan? Type this key instead: <code>${esc(r.secret)}</code></p>
    <label>3. Type the 6-digit code the app shows<input type="text" id="tf-code" inputmode="numeric" autocomplete="one-time-code" placeholder="123456"></label>
    <div class="actions"><button type="button" data-x>Cancel</button><button type="button" class="primary" id="tf-ok">Turn on</button></div></div>`;
  wire(); dlg.showModal(); $('tf-code').focus();
  $('tf-ok').onclick = async () => {
    try {
      const x = await api('api/auth/two-step/finish', {method: 'POST', json: {code: val('tf-code')}});
      me.two_step = true;
      dlg.innerHTML = head + `<div class="body"><p><b>Two-step sign-in is on.</b> Keep these recovery codes somewhere safe (print them, or save them in your password manager). Each works once, instead of a code, if you lose your phone:</p>
        <pre class="tf-codes">${x.recovery.map(esc).join('\n')}</pre>
        <div class="actions"><button type="button" id="tf-copy">📋 Copy</button><button type="button" class="primary" data-x>I've saved them</button></div></div>`;
      wire();
      $('tf-copy').onclick = () => copyText(x.recovery.join('\n'));
    } catch (e) { toast(e.message, true); }
  };
};
$('um-pass').onclick = async () => {
  $('um-pop').hidden = true;
  const cur = prompt('Current password:'); if (cur == null) return;
  const nw = prompt('New password (at least 8 characters):'); if (!nw) return;
  if (prompt('New password again:') !== nw) return toast('The two passwords are different.', true);
  try { await api('api/auth/password', {method: 'POST', json: {current: cur, new: nw}}); toast('Password changed'); } catch (e) { toast(e.message, true); }
};

// ---------- Settings → People & vehicles ----------
// Photos are shrunk in the browser and sent as JPEG.
function photoToJpeg(file, max = 1600) {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => {
      const s = Math.min(1, max / Math.max(img.width, img.height)), c = document.createElement('canvas');
      c.width = Math.round(img.width * s); c.height = Math.round(img.height * s);
      c.getContext('2d').drawImage(img, 0, 0, c.width, c.height);
      c.toBlob(b => b ? resolve(b) : reject(new Error('could not read the photo')), 'image/jpeg', 0.9);
      URL.revokeObjectURL(img.src);
    };
    img.onerror = () => reject(new Error('could not read the photo'));
    img.src = URL.createObjectURL(file);
  });
}
// ---------- check faces ----------
// Every face found in alerts, to go through: confirm the right ones (they
// join that person's faces, so GAZE knows them better) and correct the
// wrong ones (GAZE won't take that face for them again).
const facesView = {who: store_get('faces-who', ''), show: store_get('faces-show', 'check'), days: +store_get('faces-days', 30)};
async function renderFaces(body) {
  body.innerHTML = '<div class="card"><h2>Check faces</h2><div class="muted">Loading…</div></div>';
  const [all, list] = await Promise.all([api('api/faces?days=' + facesView.days).catch(() => []), api('api/known').catch(() => [])]);
  if (section !== 'faces') return;
  const people = list.filter(k => k.kind === 'person');
  const v = facesView;
  const shown = all.filter(f => (v.show === 'check' ? f.name && !f.confirmed : v.show === 'done' ? f.confirmed && f.name : v.show === 'unknown' ? !f.name : true)
    && (!v.who || f.name === v.who));
  const toCheck = all.filter(f => f.name && !f.confirmed).length;
  const names = [...new Set(all.map(f => f.name).filter(Boolean))].sort();
  body.innerHTML = `<div class="card"><div class="row" style="margin-bottom:6px;flex-wrap:wrap;gap:8px"><h2 style="margin:0;flex:1">Check faces <span class="muted small">${toCheck ? `${toCheck} to check` : ''}</span></h2>
      <select id="fc-show"><option value="check">To check</option><option value="done">Confirmed</option><option value="unknown">Not named</option><option value="all">All faces</option></select>
      <select id="fc-who"><option value="">Everyone</option>${names.map(n => `<option ${n === v.who ? 'selected' : ''}>${esc(n)}</option>`).join('')}</select>
      <select id="fc-days">${[[1, 'Today and yesterday'], [7, 'Last 7 days'], [30, 'Last 30 days'], [90, 'Last 90 days']].map(([d, t]) => `<option value="${d}" ${d === v.days ? 'selected' : ''}>${t}</option>`).join('')}</select>
      ${v.show === 'check' && shown.length ? `<button type="button" class="op-only" id="fc-all" title="Confirm every face shown here is who GAZE says">✓ All ${shown.length} are right</button>` : ''}</div>
    <p class="muted" style="margin-top:0">Every face GAZE found in alerts. <b>✓ Right</b> adds the face to that person, so GAZE knows them better; <b>✎ Wrong?</b> says who it really is (or nobody you know), and GAZE won't make that mistake again. <b>? Unknown — discard</b> ignores a face you can't tell (or a bad picture) and takes it off this list. Click a face to open its alert.</p>
    ${shown.length ? '' : `<div class="hint">${v.show === 'check' ? 'Nothing to check — every named face here has been confirmed.' : 'No faces for these choices.'}</div>`}
    <div class="fc-grid">${shown.slice(0, 600).map((f, i) => `<div class="fc ${f.confirmed ? 'fc-done' : ''}" data-i="${i}">
        <a href="#alerts?open=${enc(f.camera)}~${enc(f.event)}" title="Open the alert"><img src="${esc(f.picture)}" alt="" loading="lazy"></a>
        <b>${f.name ? esc(f.name) : '<span class="muted">Not named</span>'}</b>
        <div class="muted small">${esc(f.camera_name)} · ${esc(fmtAgo(f.time))}</div>
        <div class="row op-only">${f.name && !f.confirmed ? '<button type="button" class="small fc-ok">✓ Right</button>' : f.confirmed ? '<span class="muted small">✓ confirmed</span>' : ''}
          <select class="small fc-fix"><option value="">${f.name ? '✎ Wrong?' : 'Who is this?'}</option>${people.filter(p => p.name !== f.name).map(p => `<option value="${esc(p.id)}">${f.name ? "It's " : ''}${esc(p.name)}</option>`).join('')}<option value="+">New person…</option>${f.name ? '<option value="none">Not anyone I know</option>' : ''}</select><button type="button" class="small danger fc-unk" title="I don\u2019t know who this is (or it\u2019s a bad picture): ignore it and remove it from this list">? Unknown — discard</button></div></div>`).join('')}</div>
    ${shown.length > 600 ? `<div class="hint">Showing the newest 600 of ${shown.length}: choose fewer days or one person to see the rest.</div>` : ''}</div>`;
  $('fc-show').value = v.show;
  const redraw = () => renderFaces(body);
  $('fc-show').onchange = () => { v.show = val('fc-show'); store.set('faces-show', v.show); redraw(); };
  $('fc-who').onchange = () => { v.who = val('fc-who'); store.set('faces-who', v.who); redraw(); };
  $('fc-days').onchange = () => { v.days = +val('fc-days'); store.set('faces-days', v.days); redraw(); };
  const learn = (f, id) => api(`api/known/${enc(id)}/learn`, {method: 'POST', json: {camera: f.camera, event: f.event, face: f.face}});
  const idOf = (name) => (people.find(p => p.name === name) || {}).id;
  body.querySelectorAll('.fc').forEach(el => {
    const f = shown[+el.dataset.i];
    const ok = el.querySelector('.fc-ok');
    if (ok) ok.onclick = async () => {
      const id = idOf(f.name); if (!id) { toast(`${f.name} isn't in People & vehicles any more`, true); return; }
      try { await learn(f, id); f.confirmed = true; el.classList.add('fc-done'); ok.outerHTML = '<span class="muted small">✓ confirmed</span>'; if (v.show === 'check') setTimeout(() => el.remove(), 400); }
      catch (e) { toast(e.message, true); }
    };
    el.querySelector('.fc-unk').onclick = async () => {
      try { await learn(f, 'discard'); el.remove(); const k = shown.indexOf(f); if (k >= 0) shown[k] = Object.assign(f, {confirmed: true}); }
      catch (e) { toast(e.message, true); }
    };
    el.querySelector('.fc-fix').onchange = async (ev) => {
      let id = ev.target.value; if (!id) return;
      if (id === '+') {
        const name = (prompt('Name of this person:') || '').trim(); if (!name) { ev.target.value = ''; return; }
        try { id = (await api('api/known', {method: 'POST', json: {kind: 'person', name}})).id; } catch (e) { toast(e.message, true); return; }
      }
      try { const r = await learn(f, id); toast(r.message); await loadKnownPeople().catch(() => {}); redraw(); } catch (e) { toast(e.message, true); }
    };
  });
  const all1 = $('fc-all');
  if (all1) all1.onclick = async () => {
    if (!confirm(`Confirm all ${shown.length} faces shown are who GAZE says? Each is added to that person's faces.`)) return;
    all1.disabled = true; let n = 0;
    for (const f of shown) { const id = idOf(f.name); if (!id) continue; try { await learn(f, id); n++; all1.textContent = `✓ ${n} of ${shown.length}…`; } catch (_) {} }
    toast(`Saved — ${n} face${n === 1 ? '' : 's'} confirmed`); redraw();
  };
}

// ---------- Settings → Learned states (admin) ----------
// Teach GAZE what a camera sees: "Garage door: open / closed". See states.rs.
async function renderStates(body) {
  const list = await api('api/states').catch(() => []);
  const cams = (status && status.cameras) || [];
  const camName = (id) => { const c = cams.find(x => x.id === id); return c ? c.name : 'removed camera'; };
  const admin = isAdmin();
  // The answer, when it was last looked at and how long that took.
  const stNow = (st) => {
    const c = st.current || {};
    if (!st.ready) return `<span class="tag">Needs two states with examples</span>`;
    const badge = c.label ? `<b class="ok">${esc(c.label)}</b> <span class="muted small">since ${fmtDate(c.since)} · ${Math.round((c.score || 0) * 100)}% alike</span>`
      : `<span class="muted small">${esc(c.note || 'Looking…')}</span>`;
    const secs = c.checked ? Math.max(0, Math.round((Date.now() - new Date(c.checked)) / 1000)) : null;
    const when = secs === null ? 'Not checked yet' : `Checked ${secs < 60 ? secs + ' s ago' : cardAgo(c.checked)} (${fmtTime(c.checked)})`;
    const how = c.checked && c.took_ms ? ` · took ${(c.took_ms / 1000).toFixed(1)} s · ${c.hd ? 'full-quality picture' : 'analysis picture'}` : '';
    return `${badge}${c.label && c.note ? ` <span class="muted small">· ${esc(c.note)}</span>` : ''}<div class="muted small">${when}${how}</div>`;
  };
  const card = (st) => {
    return `<div class="card st-card" data-id="${esc(st.id)}"><h2>${esc(st.name)} <span class="muted small">· ${esc(camName(st.camera))}</span></h2>
      <div class="row" style="margin-bottom:8px;align-items:flex-start"><div class="st-now" style="flex:1">${stNow(st)}</div>${st.ready ? `<button type="button" class="small st-check" title="Look at the camera now and show the answer">↻ Check now</button>` : ''}</div>
      ${st.labels.map(l => `<div class="st-label"><b>${esc(l.name)}</b> <span class="muted small">${l.examples.length} example${l.examples.length === 1 ? '' : 's'}</span>
        <div class="st-ex">${l.examples.map(f => `<span class="st-thumb"><img src="api/states/${enc(st.id)}/examples/${enc(f)}" alt="">${admin ? `<button type="button" class="st-x" data-f="${esc(f)}" title="Remove this example">×</button>` : ''}</span>`).join('')}
          ${admin ? `<button type="button" class="small st-add" data-l="${esc(l.name)}">＋ Add example now</button>` : ''}</div></div>`).join('')}
      ${admin ? `<div class="row" style="margin-top:8px"><input type="text" class="st-newl" maxlength="40" placeholder="Another state, e.g. “ajar”" style="width:220px"><button type="button" class="small st-addnew">＋ Add example now</button></div>
      <details class="st-set"><summary>Settings</summary><div class="form" style="margin-top:8px">
        <label>Name</label><div><input type="text" class="st-name" maxlength="40" value="${esc(st.name)}"></div>
        <label>Look every${tip('How often GAZE compares the camera’s picture with your examples.')}</label><div class="row"><input type="number" class="st-int" min="2" max="3600" value="${st.interval_secs}" style="width:90px"><span class="muted">seconds</span></div>
        <span></span><div><label class="check"><input type="checkbox" class="st-not" ${st.notify ? 'checked' : ''}> Notify me when it changes${tip('Uses the notification settings (phone and/or email). Sent when it changes from one state to another.')}</label></div>
        <label>Area${tip('The piece of the picture that matters. A small area (just the garage door) tells states apart much more reliably than the whole picture; a small area is cut from the camera\u2019s full-quality main stream so it stays sharp. Changing it removes the examples, because they were of another piece.')}</label><div><button type="button" class="small st-area">${st.region ? 'Change the area' : 'Choose an area'}</button> <span class="muted small">${st.region ? 'a piece of the picture' : 'the whole picture'}</span><div class="st-pick" hidden></div></div>
      </div><div class="actions"><button type="button" class="primary st-save">Save</button><button type="button" class="danger st-del">Delete</button></div></details>` : ''}
    </div>`;
  };
  body.innerHTML = `<div class="card"><h2>Learned states${tip('Show GAZE a few pictures of each state and it tells them apart by itself. It uses the same picture model as search by description (420 MB, downloaded once), runs on this computer and never affects recording.')}</h2>
    <p class="muted" style="margin-top:0">Teach GAZE what a camera is looking at: <b>garage door</b> open or closed, <b>bin</b> out or in, <b>gate</b>, a <b>light</b> on or off. Make one, then press <b>Add example</b> while the scene is in each state — three or four examples per state is plenty, taken in different light. The answer shows here, goes to Home Assistant (MQTT) and can notify you when it changes.</p>
    ${admin ? `<div class="form">
      <label for="st-cam">Camera</label><div><select id="st-cam">${cams.map(c => `<option value="${esc(c.id)}">${esc(c.name)}</option>`).join('')}</select></div>
      <label for="st-nm">What to watch</label><div><input type="text" id="st-nm" maxlength="40" placeholder="Garage door"></div>
      <label for="st-ls">Its states</label><div><input type="text" id="st-ls" placeholder="open, closed"><div class="hint">Separate with commas; you can add more later.</div></div>
    </div><div class="actions"><button type="button" class="primary" id="st-new">Create</button></div>` : '<p class="muted">Only an admin can change these.</p>'}</div>
    ${list.map(card).join('') || '<div class="card muted">Nothing learned yet.</div>'}`;
  const again = () => renderStates(body);
  if (admin) $('st-new').onclick = async () => {
    const labels = val('st-ls').split(',').map(x => x.trim()).filter(Boolean);
    try { await api('api/states', {method: 'POST', json: {camera: val('st-cam'), name: val('st-nm'), labels}}); toast('Created — now add an example of each state'); again(); } catch (e) { toast(e.message, true); }
  };
  // Keep the answers and "checked … ago" up to date while the page is open.
  const live = async () => {
    if (!body.isConnected || !body.querySelector('.st-card')) return;
    if (!document.hidden) {
      const now = await api('api/states').catch(() => null);
      (now || []).forEach(st => { const el = body.querySelector(`.st-card[data-id="${CSS.escape(st.id)}"] .st-now`); if (el && !el.dataset.busy) el.innerHTML = stNow(st); });
    }
    setTimeout(live, 5000);
  };
  setTimeout(live, 5000);
  body.querySelectorAll('.st-card').forEach(el => {
    const id = el.dataset.id, st = list.find(x => x.id === id);
    const chk1 = el.querySelector('.st-check');
    if (chk1) chk1.onclick = async () => {
      const box = el.querySelector('.st-now'); chk1.disabled = true; box.dataset.busy = '1'; chk1.textContent = 'Checking…';
      try { const r = await api(`api/states/${enc(id)}/check`, {method: 'POST'}); box.innerHTML = stNow(r); } catch (e) { toast(e.message, true); }
      finally { delete box.dataset.busy; chk1.disabled = false; chk1.textContent = '↻ Check now'; }
    };
    const addEx = async (label) => { if (!label.trim()) return toast('Name the state first', true); try { await api(`api/states/${enc(id)}/examples`, {method: 'POST', json: {label}}); toast('Example added'); again(); } catch (e) { toast(e.message, true); } };
    el.querySelectorAll('.st-add').forEach(b => b.onclick = () => addEx(b.dataset.l));
    const an = el.querySelector('.st-addnew'); if (an) an.onclick = () => addEx(el.querySelector('.st-newl').value);
    el.querySelectorAll('.st-x').forEach(b => b.onclick = async () => { try { await api(`api/states/${enc(id)}/examples/${enc(b.dataset.f)}`, {method: 'DELETE'}); again(); } catch (e) { toast(e.message, true); } });
    const del = el.querySelector('.st-del'); if (!del) return;
    del.onclick = async () => { if (confirm(`Forget “${st.name}” and all its examples?`)) { try { await api(`api/states/${enc(id)}`, {method: 'DELETE'}); again(); } catch (e) { toast(e.message, true); } } };
    let region = st.region;
    let areaChanged = false;
    el.querySelector('.st-area').onclick = () => {
      const box = el.querySelector('.st-pick'); box.hidden = false;
      box.innerHTML = `<div class="st-snap"><img src="snapshot/${enc(st.camera)}?t=${Date.now()}" alt=""><div class="st-rect" hidden></div></div><div class="hint">Drag over the part of the picture that matters. <button type="button" class="small st-whole">Use the whole picture</button></div>`;
      const snap = box.querySelector('.st-snap'), rect = box.querySelector('.st-rect');
      const show = () => { if (!region) { rect.hidden = true; return; } rect.hidden = false; Object.assign(rect.style, {left: region[0] * 100 + '%', top: region[1] * 100 + '%', width: region[2] * 100 + '%', height: region[3] * 100 + '%'}); };
      show();
      let start = null;
      const pt = (e) => { const r = snap.getBoundingClientRect(); return [Math.min(1, Math.max(0, (e.clientX - r.left) / r.width)), Math.min(1, Math.max(0, (e.clientY - r.top) / r.height))]; };
      snap.onpointerdown = (e) => { e.preventDefault(); snap.setPointerCapture(e.pointerId); start = pt(e); };
      snap.onpointermove = (e) => { if (!start) return; const q = pt(e); region = [Math.min(start[0], q[0]), Math.min(start[1], q[1]), Math.abs(q[0] - start[0]), Math.abs(q[1] - start[1])]; areaChanged = true; show(); };
      snap.onpointerup = () => { start = null; if (region && (region[2] < 0.03 || region[3] < 0.03)) { region = st.region; areaChanged = false; show(); } };
      box.querySelector('.st-whole').onclick = () => { region = null; areaChanged = true; show(); };
    };
    el.querySelector('.st-save').onclick = async () => {
      if (areaChanged && String(region) !== String(st.region) && st.labels.some(l => l.examples.length) && !confirm('Changing the area removes the examples (they were of another piece of the picture). Continue?')) return;
      try { await api(`api/states/${enc(id)}`, {method: 'PUT', json: {name: el.querySelector('.st-name').value, region, interval_secs: Math.round(+el.querySelector('.st-int').value) || 10, notify: el.querySelector('.st-not').checked}}); toast('Saved'); again(); } catch (e) { toast(e.message, true); }
    };
  });
}

// ---------- Settings → Parcels (package delivery) ----------
// "a full minute", "2 minutes", "45 seconds".
const secsWords = (x) => x === 60 ? 'a full minute' : x % 60 === 0 ? `${x / 60} minutes` : `${x} seconds`;
function renderParcels(body) {
  body.innerHTML = '<div id="pkg-sec"></div>';
  packageSection($('pkg-sec'));
}
// Was on each camera's AI tab, then under Learned states. Per camera: a painted spot (where parcels are
// left) and a switch; the settings are the camera's `detect.packages` and
// `detect.package_mask`, unchanged. See detect.rs.
let pkgCam = null;
function packageSection(box) {
  if (!box) return;
  const admin = isAdmin(), cfgs = cameraCfgs;
  if (!cfgs.length) { box.innerHTML = ''; return; }
  if (!cfgs.some(c => c.id === pkgCam)) pkgCam = (cfgs.find(c => c.detect.packages) || cfgs[0]).id;
  const cur = cfgs.find(c => c.id === pkgCam);
  const on = (c) => c.detect.packages && decodeMask(c.detect.package_mask).some(x => x);
  const chips = cfgs.map(c => `<button type="button" class="pkg-chip ${c.id === pkgCam ? 'sel' : ''} ${on(c) ? 'on' : ''}" data-id="${esc(c.id)}" title="${on(c) ? 'Watching for parcels' : 'Not watching for parcels'}">${on(c) ? '📦' : '○'} ${esc(c.name)}</button>`).join('');
  box.innerHTML = `<div class="card pkg-card"><h2>📦 Package delivery${tip('GAZE compares one spot of the picture before and after each visit. Nothing is learned in advance: it only needs the spot painted. Switched on per camera.')}</h2>
    <p class="muted" style="margin-top:0">Get told when a <b>parcel is left or taken</b>. Pick a camera, paint the spot where parcels are left (the doorstep or porch — just that spot) and switch it on.</p>
    <ol class="pkg-how muted small"><li>After each visit, GAZE compares that spot with how it looked before.</li><li>Something new there for ${secsWords(cur.detect.package_left_seconds || 60)}: <b>parcel left</b>. Something gone: <b>parcel taken</b>.</li><li>Taught what the spot looks like <b>empty</b>, GAZE only counts a change from empty to something (or back) — and not a person, cat or bird that stays there.</li><li>The alert has the before and after pictures.</li></ol>
    <div class="pkg-chips">${chips}</div>
    <div class="pkg-edit"><label class="check"><input type="checkbox" id="pk-on" ${cur.detect.packages ? 'checked' : ''} ${admin ? '' : 'disabled'}> Notice parcels delivered or picked up on <b>${esc(cur.name)}</b></label>
      <div class="surface" id="d-pkg-area" style="aspect-ratio:16/9;max-width:560px;touch-action:none;cursor:crosshair;margin-top:6px">
        <img alt="" id="d-pkg-img" style="object-fit:fill"><div class="msg">Connecting…</div>
        <canvas id="d-pkg-grid" width="160" height="90" style="position:absolute;inset:0;width:100%;height:100%;image-rendering:pixelated"></canvas></div>
      ${admin ? `<div class="row mask-tools" style="margin-top:6px">
        <div class="seg" id="d-pkg-tool"><button type="button" class="small on" data-v="paint">🖌 Paint</button><button type="button" class="small" data-v="erase">⌫ Erase</button></div>
        <label class="muted small" style="margin:0">Brush <select id="d-pkg-brush" class="small"><option value="1">Fine</option><option value="3">Small</option><option value="7" selected>Medium</option><option value="15">Large</option></select></label>
        <button type="button" class="small" id="d-pkg-clear">Clear</button></div>` : '<div class="hint">Only an admin can change this.</div>'}
      <div class="form" style="margin-top:12px">
        <label for="pk-left">Delivered after${tip('How long something new must stay on the spot, once the visit is over, before it counts as a parcel left. Longer: fewer false alarms from things set down for a moment; shorter: you are told sooner.')}</label><div class="row"><input type="number" id="pk-left" min="5" max="1800" value="${cur.detect.package_left_seconds || 60}" style="width:90px" ${admin ? '' : 'disabled'}><span class="muted">seconds standing still</span></div>
        <label for="pk-taken">Picked up after${tip('How long the spot must stay empty before the parcel counts as taken. Used when GAZE has been shown what the spot looks like empty (below); otherwise the time above is used.')}</label><div class="row"><input type="number" id="pk-taken" min="5" max="1800" value="${cur.detect.package_taken_seconds || 60}" style="width:90px" ${admin ? '' : 'disabled'}><span class="muted">seconds gone</span></div>
      </div>
      <div class="hint" id="pk-hint">The alert stays open while GAZE waits. Needs motion detection on for the camera.</div>
      ${admin ? '<div class="actions"><button type="button" class="primary" id="pk-save">Save</button></div>' : ''}
      <h3 style="margin-top:14px">What it looks like empty${tip('Teach GAZE the spot with nothing on it: the bare doorstep in the morning, at night, in the rain, with the lights on. A change only counts when the spot goes from empty to not-empty (parcel left) or the other way (taken). Several pictures in different light work best — an empty spot is far easier to show than every kind of parcel.')}</h3>
      <div class="muted small">Add a few pictures of the spot with <b>nothing</b> on it, in different light. Then shadows, rain or changing sun are never taken for a parcel, and a parcel is told from a person walking through, a cat at its bowl or a bird sitting there (anything GAZE sees as a person or animal in the spot, still there when the alert ends, is ignored).</div>
      <div class="st-ex" id="pk-empty"></div></div></div>`;
  pkgCells = decodeMask(cur.detect.package_mask);
  if (pkgUnbind) { pkgUnbind(); pkgUnbind = null; }
  const img = $('d-pkg-img'), m = $('d-pkg-area').querySelector('.msg');
  img.onload = () => { m.hidden = true; };
  pkgUnbind = Live.bind(img, cur.id, 'sub');
  const draw = () => { const g = $('d-pkg-grid'); if (g) { const x = g.getContext('2d'); x.clearRect(0, 0, g.width, g.height); const [r, gg, b] = [255, 176, 32]; x.fillStyle = `rgba(${r}, ${gg}, ${b}, 0.47)`; pkgCells.forEach((v, i) => { if (v) x.fillRect(i % MASK_W, Math.floor(i / MASK_W), 1, 1); }); } };
  if (admin) {
    const paint = wirePainter({cv: $('d-pkg-grid'), cells: () => pkgCells, rgba: [255, 176, 32, 120], tools: $('d-pkg-tool'), brush: $('d-pkg-brush'), brushKey: 'pkgBrush', brushDefault: '7',
      changed: () => { if (pkgCells.some(x => x)) $('pk-on').checked = true; }});
    $('d-pkg-clear').onclick = () => { pkgCells.fill(false); paint(); };
    $('pk-save').onclick = async () => {
      const wanted = chk('pk-on');
      if (wanted && !pkgCells.some(x => x)) return toast('Paint the spot where parcels are left first', true);
      try {
        await api(`api/cameras/${enc(cur.id)}?move_recordings=false`, {method: 'PUT', json: {...cur, detect: {...cur.detect, packages: wanted, package_mask: encodeCells(pkgCells), package_left_seconds: Math.min(1800, Math.max(5, Math.round(num('pk-left')) || 60)), package_taken_seconds: Math.min(1800, Math.max(5, Math.round(num('pk-taken')) || 60))}}});
        toast(wanted ? 'Watching for parcels on ' + cur.name : 'Package delivery is off for ' + cur.name);
        await loadSettings(); await refreshStatus(); packageSection(box);
      } catch (e) { toast(e.message, true); }
    };
  } else draw();
  const paintEmpty = async () => {
    const el = $('pk-empty'); if (!el) return;
    let files = []; try { files = await api(`api/cameras/${enc(cur.id)}/package-empty`); } catch (e) {}
    el.innerHTML = files.map(f => `<span class="st-thumb"><img src="api/cameras/${enc(cur.id)}/package-empty/${enc(f)}" alt="Empty spot">${admin ? `<button type="button" class="st-x" data-f="${esc(f)}" title="Remove this picture">×</button>` : ''}</span>`).join('')
      + (admin ? `<button type="button" class="small" id="pk-empty-add">＋ Add a picture of it empty now</button>` : '')
      + `<span class="muted small">${files.length ? files.length + ' picture' + (files.length === 1 ? '' : 's') : 'None yet: parcels are found by comparing before and after each visit.'}</span>`;
    el.querySelectorAll('.st-x').forEach(x => x.onclick = async () => { try { await api(`api/cameras/${enc(cur.id)}/package-empty/${enc(x.dataset.f)}`, {method: 'DELETE'}); paintEmpty(); } catch (e) { toast(e.message, true); } });
    const add = $('pk-empty-add');
    if (add) add.onclick = async () => { add.disabled = true; try { await api(`api/cameras/${enc(cur.id)}/package-empty`, {method: 'POST', json: {}}); toast('Saved — make sure nothing is on the spot when you add more'); paintEmpty(); } catch (e) { toast(e.message, true); add.disabled = false; } };
  };
  paintEmpty();
  box.querySelectorAll('.pkg-chip').forEach(b => b.onclick = () => { pkgCam = b.dataset.id; packageSection(box); });
}

async function renderKnown(body) {
  const [list, inbox, seen] = await Promise.all([api('api/known').catch(() => []), api('api/known-inbox').catch(() => ({faces: [], plates: []})), api('api/known-seen').catch(() => ({}))]);
  const a = settings.ai;
  const people = list.filter(k => k.kind === 'person'), vehicles = list.filter(k => k.kind === 'vehicle');
  const pick = (kind, i) => `<select class="ib-who" data-kind="${kind}" data-i="${i}"><option value="">${kind === 'face' ? 'Who is this?' : 'Whose vehicle?'}</option>${(kind === 'face' ? people : vehicles).map(k => `<option value="${esc(k.id)}">${esc(k.name)}</option>`).join('')}<option value="+">${kind === 'face' ? 'New person…' : 'New vehicle…'}</option></select>`;
  const inboxCard = `<div class="card"><h2>New faces &amp; number plates <span class="muted small">${inbox.faces.length + inbox.plates.length ? `(${inbox.faces.length + inbox.plates.length})` : ''}</span></h2>
    <p class="muted" style="margin-top:0">Faces GAZE couldn't name and number plates of no known vehicle, from the last 30 days. The same person seen in several alerts is shown once. Choose who it is and GAZE names all those alerts and learns the face; or hide passers-by.</p>
    ${inbox.faces.length + inbox.plates.length ? '' : `<div class="hint">${a.faces || a.plates ? 'Nothing new. New faces and plates appear here as alerts come in.' : 'Turn on faces and/or number plates below first.'}</div>`}
    <div class="ib-grid">${inbox.faces.map((g, i) => `<div class="ib"><img src="${esc(g.picture)}" alt=""><div class="muted small">${g.count} alert${g.count === 1 ? '' : 's'} · ${fmtAgo(g.last)}</div>${pick('face', i)}<button type="button" class="small ib-hide" data-kind="face" data-i="${i}">Hide</button></div>`).join('')}
    ${inbox.plates.map((g, i) => `<div class="ib">${g.picture ? `<img src="${esc(g.picture)}" alt="" class="wide">` : ''}<span class="plate">${esc(g.plate)}</span><div class="muted small">${g.count} alert${g.count === 1 ? '' : 's'} · ${fmtAgo(g.last)}</div>${pick('plate', i)}<button type="button" class="small ib-hide" data-kind="plate" data-i="${i}">Hide</button></div>`).join('')}</div></div>`;
  body.innerHTML = `<div class="card"><h2>People &amp; vehicles</h2>
    <p class="muted" style="margin-top:0">Teach GAZE who and what it sees. Alerts then say “Recognized Mum” or “Plate ABC123 — Dad's car”, and you can search for them. Everything runs on this computer.</p>
    <div class="form">
      <span></span><div><label class="check"><input type="checkbox" id="k-faces" ${a.faces ? 'checked' : ''}> Look for faces in alerts and name the people below${tip('Runs on this computer (about 40 MB downloaded once; nothing is sent anywhere). Faces need to be fairly large and facing the camera, so it works best on door and entrance cameras. Example: alerts say “Recognized Sam”, and you can filter alerts by person.')}</label>
        <div class="hint">Works best on door and entrance cameras, where faces are close.</div></div>
      <span></span><div><label class="check"><input type="checkbox" id="k-plates" ${a.plates ? 'checked' : ''}> Read number plates of vehicles in alerts${tip('Runs on this computer (about 10 MB downloaded once). The plate must be readable in the full-quality video, so it suits a driveway or gate camera. Name a plate (e.g. “Sam’s car”) and alerts say whose car arrived.')}</label>
        <div class="hint">The plate must be readable in the full-quality video.</div></div>
    </div><div class="actions"><button type="button" class="primary" id="k-save-ai">Save</button></div></div>
    ${inboxCard}
    <div class="card"><div class="row" style="margin-bottom:8px"><h2 style="margin:0;flex:1">Known people and vehicles</h2>
      <button type="button" id="k-add-person">＋ Person</button><button type="button" id="k-add-vehicle">＋ Vehicle</button></div>
      ${list.length ? '' : '<div class="hint">Nobody yet. Add a person and upload a few clear photos of their face, or a vehicle with its number plate — or name faces straight from an alert (“Who is this?”).</div>'}
      <div class="known-grid">${list.map(k => `<div class="known" data-id="${esc(k.id)}">
        <div class="row"><b style="flex:1">${k.kind === 'person' ? '🧑' : '🚗'} ${esc(k.name)}</b><button type="button" class="small k-ren">Rename</button><button type="button" class="small danger k-del">Delete</button></div>
        <div class="k-photos">${k.photos.map(p => `<img src="api/known/${enc(k.id)}/photo/${enc(p)}" alt="">`).join('')}
          <label class="k-add btn small">＋ Photo<input type="file" accept="image/*" multiple hidden></label></div>
        <div class="hint">${k.kind === 'person' ? `${k.faces} face${k.faces === 1 ? '' : 's'} learned${k.faces < 3 ? ' — 3 or more clear photos work best' : ''}`
          : `Add photos of the vehicle: GAZE reads its plate from them.<br>Plates: <input type="text" class="k-plates" value="${esc(k.plates.join(', '))}" placeholder="ABC123, …" style="width:180px"> <button type="button" class="small k-psave">Save</button>${k.looks ? ` · ${k.looks} look${k.looks === 1 ? '' : 's'} learned` : ''}`}</div>
        ${k.kind === 'person' && (seen[k.name] || []).length ? `<details class="k-seen"><summary>Recognised as ${esc(k.name)} in alerts (${seen[k.name].length}${seen[k.name].length >= 30 ? '+' : ''}, last 30 days) — check for mistakes</summary>
          <div class="k-seen-grid">${seen[k.name].map((f, i) => `<div class="k-seen-f" data-i="${i}"><img src="${esc(f.picture)}" alt="" loading="lazy" title="${esc(fmtDate(f.time))}"><div class="muted small">${esc(fmtAgo(f.time))}</div>
            <select class="k-fix op-only"><option value="">✎ Wrong?</option>${people.filter(p => p.id !== k.id).map(p => `<option value="${esc(p.id)}">It's ${esc(p.name)}</option>`).join('')}<option value="+">New person…</option><option value="none">Not anyone I know</option></select></div>`).join('')}</div></details>` : ''}
      </div>`).join('')}</div></div>`;
  $('k-save-ai').onclick = async () => { await saveSettings({ai: {...settings.ai, api_key: '', faces: chk('k-faces'), plates: chk('k-plates')}}, 'Saved'); };
  const add = async (kind) => {
    const name = (prompt(kind === 'person' ? 'Name of the person:' : 'Name of the vehicle (e.g. Dad’s car):') || '').trim(); if (!name) return;
    const plates = kind === 'vehicle' ? (prompt('Number plate (optional):') || '').split(',').map(x => x.trim()).filter(Boolean) : [];
    try { await api('api/known', {method: 'POST', json: {kind, name, plates}}); renderKnown(body); } catch (e) { toast(e.message, true); }
  };
  // New faces & plates: assign or hide.
  body.querySelectorAll('.ib-who').forEach(sel => sel.onchange = async () => {
    let id = sel.value; if (!id) return;
    const face = sel.dataset.kind === 'face', g = (face ? inbox.faces : inbox.plates)[+sel.dataset.i];
    if (id === '+') {
      const name = (prompt(face ? 'Name of this person:' : 'Name of the vehicle (e.g. Dad’s car):') || '').trim();
      if (!name) { sel.value = ''; return; }
      try { id = (await api('api/known', {method: 'POST', json: {kind: face ? 'person' : 'vehicle', name, plates: []}})).id; } catch (e) { toast(e.message, true); return; }
    }
    try {
      const r = await api('api/known-inbox/assign', {method: 'POST', json: face ? {known: id, members: g.members} : {known: id, plate: g.plate}});
      toast(r.message); renderKnown(body);
    } catch (e) { toast(e.message, true); }
  });
  body.querySelectorAll('.ib-hide').forEach(b => b.onclick = async () => {
    const face = b.dataset.kind === 'face', g = (face ? inbox.faces : inbox.plates)[+b.dataset.i];
    try { await api('api/known-inbox/dismiss', {method: 'POST', json: face ? {members: g.members} : {plate: g.plate}}); renderKnown(body); } catch (e) { toast(e.message, true); }
  });
  $('k-add-person').onclick = () => add('person');
  $('k-add-vehicle').onclick = () => add('vehicle');
  // A face wrongly taken for this person: name it right (or "not anyone I
  // know"); GAZE stops taking that face for them.
  body.querySelectorAll('.known').forEach(el => {
    const k = list.find(x => x.id === el.dataset.id);
    el.querySelectorAll('.k-seen-f').forEach(tile => {
      const sel = tile.querySelector('.k-fix'), f = seen[k.name][+tile.dataset.i];
      sel.onchange = async () => {
        let to = sel.value; if (!to) return;
        if (to === '+') {
          const name = (prompt('Name of this person:') || '').trim(); if (!name) { sel.value = ''; return; }
          try { to = (await api('api/known', {method: 'POST', json: {kind: 'person', name}})).id; } catch (e) { toast(e.message, true); sel.value = ''; return; }
        }
        try {
          const r = await api(`api/known/${enc(to)}/learn`, {method: 'POST', json: {camera: f.camera, event: f.event, face: f.face}});
          toast(r.message);
          const d = el.querySelector('.k-seen'); const open = d && d.open;
          await renderKnown(body);
          // Keep this person's list open to carry on checking.
          const again = body.querySelector(`.known[data-id="${CSS.escape(k.id)}"] .k-seen`); if (again && open) again.open = true;
        } catch (e) { toast(e.message, true); sel.value = ''; }
      };
    });
  });
  body.querySelectorAll('.known').forEach(el => {
    const id = el.dataset.id;
    el.querySelector('.k-del').onclick = async () => { if (confirm('Forget this ' + (el.querySelector('b').textContent.trim()) + '?')) { await api(`api/known/${enc(id)}`, {method: 'DELETE'}).catch(e => toast(e.message, true)); renderKnown(body); } };
    el.querySelector('.k-ren').onclick = async () => { const n = prompt('New name:'); if (n) { await api(`api/known/${enc(id)}`, {method: 'PUT', json: {name: n}}).catch(e => toast(e.message, true)); renderKnown(body); } };
    const ps = el.querySelector('.k-psave');
    if (ps) ps.onclick = async () => { await api(`api/known/${enc(id)}`, {method: 'PUT', json: {plates: el.querySelector('.k-plates').value.split(',').map(x => x.trim()).filter(Boolean)}}).then(() => toast('Plates saved')).catch(e => toast(e.message, true)); };
    el.querySelector('.k-add input').onchange = async (e) => {
      for (const f of e.target.files) {
        toast('Learning from ' + f.name + '… (the first time downloads the models)');
        try {
          const jpg = await photoToJpeg(f);
          const r = await fetch(`api/known/${enc(id)}/photo`, {method: 'POST', headers: {'Content-Type': 'image/jpeg'}, body: jpg});
          const j = await r.json(); if (!r.ok) throw new Error(j.error || r.statusText);
          toast(j.message);
        } catch (err) { toast(`${f.name}: ${err.message}`, true); }
      }
      renderKnown(body);
    };
  });
}

// ---------- Heat map page (heatmap.rs) ----------
// Where motion and recognised objects happen on each camera, to review like the
// alerts. GAZE logs every look of the motion detector (before ignore areas apply)
// and of the AI (everything it recognises, wanted or not). The grid is coarse,
// so it is smoothed here when drawn: blurred a little as numbers, scaled up with
// smoothing, and given a soft colour ramp.
const HEAT_KINDS = [['motion', 'Motion', 'Everything that moved.'],
  ['unexplained', 'Unexplained motion', 'Movement in which the AI never found a person, vehicle, animal or anything else: usually branches, flags, shadows or reflections. These are the places to paint as ignore areas to avoid motion alerts. (Tick "Include areas ignored in the Motion settings" to see the ones you have already painted.)'],
  ['objects', 'Everything the AI sees', 'People, vehicles, cats and dogs the AI recognised, whether or not they raise an alert.'],
  ['people', 'People', ''], ['vehicles', 'Vehicles', 'Cars, trucks, buses, motorbikes and bicycles.'], ['pets', 'Cats and dogs', 'Cats and dogs together.']];
const HEAT_SIZES = [['s', 'Small', 240], ['m', 'Medium', 340], ['l', 'Large', 520]];
const HEAT_KIND_OK = (k) => HEAT_KINDS.some(x => x[0] === k);
const heat = {days: +store.get('heat-days', 7) || 7, kind: HEAT_KIND_OK(store.get('heat-kind', 'motion')) ? store.get('heat-kind', 'motion') : 'motion', data: null, cam: null, timer: null,
  mask: store.get('heat-mask', true),                 // outline the ignore areas on the pictures
  incl: store.get('heat-incl', false),                // count what happened inside the ignore areas too
  size: store.get('heat-size', 'm'), op: +store.get('heat-op', 85) || 85,
  off: new Set(store.get('heat-off', []))};            // cameras switched off on this page
function stopHeat() { clearTimeout(heat.timer); heat.timer = null; }
async function showHeat(camId) {
  heat.cam = camId;
  stopHeat();
  await loadHeat();
}
async function loadHeat() {
  const root = $('heat-root'); if (!root) return;
  if (!heat.data) root.innerHTML = '<div class="card muted">Loading…</div>';
  try { heat.data = await api(`api/heatmaps?days=${heat.days}&kind=${enc(heat.kind)}&include_ignored=${heat.incl}${heat.cam ? `&camera=${enc(heat.cam)}` : ''}`); }
  catch (e) { root.innerHTML = `<div class="card errc">${esc(e.message)}</div>`; return; }
  if (page !== 'heat') return;
  renderHeat();
  // Newer data every few minutes while the page is open.
  heat.timer = setTimeout(loadHeat, 120000);
}
// A soft blur of the numbers: spreads each look to its neighbours so single cells don't stand out.
function heatSmooth(cells, cols, rows, passes = 2) {
  let a = Float32Array.from(cells);
  for (let p = 0; p < passes; p++) {
    const t = new Float32Array(a.length), o = new Float32Array(a.length);
    for (let y = 0; y < rows; y++) for (let x = 0; x < cols; x++) { const i = y * cols + x; t[i] = (a[i - (x > 0 ? 1 : 0)] + 2 * a[i] + a[i + (x < cols - 1 ? 1 : 0)]) / 4; }
    for (let y = 0; y < rows; y++) for (let x = 0; x < cols; x++) { const i = y * cols + x; o[i] = (t[i - (y > 0 ? cols : 0)] + 2 * t[i] + t[i + (y < rows - 1 ? cols : 0)]) / 4; }
    a = o;
  }
  return a;
}
function heatPalette() {
  const css = getComputedStyle(document.documentElement);
  return [1, 2, 3, 4, 5].map(n => { const c = css.getPropertyValue('--heat-' + n).trim() || '#888888'; const m = /^#?([0-9a-f]{6})$/i.exec(c); const v = m ? parseInt(m[1], 16) : 0x888888; return [v >> 16 & 255, v >> 8 & 255, v & 255]; });
}
function drawHeat(cv, h, kind) {
  const pal = heatPalette(), sm = heatSmooth(h.cells, h.cols, h.rows);
  // Full heat is the level the busiest 5% of places reach (of the smoothed numbers), so one very hot spot doesn't make the rest look cold.
  const nz = [...sm].filter(v => v > 0.01).sort((a, b) => a - b);
  const full = kind === 'unexplained' ? 700 : Math.max(nz.length ? nz[Math.floor((nz.length - 1) * 0.95)] : 1, 1);
  const small = document.createElement('canvas'); small.width = h.cols; small.height = h.rows;
  const sc = small.getContext('2d'), img = sc.createImageData(h.cols, h.rows);
  for (let i = 0; i < sm.length; i++) {
    const t = Math.sqrt(Math.min(sm[i] / full, 1));          // a gentle curve: faint places still show
    const k = t * (pal.length - 1), a = Math.min(Math.floor(k), pal.length - 2), f = k - a;
    const c = pal[a].map((v, n) => v + (pal[a + 1][n] - v) * f);
    img.data[i * 4] = c[0]; img.data[i * 4 + 1] = c[1]; img.data[i * 4 + 2] = c[2];
    img.data[i * 4 + 3] = sm[i] < 0.02 ? 0 : Math.round(255 * Math.min(0.9, 0.12 + 0.8 * t));
  }
  sc.putImageData(img, 0, 0);
  cv.width = 640; cv.height = 360;
  const ctx = cv.getContext('2d');
  ctx.clearRect(0, 0, cv.width, cv.height);
  ctx.imageSmoothingEnabled = true; ctx.imageSmoothingQuality = 'high';
  ctx.drawImage(small, 0, 0, cv.width, cv.height);   // bilinear scaling; the page's CSS blurs it a little more
}
// One camera open: its picture is as big as fits below the controls, so the page doesn't scroll
// (the details beside it scroll on their own if they are taller).
function fitHeatDetail() {
  const card = document.querySelector('#heat-root .heat-detail .heat-card'); if (!card) return;
  const side = document.querySelector('#heat-root .heat-side'), stage = card.querySelector('.heat-stage'), head = card.querySelector('.heat-head');
  card.style.width = ''; if (side) side.style.maxHeight = '';
  const top = stage.getBoundingClientRect().top + window.scrollY, reserve = 96;   // the key under it and the bar at the bottom
  const room = Math.max(160, window.innerHeight - top - reserve), wide = card.parentElement.clientWidth - (side ? side.offsetWidth + 14 : 0);
  card.style.width = Math.max(240, Math.min(wide, room * 16 / 9)) + 'px';
  if (side) side.style.maxHeight = (room + head.offsetHeight) + 'px';
}
window.addEventListener('resize', () => { if (page === 'heat') fitHeatDetail(); });
// The Alerts page for what the heat map shows: this camera, this kind of thing, the period chosen, and
// (for a bar) that hour of the day.
function heatToAlerts(camId, hour) {
  const k = heat.kind;
  const types = k === 'people' ? ['person'] : k === 'vehicles' ? ['vehicle'] : k === 'pets' ? ['dog', 'cat'] : k === 'objects' ? ['person', 'vehicle', 'dog', 'cat'] : k.startsWith('label:') ? [k.slice(6)] : [];   // motion: every kind
  const p2 = (n) => String(n).padStart(2, '0');
  // (A description search left over from before would hide most of them: it goes.)
  rec.describe = null; if ($('ds-q')) $('ds-q').value = ''; if ($('ds-clear')) $('ds-clear').hidden = true;
  rec.fromHeat = {camera: camId, hour};
  Object.assign(rec, {cameras: new Set([camId]), types: new Set(types), seen: '', who: '', backView: null, prevCameras: null, today: false,
    todFrom: hour == null ? '' : p2(hour) + ':00', todTo: hour == null ? '' : p2(hour) + ':59'});
  if (heat.days <= 1) { rec.from = last24From(); rec.last24 = true; }
  else { const f = new Date(); f.setHours(0, 0, 0, 0); rec.from = new Date(f.getTime() - (heat.days - 1) * 864e5); rec.last24 = false; }
  rec.to = endOfDay(new Date());
  keepAlertFilters = true;
  location.hash = '#alerts';
}
const heatHour = (h) => String(h).padStart(2, '0') + ':00';
// 24 bars, one per hour of the day, for the kind shown (the busiest one marked).
function heatHours(hourly, big, camId) {
  const mx = Math.max(1, ...hourly), peak = hourly.indexOf(Math.max(...hourly));
  // A bar with something in it can be clicked: the alerts of that hour of the day, for this camera and kind, open for review.
  const bars = hourly.map((v, h) => `<i class="${v && h === peak ? 'peak' : ''} ${v ? 'has' : ''}" ${v ? `data-h="${h}"` : ''} style="height:${v ? Math.max(4, Math.round(v / mx * 100)) : 0}%" title="${heatHour(h)}–${heatHour((h + 1) % 24)}: ${v.toLocaleString()}${v ? ' — click to review these alerts' : ''}"></i>`).join('');
  return `<div class="heat-hours ${big ? 'big' : ''}" data-cam="${esc(camId || '')}"><div class="hh-bars">${bars}</div><div class="hh-ax"><span>00</span><span>06</span><span>12</span><span>18</span><span>24</span></div></div>`;
}
function renderHeat() {
  const root = $('heat-root'), d = heat.data; if (!root || !d) return;
  const all = d.cameras, shown = all.filter(c => heat.cam || !heat.off.has(c.camera));
  const one = heat.kind.startsWith('label:') ? heat.kind.slice(6) : '';
  const kindBtn = ([k, t, tp]) => `<button type="button" class="${heat.kind === k ? 'on' : ''}" data-k="${k}" ${tp ? `title="${esc(tp)}"` : ''}>${esc(t)}</button>`;
  const kindInfo = one ? '' : (HEAT_KINDS.find(x => x[0] === heat.kind) || [])[2] || '';
  const kindName = one || (HEAT_KINDS.find(x => x[0] === heat.kind) || [, 'detections'])[1].toLowerCase();
  const total = shown.reduce((n, c) => n + c.heat.detections, 0), hours = Math.max(0, ...shown.map(c => c.heat.hours)), alerts = shown.reduce((n, c) => n + c.heat.alerts_used, 0);
  const anyIgn = all.some(c => c.has_ignore);
  const busiest = shown.slice().sort((a, b) => b.heat.detections - a.heat.detections)[0];
  const sparse = total < 300;
  const summary = total
    ? `<b>${total.toLocaleString()}</b> ${esc(kindName)} detection${total === 1 ? '' : 's'} on ${shown.length} camera${shown.length === 1 ? '' : 's'} over ${hours} hour${hours === 1 ? '' : 's'} with activity${alerts ? `, plus the pictures of ${alerts} older alert${alerts === 1 ? '' : 's'}` : ''}${shown.length > 1 && busiest && busiest.heat.detections ? ` · busiest: <b>${esc(busiest.name)}</b>` : ''}.${heat.incl || !anyIgn ? '' : ' Ignored areas are left out.'}`
    : 'Nothing logged for this yet.';
  const note = sparse && total ? ' <b>Not much data yet</b>: GAZE logs every movement and every recognised object from now on, so the picture gets smoother and more reliable after a few days.' : '';
  const size = (HEAT_SIZES.find(x => x[0] === heat.size) || HEAT_SIZES[1]);
  const camChips = !heat.cam && all.length > 1 ? `<div class="heat-row"><span class="heat-lab">Cameras</span><div class="heat-chips">${all.map(c => `<button type="button" class="heat-cam ${heat.off.has(c.camera) ? '' : 'on'}" data-cam="${esc(c.camera)}" title="Show or hide this camera">${esc(c.name)}</button>`).join('')}<button type="button" class="small" id="ht-allcams">All</button></div></div>` : '';
  const stat = (c) => {
    const h = c.heat, peak = h.hourly.indexOf(Math.max(...h.hourly)), pct = Math.round(h.ignored_share * 100);
    const chips = [`<span class="heat-stat"><b>${h.detections.toLocaleString()}</b> ${h.detections === 1 ? 'detection' : 'detections'}</span>`];
    if (h.detections) chips.push(`<span class="heat-stat">busiest <b>${heatHour(peak)}</b></span>`);
    if (c.has_ignore && pct > 0) chips.push(`<span class="heat-stat ign" title="${heat.incl ? 'This part of the heat is inside the areas painted as ignore in this camera’s Motion settings (counted, because “Include ignored areas” is ticked).' : 'This part of the heat was inside the areas painted as ignore in this camera’s Motion settings, and is left out. It is still logged: tick “Include areas ignored in the Motion settings” to see it.'}">${pct}% in ignored areas ${heat.incl ? '(included)' : '(left out)'}</span>`);
    return chips.join('');
  };
  const stage = (c) => `<div class="heat-stage ${heat.cam ? '' : 'openable'}" ${heat.cam ? '' : `data-open="${esc(c.camera)}" title="Click to open ${esc(c.name)}"`}><img alt="" src="live/${enc(c.camera)}/frame.jpg?t=${Date.now()}" data-err="hide"><canvas class="heat-cv" data-i="${esc(c.camera)}"></canvas>${heat.mask && c.has_ignore ? `<canvas class="heat-mask" width="${MASK_W}" height="${MASK_H}" data-m="${esc(c.camera)}"></canvas>` : ''}${c.heat.detections ? '' : `<div class="heat-empty">${c.heat.ignored_share > 0 && !heat.incl ? 'Everything logged here was inside an ignored area.<br>Tick “Include areas ignored in the Motion settings” to see it.' : 'Nothing logged for this yet.'}</div>`}</div>`;
  const actions = (c) => `${isAdmin() ? `<button type="button" class="small" data-ign="${esc(c.camera)}" title="Open this camera’s Motion settings to paint areas to ignore">Ignore areas…</button><button type="button" class="small" data-edit="${esc(c.camera)}" title="Open this camera’s settings">Edit camera</button>` : ''}`;
  const card = (c) => `<article class="heat-card ${c.heat.detections ? '' : 'quiet'}" data-cam="${esc(c.camera)}">
      <div class="heat-head"><b>${esc(c.name)}</b><span class="spacer"></span>${actions(c)}</div>
      ${stage(c)}
      <div class="heat-foot"><div class="heat-stats">${stat(c)}${c.heat.detections ? `<button type="button" class="small heat-review" data-cam="${esc(c.camera)}" title="Open the alerts behind this, to review them">Review alerts →</button>` : ''}</div>${c.heat.detections ? heatHours(c.heat.hourly, false, c.camera) : ''}</div>
    </article>`;
  const detail = (c) => {
    const h = c.heat, top = h.labels.slice(0, 10), mx = Math.max(1, ...h.counts);
    return `<div class="heat-detail"><article class="heat-card" data-cam="${esc(c.camera)}"><div class="heat-head"><b>${esc(c.name)}</b><span class="spacer"></span>${actions(c)}</div>${stage(c)}</article>
      <aside class="heat-side">
        <div class="card"><h3>This camera</h3><div class="heat-stats col">${stat(c)}</div>${h.detections ? `<button type="button" class="small primary heat-review" data-cam="${esc(c.camera)}" style="margin-top:8px">Review these alerts →</button>` : ''}</div>
        <div class="card"><h3>When it happens${tip('Detections by hour of the day, over the period chosen. The busiest hour is marked.')}</h3>${h.detections ? heatHours(h.hourly, true, c.camera) : '<span class="muted small">Nothing yet.</span>'}</div>
        <div class="card"><h3>What the AI saw${tip('Every kind of object recognised in the period. Click one to see only where it was.')}</h3>${top.length ? top.map((l, i) => `<button type="button" class="heat-bar ${(one === l || heat.kind === l) ? 'on' : ''}" data-l="${esc(l)}"><span>${l === 'pets' ? '🐾 cats and dogs' : `${labelIcon(l)} ${esc(l)}`}</span><i style="width:${Math.max(3, Math.round(h.counts[i] / mx * 100))}%"></i><em>${h.counts[i].toLocaleString()}</em></button>`).join('') : '<span class="muted small">No objects recognised yet.</span>'}</div>
      </aside></div>`;
  };
  root.style.setProperty('--heat-min', size[2] + 'px');
  root.style.setProperty('--heat-op', (heat.op / 100).toFixed(2));
  root.innerHTML = `<div class="plan-bar">${heat.cam ? '<a class="btn" href="#heat" title="Back to every camera">← All cameras</a>' : ''}<h2 style="margin:0">Heat map</h2><span class="muted small">Where things happen on each camera</span><span class="spacer"></span>
      <div class="seg" id="ht-days">${[[1, '24 hours'], [7, '7 days'], [30, '30 days']].map(([v, t]) => `<button type="button" class="small ${heat.days === v ? 'on' : ''}" data-d="${v}">${t}</button>`).join('')}</div></div>
    <div class="card heat-ctl ${heat.cam ? 'compact' : ''}">
      <div class="heat-row"><span class="heat-lab">Movement</span><div class="seg">${HEAT_KINDS.slice(0, 2).map(kindBtn).join('')}</div></div>
      <div class="heat-row"><span class="heat-lab">What the AI saw</span><div class="seg">${HEAT_KINDS.slice(2).map(kindBtn).join('')}</div></div>
      ${camChips}
      <div class="heat-row"><span class="heat-lab">Ignored areas</span><div class="heat-chips">
        <label class="check small" title="Areas painted as ignore in a camera’s Motion settings (a branch that always moves, a flag). Off: they are left out of the heat, as they are for alerts. They are always logged, so ticking this shows them again."><input type="checkbox" id="ht-incl" ${heat.incl ? 'checked' : ''}> Include areas ignored in the Motion settings</label>
        <label class="check small"><input type="checkbox" id="ht-mask" ${heat.mask ? 'checked' : ''}> Outline them on the pictures</label></div></div>
      <div class="heat-row"><span class="heat-lab">Display</span><div class="heat-chips">
        <label class="heat-slide small">Strength <input type="range" id="ht-op" min="30" max="100" value="${heat.op}"></label>
        ${heat.cam ? '' : `<div class="seg" id="ht-size" title="Size of the pictures">${HEAT_SIZES.map(([k, t]) => `<button type="button" class="small ${heat.size === k ? 'on' : ''}" data-s="${k}">${t}</button>`).join('')}</div>`}</div></div>
    </div>
    ${kindInfo && !heat.cam ? `<p class="muted small" style="margin:8px 0 0">${esc(kindInfo)}</p>` : ''}
    <p class="muted small" style="margin:6px 0 12px">${summary}${note}</p>
    ${!all.length ? '<div class="card muted">No cameras to show.</div>' : !shown.length ? '<div class="card muted">All cameras are switched off above: choose at least one.</div>'
      : heat.cam ? detail(shown[0]) : `<div class="heat-grid">${shown.map(card).join('')}</div>`}
    ${shown.length ? '<div class="heat-legend"><span class="muted small">less</span><span class="heat-ramp"></span><span class="muted small">more</span></div>' : ''}`;
  for (const c of shown) {
    const cv = root.querySelector(`.heat-cv[data-i="${CSS.escape(c.camera)}"]`); if (cv) drawHeat(cv, c.heat, heat.kind);
    const mk = root.querySelector(`.heat-mask[data-m="${CSS.escape(c.camera)}"]`);
    if (mk) { const cells = decodeMask(c.mask), x = mk.getContext('2d'), [r, g, b] = heatPalette()[4]; x.fillStyle = `rgba(${r}, ${g}, ${b}, 0.30)`; cells.forEach((on, i) => { if (on) x.fillRect(i % MASK_W, Math.floor(i / MASK_W), 1, 1); }); }
  }
  fitHeatDetail();
  const reload = () => { stopHeat(); loadHeat(); };
  root.querySelectorAll('.heat-ctl [data-k]').forEach(b => b.onclick = () => { heat.kind = b.dataset.k; store.set('heat-kind', heat.kind); reload(); });
  root.querySelectorAll('#ht-days [data-d]').forEach(b => b.onclick = () => { heat.days = +b.dataset.d; store.set('heat-days', heat.days); reload(); });
  $('ht-incl').onchange = () => { heat.incl = chk('ht-incl'); store.set('heat-incl', heat.incl); reload(); };
  $('ht-mask').onchange = () => { heat.mask = chk('ht-mask'); store.set('heat-mask', heat.mask); renderHeat(); };
  $('ht-op').oninput = () => { heat.op = +val('ht-op'); store.set('heat-op', heat.op); root.style.setProperty('--heat-op', (heat.op / 100).toFixed(2)); };
  root.querySelectorAll('#ht-size [data-s]').forEach(b => b.onclick = () => { heat.size = b.dataset.s; store.set('heat-size', heat.size); renderHeat(); });
  root.querySelectorAll('.heat-cam').forEach(b => b.onclick = () => { const k = b.dataset.cam; heat.off.has(k) ? heat.off.delete(k) : heat.off.add(k); store.set('heat-off', [...heat.off]); renderHeat(); });
  if ($('ht-allcams')) $('ht-allcams').onclick = () => { heat.off.clear(); store.set('heat-off', []); renderHeat(); };
  root.querySelectorAll('.heat-bar').forEach(b => b.onclick = () => { heat.kind = b.dataset.l === 'pets' ? 'pets' : 'label:' + b.dataset.l; store.set('heat-kind', heat.kind); reload(); });
  // Click a bar (an hour of the day) or "Review alerts": the Alerts page opens on just those alerts.
  root.querySelectorAll('.heat-hours i[data-h]').forEach(b => b.onclick = (e) => { e.stopPropagation(); heatToAlerts(b.closest('.heat-hours').dataset.cam, +b.dataset.h); });
  root.querySelectorAll('.heat-review').forEach(b => b.onclick = (e) => { e.stopPropagation(); heatToAlerts(b.dataset.cam, null); });
  root.querySelectorAll('[data-open]').forEach(el => el.onclick = () => { location.hash = '#heat/' + enc(el.dataset.open); });
  root.querySelectorAll('[data-edit]').forEach(b => b.onclick = () => openCameraDialog(b.dataset.edit));
  root.querySelectorAll('[data-ign]').forEach(b => b.onclick = async () => { await openCameraDialog(b.dataset.ign); const t = document.querySelector('#c-tabs [data-t="detection"]'); if (t) t.click(); });
}

// ---------- Settings → Daily summary ----------
// What the daily summary video shows (kinds the AI recognises, whether or not
// they are alerted on or recorded) and when one is made by itself.
// Long-term time-lapse: one picture a day per camera, kept for as long as you like, and a video made from them.
async function renderLongLapse(body) {
  let list = []; try { list = await api('api/longlapse'); } catch (e) {}
  const cams = status.cameras, camName = (id) => (cams.find(c => c.id === id) || {}).name || id;
  const admin = isAdmin();
  const lastPic = (x) => x.pictures[x.pictures.length - 1];
  // One poster per camera, like a streaming service's shelf: the newest picture fills it.
  const poster = (x) => {
    const e = x.entry, pic = lastPic(x), on = e.enabled !== false;
    return `<button type="button" class="ll-poster ${on ? '' : 'off'}" data-id="${esc(e.id)}" title="Open ${esc(camName(e.camera))}'s time-lapse">
      ${pic ? `<img loading="lazy" alt="" src="api/longlapse/${enc(e.id)}/thumb/${enc(pic.name)}">` : '<span class="ll-empty">🎞</span>'}
      <span class="ll-badge ${on ? 'on' : ''}">${x.making ? 'Making video…' : on ? 'Daily' : 'Paused'}</span>
      <span class="ll-info"><b>${esc(camName(e.camera))}</b><small>${esc(e.time)} · ${x.pictures.length} picture${x.pictures.length === 1 ? '' : 's'}${x.videos.length ? ` · ${x.videos.length} video${x.videos.length === 1 ? '' : 's'}` : ''}</small></span></button>`;
  };
  body.innerHTML = `<div class="card"><div class="row" style="flex-wrap:wrap;gap:8px"><h2 style="margin:0;flex:1">Long-term time-lapse</h2>${admin ? '<button type="button" class="primary" id="ll-add">＋ Add cameras</button>' : ''}</div>
      <p class="muted" style="margin:6px 0 14px">One full-quality picture a day from a camera, kept until you delete it (about 0.3–2 MB a day). Open a camera to change its time, look through its pictures and make a video — a garden growing, a building going up, the seasons changing. Recording never depends on this.</p>
      <div class="ll-shelf">${list.map(poster).join('')}${admin ? '<button type="button" class="ll-poster ll-new" id="ll-add2"><span class="ll-empty">＋</span><span class="ll-info"><b>Add a camera</b><small>Pick a camera and a time</small></span></button>' : ''}</div>
      ${list.length ? '' : '<div class="hint" style="margin-top:10px">Nothing yet: add a camera to start your long-term time-lapse.</div>'}</div>`;
  const save = async (arr, msg) => { await saveSettings({longlapse: arr}, msg); renderLongLapse(body); };
  const open = (x) => {
    const isNew = !x, e = x ? x.entry : {id: '', camera: (cams[0] || {}).id, time: '12:00', enabled: true};
    const pics = x ? x.pictures : [], id = enc(e.id || '-'), pic = pics[pics.length - 1];
    const first = pics[0] && pics[0].date, last = pic && pic.date;
    const dlg = document.createElement('dialog'); dlg.className = 'll-dlg';
    dlg.innerHTML = `<div class="ll-hero">${pic ? `<img alt="" src="api/longlapse/${id}/pic/${enc(pic.name)}">` : '<span class="ll-empty">🎞</span>'}
        <button type="button" class="small ll-close" data-x title="Close">✕</button>
        <div class="ll-hero-t"><h2>${isNew ? 'Add cameras' : esc(camName(e.camera))}</h2><span>${isNew ? 'A picture each day at the times you choose' : `${pics.length} picture${pics.length === 1 ? '' : 's'}${first ? ` · ${esc(first)} → ${esc(last)}` : ''}`}</span></div></div>
      <div class="ll-body">
        ${x && x.error ? `<p class="errc small" style="margin-top:0">Last try: ${esc(x.error)}</p>` : x && x.last_ok ? `<p class="muted small" style="margin-top:0">Last picture taken ${esc(fmtDate(new Date(x.last_ok)))}</p>` : ''}
        <div class="form">
          ${isNew ? `<label>Cameras${tip('Tick as many as you like: each gets a picture at every time below.')}</label><div><div class="ll-cams">${cams.map(c => `<label class="check"><input type="checkbox" class="ll-camck" value="${esc(c.id)}" ${c.id === e.camera ? 'checked' : ''}> ${esc(c.name)}</label>`).join('')}</div>
            <div class="row" style="gap:6px;margin-top:4px"><button type="button" class="small" id="ll-allc">Select all</button><button type="button" class="small" id="ll-noc">None</button></div></div>
          <label>Picture taken at${tip('Every day at each of these times (this computer’s clock). Several times a day make a day-long set. If a camera can’t be reached it is tried again every 5 minutes for 3 hours.')}</label><div><div class="ll-times" id="ll-times"></div>
            <div class="row" style="gap:6px;margin-top:6px"><input type="time" id="ll-newt" value="12:00"><button type="button" class="small" id="ll-addt">＋ Add this time</button>${['06:00', '09:00', '12:00', '15:00', '18:00'].map(t => `<button type="button" class="small ll-pre" data-t="${t}">${t}</button>`).join('')}</div></div>`
          : `<label for="ll-cam">Camera</label><div><select id="ll-cam" ${admin ? '' : 'disabled'}>${cams.map(c => `<option value="${esc(c.id)}" ${c.id === e.camera ? 'selected' : ''}>${esc(c.name)}</option>`).join('')}</select></div>
          <label for="ll-time">Picture taken at${tip('Every day at this time (this computer’s clock). If the camera can’t be reached it is tried again every 5 minutes for 3 hours.')}</label><div><input type="time" id="ll-time" value="${esc(e.time || '12:00')}" ${admin ? '' : 'disabled'}></div>`}
          <span></span><label class="check"><input type="checkbox" id="ll-on" ${e.enabled !== false ? 'checked' : ''} ${admin ? '' : 'disabled'}> Take a picture every day</label>
        </div>
        ${admin ? `<div class="actions"><button type="button" class="primary" id="ll-save">${isNew ? 'Add' : 'Save'}</button>${isNew ? '' : '<button type="button" class="small" id="ll-now">📷 Take one now</button><span class="spacer"></span><button type="button" class="small danger" id="ll-del" title="Stop taking pictures (the ones taken stay on disk)">Remove</button>'}</div>` : ''}
        ${isNew ? '' : `<h3>Pictures</h3><div class="ll-strip">${pics.slice(-60).reverse().map(p => `<a href="api/longlapse/${id}/pic/${enc(p.name)}" target="_blank" title="${esc(p.date)}"><img loading="lazy" alt="" src="api/longlapse/${id}/thumb/${enc(p.name)}"><span>${esc(p.date)}</span></a>`).join('') || '<span class="muted small">No pictures yet: the first is taken at the time above, or press “Take one now”.</span>'}</div>
        <h3>Video</h3><div class="row" style="gap:8px;flex-wrap:wrap"><input type="date" id="ll-from" value="${esc(first || '')}"> → <input type="date" id="ll-to" value="${esc(last || '')}">
          <select id="ll-fps"><option value="5">5 pictures a second</option><option value="10" selected>10 a second</option><option value="15">15 a second</option><option value="24">24 a second</option></select>
          <button type="button" class="small primary" id="ll-make" ${x.making || pics.length < 2 ? 'disabled' : ''}>${x.making ? 'Making… (see Tasks)' : '🎞 Make video'}</button></div>
        ${x.videos.length ? `<div class="ll-videos">${x.videos.map(v => `<div class="row"><a href="api/longlapse/${id}/videos/${enc(v.name)}" target="_blank">▶ ${esc(v.name)}</a><span class="muted small">${fmtBytes(v.size)}</span><a class="small" href="api/longlapse/${id}/videos/${enc(v.name)}?download=1">Download</a><button type="button" class="small danger" data-delv="${esc(v.name)}">Delete</button></div>`).join('')}</div>` : ''}`}
      </div>`;
    (document.fullscreenElement || document.body).appendChild(dlg); dlg.showModal();
    const close = () => { dlg.close(); dlg.remove(); };
    dlg.querySelector('[data-x]').onclick = close; dlg.addEventListener('cancel', () => dlg.remove());
    dlg.addEventListener('click', (ev) => { if (ev.target === dlg) close(); });
    const all = (settings.longlapse || []);
    const mine = () => ({id: e.id || '', camera: val('ll-cam'), time: val('ll-time') || '12:00', enabled: chk('ll-on')});
    // Adding: any number of cameras, at any number of times a day.
    const times = new Set(['12:00']);
    const paintTimes = () => { const el = $('ll-times'); if (!el) return; el.innerHTML = [...times].sort().map(t => `<span class="chip">${esc(t)} <button type="button" class="ll-rmt" data-t="${t}" title="Remove">×</button></span>`).join('') || '<span class="muted small">Add at least one time</span>'; el.querySelectorAll('.ll-rmt').forEach(b => b.onclick = () => { times.delete(b.dataset.t); paintTimes(); }); };
    if (isNew) {
      paintTimes();
      $('ll-addt').onclick = () => { if ($('ll-newt').value) { times.add($('ll-newt').value); paintTimes(); } };
      dlg.querySelectorAll('.ll-pre').forEach(b => b.onclick = () => { times.add(b.dataset.t); paintTimes(); });
      $('ll-allc').onclick = () => dlg.querySelectorAll('.ll-camck').forEach(c => c.checked = true);
      $('ll-noc').onclick = () => dlg.querySelectorAll('.ll-camck').forEach(c => c.checked = false);
    }
    if (admin) {
      $('ll-save').onclick = async () => {
        if (isNew) {
          const chosen = [...dlg.querySelectorAll('.ll-camck:checked')].map(c => c.value), on = chk('ll-on');
          if (!chosen.length) return toast('Tick at least one camera', true);
          if (!times.size) return toast('Add at least one time', true);
          const fresh = chosen.flatMap(camera => [...times].sort().map(time => ({id: '', camera, time, enabled: on})))
            .filter(n => !all.some(r => r.camera === n.camera && r.time === n.time));
          if (!fresh.length) return toast('Those cameras already take a picture at those times', true);
          close(); await save([...all, ...fresh], `${fresh.length} time-lapse${fresh.length === 1 ? '' : 's'} added`);
          return;
        }
        const m = mine(); close(); await save(all.map(r => r.id === e.id ? {...r, ...m} : r), 'Time-lapse saved');
      };
      if (!isNew) {
        $('ll-now').onclick = async () => { try { await api(`api/longlapse/${enc(e.id)}/capture`, {method: 'POST', json: {}}); toast('Picture taken'); close(); renderLongLapse(body); } catch (err) { toast(err.message, true); } };
        $('ll-del').onclick = async () => { if (!confirm('Stop this time-lapse? The pictures already taken stay on disk.')) return; close(); await save(all.filter(r => r.id !== e.id), 'Removed'); };
      }
    }
    if (!isNew) {
      $('ll-make').onclick = async () => { try { await api(`api/longlapse/${enc(e.id)}/video`, {method: 'POST', json: {fps: +val('ll-fps'), from: val('ll-from') || null, to: val('ll-to') || null}}); toast('Making the video… it appears here when done'); close(); renderLongLapse(body); } catch (err) { toast(err.message, true); } };
      dlg.querySelectorAll('[data-delv]').forEach(b => b.onclick = async () => { if (!confirm('Delete this video? The pictures stay.')) return; try { await api(`api/longlapse/${enc(e.id)}/videos/${enc(b.dataset.delv)}`, {method: 'DELETE'}); close(); renderLongLapse(body); } catch (err) { toast(err.message, true); } });
    }
  };
  const addNew = () => { if (!cams.length) return toast('Add a camera first', true); open(null); };
  if ($('ll-add')) $('ll-add').onclick = addNew;
  if ($('ll-add2')) $('ll-add2').onclick = addNew;
  body.querySelectorAll('.ll-poster[data-id]').forEach(b => b.onclick = () => open(list.find(x => x.entry.id === b.dataset.id)));
  if (list.some(x => x.making)) setTimeout(() => { if (page === 'settings' && section === 'longlapse' && !document.querySelector('.ll-dlg')) renderLongLapse(body); }, 5000);
}
async function renderSummarySettings(body) {
  if (!sysinfo) sysinfo = await api('api/system').catch(() => null);
  const sm = settings.summary || {enabled: false, time: '06:30', hours: 24, cameras: [], objects: ['person', 'vehicle', 'dog', 'cat'], seconds: 60, speed: 2, keep_days: 30};
  const main = (sysinfo && sysinfo.ai_objects) || ['person', 'vehicle'], more = ((sysinfo && sysinfo.ai_more) || []).filter(o => !main.includes(o));
  const picked = new Set(canonKinds(sm.objects)), ALL = [...new Set([...main, ...more, ...picked])];
  // The usual four up front; everything else (bicycle, bird, …) under "More kinds".
  const common = ['person', 'vehicle', 'dog', 'cat'].filter(o => ALL.includes(o) || o === 'person' || o === 'vehicle');
  const rest = ALL.filter(o => !common.includes(o)), restPicked = rest.filter(o => picked.has(o)).length;
  const chip = (o) => `<label class="check"><input type="checkbox" class="sm-obj" value="${esc(o)}" ${picked.has(o) ? 'checked' : ''}> ${labelIcon(o)} ${esc(o)}</label>`;
  const cams = status.cameras, sel = new Set(sm.cameras.length ? sm.cameras : cams.map(c => c.id));
  body.innerHTML = `<div class="card"><h2>Daily summary${tip('A short video of a camera’s day with only the objects the AI recognised, shown together over the empty scene. They are on the Summaries tab: only the latest for each camera, replaced as soon as a new one is made.')}</h2>
      <p class="muted" style="margin-top:0">A short video of each camera’s day (or the last few hours) showing <b>only what the AI recognised</b>, with its name and the time it was there; click an object to open the real footage. Make them from the <b>Alerts</b> page whenever you like, or have one waiting every day.</p>
      <h3 style="margin:14px 0 6px">What to show</h3>
      <p class="muted small" style="margin:0 0 6px">Chosen kinds are shown <b>even if they never raised an alert or were never recorded as one</b>: the AI looks at the footage again for the summary. “vehicle” covers cars, trucks, buses and motorbikes.</p>
      <div class="checks">${common.map(chip).join('')}</div>
      <details style="margin-top:8px" ${restPicked ? 'open' : ''}><summary class="muted small">More kinds the AI knows (${rest.length}${restPicked ? `, ${restPicked} chosen` : ''})</summary><div class="checks" style="margin-top:6px">${rest.map(chip).join('')}</div></details></div>
    <div class="card"><h2>Make one by itself</h2>
      <div class="form">
        <span></span><div><label class="check"><input type="checkbox" id="sm-on" ${sm.enabled ? 'checked' : ''}> Make a summary every day</label></div>
        <label for="sm-time">At</label><div class="row"><input type="time" id="sm-time" value="${esc(sm.time)}" style="width:130px"><span class="muted small">every day (if GAZE was off then, it is made when it starts, up to 6 hours late). E.g. 06:30 to have it when you wake up, or 17:30 for when you get home.</span></div>
        <label for="sm-hours">Covering${tip('How far back from that time the video goes. 24 hours at 06:30 covers yesterday morning to this morning; 9 hours at 17:30 covers your day away from home.')}</label><div class="row"><input type="number" id="sm-hours" min="1" max="72" value="${sm.hours}" style="width:90px"><span class="muted">hours before that time</span></div>
        <label>Cameras</label><div class="checks">${cams.map(c => `<label class="check"><input type="checkbox" class="sm-cam" value="${esc(c.id)}" ${sel.has(c.id) ? 'checked' : ''}> ${esc(c.name)}</label>`).join('') || '<span class="muted">No cameras</span>'}</div>
        <label for="sm-speed">Speed${tip('How much faster than real time people and vehicles move. Objects in different parts of the picture always play at the same time, whenever they really happened; a higher speed makes the video shorter and busier.')}</label><div class="row"><select id="sm-speed">${[[1, 'As it happened'], [2, '2× faster'], [3, '3× faster'], [4, '4× faster'], [6, '6× faster']].map(([v, t]) => `<option value="${v}" ${Math.round(sm.speed || 2) === v ? 'selected' : ''}>${t}</option>`).join('')}</select></div>
        <label for="sm-secs">Video length${tip('About how long each video is at most. A busy day is shown faster, or with objects overlapping a little, to fit.')}</label><div class="row"><input type="number" id="sm-secs" min="10" max="600" value="${sm.seconds}" style="width:90px"><span class="muted">seconds</span></div>
        <label for="sm-keep">Keep for${tip('Each camera keeps only its latest summary (a new one replaces it). If no new one is made, it is deleted after this many days. The footage itself is not touched.')}</label><div class="row"><input type="number" id="sm-keep" min="1" max="365" value="${sm.keep_days}" style="width:90px"><span class="muted">days</span></div>
      </div>
      <p class="muted small">Needs object recognition (Settings → Object recognition) switched on. Summaries are made one after another when the computer is not busy; recording is never slowed.</p></div>
    <div class="card"><div class="actions" style="margin:0"><button type="button" class="primary" id="sm-save">Save</button><a class="btn" href="#summaries">Open Summaries to make them now</a></div></div>`;
  $('sm-save').onclick = async () => {
    const objs = [...body.querySelectorAll('.sm-obj:checked')].map(c => c.value);
    if (!objs.length) return toast('Choose at least one kind of object to show', true);
    const cs = [...body.querySelectorAll('.sm-cam')], pk = cs.filter(c => c.checked).map(c => c.value);
    if (!pk.length) return toast('Choose at least one camera', true);
    await saveSettings({summary: {enabled: chk('sm-on'), time: val('sm-time') || '06:30', hours: Math.max(1, Math.round(num('sm-hours')) || 24), cameras: pk.length === cs.length ? [] : pk, objects: objs, seconds: Math.max(10, Math.round(num('sm-secs')) || 60), speed: +val('sm-speed') || 2, keep_days: Math.max(1, Math.round(num('sm-keep')) || 30)}}, 'Daily summary saved');
  };
}

// ---------- Settings → Notifications ----------
const NOTIFY_OBJECTS = [['person', 'People'], ['vehicle', 'Vehicles'], ['bicycle', 'Bicycles'], ['package', 'Packages'], ['dog', 'Dogs'], ['cat', 'Cats']];
function randomTopic() {
  const a = new Uint8Array(16); crypto.getRandomValues(a);
  return 'gaze-' + Array.from(a, b => 'abcdefghijkmnpqrstuvwxyz23456789'[b % 32]).join('');
}
// Home Assistant (MQTT) and webhooks.
// Settings → Voice & talking: the voice "Say…" speaks with.
function renderVoice(body) {
  const t = settings.tts || {voice: '', rate: 0, volume: 100, phrases: [], chime: false};
  const talkers = status.cameras.filter(c => c.talk);
  body.innerHTML = `<form class="card" id="f-tts"><h2>Voice &amp; talking${tip('Used by 💬 Say… on the live view of a camera with two-way audio: type words and the camera\u2019s speaker says them. The computer running GAZE makes the speech, so nothing is sent to the internet.')}</h2>
    <div class="form">
      <label for="v-voice">Voice</label><div><div class="row"><select id="v-voice" style="flex:1"><option value="">The computer's default voice</option>${t.voice ? `<option value="${esc(t.voice)}" selected>${esc(t.voice.replace(/^\w+:/, ''))}</option>` : ''}</select><span class="spinner small" id="v-load"></span></div>
        <div class="hint">More voices: download natural-sounding ones below (they run on this computer, nothing goes online), or on Windows add them in Settings → Time &amp; language → Speech (then restart GAZE).</div></div>
      <label>Download voices${tip('Free voices from the open-source Piper project, which run on this computer. The first one also downloads the voice engine (about 20 MB); each voice is 20\u2013110 MB.')}</label><div><div class="dl-voices" id="v-dl"><span class="muted small">Loading…</span></div></div>
      <label for="v-rate">Speed</label><div class="row"><input type="range" id="v-rate" min="-10" max="10" value="${t.rate || 0}" style="flex:1"><span class="muted" id="v-rate-v" style="width:70px"></span></div>
      <label for="v-vol">Loudness</label><div class="row"><input type="range" id="v-vol" min="10" max="100" step="5" value="${t.volume || 100}" style="flex:1"><span class="muted" id="v-vol-v" style="width:70px"></span></div>
      <span></span><label class="check"><input type="checkbox" id="v-chime" ${t.chime ? 'checked' : ''}> Play a short chime first, to get attention</label>
      <label for="v-phr">Ready phrases${tip('Shown as buttons under the text box of Say…, one per line.')}</label><div><textarea id="v-phr" rows="5">${esc((t.phrases || []).join('\n'))}</textarea></div>
      <label for="v-try">Try it</label><div><div class="row"><input type="text" id="v-try" value="Hello, this is GAZE." maxlength="400" style="flex:1"><button type="button" id="v-hear">▶ Hear it here</button>${talkers.length ? `<select id="v-cam">${talkers.map(c => `<option value="${esc(c.id)}">${esc(c.name)}</option>`).join('')}</select><button type="button" id="v-say">🔊 Say on camera</button>` : ''}</div>
        <div class="hint" id="v-msg">${talkers.length ? 'Say on camera uses the saved settings: save first.' : 'No camera has two-way audio turned on (camera settings → Audio).'}</div></div>
      <h3>🚨 Siren${tip('The 🚨 Siren button on the live view of a camera with two-way audio: a loud alarm through the camera\u2019s speaker, in the sound chosen here, with the warnings below spoken in between, to scare off an intruder. It stops after the time set here, or when you press Stop Siren.')}</h3>
      <label for="v-sir-tone">Sound</label><select id="v-sir-tone">${SIREN_TONES.map(([k, n]) => `<option value="${k}" ${k === (t.siren_tone || 'wail') ? 'selected' : ''}>${n}</option>`).join('')}</select>
      <label for="v-sir-s">Sounds for</label><div class="row"><input type="number" id="v-sir-s" min="5" max="300" value="${t.siren_seconds || 60}" style="width:90px"><span class="muted">seconds (or until stopped)</span></div>
      <span></span><label class="check"><input type="checkbox" id="v-sir-voice" ${t.siren_voice !== false ? 'checked' : ''}> Speak warnings between the alarms (in the voice above)</label>
      <label for="v-sir-msg">Warnings${tip('Spoken in turn, one between each burst of the alarm. One per line.')}</label><div><textarea id="v-sir-msg" rows="3">${esc((t.siren_messages || []).join('\n'))}</textarea>
        <div class="chips" style="margin-top:4px">${['Warning! You are being recorded. The homeowner has been notified.', 'Leave the property now. The police have been notified.', 'Security has been alerted. You are on camera.', 'This is private property. Leave immediately.'].map(m => `<button type="button" class="small v-sir-add">${esc(m)}</button>`).join('')}</div></div>
      <label>Try it</label><div class="row"><button type="button" id="v-sir-hear">▶ Hear the siren here</button><span class="hint" style="margin:0">a few seconds, at a sensible volume</span></div>
    </div>
    <div class="actions"><span class="spacer"></span><button type="submit" class="primary">Save</button></div></form>`;
  const rateTxt = (v) => +v === 0 ? 'normal' : (+v < 0 ? 'slower ' : 'faster ') + Math.abs(v);
  const paint = () => { $('v-rate-v').textContent = rateTxt(val('v-rate')); $('v-vol-v').textContent = val('v-vol') + '%'; };
  $('v-rate').oninput = $('v-vol').oninput = paint; paint();
  const loadVoices = () => api('api/tts/voices').then(list => {
    const sel = $('v-voice'), cur = sel ? sel.value || t.voice : t.voice;
    if (!sel) return;
    sel.innerHTML = '<option value="">The computer\'s default voice</option>' + list.map(v => `<option value="${esc(v.id)}" ${v.id === cur ? 'selected' : ''}>${esc(v.name)}${v.lang ? ' — ' + esc(v.lang) : ''}</option>`).join('')
      + (cur && !list.some(v => v.id === cur) ? `<option value="${esc(cur)}" selected>${esc(cur.replace(/^\w+:/, ''))} (not found)</option>` : '');
    if (!list.length) $('v-msg').textContent = 'No voices found on this computer — the default one is used.';
  }).catch(() => {}).finally(() => { const l = $('v-load'); if (l) l.remove(); });
  loadVoices();
  // Choosing a voice that isn't downloaded yet: it downloads now.
  $('v-voice').addEventListener('change', async () => {
    const v = val('v-voice'); if (!v.startsWith('piper:')) return;
    const list = await api('api/tts/downloads').catch(() => []);
    const e = list.find(x => 'piper:' + x.id === v);
    if (e && !e.installed && !e.downloading) { await api(`api/tts/downloads/${enc(e.id)}`, {method: 'POST'}).catch(() => {}); toast('Downloading the voice — it’s ready in a minute or two (progress under System → Tasks)'); refreshDl(); }
  });
  // Downloadable voices: download / delete, with progress on the Tasks page.
  let dlPoll = null;
  const paintDl = (list) => {
    const box = $('v-dl'); if (!box) return clearInterval(dlPoll);
    box.innerHTML = list.map(v => `<div class="dl-voice"><span>${esc(v.name)} <span class="muted small">${esc(v.lang)}</span></span>${v.downloading ? '<span class="muted small"><span class="spinner small"></span> downloading…</span>'
      : v.installed ? `<button type="button" class="small" data-use="${esc(v.id)}">Use</button><button type="button" class="small danger" data-del="${esc(v.id)}">Delete</button>` : `<button type="button" class="small" data-dl="${esc(v.id)}">⇩ Download</button>`}</div>`).join('');
    box.querySelectorAll('[data-dl]').forEach(b => b.onclick = async () => { await api(`api/tts/downloads/${enc(b.dataset.dl)}`, {method: 'POST'}).catch(e => toast(e.message, true)); refreshDl(); });
    box.querySelectorAll('[data-del]').forEach(b => b.onclick = async () => { if (!confirm('Delete this voice?')) return; await api(`api/tts/downloads/${enc(b.dataset.del)}`, {method: 'DELETE'}).catch(e => toast(e.message, true)); refreshDl(); loadVoices(); });
    box.querySelectorAll('[data-use]').forEach(b => b.onclick = () => { const sel = $('v-voice'), id = 'piper:' + b.dataset.use; if (![...sel.options].some(o => o.value === id)) sel.insertAdjacentHTML('beforeend', `<option value="${esc(id)}">${esc(id)}</option>`); sel.value = id; toast('Chosen — press Save to keep it'); });
  };
  let wasBusy = false;
  const refreshDl = () => api('api/tts/downloads').then(list => {
    paintDl(list);
    const busy = list.some(v => v.downloading);
    if (wasBusy && !busy) loadVoices();
    wasBusy = busy;
    clearInterval(dlPoll); if (busy) dlPoll = setInterval(refreshDl, 2000);
  }).catch(() => { const box = $('v-dl'); if (box) box.innerHTML = '<span class="muted small">Not available</span>'; });
  refreshDl();
  const form = () => ({voice: val('v-voice'), rate: +val('v-rate'), volume: +val('v-vol'), chime: chk('v-chime'), phrases: val('v-phr').split('\n').map(x => x.trim()).filter(Boolean),
    siren_seconds: Math.max(5, Math.min(300, Math.round(+val('v-sir-s')) || 60)), siren_voice: chk('v-sir-voice'), siren_tone: val('v-sir-tone'), siren_messages: val('v-sir-msg').split('\n').map(x => x.trim()).filter(Boolean)});
  body.querySelectorAll('.v-sir-add').forEach(b => b.onclick = () => { const ta = $('v-sir-msg'); if (!ta.value.includes(b.textContent)) ta.value = (ta.value.trim() ? ta.value.trim() + '\n' : '') + b.textContent; });
  $('v-sir-hear').onclick = async () => {
    const b = $('v-sir-hear'); b.disabled = true; msg('Making the siren…');
    try {
      const r = await fetch('api/tts/siren-preview', {method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify(form())});
      if (!r.ok) throw new Error((await r.text()) || r.statusText);
      const a = new Audio(URL.createObjectURL(await r.blob())); a.volume = 0.35; await a.play(); msg('Playing the siren (quieter here than on the camera).');
    } catch (e) { msg(e.message, true); } finally { b.disabled = false; }
  };
  const msg = (m, bad) => { $('v-msg').textContent = m; $('v-msg').className = 'hint' + (bad ? ' err' : ''); };
  $('v-hear').onclick = async () => {
    const b = $('v-hear'); b.disabled = true; msg('Making the speech…');
    try {
      const r = await fetch('api/tts/preview', {method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify({...form(), text: val('v-try')})});
      if (!r.ok) throw new Error((await r.text()) || r.statusText);
      const a = new Audio(URL.createObjectURL(await r.blob())); await a.play(); msg('Playing — this is how the camera\u2019s speaker gets it.');
    } catch (e) { msg(e.message, true); } finally { b.disabled = false; }
  };
  if ($('v-say')) $('v-say').onclick = async () => {
    const b = $('v-say'); b.disabled = true; msg('Saying it on the camera…');
    try { await api(`api/cameras/${enc(val('v-cam'))}/say`, {method: 'POST', json: {text: val('v-try')}}); msg('✓ Said'); }
    catch (e) { msg(e.message, true); } finally { b.disabled = false; }
  };
  $('f-tts').onsubmit = (e) => { e.preventDefault(); saveSettings({tts: form()}, 'Voice settings saved'); };
}
function renderSmartHome(body) {
  const q = settings.mqtt || {}, st = q.status || {};
  const hooks = JSON.parse(JSON.stringify(settings.webhooks || []));
  const objs = [...new Set(['person', 'vehicle', 'bicycle', 'dog', 'cat', 'package', ...status.cameras.flatMap(c => c.watch || [])]), 'motion'];
  body.innerHTML = `<div class="sh-nav">
      <a href="#" data-to="f-mqtt"><b>🏠 Home Assistant</b><span class="muted small">${st.connected ? '<span class="okc">● Connected</span>' : q.enabled ? '<span class="errc">● Not connected</span>' : 'MQTT · off'}</span></a>
      <a href="#" data-to="sh-links"><b>🔗 Camera links</b><span class="muted small">Tablets, dashboards</span></a>
      <a href="#" data-to="sh-hooks"><b>📡 Webhooks</b><span class="muted small">${hooks.filter(h => h.enabled).length ? hooks.filter(h => h.enabled).length + ' on' : 'none on'}</span></a></div>
    <form class="card" id="f-mqtt"><h2>Home Assistant (MQTT)${tip('MQTT is how home automation systems talk to each other. Home Assistant gets a sensor for motion and for each object on every camera, the last alert picture, an \u201calert\u201d event, whether each camera is online, and a Home / Away / Night switch. Example automation: turn the porch light on when Front Door sees a person after dark.')}</h2>
    <p class="muted" style="margin-top:0">${st.connected ? '<span class="okc">● Connected</span>' : q.enabled ? `<span class="errc">● Not connected${st.error ? ': ' + esc(st.error) : ''}</span>` : 'Off.'} In Home Assistant, install the <b>Mosquitto broker</b> add-on and the MQTT integration, then enter its address here.</p>
    <div class="form">
      <span></span><label class="check"><input type="checkbox" id="q-on" ${q.enabled ? 'checked' : ''}> Connect to an MQTT broker</label>
      <label for="q-host">Broker address${tip('The computer running the MQTT broker \u2014 usually your Home Assistant box. Example: 192.168.1.20 or homeassistant.local. Port 1883 is the usual one.')}</label><div class="row"><input type="text" id="q-host" value="${esc(q.host || '')}" placeholder="e.g. homeassistant.local" style="flex:3"><input type="number" id="q-port" value="${q.port || 1883}" min="1" max="65535" style="flex:1" title="Port (1883)"></div>
      <label for="q-user">Login</label><div class="row"><input type="text" id="q-user" value="${esc(q.username || '')}" placeholder="user name" style="flex:1" autocomplete="off"><input type="password" id="q-pass" placeholder="${q.has_password ? 'Saved – leave empty to keep' : 'password'}" style="flex:1" autocomplete="new-password"></div>
      <label for="q-prefix">Topic prefix${tip('Every message GAZE sends starts with this, e.g. gaze/front_door/person. Only change it if you run more than one GAZE.')}</label><div><input type="text" id="q-prefix" value="${esc(q.prefix || 'gaze')}" style="width:160px"></div>
      <span></span><label class="check"><input type="checkbox" id="q-disc" ${q.discovery !== false ? 'checked' : ''}> Add everything to Home Assistant automatically${tip('Home Assistant \u201cdiscovery\u201d: each camera appears as a device with its sensors, without writing any YAML.')}</label>
      <span></span><label class="check"><input type="checkbox" id="q-states" ${q.states !== false ? 'checked' : ''}> Send learned states${tip('Each learned state (Settings \u2192 Learned states: garage door open / closed \u2026) becomes a sensor on its camera, with the score and when it was last checked as attributes, and a \u201ccheck now\u201d button. Example automation: close the garage door at 22:00 if it is open.')}</label>
    </div><div id="q-st-list"></div><div class="actions"><button class="primary">Save</button></div></form>`;
  const draw = () => {
    $('wh-list').innerHTML = hooks.length ? hooks.map((h, i) => `<div class="wh card" data-i="${i}" style="margin:0 0 10px;padding:12px">
      <div class="row"><label class="check" style="margin:0"><input type="checkbox" class="wh-on" ${h.enabled ? 'checked' : ''}></label><input type="text" class="wh-name" value="${esc(h.name)}" placeholder="Name, e.g. Porch light" style="width:200px"><input type="text" class="wh-url" inputmode="url" value="${esc(h.url)}" placeholder="https://…" style="flex:1"><button type="button" class="small wh-test">Test</button><button type="button" class="small danger wh-del">Delete</button></div>
      <div class="chips" style="margin-top:8px"><span class="muted small">Cameras:</span>${status.cameras.map(c => `<label><input type="checkbox" class="wh-cam" value="${esc(c.id)}" ${!h.cameras.length || h.cameras.includes(c.id) ? 'checked' : ''}>${esc(c.name)}</label>`).join('')}</div>
      <div class="chips" style="margin-top:6px"><span class="muted small">For:</span>${objs.map(o => `<label><input type="checkbox" class="wh-obj" value="${o}" ${!h.objects.length || h.objects.includes(o) ? 'checked' : ''}>${labelIcon(o)} ${o}</label>`).join('')}</div>
      <label class="check" style="margin-top:6px"><input type="checkbox" class="wh-pic" ${h.picture ? 'checked' : ''}> Include the alert picture</label></div>`).join('') : '<div class="hint">No webhooks yet.</div>';
    $('wh-list').querySelectorAll('.wh').forEach(el => {
      const h = hooks[+el.dataset.i];
      const read = () => {
        const cams = [...el.querySelectorAll('.wh-cam')], os = [...el.querySelectorAll('.wh-obj')];
        Object.assign(h, {enabled: el.querySelector('.wh-on').checked, name: el.querySelector('.wh-name').value.trim(), url: el.querySelector('.wh-url').value.trim(), picture: el.querySelector('.wh-pic').checked,
          cameras: cams.every(x => x.checked) ? [] : cams.filter(x => x.checked).map(x => x.value), objects: os.every(x => x.checked) ? [] : os.filter(x => x.checked).map(x => x.value)});
      };
      el.addEventListener('change', read); el.addEventListener('input', read);
      el.querySelector('.wh-del').onclick = () => { hooks.splice(+el.dataset.i, 1); draw(); };
      el.querySelector('.wh-test').onclick = async () => { read(); try { const r = await api('api/webhooks/test', {method: 'POST', json: h}); toast(r.message); } catch (e) { toast(e.message, true); } };
    });
  };
  // The overview: every camera in one picture, with a private link.
  body.insertAdjacentHTML('beforeend', `<div class="card" id="sh-links"><h2>Camera links: overview of all cameras${tip('Every camera in one moving picture, made from what GAZE already decodes \u2014 almost no extra work. Handy for a wall tablet, a slow phone connection, or a Home Assistant dashboard (add it as an MJPEG camera with the link below). \u201cOnly cameras with something going on\u201d shows just the busy ones (full size when it\u2019s only one), and every camera when all is quiet.')}</h2>
    <div class="sh-ov"><div class="surface" style="aspect-ratio:16/9"><img id="ov-img" alt="" style="object-fit:contain"></div>
    <div><label class="check" style="margin-top:0"><input type="checkbox" id="ov-active"> Only cameras with something going on</label>
    <label style="margin-top:10px;display:block">Private link (works without signing in — keep it to yourself)</label>
    <div class="row"><input type="text" id="ov-link" readonly style="flex:1"><button type="button" id="ov-copy">📋 Copy</button><button type="button" id="ov-new" title="Make a new link: the old one stops working">New link</button></div>
    <div class="hint">Open it on a tablet, or in Home Assistant: Settings → Devices → Add integration → MJPEG IP Camera, and paste it as the MJPEG URL.</div></div></div>
    <h3 style="margin:18px 0 4px">Each camera on its own</h3>
    <div class="hint" style="margin-top:0">A private link to one camera, with its own key: it opens that camera's picture and nothing else. “New link” above also replaces these.</div>
    <div id="ov-cams" class="ov-cams"></div></div>`);
  body.insertAdjacentHTML('beforeend', `<div class="card" id="sh-hooks"><h2>Webhooks${tip('A webhook sends each new alert to a web address as JSON, so other services can act on it: IFTTT, Node-RED, Zapier, Make, a smart plug, or your own script. Example: an IFTTT applet that flashes your smart lights when a person is at the door.')}</h2>
    <p class="muted" style="margin-top:0">Each new alert is sent to these addresses (POST, JSON: camera, what was seen, time, notes, plates, names).</p>
    <div id="wh-list"></div>
    <div class="actions"><button type="button" id="wh-add">＋ Add a webhook</button><span class="spacer"></span><button type="button" class="primary" id="wh-save">Save webhooks</button></div></div>`);
  draw();
  body.querySelectorAll('.sh-nav a').forEach(a => a.onclick = (e) => { e.preventDefault(); $(a.dataset.to).scrollIntoView({behavior: 'smooth', block: 'start'}); });
  let ovKey = '', ovCamKeys = {};
  // One camera's link: which stream, how smooth, moving or a still picture.
  const ovCams = () => {
    const box = $('ov-cams'); if (!box) return;
    const base = location.origin + location.pathname.replace(/[^/]*$/, '');
    const cams = cameraCfgs.filter(c => ovCamKeys[c.id]);
    if (!box.children.length) box.innerHTML = cams.map(c => `<div class="ov-cam" data-id="${esc(c.id)}">
        <div class="oc-pic" title="Open the link"><img alt=""></div>
        <b>${esc(c.name)}</b>
        <select class="oc-q" title="Which stream">${(c.live_url || '').trim() ? '<option value="sub">Low resolution (sub-stream)</option>' : ''}<option value="main">Full quality (main stream)</option></select>
        <select class="oc-fps" title="Pictures per second">${[[0, 'Live view rate'], [1, '1 fps'], [2, '2 fps'], [5, '5 fps'], [10, '10 fps'], [15, '15 fps'], [20, '20 fps'], [25, '25 fps'], [30, '30 fps']].map(([v, t]) => `<option value="${v}">${t}</option>`).join('')}</select>
        <select class="oc-kind" title="Moving picture or one picture"><option value="stream.mjpeg">Moving picture (MJPEG)</option><option value="frame.jpg">Still picture (JPEG, newest)</option></select>
        <div class="row"><input type="text" class="oc-link" readonly style="flex:1"><button type="button" class="oc-copy">📋 Copy</button><a class="btn oc-open" target="_blank" rel="noopener">Open</a></div></div>`).join('') || '<div class="muted">No cameras yet.</div>';
    box.querySelectorAll('.ov-cam').forEach(el => {
      const id = el.dataset.id, kind = el.querySelector('.oc-kind'), fps = el.querySelector('.oc-fps');
      const make = () => {
        fps.disabled = kind.value !== 'stream.mjpeg';
        const q = el.querySelector('.oc-q').value, f = +fps.value;
        const url = `${base}live/${enc(id)}/${kind.value}?k=${ovCamKeys[id]}&q=${q}${f && kind.value === 'stream.mjpeg' ? '&fps=' + f : ''}`;
        el.querySelector('.oc-link').value = url; el.querySelector('.oc-open').href = url;
      };
      el.querySelectorAll('select').forEach(x => x.onchange = () => { make(); el._pic(); }); make();
      // A preview of what the link shows (a still every 2 s, on screen only).
      const img = el.querySelector('.oc-pic img');
      el._pic = () => { img.src = `live/${enc(id)}/frame.jpg?q=${el.querySelector('.oc-q').value}&t=${Date.now()}`; };
      el.querySelector('.oc-pic').onclick = () => window.open(el.querySelector('.oc-link').value, '_blank', 'noopener');
      el.querySelector('.oc-copy').onclick = () => copyText(el.querySelector('.oc-link').value, 'Link copied');
    });
    // Refresh the previews that are on screen.
    if (!box._seen) {
      const seen = box._seen = new Set();
      const io = new IntersectionObserver(es => es.forEach(e => { if (e.isIntersecting) { seen.add(e.target); e.target._pic(); } else seen.delete(e.target); }));
      box.querySelectorAll('.ov-cam').forEach(el => io.observe(el));
      const tick = () => {
        if (!box.isConnected || box._seen !== seen) { io.disconnect(); return; }
        if (!document.hidden) seen.forEach(el => el._pic());
        setTimeout(tick, 2000);
      };
      setTimeout(tick, 2000);
    }
  };
  const ovLink = () => { const base = location.origin + location.pathname.replace(/[^/]*$/, ''); $('ov-link').value = `${base}overview.mjpeg?k=${ovKey}${chk('ov-active') ? '&active=true' : ''}`; };
  api('api/overview/key').then(r => { ovKey = r.key; ovCamKeys = r.cameras || {}; ovLink(); ovCams(); }).catch(() => {});
  const ovPic = () => { if (!$('ov-img') || !$('ov-img').isConnected) return; $('ov-img').src = `overview.jpg?w=960${chk('ov-active') ? '&active=true' : ''}&t=${Date.now()}`; setTimeout(ovPic, 2000); };
  ovPic();
  $('ov-active').onchange = ovLink;
  $('ov-copy').onclick = () => copyText(val('ov-link'), 'Link copied');
  $('ov-new').onclick = async () => { if (!confirm('Make a new link? The old one stops working (update it wherever you used it).')) return; const r = await api('api/overview/key', {method: 'POST'}); ovKey = r.key; ovCamKeys = r.cameras || {}; ovLink(); $('ov-cams').innerHTML = ''; $('ov-cams')._seen = null; ovCams(); toast('New links made'); };
  // The learned states and their topics.
  api('api/states').then(list => {
    const box = $('q-st-list'); if (!box || !list.length) return;
    const slug = (x) => String(x).toLowerCase().replace(/[^a-z0-9]/g, '_');
    const p = (q.prefix || 'gaze').replace(/^\/+|\/+$/g, '') || 'gaze';
    const camName = (id) => (status.cameras.find(c => c.id === id) || {}).name || id;
    box.innerHTML = `<details class="q-states"><summary>Learned states sent (${list.length})</summary><table class="users small"><thead><tr><th>State</th><th>Now</th><th>Topic</th></tr></thead><tbody>
      ${list.map(st => `<tr><td>${esc(st.name)} <span class="muted">· ${esc(camName(st.camera))}</span></td><td>${esc((st.current || {}).label || '—')}</td><td><code>${esc(`${p}/${slug(st.camera)}/state/${slug(st.name)}`)}</code></td></tr>`).join('')}</tbody></table>
      <div class="hint">Publish anything to <code>…/check</code> after a topic to make GAZE look now.</div></details>`;
  }).catch(() => {});
  $('wh-add').onclick = () => { hooks.push({name: '', enabled: true, url: '', cameras: [], objects: [], picture: false}); draw(); };
  $('wh-save').onclick = () => saveSettings({webhooks: hooks}, 'Webhooks saved');
  $('f-mqtt').onsubmit = async (e) => {
    e.preventDefault();
    await saveSettings({mqtt: {enabled: chk('q-on'), host: val('q-host').trim(), port: Math.round(num('q-port')) || 1883, username: val('q-user').trim(), password: val('q-pass'), prefix: val('q-prefix').trim() || 'gaze', discovery: chk('q-disc'), states: chk('q-states')}}, 'Saved — connecting');
    setTimeout(async () => { await loadSettings().catch(() => {}); if (section === 'smarthome') renderSmartHome(body); }, 2500);
  };
}

async function renderNotify(body) {
  const n = settings.notify;
  const [st, known] = await Promise.all([api('api/notify/status').catch(() => ({})), api('api/known').catch(() => [])]);
  const em = n.email || {enabled: false, host: '', port: 587, security: 'starttls', username: '', from: '', to: '', hd_clip: true};
  const kn = n.known || [];
  const dg = n.digest || {enabled: false, time: '08:00', when_quiet: true, picture: true};
  const sub = () => `${(val('n-server') || 'https://ntfy.sh').replace(/\/$/, '')}/${val('n-topic')}`;
  body.innerHTML = `<div class="card"><h2>What to be told about</h2>
    <p class="muted" style="margin-top:0">Every channel you switch on below (phone, email) gets the same notifications: the alert picture as soon as GAZE sees one of these, then who it was once faces and number plates have been checked.</p>
    <div class="form">
      <label>Kinds</label><div class="checks">${NOTIFY_OBJECTS.map(([k, t]) => `<label class="check"><input type="checkbox" class="n-obj" value="${k}" ${n.objects.includes(k) ? 'checked' : ''}> ${t}</label>`).join('')}</div>
      <label>Known people and vehicles${tip('Also tell me when one of these is recognised (by face, or a vehicle by its number plate), even when its kind is not ticked above. Example: untick People, tick Mum: only Mum\u2019s visits are sent. Add people and vehicles on the People & vehicles page.')}</label><div>${known.length ? `<div class="checks">${known.map(k => `<label class="check"><input type="checkbox" class="n-known" value="${esc(k.id)}" ${kn.includes(k.id) ? 'checked' : ''}> ${k.kind === 'vehicle' ? '🚗' : '👤'} ${esc(k.name)}</label>`).join('')}</div>` : '<span class="muted small">None yet: name someone on an alert, or add them on the People & vehicles page.</span>'}</div>
      <label>Cameras</label><div class="checks">${status.cameras.map(c => `<label class="check"><input type="checkbox" class="n-cam" value="${esc(c.id)}" ${!n.cameras.length || n.cameras.includes(c.id) ? 'checked' : ''}> ${esc(c.name)}</label>`).join('')}</div>
      <label for="n-gap">How often${tip('So you are not told constantly: after a notification, the same camera waits this long before sending another. 0 = every alert. Example: 5 minutes.')}</label><div class="row"><span class="muted">at most one every</span><input type="number" id="n-gap" min="0" max="240" value="${n.gap_minutes}" style="width:80px"><span class="muted">minutes per camera</span></div>
      <label for="n-nfrom">At night${tip('A different limit for night time, usually shorter, since someone outside at night matters more. Example: 23:00 to 06:00, one every 0 minutes = every alert at night.')}</label><div class="row"><input type="time" id="n-nfrom" value="${esc(n.night_from)}" style="width:130px"><span class="muted">to</span><input type="time" id="n-nto" value="${esc(n.night_to)}" style="width:130px"><span class="muted">: one every</span><input type="number" id="n-ngap" min="0" max="240" value="${n.night_gap_minutes}" style="width:80px"><span class="muted">minutes — people at night count as suspicious</span></div>
      <span></span><div><label class="check"><input type="checkbox" id="n-sum" ${n.summary ? 'checked' : ''}> Say who it was when the alert is over</label>
        <div class="hint">A second message with the names of the people and vehicles GAZE recognised, if it knows them.</div></div>
      <span></span><div><label class="check"><input type="checkbox" id="n-health" ${n.health !== false ? 'checked' : ''}> Warn me when something's wrong${tip('A notification when a camera goes offline for more than 2 minutes (and when it\u2019s back), when a camera stops recording, and when the recordings drive is nearly full \u2014 so a dead camera never goes unnoticed.')}</label>
        <div class="hint">Camera offline, recording stopped, drive nearly full.</div></div>
      <label for="n-link">Open GAZE at${tip('The address used to open GAZE when you tap a notification or the link in an email. Empty works on your home Wi-Fi. For away from home, use a remote-access address, e.g. your computer\u2019s Tailscale name.')}</label><div><input type="text" id="n-link" value="${esc(n.link)}" placeholder="https://my-pc.tail1234.ts.net">
        <div class="hint">Tapping a notification opens that alert here. Empty: your home network address.</div></div>
    </div></div>
    <div class="card"><h2>Phone</h2>
    <p class="muted" style="margin-top:0">Notifications on your phone through <b>ntfy</b>, a free notification app (Android and iPhone).</p>
    <ol class="steps">
      <li>Install the <b>ntfy</b> app on your phone.</li>
      <li>In the app, tap <b>+</b> and subscribe to your topic: <code id="n-sub"></code> <button type="button" class="small" id="n-copy">Copy</button></li>
      <li>Switch it on below, save, and press <b>Send a test</b>.</li>
    </ol>
    <div class="form">
      <span></span><div><label class="check"><input type="checkbox" id="n-on" ${n.enabled ? 'checked' : ''}> Send notifications to my phone</label></div>
      <label for="n-topic">Topic${tip('Like a private channel name: your phone listens to it and GAZE posts to it. Anyone who knows the name can read it, so keep the long random one GAZE made.')}</label><div><div class="row"><input type="text" id="n-topic" value="${esc(n.topic || randomTopic())}" style="flex:1"><button type="button" id="n-new">New private topic</button></div>
        <div class="hint">On the public ntfy.sh server anyone who knows the topic name can read it, so keep this long random name.</div></div>
      <label for="n-server">ntfy server${tip('The service that passes notifications to your phone. Leave empty for the free public one (ntfy.sh). For full privacy you can run your own and put its address here.')}</label><div><input type="text" id="n-server" value="${esc(n.server)}" placeholder="https://ntfy.sh">
        <div class="hint">Pictures pass through this server. For full privacy run your own ntfy server and enter its address (and an access token below).</div></div>
      <label for="n-token">Access token${tip('A password for a protected topic, or for your own ntfy server. Not needed with the public server.')}</label><div><input type="password" id="n-token" autocomplete="new-password" placeholder="${n.has_token ? 'Saved – leave empty to keep' : 'Only for a protected topic or your own server'}"></div>
    </div></div>
    <div class="card"><h2>Windows${tip('A Windows notification on the computer GAZE runs on, from the GAZE icon next to the clock: the camera, \u201cPerson detected\u201d (or who it was) and the picture. It comes once the AI has confirmed the alert, for the kinds and cameras chosen above. Clicking it opens that alert in the browser. Windows\u2019 own Focus / Do not disturb settings apply.')}</h2>
      <div class="form"><span></span><div><label class="check"><input type="checkbox" id="n-desk" ${n.desktop !== false ? 'checked' : ''}> Show Windows notifications on this computer</label>
        <div class="hint">Needs the GAZE icon next to the clock (it is there whenever GAZE runs, also as a Windows service while someone is signed in). Nothing is sent anywhere.</div></div></div></div>
    <div class="card"><h2>Email${tip('The same notifications by email, through any SMTP server: your internet provider, Gmail or Outlook with an app password, or a mail server on your network. Works with or without the phone app.')}</h2>
      <p class="muted" style="margin-top:0">Every notification (alert picture, who it was, camera warnings) can also arrive by email, with the picture attached. Subjects start with <b>GAZE:</b>, so a mail filter can sort them.</p>
      <div class="form">
        <span></span><div><label class="check"><input type="checkbox" id="m-on" ${em.enabled ? 'checked' : ''}> Send notifications by email</label></div>
        <label for="m-host">Mail server</label><div class="row"><input type="text" id="m-host" value="${esc(em.host)}" placeholder="smtp.gmail.com" style="flex:1"><input type="number" id="m-port" min="1" max="65535" value="${em.port}" style="width:90px"></div>
        <label for="m-sec">Security${tip('Most servers use STARTTLS on port 587, or TLS on port 465. Choose None only for a mail relay on your own network: the password would travel unprotected.')}</label><div><select id="m-sec">${[['starttls', 'STARTTLS (usually port 587)'], ['tls', 'TLS (usually port 465)'], ['none', 'None (relay on my own network)']].map(([k, t]) => `<option value="${k}" ${em.security === k ? 'selected' : ''}>${t}</option>`).join('')}</select></div>
        <label for="m-user">User name</label><div><input type="text" id="m-user" value="${esc(em.username)}" autocomplete="off" placeholder="Empty if the server needs no login"></div>
        <label for="m-pass">Password${tip('For Gmail and Outlook use an app password, not your normal one. It is kept in GAZE\u2019s settings file and never shown again.')}</label><div><input type="password" id="m-pass" autocomplete="new-password" placeholder="${em.has_password ? 'Saved – leave empty to keep' : ''}"></div>
        <label for="m-from">From</label><div><input type="text" id="m-from" value="${esc(em.from)}" placeholder="Empty: the user name"></div>
        <label for="m-to">Send to${tip('One or more addresses, separated by commas.')}</label><div><input type="text" id="m-to" value="${esc(em.to)}" placeholder="me@example.com, partner@example.com"></div>
        <span></span><div><label class="check"><input type="checkbox" id="m-clip" ${em.hd_clip !== false ? 'checked' : ''}> Email the alert's video when it is over${tip('Once the alert is over and its full-quality checks are done, a second email brings the video of the alert (HD if it was recorded, up to a minute long). Videos too large to email (over about 17 MB) are left out: open the alert in GAZE instead.')}</label></div>
      </div></div>
    <div class="card"><h2>Daily digest${tip('One message each morning that sums up the last 24 hours: how many alerts, of people, vehicles and animals, who and which plates were recognised, anything after dark, and what needs attention (a camera offline, a drive nearly full or failing). It is built by counting what GAZE stored, with no AI, and goes through the phone and email settings above.')}</h2>
      <p class="muted" style="margin-top:0">Instead of going through every alert, get one short summary each morning. It also lists problems that exist right now, so a quiet message means all is well.</p>
      <div class="form">
        <span></span><div><label class="check"><input type="checkbox" id="dg-on" ${dg.enabled ? 'checked' : ''}> Send a daily digest</label></div>
        <label for="dg-time">Send at</label><div class="row"><input type="time" id="dg-time" value="${esc(dg.time)}" style="width:130px"><span class="muted small">every day (if GAZE was off then, it is sent when it starts, up to 6 hours late)</span></div>
        <span></span><div><label class="check"><input type="checkbox" id="dg-quiet" ${dg.when_quiet ? 'checked' : ''}> Also on a day with no alerts${tip('So that no message means something is wrong, not that nothing happened. Problems (an offline camera, a full drive) are sent either way.')}</label></div>
        <span></span><div><label class="check"><input type="checkbox" id="dg-pic" ${dg.picture ? 'checked' : ''}> Include the most important alert picture</label></div>
      </div>
      <div class="actions"><button type="button" id="dg-test">Send a test digest now</button><span class="muted small" style="margin-left:auto">Uses the saved settings: press Save first.</span></div></div>
    <div class="card"><div class="actions" style="margin:0"><button type="button" class="primary" id="n-save">Save</button><button type="button" id="n-test">Send a test</button>
      <span class="muted" style="margin-left:auto">${st.sent ? `${st.sent} sent since GAZE started${st.last_sent ? ', last ' + fmtDate(st.last_sent) : ''}` : ''}${st.last_error ? ` <span class="errc">· ${esc(st.last_error)}</span>` : ''}</span></div></div>`;
  // Home / Away / Night: which cameras notify in each.
  const md = JSON.parse(JSON.stringify((status.mode && status.mode.modes) || {}));
  const modeKeys = ['home', 'away', 'night'];
  const camOn = (k, id) => !md[k] || !md[k].cameras || !md[k].cameras.length || md[k].cameras.includes(id);
  body.insertAdjacentHTML('beforeend', `<div class="card"><h2>Home, Away and Night${tip('Like an alarm system: switch modes with the button at the top of every page. Each mode chooses which cameras send phone notifications. Recording and alerts carry on in every mode \u2014 only the notifications change. Example: Home = only the driveway; Away = everything; Night = everything outside.')}</h2>
    <p class="muted" style="margin-top:0">Choose which cameras send notifications in each mode, then switch with the mode button at the top (now: <b>${esc((MODE_INFO[status.mode.current] || MODE_INFO.away)[1])}</b>).</p>
    <table class="modes"><thead><tr><th></th>${modeKeys.map(k => `<th>${MODE_INFO[k][0]} ${MODE_INFO[k][1]}</th>`).join('')}</tr></thead><tbody>
      <tr class="mode-on"><td><b>Notifications</b></td>${modeKeys.map(k => `<td><label class="check"><input type="checkbox" class="md-on" data-m="${k}" ${md[k] && md[k].notify ? 'checked' : ''}> On</label></td>`).join('')}</tr>
      ${status.cameras.map(c => `<tr><td>${esc(c.name)}</td>${modeKeys.map(k => `<td><input type="checkbox" class="md-cam" data-m="${k}" value="${esc(c.id)}" ${camOn(k, c.id) ? 'checked' : ''}></td>`).join('')}</tr>`).join('')}
    </tbody></table>
    <label class="check" style="margin-top:10px"><input type="checkbox" id="md-auto" ${md.auto_night ? 'checked' : ''}> While at Home, switch to Night by itself during the night hours above${tip('Uses the \u201cAt night\u201d hours set above. Example: Home all day, then Night from 23:00 to 06:00 without touching anything. Away stays Away.')}</label>
    <div class="actions"><button type="button" class="primary" id="md-save">Save modes</button></div></div>`);
  const syncOn = () => modeKeys.forEach(k => body.querySelectorAll(`.md-cam[data-m="${k}"]`).forEach(i => i.disabled = !body.querySelector(`.md-on[data-m="${k}"]`).checked));
  body.querySelectorAll('.md-on').forEach(i => i.onchange = syncOn); syncOn();
  $('md-save').onclick = async () => {
    const out = {current: status.mode.current, auto_night: chk('md-auto')};
    for (const k of modeKeys) {
      const all = [...body.querySelectorAll(`.md-cam[data-m="${k}"]`)], picked = all.filter(i => i.checked).map(i => i.value);
      // Every camera ticked = all cameras (also ones added later).
      out[k] = {notify: body.querySelector(`.md-on[data-m="${k}"]`).checked, cameras: picked.length === all.length ? [] : picked};
      if (out[k].notify && !picked.length) out[k].notify = false;
    }
    try { await api('api/modes', {method: 'PUT', json: out}); toast('Modes saved'); await refreshStatus(); } catch (e) { toast(e.message, true); }
  };
  const upd = () => { $('n-sub').textContent = sub(); };
  upd(); $('n-topic').oninput = upd; $('n-server').oninput = upd;
  $('n-new').onclick = () => { $('n-topic').value = randomTopic(); upd(); };
  $('n-copy').onclick = () => copyText(sub());
  const form = () => {
    const cams = [...body.querySelectorAll('.n-cam')], picked = cams.filter(c => c.checked).map(c => c.value);
    return {enabled: chk('n-on'), server: val('n-server').trim() || 'https://ntfy.sh', topic: val('n-topic').trim(), token: val('n-token'),
      objects: [...body.querySelectorAll('.n-obj:checked')].map(c => c.value), known: [...body.querySelectorAll('.n-known:checked')].map(c => c.value), cameras: picked.length === cams.length ? [] : picked,
      gap_minutes: Math.max(0, num('n-gap') | 0), night_from: val('n-nfrom') || '22:00', night_to: val('n-nto') || '06:00',
      night_gap_minutes: Math.max(0, num('n-ngap') | 0), summary: chk('n-sum'), health: chk('n-health'), link: val('n-link').trim(), desktop: chk('n-desk'),
      digest: {enabled: chk('dg-on'), time: val('dg-time') || '08:00', when_quiet: chk('dg-quiet'), picture: chk('dg-pic')},
      email: {enabled: chk('m-on'), host: val('m-host').trim(), port: Math.round(num('m-port')) || 587, security: val('m-sec'), username: val('m-user').trim(), password: val('m-pass'), from: val('m-from').trim(), to: val('m-to').trim(), hd_clip: chk('m-clip')}};
  };
  $('n-save').onclick = async () => {
    const f = form();
    if (f.enabled && !f.topic) return toast('Choose a topic for the phone first', true);
    if (await saveSettings({notify: f}, 'Notifications saved')) renderNotify(body);
  };
  $('dg-test').onclick = async () => { try { toast((await api('api/notify/digest-test', {method: 'POST'})).message); } catch (e) { toast(e.message, true); } };
  $('n-test').onclick = async () => {
    try { toast((await api('api/notify/test', {method: 'POST', json: form()})).message); } catch (e) { toast(e.message, true); }
  };
}

// ---------- Settings → Users (admin) ----------
async function renderUsers(body) {
  if (!isAdmin()) { body.innerHTML = '<div class="card"><h2>Users</h2><p class="muted">Only an admin can manage users. Use the 👤 menu at the top to change your own password.</p></div>'; return; }
  const users = await api('api/users').catch(() => []);
  const cams = (status && status.cameras) || [];
  const roleSel = (cur) => `<select class="u-role">${[['admin', 'Admin — everything'], ['operator', 'Operator — watch, PTZ, alerts'], ['viewer', 'Viewer — watch only']].map(([k, t]) => `<option value="${k}" ${k === cur ? 'selected' : ''}>${t}</option>`).join('')}</select>`;
  const camPick = (sel) => `<div class="chips u-cams">${cams.map(c => `<label><input type="checkbox" value="${esc(c.id)}" ${sel.includes(c.id) ? 'checked' : ''}>${esc(c.name)}</label>`).join('')}</div>`;
  body.innerHTML = `<div class="card"><h2>Users</h2>
    <p class="muted" style="margin-top:0">Who can open GAZE and what they can do. <b>Admin</b>: everything. <b>Operator</b>: watch, move PTZ cameras, pause recording, manage alerts. <b>Viewer</b>: watch live view, alerts and recordings only. Tick cameras to limit someone to those (none ticked = all cameras).</p>
    <table class="users"><thead><tr><th>User</th><th>Access</th><th>Cameras</th><th></th></tr></thead><tbody>
    ${users.map(u => `<tr data-u="${esc(u.username)}"><td><b>${esc(u.username)}</b>${me && u.username === me.username ? ' <span class="muted">(you)</span>' : ''}</td><td>${roleSel(u.role)}</td><td>${camPick(u.cameras)}</td>
      <td style="text-align:right;white-space:nowrap"><button type="button" class="small u-save">Save</button> <button type="button" class="small u-pw">Set password</button> ${u.two_step ? '<button type="button" class="small u-2fa" title="Two-step sign-in is on. Turn it off for someone who lost their phone and recovery codes.">🔐 Turn off two-step</button> ' : ''}<button type="button" class="small danger u-del" ${me && u.username === me.username ? 'disabled' : ''}>Delete</button></td></tr>`).join('')}
    </tbody></table></div>
    <form class="card" id="u-signin"><h2>Signing in</h2><div class="form">
      <label for="si-days">Stay signed in for${tip('With “Keep me signed in” ticked when signing in, how long GAZE remembers this browser or app — also while it’s closed. After that it asks for the password again. Without the tick, GAZE forgets it when the browser is closed.')}</label>
        <div class="row"><select id="si-days">${[[1, '1 day'], [3, '3 days'], [7, '1 week'], [14, '2 weeks'], [30, '30 days'], [90, '90 days'], [365, '1 year']].map(([d, t]) => `<option value="${d}" ${d === (settings.server.remember_days || 30) ? 'selected' : ''}>${t}</option>`).join('')}</select><span class="muted">with “Keep me signed in”</span></div>
      <label for="si-idle">Sign out when not used${tip('Signs out after this long with no mouse, keyboard or touch on GAZE’s page, and when GAZE hasn’t been used at all for that long (the app or browser closed). Handy on a shared or wall-mounted screen. Note: just watching the Live page without touching it counts as not used.')}</label>
        <div class="row"><select id="si-idle">${idleOpts(settings.server.idle_minutes || 0)}</select><span class="muted">with no activity</span></div>
      <label for="si-aidle">Administrators${tip('Administrators can change every setting, so their sign-in ends sooner: after this long with no activity (or sooner, if the setting above is shorter).')}</label>
        <div class="row"><select id="si-aidle">${idleOpts(settings.server.admin_idle_minutes ?? 5)}</select><span class="muted">with no activity</span></div>
    </div><div class="actions"><button class="primary">Save</button></div></form>
    <form class="card" id="u-new"><h2>Add a user</h2><div class="form">
      <label for="un-name">User name</label><div><input type="text" id="un-name" required autocomplete="off"></div>
      <label for="un-pass">Password</label><div><input type="password" id="un-pass" required minlength="8" autocomplete="new-password"><div class="hint">At least 8 characters. They can change it later from the 👤 menu.</div></div>
      <label>Access</label><div id="un-role">${roleSel('viewer')}</div>
      <label>Cameras</label><div id="un-cams">${camPick([])}</div>
    </div><div class="actions"><button class="primary">Add user</button></div></form>`;
  const rowData = (tr) => ({role: tr.querySelector('.u-role').value, cameras: [...tr.querySelectorAll('.u-cams input:checked')].map(i => i.value)});
  body.querySelectorAll('tr[data-u]').forEach(tr => {
    const name = tr.dataset.u;
    tr.querySelector('.u-save').onclick = async () => { try { await api(`api/users/${enc(name)}`, {method: 'PUT', json: rowData(tr)}); toast(`Saved ${name}`); } catch (e) { toast(e.message, true); } };
    const tf = tr.querySelector('.u-2fa');
    if (tf) tf.onclick = async () => {
      if (!confirm(`Turn off two-step sign-in for ${name}? They'll sign in with just their password until they turn it on again.`)) return;
      try { await api(`api/users/${enc(name)}/two-step-off`, {method: 'POST'}); toast(`Two-step sign-in off for ${name}`); renderUsers(body); } catch (e) { toast(e.message, true); }
    };
    tr.querySelector('.u-pw').onclick = async () => {
      const p = prompt(`New password for ${name} (at least 8 characters):`); if (!p) return;
      try { await api(`api/users/${enc(name)}`, {method: 'PUT', json: {password: p}}); toast(`Password set for ${name} (signed out everywhere)`); } catch (e) { toast(e.message, true); }
    };
    tr.querySelector('.u-del').onclick = async () => {
      if (!confirm(`Delete the user ${name}?`)) return;
      try { await api(`api/users/${enc(name)}`, {method: 'DELETE'}); renderUsers(body); } catch (e) { toast(e.message, true); }
    };
  });
  $('u-signin').onsubmit = async (e) => {
    e.preventDefault();
    const remember_days = +val('si-days'), idle_minutes = +val('si-idle'), admin_idle_minutes = +val('si-aidle');
    const mine = isAdmin() ? [idle_minutes, admin_idle_minutes].filter(Boolean).reduce((a, b) => Math.min(a, b), Infinity) : idle_minutes;
    if (await saveSettings({sign_in: {remember_days, idle_minutes, admin_idle_minutes}}, 'Saved — applies from the next sign-in (“no activity” applies now)')) watchIdle(mine === Infinity ? 0 : mine);
  };
  $('u-new').onsubmit = async (e) => {
    e.preventDefault();
    try {
      await api('api/users', {method: 'POST', json: {username: val('un-name'), password: $('un-pass').value,
        role: $('un-role').querySelector('select').value, cameras: [...$('un-cams').querySelectorAll('input:checked')].map(i => i.value)}});
      toast('User added'); renderUsers(body);
    } catch (err) { toast(err.message, true); }
  };
}

boot();

window.addEventListener('resize', applyDataSaver);
applyDataSaver();

// ======================================================================
// Digital zoom: the mouse wheel zooms into any camera picture (live, an
// alert, a recording) around the pointer; drag to move around while
// zoomed in, zoom all the way out (or double-click) to go back. Only the
// picture is enlarged: names, clocks and buttons stay where they are.
// Pan / tilt / zoom cameras zoom the camera itself on the wheel (Shift +
// wheel zooms the picture).
// ======================================================================
(function digitalZoom() {
  const MAX = 8;
  const surfaceOf = (t) => {
    const s = t.closest && t.closest('.surface');
    // (Not in the camera window: its pictures are for painting areas on, and
    // must stay fixed under the brush.)
    return s && s.querySelector(':scope > img, :scope > video') && !t.closest('.ov, .ptz-ov, button, input, select, #cam-dialog') ? s : null;
  };
  const apply = (s) => {
    const z = s._zoom;
    if (!z || z.s <= 1.001) { s._zoom = null; s.classList.remove('dz'); s.style.removeProperty('--dz'); return; }
    const W = s.clientWidth, H = s.clientHeight;
    z.x = Math.min(0, Math.max(W - W * z.s, z.x)); z.y = Math.min(0, Math.max(H - H * z.s, z.y));
    s.classList.add('dz');
    s.style.setProperty('--dz', `translate(${z.x}px, ${z.y}px) scale(${z.s})`);
  };
  document.addEventListener('wheel', (e) => {
    if (e.defaultPrevented || e.ctrlKey) return;
    const s = surfaceOf(e.target); if (!s) return;
    // Not zoomed and scrolling down: the page scrolls as usual.
    if (!s._zoom && e.deltaY > 0) return;
    e.preventDefault();
    const r = s.getBoundingClientRect(), cx = e.clientX - r.left, cy = e.clientY - r.top;
    const z = s._zoom || {s: 1, x: 0, y: 0};
    // Smooth: the zoom follows how far the wheel turned (trackpads too).
    const k = Math.exp(-Math.max(-120, Math.min(120, e.deltaMode === 1 ? e.deltaY * 33 : e.deltaY)) * 0.0022);
    const ns = Math.min(MAX, Math.max(1, z.s * k));
    z.x = cx - (cx - z.x) * (ns / z.s); z.y = cy - (cy - z.y) * (ns / z.s); z.s = ns;
    s._zoom = z; apply(s);
  }, {passive: false});
  // Drag to move around a zoomed-in picture (the click that ends a drag
  // doesn't open the camera).
  let drag = null;
  document.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    const s = surfaceOf(e.target); if (!s || !s._zoom) return;
    drag = {s, x: e.clientX, y: e.clientY, zx: s._zoom.x, zy: s._zoom.y, moved: false};
  }, true);
  document.addEventListener('pointermove', (e) => {
    if (!drag || !drag.s._zoom) return;
    const dx = e.clientX - drag.x, dy = e.clientY - drag.y;
    if (!drag.moved && Math.hypot(dx, dy) < 4) return;
    drag.moved = true; drag.s.classList.add('dz-drag');
    drag.s._zoom.x = drag.zx + dx; drag.s._zoom.y = drag.zy + dy; apply(drag.s);
    e.stopPropagation();
  }, true);
  document.addEventListener('pointerup', () => { if (drag) { drag.s.classList.remove('dz-drag'); if (!drag.moved) drag = null; } }, true);
  document.addEventListener('click', (e) => { if (drag && drag.moved) { e.stopPropagation(); e.preventDefault(); } drag = null; }, true);
  document.addEventListener('dblclick', (e) => {
    const s = surfaceOf(e.target); if (!s || !s._zoom) return;
    e.stopPropagation(); e.preventDefault(); s._zoom = null; apply(s);
  }, true);
  window.addEventListener('resize', () => document.querySelectorAll('.surface.dz').forEach(apply));
})();

// ======================================================================
// Hardware bar: network in and out, CPU, GPU, memory and free space on the
// recordings drive, along the bottom of every page (and in full screen, in
// a drawer that slides up when the mouse comes near the bottom and hides
// when it moves away). Read every second while the page is on screen (the
// server samples once a second, so that is as fresh as it gets).
// ======================================================================
(function hardwareBar() {
  const bar = $('hw-bar'), drawer = $('hw-drawer');
  const item = (k, label, value, pct, title) => `<span class="hw-i ${pct != null ? loadLevel(pct) : ''}" data-k="${k}" title="${esc(title || '')}"><b>${label}</b><em>${value}</em>${pct != null ? `<i class="hw-meter"><i style="width:${Math.min(100, Math.max(0, pct)).toFixed(0)}%"></i></i>` : ''}</span>`;
  const paint = (c) => {
    const s = c.sample, used = c.disk_total ? 100 * (1 - c.disk_free / c.disk_total) : null;
    const html = item('in', 'Net ↓', fmtBits(s.net_in), null, 'Network in (whole computer)')
      + item('out', 'Net ↑', fmtBits(s.net_out), null, 'Network out (whole computer)')
      + item('cpu', 'CPU', s.cpu.toFixed(0) + '%', s.cpu, `${c.cpu_name || 'CPU'} — GAZE: ${s.nvr_cpu.toFixed(1)}%`)
      + item('gpu', 'GPU', s.gpu != null ? s.gpu.toFixed(0) + '%' : '–', s.gpu, c.gpu_name || 'No GPU readings')
      + item('ram', 'Memory', s.ram.toFixed(0) + '%', s.ram, `${fmtBytes(c.ram_used)} of ${fmtBytes(c.ram_total)}`)
      + item('disk', 'Storage free', c.disk_free != null ? fmtBytes(c.disk_free) : '–', used, c.disk_total ? `${fmtBytes(c.disk_free)} free of ${fmtBytes(c.disk_total)} on the recordings drive` : '')
      // Deep storage (a NAS) and a backup folder, when they're used: "not reachable" when they don't answer.
      + (c.other_disks || []).map((d, i) => d.reachable && d.total
        ? item('disk' + i, d.label + ' free', fmtBytes(d.free), 100 * (1 - d.free / d.total), `${fmtBytes(d.free)} free of ${fmtBytes(d.total)} — ${d.path}`)
        : item('disk' + i, d.label + ' free', '<span class="err">not reachable</span>', null, `${d.path} can't be reached right now (GAZE keeps trying)`)).join('');
    bar.innerHTML = html; drawer.innerHTML = html;
  };
  let busy = false;
  const tick = async () => {
    const want = !!me && !document.hidden;
    bar.hidden = !me || wall;
    document.body.classList.toggle('has-hw-bar', !bar.hidden);
    if (!want || busy) return;
    busy = true;
    try { paint(await api('api/monitor/now')); } catch (_) {} finally { busy = false; }
  };
  window.hwPaint = (st) => { if (!bar || !st || !st.monitor) return; bar.hidden = !me || wall; document.body.classList.toggle('has-hw-bar', !bar.hidden); if (!me || document.hidden) return; paint({...st.monitor, disk_free: st.disk ? st.disk.free : null, disk_total: st.disk ? st.disk.total : null, other_disks: st.other_disks}); };
  // Asked for only while the live socket isn't bringing the status (which has these numbers in it).
  setInterval(() => { if (!Live.statusFresh()) tick(); }, 1000); setTimeout(tick, 500);
  // Full screen: up near the bottom edge, away again when the mouse leaves.
  let hideT = null;
  $('live-grid').addEventListener('pointermove', (e) => {
    if (!wall) return;
    const near = e.clientY > window.innerHeight - 70 || e.target.closest('#hw-drawer');
    if (near) { clearTimeout(hideT); drawer.hidden = false; requestAnimationFrame(() => drawer.classList.add('open')); }
    else if (drawer.classList.contains('open')) { clearTimeout(hideT); hideT = setTimeout(() => { drawer.classList.remove('open'); }, 250); }
  });
  $('live-grid').addEventListener('pointerleave', () => drawer.classList.remove('open'));
  document.addEventListener('fullscreenchange', () => { if (!document.fullscreenElement) { drawer.classList.remove('open'); drawer.hidden = true; } });
})();

// ======================================================================
// Evidence Locker: cases of protected clips and pictures
// ======================================================================
// ---------- Evidence Locker ----------
// A list of cases on the left and the open case on the right: its notes,
// and every video and picture in it as a card (lock, notes, downloads).
let evCases = [], evSel = store.get('ev-sel', ''), evQ = '', evShow = 'all';
const EV_HOW = `<ol class="ev-steps"><li><b>Find the footage</b><span>In Alerts or Recordings, open an alert or mark a clip.</span></li><li><b>Add it to a case</b><span>Press “🗄️ Add to case”. A copy is kept in the case.</span></li><li><b>It is protected</b><span>The original can't be deleted anywhere in GAZE, not even by the automatic clean-up, until you unprotect it here.</span></li><li><b>Share it</b><span>Export a case as one ZIP: every video, picture and note.</span></li></ol>`;
async function showEvidence() {
  const box = $('ev-list');
  try { evCases = await api('api/cases'); } catch (e) { box.innerHTML = `<div class="err">${esc(e.message)}</div>`; return; }
  const admin = me && me.role === 'admin', op = me && me.role !== 'viewer';
  const t = (d) => fmtDate(new Date(d));
  $('ev-how-body').innerHTML = EV_HOW;
  $('ev-sub').textContent = evCases.length ? `${evCases.length} case${evCases.length === 1 ? '' : 's'} · ${evCases.reduce((n, c) => n + c.items.length, 0)} items · 🔒 ${evCases.reduce((n, c) => n + c.items.filter(i => i.protected).length, 0)} protected` : '';
  $('ev-how').open = !evCases.length;
  if (!evCases.length) {
    box.innerHTML = `<div class="card ev-empty"><div class="ev-empty-ic">🗄️</div><h3>No cases yet</h3><p class="muted">A case keeps important footage safe and together — a break-in, a parcel theft, an incident to hand to the police or your insurer.</p>
      ${op ? '<button type="button" class="primary" id="ev-first">＋ Make your first case</button>' : ''}</div>`;
    const f = $('ev-first'); if (f) f.onclick = () => $('ev-new').click();
    return;
  }
  if (!evCases.some(c => c.id === evSel)) evSel = evCases.slice().sort((a, b) => new Date(b.created) - new Date(a.created))[0].id;
  box.innerHTML = `<div class="ev-layout"><aside class="ev-side"><input type="search" id="ev-q" placeholder="🔎 Find a case…" value="${esc(evQ)}"><div id="ev-cases"></div></aside><main id="ev-main"></main></div>`;
  $('ev-q').oninput = () => { evQ = $('ev-q').value; drawEvSide(); };
  const drawEvSide = () => {
    const q = evQ.trim().toLowerCase();
    const list = evCases.slice().sort((a, b) => new Date(b.created) - new Date(a.created))
      .filter(c => !q || (c.name + ' ' + (c.notes || '') + ' ' + c.items.map(i => i.title + ' ' + (i.camera_name || '') + ' ' + (i.notes || '')).join(' ')).toLowerCase().includes(q));
    $('ev-cases').innerHTML = list.map(c => { const prot = c.items.filter(i => i.protected).length;
      return `<button type="button" class="ev-case-btn ${c.id === evSel ? 'on' : ''}" data-id="${esc(c.id)}"><b>${esc(c.name)}</b>
        <span class="muted small">${c.items.length} item${c.items.length === 1 ? '' : 's'}${prot ? ` · 🔒 ${prot}` : ''} · ${esc(fmtDate(new Date(c.created), 'D MMM YYYY'))}</span></button>`; }).join('') || '<div class="muted small" style="padding:6px">No case matches.</div>';
    $('ev-cases').querySelectorAll('.ev-case-btn').forEach(b => b.onclick = () => { evSel = b.dataset.id; store.set('ev-sel', evSel); evShow = 'all'; drawEvSide(); drawEvMain(); });
  };
  const drawEvMain = () => {
    const c = evCases.find(x => x.id === evSel), main = $('ev-main'); if (!c) return;
    const prot = c.items.filter(i => i.protected).length, vids = c.items.filter(i => i.video).length, pics = c.items.filter(i => !i.video && i.picture).length;
    const cams = [...new Set(c.items.map(i => i.camera_name || i.camera))];
    const times = c.items.flatMap(i => [new Date(i.from).getTime(), new Date(i.to).getTime()]).filter(x => x);
    const span = times.length ? `${t(Math.min(...times))} – ${fmtDate(new Date(Math.max(...times)), 'D MMM HH:mm')}` : '';
    const shown = c.items.filter(i => evShow === 'all' || (evShow === 'videos' && i.video) || (evShow === 'pictures' && !i.video) || (evShow === 'protected' && i.protected));
    const f = (n) => `api/cases/${enc(c.id)}/files/${enc(n)}`;
    const chip = (k, label, n) => `<button type="button" class="small ${evShow === k ? 'on' : ''}" data-s="${k}">${label} <span class="muted">${n}</span></button>`;
    main.innerHTML = `<div class="card ev-case" data-id="${esc(c.id)}">
      <div class="ev-head"><div style="flex:1;min-width:0"><h2 class="ev-name" title="${op ? 'Click to rename' : ''}">${esc(c.name)}</h2>
          <div class="ev-chips"><span>🗂 ${c.items.length} item${c.items.length === 1 ? '' : 's'}</span><span class="${prot ? 'prot' : ''}">🔒 ${prot} protected</span>${cams.length ? `<span>📹 ${esc(cams.join(', '))}</span>` : ''}${span ? `<span>🕒 ${esc(span)}</span>` : ''}<span class="muted">made ${t(c.created)}</span></div></div>
        <div class="ev-tools"><button type="button" class="btn ev-export" title="One ZIP with every video, picture and note in this case and a page to review them, ready to send to someone">⇩ Export ZIP</button>
          ${op && c.items.some(i => !i.protected) ? '<button type="button" class="ev-protall" title="Protect everything in this case">🔒 Protect all</button>' : ''}
          ${admin ? `<button type="button" class="danger ev-delcase" ${prot ? 'disabled title="Unprotect everything in it first"' : ''}>🗑 Delete case</button>` : ''}</div></div>
      <div class="ev-notes ev-case-notes"><label class="small muted">Case notes — what happened, who was involved, reference numbers <span class="ev-saved muted"></span></label>
        <textarea class="ev-ta ev-case-ta" rows="2" placeholder="Write notes about this case…" ${op ? '' : 'readonly'}>${esc(c.notes || '')}</textarea></div>
      <div class="ev-filter seg">${chip('all', 'All', c.items.length)}${chip('videos', '🎞 Videos', vids)}${chip('pictures', '🖼 Pictures', pics)}${chip('protected', '🔒 Protected', prot)}</div>
      <div class="ev-items">${shown.length ? shown.map(i => `<div class="ev-item ${i.protected ? 'prot' : ''}" data-item="${esc(i.id)}">
          <div class="ev-media">${i.copying ? '<div class="ev-busy"><span class="spinner"></span>Copying into the case…<span class="muted small">It is already protected. This page updates by itself.</span></div>'
            : i.error ? `<div class="ev-busy ev-failed">Copying failed<span class="small">${esc(i.error)}</span></div>` : i.video ? `<video controls preload="metadata" playsinline ${i.picture ? `poster="${f(i.picture)}" src="${f(i.video)}"` : `src="${f(i.video)}#t=0.5"`}></video>` : i.picture ? `<img alt="" loading="lazy" src="${f(i.picture)}">` : ''}
            <button type="button" class="ev-lock ${i.protected ? 'on' : ''}" ${!i.protected && !op ? 'disabled' : ''} ${i.protected && !admin ? 'disabled title="Only an administrator can unprotect evidence"' : `title="${i.protected ? 'Protected: the original footage can\'t be deleted. Click to unprotect.' : 'Not protected: click to protect the original footage.'}"`}>${i.protected ? '🔒' : '🔓'}</button></div>
          <div class="ev-meta"><b class="ev-title">${esc(i.title)}</b>
            <div class="muted small">${esc(i.camera_name || i.camera)} · ${i.kind === 'image' ? t(i.from) : `${t(i.from)} – ${fmtTime(new Date(i.to))}`}${i.added_by ? ` · added by ${esc(i.added_by)}` : ''}</div>
            <details class="ev-note" ${i.notes ? 'open' : ''}><summary>${i.notes ? 'Notes' : (op ? '＋ Add a note' : 'No notes')}</summary><div class="ev-notes"><label class="small muted"><span class="ev-saved muted"></span></label>
              <textarea class="ev-ta ev-item-ta" rows="2" placeholder="Notes for this ${i.video ? 'video' : 'picture'}…" ${op ? '' : 'readonly'}>${esc(i.notes || '')}</textarea></div></details>
            <div class="row ev-acts">${i.video ? `<a class="btn small" href="${f(i.video)}?download=1">⇩ Video</a>` : ''}${i.picture ? `<a class="btn small" href="${f(i.picture)}?download=1">⇩ Picture</a>` : ''}<span class="spacer"></span>
              ${admin ? `<button type="button" class="small danger ev-rm" ${i.protected ? 'disabled title="Unprotect it first"' : ''}>Remove</button>` : ''}</div></div></div>`).join('')
        : `<div class="muted" style="padding:10px">${c.items.length ? 'Nothing of this kind in the case.' : 'Nothing in this case yet. Open an alert or a recording and press “🗄️ Add to case”.'}</div>`}</div></div>`;
    main.querySelectorAll('.ev-filter [data-s]').forEach(b => b.onclick = () => { evShow = b.dataset.s; drawEvMain(); });
    const nm = main.querySelector('.ev-name');
    if (op) nm.onclick = () => {
      const inp = document.createElement('input'); inp.type = 'text'; inp.className = 'ev-name-in'; inp.value = c.name; inp.maxLength = 120; nm.replaceWith(inp); inp.focus(); inp.select();
      let done = false;
      const save = async () => {
        if (done) return; done = true;
        const name = inp.value.trim();
        if (!name || name === c.name) return drawEvMain();
        try { await api('api/cases/' + enc(c.id), {method: 'PUT', json: {name, notes: c.notes || ''}}); c.name = name; drawEvSide(); } catch (e) { toast(e.message, true); }
        drawEvMain();
      };
      inp.onblur = save; inp.onkeydown = (e) => { if (e.key === 'Enter') { e.preventDefault(); save(); } if (e.key === 'Escape') { done = true; drawEvMain(); } };
    };
    evAutosave(main.querySelector('.ev-case-ta'), async (v) => { await api('api/cases/' + enc(c.id), {method: 'PUT', json: {name: c.name, notes: v}}); c.notes = v; });
    const ex = main.querySelector('.ev-export'); if (ex) ex.onclick = () => exportCaseDialog(`api/cases/${enc(c.id)}/export`, c.name);
    const dc = main.querySelector('.ev-delcase');
    if (dc) dc.onclick = async () => {
      if (!confirm(`Delete the case “${c.name}” and the copies kept in it? The original footage isn't touched.`)) return;
      try { await api('api/cases/' + enc(c.id), {method: 'DELETE'}); toast('Case deleted'); showEvidence(); } catch (e) { toast(e.message, true); }
    };
    const pa = main.querySelector('.ev-protall');
    if (pa) pa.onclick = async () => {
      const todo = c.items.filter(i => !i.protected);
      if (!confirm(`Protect all ${todo.length} unprotected item${todo.length === 1 ? '' : 's'}? The footage they came from can't be deleted anywhere until you unprotect them.`)) return;
      try { for (const i of todo) await api(`api/cases/${enc(c.id)}/items/${enc(i.id)}`, {method: 'PUT', json: {protected: true}}); toast('Everything is protected'); } catch (e) { toast(e.message, true); }
      showEvidence();
    };
    main.querySelectorAll('.ev-item').forEach(row => {
      const i = c.items.find(x => x.id === row.dataset.item), url = `api/cases/${enc(c.id)}/items/${enc(i.id)}`;
      row.querySelector('.ev-lock').onclick = async () => {
        if (i.protected && !confirm(`Unprotect “${i.title}”? The footage it came from can then be deleted again (also by the automatic clean-up).`)) return;
        try { await api(url, {method: 'PUT', json: {protected: !i.protected}}); toast(i.protected ? 'Unprotected' : 'Protected'); showEvidence(); } catch (e) { toast(e.message, true); }
      };
      evAutosave(row.querySelector('.ev-item-ta'), async (v) => { await api(url, {method: 'PUT', json: {notes: v}}); i.notes = v; });
      const rm = row.querySelector('.ev-rm');
      if (rm) rm.onclick = async () => {
        if (!confirm(`Remove “${i.title}” from the case (its copy in the case is deleted)?`)) return;
        try { await api(url, {method: 'DELETE'}); showEvidence(); } catch (e) { toast(e.message, true); }
      };
    });
  };
  drawEvSide(); drawEvMain();
  evWatchCopies();
}
// Items still being copied into a case: asked about every few seconds while
// the Evidence Locker is open, and the page redrawn once one is finished
// (not before, so notes being typed and videos playing aren't disturbed).
let evCopyTimer = null;
function evWatchCopies() {
  clearTimeout(evCopyTimer);
  const busy = () => evCases.flatMap(c => c.items.filter(i => i.copying).map(i => i.id));
  if (!busy().length) return;
  evCopyTimer = setTimeout(async () => {
    if (page !== 'evidence') return;
    let fresh; try { fresh = await api('api/cases'); } catch (_) { return evWatchCopies(); }
    const was = busy(), still = new Set(fresh.flatMap(c => c.items.filter(i => i.copying).map(i => i.id)));
    if (was.some(id => !still.has(id))) showEvidence(); else evWatchCopies();
  }, 3000);
}
// A notes field that saves itself a moment after typing stops (no re-draw,
// so a video playing next to it carries on).
function evAutosave(ta, save) {
  if (!ta || ta.readOnly) return;
  const tag = ta.parentElement.querySelector('.ev-saved'); let t = null, last = ta.value;
  const grow = () => { ta.style.height = 'auto'; ta.style.height = Math.min(400, Math.max(64, ta.scrollHeight + 2)) + 'px'; };
  const flush = async () => {
    clearTimeout(t); if (ta.value === last) return;
    const v = ta.value; tag.textContent = 'Saving…';
    try { await save(v); last = v; tag.textContent = '✓ Saved'; } catch (e) { tag.textContent = ''; toast(e.message, true); }
  };
  ta.addEventListener('input', () => { grow(); tag.textContent = 'Typing…'; clearTimeout(t); t = setTimeout(flush, 800); });
  ta.addEventListener('blur', flush);
  grow();
}
// Playing one video pauses every other one in the Evidence Locker.
$('ev-list').addEventListener('play', (e) => {
  if (!(e.target instanceof HTMLVideoElement)) return;
  $('ev-list').querySelectorAll('video').forEach(v => { if (v !== e.target && !v.paused) v.pause(); });
}, true);
$('ev-export-all').onclick = () => exportCaseDialog('api/cases/export', 'every case');
$('ev-new').onclick = async () => {
  const name = prompt('Name of the new case (e.g. “Break-in 12 March”):'); if (!name || !name.trim()) return;
  try { const c = await api('api/cases', {method: 'POST', json: {name, notes: ''}}); evSel = c.id; store.set('ev-sel', evSel); evShow = 'all'; showEvidence(); toast('Case made'); } catch (e) { toast(e.message, true); }
};
// Choose a case (or make one) and add footage to it: `items` are request
// bodies (kind, camera, event / from+to / at).
async function addToCase(items) {
  if (!items.length) return;
  let cases = [];
  try { cases = await api('api/cases'); } catch (e) { return toast(e.message, true); }
  const dlg = document.createElement('dialog');
  dlg.className = 'ev-pick';
  dlg.innerHTML = `<form method="dialog"><div class="head"><h2>🗄️ Add to a case</h2><span class="spacer"></span><button type="button" class="small" data-x>✕</button></div>
    <div class="body"><p class="muted" style="margin-top:0">${items.length === 1 ? 'This is' : `These ${items.length} are`} copied into the case and protected: the footage can't be deleted elsewhere until it's unprotected in the case.</p>
      <div class="ev-pick-list">${cases.map((c, n) => `<label class="check"><input type="radio" name="evc" value="${esc(c.id)}" ${n === 0 ? 'checked' : ''}> ${esc(c.name)} <span class="muted small">(${c.items.length})</span></label>`).join('')}
      <label class="check"><input type="radio" name="evc" value="" ${cases.length ? '' : 'checked'}> New case: <input type="text" id="evc-name" placeholder="e.g. Break-in 12 March" style="flex:1"></label></div>
      <label class="small" style="display:block;margin-top:8px">Notes (optional)<input type="text" id="evc-notes" style="width:100%"></label>
      <div class="err" id="evc-err" hidden style="margin-top:8px"></div></div>
    <div class="foot"><button type="button" data-x>Cancel</button><button class="primary" id="evc-go">Add to case</button></div></form>`;
  document.body.appendChild(dlg);
  const close = () => { dlg.close(); dlg.remove(); };
  dlg.querySelectorAll('[data-x]').forEach(b => b.onclick = close);
  dlg.querySelector('#evc-name').onfocus = () => { dlg.querySelector('input[name=evc][value=""]').checked = true; };
  dlg.querySelector('form').onsubmit = async (e) => {
    e.preventDefault();
    const go = dlg.querySelector('#evc-go'), errEl = dlg.querySelector('#evc-err');
    let id = (dlg.querySelector('input[name=evc]:checked') || {}).value || '';
    go.disabled = true; go.textContent = 'Adding…'; errEl.hidden = true;
    try {
      if (!id) {
        const name = dlg.querySelector('#evc-name').value.trim();
        if (!name) throw new Error('Give the new case a name.');
        id = (await api('api/cases', {method: 'POST', json: {name, notes: ''}})).id;
      }
      const notes = dlg.querySelector('#evc-notes').value;
      let ok = 0;
      for (const it of items) { await api(`api/cases/${enc(id)}/items`, {method: 'POST', json: {...it, notes}}); ok++; }
      // The copying carries on in the background (System → Tasks); the
      // Evidence Locker shows each item as "Copying…" until it's done.
      close(); toast(`Added to the case (${ok}) and protected. Copying in the background: the Evidence Locker shows it when it's ready.`);
    } catch (err) { errEl.hidden = false; errEl.textContent = err.message; go.disabled = false; go.textContent = 'Add to case'; }
  };
  dlg.showModal();
}
$('ad-case').onclick = () => {
  const it = rec.items[alertIdx]; if (!it) return;
  if (it.event) addToCase([{kind: 'alert', camera: it.camera, event: it.event.id}]);
  else addToCase([{kind: 'clip', camera: it.camera, from: new Date(it.start).toISOString(), to: new Date(it.end).toISOString()}]);
};
// Recordings: the clip marked, or the picture at the playhead, of each camera shown.
const tlCaseCams = () => tl.solo ? tl.data.filter(c => c.camera === tl.solo) : tl.data;
$('tl-case-clip').onclick = () => {
  if (tl.inT == null || tl.outT == null) return;
  addToCase(tlCaseCams().map(c => ({kind: 'clip', camera: c.camera, from: new Date(tl.inT).toISOString(), to: new Date(tl.outT).toISOString()})));
};
$('tl-case-pic').onclick = () => {
  if (tl.T == null) return;
  addToCase(tlCaseCams().map(c => ({kind: 'image', camera: c.camera, at: new Date(tl.T).toISOString()})));
};

// Tasks: the pictures a preview job just made go by, one after another,
// with the time each one shows.
const jobPvFrame = new Map();
setInterval(() => {
  for (const el of document.querySelectorAll('.job-pv')) {
    const n = +el.dataset.count || 0, cols = +el.dataset.cols || 1, tw = +el.dataset.tw, th = +el.dataset.th;
    if (!n || !tw) continue;
    if (el.dataset.bg !== el.dataset.url) { el.style.backgroundImage = `url("${el.dataset.url}")`; el.dataset.bg = el.dataset.url; }
    const i = ((jobPvFrame.get(el.dataset.job) || 0) + 1) % n; jobPvFrame.set(el.dataset.job, i);
    // Each picture is shown at the box's size (the page scaled to fit).
    const w = el.clientWidth, h = w * th / tw, k = w / tw;
    el.style.height = h + 'px';
    el.style.backgroundSize = `${cols * tw * k}px auto`;
    el.style.backgroundPosition = `-${(i % cols) * tw * k}px -${Math.floor(i / cols) * th * k}px`;
    const t = el.querySelector('.job-pv-t');
    if (t && el.dataset.from) t.textContent = fmtTime(new Date(new Date(el.dataset.from).getTime() + i * (+el.dataset.every || 0) * 1000));
  }
}, 160);
